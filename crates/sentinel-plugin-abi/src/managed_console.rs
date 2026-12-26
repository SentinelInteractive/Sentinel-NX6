//! Append-only console tail for the managed host table.
//!
//! `HostApiV3` preserves the complete 128-byte `HostApiV1` prefix and the
//! 168-byte `HostApiV2` native tail, then adds a separately versioned console
//! extension at offsets 168..208. A host that advertises only the V1 or V2
//! prefix remains usable exactly as before: consumers must gate every tail
//! read on the advertised `v1.prefix_size`, and a missing console tail means
//! the managed console service is Unsupported, never a fabricated state.
//!
//! The console callbacks are process-global host services, not per-owner
//! work. `console_ctx` is therefore passed through verbatim for symmetry
//! with the other tails but may be null for a stateless host implementation.
//! Callback return values are stable host status codes (`HOST_STATUS_*`,
//! numerically aligned with the managed `NativeCallStatus` values).

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};
use core::ptr;

use crate::{ABI_VERSION_V1, AbiError, HostApiV2, read_header};

pub const CONSOLE_HOST_EXTENSION_VERSION_V1: u32 = 1;
pub const HOST_API_V3_SIZE: usize = 208;

/// Queue one bounded UTF-8 console output line. The buffer is borrowed only
/// for the call; implementations must copy what they retain. Returns
/// `HOST_STATUS_OK` when the line was accepted by the bounded host queue.
pub type ConsolePrintV1Fn =
    unsafe extern "system" fn(ctx: *mut c_void, msg_ptr: *const u8, msg_len: usize) -> i32;

/// Read the real published console-open state. On `HOST_STATUS_OK` writes
/// exactly 0 or 1 to `out_is_open`; on any other status the output is not
/// published and must be ignored by the caller.
pub type ConsoleIsOpenV1Fn =
    unsafe extern "system" fn(ctx: *mut c_void, out_is_open: *mut u8) -> i32;

/// Queue an open (`open == 1`) or close (`open == 0`) request for the host
/// UI thread that owns the console. Returns `HOST_STATUS_OK` when the
/// request was accepted into the thread-safe queue; acceptance does not
/// change the published open state until the UI thread applies it. Any
/// other `open` byte is `HOST_STATUS_INVALID_ARG`.
pub type ConsoleRequestOpenV1Fn = unsafe extern "system" fn(ctx: *mut c_void, open: u8) -> i32;

/// HostApiV1 + HostApiV2 native tail + append-only console tail. Set
/// `v2.v1.prefix_size` and `console_size` to [`host_api_v3_prefix()`], keep
/// `v2.v1.version = ABI_VERSION_V1`, and retain the earlier tails unchanged.
/// The native tail fields may remain empty; the console service is captured
/// independently of the native callbacks.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApiV3 {
    pub v2: HostApiV2,
    pub console_version: u32,
    pub console_size: u32,
    pub console_ctx: *mut c_void,
    pub console_print: Option<ConsolePrintV1Fn>,
    pub console_is_open: Option<ConsoleIsOpenV1Fn>,
    pub console_request_open: Option<ConsoleRequestOpenV1Fn>,
}

pub const fn host_api_v3_prefix() -> u32 {
    HOST_API_V3_SIZE as u32
}

/// Read and validate the console extension using only the advertised prefix.
/// A 128-byte V1 or 168-byte V2 host is rejected before any console-tail
/// bytes are read. A usable extension requires the exact console version, a
/// size covering this layout, and all three console callbacks. The native
/// tail callbacks are not required here.
///
/// # Safety
/// A non-null pointer must be readable for the eight-byte ABI header and,
/// once its version and prefix are accepted, for [`HOST_API_V3_SIZE`] bytes
/// containing valid `HostApiV3` field representations. The storage must not
/// change during the read. Callback and context lifetimes remain the
/// caller's responsibility.
pub unsafe fn read_host_api_v3(host: *const crate::HostApiV1) -> Result<HostApiV3, AbiError> {
    if host.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(host.cast::<u8>()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    if (prefix as usize) < HOST_API_V3_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: prefix,
            need: HOST_API_V3_SIZE as u32,
        });
    }
    let raw_ptr = host.cast::<HostApiV3>();
    let console_version = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).console_version)) };
    if console_version != CONSOLE_HOST_EXTENSION_VERSION_V1 {
        return Err(AbiError::BadVersion(console_version));
    }
    let console_size = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).console_size)) };
    if (console_size as usize) < HOST_API_V3_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: console_size,
            need: HOST_API_V3_SIZE as u32,
        });
    }
    let raw = unsafe { ptr::read_unaligned(raw_ptr) };
    if raw.console_print.is_none()
        || raw.console_is_open.is_none()
        || raw.console_request_open.is_none()
    {
        return Err(AbiError::MissingRequired);
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{HostApiV1, host_api_v1_prefix, host_api_v2_prefix};
    use core::ffi::c_void;

    unsafe extern "system" fn dummy_print(_: *mut c_void, _: *const u8, _: usize) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_is_open(_: *mut c_void, out: *mut u8) -> i32 {
        if !out.is_null() {
            unsafe { *out = 0 };
        }
        0
    }

    unsafe extern "system" fn dummy_request_open(_: *mut c_void, _: u8) -> i32 {
        0
    }

    fn console_host() -> HostApiV3 {
        HostApiV3 {
            v2: HostApiV2 {
                v1: HostApiV1 {
                    version: ABI_VERSION_V1,
                    prefix_size: host_api_v3_prefix(),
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
                native_version: crate::NATIVE_HOST_EXTENSION_VERSION_V1,
                native_size: host_api_v2_prefix(),
                native_ctx: core::ptr::null_mut(),
                call_native: None,
                poll_native: None,
                cancel_native: None,
            },
            console_version: CONSOLE_HOST_EXTENSION_VERSION_V1,
            console_size: host_api_v3_prefix(),
            console_ctx: core::ptr::null_mut(),
            console_print: Some(dummy_print),
            console_is_open: Some(dummy_is_open),
            console_request_open: Some(dummy_request_open),
        }
    }

    #[test]
    fn layout_is_append_only_after_v2() {
        assert_eq!(size_of::<HostApiV3>(), HOST_API_V3_SIZE);
        assert_eq!(align_of::<HostApiV3>(), 8);
        assert_eq!(offset_of!(HostApiV3, v2), 0);
        assert_eq!(offset_of!(HostApiV3, console_version), 168);
        assert_eq!(offset_of!(HostApiV3, console_size), 172);
        assert_eq!(offset_of!(HostApiV3, console_ctx), 176);
        assert_eq!(offset_of!(HostApiV3, console_print), 184);
        assert_eq!(offset_of!(HostApiV3, console_is_open), 192);
        assert_eq!(offset_of!(HostApiV3, console_request_open), 200);
        assert_eq!(size_of::<Option<ConsolePrintV1Fn>>(), 8);
    }

    #[test]
    fn rejects_null_and_short_prefixes_before_tail_access() {
        #[repr(C)]
        struct Header {
            version: u32,
            prefix_size: u32,
        }

        assert_eq!(
            unsafe { read_host_api_v3(core::ptr::null()) }.err(),
            Some(AbiError::Null)
        );
        let mut header = Header {
            version: 2,
            prefix_size: host_api_v3_prefix(),
        };
        assert_eq!(
            unsafe { read_host_api_v3((&header as *const Header).cast()) }.err(),
            Some(AbiError::BadVersion(2)),
        );
        header.version = ABI_VERSION_V1;
        for short in [host_api_v1_prefix(), host_api_v2_prefix()] {
            header.prefix_size = short;
            assert_eq!(
                unsafe { read_host_api_v3((&header as *const Header).cast()) }.err(),
                Some(AbiError::PrefixTooSmall {
                    got: short,
                    need: HOST_API_V3_SIZE as u32,
                }),
            );
        }
    }

    #[test]
    fn validates_console_tail_header_and_callbacks() {
        let mut api = console_host();
        api.console_version = 2;
        assert_eq!(
            unsafe { read_host_api_v3((&api as *const HostApiV3).cast::<HostApiV1>()) }.err(),
            Some(AbiError::BadVersion(2)),
        );
        api.console_version = CONSOLE_HOST_EXTENSION_VERSION_V1;
        api.console_size = HOST_API_V3_SIZE as u32 - 1;
        assert_eq!(
            unsafe { read_host_api_v3((&api as *const HostApiV3).cast::<HostApiV1>()) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: HOST_API_V3_SIZE as u32 - 1,
                need: HOST_API_V3_SIZE as u32,
            }),
        );
        api.console_size = host_api_v3_prefix();
        for missing in 0..3 {
            let mut incomplete = api;
            match missing {
                0 => incomplete.console_print = None,
                1 => incomplete.console_is_open = None,
                _ => incomplete.console_request_open = None,
            }
            assert_eq!(
                unsafe { read_host_api_v3((&incomplete as *const HostApiV3).cast::<HostApiV1>()) }
                    .err(),
                Some(AbiError::MissingRequired),
            );
        }
        assert!(
            unsafe { read_host_api_v3((&api as *const HostApiV3).cast::<HostApiV1>()) }.is_ok()
        );
    }

    #[test]
    fn accepts_console_only_host_and_future_prefixes() {
        // The console host above has no native callbacks and a null console
        // context: the console extension is independent of the native tail.
        let mut api = console_host();
        api.v2.v1.prefix_size += 8;
        api.console_size += 8;
        let mut bytes = [0u8; HOST_API_V3_SIZE + 1];
        let unaligned = unsafe { bytes.as_mut_ptr().add(1).cast::<HostApiV3>() };
        unsafe { core::ptr::write_unaligned(unaligned, api) };
        let read = unsafe { read_host_api_v3(unaligned.cast::<HostApiV1>()) }.unwrap();
        assert_eq!(read.v2.v1.prefix_size, host_api_v3_prefix() + 8);
        assert_eq!(read.console_size, host_api_v3_prefix() + 8);
        assert!(read.console_print.is_some());
        assert!(read.v2.call_native.is_none());
    }
}
