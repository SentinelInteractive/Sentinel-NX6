use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Barrier, mpsc};

static CLEANUPS: AtomicUsize = AtomicUsize::new(0);
static CLEANUP_FAILURES: AtomicUsize = AtomicUsize::new(0);
static TEST_SERIAL: Mutex<()> = Mutex::new(());

unsafe extern "C" fn cleanup(_: u32) -> i32 {
    CLEANUPS.fetch_add(1, Ordering::SeqCst);
    if CLEANUP_FAILURES
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
            remaining.checked_sub(1)
        })
        .is_ok()
    {
        87
    } else {
        0
    }
}

struct PausedCommand {
    entered: mpsc::SyncSender<()>,
    release: Barrier,
    returned: AtomicUsize,
}

unsafe extern "C-unwind" fn pause_command(
    ctx: *mut c_void,
    _: *const u8,
    _: usize,
    _: *mut u8,
    _: usize,
) -> i32 {
    let ctx = unsafe { &*(ctx as *const PausedCommand) };
    ctx.entered.send(()).unwrap();
    ctx.release.wait();
    ctx.returned.fetch_add(1, Ordering::SeqCst);
    0
}

fn fixture(state: Arc<HostState>) -> NativePlugin {
    let dll: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    let module = unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(dll.as_ptr()) };
    assert!(!module.is_null());
    NativePlugin {
        module: module as isize,
        name: "command lifetime fixture".into(),
        on_tick: None,
        on_present: None,
        on_unload: Some(cleanup),
        owner: Owner::new(),
        dispatcher: Arc::new(PresentDispatcher::default()),
        present_handle: None,
        unloaded: false,
        freed: false,
        _title_path_wide: "synthetic-title\0".encode_utf16().collect(),
        host_state: state,
    }
}

#[test]
fn active_command_retains_module_and_context_until_unload_retry() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    CLEANUPS.store(0, Ordering::SeqCst);
    CLEANUP_FAILURES.store(0, Ordering::SeqCst);
    let state = HostState::new();
    let (entered, wait_entered) = mpsc::sync_channel(1);
    let ctx = Arc::new(PausedCommand {
        entered,
        release: Barrier::new(2),
        returned: AtomicUsize::new(0),
    });
    state
        .commands
        .register("pause", pause_command, Arc::as_ptr(&ctx) as *mut c_void)
        .unwrap();
    let mut plugin = fixture(state.clone());
    let weak_state = Arc::downgrade(&state);
    let caller = std::thread::spawn(move || unsafe {
        host_execute_command(
            Arc::as_ptr(&state) as *mut c_void,
            b"pause".as_ptr(),
            5,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
        )
    });
    wait_entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let first = plugin.unload(0, Duration::from_millis(5));
    plugin.free_library();
    let retained = plugin.module != 0 && !plugin.unloaded && !plugin.freed;
    let early_cleanups = CLEANUPS.load(Ordering::SeqCst);
    let during = plugin.host_state.commands.accounting();
    let closed_code =
        plugin
            .host_state
            .commands
            .execute("pause", std::ptr::null(), 0, std::ptr::null_mut(), 0);
    // Release even on regression so the test never strands its worker.
    ctx.release.wait();
    assert_eq!(caller.join().unwrap(), 0);
    assert!(first.is_err(), "unload must wait for the command callback");
    assert!(retained);
    assert_eq!(early_cleanups, 0);
    assert_eq!(closed_code, sentinel_plugin_abi::HOST_STATUS_BAD_STATE);
    assert_eq!((during.retiring, during.in_flight), (1, 1));
    assert!(weak_state.upgrade().is_some());
    assert_eq!(ctx.returned.load(Ordering::SeqCst), 1);
    plugin.unload(0, Duration::from_secs(1)).unwrap();
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 1);
    assert_eq!(
        plugin.host_state.commands.accounting(),
        commands::Accounting::default()
    );
    plugin.free_library();
    assert_eq!(plugin.module, 0);
    assert!(plugin.freed);
    drop(plugin);
    assert!(weak_state.upgrade().is_none());
}

unsafe extern "C-unwind" fn ok_command(
    _: *mut c_void,
    _: *const u8,
    _: usize,
    _: *mut u8,
    _: usize,
) -> i32 {
    0
}

#[test]
fn failed_partial_load_cleanup_retains_tombstones_and_retries_pending_cleanup() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    CLEANUPS.store(0, Ordering::SeqCst);
    CLEANUP_FAILURES.store(1, Ordering::SeqCst);
    let state = HostState::new_loading();
    let raw_ctx = Arc::as_ptr(&state) as *mut c_void;
    let mut handle = 0;
    assert_eq!(
        unsafe {
            host_register_command(
                raw_ctx,
                b"partial".as_ptr(),
                7,
                Some(ok_command),
                std::ptr::null_mut(),
                &mut handle,
            )
        },
        0
    );
    assert_eq!(state.commands.accounting().loading, 1);
    assert_eq!(
        unsafe {
            host_execute_command(
                raw_ctx,
                b"partial".as_ptr(),
                7,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
            )
        },
        sentinel_plugin_abi::HOST_STATUS_BAD_STATE
    );
    let mut error = rollback_failed_load(
        fixture(state.clone()),
        "load failed".into(),
        Duration::from_millis(5),
    );
    assert!(error.message.contains("cleanup retained"));
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 1);
    assert_eq!(state.commands.accounting().retiring, 1);
    let retained = error.retained_plugin().unwrap();
    assert_ne!(retained.module, 0);
    assert!(!retained.unloaded);
    let path_ptr = retained._title_path_wide.as_ptr();
    assert!(!retained._title_path_wide.is_empty());
    // Cleanup unregistration is idempotent while closed and retains its record.
    assert_eq!(unsafe { host_unregister_command(raw_ctx, handle) }, 0);
    assert_eq!(unsafe { host_unregister_command(raw_ctx, handle) }, 0);
    assert_eq!(state.commands.accounting().retiring, 1);
    let mut plugin = error.take_retained_plugin().unwrap();
    assert_eq!(plugin._title_path_wide.as_ptr(), path_ptr);
    plugin.unload(1, Duration::from_secs(1)).unwrap();
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 2);
    assert_eq!(state.commands.accounting(), commands::Accounting::default());
    plugin.unload(1, Duration::from_secs(1)).unwrap();
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 2);
    plugin.free_library();
    assert!(plugin.freed);
}

#[test]
fn successful_partial_load_rollback_releases_context_after_cleanup() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    CLEANUPS.store(0, Ordering::SeqCst);
    CLEANUP_FAILURES.store(0, Ordering::SeqCst);
    let state = HostState::new_loading();
    state
        .commands
        .register("partial", ok_command, std::ptr::null_mut())
        .unwrap();
    let weak_state = Arc::downgrade(&state);
    let mut error =
        rollback_failed_load(fixture(state), "load failed".into(), Duration::from_secs(1));
    assert!(error.retained_plugin().is_none());
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 1);
    assert!(weak_state.upgrade().is_none());
}

#[test]
fn self_unload_is_rejected_before_closing_the_owner() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    CLEANUPS.store(0, Ordering::SeqCst);
    CLEANUP_FAILURES.store(0, Ordering::SeqCst);
    let state = HostState::new();
    let plugin = Arc::new(Mutex::new(fixture(state.clone())));
    let weak_plugin = Arc::downgrade(&plugin);
    state
        .commands
        .register_typed(
            commands::CommandSpec::new("self", "Try synchronous unload."),
            move |_, _| {
                let plugin = weak_plugin.upgrade().unwrap();
                let result = plugin.lock().unwrap().unload(0, Duration::from_secs(10));
                assert!(result.unwrap_err().contains("cannot synchronously unload"));
                0
            },
        )
        .unwrap();
    assert_eq!(
        state
            .commands
            .execute_line(state.commands.owner(), b"self", 256)
            .status,
        commands::DispatchStatus::Ok
    );
    assert_eq!(state.commands.accounting().live, 1);
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 0);
    let mut plugin = plugin.lock().unwrap();
    plugin.unload(0, Duration::from_secs(1)).unwrap();
    plugin.free_library();
}

#[test]
fn direct_drop_after_command_timeout_keeps_raw_host_context_alive() {
    let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    CLEANUPS.store(0, Ordering::SeqCst);
    CLEANUP_FAILURES.store(0, Ordering::SeqCst);
    let state = HostState::new();
    let weak_state = Arc::downgrade(&state);
    let (entered, waiting) = mpsc::sync_channel(1);
    let ctx = Arc::new(PausedCommand {
        entered,
        release: Barrier::new(2),
        returned: AtomicUsize::new(0),
    });
    state
        .commands
        .register("pause", pause_command, Arc::as_ptr(&ctx) as *mut c_void)
        .unwrap();
    let mut plugin = fixture(state.clone());
    let retained_module = plugin.module;
    let caller = std::thread::spawn(move || {
        state
            .commands
            .execute("pause", std::ptr::null(), 0, std::ptr::null_mut(), 0)
    });
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    let result = plugin.unload(0, Duration::from_millis(5));
    drop(plugin);
    ctx.release.wait();
    assert_eq!(caller.join().unwrap(), 0);
    assert!(result.is_err());
    assert_eq!(CLEANUPS.load(Ordering::SeqCst), 0);
    let retained_state = weak_state
        .upgrade()
        .expect("DLL-retained HostApiV1.ctx must survive Drop");
    assert_eq!(retained_state.commands.accounting().retiring, 1);
    assert_eq!(retained_state.commands.accounting().in_flight, 0);
    // The fixture owns no escaped plugin work. Release its synthetic OS module
    // reference after proving Drop retained it; production cannot assume this.
    unsafe {
        let _ = windows_sys::Win32::Foundation::FreeLibrary(retained_module as _);
    }
}
