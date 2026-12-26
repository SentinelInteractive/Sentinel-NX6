//! Manual COM hosting of the .NET Framework 4.8 CLR via `mscoree.dll`.
//!
//! Vtable slots below were verified against the `windows` crate metadata
//! for `Win32_System_ClrHosting` (itself generated from the Windows SDK
//! `metahost.h`/`mscoree.h` IDL):
//! IUnknown QueryInterface/AddRef/Release = 0/1/2,
//! `ICLRMetaHost::GetRuntime` = 3, `ICLRRuntimeInfo::GetInterface` = 9,
//! `ICorRuntimeHost::Start` = 10, `ICLRRuntimeHost::Start` = 3,
//! `ICLRRuntimeHost::ExecuteInDefaultAppDomain` = 11.
//!
//! Startup sequence, mirroring the documented hosting flow:
//! `CLRCreateInstance(CLSID_CLRMetaHost, IID_ICLRMetaHost)` ->
//! `GetRuntime(L"v4.0.30319", IID_ICLRRuntimeInfo)` ->
//! `GetInterface(CLSID_CorRuntimeHost, IID_ICorRuntimeHost)` and
//! `GetInterface(CLSID_CLRRuntimeHost, IID_ICLRRuntimeHost)` ->
//! `ICorRuntimeHost::Start` ->
//! `ICLRRuntimeHost::ExecuteInDefaultAppDomain(bootstrap,
//! "Sentinel.Managed.Bootstrap.Entry", "Init", hex(bridge))`.
//!
//! Once `Start` succeeds the two runtime-host interfaces are resident:
//! their owning guards are forgotten and the pointers are kept in
//! [`ResidentClr`] without any release path. Nothing in this crate ever
//! calls `Stop`. The metahost/runtime-info shims are transient and are
//! released normally; `mscoree.dll` itself stays loaded.

#[cfg(not(all(windows, target_arch = "x86_64")))]
use crate::BridgeV1;

#[cfg(not(all(windows, target_arch = "x86_64")))]
use std::path::Path;

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) struct ResidentClr {
    _resident: (),
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn start_bootstrap(
    _bootstrap: &Path,
    _bridge: *mut BridgeV1,
) -> Result<ResidentClr, String> {
    Err(format!(
        "sentinel-plugin-dotnet-host requires Windows x64 (.NET Framework 4.8); \
         current target_os={} target_arch={}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use imp::{ResidentClr, start_bootstrap};

#[cfg(all(windows, target_arch = "x86_64"))]
mod imp {
    use crate::{BOOTSTRAP_METHOD_NAME, BOOTSTRAP_TYPE_NAME, BridgeV1, CLR_RUNTIME_VERSION};
    use std::ffi::c_void;
    use std::iter::once;
    use std::mem;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    /// Resident runtime-host pointers. Intentionally never released and
    /// never used after startup except as proof of residency, which is
    /// why moving them between threads is sound.
    pub(crate) struct ResidentClr {
        cor_runtime_host: *mut c_void,
        clr_runtime_host: *mut c_void,
        mscoree_module: *mut c_void,
    }

    // SAFETY: the pointers are never dereferenced, released, or stopped
    // after `start_bootstrap` returns; sharing the inert handles between
    // threads cannot race with any access.
    unsafe impl Send for ResidentClr {}
    unsafe impl Sync for ResidentClr {}

    impl std::fmt::Debug for ResidentClr {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("ResidentClr")
                .field(
                    "cor_runtime_host",
                    &format_args!("{:p}", self.cor_runtime_host),
                )
                .field(
                    "clr_runtime_host",
                    &format_args!("{:p}", self.clr_runtime_host),
                )
                .field("mscoree_module", &format_args!("{:p}", self.mscoree_module))
                .finish()
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Guid {
        Guid {
            data1,
            data2,
            data3,
            data4,
        }
    }

    // CLSID_CLRMetaHost / IID_ICLRMetaHost (metahost.h).
    const CLSID_CLR_META_HOST: Guid = guid(
        0x9280_188d,
        0x0e8e,
        0x4867,
        [0xb3, 0x0c, 0x7f, 0xa8, 0x38, 0x84, 0xe8, 0xde],
    );
    const IID_ICLR_META_HOST: Guid = guid(
        0xd332_db9e,
        0xb9b3,
        0x4125,
        [0x82, 0x07, 0xa1, 0x48, 0x84, 0xf5, 0x32, 0x16],
    );
    // IID_ICLRRuntimeInfo (metahost.h).
    const IID_ICLR_RUNTIME_INFO: Guid = guid(
        0xbd39_d1d2,
        0xba2f,
        0x486a,
        [0x89, 0xb0, 0xb4, 0xb0, 0xcb, 0x46, 0x68, 0x91],
    );
    // CLSID_CorRuntimeHost / IID_ICorRuntimeHost (note 6723 vs 6722).
    const CLSID_COR_RUNTIME_HOST: Guid = guid(
        0xcb2f_6723,
        0xab3a,
        0x11d2,
        [0x9c, 0x40, 0x00, 0xc0, 0x4f, 0xa3, 0x0a, 0x3e],
    );
    const IID_ICOR_RUNTIME_HOST: Guid = guid(
        0xcb2f_6722,
        0xab3a,
        0x11d2,
        [0x9c, 0x40, 0x00, 0xc0, 0x4f, 0xa3, 0x0a, 0x3e],
    );
    // CLSID_CLRRuntimeHost / IID_ICLRRuntimeHost (note 06E vs 06C).
    const CLSID_CLR_RUNTIME_HOST: Guid = guid(
        0x90f1_a06e,
        0x7712,
        0x4762,
        [0x86, 0xb5, 0x7a, 0x5e, 0xba, 0x6b, 0xdb, 0x02],
    );
    const IID_ICLR_RUNTIME_HOST: Guid = guid(
        0x90f1_a06c,
        0x7712,
        0x4762,
        [0x86, 0xb5, 0x7a, 0x5e, 0xba, 0x6b, 0xdb, 0x02],
    );

    type Hresult = i32;
    const S_OK: Hresult = 0;
    /// Returned by `Start` when the runtime is already started (possible
    /// on a second backend in the same process); treated as success.
    const S_FALSE: Hresult = 1;

    const SLOT_RELEASE: usize = 2; // IUnknown::Release
    const SLOT_META_HOST_GET_RUNTIME: usize = 3; // ICLRMetaHost::GetRuntime
    const SLOT_RUNTIME_INFO_GET_INTERFACE: usize = 9; // ICLRRuntimeInfo::GetInterface
    const SLOT_COR_RUNTIME_HOST_START: usize = 10; // ICorRuntimeHost::Start
    const SLOT_CLR_RUNTIME_HOST_EXECUTE_IN_DEFAULT: usize = 11; // ICLRRuntimeHost::ExecuteInDefaultAppDomain
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

    type ClrCreateInstanceFn =
        unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> Hresult;
    type MetaHostGetRuntimeFn = unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *const Guid,
        *mut *mut c_void,
    ) -> Hresult;
    type RuntimeInfoGetInterfaceFn = unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        *const Guid,
        *mut *mut c_void,
    ) -> Hresult;
    type CorRuntimeHostStartFn = unsafe extern "system" fn(*mut c_void) -> Hresult;
    type ClrRuntimeHostExecuteInDefaultAppDomainFn = unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        *mut u32,
    ) -> Hresult;
    type UnknownReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(
            lp_file_name: *const u16,
            h_file: *mut c_void,
            dw_flags: u32,
        ) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    /// Owns the shim module reference until the CLR has started. If setup
    /// fails earlier, release it; once the runtime is resident, keep the
    /// module loaded for the rest of the process.
    struct ModuleGuard(*mut c_void);

    impl Drop for ModuleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
    }

    /// Transient shim reference (metahost / runtime-info). Releases on
    /// drop; never used for the resident runtime-host interfaces once
    /// startup succeeds, because those guards are forgotten instead.
    struct ComPtr {
        ptr: *mut c_void,
    }

    impl ComPtr {
        fn new(ptr: *mut c_void) -> Self {
            Self { ptr }
        }

        fn as_raw(&self) -> *mut c_void {
            self.ptr
        }
    }

    impl Drop for ComPtr {
        fn drop(&mut self) {
            unsafe { release(self.ptr) };
        }
    }

    /// Read vtable slot `index` off a COM interface pointer.
    unsafe fn slot<T: Copy>(iface: *mut c_void, index: usize) -> Option<T> {
        if iface.is_null() {
            return None;
        }
        unsafe {
            let vtable = *(iface as *const *const *const c_void);
            if vtable.is_null() {
                return None;
            }
            let slot_ptr = vtable.add(index);
            if (*slot_ptr).is_null() {
                return None;
            }
            Some(ptr::read(slot_ptr.cast::<T>()))
        }
    }

    unsafe fn release(iface: *mut c_void) {
        if iface.is_null() {
            return;
        }
        unsafe {
            if let Some(release_fn) = slot::<UnknownReleaseFn>(iface, SLOT_RELEASE) {
                let _ = release_fn(iface);
            }
        }
    }

    fn check(call: &str, hr: Hresult, out: *mut c_void) -> Result<(), String> {
        if hr == S_OK && !out.is_null() {
            Ok(())
        } else {
            Err(format!(
                "{call} failed: HRESULT 0x{:08x} (out={out:p})",
                hr as u32
            ))
        }
    }

    fn wide_null(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(once(0)).collect()
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(once(0)).collect()
    }

    pub(crate) fn start_bootstrap(
        bootstrap: &Path,
        bridge: *mut BridgeV1,
    ) -> Result<ResidentClr, String> {
        if bridge.is_null() {
            return Err("null BridgeV1 pointer".into());
        }
        let bootstrap_wide = wide_path(bootstrap);
        let version_wide = wide_null(CLR_RUNTIME_VERSION);
        let type_wide = wide_null(BOOTSTRAP_TYPE_NAME);
        let method_wide = wide_null(BOOTSTRAP_METHOD_NAME);
        // Lowercase hex, no 0x prefix; the managed entry parses hex.
        let argument_wide = wide_null(&format!("{:x}", bridge as usize));

        let dll_name = wide_null("mscoree.dll");
        let module_ptr = unsafe {
            LoadLibraryExW(
                dll_name.as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module_ptr.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!(
                "LoadLibraryExW(mscoree.dll, LOAD_LIBRARY_SEARCH_SYSTEM32) failed: GetLastError={err}"
            ));
        }
        let module = ModuleGuard(module_ptr);

        let proc = unsafe { GetProcAddress(module.0, b"CLRCreateInstance\0".as_ptr()) };
        if proc.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!(
                "GetProcAddress(CLRCreateInstance) returned null: GetLastError={err}"
            ));
        }
        let clr_create: ClrCreateInstanceFn = unsafe { mem::transmute(proc) };

        let mut metahost_ptr: *mut c_void = ptr::null_mut();
        let hr =
            unsafe { clr_create(&CLSID_CLR_META_HOST, &IID_ICLR_META_HOST, &mut metahost_ptr) };
        check(
            "CLRCreateInstance(CLSID_CLRMetaHost, IID_ICLRMetaHost)",
            hr,
            metahost_ptr,
        )?;
        let metahost = ComPtr::new(metahost_ptr);

        let get_runtime: MetaHostGetRuntimeFn =
            unsafe { slot(metahost.as_raw(), SLOT_META_HOST_GET_RUNTIME) }
                .ok_or_else(|| "ICLRMetaHost vtable missing GetRuntime (slot 3)".to_string())?;
        let mut runtime_info_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            get_runtime(
                metahost.as_raw(),
                version_wide.as_ptr(),
                &IID_ICLR_RUNTIME_INFO,
                &mut runtime_info_ptr,
            )
        };
        check("ICLRMetaHost::GetRuntime(v4.0.30319)", hr, runtime_info_ptr)?;
        let runtime_info = ComPtr::new(runtime_info_ptr);

        let get_interface: RuntimeInfoGetInterfaceFn =
            unsafe { slot(runtime_info.as_raw(), SLOT_RUNTIME_INFO_GET_INTERFACE) }.ok_or_else(
                || "ICLRRuntimeInfo vtable missing GetInterface (slot 9)".to_string(),
            )?;

        let mut cor_host_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            get_interface(
                runtime_info.as_raw(),
                &CLSID_COR_RUNTIME_HOST,
                &IID_ICOR_RUNTIME_HOST,
                &mut cor_host_ptr,
            )
        };
        check(
            "ICLRRuntimeInfo::GetInterface(CLSID_CorRuntimeHost, IID_ICorRuntimeHost)",
            hr,
            cor_host_ptr,
        )?;
        let cor_host = ComPtr::new(cor_host_ptr);

        let mut clr_host_ptr: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            get_interface(
                runtime_info.as_raw(),
                &CLSID_CLR_RUNTIME_HOST,
                &IID_ICLR_RUNTIME_HOST,
                &mut clr_host_ptr,
            )
        };
        check(
            "ICLRRuntimeInfo::GetInterface(CLSID_CLRRuntimeHost, IID_ICLRRuntimeHost)",
            hr,
            clr_host_ptr,
        )?;
        let clr_host = ComPtr::new(clr_host_ptr);

        // Resolve this while the interface is guarded and before Start. A
        // malformed vtable must not create an avoidable resident-host leak.
        let execute: ClrRuntimeHostExecuteInDefaultAppDomainFn =
            unsafe { slot(clr_host.as_raw(), SLOT_CLR_RUNTIME_HOST_EXECUTE_IN_DEFAULT) }
                .ok_or_else(|| {
                    "ICLRRuntimeHost vtable missing ExecuteInDefaultAppDomain (slot 11)".to_string()
                })?;

        let cor_start: CorRuntimeHostStartFn =
            unsafe { slot(cor_host.as_raw(), SLOT_COR_RUNTIME_HOST_START) }
                .ok_or_else(|| "ICorRuntimeHost vtable missing Start (slot 10)".to_string())?;
        let hr = unsafe { cor_start(cor_host.as_raw()) };
        if hr != S_OK && hr != S_FALSE {
            return Err(format!(
                "ICorRuntimeHost::Start failed: HRESULT 0x{:08x}",
                hr as u32
            ));
        }

        // From here the runtime is started and resident. Forget the
        // owning guards so neither host interface is ever released,
        // even if the entry call below fails.
        let cor_raw = cor_host.ptr;
        let clr_raw = clr_host.ptr;
        let module_raw = module.0;
        mem::forget(cor_host);
        mem::forget(clr_host);
        mem::forget(module);

        let mut return_value: u32 = 0;
        let hr = unsafe {
            execute(
                clr_raw,
                bootstrap_wide.as_ptr(),
                type_wide.as_ptr(),
                method_wide.as_ptr(),
                argument_wide.as_ptr(),
                &mut return_value,
            )
        };
        if hr != S_OK {
            return Err(format!(
                "ICLRRuntimeHost::ExecuteInDefaultAppDomain({BOOTSTRAP_TYPE_NAME}.{BOOTSTRAP_METHOD_NAME}) \
                 failed: HRESULT 0x{:08x}",
                hr as u32
            ));
        }
        if return_value != 0 {
            return Err(format!(
                "{BOOTSTRAP_TYPE_NAME}.{BOOTSTRAP_METHOD_NAME} returned status {}",
                return_value as i32
            ));
        }

        // `metahost` and `runtime_info` drop (release) here on return;
        // both are transient shims, not the resident runtime host.
        Ok(ResidentClr {
            cor_runtime_host: cor_raw,
            clr_runtime_host: clr_raw,
            mscoree_module: module_raw,
        })
    }
}
