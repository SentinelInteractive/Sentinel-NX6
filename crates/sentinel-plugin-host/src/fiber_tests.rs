use super::*;
use fibers::Step;
use std::time::Instant;

fn plugin() -> NativePlugin {
    NativePlugin {
        module: 0,
        name: "fiber fixture".into(),
        on_tick: None,
        on_present: None,
        on_unload: None,
        owner: Owner::new(),
        dispatcher: Arc::new(PresentDispatcher::default()),
        present_handle: None,
        unloaded: false,
        freed: false,
        _title_path_wide: Vec::new(),
        host_state: HostState::new(),
    }
}

#[test]
fn bounded_rotation_prevents_starvation() {
    let mut p = plugin();
    let seen = Arc::new(Mutex::new(Vec::new()));
    for i in 0..32 {
        let log = seen.clone();
        p.host_state
            .fibers
            .spawn(move || {
                log.lock().unwrap().push(i);
                Step::Yield
            })
            .unwrap();
    }
    for frame in 1..=4 {
        assert_eq!(p.synthetic_tick(frame), Status::Ok);
        assert_eq!(seen.lock().unwrap().len(), frame as usize * 16);
    }
    assert_eq!(
        *seen.lock().unwrap(),
        (0..32).cycle().take(64).collect::<Vec<_>>()
    );
    p.unload(0, Duration::from_secs(1)).unwrap();
    assert!(p.host_state.fibers.spawn(|| Step::Done).is_none());
    assert_eq!(p.synthetic_tick(5), Status::Quiescing);
}

#[test]
fn sleep_cancel_and_wrong_context() {
    let q = Arc::new(fibers::Scheduler::default());
    let now = Instant::now();
    let id = q.spawn(|| Step::Sleep(Duration::from_millis(10))).unwrap();
    assert_eq!(q.dispatch(1, now), Ok(1));
    let other = q.clone();
    assert_eq!(
        std::thread::spawn(move || other.dispatch(2, now))
            .join()
            .unwrap(),
        Err(Status::AccessDenied)
    );
    assert_eq!(q.dispatch(2, now + Duration::from_millis(9)), Ok(0));
    assert_eq!(q.dispatch(3, now + Duration::from_millis(10)), Ok(1));
    assert!(q.cancel(id));
    assert!(!q.cancel(id));
    assert_eq!(q.dispatch(4, now + Duration::from_secs(1)), Ok(0));
}

#[test]
fn cancelled_slice_cannot_requeue_or_reenter() {
    let q = Arc::new(fibers::Scheduler::default());
    let weak = Arc::downgrade(&q);
    let id = Arc::new(std::sync::OnceLock::new());
    let key = id.clone();
    let now = Instant::now();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    id.set(
        q.spawn(move || {
            let q = weak.upgrade().unwrap();
            let nested = q.dispatch(2, now);
            let cancelled = q.cancel(*key.get().unwrap());
            q.spawn(|| Step::Done).unwrap();
            log.lock().unwrap().push((nested, cancelled));
            Step::Yield
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(q.dispatch(1, now), Ok(1));
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(Err(Status::AccessDenied), true)]
    );
    assert_eq!(q.dispatch(1, now), Ok(0));
    assert_eq!(q.dispatch(2, now), Ok(1));
    assert_eq!(q.dispatch(3, now), Ok(0));
}

#[test]
fn copied_build_matrix_and_boolean_roundtrip() {
    use native_call_marshal::{
        decode_returns, NativeArgument, NativeReturnKind, NativeReturnValue, OwnedNativeArguments,
    };
    use sentinel_plugin_abi::managed_native::*;
    use sentinel_plugin_dotnet_host::mock::native::{NativeBridge, SyntheticNativeConfig};
    let hash = GTA6_1_0_2_1_NATIVE_TABLE.original_sha256;
    let bridge = |original_sha256| {
        NativeBridge::synthetic(SyntheticNativeConfig {
            original_sha256,
            ..Default::default()
        })
        .unwrap()
    };
    let exact = bridge(hash);
    let mut changed = hash;
    changed[31] ^= 1;
    let wrong = bridge(changed);
    let args = OwnedNativeArguments::new(&[NativeArgument::U32(42)])
        .unwrap()
        .wire_slots()
        .unwrap();
    let record = |id: NativeId, argument_count, return_count| NativeCallV1 {
        native_id: id as u64,
        argument_count,
        return_count,
        timeout_milliseconds: 100,
        arguments: args,
        returns: [0xa5; 8],
        ..Default::default()
    };
    assert_eq!(NATIVE_CATALOG_V1.len(), 9);
    for entry in NATIVE_CATALOG_V1.iter() {
        assert_eq!(entry.original_sha256, hash);
        assert!(!entry.production_enabled());
        let input = record(entry.native_id, entry.argument_count, entry.return_count);
        let mut bad_args = input;
        bad_args.argument_count += 1;
        let mut bad_returns = input;
        bad_returns.return_count += 1;
        for (target, mut call, expected) in [
            (&wrong, input, NativeCallStatus::BuildMismatch),
            (&exact, bad_args, NativeCallStatus::BadSignature),
            (&exact, bad_returns, NativeCallStatus::BadSignature),
        ] {
            assert_eq!(
                target.call(&mut call),
                (expected, NativeRequestIdV1::default())
            );
            assert_eq!(call.arguments, args);
            assert_eq!(call.returns, input.returns);
            assert_eq!(call.flags, 0);
        }
    }
    assert_eq!(wrong.stats().unwrap().handler_starts, 0);
    assert_eq!(exact.stats().unwrap().handler_starts, 0);
    let mut request = record(NativeId::RequestModel, 2, 0);
    assert_eq!(exact.call(&mut request).0, NativeCallStatus::Ok);
    assert_eq!(request.returns, [0; 8]);
    for ready in [false, true] {
        if ready {
            assert_eq!(
                exact.advance(Duration::from_millis(1)),
                NativeCallStatus::Ok
            );
        }
        let mut query = record(NativeId::HasModelLoaded, 1, 1);
        assert_eq!(exact.call(&mut query).0, NativeCallStatus::Ok);
        assert_eq!(query.arguments, args);
        assert_eq!(&query.returns[1..], &[0; 7]);
        assert_eq!(
            decode_returns(NativeReturnKind::Bool, &query.returns, 1),
            Ok(NativeReturnValue::Bool(ready))
        );
    }
}

#[test]
fn admission_bound_and_fault_isolation() {
    let q = fibers::Scheduler::default();
    q.spawn(|| panic!("fixture fault")).unwrap();
    q.spawn(|| Step::Sleep(Duration::MAX)).unwrap();
    for _ in 2..256 {
        q.spawn(|| Step::Done).unwrap();
    }
    assert!(q.spawn(|| Step::Done).is_none());
    let now = Instant::now();
    assert_eq!(q.dispatch(1, now), Err(Status::CallbackFault));
    for frame in 2..=16 {
        assert_eq!(q.dispatch(frame, now), Ok(16));
    }
    assert_eq!(q.dispatch(17, now), Ok(0));
}

#[test]
fn unload_during_slice_discards_late_yield() {
    use std::sync::mpsc::channel;
    let mut p = plugin();
    let state = p.host_state.clone();
    let (started, ready) = channel();
    let (release, resume) = channel();
    let timeout = Duration::from_secs(5);
    let id = state
        .fibers
        .spawn(move || {
            started.send(()).unwrap();
            resume.recv_timeout(timeout).unwrap();
            Step::Yield
        })
        .unwrap();
    let pending = state
        .fibers
        .spawn(|| panic!("pending slice ran after unload"))
        .unwrap();
    let owner = p.owner.clone();
    let lane = std::thread::spawn(move || {
        assert!(owner.enter());
        let result = state.fibers.dispatch(1, Instant::now());
        owner.leave();
        result
    });
    ready.recv_timeout(timeout).unwrap();
    assert!(p
        .unload(0, Duration::ZERO)
        .unwrap_err()
        .contains("draining owner"));
    assert!(!p.unloaded);
    release.send(()).unwrap();
    assert_eq!(lane.join().unwrap(), Ok(1));
    p.unload(0, timeout).unwrap();
    assert!(!p.host_state.fibers.cancel(id));
    assert!(!p.host_state.fibers.cancel(pending));
    assert_eq!(
        p.host_state.fibers.dispatch(2, Instant::now()),
        Err(Status::Quiescing)
    );
}

#[test]
fn reload_50_cycles_two_generations_peer() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Callback {
        outstanding: Arc<AtomicUsize>,
        _owner: Arc<Owner>,
    }
    impl Drop for Callback {
        fn drop(&mut self) {
            self.outstanding.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let outstanding = Arc::new(AtomicUsize::new(0));
    let make_token = |owner: &Arc<Owner>| {
        outstanding.fetch_add(1, Ordering::SeqCst);
        Callback { outstanding: outstanding.clone(), _owner: owner.clone() }
    };
    let mut peer = plugin();
    let peer_ticks = Arc::new(AtomicUsize::new(0));
    let ticks = peer_ticks.clone();
    peer.host_state.fibers.spawn(move || {
        ticks.fetch_add(1, Ordering::SeqCst);
        Step::Yield
    }).unwrap();
    let now = Instant::now();
    let mut owner_refs = Vec::new();
    let mut state_refs = Vec::new();
    let mut registrations = 0;
    for cycle in 0..55 {
        for generation in 0..2 {
            let mut p = plugin();
            let owner = Arc::new(p.owner.clone());
            owner_refs.push(Arc::downgrade(&owner));
            state_refs.push(Arc::downgrade(&p.host_state));
            let calls = Arc::new(AtomicUsize::new(0));
            let nested = Arc::new(AtomicUsize::new(0));
            let weak = Arc::downgrade(&p.host_state);
            let token = make_token(&owner);
            let seen = calls.clone();
            let child_calls = nested.clone();
            let child_outstanding = outstanding.clone();
            let child_owner = owner.clone();
            let mut step = 0;
            let first = p.host_state.fibers.spawn(move || {
                let _keep = &token;
                seen.fetch_add(1, Ordering::SeqCst);
                step += 1;
                match step {
                    1 => {
                        child_outstanding.fetch_add(1, Ordering::SeqCst);
                        let child_token = Callback {
                            outstanding: child_outstanding.clone(), _owner: child_owner.clone()
                        };
                        let child_seen = child_calls.clone();
                        weak.upgrade().unwrap().fibers.spawn(move || {
                            let _keep = &child_token;
                            child_seen.fetch_add(1, Ordering::SeqCst);
                            Step::Done
                        }).unwrap();
                        Step::Yield
                    }
                    2 => Step::Sleep(Duration::from_millis(20)),
                    _ => Step::Sleep(Duration::from_secs(60000)),
                }
            }).unwrap();
            let token = make_token(&owner);
            let cancelled = p.host_state.fibers.spawn(move || {
                let _keep = &token;
                Step::Sleep(Duration::from_secs(60000))
            }).unwrap();
            let token = make_token(&owner);
            let late = p.host_state.fibers.spawn(move || {
                let _keep = &token;
                Step::Sleep(Duration::from_secs(60000))
            }).unwrap();
            assert_eq!(p.host_state.fibers.dispatch(1, now), Ok(3));
            assert_eq!(nested.load(Ordering::SeqCst), 0, "child ran in creation frame");
            assert!(p.host_state.fibers.cancel(cancelled));
            if generation == 1 {
                let token = make_token(&owner);
                p.host_state.fibers.spawn(move || {
                    let _keep = &token;
                    panic!("reload fixture fault")
                }).unwrap();
                assert_eq!(p.host_state.fibers.dispatch(2, now), Err(Status::CallbackFault));
            } else {
                assert_eq!(p.host_state.fibers.dispatch(2, now), Ok(2));
            }
            assert_eq!(nested.load(Ordering::SeqCst), 1);
            assert_eq!(p.host_state.fibers.dispatch(3, now + Duration::from_millis(19)), Ok(0));
            assert_eq!(p.host_state.fibers.dispatch(4, now + Duration::from_millis(20)), Ok(1));
            assert_eq!(calls.load(Ordering::SeqCst), 3);
            p.unload(0, Duration::from_secs(1)).unwrap();
            for id in [first, cancelled, late] {
                registrations += usize::from(p.host_state.fibers.cancel(id));
            }
            assert_eq!(registrations, 0, "retired registration remained");
            assert_eq!(p.host_state.fibers.dispatch(100, now + Duration::from_secs(100000)), Err(Status::Quiescing));
            assert_eq!(calls.load(Ordering::SeqCst), 3, "stale callback executed");
            assert!(p.host_state.fibers.spawn(|| Step::Done).is_none());
            drop(p);
            drop(owner);
            assert_eq!(outstanding.load(Ordering::SeqCst), 0);
            assert_eq!(peer.synthetic_tick((cycle * 2 + generation + 1) as u64), Status::Ok);
        }
        if cycle == 4 || cycle == 54 {
            let (private_bytes, process_threads) = process_pressure();
            let retained_owners = owner_refs.iter().filter(|w| w.strong_count() != 0).count();
            let retained_states = state_refs.iter().filter(|w| w.strong_count() != 0).count();
            assert_eq!((retained_owners, retained_states), (0, 0));
            println!("RUST_SAMPLE phase={} cycles={} workers=0 callbacks={} registrations={} retained_owners={} retained_states={} private_bytes={} process_threads={} peer_ticks={}",
                if cycle == 4 { "warmup" } else { "after_reload" },
                if cycle == 4 { 5 } else { 50 }, outstanding.load(Ordering::SeqCst),
                registrations, retained_owners, retained_states, private_bytes, process_threads,
                peer_ticks.load(Ordering::SeqCst));
        }
    }
    assert_eq!(peer_ticks.load(Ordering::SeqCst), 110);
    peer.unload(0, Duration::from_secs(1)).unwrap();
    assert_eq!(peer.synthetic_tick(111), Status::Quiescing);
    let (private_bytes, process_threads) = process_pressure();
    println!("RUST_SAMPLE phase=final_drain cycles=50 workers=0 callbacks=0 registrations=0 retained_owners=0 retained_states=0 private_bytes={private_bytes} process_threads={process_threads} peer_ticks=110");
}

#[test]
fn non_yielding_subprocess_entry() {
    if std::env::var("SENTINEL_NIGHT_NONYIELD").as_deref() != Ok("1") {
        return;
    }
    let q = fibers::Scheduler::default();
    q.spawn(|| {
        use std::io::Write;
        println!("ENTERED rust_non_yielding_callback");
        std::io::stdout().flush().unwrap();
        loop { std::hint::spin_loop(); }
    }).unwrap();
    q.dispatch(1, Instant::now()).unwrap();
    panic!("non-yielding callback returned");
}

#[cfg(windows)]
fn process_pressure() -> (usize, usize) {
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        cb: u32, faults: u32, peak_working: usize, working: usize,
        peak_paged: usize, paged: usize, peak_nonpaged: usize, nonpaged: usize,
        pagefile: usize, peak_pagefile: usize, private_bytes: usize,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ThreadEntry {
        size: u32, usage: u32, id: u32, owner: u32, base_priority: i32, delta: i32, flags: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(process: *mut std::ffi::c_void, memory: *mut Memory, size: u32) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut std::ffi::c_void;
        fn Thread32First(snapshot: *mut std::ffi::c_void, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut std::ffi::c_void, entry: *mut ThreadEntry) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    let mut memory = Memory { cb: std::mem::size_of::<Memory>() as u32, ..Default::default() };
    let mut entry = ThreadEntry { size: std::mem::size_of::<ThreadEntry>() as u32, ..Default::default() };
    let mut threads = 0;
    unsafe {
        assert_ne!(K32GetProcessMemoryInfo(GetCurrentProcess(), &mut memory, std::mem::size_of::<Memory>() as u32), 0);
        let snapshot = CreateToolhelp32Snapshot(4, 0);
        assert_ne!(snapshot as isize, -1);
        assert_ne!(Thread32First(snapshot, &mut entry), 0);
        loop {
            if entry.owner == std::process::id() { threads += 1; }
            entry.size = std::mem::size_of::<ThreadEntry>() as u32;
            if Thread32Next(snapshot, &mut entry) == 0 { break; }
        }
        assert_ne!(CloseHandle(snapshot), 0);
    }
    (memory.private_bytes, threads)
}

#[cfg(not(windows))]
fn process_pressure() -> (usize, usize) { (0, 0) }
