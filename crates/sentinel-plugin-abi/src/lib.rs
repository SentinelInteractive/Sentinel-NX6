#![no_std]

use core::ffi::c_void;
use core::mem::{align_of, size_of};
use core::ptr;

pub mod facade;
pub mod managed_console;
pub mod managed_native;
pub mod spawn;
pub mod world;

#[cfg(test)]
mod spawn_tests;

pub use facade::{
    FACADE_HOST_EXTENSION_VERSION_V1, FACADE_MAX_PAYLOAD_BYTES_V1, FACADE_WORD_COUNT_V1,
    FacadeCallV1Fn, FacadeDrawKindV1, FacadeFocusV1, FacadeOperationV1, HOST_API_V5_SIZE,
    HostApiV5, host_api_v5_prefix, read_host_api_v5,
};
pub use managed_console::{
    CONSOLE_HOST_EXTENSION_VERSION_V1, ConsoleIsOpenV1Fn, ConsolePrintV1Fn, ConsoleRequestOpenV1Fn,
    HOST_API_V3_SIZE, HostApiV3, host_api_v3_prefix, read_host_api_v3,
};
pub use managed_native::{
    CallNativeV1Fn, CancelNativeV1Fn, HOST_API_V2_SIZE, HostApiV2, NATIVE_COMPLETION_V1_SIZE,
    NATIVE_COMPLETION_VERSION_V1, NATIVE_HOST_EXTENSION_VERSION_V1, NATIVE_REQUEST_V1_SIZE,
    NATIVE_REQUEST_VERSION_V1, NativeCompletionV1, NativeRequestIdV1, NativeRequestStateV1,
    PollNativeV1Fn, SYNTHETIC_NATIVE_SIGNATURES_V1, SyntheticNativeSignatureV1, host_api_v2_prefix,
    read_host_api_v2,
};
pub use spawn::*;
pub use world::*;

pub const ABI_VERSION_V1: u32 = 1;
pub const ABI_HEADER_BYTES: usize = 8;

/// Unnamed historical diagnostic target; not a production capability.
/// Evidence: rph-integration/gta6-native-allowlist.md, reference section.
pub const GTA6_NATIVE_GETTER_RVA: u32 = 0x3182920;
pub const GTA6_NATIVE_MAX_ARGS: u32 = 8;
pub const GTA6_NATIVE_MAX_RET: u32 = 8;

pub type CommandHandle = u64;
pub const COMMAND_NAME_MAX: usize = 64;
pub const COMMAND_ARGS_MAX: usize = 4096;
pub const COMMAND_OUT_MAX: usize = 4096;

/// Command callback. Returns 0 on success, nonzero on failure.
/// `cmd_ctx` is the opaque pointer supplied at registration.
/// `args_ptr/args_len` is the caller-supplied argument buffer (UTF-8/bytes, host does not interpret).
/// `out_ptr/out_len` is the caller-supplied output buffer.
pub type CommandFn = unsafe extern "C-unwind" fn(
    cmd_ctx: *mut c_void,
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32;

pub type RegisterCommandFn = unsafe extern "C" fn(
    host_ctx: *mut c_void,
    name_ptr: *const u8,
    name_len: usize,
    cb: Option<CommandFn>,
    cmd_ctx: *mut c_void,
    out_handle: *mut CommandHandle,
) -> i32;

pub type UnregisterCommandFn =
    unsafe extern "C" fn(host_ctx: *mut c_void, handle: CommandHandle) -> i32;

pub type ExecuteCommandFn = unsafe extern "C" fn(
    host_ctx: *mut c_void,
    name_ptr: *const u8,
    name_len: usize,
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32;

// Host command/native status codes (stable ABI surface).
pub const HOST_STATUS_OK: i32 = 0;
pub const HOST_STATUS_INVALID_ARG: i32 = -1;
pub const HOST_STATUS_NOT_FOUND: i32 = -2;
pub const HOST_STATUS_DUPLICATE: i32 = -3;
pub const HOST_STATUS_BOUNDS: i32 = -4;
pub const HOST_STATUS_PANIC: i32 = -5;
pub const HOST_STATUS_UNSUPPORTED: i32 = -6;
pub const HOST_STATUS_BAD_STATE: i32 = -7;
// Invoker/native-call extension status codes (stable ABI surface).
// -10 timeout: queued work will not start. An admitted call may already have
// executed or may still be running; its result is discarded. This is not safe
// evidence for a retry, and does not establish quiescence for unload.
pub const HOST_STATUS_TIMEOUT: i32 = -10;
// -11 cancelled (cancel_all/unload): queued work will not start. Admitted work
// cannot be interrupted; its result is discarded and cancellation completes
// when the call returns (unless the caller times out first). Do not infer that
// the call was not executed or retry on that assumption.
pub const HOST_STATUS_CANCELLED: i32 = -11;
// -12 would deadlock: invoke called from VM/drainer thread.
pub const HOST_STATUS_WOULD_DEADLOCK: i32 = -12;
// -13 wrong thread: native_call_readonly/drain called off VM/drainer thread.
pub const HOST_STATUS_WRONG_THREAD: i32 = -13;
// -14 bad signature: arg_count/ret_count do not match the allowlisted RVA signature.
pub const HOST_STATUS_BAD_SIGNATURE: i32 = -14;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeCtx {
    pub args: *mut u64,
    pub ret: *mut u64,
    pub arg_count: u32,
    pub ret_count: u32,
}

pub type NativeCallReadonlyFn = unsafe extern "C" fn(
    ctx: *mut c_void,
    title_base: usize,
    target_rva: u32,
    script_ctx: *mut c_void,
    args: *mut u64,
    ret: *mut u64,
    arg_count: u32,
    ret_count: u32,
) -> i32;

/// Enqueue a native call and wait for VM-thread execution.
/// `script_ctx == null` means "use live VM script context captured by hook".
/// Returns HOST_STATUS_OK on success (ret buffer filled), or timeout/bounds/error.
/// Arguments are copied on enqueue; only HOST_STATUS_OK writes `out_ret`.
/// Timeout/cancellation prevents later admission of queued work, but cannot
/// interrupt admitted native work or undo its effects. Neither permits an
/// automatic retry. The host must quiesce active work before releasing state.
/// A non-null `script_ctx` must remain valid until admitted work quiesces,
/// including after a timeout; it is a borrowed pointer, not a retained context.
pub type InvokeNativeFn = unsafe extern "C" fn(
    host_ctx: *mut c_void,
    target_rva: u32,
    script_ctx: *mut c_void,
    args_ptr: *const u64,
    arg_count: u32,
    out_ret: *mut u64,
    ret_count: u32,
    timeout_ms: u32,
) -> i32;

/// Drain pending invoke requests on the VM thread. Called by the 0x8B hook.
/// `live_script_ctx` is the captured live script context for this VM tick.
/// Returns the number completed without timeout/cancellation, including native
/// errors. This is not an execution count or a quiescence indicator.
pub type DrainNativeInvokesFn = unsafe extern "C" fn(
    host_ctx: *mut c_void,
    live_script_ctx: *mut c_void,
    title_base: usize,
) -> u32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApiV1 {
    pub version: u32,
    pub prefix_size: u32,
    pub log: Option<unsafe extern "C" fn(ctx: *mut c_void, msg_ptr: *const u8, msg_len: usize)>,
    pub ctx: *mut c_void,
    pub title_base: usize,
    pub title_path_ptr: *const u16,
    pub title_path_len: usize,
    pub original_hash: [u8; 32],
    /// v1 extension (prefix-gated): read-only native call. May be None.
    pub native_call_readonly: Option<NativeCallReadonlyFn>,
    /// v1 command-registry extension (prefix-gated). May be None.
    pub register_command: Option<RegisterCommandFn>,
    pub unregister_command: Option<UnregisterCommandFn>,
    pub execute_command: Option<ExecuteCommandFn>,
    /// v1 VM-thread native invoker extension (prefix-gated). May be None.
    pub invoke_native: Option<InvokeNativeFn>,
    pub drain_native_invokes: Option<DrainNativeInvokesFn>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LoggerApiV1 {
    pub version: u32,
    pub prefix_size: u32,
    pub name: *const core::ffi::c_char,
    pub on_load: Option<unsafe extern "C" fn(host: *const HostApiV1) -> i32>,
    pub on_tick: Option<unsafe extern "C" fn(frame: u64) -> i32>,
    pub on_present: Option<unsafe extern "C" fn(frame: u64, host_present_returned: u8) -> i32>,
    pub on_unload: Option<unsafe extern "C" fn(reason: u32) -> i32>,
}

pub const HOST_API_V1_SIZE: usize = size_of::<HostApiV1>();
pub const LOGGER_API_V1_SIZE: usize = size_of::<LoggerApiV1>();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiError {
    Null,
    BadVersion(u32),
    PrefixTooSmall { got: u32, need: u32 },
    MissingRequired,
}

#[derive(Clone, Copy)]
pub struct LoggerApiV1View {
    pub raw: LoggerApiV1,
}

pub unsafe fn read_header(ptr: *const u8) -> (u32, u32) {
    let mut version = 0u32;
    let mut prefix = 0u32;
    unsafe {
        ptr::copy_nonoverlapping(ptr, (&mut version as *mut u32).cast(), size_of::<u32>());
        ptr::copy_nonoverlapping(
            ptr.add(size_of::<u32>()),
            (&mut prefix as *mut u32).cast(),
            size_of::<u32>(),
        );
    }
    (version, prefix)
}

pub unsafe fn read_logger_api_v1(ptr: *const LoggerApiV1) -> Result<LoggerApiV1View, AbiError> {
    if ptr.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(ptr.cast::<u8>()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    if (prefix as usize) < LOGGER_API_V1_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: prefix,
            need: LOGGER_API_V1_SIZE as u32,
        });
    }
    let raw = unsafe { ptr::read_unaligned(ptr) };
    if raw.name.is_null() || raw.on_load.is_none() || raw.on_unload.is_none() {
        return Err(AbiError::MissingRequired);
    }
    Ok(LoggerApiV1View { raw })
}

pub unsafe fn read_host_api_v1(ptr: *const HostApiV1) -> Result<HostApiV1, AbiError> {
    if ptr.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(ptr.cast::<u8>()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    if (prefix as usize) < HOST_API_V1_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: prefix,
            need: HOST_API_V1_SIZE as u32,
        });
    }
    Ok(unsafe { ptr::read_unaligned(ptr) })
}

pub const fn host_api_v1_prefix() -> u32 {
    HOST_API_V1_SIZE as u32
}
pub const fn logger_api_v1_prefix() -> u32 {
    LOGGER_API_V1_SIZE as u32
}

const _: () = {
    assert!(ABI_HEADER_BYTES == 8);
    assert!(size_of::<u32>() == 4);
    assert!(align_of::<HostApiV1>() == align_of::<usize>());
    assert!(align_of::<LoggerApiV1>() == align_of::<usize>());
    assert!(size_of::<NativeCtx>() == 24);
    assert!(align_of::<NativeCtx>() == align_of::<usize>());
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<HostApiV1>() == 128);
    assert!(align_of::<HostApiV1>() == 8);
    assert!(core::mem::offset_of!(HostApiV1, version) == 0);
    assert!(core::mem::offset_of!(HostApiV1, prefix_size) == 4);
    assert!(core::mem::offset_of!(HostApiV1, log) == 8);
    assert!(core::mem::offset_of!(HostApiV1, ctx) == 16);
    assert!(core::mem::offset_of!(HostApiV1, title_base) == 24);
    assert!(core::mem::offset_of!(HostApiV1, title_path_ptr) == 32);
    assert!(core::mem::offset_of!(HostApiV1, title_path_len) == 40);
    assert!(core::mem::offset_of!(HostApiV1, original_hash) == 48);
    assert!(core::mem::offset_of!(HostApiV1, native_call_readonly) == 80);
    assert!(core::mem::offset_of!(HostApiV1, register_command) == 88);
    assert!(core::mem::offset_of!(HostApiV1, unregister_command) == 96);
    assert!(core::mem::offset_of!(HostApiV1, execute_command) == 104);
    assert!(core::mem::offset_of!(HostApiV1, invoke_native) == 112);
    assert!(core::mem::offset_of!(HostApiV1, drain_native_invokes) == 120);
};

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn native_ctx_layout() {
        assert_eq!(offset_of!(NativeCtx, args), 0);
        assert_eq!(offset_of!(NativeCtx, ret), 8);
        assert_eq!(offset_of!(NativeCtx, arg_count), 16);
        assert_eq!(offset_of!(NativeCtx, ret_count), 20);
        assert_eq!(size_of::<NativeCtx>(), 24);
    }

    #[test]
    fn host_layout_v1() {
        assert_eq!(offset_of!(HostApiV1, version), 0);
        assert_eq!(offset_of!(HostApiV1, prefix_size), 4);
        assert_eq!(offset_of!(HostApiV1, log), 8);
        assert_eq!(offset_of!(HostApiV1, native_call_readonly), 80);
        assert!(HOST_API_V1_SIZE > 56);
        assert!(
            offset_of!(HostApiV1, register_command) > offset_of!(HostApiV1, native_call_readonly)
        );
        assert!(
            offset_of!(HostApiV1, execute_command) >= offset_of!(HostApiV1, unregister_command)
        );
    }

    #[test]
    fn logger_layout_v1() {
        assert_eq!(offset_of!(LoggerApiV1, version), 0);
        assert_eq!(offset_of!(LoggerApiV1, prefix_size), 4);
        assert_eq!(offset_of!(LoggerApiV1, name), 8);
        assert!(size_of::<LoggerApiV1>() >= 48);
    }

    unsafe extern "C" fn dummy_load(_: *const HostApiV1) -> i32 {
        0
    }
    unsafe extern "C" fn dummy_unload(_: u32) -> i32 {
        0
    }

    #[test]
    fn read_logger_rejects_bad_version_and_small_prefix() {
        let mut api = LoggerApiV1 {
            version: 2,
            prefix_size: logger_api_v1_prefix(),
            name: c"n".as_ptr(),
            on_load: Some(dummy_load),
            on_tick: None,
            on_present: None,
            on_unload: Some(dummy_unload),
        };
        let e = unsafe { read_logger_api_v1(&api as *const _) }
            .err()
            .unwrap();
        assert_eq!(e, AbiError::BadVersion(2));
        api.version = 1;
        api.prefix_size = 8;
        let e = unsafe { read_logger_api_v1(&api as *const _) }
            .err()
            .unwrap();
        assert_eq!(
            e,
            AbiError::PrefixTooSmall {
                got: 8,
                need: LOGGER_API_V1_SIZE as u32
            }
        );
    }

    #[test]
    fn read_host_rejects_small_prefix_before_field_access() {
        let host = HostApiV1 {
            version: 1,
            prefix_size: 24,
            log: None,
            ctx: core::ptr::null_mut(),
            title_base: 0x1234,
            title_path_ptr: core::ptr::null(),
            title_path_len: 0,
            original_hash: [0; 32],
            native_call_readonly: None,
            register_command: None,
            unregister_command: None,
            execute_command: None,
            invoke_native: None,
            drain_native_invokes: None,
        };
        let e = unsafe { read_host_api_v1(&host as *const _) }
            .err()
            .unwrap();
        assert_eq!(
            e,
            AbiError::PrefixTooSmall {
                got: 24,
                need: HOST_API_V1_SIZE as u32
            }
        );
    }

    unsafe extern "system" fn dummy_call_native(
        _: *mut c_void,
        _: *mut managed_native::NativeCallV1,
        _: *mut NativeRequestIdV1,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_poll_native(
        _: *mut c_void,
        _: *const NativeRequestIdV1,
        _: *mut NativeCompletionV1,
    ) -> i32 {
        0
    }

    fn native_host() -> HostApiV2 {
        HostApiV2 {
            v1: HostApiV1 {
                version: ABI_VERSION_V1,
                prefix_size: host_api_v2_prefix(),
                log: None,
                ctx: core::ptr::null_mut(),
                title_base: 0,
                title_path_ptr: core::ptr::null(),
                title_path_len: 0,
                original_hash: [0; 32],
                native_call_readonly: None,
                register_command: None,
                unregister_command: None,
                execute_command: None,
                invoke_native: None,
                drain_native_invokes: None,
            },
            native_version: NATIVE_HOST_EXTENSION_VERSION_V1,
            native_size: host_api_v2_prefix(),
            native_ctx: core::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
            call_native: Some(dummy_call_native),
            poll_native: Some(dummy_poll_native),
            cancel_native: Some(dummy_poll_native),
        }
    }

    #[test]
    fn read_native_host_rejects_null_and_v1_header_before_tail_access() {
        #[repr(C)]
        struct Header {
            version: u32,
            prefix_size: u32,
        }

        assert_eq!(
            unsafe { read_host_api_v2(core::ptr::null()) }.err(),
            Some(AbiError::Null),
        );
        let mut header = Header {
            version: 2,
            prefix_size: host_api_v2_prefix(),
        };
        assert_eq!(
            unsafe { read_host_api_v2((&header as *const Header).cast()) }.err(),
            Some(AbiError::BadVersion(2)),
        );
        header.version = ABI_VERSION_V1;
        header.prefix_size = host_api_v1_prefix();
        assert_eq!(
            unsafe { read_host_api_v2((&header as *const Header).cast()) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: 128,
                need: 168
            }),
        );
    }

    #[test]
    fn read_native_host_validates_tail_header_and_callbacks() {
        let mut api = native_host();
        api.native_version = 2;
        assert_eq!(
            unsafe { read_host_api_v2((&api as *const HostApiV2).cast()) }.err(),
            Some(AbiError::BadVersion(2)),
        );
        api.native_version = NATIVE_HOST_EXTENSION_VERSION_V1;
        api.native_size = 167;
        assert_eq!(
            unsafe { read_host_api_v2((&api as *const HostApiV2).cast()) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: 167,
                need: 168
            }),
        );
        api.native_size = host_api_v2_prefix();
        for missing in 0..4 {
            let mut incomplete = api;
            match missing {
                0 => incomplete.native_ctx = core::ptr::null_mut(),
                1 => incomplete.call_native = None,
                2 => incomplete.poll_native = None,
                _ => incomplete.cancel_native = None,
            }
            assert_eq!(
                unsafe { read_host_api_v2((&incomplete as *const HostApiV2).cast()) }.err(),
                Some(AbiError::MissingRequired),
            );
        }
        assert!(unsafe { read_host_api_v2((&api as *const HostApiV2).cast()) }.is_ok());
    }

    #[test]
    fn read_native_host_accepts_unaligned_and_future_prefixes() {
        let mut api = native_host();
        api.v1.prefix_size += 8;
        api.native_size += 8;
        let mut bytes = [0u8; HOST_API_V2_SIZE + 1];
        let unaligned = unsafe { bytes.as_mut_ptr().add(1).cast::<HostApiV2>() };
        unsafe { core::ptr::write_unaligned(unaligned, api) };
        let read = unsafe { read_host_api_v2(unaligned.cast()) }.unwrap();
        assert_eq!(read.v1.prefix_size, 176);
        assert_eq!(read.native_size, 176);
        assert_eq!(read.native_ctx, api.native_ctx);
    }
}
