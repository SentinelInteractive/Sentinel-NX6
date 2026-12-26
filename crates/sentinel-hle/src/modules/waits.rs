//! The title's `Sleep`, passed to the host with the call's place in the
//! title noted for the frame's waits (`sentinel_gpu::framewaits`): its
//! polls sleep where its render thread ends a frame and where one of its
//! pools has run out, and only the place tells those apart.
#![allow(non_snake_case)]

use super::lifecycle::suspend_trace;
use crate::{HleModule, hle_export, runtime};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading;

/// `Sleep(ms)`: the return address is the place, and it is on the stack
/// only here, before any frame of ours.
#[unsafe(naked)]
extern "system" fn Sleep(_ms: u32) {
    core::arch::naked_asm!("mov rdx, [rsp]", "jmp {from}", from = sym sleep_from)
}

/// `Sleep(ms)` called from `caller`.
extern "system" fn sleep_from(ms: u32, caller: usize) {
    // An offset past the image's end is a caller above the title, and
    // reads as one.
    let place = runtime::main_image()
        .and_then(|base| caller.checked_sub(base))
        .unwrap_or(0);
    // SAFETY: plain wait.
    sentinel_gpu::framewaits::title_sleep(place, ms, || {
        suspend_trace::wait("Sleep", place, ms, || unsafe { Threading::Sleep(ms) })
    });
}

macro_rules! forward_wait {
    ($name:ident($object:ident: $ty:ty, $($arg:ident: $type:ty),+), $timeout:ident) => {
        pub(super) extern "system" fn $name($object: $ty, $($arg: $type),+) -> u32 {
            // SAFETY: forward the title's arguments unchanged to the corresponding API.
            suspend_trace::wait(stringify!($name), $object as usize, $timeout, || unsafe {
                Threading::$name($object, $($arg),+)
            })
        }
    };
}

forward_wait!(WaitForSingleObject(handle: HANDLE, ms: u32), ms);
forward_wait!(WaitForSingleObjectEx(handle: HANDLE, ms: u32, alert: i32), ms);
forward_wait!(WaitForMultipleObjects(count: u32, handles: *const HANDLE, all: i32, ms: u32), ms);
forward_wait!(WaitForMultipleObjectsEx(count: u32, handles: *const HANDLE, all: i32, ms: u32, alert: i32), ms);

macro_rules! forward_signal {
    ($name:ident) => {
        pub(super) extern "system" fn $name(event: HANDLE) -> i32 {
            // SAFETY: forward the title's handle unchanged to the corresponding API.
            suspend_trace::signal(stringify!($name), event as usize, || unsafe {
                Threading::$name(event)
            })
        }
    };
}

forward_signal!(SetEvent);
forward_signal!(ResetEvent);

fn wait_exports(trace: bool) -> Vec<crate::HleExport> {
    let mut exports = vec![hle_export!(Sleep)];
    if trace {
        exports.extend([
            hle_export!(WaitForSingleObject),
            hle_export!(WaitForSingleObjectEx),
            hle_export!(WaitForMultipleObjects),
            hle_export!(WaitForMultipleObjectsEx),
            hle_export!(SetEvent),
            hle_export!(ResetEvent),
        ]);
    }
    exports
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "waits",
        dlls: &["kernel32.dll", "kernelbase.dll", "api-ms-win-core-synch-*"],
        exports: wait_exports(suspend_trace::enabled()),
    }
}

#[test]
fn suspend_signal_exports_are_opt_in_and_forward_win32_results() {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_HANDLE, GetLastError, SetLastError, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let exports = wait_exports(true);
    let signal = |name| {
        assert!(!wait_exports(false).iter().any(|e| e.name == name));
        let export = exports.iter().find(|e| e.name == name).expect("signal export");
        // SAFETY: both Win32 signals take one HANDLE and return a BOOL.
        unsafe { std::mem::transmute::<_, extern "system" fn(HANDLE) -> i32>(export.address) }
    };
    let set = signal("SetEvent");
    let reset = signal("ResetEvent");
    // SAFETY: the manual-reset event stays valid through both zero-time waits.
    unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 1, std::ptr::null());
        assert!(!event.is_null());
        SetLastError(4321);
        assert_ne!(reset(event), 0);
        assert_eq!(GetLastError(), 4321);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
        SetLastError(4321);
        assert_ne!(set(event), 0);
        assert_eq!(GetLastError(), 4321);
        assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
        assert_ne!(CloseHandle(event), 0);
        for call in [set, reset] {
            assert_eq!(call(std::ptr::null_mut()), 0);
            assert_eq!(GetLastError(), ERROR_INVALID_HANDLE);
        }
    }
}

#[test]
fn suspend_wait_preserves_timeout_signal_and_last_error() {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
    let exports = wait_exports(true);
    let single = exports
        .iter()
        .find(|e| e.name == "WaitForSingleObject")
        .unwrap();
    assert!(!wait_exports(false).iter().any(|e| e.name == single.name));
    // SAFETY: use the import ABI and an owned manual-reset event.
    unsafe {
        let wait: extern "system" fn(*mut std::ffi::c_void, u32) -> u32 =
            std::mem::transmute(single.address);
        let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        assert!(!event.is_null());
        assert_eq!(wait(event, 0), WAIT_TIMEOUT);
        assert_ne!(SetEvent(event), 0);
        assert_eq!(wait(event, 50), WAIT_OBJECT_0);
        CloseHandle(event);
        assert_eq!(wait(std::ptr::null_mut(), 0), WAIT_FAILED);
        assert_eq!(GetLastError(), 6);
    }
}
