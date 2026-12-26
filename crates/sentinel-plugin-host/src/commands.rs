//! Per-plugin command service. The raw ABI retains its byte and concurrency
//! contract; typed Rust handlers use schemas and commit bounded output on success.
//!
//! ```
//! use sentinel_plugin_host::{HostState, commands::{CommandSpec, DispatchStatus, OutputKind}};
//! let host = HostState::new();
//! let mut spec = CommandSpec::new("ping", "Check the host command service.");
//! spec.output.kind = OutputKind::Text;
//! spec.output.fixed_len = Some(4);
//! host.commands.register_typed(spec, |_, output| {
//!     output.write(b"pong").unwrap();
//!     0
//! }).unwrap();
//! let result = host.commands.execute_line(host.commands.owner(), b"ping", 4);
//! assert_eq!(result.status, DispatchStatus::Ok);
//! assert_eq!(result.bytes, b"pong");
//! ```
mod browser;
pub mod console_io;
mod editor;
mod execution;
mod registry;
mod schema;

pub use browser::*;
pub use editor::*;
pub use execution::*;
pub use registry::*;
pub use schema::*;

use sentinel_plugin_abi::{
    COMMAND_ARGS_MAX, COMMAND_NAME_MAX, COMMAND_OUT_MAX, HOST_STATUS_BOUNDS,
    HOST_STATUS_INVALID_ARG,
};

fn validate_name(name: &str) -> Result<(), i32> {
    if name.is_empty() || name.len() > COMMAND_NAME_MAX {
        return Err(HOST_STATUS_BOUNDS);
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return Err(HOST_STATUS_INVALID_ARG);
    }
    Ok(())
}

fn validate_args(
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> Result<(), i32> {
    if args_len > COMMAND_ARGS_MAX || out_len > COMMAND_OUT_MAX {
        return Err(HOST_STATUS_BOUNDS);
    }
    if args_len > 0 && args_ptr.is_null() {
        return Err(HOST_STATUS_INVALID_ARG);
    }
    if out_len > 0 && out_ptr.is_null() {
        return Err(HOST_STATUS_INVALID_ARG);
    }
    Ok(())
}

pub fn validate_name_bytes(name_ptr: *const u8, name_len: usize) -> Result<String, i32> {
    if name_len == 0 || name_len > COMMAND_NAME_MAX {
        return Err(HOST_STATUS_BOUNDS);
    }
    if name_ptr.is_null() {
        return Err(HOST_STATUS_INVALID_ARG);
    }
    let bytes = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
    let name = std::str::from_utf8(bytes).map_err(|_| HOST_STATUS_INVALID_ARG)?;
    validate_name(name)?;
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_plugin_abi::{
        CommandHandle, HOST_STATUS_DUPLICATE, HOST_STATUS_NOT_FOUND, HOST_STATUS_OK,
        HOST_STATUS_PANIC,
    };
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    unsafe extern "C-unwind" fn ok_cmd(
        _ctx: *mut c_void,
        args_ptr: *const u8,
        args_len: usize,
        out_ptr: *mut u8,
        out_len: usize,
    ) -> i32 {
        if out_len > 0 && !out_ptr.is_null() {
            unsafe {
                *out_ptr = b'O';
            }
        }
        let _ = (args_ptr, args_len);
        0
    }

    #[test]
    fn register_execute_unregister() {
        let reg = CommandRegistry::new();
        let h = reg
            .register("sentinel_getter", ok_cmd, std::ptr::null_mut())
            .unwrap();
        let mut out = [0u8; 8];
        let code = reg.execute(
            "sentinel_getter",
            std::ptr::null(),
            0,
            out.as_mut_ptr(),
            out.len(),
        );
        assert_eq!(code, 0);
        assert_eq!(out[0], b'O');
        assert_eq!(reg.unregister(h), HOST_STATUS_OK);
        let code = reg.execute(
            "sentinel_getter",
            std::ptr::null(),
            0,
            out.as_mut_ptr(),
            out.len(),
        );
        assert_eq!(code, HOST_STATUS_NOT_FOUND);
    }

    #[test]
    fn duplicate_and_unknown_and_bounds() {
        let reg = CommandRegistry::new();
        reg.register("a", ok_cmd, std::ptr::null_mut()).unwrap();
        let e = reg
            .register("a", ok_cmd, std::ptr::null_mut())
            .err()
            .unwrap();
        assert_eq!(e, HOST_STATUS_DUPLICATE);
        let mut out = [0u8; 1];
        assert_eq!(
            reg.execute("missing", std::ptr::null(), 0, out.as_mut_ptr(), 1),
            HOST_STATUS_NOT_FOUND
        );
        let long = "x".repeat(COMMAND_NAME_MAX + 1);
        let e = reg
            .register(&long, ok_cmd, std::ptr::null_mut())
            .err()
            .unwrap();
        assert_eq!(e, HOST_STATUS_BOUNDS);
        assert_eq!(
            reg.execute(
                "a",
                std::ptr::null(),
                COMMAND_ARGS_MAX + 1,
                out.as_mut_ptr(),
                1
            ),
            HOST_STATUS_BOUNDS
        );
    }

    #[test]
    fn unregister_idempotent() {
        let reg = CommandRegistry::new();
        let h = reg.register("x", ok_cmd, std::ptr::null_mut()).unwrap();
        assert_eq!(reg.unregister(h), HOST_STATUS_OK);
        assert_eq!(reg.unregister(h), HOST_STATUS_OK);
        assert_eq!(reg.unregister(9999), HOST_STATUS_OK);
    }

    unsafe extern "C-unwind" fn panicking_cmd(
        _ctx: *mut c_void,
        _a: *const u8,
        _al: usize,
        _o: *mut u8,
        _ol: usize,
    ) -> i32 {
        panic!("boom");
    }

    #[test]
    fn panic_contained() {
        let reg = CommandRegistry::new();
        reg.register("boom", panicking_cmd, std::ptr::null_mut())
            .unwrap();
        let mut out = [0u8; 1];
        let code = reg.execute("boom", std::ptr::null(), 0, out.as_mut_ptr(), 1);
        assert_eq!(code, HOST_STATUS_PANIC);
        // registry still usable
        reg.register("ok", ok_cmd, std::ptr::null_mut()).unwrap();
        assert_eq!(
            reg.execute("ok", std::ptr::null(), 0, out.as_mut_ptr(), 1),
            0
        );
    }

    struct ReentrantCtx {
        reg: *const CommandRegistry,
        handle: CommandHandle,
        saw_ok: AtomicU32,
    }
    unsafe impl Send for ReentrantCtx {}
    unsafe impl Sync for ReentrantCtx {}

    unsafe extern "C-unwind" fn reentrant_unregister_cmd(
        ctx: *mut c_void,
        _a: *const u8,
        _al: usize,
        _o: *mut u8,
        _ol: usize,
    ) -> i32 {
        let ctx = unsafe { &*(ctx as *const ReentrantCtx) };
        let reg = unsafe { &*ctx.reg };
        let code = reg.unregister(ctx.handle);
        ctx.saw_ok
            .store((code == HOST_STATUS_OK) as u32, Ordering::SeqCst);
        HOST_STATUS_OK
    }

    #[test]
    fn execute_does_not_hold_lock_blocking_unregister() {
        let reg = Arc::new(CommandRegistry::new());
        // We'll register, then call a command that unregisters itself (by handle) - this must not deadlock
        // because execute releases lock before callback.
        let placeholder: CommandHandle = 0;
        let ctx = Arc::new(ReentrantCtx {
            reg: Arc::as_ptr(&reg),
            handle: placeholder,
            saw_ok: AtomicU32::new(0),
        });
        // register with temporary; then patch handle by re-registering not possible. Instead register then set handle via a second command.
        // Easier: register and capture handle in a Box leaked for test lifetime.
        let ctx_ptr = Arc::as_ptr(&ctx) as *mut c_void;
        let h = reg
            .register("self_unreg", reentrant_unregister_cmd, ctx_ptr)
            .unwrap();
        // SAFETY: test-only; we know ctx is Arc-owned and lives for test.
        unsafe {
            let m = Arc::as_ptr(&ctx) as *mut ReentrantCtx;
            (*m).handle = h;
        }
        let mut out = [0u8; 0];
        let code = reg.execute("self_unreg", std::ptr::null(), 0, out.as_mut_ptr(), 0);
        assert_eq!(code, HOST_STATUS_OK);
        assert_eq!(ctx.saw_ok.load(Ordering::SeqCst), 1);
        assert!(!reg.contains_name("self_unreg"));
    }
}
