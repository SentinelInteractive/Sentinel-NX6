//! Resident .NET Framework 4.8 backend for the synthetic managed bridge v1.
//!
//! `NetFxBackend::start` loads `mscoree.dll`, creates the CLR metahost,
//! starts the v4.0.30319 runtime through `ICorRuntimeHost`, then calls
//! `Sentinel.Managed.Bootstrap.Entry.Init` in the default AppDomain through
//! `ICLRRuntimeHost::ExecuteInDefaultAppDomain`. The bootstrap entry receives
//! the hexadecimal address (lowercase, no `0x` prefix) of a heap-stable
//! [`BridgeV1`] and fills its four function pointers. The fifth field,
//! `host_api`, is set by this crate before `Init` and is validated (full
//! prefix, version, title hash, native log sink) by the managed bootstrap.
//!
//! The backend is process-resident by design: dropping it never stops the
//! CLR and never releases the resident runtime-host interfaces, and the
//! bridge allocation itself is leaked on drop so a managed static delegate
//! can never be left pointing at freed native memory. The same applies to
//! the default [`MockHost`](mock::MockHost) created by
//! [`NetFxBackend::start`], which is boxed and leaked before `Init`.
//!
//! `advance`, `unload`, and `inspect` take `&self` and hold no lock across
//! the managed call, so an `unload` issued from another thread while a tick
//! is active reaches the managed bootstrap (which answers
//! `RetainedClosed`) instead of blocking behind the tick. The bridge is
//! immutable after a successful `start` resolves its happens-before edge
//! through the `ExecuteInDefaultAppDomain` return on the starting thread;
//! that invariant is what makes the `Send`/`Sync` impls below sound.

pub(crate) mod clr;
pub mod mock;
pub mod sha256;

use sentinel_plugin_abi::HostApiV1;
use std::fmt;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::ptr;

pub use mock::MockHost;
pub use mock::native;

/// Contract/bridge version shared with the managed bootstrap.
pub const BRIDGE_V1_VERSION: u32 = 1;
/// Alias mirroring the managed contract version name.
pub const CONTRACT_VERSION_V1: u32 = BRIDGE_V1_VERSION;

pub const CLR_RUNTIME_VERSION: &str = "v4.0.30319";
pub const BOOTSTRAP_ASSEMBLY_NAME: &str = "Sentinel.Managed.Bootstrap.dll";
pub const CONTRACT_ASSEMBLY_NAME: &str = "Sentinel.Managed.Contract.dll";
pub const PLUGIN_API_ASSEMBLY_NAME: &str = "Sentinel.PluginApi.dll";
pub const BOOTSTRAP_TYPE_NAME: &str = "Sentinel.Managed.Bootstrap.Entry";
pub const BOOTSTRAP_METHOD_NAME: &str = "Init";

// Managed status codes (managed/ABI.md).
pub const STATUS_OK: i32 = 0;
pub const STATUS_FAULT: i32 = 1;
pub const STATUS_REJECTED: i32 = 2;
pub const STATUS_STALE_TOKEN: i32 = 3;
pub const STATUS_RETAINED_CLOSED: i32 = 4;
pub const STATUS_UNLOADED: i32 = 5;
pub const STATUS_CLEANUP_FAULT: i32 = 6;

/// A failed load, including any retained generation that still needs cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub status: i32,
    /// Present only for `STATUS_RETAINED_CLOSED`, and always nonzero.
    /// Retain this token for `unload` retries and trusted host cleanup
    /// acknowledgement; it does not admit `advance`.
    pub cleanup_token: Option<u64>,
}

// Inspect operations (managed/ABI.md). The managed return value is the
// queried quantity for these operations (a count, or 0/1 for weak-alive),
// not a status code; a stale token is reported as `STATUS_STALE_TOKEN`.
pub const INSPECT_ACTIVE_COUNT: u32 = 0;
pub const INSPECT_WEAK_ALIVE: u32 = 1;
pub const INSPECT_RELEASE_BLOCKED_TICK: u32 = 2;
pub const INSPECT_FIXTURE_TICK_COUNT: u32 = 3;
pub const INSPECT_CLEANUP_ATTEMPT_COUNT: u32 = 4;

/// `Load(ptr UTF8 request, u32 length, out u64 token) -> i32`
pub type BridgeLoadFn =
    unsafe extern "system" fn(request: *const u8, request_len: u32, token: *mut u64) -> i32;
/// `Advance(u64 token, ptr TickV1, ptr StepResultV1) -> i32`
pub type BridgeAdvanceFn =
    unsafe extern "system" fn(token: u64, tick: *const TickV1, result: *mut StepResultV1) -> i32;
/// `Unload(u64 token, u32 timeoutMs) -> i32`
pub type BridgeUnloadFn = unsafe extern "system" fn(token: u64, timeout_ms: u32) -> i32;
/// `Inspect(u64 token, u32 operation) -> i32`
pub type BridgeInspectFn = unsafe extern "system" fn(token: u64, operation: u32) -> i32;

/// Native-to-managed function table filled by `Entry.Init`.
///
/// Windows x64, sequential layout, 8-byte alignment: `size` at 0,
/// `version` at 4, `load` at 8, `advance` at 16, `unload` at 24,
/// `inspect` at 32, `host_api` at 40; 48 bytes total on x64. The managed
/// side writes the four function pointers; this crate owns the allocation
/// (a leaked `Box`) and sets `host_api` before calling `Init`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BridgeV1 {
    pub size: u32,
    pub version: u32,
    pub load: Option<BridgeLoadFn>,
    pub advance: Option<BridgeAdvanceFn>,
    pub unload: Option<BridgeUnloadFn>,
    pub inspect: Option<BridgeInspectFn>,
    pub host_api: *const HostApiV1,
}

impl BridgeV1 {
    pub const VERSION: u32 = BRIDGE_V1_VERSION;

    pub const fn new() -> Self {
        Self {
            size: size_of::<Self>() as u32,
            version: BRIDGE_V1_VERSION,
            load: None,
            advance: None,
            unload: None,
            inspect: None,
            host_api: ptr::null(),
        }
    }

    /// Check size, version, all four function pointers, and `host_api`.
    /// Only pointer presence is checked here; the pointed-to `HostApiV1`
    /// fields (prefix size, version, title hash, log sink) are validated
    /// by the managed bootstrap during `Entry.Init`.
    pub fn validate(&self) -> Result<(), String> {
        let mut missing: Vec<&str> = Vec::new();
        if self.load.is_none() {
            missing.push("load");
        }
        if self.advance.is_none() {
            missing.push("advance");
        }
        if self.unload.is_none() {
            missing.push("unload");
        }
        if self.inspect.is_none() {
            missing.push("inspect");
        }
        if self.size != size_of::<Self>() as u32 {
            return Err(format!(
                "BridgeV1 size mismatch: got {}, expected {}",
                self.size,
                size_of::<Self>()
            ));
        }
        if self.version != BRIDGE_V1_VERSION {
            return Err(format!(
                "BridgeV1 version mismatch: got {}, expected {BRIDGE_V1_VERSION}",
                self.version
            ));
        }
        if self.host_api.is_null() {
            missing.push("host_api");
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "BridgeV1 incomplete after Entry.Init: missing {}",
                missing.join(", ")
            ))
        }
    }
}

impl Default for BridgeV1 {
    fn default() -> Self {
        Self::new()
    }
}

/// One managed tick record (24 bytes): index at 0, delta at 8, flags at 16,
/// reserved at 20.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TickV1 {
    pub index: u64,
    pub delta_seconds: f64,
    pub flags: u32,
    pub reserved: u32,
}

impl TickV1 {
    pub const fn new(index: u64, delta_seconds: f64, flags: u32) -> Self {
        Self {
            index,
            delta_seconds,
            flags,
            reserved: 0,
        }
    }
}

/// Result record written by managed `Advance` (16 bytes): size at 0,
/// status at 4, tick count at 8.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepResultV1 {
    pub size: u32,
    pub status: i32,
    pub tick_count: u64,
}

impl StepResultV1 {
    pub const fn new(status: i32, tick_count: u64) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            status,
            tick_count,
        }
    }
}

impl Default for StepResultV1 {
    fn default() -> Self {
        Self::new(STATUS_OK, 0)
    }
}

pub const BRIDGE_V1_SIZE: u32 = size_of::<BridgeV1>() as u32;
pub const TICK_V1_SIZE: u32 = size_of::<TickV1>() as u32;
pub const STEP_RESULT_V1_SIZE: u32 = size_of::<StepResultV1>() as u32;

const _: () = {
    assert!(size_of::<TickV1>() == 24);
    assert!(core::mem::offset_of!(TickV1, index) == 0);
    assert!(core::mem::offset_of!(TickV1, delta_seconds) == 8);
    assert!(core::mem::offset_of!(TickV1, flags) == 16);
    assert!(core::mem::offset_of!(TickV1, reserved) == 20);
    assert!(size_of::<StepResultV1>() == 16);
    assert!(core::mem::offset_of!(StepResultV1, size) == 0);
    assert!(core::mem::offset_of!(StepResultV1, status) == 4);
    assert!(core::mem::offset_of!(StepResultV1, tick_count) == 8);
};
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<BridgeV1>() == 48);
    assert!(core::mem::offset_of!(BridgeV1, load) == 8);
    assert!(core::mem::offset_of!(BridgeV1, advance) == 16);
    assert!(core::mem::offset_of!(BridgeV1, unload) == 24);
    assert!(core::mem::offset_of!(BridgeV1, inspect) == 32);
    assert!(core::mem::offset_of!(BridgeV1, host_api) == 40);
    assert!(core::mem::align_of::<BridgeV1>() == 8);
};

/// `Completed` step status; the managed boundary returns `STATUS_OK` for it.
/// A step outcome, distinct from every boundary operation status above and
/// never an unload result.
pub const STEP_STATUS_COMPLETED: i32 = 7;

/// Poisoned advance output: an unwritten header fails validation.
const fn poisoned_step_result() -> StepResultV1 {
    StepResultV1 {
        size: u32::MAX,
        status: i32::MIN,
        tick_count: u64::MAX,
    }
}

/// Synthesized Fault step for a callback with no trustworthy record.
fn synthetic_fault_step() -> (i32, StepResultV1) {
    (STATUS_FAULT, StepResultV1::new(STATUS_FAULT, 0))
}

/// Validates size (the only header; no version/kind field) and the managed
/// return/status pairing; anything else becomes a synthesized Fault.
fn checked_step_result(returned: i32, result: &StepResultV1) -> (i32, StepResultV1) {
    if result.size != STEP_RESULT_V1_SIZE {
        return synthetic_fault_step();
    }
    let valid = (returned == STATUS_OK
        && (result.status == STATUS_OK || result.status == STEP_STATUS_COMPLETED))
        || (returned == STATUS_FAULT && result.status == STATUS_FAULT)
        || (returned == STATUS_REJECTED && result.status == STATUS_REJECTED)
        || (returned == STATUS_STALE_TOKEN && result.status == STATUS_STALE_TOKEN);
    if valid {
        (returned, *result)
    } else {
        synthetic_fault_step()
    }
}

/// Runs an advance callback over a poisoned record and validates it.
fn advance_with_callback<F>(call: F, token: u64, tick: TickV1) -> (i32, StepResultV1)
where
    F: FnOnce(u64, *const TickV1, *mut StepResultV1) -> i32,
{
    let mut result = poisoned_step_result();
    let call_result = catch_unwind(AssertUnwindSafe(|| {
        call(
            token,
            &tick as *const TickV1,
            &mut result as *mut StepResultV1,
        )
    }));
    match call_result {
        Ok(code) => checked_step_result(code, &result),
        Err(_) => synthetic_fault_step(),
    }
}

/// Preserves valid load tokens, including cleanup-only failed generations.
fn checked_load_result(code: i32, token: u64) -> Result<u64, LoadError> {
    if code == STATUS_OK || code == STATUS_RETAINED_CLOSED {
        if token == 0 {
            return Err(LoadError {
                status: STATUS_FAULT,
                cleanup_token: None,
            });
        }
        if code == STATUS_OK {
            return Ok(token);
        }
    }
    Err(LoadError {
        status: code,
        cleanup_token: if code == STATUS_RETAINED_CLOSED {
            Some(token)
        } else {
            None
        },
    })
}

/// Runs a load callback (token slot starts at the zero sentinel) and
/// validates its `(code, token)` via `checked_load_result`.
fn load_with_callback<F>(request: &str, call: F) -> Result<u64, LoadError>
where
    F: FnOnce(*const u8, u32, *mut u64) -> i32,
{
    let Ok(request_len) = u32::try_from(request.len()) else {
        return checked_load_result(STATUS_REJECTED, 0);
    };
    let mut token: u64 = 0;
    let call_result = catch_unwind(AssertUnwindSafe(|| {
        call(request.as_ptr(), request_len, &mut token)
    }));
    match call_result {
        Ok(code) => checked_load_result(code, token),
        Err(_) => checked_load_result(STATUS_FAULT, 0),
    }
}

/// Resident .NET Framework backend. See the module docs for the lifetime
/// and threading contract; in short: never stopped, never released, and
/// safe to share between threads once started.
pub struct NetFxBackend {
    bridge: Option<Box<BridgeV1>>,
    _clr: clr::ResidentClr,
    bootstrap: PathBuf,
}

// SAFETY: after `start` returns, the bridge contents are never written by
// this crate again (only the managed bootstrap wrote the function
// pointers, on the starting thread, before `start` returned), the CLR
// host pointers are never dereferenced or released, and every bridge call
// copies immutable records out before crossing. Concurrent `advance` /
// `unload` / `inspect` calls therefore only race on reads of immutable
// native state; active-unload exclusion is the managed bootstrap's job.
unsafe impl Send for NetFxBackend {}
unsafe impl Sync for NetFxBackend {}

/// Accept either the bootstrap assembly file or the managed output
/// directory that contains it (the standalone runner passes its output
/// directory). A missing assembly resolves to the flat candidate path so
/// the not-found error names the expected file.
fn resolve_bootstrap_assembly(bootstrap: &Path) -> PathBuf {
    if bootstrap.is_file() {
        return bootstrap.to_path_buf();
    }
    if bootstrap.is_dir() {
        let candidates = [
            bootstrap.join(BOOTSTRAP_ASSEMBLY_NAME),
            bootstrap.join("net48").join(BOOTSTRAP_ASSEMBLY_NAME),
            bootstrap
                .join("bin")
                .join("Debug")
                .join("net48")
                .join(BOOTSTRAP_ASSEMBLY_NAME),
            bootstrap
                .join("bin")
                .join("Release")
                .join("net48")
                .join(BOOTSTRAP_ASSEMBLY_NAME),
        ];
        for candidate in candidates {
            if candidate.is_file() {
                return candidate;
            }
        }
        return bootstrap.join(BOOTSTRAP_ASSEMBLY_NAME);
    }
    bootstrap.to_path_buf()
}

/// Validate the path before a caller-owned host table is transferred to the
/// process-resident CLR. This is deliberately separate from `start_inner` so
/// `start_with_mock` can reject bad input without first leaking its boxed
/// mock host.
fn validate_bootstrap_path(bootstrap: &Path) -> Result<(), String> {
    if !bootstrap.is_absolute() {
        return Err(format!(
            "bootstrap assembly path must be absolute: {}",
            bootstrap.display()
        ));
    }
    let bootstrap_assembly = resolve_bootstrap_assembly(bootstrap);
    if cfg!(windows) && !bootstrap_assembly.is_file() {
        return Err(format!(
            "bootstrap assembly not found: {}",
            bootstrap_assembly.display()
        ));
    }
    Ok(())
}

impl NetFxBackend {
    /// Start the resident CLR and run `Entry.Init` with a default
    /// [`MockHost`](mock::MockHost) (boxed and leaked, stable address)
    /// installed as the bridge `host_api`.
    ///
    /// `bootstrap` must be absolute: either the bootstrap assembly file
    /// itself, or a managed output directory containing
    /// `Sentinel.Managed.Bootstrap.dll` (searched flat, under `net48/`,
    /// and under `bin/<Debug|Release>/net48/`).
    pub fn start(bootstrap: &Path) -> Result<Self, String> {
        Self::start_with_mock(bootstrap, MockHost::new())
    }

    /// Start with a caller-built mock host. The mock is boxed and leaked
    /// so its `HostApiV1` address stays stable for the process lifetime,
    /// matching the resident-CLR contract.
    pub fn start_with_mock(bootstrap: &Path, mock: MockHost) -> Result<Self, String> {
        // Do all checks that cannot involve the CLR before transferring the
        // mock into its process-lifetime allocation. Once Entry.Init may have
        // observed its HostApiV1, the allocation must remain leaked even when
        // startup later reports an error.
        validate_bootstrap_path(bootstrap)?;
        let boxed = Box::new(mock);
        let host_api = boxed.api();
        std::mem::forget(boxed);
        Self::start_inner(bootstrap, host_api)
    }

    /// Start with an externally supplied `HostApiV1`.
    ///
    /// The pointee must stay valid and unmoved for the rest of the
    /// process: the managed bootstrap retains the pointer and may call
    /// the native log sink through it on later ticks. Only the pointer
    /// itself is null-checked here; prefix size, version, title hash,
    /// and log-sink fields are validated by the managed bootstrap, so a
    /// short-prefix or wrong-title table reaches `Entry.Init` and is
    /// rejected there rather than masked on the native side. Callers
    /// may pass the `HostApiV1` prefix of an appended `HostApiV2` or
    /// `HostApiV3` table; the V1 layout and validation are unchanged,
    /// and each tail is captured only when the advertised prefix and
    /// its own version/size gates pass.
    ///
    /// # Safety
    ///
    /// `host_api` must point to a fully initialized, correctly aligned
    /// [`HostApiV1`] whose table, callback code, callback context, and any
    /// state reachable through that context remain valid and unmoved for the
    /// rest of the process. The callbacks must also be safe for the
    /// concurrent and reentrant calls made by the managed bootstrap.
    pub unsafe fn start_with_host(
        bootstrap: &Path,
        host_api: *const HostApiV1,
    ) -> Result<Self, String> {
        Self::start_inner(bootstrap, host_api)
    }

    fn start_inner(bootstrap: &Path, host_api: *const HostApiV1) -> Result<Self, String> {
        if !bootstrap.is_absolute() {
            return Err(format!(
                "bootstrap assembly path must be absolute: {}",
                bootstrap.display()
            ));
        }
        if host_api.is_null() {
            return Err("host_api pointer is null".into());
        }
        let bootstrap_assembly = resolve_bootstrap_assembly(bootstrap);
        if cfg!(windows) && !bootstrap_assembly.is_file() {
            return Err(format!(
                "bootstrap assembly not found: {}",
                bootstrap_assembly.display()
            ));
        }

        let mut bridge = Box::new(BridgeV1::new());
        bridge.host_api = host_api;
        let bridge_ptr: *mut BridgeV1 = bridge.as_mut();

        match clr::start_bootstrap(&bootstrap_assembly, bridge_ptr) {
            Ok(clr) => match bridge.validate() {
                Ok(()) => Ok(Self {
                    bridge: Some(bridge),
                    _clr: clr,
                    bootstrap: bootstrap_assembly,
                }),
                Err(e) => {
                    // The CLR is resident and Entry.Init may already have
                    // stored delegates derived from this table; leak the
                    // allocation rather than freeing under the runtime.
                    std::mem::forget(bridge);
                    Err(format!("invalid BridgeV1 after Entry.Init: {e}"))
                }
            },
            Err(e) => {
                // Init may have run partially; same leak-on-failure rule.
                std::mem::forget(bridge);
                Err(e)
            }
        }
    }

    /// Resolved bootstrap assembly path actually handed to the CLR.
    pub fn bootstrap_path(&self) -> &Path {
        &self.bootstrap
    }

    pub fn bridge(&self) -> &BridgeV1 {
        self.bridge
            .as_deref()
            .expect("bridge is present until Drop leaks it")
    }

    /// Address handed to the managed bootstrap as lowercase hex.
    pub fn bridge_addr(&self) -> usize {
        self.bridge
            .as_deref()
            .map_or(0, |b| b as *const BridgeV1 as usize)
    }

    /// The `HostApiV1` installed into the bridge before `Entry.Init`.
    pub fn host_api(&self) -> *const HostApiV1 {
        self.bridge().host_api
    }

    /// Loads via the managed callback, preserving the output token for
    /// `STATUS_OK` and for `STATUS_RETAINED_CLOSED` (cleanup-only retained
    /// generation); zero token for either is `(STATUS_FAULT, 0)`, and all
    /// other codes return `(code, 0)`.
    pub fn load_detailed(&mut self, request: &str) -> (i32, u64) {
        match self.load(request) {
            Ok(token) => (STATUS_OK, token),
            Err(error) => (error.status, error.cleanup_token.unwrap_or(0)),
        }
    }

    /// Loads a generation, returning a usable token only on `STATUS_OK`.
    /// A retained failed load returns `LoadError` with its cleanup-only token;
    /// the host must retain it until owner cleanup and unload have finished.
    // The bridge is immutable after startup. BootstrapHost serializes loads under LoadGate.
    pub fn load(&self, request: &str) -> Result<u64, LoadError> {
        let Some(load_fn) = self.bridge().load else {
            return checked_load_result(STATUS_REJECTED, 0);
        };
        load_with_callback(request, |ptr, len, token| unsafe {
            load_fn(ptr, len, token)
        })
    }

    /// Advances one generation; returns the managed code plus the validated
    /// record (unwritten/wrong-header/invalid callbacks become Fault).
    pub fn advance(&self, token: u64, tick: TickV1) -> (i32, StepResultV1) {
        let Some(advance_fn) = self.bridge().advance else {
            return (STATUS_REJECTED, StepResultV1::new(STATUS_REJECTED, 0));
        };
        advance_with_callback(
            |cb_token, tick_ptr, result_ptr| unsafe { advance_fn(cb_token, tick_ptr, result_ptr) },
            token,
            tick,
        )
    }

    /// Unload a generation, waiting at most `timeout_ms` in the managed
    /// bootstrap. Returns the managed status verbatim
    /// (`STATUS_UNLOADED`, `STATUS_RETAINED_CLOSED`, ...). Callable by
    /// reference from any thread, including while a tick is active on
    /// another thread.
    pub fn unload(&self, token: u64, timeout_ms: u32) -> i32 {
        let Some(unload_fn) = self.bridge().unload else {
            return STATUS_REJECTED;
        };
        match catch_unwind(AssertUnwindSafe(|| unsafe { unload_fn(token, timeout_ms) })) {
            Ok(code) => code,
            Err(_) => STATUS_FAULT,
        }
    }

    /// Run a managed inspect operation (`INSPECT_*`). The return value is
    /// the managed result verbatim: a count, a 0/1 weak-alive flag, or a
    /// status code such as `STATUS_STALE_TOKEN`.
    pub fn inspect(&self, token: u64, operation: u32) -> i32 {
        let Some(inspect_fn) = self.bridge().inspect else {
            return STATUS_REJECTED;
        };
        match catch_unwind(AssertUnwindSafe(|| unsafe { inspect_fn(token, operation) })) {
            Ok(code) => code,
            Err(_) => STATUS_FAULT,
        }
    }
}

impl Drop for NetFxBackend {
    fn drop(&mut self) {
        // Resident by design: leak the bridge table (managed delegates
        // may still reference its address), and drop nothing else. The
        // CLR host interfaces in `_clr` are raw pointers with no Drop
        // impl, so they are deliberately never released and the runtime
        // is never stopped.
        if let Some(bridge) = self.bridge.take() {
            std::mem::forget(bridge);
        }
    }
}

impl fmt::Debug for NetFxBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetFxBackend")
            .field("bootstrap", &self.bootstrap)
            .field("bridge_addr", &format_args!("{:#x}", self.bridge_addr()))
            .field("host_api", &format_args!("{:p}", self.host_api()))
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    fn tick() -> TickV1 {
        TickV1::new(0, 0.016, 0)
    }

    fn fault_step() -> (i32, StepResultV1) {
        (STATUS_FAULT, StepResultV1::new(STATUS_FAULT, 0))
    }

    fn load_error(status: i32) -> Result<u64, LoadError> {
        Err(LoadError {
            status,
            cleanup_token: None,
        })
    }

    #[test]
    fn advance_callback_no_write_is_fault() {
        // Callback claims Ok but never writes the poisoned record. Before
        // poisoning this returned (Ok, a pre-initialized Fault record);
        // now it must be a synthesized Fault with no published payload.
        let no_write_ok = advance_with_callback(|_, _, _| STATUS_OK, 11, tick());
        assert_eq!(no_write_ok, fault_step());

        // A no-write Fault return likewise publishes nothing (in
        // particular not the poisoned tick count).
        let no_write_fault = advance_with_callback(|_, _, _| STATUS_FAULT, 11, tick());
        assert_eq!(no_write_fault, fault_step());
    }

    #[test]
    fn advance_wrong_header_size_is_fault() {
        // Plausible payload under a wrong size header: the header is the
        // record's only gate, so every wrong size is a Fault and the
        // payload tick count (9) is not published.
        for size in [
            0,
            STEP_RESULT_V1_SIZE - 1,
            STEP_RESULT_V1_SIZE + 1,
            u32::MAX,
        ] {
            let (code, result) = advance_with_callback(
                move |_, _, result_ptr| unsafe {
                    ptr::write(
                        result_ptr,
                        StepResultV1 {
                            size,
                            status: STATUS_OK,
                            tick_count: 9,
                        },
                    );
                    STATUS_OK
                },
                11,
                tick(),
            );
            assert_eq!((code, result), fault_step(), "size={size}");
        }
    }

    #[test]
    fn advance_invalid_step_status_is_fault() {
        // StepResultV1 has no version field; size and status are validated.
        // RetainedClosed/Unloaded/CleanupFault are unload-boundary codes
        // the managed advance boundary never writes as a step status.
        for status in [
            STATUS_RETAINED_CLOSED,
            STATUS_UNLOADED,
            STATUS_CLEANUP_FAULT,
            STEP_STATUS_COMPLETED + 1,
            -1,
            i32::MIN,
        ] {
            let (code, result) = advance_with_callback(
                move |_, _, result_ptr| unsafe {
                    ptr::write(result_ptr, StepResultV1::new(status, 9));
                    status
                },
                11,
                tick(),
            );
            assert_eq!((code, result), fault_step(), "status={status}");
        }
    }

    #[test]
    fn advance_mismatched_return_code_and_step_status_is_fault() {
        // Correct header and in-set status, but the return code and the
        // record disagree (other than the managed Completed pairing,
        // covered by the positive test): neither halves can be trusted.
        for (returned, status) in [
            (STATUS_OK, STATUS_FAULT),
            (STATUS_FAULT, STATUS_OK),
            (STATUS_OK, STATUS_STALE_TOKEN),
            (STATUS_STALE_TOKEN, STATUS_OK),
            (99, STATUS_OK),
        ] {
            let (code, result) = advance_with_callback(
                move |_, _, result_ptr| unsafe {
                    ptr::write(result_ptr, StepResultV1::new(status, 9));
                    returned
                },
                11,
                tick(),
            );
            assert_eq!(
                (code, result),
                fault_step(),
                "returned={returned} status={status}"
            );
        }
    }

    #[test]
    fn advance_valid_steps_pass_through() {
        // Positive control for every pairing the managed
        // AdvanceBoundary can produce, including Completed (record 7,
        // return Ok) and StaleToken (record and return 3).
        for (returned, status, tick_count) in [
            (STATUS_OK, STATUS_OK, 3_u64),
            (STATUS_OK, STEP_STATUS_COMPLETED, 4),
            (STATUS_FAULT, STATUS_FAULT, 5),
            (STATUS_REJECTED, STATUS_REJECTED, 6),
            (STATUS_STALE_TOKEN, STATUS_STALE_TOKEN, 7),
        ] {
            let expected = StepResultV1::new(status, tick_count);
            let (code, result) = advance_with_callback(
                move |_, _, result_ptr| unsafe {
                    ptr::write(result_ptr, expected);
                    returned
                },
                11,
                tick(),
            );
            assert_eq!(
                (code, result),
                (returned, expected),
                "returned={returned} status={status}"
            );
        }
    }

    #[test]
    fn load_ok_with_zero_token_is_rejected() {
        // No-write Ok leaves the zero sentinel; explicit zero is the same.
        let no_write = load_with_callback("request", |_, _, _| STATUS_OK);
        assert_eq!(no_write, load_error(STATUS_FAULT));
        let explicit_zero = load_with_callback("request", |_, _, token_ptr| unsafe {
            ptr::write(token_ptr, 0);
            STATUS_OK
        });
        assert_eq!(explicit_zero, load_error(STATUS_FAULT));
    }

    #[test]
    fn load_retained_closed_error_preserves_cleanup_token() {
        let retained = load_with_callback("request", |_, _, token_ptr| unsafe {
            ptr::write(token_ptr, 42);
            STATUS_RETAINED_CLOSED
        });
        assert_eq!(
            retained,
            Err(LoadError {
                status: STATUS_RETAINED_CLOSED,
                cleanup_token: Some(42),
            })
        );
    }

    #[test]
    fn load_retained_closed_zero_token_is_rejected() {
        let no_write = load_with_callback("request", |_, _, _| STATUS_RETAINED_CLOSED);
        assert_eq!(no_write, load_error(STATUS_FAULT));
        let explicit_zero = load_with_callback("request", |_, _, token_ptr| unsafe {
            ptr::write(token_ptr, 0);
            STATUS_RETAINED_CLOSED
        });
        assert_eq!(explicit_zero, load_error(STATUS_FAULT));
    }

    #[test]
    fn load_arbitrary_error_token_is_ignored() {
        // Only RetainedClosed authenticates an error's cleanup token.
        let arbitrary = load_with_callback("request", |_, _, token_ptr| unsafe {
            ptr::write(token_ptr, 42);
            99
        });
        assert_eq!(arbitrary, load_error(99));
        let fault_with_token = load_with_callback("request", |_, _, token_ptr| unsafe {
            ptr::write(token_ptr, 42);
            STATUS_FAULT
        });
        assert_eq!(fault_with_token, load_error(STATUS_FAULT));
    }

    #[test]
    fn load_valid_and_error_results_pass_through() {
        let valid = load_with_callback("request", |_, _, token_ptr| unsafe {
            ptr::write(token_ptr, 42);
            STATUS_OK
        });
        assert_eq!(valid, Ok(42));
        let rejected = load_with_callback("request", |_, _, _| STATUS_REJECTED);
        assert_eq!(rejected, load_error(STATUS_REJECTED));
    }

    #[test]
    fn load_callback_panic_does_not_publish_cleanup_token() {
        let panicked = load_with_callback("request", |_, _, token_ptr| {
            unsafe { ptr::write(token_ptr, 42) };
            panic!("load callback failed after writing a token");
        });
        assert_eq!(panicked, load_error(STATUS_FAULT));
    }

    // Public-layer HIGH4 regression: the retained-closed cleanup token must
    // survive `load`/`load_detailed` and reach `unload`.

    static RECORDED_UNLOAD_TOKEN: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    static RECORDED_UNLOAD_CALLS: std::sync::atomic::AtomicU32 =
        std::sync::atomic::AtomicU32::new(0);

    unsafe extern "system" fn fake_load_retained_closed(
        _request: *const u8,
        _request_len: u32,
        token: *mut u64,
    ) -> i32 {
        unsafe { ptr::write(token, 42) };
        STATUS_RETAINED_CLOSED
    }

    unsafe extern "system" fn fake_load_retained_closed_zero(
        _request: *const u8,
        _request_len: u32,
        _token: *mut u64,
    ) -> i32 {
        STATUS_RETAINED_CLOSED
    }

    unsafe extern "system" fn fake_load_ok(
        _request: *const u8,
        _request_len: u32,
        token: *mut u64,
    ) -> i32 {
        unsafe { ptr::write(token, 7) };
        STATUS_OK
    }

    unsafe extern "system" fn fake_load_rejected_with_token(
        _request: *const u8,
        _request_len: u32,
        token: *mut u64,
    ) -> i32 {
        unsafe { ptr::write(token, 42) };
        STATUS_REJECTED
    }

    unsafe extern "system" fn fake_unload(token: u64, _timeout_ms: u32) -> i32 {
        RECORDED_UNLOAD_TOKEN.store(token, std::sync::atomic::Ordering::SeqCst);
        RECORDED_UNLOAD_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        STATUS_UNLOADED
    }

    fn backend_with_fake_load(load: BridgeLoadFn, unload: Option<BridgeUnloadFn>) -> NetFxBackend {
        let mut bridge = Box::new(BridgeV1::new());
        bridge.load = Some(load);
        bridge.unload = unload;
        NetFxBackend {
            bridge: Some(bridge),
            // SAFETY: test-only inert `ResidentClr` (no `Drop`; never
            // dereferenced or released by the paths exercised here).
            _clr: unsafe { std::mem::zeroed() },
            bootstrap: PathBuf::new(),
        }
    }

    #[test]
    fn public_load_retained_closed_error_preserves_cleanup_token_for_unload() {
        RECORDED_UNLOAD_TOKEN.store(0, std::sync::atomic::Ordering::SeqCst);
        RECORDED_UNLOAD_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
        let mut backend = backend_with_fake_load(fake_load_retained_closed, Some(fake_unload));

        let result = backend.load("request");
        // Retained-closed is an error carrying status+token, never usable `Ok`.
        assert_eq!(
            result,
            Err(LoadError {
                status: STATUS_RETAINED_CLOSED,
                cleanup_token: Some(42),
            })
        );
        let cleanup_token = result
            .unwrap_err()
            .cleanup_token
            .expect("retained-closed error must expose its cleanup token");
        assert_ne!(cleanup_token, 0);
        // `load_detailed` performs an independent load; this fake returns 42 on both.
        assert_eq!(
            backend.load_detailed("request"),
            (STATUS_RETAINED_CLOSED, 42)
        );

        // The preserved token is the recovery handle: it reaches unload.
        assert_eq!(backend.unload(cleanup_token, 5_000), STATUS_UNLOADED);
        assert_eq!(
            RECORDED_UNLOAD_TOKEN.load(std::sync::atomic::Ordering::SeqCst),
            42
        );
        assert_eq!(
            RECORDED_UNLOAD_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[test]
    fn public_load_validation_retained_closed_zero_ok_rejected() {
        let mut zero_backend = backend_with_fake_load(fake_load_retained_closed_zero, None);
        assert_eq!(zero_backend.load("request"), load_error(STATUS_FAULT));
        assert_eq!(zero_backend.load_detailed("request"), (STATUS_FAULT, 0));

        let mut ok_backend = backend_with_fake_load(fake_load_ok, None);
        assert_eq!(ok_backend.load("request"), Ok(7));
        assert_eq!(ok_backend.load_detailed("request"), (STATUS_OK, 7));

        let mut rejected_backend = backend_with_fake_load(fake_load_rejected_with_token, None);
        assert_eq!(
            rejected_backend.load("request"),
            load_error(STATUS_REJECTED)
        );
        assert_eq!(
            rejected_backend.load_detailed("request"),
            (STATUS_REJECTED, 0)
        );
    }
}
