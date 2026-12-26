use sentinel_plugin_abi::{
    CommandHandle, HOST_STATUS_BOUNDS, HOST_STATUS_DUPLICATE, HOST_STATUS_INVALID_ARG,
    HOST_STATUS_NOT_FOUND, HOST_STATUS_OK, HOST_STATUS_PANIC, GTA6_NATIVE_GETTER_RVA,
};
use sentinel_plugin_host::commands::CommandRegistry;
use sentinel_plugin_host::{
    host_execute_command, host_native_call_readonly, host_register_command,
    host_unregister_command, HostState,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

unsafe extern "C-unwind" fn echo_cmd(
    _ctx: *mut c_void,
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    if args_len > out_len || (args_len > 0 && (args_ptr.is_null() || out_ptr.is_null())) {
        return HOST_STATUS_BOUNDS;
    }
    if args_len > 0 {
        unsafe { std::ptr::copy_nonoverlapping(args_ptr, out_ptr, args_len) };
    }
    HOST_STATUS_OK
}

#[test]
fn register_execute_unregister_via_c_api() {
    let state = HostState::new();
    let ctx = Arc::as_ptr(&state) as *mut c_void;
    let name = b"sentinel_echo";
    let mut handle: CommandHandle = 0;
    let rc = unsafe {
        host_register_command(ctx, name.as_ptr(), name.len(), Some(echo_cmd), std::ptr::null_mut(), &mut handle)
    };
    assert_eq!(rc, HOST_STATUS_OK);
    assert_ne!(handle, 0);

    let args = b"hi";
    let mut out = [0u8; 8];
    let rc = unsafe {
        host_execute_command(ctx, name.as_ptr(), name.len(), args.as_ptr(), args.len(), out.as_mut_ptr(), out.len())
    };
    assert_eq!(rc, HOST_STATUS_OK);
    assert_eq!(&out[..2], b"hi");

    let rc = unsafe { host_unregister_command(ctx, handle) };
    assert_eq!(rc, HOST_STATUS_OK);
    let rc = unsafe {
        host_execute_command(ctx, name.as_ptr(), name.len(), args.as_ptr(), args.len(), out.as_mut_ptr(), out.len())
    };
    assert_eq!(rc, HOST_STATUS_NOT_FOUND);
}

#[test]
fn duplicate_unknown_bounds_via_c_api() {
    let state = HostState::new();
    let ctx = Arc::as_ptr(&state) as *mut c_void;
    let name = b"dup";
    let mut h1: CommandHandle = 0;
    let mut h2: CommandHandle = 0;
    assert_eq!(unsafe { host_register_command(ctx, name.as_ptr(), name.len(), Some(echo_cmd), std::ptr::null_mut(), &mut h1) }, HOST_STATUS_OK);
    assert_eq!(unsafe { host_register_command(ctx, name.as_ptr(), name.len(), Some(echo_cmd), std::ptr::null_mut(), &mut h2) }, HOST_STATUS_DUPLICATE);

    let missing = b"missing";
    let mut out = [0u8; 1];
    assert_eq!(unsafe { host_execute_command(ctx, missing.as_ptr(), missing.len(), std::ptr::null(), 0, out.as_mut_ptr(), 1) }, HOST_STATUS_NOT_FOUND);

    let long = vec![b'a'; 65];
    let mut h3: CommandHandle = 0;
    assert_eq!(unsafe { host_register_command(ctx, long.as_ptr(), long.len(), Some(echo_cmd), std::ptr::null_mut(), &mut h3) }, HOST_STATUS_BOUNDS);

    let args = [0u8; 4097];
    assert_eq!(unsafe { host_execute_command(ctx, name.as_ptr(), name.len(), args.as_ptr(), args.len(), out.as_mut_ptr(), 1) }, HOST_STATUS_BOUNDS);
    // null out_handle / null cb
    assert_eq!(unsafe { host_register_command(ctx, name.as_ptr(), name.len(), Some(echo_cmd), std::ptr::null_mut(), std::ptr::null_mut()) }, HOST_STATUS_INVALID_ARG);
    assert_eq!(unsafe { host_register_command(ctx, b"ok2".as_ptr(), 3, None, std::ptr::null_mut(), &mut h3) }, HOST_STATUS_INVALID_ARG);
}

#[test]
fn unregister_idempotent_via_c_api() {
    let state = HostState::new();
    let ctx = Arc::as_ptr(&state) as *mut c_void;
    let name = b"temp";
    let mut h: CommandHandle = 0;
    assert_eq!(unsafe { host_register_command(ctx, name.as_ptr(), name.len(), Some(echo_cmd), std::ptr::null_mut(), &mut h) }, HOST_STATUS_OK);
    assert_eq!(unsafe { host_unregister_command(ctx, h) }, HOST_STATUS_OK);
    assert_eq!(unsafe { host_unregister_command(ctx, h) }, HOST_STATUS_OK);
    assert_eq!(unsafe { host_unregister_command(ctx, 999999) }, HOST_STATUS_OK);
}

struct GetterCmdCtx {
    title_base: usize,
    host_ctx: *mut c_void,
}
unsafe impl Send for GetterCmdCtx {}
unsafe impl Sync for GetterCmdCtx {}

unsafe extern "C-unwind" fn sentinel_getter_cmd(
    cmd_ctx: *mut c_void,
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    // args layout for test: u64 script_ctx_value (little-endian) when args_len==8, else null.
    let c = unsafe { &*(cmd_ctx as *const GetterCmdCtx) };
    let mut script_ctx_val: u64 = 0;
    let script_ctx_ptr: *mut c_void = if args_len == 8 && !args_ptr.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(args_ptr, (&mut script_ctx_val as *mut u64).cast::<u8>(), 8);
            (&mut script_ctx_val as *mut u64).cast()
        }
    } else {
        return HOST_STATUS_INVALID_ARG;
    };
    let mut args = [0u64; 1];
    let mut ret = [0u64; 1];
    let code = unsafe {
        host_native_call_readonly(
            c.host_ctx,
            c.title_base,
            GTA6_NATIVE_GETTER_RVA,
            script_ctx_ptr,
            args.as_mut_ptr(),
            ret.as_mut_ptr(),
            1,
            1,
        )
    };
    if code != 0 {
        return code;
    }
    if out_len < 8 || out_ptr.is_null() {
        return HOST_STATUS_BOUNDS;
    }
    unsafe { std::ptr::copy_nonoverlapping((&ret[0] as *const u64).cast::<u8>(), out_ptr, 8) };
    HOST_STATUS_OK
}

#[test]
fn plugin_command_cannot_supply_script_context_to_retired_native() {
    let state = HostState::new();
    let ctx = Arc::as_ptr(&state) as *mut c_void;
    let _vm = sentinel_plugin_host::invoker::VmDrainGuard::enter(); // simulate VM/drainer thread
    let title_base = 0x1000;
    let cmd_ctx = Box::new(GetterCmdCtx { title_base, host_ctx: ctx });
    let cmd_ctx_ptr = Box::into_raw(cmd_ctx) as *mut c_void;

    let name = b"sentinel_getter";
    let mut handle: CommandHandle = 0;
    let rc = unsafe {
        host_register_command(ctx, name.as_ptr(), name.len(), Some(sentinel_getter_cmd), cmd_ctx_ptr, &mut handle)
    };
    assert_eq!(rc, HOST_STATUS_OK);

    let mut script_ctx: u64 = 0xA76010000;
    let args = unsafe { std::slice::from_raw_parts((&mut script_ctx as *mut u64).cast::<u8>(), 8) };
    let mut out = [0xa5u8; 8];
    let rc = unsafe { host_execute_command(ctx, name.as_ptr(), name.len(), args.as_ptr(), args.len(), out.as_mut_ptr(), out.len()) };
    assert_eq!(rc, HOST_STATUS_INVALID_ARG);
    assert_eq!(out, [0xa5; 8]);
    assert_eq!(state.invoker.pending_len(), 0);

    // cleanup
    assert_eq!(unsafe { host_unregister_command(ctx, handle) }, HOST_STATUS_OK);
    unsafe { drop(Box::from_raw(cmd_ctx_ptr as *mut GetterCmdCtx)); }
}

#[test]
fn plugin_command_rejects_bad_script_ctx() {
    let state = HostState::new();
    let ctx = Arc::as_ptr(&state) as *mut c_void;
    let _vm = sentinel_plugin_host::invoker::VmDrainGuard::enter(); // simulate VM/drainer thread
    let title_base = 0x1000;
    let cmd_ctx = Box::into_raw(Box::new(GetterCmdCtx { title_base, host_ctx: ctx })) as *mut c_void;
    let name = b"sentinel_getter_bad";
    let mut handle: CommandHandle = 0;
    assert_eq!(unsafe { host_register_command(ctx, name.as_ptr(), name.len(), Some(sentinel_getter_cmd), cmd_ctx, &mut handle) }, HOST_STATUS_OK);
    // args_len != 8 => command returns INVALID_ARG (and does not call native)
    let mut out = [0u8; 8];
    let rc = unsafe { host_execute_command(ctx, name.as_ptr(), name.len(), std::ptr::null(), 0, out.as_mut_ptr(), out.len()) };
    assert_eq!(rc, HOST_STATUS_INVALID_ARG);
    unsafe { host_unregister_command(ctx, handle); drop(Box::from_raw(cmd_ctx as *mut GetterCmdCtx)); }
}

unsafe extern "C-unwind" fn panicking_cmd(_ctx: *mut c_void, _a: *const u8, _al: usize, _o: *mut u8, _ol: usize) -> i32 {
    panic!("boom");
}

#[test]
fn panic_containment_via_c_api() {
    let state = HostState::new();
    let ctx = Arc::as_ptr(&state) as *mut c_void;
    let name = b"boom";
    let mut handle: CommandHandle = 0;
    assert_eq!(unsafe { host_register_command(ctx, name.as_ptr(), name.len(), Some(panicking_cmd), std::ptr::null_mut(), &mut handle) }, HOST_STATUS_OK);
    let mut out = [0u8; 1];
    let rc = unsafe { host_execute_command(ctx, name.as_ptr(), name.len(), std::ptr::null(), 0, out.as_mut_ptr(), 1) };
    assert_eq!(rc, HOST_STATUS_PANIC);
    // registry remains usable
    let ok = b"ok";
    let mut h2: CommandHandle = 0;
    assert_eq!(unsafe { host_register_command(ctx, ok.as_ptr(), ok.len(), Some(echo_cmd), std::ptr::null_mut(), &mut h2) }, HOST_STATUS_OK);
    let rc = unsafe { host_execute_command(ctx, ok.as_ptr(), ok.len(), std::ptr::null(), 0, out.as_mut_ptr(), 1) };
    assert_eq!(rc, HOST_STATUS_OK);
}

struct ReentrantCtx {
    state: *const HostState,
    handle: AtomicU32, // lower 32 bits not enough; use AtomicU64 via two? simpler: store in UnsafeCell
}

struct ReentrantCtx2 {
    reg: *const CommandRegistry,
    handle: CommandHandle,
    saw_ok: AtomicU32,
}
unsafe impl Send for ReentrantCtx2 {}
unsafe impl Sync for ReentrantCtx2 {}

unsafe extern "C-unwind" fn reentrant_unregister_cmd(ctx: *mut c_void, _a: *const u8, _al: usize, _o: *mut u8, _ol: usize) -> i32 {
    let c = unsafe { &*(ctx as *const ReentrantCtx2) };
    let reg = unsafe { &*c.reg };
    let code = reg.unregister(c.handle);
    c.saw_ok.store((code == HOST_STATUS_OK) as u32, Ordering::SeqCst);
    HOST_STATUS_OK
}

#[test]
fn no_deadlock_on_reentrant_unregister() {
    let state = HostState::new();
    let reg_ptr = &state.commands as *const CommandRegistry;
    let c = Arc::new(ReentrantCtx2 { reg: reg_ptr, handle: 0, saw_ok: AtomicU32::new(0) });
    let c_ptr = Arc::as_ptr(&c) as *mut c_void;
    let name = b"self_unreg";
    let mut handle: CommandHandle = 0;
    let rc = unsafe { host_register_command(Arc::as_ptr(&state) as *mut c_void, name.as_ptr(), name.len(), Some(reentrant_unregister_cmd), c_ptr, &mut handle) };
    assert_eq!(rc, HOST_STATUS_OK);
    unsafe { (*(Arc::as_ptr(&c) as *mut ReentrantCtx2)).handle = handle; }
    let mut out = [0u8; 0];
    let rc = unsafe { host_execute_command(Arc::as_ptr(&state) as *mut c_void, name.as_ptr(), name.len(), std::ptr::null(), 0, out.as_mut_ptr(), 0) };
    assert_eq!(rc, HOST_STATUS_OK);
    assert_eq!(c.saw_ok.load(Ordering::SeqCst), 1);
    assert!(!state.commands.contains_name("self_unreg"));
}


