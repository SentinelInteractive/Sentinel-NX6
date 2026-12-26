//! Explicit-diagnostic read-only observer for the 0x8B site
//! (`loaded_base + 0x3DE750E`, `call *r15`). Hardware-breakpoint (DR0) +
//! VEH observation on ONE caller-suspended thread. Claims a hit only when
//! owned exactly: `bp != 0`, `Rip == bp`, `Dr0 == bp`, Dr7 L0 set, Dr6
//! bit0 set with NO foreign reason bits (Dr6 bits 1,2,3,13,14,15;
//! reserved bits ignored and preserved), and faulting TID+birth match
//! the armed record. Mixed-cause and foreign hits pass through untouched
//! with `CONTINUE_SEARCH` — never captured, never swallowed. Owned hits
//! clear only Dr6 bit0, set `EFlags.RF`, never write Dr7/other registers.
//! The isolated context probe has one acquisition sample in the VEH and
//! publishes fixed-size events for the app to export. Otherwise no native calls,
//! logging, allocation, or locks in the VEH path — except the explicit
//! `SENTINEL_T3_LIVE_GETTER` one-shot and the mutually exclusive
//! `SENTINEL_NATIVE_CALL_EXEC=veh_owned_hit` service, both default off, which publish
//! atomics only, and calls the exact pinned getter through the C AV-only
//! boundary before resuming the original instruction. Capture publishes only
//! with measurable identity and a TLS sample whose array/slot/block match
//! the gate's saved index exactly, else dropped+counted. Classifiable debug
//! rejections and fail-closed capture drops are accounted in bounded,
//! saturating atomic counters (foreign RIP/DR0,
//! mixed Dr6 causes, missing Dr6/Dr7 ownership, identity mismatch, and
//! each fail-closed TLS/birth/capacity drop) exposed as one aggregate
//! snapshot for app logging; counters are lock-free atomics only — no
//! logging, allocation, or locks are added to the VEH. Each published
//! `Capture` carries a wall-clock Unix-milliseconds timestamp (0 only
//! if the clock reports a pre-epoch time).
//! `Capture` converts to no lease/native-call authority. Parent gates
//! this module behind `resident-t2` on Windows x86_64; no production
//! enablement.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH,
    EXCEPTION_POINTERS, GetThreadContext, RemoveVectoredExceptionHandler, SetThreadContext,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, GetProcessIdOfThread, GetThreadId,
    GetThreadTimes,
};

use crate::resident_sample::{HostErrorGuard, Sample, read_exact, sample};

pub const NATIVE_CALL_RVA_0X8B: u64 = 0x3DE_750E;
pub const SITE_BYTES_0X8B: [u8; 3] = [0x41, 0xFF, 0xD7];
pub const MAX_CAPTURES: usize = 64;
const DR7_L0_ENABLE: u64 = 1;
// The processor reports this architecturally fixed DR7 bit as one even
// when a caller supplied a zeroed context. It is not caller-owned state.
const DR7_FIXED_ONE_MASK: u64 = 1 << 10;
/// Dr7 fields this observer owns: L0|G0|RW0|LEN0. All other bits are
/// foreign and preserved on arm, disarm, and in the handler.
const OWNED_DR7_MASK: u64 = 0b11 | (0b11 << 16) | (0b11 << 18);
/// Dr6 foreign reason bits: B1/B2/B3 (DR1-DR3), BD (13), BS (14), bit15.
/// Reserved bits (4-12, 16+) are not reasons: ignored and preserved.
const DR6_FOREIGN_REASON_MASK: u64 =
    (1 << 1) | (1 << 2) | (1 << 3) | (1 << 13) | (1 << 14) | (1 << 15);
const CONTEXT_DEBUG_REGISTERS: u32 = 0x0010_0010;
const EXCEPTION_SINGLE_STEP: i32 = 0x8000_0004u32 as i32;
const RF_FLAG: u32 = 0x10000;

/// Leaked at `arm` (before the VEH is added) and published once; never
/// freed or dropped afterward, so the handler's root pointer is stable
/// for the process lifetime. Activation (`BP_ADDR`) is published last.
static ROOT: OnceLock<&'static DiagnosticObserver> = OnceLock::new();
#[cfg(all(feature = "t3", target_env = "msvc"))]
pub mod context_probe;
#[cfg(all(feature = "t3", target_env = "msvc"))]
pub mod script_probe;
static BP_ADDR: AtomicU64 = AtomicU64::new(0);
static VEH_HANDLE: AtomicUsize = AtomicUsize::new(0);
static ARM_CLAIM: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "t3")]
static CONTEXT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "t3")]
pub(crate) fn service_observer_ready(base: usize, size: usize, index: Option<u32>) -> bool {
    ROOT.get().is_some_and(|root| {
        root.armed.load(Ordering::Acquire)
            && BP_ADDR.load(Ordering::Acquire) == root.gate.site as u64
            && root.gate.loaded_base == base && root.gate.image_size == size
            && index == Some(root.gate.saved_index)
    })
}

/// Authority borrowed from this exact owned 0x8B hit. It cannot leave this
/// thread or be constructed from the observation-only snapshot API.
#[cfg(feature = "t3")]
pub struct VehOwnedHit<'hit> {
    observation: crate::native_service::OwnedContextObservation,
    loaded_base: usize,
    image_size: usize,
    _hit: std::marker::PhantomData<&'hit mut ()>,
    _same_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(feature = "t3")]
impl VehOwnedHit<'_> {
    #[cfg(test)]
    pub(crate) fn synthetic(sequence: u64, captured_qpc: u64) -> Self {
        Self {
            observation: crate::native_service::OwnedContextObservation {
                sequence,
                captured_qpc,
                ..Default::default()
            },
            loaded_base: 0,
            image_size: 0,
            _hit: std::marker::PhantomData,
            _same_thread: std::marker::PhantomData,
        }
    }

    pub fn observation(&self) -> crate::native_service::OwnedContextObservation {
        self.observation
    }
    pub fn loaded_base(&self) -> usize { self.loaded_base }
    pub fn image_size(&self) -> usize { self.image_size }
}

// ---------------------------------------------------------------------------
// One-shot live getter call (`SENTINEL_T3_LIVE_GETTER=1`, default off)
// ---------------------------------------------------------------------------
//
// When explicitly enabled, the FIRST owned 0x8B hit calls the pinned getter
// through the existing C AV-only boundary itself: a host `NativeCtx` (no args,
// one return slot) in `RCX` and the hit's live script context in `RDX`. The
// returned qword is recorded, then the original instruction is resumed so the
// title's own call still runs. HostInitiated preserves the original opt-in
// behavior; Dispatched requires R15 to equal the target before committing.
// The permit is a
// single process-wide CAS: a second hit, a failed target/site validation, or a
// fault never re-enters. All evidence is published as plain atomics; the VEH
// does no logging, allocation, or locking. A fault is recorded as
// `FaultedOrUnknown` and the state is retained, never retried.

/// RVA of the scalar getter allowed by this pinned-title diagnostic.
pub const LIVE_GETTER_RVA: u64 = 0x03E8_5810;
/// RVA of the dword the getter helper reads on its main path.
pub const LIVE_GLOBAL_RVA: u64 = 0x0ABB_EF40;
/// Poison value proving whether the getter wrote its return slot.
const RET_POISON: u64 = 0xE11E_0BAD_E11E_0BAD;

const PERMIT_UNUSED: u8 = 0;
const PERMIT_COMMITTED: u8 = 1;
const PERMIT_FINISHED: u8 = 2;
const PERMIT_FAULTED: u8 = 3;

static LIVE_ENABLED: AtomicBool = AtomicBool::new(false);
static LIVE_ENABLE_CLAIM: AtomicBool = AtomicBool::new(false);
static LIVE_MODE: AtomicU8 = AtomicU8::new(0);

/// Dispatch provenance is separate from permission to make a host call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveCallMode {
    /// Compatibility default after explicit getter enablement.
    #[default]
    HostInitiated,
    /// Refuse the hit unless the title selected the pinned target in R15.
    Dispatched,
}

impl LiveCallMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostInitiated => "host_initiated",
            Self::Dispatched => "dispatched",
        }
    }

    pub fn permits(self, target: u64, observed_r15: u64) -> bool {
        target != 0 && (self == Self::HostInitiated || target == observed_r15)
    }
}
static LIVE_TARGET: AtomicU64 = AtomicU64::new(0);
static LIVE_GLOBAL: AtomicU64 = AtomicU64::new(0);
static LIVE_SITE: AtomicU64 = AtomicU64::new(0);
static LIVE_PERMIT: AtomicU8 = AtomicU8::new(PERMIT_UNUSED);
static LIVE_HITS: AtomicU64 = AtomicU64::new(0);
static LIVE_WRONG_TARGET: AtomicU64 = AtomicU64::new(0);
static LIVE_CONTEXT_REFUSED: AtomicU64 = AtomicU64::new(0);
static LIVE_RET: AtomicU64 = AtomicU64::new(0);
static LIVE_RET_WRITTEN: AtomicBool = AtomicBool::new(false);
static LIVE_GLOBAL_BEFORE: AtomicU64 = AtomicU64::new(0);
static LIVE_GLOBAL_AFTER: AtomicU64 = AtomicU64::new(0);
static LIVE_SCRIPT_CONTEXT: AtomicU64 = AtomicU64::new(0);
static LIVE_RCX: AtomicU64 = AtomicU64::new(0);
static LIVE_RET_PTR: AtomicU64 = AtomicU64::new(0);
static LIVE_SIGN_EXTENDED: AtomicU64 = AtomicU64::new(0);
static LIVE_MATCHES: AtomicBool = AtomicBool::new(false);
static LIVE_TID: AtomicU32 = AtomicU32::new(0);

/// Bounded table of distinct callees seen at the 0x8B dispatch (the `r15`
/// value), with counts. Plain atomics only: VEH-safe, no allocation.
const MAX_LIVE_TARGETS: usize = 16;
static LIVE_OWNED_HITS: AtomicU64 = AtomicU64::new(0);
static LIVE_UNIQUE_OVERFLOW: AtomicU64 = AtomicU64::new(0);
static LIVE_TARGET_SLOTS: [AtomicU64; MAX_LIVE_TARGETS] =
    [const { AtomicU64::new(0) }; MAX_LIVE_TARGETS];
static LIVE_TARGET_COUNTS: [AtomicU64; MAX_LIVE_TARGETS] =
    [const { AtomicU64::new(0) }; MAX_LIVE_TARGETS];

/// Records one observed dispatch callee in the bounded table.
fn note_dispatched(callee: u64) {
    if callee == 0 {
        return;
    }
    let mut free = usize::MAX;
    for i in 0..MAX_LIVE_TARGETS {
        match LIVE_TARGET_SLOTS[i].load(Ordering::Acquire) {
            slot if slot == callee => {
                inc_saturating(&LIVE_TARGET_COUNTS[i]);
                return;
            }
            0 => {
                if free == usize::MAX {
                    free = i;
                }
            }
            _ => {}
        }
    }
    if free != usize::MAX
        && LIVE_TARGET_SLOTS[free]
            .compare_exchange(0, callee, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        inc_saturating(&LIVE_TARGET_COUNTS[free]);
        return;
    }
    inc_saturating(&LIVE_UNIQUE_OVERFLOW);
}

/// One-shot permit state for the live getter call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LivePermit {
    /// No call has been committed by this process.
    Unused,
    /// A call was committed; its outcome is not yet published.
    Committed,
    /// The call returned normally through the AV boundary.
    FinishedClean,
    /// The call raised an access violation or its outcome is otherwise unknown.
    FaultedOrUnknown,
}

impl LivePermit {
    fn from_raw(raw: u8) -> Self {
        match raw {
            PERMIT_COMMITTED => Self::Committed,
            PERMIT_FINISHED => Self::FinishedClean,
            PERMIT_FAULTED => Self::FaultedOrUnknown,
            _ => Self::Unused,
        }
    }

    /// `true` only for a normal return through the AV boundary.
    pub fn is_real_return(self) -> bool {
        self == Self::FinishedClean
    }

    /// Stable diagnostic name for NDJSON records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unused => "Unused",
            Self::Committed => "Committed",
            Self::FinishedClean => "FinishedClean",
            Self::FaultedOrUnknown => "FaultedOrUnknown",
        }
    }
}

/// Published scalar evidence for the one-shot live getter call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveGetterSnapshot {
    pub enabled: bool,
    pub mode: LiveCallMode,
    pub permit: LivePermit,
    /// Owned 0x8B hits observed by the live-getter path.
    pub hits: u64,
    /// That many hits where the title's live `R15` was not the pinned target.
    /// Refused before permit commitment in dispatched mode.
    pub wrong_target: u64,
    pub context_refused: u64,
    pub target: u64,
    pub global: u64,
    pub site: u64,
    /// Live `RCX` (the title's own `NativeCtx` pointer) at the committed hit.
    /// Not passed to the call; the host supplies its own `NativeCtx`.
    pub rcx: u64,
    /// Captured live script context (`RDX`) passed through to the call.
    pub script_context: u64,
    pub args: u64,
    pub ret_ptr: u64,
    pub arg_count: u32,
    pub ret_count: u32,
    pub ret: u64,
    pub ret_written: bool,
    pub global_before: u32,
    pub global_after: u32,
    pub sign_extended: u64,
    pub matches_expected: bool,
    pub tid: u32,
    /// Owned 0x8B hits observed while the permit was enabled.
    pub owned_hits: u64,
    /// Distinct callees beyond the 16-slot table.
    pub unique_overflow: u64,
    /// `(callee, count)` for each filled table slot; `(0, 0)` is empty.
    pub observed: [(u64, u64); MAX_LIVE_TARGETS],
}

/// Default-off enablement for the one-shot live getter call.
///
/// Re-validates the pinned SHA-256, preferred base, saved TLS index, mapped
/// image range, and the exact `call *r15` site bytes before publishing the
/// target/global addresses. `Err(AlreadyArmed)` on a second enablement.
pub fn enable_live_getter(c: &DiagnosticConfig) -> Result<(), ObserverError> {
    enable_live_getter_mode(c, LiveCallMode::HostInitiated)
}

pub fn enable_live_getter_mode(
    c: &DiagnosticConfig,
    mode: LiveCallMode,
) -> Result<(), ObserverError> {
    let gate = ObserverGate::validate_mapped(c)?;
    let base = u64::try_from(gate.loaded_base()).map_err(|_| ObserverError::InvalidImageRange)?;
    let size = u64::try_from(gate.image_size()).map_err(|_| ObserverError::InvalidImageRange)?;
    let end = base
        .checked_add(size)
        .ok_or(ObserverError::InvalidImageRange)?;
    let target = base
        .checked_add(LIVE_GETTER_RVA)
        .ok_or(ObserverError::InvalidImageRange)?;
    let global = base
        .checked_add(LIVE_GLOBAL_RVA)
        .ok_or(ObserverError::InvalidImageRange)?;
    let target_end = target
        .checked_add(1)
        .ok_or(ObserverError::InvalidImageRange)?;
    let global_end = global
        .checked_add(4)
        .ok_or(ObserverError::InvalidImageRange)?;
    if target < base || target_end > end || global < base || global_end > end {
        return Err(ObserverError::InvalidImageRange);
    }
    if LIVE_ENABLE_CLAIM
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ObserverError::AlreadyArmed);
    }
    LIVE_TARGET.store(target, Ordering::Release);
    LIVE_GLOBAL.store(global, Ordering::Release);
    LIVE_SITE.store(gate.site() as u64, Ordering::Release);
    LIVE_MODE.store(
        u8::from(mode == LiveCallMode::Dispatched),
        Ordering::Release,
    );
    LIVE_ENABLED.store(true, Ordering::Release);
    Ok(())
}

/// Plain atomic snapshot of the one-shot live getter state.
pub fn live_getter_snapshot() -> LiveGetterSnapshot {
    LiveGetterSnapshot {
        enabled: LIVE_ENABLED.load(Ordering::Acquire),
        mode: if LIVE_MODE.load(Ordering::Acquire) == 1 {
            LiveCallMode::Dispatched
        } else {
            LiveCallMode::HostInitiated
        },
        permit: LivePermit::from_raw(LIVE_PERMIT.load(Ordering::Acquire)),
        hits: LIVE_HITS.load(Ordering::Acquire),
        wrong_target: LIVE_WRONG_TARGET.load(Ordering::Acquire),
        context_refused: LIVE_CONTEXT_REFUSED.load(Ordering::Acquire),
        target: LIVE_TARGET.load(Ordering::Acquire),
        global: LIVE_GLOBAL.load(Ordering::Acquire),
        site: LIVE_SITE.load(Ordering::Acquire),
        rcx: LIVE_RCX.load(Ordering::Acquire),
        script_context: LIVE_SCRIPT_CONTEXT.load(Ordering::Acquire),
        args: 0,
        ret_ptr: LIVE_RET_PTR.load(Ordering::Acquire),
        arg_count: 0,
        ret_count: 1,
        ret: LIVE_RET.load(Ordering::Acquire),
        ret_written: LIVE_RET_WRITTEN.load(Ordering::Acquire),
        global_before: LIVE_GLOBAL_BEFORE.load(Ordering::Acquire) as u32,
        global_after: LIVE_GLOBAL_AFTER.load(Ordering::Acquire) as u32,
        sign_extended: LIVE_SIGN_EXTENDED.load(Ordering::Acquire),
        matches_expected: LIVE_MATCHES.load(Ordering::Acquire),
        tid: LIVE_TID.load(Ordering::Acquire),
        owned_hits: LIVE_OWNED_HITS.load(Ordering::Acquire),
        unique_overflow: LIVE_UNIQUE_OVERFLOW.load(Ordering::Acquire),
        observed: std::array::from_fn(|i| {
            (
                LIVE_TARGET_SLOTS[i].load(Ordering::Acquire),
                LIVE_TARGET_COUNTS[i].load(Ordering::Acquire),
            )
        }),
    }
}

/// One-shot live getter call. Called only for an owned hit, after the debug
/// context was classified and before the original instruction resumes.
///
/// The mode gates the title's live R15 before permit commitment. In both modes
/// `RCX` is the host's own zero-argument, one-return
/// `NativeCtx` and `RDX` is the hit's live script context. The permit CAS runs
/// before any motion, so a fault, a second hit, or a missing target/site never
/// re-enters. Publishes atomics only; no logging, allocation, or locks.
#[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
#[cfg(test)]
unsafe fn live_getter_fixture_call(observed_rcx: u64, script_context: u64, observed_r15: u64) {
    unsafe { live_getter_call_validated(observed_rcx, script_context, observed_r15, true) };
}

/// The only production constructor for a service's hit-duration authority.
/// Ownership, thread identity and the selected TLS sample were checked by the
/// handler. The borrow prevents this authority from outliving this invocation.
#[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
unsafe fn owned_hit_service_call(
    observation: &mut crate::native_service::OwnedContextObservation,
    gate: &ObserverGate,
) -> Option<crate::native_service::OwnedHitDrainOutcome> {
    if observation.script_context == 0 || observation.thread_id == 0
        || observation.thread_birth == 0 || observation.sequence == 0
        || observation.captured_qpc == 0 || observation.tls_block == 0
        || observation.tls_context == 0 || observation.tls_owner == 0 {
        return None;
    }
    let hit = VehOwnedHit {
        observation: *observation,
        loaded_base: gate.loaded_base,
        image_size: gate.image_size,
        _hit: std::marker::PhantomData,
        _same_thread: std::marker::PhantomData,
    };
    let _ = crate::world_source::on_owned_hit(&hit);
    // The entity diagnostic owns this experiment. A pending service request
    // must not enter the title after its call faulted or consumed the budget.
    if crate::vise_native::enabled() {
        return None;
    }
    Some(crate::native_service::drain_veh_owned_hit(&hit))
}

#[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
unsafe fn live_getter_call_validated(
    observed_rcx: u64,
    script_context: u64,
    observed_r15: u64,
    context_valid: bool,
) {
    use sentinel_plugin_abi::NativeCtx;

    if !LIVE_ENABLED.load(Ordering::Acquire) {
        return;
    }
    inc_saturating(&LIVE_OWNED_HITS);
    note_dispatched(observed_r15);
    let target = LIVE_TARGET.load(Ordering::Acquire);
    let global = LIVE_GLOBAL.load(Ordering::Acquire);
    let site = LIVE_SITE.load(Ordering::Acquire);
    // The owned-hit path already proved `RIP == site` and that the resolved
    // target/global lie inside the committed image. A missing address is a
    // configuration failure, never a guessed call.
    if target == 0 || global == 0 || site == 0 {
        return;
    }
    if observed_r15 != target {
        inc_saturating(&LIVE_WRONG_TARGET);
    }
    inc_saturating(&LIVE_HITS);
    let mode = if LIVE_MODE.load(Ordering::Acquire) == 1 {
        LiveCallMode::Dispatched
    } else {
        LiveCallMode::HostInitiated
    };
    if !mode.permits(target, observed_r15) {
        return;
    }
    if !context_valid || script_context == 0 {
        inc_saturating(&LIVE_CONTEXT_REFUSED);
        return;
    }
    if LIVE_PERMIT
        .compare_exchange(
            PERMIT_UNUSED,
            PERMIT_COMMITTED,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        // A second hit never calls again.
        return;
    }
    let global = global as *const u32;
    // SAFETY: validated inside the committed image range at enablement.
    let before = unsafe { global.read_volatile() };
    let mut ret: u64 = RET_POISON;
    let mut ctx = NativeCtx {
        args: std::ptr::null_mut(),
        ret: &mut ret,
        arg_count: 0,
        ret_count: 1,
    };
    let ret_ptr = ctx.ret as u64;
    let function: unsafe extern "system" fn(*mut NativeCtx, *mut std::ffi::c_void) =
        unsafe { std::mem::transmute(target as usize) };
    // Identity and pre-call state are published before entry so a fault still
    // leaves the exact context, thread and global read in the record.
    LIVE_RCX.store(observed_rcx, Ordering::Release);
    LIVE_SCRIPT_CONTEXT.store(script_context, Ordering::Release);
    LIVE_RET_PTR.store(ret_ptr, Ordering::Release);
    LIVE_GLOBAL_BEFORE.store(before as u64, Ordering::Release);
    LIVE_TID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    // SAFETY: the exact target is inside the committed image and the AV-only
    // boundary contains an access violation. Other exceptions propagate.
    let normal = unsafe {
        crate::native_fault::call(function, &mut ctx, script_context as *mut std::ffi::c_void)
    };
    let after = unsafe { global.read_volatile() };
    let sign_extended = (before as i32 as i64) as u64;
    LIVE_RET.store(ret, Ordering::Release);
    LIVE_RET_WRITTEN.store(ret != RET_POISON, Ordering::Release);
    LIVE_GLOBAL_AFTER.store(after as u64, Ordering::Release);
    LIVE_SIGN_EXTENDED.store(sign_extended, Ordering::Release);
    LIVE_MATCHES.store(ret == sign_extended, Ordering::Release);
    LIVE_PERMIT.store(
        if normal {
            PERMIT_FINISHED
        } else {
            PERMIT_FAULTED
        },
        Ordering::Release,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiagnosticConfig {
    pub original_sha256: [u8; 32],
    pub preferred_base: u64,
    pub loaded_base: usize,
    pub image_size: usize,
    pub saved_tls_index: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObserverError {
    OriginalHashMismatch,
    PreferredBaseMismatch,
    MissingLoadedBase,
    InvalidImageRange,
    LoadedBaseMismatch,
    MappingNotImage,
    SiteBytesMismatch,
    MissingTlsIndex,
    InvalidTlsIndex,
    AlreadyArmed,
    DebugSlotOccupied,
    InvalidThreadHandle,
    ContextAccessFailed,
    HandlerRegistrationFailed,
    /// Restoration/rollback could not be proved; the owned slot (and the
    /// leaked root + VEH) are retained, never guessed at.
    SlotRetainedOnError,
}

impl fmt::Display for ObserverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OriginalHashMismatch => "original image SHA-256 is not the pinned identity",
            Self::PreferredBaseMismatch => "preferred image base is not the pinned base",
            Self::MissingLoadedBase => "loaded image base is missing",
            Self::InvalidImageRange => "mapped image does not contain the complete 0x8B site",
            Self::LoadedBaseMismatch => "OS allocation base differs from the supplied loaded base",
            Self::MappingNotImage => "0x8B site must belong to a committed image mapping",
            Self::SiteBytesMismatch => "mapped 0x8B site bytes do not match `call *r15`",
            Self::MissingTlsIndex => "saved OS title TLS index is missing",
            Self::InvalidTlsIndex => "saved OS title TLS index is the reserved sentinel",
            Self::AlreadyArmed => "a diagnostic VEH/debug slot is already armed in this process",
            Self::DebugSlotOccupied => "the single DR0 debug slot is already in use",
            Self::InvalidThreadHandle => "thread handle identity does not match the armed record",
            Self::ContextAccessFailed => "thread context read/write failed",
            Self::HandlerRegistrationFailed => {
                "diagnostic VEH registration failed before debug writes"
            }
            Self::SlotRetainedOnError => "owned DR0 slot restoration failed; slot retained",
        })
    }
}
impl std::error::Error for ObserverError {}

/// Explicit opt-in token required by `DiagnosticObserver::arm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticOptIn {
    ExplicitReadOnly0x8B,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserverGate {
    loaded_base: usize,
    image_size: usize,
    saved_index: u32,
    site: usize,
}

fn gate_precheck(c: &DiagnosticConfig) -> Result<(usize, u32), ObserverError> {
    if c.original_sha256 != *crate::SUPPORTED_TITLE_SHA256.as_bytes() {
        return Err(ObserverError::OriginalHashMismatch);
    }
    if c.preferred_base != crate::SUPPORTED_TITLE_PREFERRED_BASE {
        return Err(ObserverError::PreferredBaseMismatch);
    }
    if c.loaded_base == 0 {
        return Err(ObserverError::MissingLoadedBase);
    }
    let offset =
        usize::try_from(NATIVE_CALL_RVA_0X8B).map_err(|_| ObserverError::InvalidImageRange)?;
    let end = offset
        .checked_add(SITE_BYTES_0X8B.len())
        .ok_or(ObserverError::InvalidImageRange)?;
    if end > c.image_size || c.loaded_base.checked_add(c.image_size).is_none() {
        return Err(ObserverError::InvalidImageRange);
    }
    let index = c.saved_tls_index.ok_or(ObserverError::MissingTlsIndex)?;
    if index == u32::MAX {
        return Err(ObserverError::InvalidTlsIndex);
    }
    Ok((c.loaded_base + offset, index))
}

fn validate_mapping(
    loaded_base: usize,
    image_size: usize,
    site: usize,
) -> Result<(), ObserverError> {
    let image_end = loaded_base
        .checked_add(image_size)
        .ok_or(ObserverError::InvalidImageRange)?;
    let site_end = site
        .checked_add(SITE_BYTES_0X8B.len())
        .ok_or(ObserverError::InvalidImageRange)?;
    if site < loaded_base || site_end > image_end {
        return Err(ObserverError::InvalidImageRange);
    }
    let mut address = loaded_base;
    loop {
        let mut region = MEMORY_BASIC_INFORMATION::default();
        let got = unsafe {
            VirtualQuery(
                address as *const _,
                &mut region,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got != std::mem::size_of_val(&region) || region.AllocationBase as usize != loaded_base {
            return Err(ObserverError::LoadedBaseMismatch);
        }
        if region.State != MEM_COMMIT || region.Type != MEM_IMAGE {
            return Err(ObserverError::MappingNotImage);
        }
        let region_end = (region.BaseAddress as usize)
            .checked_add(region.RegionSize)
            .ok_or(ObserverError::InvalidImageRange)?;
        if address < region.BaseAddress as usize || address >= region_end {
            return Err(ObserverError::InvalidImageRange);
        }
        if region_end >= site_end {
            return Ok(());
        }
        address = region_end;
    }
}

impl ObserverGate {
    pub fn validate(c: &DiagnosticConfig, site_bytes: &[u8]) -> Result<Self, ObserverError> {
        let (site, saved_index) = gate_precheck(c)?;
        if site_bytes != SITE_BYTES_0X8B {
            return Err(ObserverError::SiteBytesMismatch);
        }
        Ok(Self {
            loaded_base: c.loaded_base,
            image_size: c.image_size,
            saved_index,
            site,
        })
    }

    pub fn validate_mapped(c: &DiagnosticConfig) -> Result<Self, ObserverError> {
        let (site, _) = gate_precheck(c)?;
        validate_mapping(c.loaded_base, c.image_size, site)?;
        let mut buf = [0u8; SITE_BYTES_0X8B.len()];
        if !read_exact(site, &mut buf) {
            return Err(ObserverError::SiteBytesMismatch);
        }
        Self::validate(c, &buf)
    }

    pub fn loaded_base(&self) -> usize {
        self.loaded_base
    }
    pub fn image_size(&self) -> usize {
        self.image_size
    }
    pub fn site(&self) -> usize {
        self.site
    }
    pub fn saved_index(&self) -> u32 {
        self.saved_index
    }
    /// `"saved_os_assigned_zero"` iff index 0, else `"saved_os_assigned"`.
    pub fn tls_index_provenance(&self) -> &'static str {
        if self.saved_index == 0 {
            "saved_os_assigned_zero"
        } else {
            "saved_os_assigned"
        }
    }
}

/// Single-count classification of one debug-context observation against
/// the armed breakpoint. Priority is deterministic (inactive, then
/// RIP, then DR0, then mixed Dr6, then missing owned Dr6, then Dr7
/// ownership) so each rejected hit increments exactly one counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HitClass {
    Owned,
    InactiveActivation,
    ForeignRip,
    ForeignDr0,
    MixedDr6,
    MissingOwnedDr6,
    Dr7NotOwned,
}

/// Classify one hit: `Owned` iff `bp != 0 && rip == bp && dr0 == bp &&
/// (dr7 & OWNED) == L0` (exact owned mode: G0/RW0/LEN0 all zero)
/// `&& dr6 bit0 set && no foreign Dr6 reason bits`. Mixed causes refuse
/// ownership entirely and classify as `MixedDr6` once RIP/DR0 match.
pub(super) fn classify_hit(rip: u64, dr6: u64, dr0: u64, dr7: u64, bp: u64) -> HitClass {
    if bp == 0 {
        HitClass::InactiveActivation
    } else if rip != bp {
        HitClass::ForeignRip
    } else if dr0 != bp {
        HitClass::ForeignDr0
    } else if dr6 & DR6_FOREIGN_REASON_MASK != 0 {
        HitClass::MixedDr6
    } else if dr6 & 1 == 0 {
        HitClass::MissingOwnedDr6
    } else if dr7 & OWNED_DR7_MASK != DR7_L0_ENABLE {
        HitClass::Dr7NotOwned
    } else {
        HitClass::Owned
    }
}

/// True iff the hit is exactly owned; see [`classify_hit`].
pub(super) fn owns_hit(rip: u64, dr6: u64, dr0: u64, dr7: u64, bp: u64) -> bool {
    classify_hit(rip, dr6, dr0, dr7, bp) == HitClass::Owned
}

/// True iff the owned slot is free: `drs[0] == 0` and every owned Dr7
/// field (L0/G0/RW0/LEN0) is zero. Foreign slots' bits do not block.
pub(super) fn debug_slot_is_free(drs: [u64; 4], dr7: u64) -> bool {
    drs[0] == 0 && dr7 & OWNED_DR7_MASK == 0
}

/// Exact state of the owned slot for arm rollback / disarm decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotClass {
    /// `Dr0 == bp` and owned Dr7 mode exactly L0: ours, armed.
    ExactArmed,
    /// `Dr0 == dr0_before` and owned Dr7 mode exactly the pre-arm mode.
    ExactPrior,
    /// Anything else (foreign address, changed mode): never mutate.
    Foreign,
}

pub(super) fn classify_slot(
    dr0: u64,
    dr7: u64,
    bp: u64,
    dr0_before: u64,
    dr7_before: u64,
) -> SlotClass {
    if dr0 == bp && dr7 & OWNED_DR7_MASK == DR7_L0_ENABLE {
        SlotClass::ExactArmed
    } else if dr0 == dr0_before && dr7 & OWNED_DR7_MASK == dr7_before & OWNED_DR7_MASK {
        SlotClass::ExactPrior
    } else {
        SlotClass::Foreign
    }
}

/// Faulting-thread identity must equal the armed record exactly.
pub(super) fn identity_matches(
    expected_tid: u32,
    expected_birth: u64,
    tid: u32,
    birth: Option<u64>,
) -> bool {
    expected_tid != 0 && tid == expected_tid && birth == Some(expected_birth)
}

/// Handler return code: owned hits resume execution only when no foreign
/// Dr6 *reason* bits remain (reserved bits may remain); otherwise
/// `CONTINUE_SEARCH` propagates the exception to the next handler.
pub(super) fn handler_disposition(action: ProcessAction, dr6_after: u64) -> i32 {
    match action {
        ProcessAction::PassThrough => EXCEPTION_CONTINUE_SEARCH,
        ProcessAction::Captured | ProcessAction::Dropped => {
            if dr6_after & DR6_FOREIGN_REASON_MASK == 0 {
                EXCEPTION_CONTINUE_EXECUTION
            } else {
                EXCEPTION_CONTINUE_SEARCH
            }
        }
    }
}

/// Fail-closed TLS-gate outcome for one sample, one class per rejection
/// (missing array before missing block before slot mismatch) so each
/// rejected capture increments exactly one counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TlsGateClass {
    Match,
    MissingArray,
    MissingBlock,
    SlotMismatch,
}

/// Classify the sample against the gate: `Match` iff the sample's slot
/// is exactly `array + saved_index*8` and both array and block are
/// nonzero. Wrong-slot samples (even valid samples for another index)
/// are rejected fail-closed as `SlotMismatch`.
pub(super) fn classify_tls_gate(gate: &ObserverGate, tls: &Sample) -> TlsGateClass {
    if tls.array == 0 {
        return TlsGateClass::MissingArray;
    }
    if tls.block == 0 {
        return TlsGateClass::MissingBlock;
    }
    let Some(offset) = (gate.saved_index as u64).checked_mul(8) else {
        return TlsGateClass::SlotMismatch;
    };
    if tls.array.checked_add(offset) == Some(tls.slot) {
        TlsGateClass::Match
    } else {
        TlsGateClass::SlotMismatch
    }
}

/// True iff the sample's slot is exactly `array + saved_index*8` for this
/// gate and both array and block are nonzero. Wrong-slot samples (even
/// valid samples for another index) are rejected fail-closed.
pub(super) fn tls_matches_gate(gate: &ObserverGate, tls: &Sample) -> bool {
    classify_tls_gate(gate, tls) == TlsGateClass::Match
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegisterSnapshot {
    pub rip: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub r15: u64,
}
impl RegisterSnapshot {
    pub fn from_context(ctx: &CONTEXT) -> Self {
        Self {
            rip: ctx.Rip,
            rcx: ctx.Rcx,
            rdx: ctx.Rdx,
            r15: ctx.R15,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TlsCapture {
    pub array: u64,
    pub slot: u64,
    pub block: u64,
    pub plus_1470: u64,
    pub plus_1478: u64,
}
impl TlsCapture {
    /// Plain field copy from a `resident_sample::Sample`; no authority.
    pub(super) fn from_sample(s: Sample) -> Self {
        Self {
            array: s.array,
            slot: s.slot,
            block: s.block,
            plus_1470: s.plus_1470,
            plus_1478: s.plus_1478,
        }
    }
}

/// Published diagnostic evidence; confers no lease, lifetime, or call right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capture {
    pub rcx: u64,
    pub rdx: u64,
    pub r15: u64,
    pub tid: u32,
    pub birth: u64,
    pub tls_index: u32,
    pub tls: TlsCapture,
    /// Unix epoch milliseconds taken in the atomic `capture_at` path
    /// (suitable for NDJSON logging); `0` only if the system clock
    /// reported a pre-epoch time. This is a wall-clock timestamp, which
    /// can move backwards and does not establish ordering or elapsed time.
    pub timestamp_unix_ms: u64,
}

/// Current Unix epoch milliseconds for NDJSON capture timestamps.
/// `0` if the clock is before the epoch; saturates at `u64::MAX`.
/// A plain clock read: no allocation or locking by this module.
fn unix_ms_now() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => u64::try_from(d.as_millis()).unwrap_or(u64::MAX),
        Err(_) => 0,
    }
}

/// Increment a diagnostic counter, saturating at `u64::MAX` so the
/// accounting is bounded. Lock-free CAS loop over a single atomic:
/// no allocation, logging, or locks (safe for the VEH path).
fn inc_saturating(counter: &AtomicU64) {
    let mut cur = counter.load(Ordering::Relaxed);
    loop {
        if cur == u64::MAX {
            return;
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(v) => cur = v,
        }
    }
}

/// Aggregate diagnostic snapshot for app logging: one saturating count
/// per distinct rejection cause. `published` + `dropped` are the totals
/// `capture_count`/`dropped_count` already exposed; the per-cause
/// fields break `dropped` (and non-owned `PassThrough` hits, which are
/// never dropped captures) down without any per-hit logging in the VEH.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticCounts {
    /// Identity-verified owned arrivals before TLS and capture capacity checks.
    pub owned_hits: u64,
    /// Hits with `Rip != bp` (activation published).
    pub foreign_rip: u64,
    /// Hits with `Rip == bp` but `Dr0 != bp`.
    pub foreign_dr0: u64,
    /// Hits at the owned RIP/DR0 whose Dr6 also carries foreign reason
    /// bits (B1/B2/B3/BD/BS/bit15): mixed-cause debug stops.
    pub mixed_dr6: u64,
    /// Hits at the owned RIP/DR0 with no foreign bits but Dr6 bit0 clear.
    pub missing_owned_dr6: u64,
    /// Hits whose owned Dr7 mode is not exactly L0 (G0/RW0/LEN0/L0 wrong).
    pub dr7_not_owned: u64,
    /// Observations made while no breakpoint is published (`bp == 0`).
    pub inactive_activation: u64,
    /// Owned-looking hits rejected by the VEH thread-identity check.
    pub identity_mismatch: u64,
    /// Fail-closed drops: no measurable thread birth.
    pub missing_birth: u64,
    /// Fail-closed drops: no TLS sample at all.
    pub missing_tls_sample: u64,
    /// Fail-closed drops: TLS sample array is null.
    pub missing_tls_array: u64,
    /// Fail-closed drops: TLS sample block is null.
    pub missing_tls_block: u64,
    /// Fail-closed drops: TLS slot is not exactly `array + saved*8`.
    pub tls_slot_mismatch: u64,
    /// Fail-closed drops: the bounded capture ring is full.
    pub ring_full: u64,
    /// Published captures (== `capture_count`).
    pub published: u64,
    /// All fail-closed drops (== `dropped_count`).
    pub dropped: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProcessAction {
    PassThrough,
    Captured,
    Dropped,
}

struct CaptureSlot {
    valid: AtomicBool,
    rcx: AtomicU64,
    rdx: AtomicU64,
    r15: AtomicU64,
    tid: AtomicU32,
    birth: AtomicU64,
    tls_index: AtomicU32,
    timestamp_unix_ms: AtomicU64,
    array: AtomicU64,
    slot: AtomicU64,
    block: AtomicU64,
    plus_1470: AtomicU64,
    plus_1478: AtomicU64,
}
impl CaptureSlot {
    fn new() -> Self {
        Self {
            valid: AtomicBool::new(false),
            rcx: AtomicU64::new(0),
            rdx: AtomicU64::new(0),
            r15: AtomicU64::new(0),
            tid: AtomicU32::new(0),
            birth: AtomicU64::new(0),
            tls_index: AtomicU32::new(0),
            timestamp_unix_ms: AtomicU64::new(0),
            array: AtomicU64::new(0),
            slot: AtomicU64::new(0),
            block: AtomicU64::new(0),
            plus_1470: AtomicU64::new(0),
            plus_1478: AtomicU64::new(0),
        }
    }
}

/// Measured creation identity of `handle`'s thread; `None` on failure.
pub(super) fn thread_birth(handle: HANDLE) -> Option<u64> {
    thread_times(handle).map(|(birth, _)| birth)
}

fn thread_times(handle: HANDLE) -> Option<(u64, u64)> {
    let (mut creation, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    let ok = unsafe { GetThreadTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    (ok != 0).then(|| (ticks(creation), ticks(kernel).saturating_add(ticks(user))))
}

/// Measured creation identity of the calling thread.
pub(super) fn current_thread_birth() -> Option<u64> {
    thread_birth(unsafe { GetCurrentThread() })
}

fn get_debug_context(handle: HANDLE) -> Option<CONTEXT> {
    #[repr(align(16))]
    struct AlignedContext(CONTEXT);

    let mut aligned = AlignedContext(unsafe { std::mem::zeroed() });
    aligned.0.ContextFlags = CONTEXT_DEBUG_REGISTERS;
    (unsafe { GetThreadContext(handle, &mut aligned.0) } != 0).then_some(aligned.0)
}

fn set_debug_context(handle: HANDLE, ctx: &mut CONTEXT) -> bool {
    #[repr(align(16))]
    struct AlignedContext(CONTEXT);

    let mut aligned = AlignedContext(*ctx);
    aligned.0.ContextFlags = CONTEXT_DEBUG_REGISTERS;
    let ok = unsafe { SetThreadContext(handle, &aligned.0) } != 0;
    if ok {
        ctx.ContextFlags = aligned.0.ContextFlags;
    }
    ok
}

/// Lifecycle of the single owned DR0 slot on the one armed thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlotState {
    Owned,
    Released,
    RetainedOnError,
}

/// Slot record: identity + exact `Dr0`/`Dr7` read before arming. `disarm`
/// restores only the owned fields to these values, only while the live
/// slot still matches this record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnedSlotRecord {
    pub thread_id: u32,
    pub birth: u64,
    pub bp: u64,
    dr0_before: u64,
    dr7_before: u64,
    state: SlotState,
}

/// Handle to the leaked static root plus its slot record. There is
/// deliberately **no `Drop` auto-disarm**: dropping this handle (without
/// `disarm`) leaves the slot armed and the root retained — the caller
/// owns disarming while it still holds the valid suspended `HANDLE`.
pub struct ArmedDiagnosticObserver {
    observer: &'static DiagnosticObserver,
    slot: OwnedSlotRecord,
}

/// An arm refusal with recovery ownership preserved after any debug write.
/// A retained observer must stay with the same suspended thread until
/// `disarm` proves restoration; dropping this error never restores DR0.
pub struct DiagnosticArmFailure {
    error: ObserverError,
    retained: Option<ArmedDiagnosticObserver>,
}

impl DiagnosticArmFailure {
    pub fn error(&self) -> ObserverError {
        self.error
    }

    pub fn into_retained(self) -> Option<ArmedDiagnosticObserver> {
        self.retained
    }
}

impl fmt::Debug for DiagnosticArmFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiagnosticArmFailure")
            .field("error", &self.error)
            .field("retained", &self.retained.is_some())
            .finish()
    }
}

impl fmt::Display for DiagnosticArmFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}; recovery_retained={}",
            self.error,
            self.retained.is_some()
        )
    }
}

impl std::error::Error for DiagnosticArmFailure {}

impl From<ObserverError> for DiagnosticArmFailure {
    fn from(error: ObserverError) -> Self {
        Self {
            error,
            retained: None,
        }
    }
}

impl ArmedDiagnosticObserver {
    /// Cumulative kernel and user time on the observed thread, in 100 ns units.
    pub fn title_cpu_100ns(&self, thread: &impl std::os::windows::io::AsRawHandle) -> Option<u64> {
        let handle = thread.as_raw_handle();
        let (birth, cpu) = thread_times(handle)?;
        (birth == self.slot.birth && unsafe { GetThreadId(handle) } == self.slot.thread_id)
            .then_some(cpu)
    }

    pub fn observer(&self) -> &'static DiagnosticObserver {
        self.observer
    }
    pub fn slot_record(&self) -> &OwnedSlotRecord {
        &self.slot
    }
    /// Aggregate diagnostic snapshot (delegates to the leaked root).
    pub fn diagnostic_counts(&self) -> DiagnosticCounts {
        self.observer.diagnostic_counts()
    }

    pub fn is_released(&self) -> bool {
        self.slot.state == SlotState::Released
    }

    /// Fully reversible owned-slot restoration on the same thread.
    ///
    /// # Safety
    /// `thread` must be the same caller-owned, suspended handle passed to
    /// `arm`, kept live by the caller for the whole call. Identity is
    /// re-verified (`GetThreadId` + `GetThreadTimes` birth) before any
    /// context write; a mismatch writes nothing. Only Dr0 and the owned
    /// Dr7 fields are restored to their pre-arm values; concurrent
    /// foreign Dr7 bits are preserved. Dr6 is never touched here.
    /// Failure after the context read retains the record
    /// (`SlotRetainedOnError`) for a later retry with a valid handle;
    /// the root stays leaked and the VEH stays registered (inert once
    /// `BP_ADDR` is cleared) for the process lifetime. The thread must be
    /// cooperatively parked outside the VEH and its exception-dispatch
    /// continuation before suspension. Suspending an arbitrary running
    /// thread does not meet this contract: its saved exception context
    /// could reapply the breakpoint after this function returns.
    pub unsafe fn disarm(&mut self, thread: HANDLE) -> Result<(), ObserverError> {
        if self.slot.state == SlotState::Released {
            return Ok(());
        }
        if unsafe { GetProcessIdOfThread(thread) } != unsafe { GetCurrentProcessId() }
            || unsafe { GetThreadId(thread) } != self.slot.thread_id
            || thread_birth(thread) != Some(self.slot.birth)
        {
            return Err(ObserverError::InvalidThreadHandle);
        }
        let Some(mut cur) = get_debug_context(thread) else {
            self.slot.state = SlotState::RetainedOnError;
            return Err(ObserverError::ContextAccessFailed);
        };
        let slot_class = classify_slot(
            cur.Dr0,
            cur.Dr7,
            self.slot.bp,
            self.slot.dr0_before,
            self.slot.dr7_before,
        );
        if slot_class == SlotClass::Foreign {
            self.slot.state = SlotState::RetainedOnError;
            return Err(ObserverError::SlotRetainedOnError);
        }
        // The cooperative park proves no entered handler can restore an old
        // exception context after the hardware slot is restored below.
        BP_ADDR.store(0, Ordering::Release);
        if slot_class == SlotClass::ExactArmed {
            let foreign_dr7 = cur.Dr7 & !OWNED_DR7_MASK;
            cur.Dr0 = self.slot.dr0_before;
            cur.Dr7 = foreign_dr7 | (self.slot.dr7_before & OWNED_DR7_MASK);
            let restored_dr7 = cur.Dr7;
            if !set_debug_context(thread, &mut cur) {
                self.slot.state = SlotState::RetainedOnError;
                return Err(ObserverError::SlotRetainedOnError);
            }
            let after = get_debug_context(thread);
            let verified = after.is_some_and(|v| {
                v.Dr0 == self.slot.dr0_before
                    && v.Dr7 & OWNED_DR7_MASK == restored_dr7 & OWNED_DR7_MASK
                    && v.Dr7 & !(OWNED_DR7_MASK | DR7_FIXED_ONE_MASK)
                        == foreign_dr7 & !DR7_FIXED_ONE_MASK
            });
            if !verified {
                self.slot.state = SlotState::RetainedOnError;
                return Err(ObserverError::SlotRetainedOnError);
            }
        }
        // ExactPrior is a retry after restoration succeeded but its verification
        // failed. Identity is already checked, so teardown needs no new write.
        let veh = VEH_HANDLE.load(Ordering::Acquire);
        if veh != 0 {
            let removed = unsafe { RemoveVectoredExceptionHandler(veh as *mut c_void) };
            if removed == 0 {
                self.slot.state = SlotState::RetainedOnError;
                return Err(ObserverError::SlotRetainedOnError);
            }
            VEH_HANDLE.store(0, Ordering::Release);
        }
        self.observer.armed.store(false, Ordering::Release);
        self.slot.state = SlotState::Released;
        Ok(())
    }
}

/// Rollback for a partially armed slot (activation was never published,
/// so the VEH is inert throughout). Acts only on an exact classification:
/// `ExactArmed` is restored to the exact prior owned fields and verified;
/// `ExactPrior` means the failed write never took (nothing to undo);
/// `Foreign` is never mutated and is retained.
fn rollback_slot(thread: HANDLE, bp: u64, dr0_before: u64, dr7_before: u64) -> ObserverError {
    let Some(mut cur) = get_debug_context(thread) else {
        return ObserverError::SlotRetainedOnError;
    };
    match classify_slot(cur.Dr0, cur.Dr7, bp, dr0_before, dr7_before) {
        SlotClass::ExactPrior => ObserverError::ContextAccessFailed,
        SlotClass::Foreign => ObserverError::SlotRetainedOnError,
        SlotClass::ExactArmed => {
            cur.Dr0 = dr0_before;
            cur.Dr7 = (cur.Dr7 & !OWNED_DR7_MASK) | (dr7_before & OWNED_DR7_MASK);
            let restored_dr7 = cur.Dr7;
            if !set_debug_context(thread, &mut cur) {
                return ObserverError::SlotRetainedOnError;
            }
            match get_debug_context(thread) {
                Some(v)
                    if v.Dr0 == dr0_before
                        && v.Dr7 & !DR7_FIXED_ONE_MASK == restored_dr7 & !DR7_FIXED_ONE_MASK =>
                {
                    ObserverError::ContextAccessFailed
                }
                _ => ObserverError::SlotRetainedOnError,
            }
        }
    }
}

pub struct DiagnosticObserver {
    gate: ObserverGate,
    armed_tid: u32,
    armed_birth: u64,
    armed: AtomicBool,
    next_slot: AtomicU64,
    owned_hits: AtomicU64,
    published: AtomicU64,
    dropped: AtomicU64,
    foreign_rip: AtomicU64,
    foreign_dr0: AtomicU64,
    mixed_dr6: AtomicU64,
    missing_owned_dr6: AtomicU64,
    dr7_not_owned: AtomicU64,
    inactive_activation: AtomicU64,
    identity_mismatch: AtomicU64,
    missing_birth: AtomicU64,
    missing_tls_sample: AtomicU64,
    missing_tls_array: AtomicU64,
    missing_tls_block: AtomicU64,
    tls_slot_mismatch: AtomicU64,
    ring_full: AtomicU64,
    slots: Vec<CaptureSlot>,
}
impl DiagnosticObserver {
    pub(crate) fn from_gate(gate: ObserverGate) -> Self {
        Self {
            gate,
            armed_tid: 0,
            armed_birth: 0,
            armed: AtomicBool::new(false),
            next_slot: AtomicU64::new(0),
            owned_hits: AtomicU64::new(0),
            published: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            foreign_rip: AtomicU64::new(0),
            foreign_dr0: AtomicU64::new(0),
            mixed_dr6: AtomicU64::new(0),
            missing_owned_dr6: AtomicU64::new(0),
            dr7_not_owned: AtomicU64::new(0),
            inactive_activation: AtomicU64::new(0),
            identity_mismatch: AtomicU64::new(0),
            missing_birth: AtomicU64::new(0),
            missing_tls_sample: AtomicU64::new(0),
            missing_tls_array: AtomicU64::new(0),
            missing_tls_block: AtomicU64::new(0),
            tls_slot_mismatch: AtomicU64::new(0),
            ring_full: AtomicU64::new(0),
            slots: (0..MAX_CAPTURES).map(|_| CaptureSlot::new()).collect(),
        }
    }

    /// Mapped validation only; installs nothing.
    pub fn new(config: DiagnosticConfig) -> Result<Self, ObserverError> {
        Ok(Self::from_gate(ObserverGate::validate_mapped(&config)?))
    }

    pub fn gate(&self) -> &ObserverGate {
        &self.gate
    }
    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }
    pub fn capture_count(&self) -> u64 {
        self.published.load(Ordering::Acquire)
    }
    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Acquire)
    }

    /// Aggregate bounded diagnostic snapshot for app logging. Plain
    /// atomic loads; never blocks, allocates, or logs.
    pub fn diagnostic_counts(&self) -> DiagnosticCounts {
        DiagnosticCounts {
            owned_hits: self.owned_hits.load(Ordering::Acquire),
            foreign_rip: self.foreign_rip.load(Ordering::Acquire),
            foreign_dr0: self.foreign_dr0.load(Ordering::Acquire),
            mixed_dr6: self.mixed_dr6.load(Ordering::Acquire),
            missing_owned_dr6: self.missing_owned_dr6.load(Ordering::Acquire),
            dr7_not_owned: self.dr7_not_owned.load(Ordering::Acquire),
            inactive_activation: self.inactive_activation.load(Ordering::Acquire),
            identity_mismatch: self.identity_mismatch.load(Ordering::Acquire),
            missing_birth: self.missing_birth.load(Ordering::Acquire),
            missing_tls_sample: self.missing_tls_sample.load(Ordering::Acquire),
            missing_tls_array: self.missing_tls_array.load(Ordering::Acquire),
            missing_tls_block: self.missing_tls_block.load(Ordering::Acquire),
            tls_slot_mismatch: self.tls_slot_mismatch.load(Ordering::Acquire),
            ring_full: self.ring_full.load(Ordering::Acquire),
            published: self.published.load(Ordering::Acquire),
            dropped: self.dropped.load(Ordering::Acquire),
        }
    }

    /// Count one non-owned hit classification. Lock-free saturating
    /// atomic only: no allocation, logging, or locks (VEH-safe).
    fn note_hit_rejection(&self, class: HitClass) {
        let counter = match class {
            HitClass::Owned => return,
            HitClass::InactiveActivation => &self.inactive_activation,
            HitClass::ForeignRip => &self.foreign_rip,
            HitClass::ForeignDr0 => &self.foreign_dr0,
            HitClass::MixedDr6 => &self.mixed_dr6,
            HitClass::MissingOwnedDr6 => &self.missing_owned_dr6,
            HitClass::Dr7NotOwned => &self.dr7_not_owned,
        };
        inc_saturating(counter);
    }

    /// Count one VEH thread-identity rejection. Lock-free, VEH-safe.
    fn note_identity_mismatch(&self) {
        inc_saturating(&self.identity_mismatch);
    }

    /// Count an otherwise owned hardware hit whose armed thread's creation
    /// identity could not be measured. This path cannot reach `capture_at`.
    fn note_missing_birth(&self) {
        inc_saturating(&self.missing_birth);
        inc_saturating(&self.dropped);
    }
    pub fn get_capture(&self, index: usize) -> Option<Capture> {
        let slot = self.slots.get(index)?;
        if !slot.valid.load(Ordering::Acquire) {
            return None;
        }
        Some(Capture {
            rcx: slot.rcx.load(Ordering::Relaxed),
            rdx: slot.rdx.load(Ordering::Relaxed),
            r15: slot.r15.load(Ordering::Relaxed),
            tid: slot.tid.load(Ordering::Relaxed),
            birth: slot.birth.load(Ordering::Relaxed),
            tls_index: slot.tls_index.load(Ordering::Relaxed),
            timestamp_unix_ms: slot.timestamp_unix_ms.load(Ordering::Relaxed),
            tls: TlsCapture {
                array: slot.array.load(Ordering::Relaxed),
                slot: slot.slot.load(Ordering::Relaxed),
                block: slot.block.load(Ordering::Relaxed),
                plus_1470: slot.plus_1470.load(Ordering::Relaxed),
                plus_1478: slot.plus_1478.load(Ordering::Relaxed),
            },
        })
    }

    /// Arms DR0+L0 on exactly one caller-provided, already-suspended
    /// thread `HANDLE` and installs the VEH handler (process-once).
    ///
    /// Compatibility entry point. Prefer [`Self::arm_retained`] to retain
    /// recovery ownership on failure. Any failure after a debug write is
    /// reported here as `SlotRetainedOnError`, including a proved rollback
    /// whose VEH still needs removal. The caller must fail-stop without
    /// resuming that thread when it cannot retain recovery ownership.
    ///
    /// # Safety
    /// `thread` must be suspended, caller-owned, kept live until `disarm`
    /// on the same handle, with context and query access, cooperatively
    /// parked outside title/VEH code; the image stays valid for the armed lifetime.
    /// `self` is consumed into the leaked static root — never a movable
    /// self behind a handler pointer.
    /// The host module containing the handler must remain mapped for the process
    /// lifetime. On `SlotRetainedOnError`, keep the thread suspended until owned
    /// debug-slot restoration has been independently established.
    pub unsafe fn arm(
        self,
        opt_in: DiagnosticOptIn,
        thread: HANDLE,
    ) -> Result<ArmedDiagnosticObserver, ObserverError> {
        unsafe { self.arm_retained(opt_in, thread) }.map_err(|failure| {
            if failure.retained.is_some() {
                ObserverError::SlotRetainedOnError
            } else {
                failure.error
            }
        })
    }

    /// Arms one cooperatively parked and caller-suspended current-process
    /// thread. Identity, context access and free-slot checks precede the
    /// process claim, leak, VEH registration and all debug-register writes.
    /// After a write, every failure returns the retained slot owner, even
    /// when rollback proved restoration. It can finish VEH removal through
    /// `disarm` while the caller keeps the thread parked and suspended.
    ///
    /// # Safety
    /// The same suspension, mapping and thread-quiescence requirements as
    /// [`Self::arm`] apply. The caller owns the only resume of its suspend
    /// count. A retained failure must never be followed by a thread resume
    /// until its recovery object's `disarm` has returned success.
    pub unsafe fn arm_retained(
        self,
        _opt_in: DiagnosticOptIn,
        thread: HANDLE,
    ) -> Result<ArmedDiagnosticObserver, DiagnosticArmFailure> {
        let tid = unsafe { GetThreadId(thread) };
        let birth = thread_birth(thread).ok_or(ObserverError::InvalidThreadHandle)?;
        if tid == 0
            || tid == unsafe { GetCurrentThreadId() }
            || unsafe { GetProcessIdOfThread(thread) } != unsafe { GetCurrentProcessId() }
        {
            return Err(ObserverError::InvalidThreadHandle.into());
        }
        let mut ctx = get_debug_context(thread).ok_or(ObserverError::ContextAccessFailed)?;
        if !debug_slot_is_free([ctx.Dr0, ctx.Dr1, ctx.Dr2, ctx.Dr3], ctx.Dr7) {
            return Err(ObserverError::DebugSlotOccupied.into());
        }
        let (dr0_before, dr7_before) = (ctx.Dr0, ctx.Dr7);
        if ARM_CLAIM
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(ObserverError::AlreadyArmed.into());
        }
        let bp = self.gate.site as u64;
        let mut observer = self;
        observer.armed_tid = tid;
        observer.armed_birth = birth;
        let root: &'static DiagnosticObserver = Box::leak(Box::new(observer));
        if ROOT.set(root).is_err() {
            return Err(ObserverError::AlreadyArmed.into());
        }
        // Activation is NOT published yet: `BP_ADDR` stays 0, so the VEH
        // below is inert (handler loads it first) until the exact slot
        // read-back succeeds. A `DebugSlotOccupied` refusal therefore
        // cannot intercept a pre-existing DR0 at the same site.
        let veh = unsafe { AddVectoredExceptionHandler(1, Some(Self::veh_handler)) };
        if veh.is_null() {
            return Err(ObserverError::HandlerRegistrationFailed.into());
        }
        VEH_HANDLE.store(veh as usize, Ordering::Release);
        let mut owner = ArmedDiagnosticObserver {
            observer: root,
            slot: OwnedSlotRecord {
                thread_id: tid,
                birth,
                bp,
                dr0_before,
                dr7_before,
                state: SlotState::RetainedOnError,
            },
        };
        ctx.Dr0 = bp;
        ctx.Dr7 = (ctx.Dr7 & !OWNED_DR7_MASK) | DR7_L0_ENABLE; // owned fields: L0 set, G0/RW0/LEN0 zero
        if !set_debug_context(thread, &mut ctx) {
            return Err(DiagnosticArmFailure {
                error: rollback_slot(thread, bp, dr0_before, dr7_before),
                retained: Some(owner),
            });
        }
        let verified = get_debug_context(thread).is_some_and(|v| {
            v.Dr0 == bp
                && v.Dr7 == ((dr7_before & !OWNED_DR7_MASK) | DR7_L0_ENABLE)
                && v.Dr1 == ctx.Dr1
                && v.Dr2 == ctx.Dr2
                && v.Dr3 == ctx.Dr3
        });
        if !verified {
            return Err(DiagnosticArmFailure {
                error: rollback_slot(thread, bp, dr0_before, dr7_before),
                retained: Some(owner),
            });
        }
        root.armed.store(true, Ordering::Release);
        BP_ADDR.store(bp, Ordering::Release);
        owner.slot.state = SlotState::Owned;
        Ok(owner)
    }

    /// Fail-closed publication for one owned hit: missing birth, missing
    /// TLS, a sample whose slot is not exactly `array + saved_index*8`
    /// (or null array/block), or a full ring publishes nothing, counts
    /// one drop plus exactly one per-cause counter, returns `None`.
    /// No OS calls here except the Unix-ms clock read on the publish
    /// path; no allocation, logging, or locks.
    pub(super) fn capture_at(
        &self,
        regs: RegisterSnapshot,
        tid: u32,
        birth: Option<u64>,
        tls: Option<Sample>,
    ) -> Option<Capture> {
        let Some(birth) = birth else {
            inc_saturating(&self.missing_birth);
            inc_saturating(&self.dropped);
            return None;
        };
        let Some(tls) = tls else {
            inc_saturating(&self.missing_tls_sample);
            inc_saturating(&self.dropped);
            return None;
        };
        if !tls_matches_gate(&self.gate, &tls) {
            match classify_tls_gate(&self.gate, &tls) {
                TlsGateClass::MissingArray => inc_saturating(&self.missing_tls_array),
                TlsGateClass::MissingBlock => inc_saturating(&self.missing_tls_block),
                TlsGateClass::SlotMismatch => inc_saturating(&self.tls_slot_mismatch),
                // Unreachable: `tls_matches_gate` is this same classification.
                TlsGateClass::Match => {}
            }
            inc_saturating(&self.dropped);
            return None;
        }
        let index = self.next_slot.fetch_add(1, Ordering::AcqRel);
        if index >= MAX_CAPTURES as u64 {
            inc_saturating(&self.ring_full);
            inc_saturating(&self.dropped);
            return None;
        }
        let tls_capture = TlsCapture::from_sample(tls);
        let capture = Capture {
            rcx: regs.rcx,
            rdx: regs.rdx,
            r15: regs.r15,
            tid,
            birth,
            tls_index: self.gate.saved_index,
            tls: tls_capture,
            timestamp_unix_ms: unix_ms_now(),
        };
        let slot = &self.slots[index as usize];
        slot.rcx.store(capture.rcx, Ordering::Relaxed);
        slot.rdx.store(capture.rdx, Ordering::Relaxed);
        slot.r15.store(capture.r15, Ordering::Relaxed);
        slot.tid.store(capture.tid, Ordering::Relaxed);
        slot.birth.store(capture.birth, Ordering::Relaxed);
        slot.tls_index.store(capture.tls_index, Ordering::Relaxed);
        slot.timestamp_unix_ms
            .store(capture.timestamp_unix_ms, Ordering::Relaxed);
        slot.array.store(tls_capture.array, Ordering::Relaxed);
        slot.slot.store(tls_capture.slot, Ordering::Relaxed);
        slot.block.store(tls_capture.block, Ordering::Relaxed);
        slot.plus_1470
            .store(tls_capture.plus_1470, Ordering::Relaxed);
        slot.plus_1478
            .store(tls_capture.plus_1478, Ordering::Relaxed);
        slot.valid.store(true, Ordering::Release);
        inc_saturating(&self.published);
        Some(capture)
    }

    /// CONTEXT seam for the VEH handler and tests. Foreign hits return
    /// `PassThrough` with `ctx` untouched. Owned hits do `Dr6 &= !1`
    /// (foreign Dr6 bits survive for the next handler), set `EFlags.RF`,
    /// never write Dr7 or any other register, then `capture_at` with the
    /// injected measurements. No OS calls, allocation, logging, or locks.
    pub(super) fn process_context(
        &self,
        ctx: &mut CONTEXT,
        activation_bp: u64,
        tid: u32,
        birth: Option<u64>,
        tls: Option<Sample>,
    ) -> ProcessAction {
        if !owns_hit(ctx.Rip, ctx.Dr6, ctx.Dr0, ctx.Dr7, activation_bp) {
            self.note_hit_rejection(classify_hit(
                ctx.Rip,
                ctx.Dr6,
                ctx.Dr0,
                ctx.Dr7,
                activation_bp,
            ));
            return ProcessAction::PassThrough;
        }
        inc_saturating(&self.owned_hits);
        ctx.Dr6 &= !1;
        ctx.EFlags |= RF_FLAG;
        let regs = RegisterSnapshot::from_context(ctx);
        if self.capture_at(regs, tid, birth, tls).is_some() {
            ProcessAction::Captured
        } else {
            ProcessAction::Dropped
        }
    }

    /// VEH entry: activation address is acquire-loaded first — zero
    /// (not yet armed, disarming, or a failed arm) is inert and returns
    /// untouched, as do a missing root, non-single-step records, an
    /// unarmed root, and any non-owned hit. The error guard is taken
    /// BEFORE measuring TID/birth so their failures restore error state;
    /// sampling happens only after identity+ownership pass.
    pub(crate) unsafe extern "system" fn veh_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
        let activation_bp = BP_ADDR.load(Ordering::Acquire);
        if activation_bp == 0 {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let Some(root) = ROOT.get().copied() else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        let Some(info_ref) = (unsafe { info.as_ref() }) else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        let (Some(rec), Some(ctx)) = (unsafe { info_ref.ExceptionRecord.as_ref() }, unsafe {
            info_ref.ContextRecord.as_mut()
        }) else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        #[cfg(all(feature = "t3", target_env = "msvc"))]
        if rec.ExceptionCode == windows_sys::Win32::Foundation::EXCEPTION_ACCESS_VIOLATION
            && rec.NumberParameters >= 2 && rec.ExceptionInformation[..2] == [1, 0]
        {
            crate::vise_native::note_watchdog(root.gate.loaded_base, ctx.Rip as usize);
        }
        if rec.ExceptionCode != EXCEPTION_SINGLE_STEP || !root.armed.load(Ordering::Acquire) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // Exactly one counter per non-owned debug cause; the context is
        // left untouched and the exception propagates (CONTINUE_SEARCH).
        let class = classify_hit(ctx.Rip, ctx.Dr6, ctx.Dr0, ctx.Dr7, activation_bp);
        if class != HitClass::Owned {
            root.note_hit_rejection(class);
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let _host_guard = HostErrorGuard::new();
        let tid = unsafe { GetCurrentThreadId() };
        let birth = current_thread_birth();
        if tid == root.armed_tid && birth.is_none() {
            root.note_missing_birth();
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if !identity_matches(root.armed_tid, root.armed_birth, tid, birth) {
            root.note_identity_mismatch();
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let sampled = sample(root.gate.saved_index);
        let action = root.process_context(ctx, activation_bp, tid, birth, sampled);
        #[cfg(all(feature = "t3", target_env = "msvc"))]
        context_probe::owned(tid, root.armed_birth, ctx.Rdx,
            sampled.is_some_and(|s| tls_matches_gate(&root.gate, &s)));
        #[cfg(feature = "t3")]
        if let Some(sample) = sampled.filter(|sample| tls_matches_gate(&root.gate, sample)) {
            use windows_sys::Win32::System::Performance::QueryPerformanceCounter;
            let mut counter = 0i64;
            if unsafe { QueryPerformanceCounter(&mut counter) } != 0 && counter > 0 {
                if let Ok(previous) =
                    CONTEXT_SEQUENCE.fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                        value.checked_add(1)
                    })
                {
                    let mut observation = crate::native_service::OwnedContextObservation {
                            thread_id: tid,
                            thread_birth: birth.unwrap_or(0),
                            sequence: previous + 1,
                            captured_qpc: counter as u64,
                            script_context: ctx.Rdx,
                            tls_index: root.gate.saved_index,
                            tls_block: sample.block,
                            tls_context: sample.plus_1478,
                            tls_owner: sample.plus_1470,
                        };
                    crate::native_service::publish_owned_context(observation);
                    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
                    let _ = unsafe { owned_hit_service_call(&mut observation, &root.gate) };
                }
            }
        }
        // Default-off one-shot live getter call on an owned, TLS-valid hit.
        // The selected mode gates R15; the host supplies its own NativeCtx
        // before the original `call *r15` resumes, so the title's own call
        // still executes. A fault never re-enters: the permit is spent.
        #[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
        unsafe {
            live_getter_call_validated(
                ctx.Rcx,
                ctx.Rdx,
                ctx.R15,
                sampled.is_some_and(|sample| tls_matches_gate(&root.gate, &sample)),
            );
        }
        handler_disposition(action, ctx.Dr6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resident_sample::sample_at_array;
    use windows_sys::Win32::System::Diagnostics::Debug::CONTEXT;

    const LOADED_BASE: usize = 0x1_8000_0000;
    const IMAGE_SIZE: usize = 0x0B06_D000;
    const SITE: u64 = LOADED_BASE as u64 + NATIVE_CALL_RVA_0X8B;
    const RF: u32 = 0x10000;

    fn config() -> DiagnosticConfig {
        DiagnosticConfig {
            original_sha256: *crate::SUPPORTED_TITLE_SHA256.as_bytes(),
            preferred_base: crate::SUPPORTED_TITLE_PREFERRED_BASE,
            loaded_base: LOADED_BASE,
            image_size: IMAGE_SIZE,
            saved_tls_index: Some(7),
        }
    }
    fn gate(saved_index: u32) -> ObserverGate {
        ObserverGate {
            loaded_base: LOADED_BASE,
            image_size: IMAGE_SIZE,
            saved_index,
            site: SITE as usize,
        }
    }
    #[cfg(all(feature = "t3", target_env = "msvc"))]
    #[test]
    fn script_probe_accepts_only_the_current_interpreter_receiver() {
        let gate = gate(7);
        let tls = Sample { array: 0x10000, slot: 0x10038, block: 0x30000,
            plus_1470: 0x40000, plus_1478: 0x50000 };
        assert!(script_probe::matches(&gate, tls, 0x50000, 0x60000, LOADED_BASE + 500));
        assert!(!script_probe::matches(&gate, tls, 0x50008, 0x60000, LOADED_BASE + 500));
        assert!(!script_probe::matches(&gate, tls, 0x50000, 0, LOADED_BASE + 500));
        assert!(!script_probe::matches(&gate, tls, 0x50000, 0x60000, LOADED_BASE + IMAGE_SIZE));
        assert!(!script_probe::matches(&gate, Sample {slot: 0x10000,..tls}, 0x50000, 0x60000, LOADED_BASE + 500));
        assert!(!script_probe::matches(&gate, Sample {plus_1470: 0,..tls}, 0x50000, 0x60000, LOADED_BASE + 500));
    }
    fn regs() -> RegisterSnapshot {
        RegisterSnapshot {
            rip: SITE,
            rcx: 0xAAAA_0001,
            rdx: 0xBBBB_0002,
            r15: 0xCCCC_0003,
        }
    }
    fn tls_fixture() -> (Vec<u64>, Vec<u64>, Vec<usize>, usize) {
        let mut zero = vec![0u64; 0x1480 / 8];
        let mut selected = vec![0u64; 0x1480 / 8];
        zero[0x1470 / 8] = 0x1111;
        zero[0x1478 / 8] = 0x2222;
        selected[0x1470 / 8] = 0xAAAA;
        selected[0x1478 / 8] = 0xBBBB;
        let array = vec![zero.as_ptr() as usize, 0, selected.as_ptr() as usize];
        let addr = array.as_ptr() as usize;
        (zero, selected, array, addr)
    }
    type Probe = (u64, u64, u64, u64, u64, u64, u64, u64);
    fn probe(c: &CONTEXT) -> Probe {
        (c.Rip, c.Rax, c.Rcx, c.Rdx, c.R15, c.Dr0, c.Dr6, c.Dr7)
    }
    trait WithDr6 {
        fn with_dr6(self, dr6: u64) -> Self;
    }
    impl WithDr6 for Probe {
        fn with_dr6(mut self, dr6: u64) -> Self {
            self.6 = dr6;
            self
        }
    }
    fn owned_ctx() -> CONTEXT {
        let mut c: CONTEXT = unsafe { std::mem::zeroed() };
        c.Rip = SITE;
        c.Rax = 0x1234;
        c.Rcx = 0xAAAA_0001;
        c.Rdx = 0xBBBB_0002;
        c.R15 = 0xCCCC_0003;
        c.Dr0 = SITE;
        c.Dr6 = 1 | (1 << 16);
        c.Dr7 = 0x5A50_0001;
        c.EFlags = 0x202;
        c
    }

    #[test]
    fn cooperative_thread_arm_disarm_in_fresh_process() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_observer::tests::cooperative_lifecycle_child",
                "--nocapture",
            ])
            .env("SENTINEL_OBSERVER_LIFECYCLE_CHILD", "1")
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "synthetic observer child: {status}");
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("synthetic observer child timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn cooperative_lifecycle_child() {
        if std::env::var_os("SENTINEL_OBSERVER_LIFECYCLE_CHILD").is_none() {
            return;
        }
        use std::os::windows::io::AsRawHandle;
        use std::sync::Arc;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
            THREAD_QUERY_INFORMATION, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
        };

        #[inline(never)]
        extern "C" fn site() -> u64 {
            std::hint::black_box(0x1234u64)
        }
        fn wait(stage: &AtomicU32, wanted: u32) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while stage.load(Ordering::Acquire) != wanted {
                assert!(
                    std::time::Instant::now() < deadline,
                    "cooperative park timed out"
                );
                std::hint::spin_loop();
            }
        }
        let stage = Arc::new(AtomicU32::new(0));
        let result = Arc::new(AtomicU64::new(0));
        let worker_stage = stage.clone();
        let worker_result = result.clone();
        let thread = std::thread::spawn(move || {
            worker_stage.store(1, Ordering::Release);
            wait(&worker_stage, 2);
            worker_result.store(
                std::hint::black_box(site as extern "C" fn() -> u64)(),
                Ordering::Release,
            );
            worker_stage.store(3, Ordering::Release);
            wait(&worker_stage, 4);
            assert_eq!(
                std::hint::black_box(site as extern "C" fn() -> u64)(),
                0x1234
            );
        });
        wait(&stage, 1);
        let raw_handle = thread.as_raw_handle();
        let tid = unsafe { GetThreadId(raw_handle) };
        assert_ne!(tid, 0);
        let handle = unsafe {
            OpenThread(
                THREAD_SUSPEND_RESUME
                    | THREAD_GET_CONTEXT
                    | THREAD_SET_CONTEXT
                    | THREAD_QUERY_INFORMATION,
                0,
                tid,
            )
        };
        assert!(!handle.is_null());
        assert_eq!(unsafe { SuspendThread(handle) }, 0);
        let prior = get_debug_context(handle).unwrap();
        assert!(debug_slot_is_free(
            [prior.Dr0, prior.Dr1, prior.Dr2, prior.Dr3],
            prior.Dr7
        ));

        // An occupied slot must be refused before consuming the process claim.
        let mut foreign = prior;
        foreign.Dr0 = site as *const () as u64;
        foreign.Dr7 = (foreign.Dr7 & !OWNED_DR7_MASK) | DR7_L0_ENABLE;
        assert!(set_debug_context(handle, &mut foreign));
        let foreign_readback = get_debug_context(handle).unwrap_or_else(|| {
            panic!(
                "debug context unreadable immediately after setting occupied slot: {}",
                std::io::Error::last_os_error()
            )
        });
        assert_eq!(foreign_readback.Dr0, site as *const () as u64);
        assert!(!debug_slot_is_free(
            [
                foreign_readback.Dr0,
                foreign_readback.Dr1,
                foreign_readback.Dr2,
                foreign_readback.Dr3,
            ],
            foreign_readback.Dr7
        ));
        assert!(get_debug_context(handle).is_some());
        let make = || {
            DiagnosticObserver::from_gate(ObserverGate {
                loaded_base: site as *const () as usize,
                image_size: 16,
                saved_index: u32::MAX - 1,
                site: site as *const () as usize,
            })
        };
        let refused = unsafe { make().arm_retained(DiagnosticOptIn::ExplicitReadOnly0x8B, handle) };
        assert_eq!(
            refused.err().unwrap().error(),
            ObserverError::DebugSlotOccupied
        );
        let mut restored = prior;
        assert!(set_debug_context(handle, &mut restored));
        let mut armed =
            unsafe { make().arm_retained(DiagnosticOptIn::ExplicitReadOnly0x8B, handle) }
                .unwrap_or_else(|error| panic!("synthetic arm failed: {error}"));
        assert!(armed.observer().is_armed());
        assert_eq!(
            get_debug_context(handle).unwrap().Dr0,
            site as *const () as u64
        );
        assert_eq!(unsafe { ResumeThread(handle) }, 1);
        stage.store(2, Ordering::Release);
        wait(&stage, 3);
        assert_eq!(result.load(Ordering::Acquire), 0x1234);
        assert_eq!(
            armed.observer().capture_count() + armed.observer().dropped_count(),
            1
        );
        assert_eq!(unsafe { SuspendThread(handle) }, 0);
        unsafe { armed.disarm(handle) }.unwrap();
        let repeated =
            unsafe { make().arm_retained(DiagnosticOptIn::ExplicitReadOnly0x8B, handle) };
        assert_eq!(repeated.err().unwrap().error(), ObserverError::AlreadyArmed);
        assert!(armed.is_released());
        let after = get_debug_context(handle).unwrap();
        assert_eq!(after.Dr0, prior.Dr0);
        assert_eq!(
            after.Dr7 & !DR7_FIXED_ONE_MASK,
            prior.Dr7 & !DR7_FIXED_ONE_MASK
        );
        assert_eq!(
            (after.Dr1, after.Dr2, after.Dr3),
            (prior.Dr1, prior.Dr2, prior.Dr3)
        );
        unsafe { armed.disarm(handle) }.unwrap();
        assert_eq!(unsafe { ResumeThread(handle) }, 1);
        stage.store(4, Ordering::Release);
        thread.join().unwrap();
        unsafe { CloseHandle(handle) };
        assert_eq!(
            armed.observer().capture_count() + armed.observer().dropped_count(),
            1
        );
    }

    #[test]
    fn gate_accepts_exact_identity_saved_and_saved_zero() {
        let v = ObserverGate::validate(&config(), &SITE_BYTES_0X8B).unwrap();
        assert_eq!(
            (v.saved_index(), v.loaded_base(), v.image_size(), v.site()),
            (7, LOADED_BASE, IMAGE_SIZE, SITE as usize)
        );
        assert_eq!(v.tls_index_provenance(), "saved_os_assigned");
        let mut cfg = config();
        cfg.saved_tls_index = Some(0);
        let v = ObserverGate::validate(&cfg, &SITE_BYTES_0X8B).unwrap();
        assert_eq!(
            (v.saved_index(), v.tls_index_provenance()),
            (0, "saved_os_assigned_zero")
        );
    }

    #[test]
    fn gate_rejects_identity_base_range_index_and_site_bytes() {
        type Mut = Box<dyn Fn(&mut DiagnosticConfig)>;
        let cases: Vec<(Mut, ObserverError)> = vec![
            (
                Box::new(|c| c.original_sha256[0] ^= 0xFF),
                ObserverError::OriginalHashMismatch,
            ),
            (
                Box::new(|c| c.preferred_base += 0x1000),
                ObserverError::PreferredBaseMismatch,
            ),
            (
                Box::new(|c| c.loaded_base = 0),
                ObserverError::MissingLoadedBase,
            ),
            (
                Box::new(|c| c.image_size = NATIVE_CALL_RVA_0X8B as usize + 2),
                ObserverError::InvalidImageRange,
            ),
            (
                Box::new(|c| c.loaded_base = usize::MAX - 0x1000),
                ObserverError::InvalidImageRange,
            ),
            (
                Box::new(|c| c.saved_tls_index = None),
                ObserverError::MissingTlsIndex,
            ),
            (
                Box::new(|c| c.saved_tls_index = Some(u32::MAX)),
                ObserverError::InvalidTlsIndex,
            ),
        ];
        for (mutate, expected) in cases {
            let mut cfg = config();
            mutate(&mut cfg);
            assert_eq!(
                ObserverGate::validate(&cfg, &SITE_BYTES_0X8B),
                Err(expected)
            );
        }
        for bad in [&[0x41, 0xFF, 0x00][..], &[0x41, 0xFF][..]] {
            assert_eq!(
                ObserverGate::validate(&config(), bad),
                Err(ObserverError::SiteBytesMismatch)
            );
        }
        let mut cfg = config();
        cfg.loaded_base = 0;
        assert!(matches!(
            DiagnosticObserver::new(cfg),
            Err(ObserverError::MissingLoadedBase)
        ));
    }

    #[test]
    fn owns_hit_identity_disposition_and_debug_slot_require_exact_ownership() {
        let other = SITE + 0x1000;
        assert!(owns_hit(SITE, 1, SITE, 1, SITE));
        assert!(owns_hit(
            SITE,
            1 | (1 << 16) | (1 << 4) | (1 << 63),
            SITE,
            0x5A50_0001,
            SITE
        ));
        for bit in [1u32, 2, 3, 13, 14, 15] {
            assert!(!owns_hit(SITE, 1 | (1u64 << bit), SITE, 1, SITE));
        }
        assert!(!owns_hit(other, 1, SITE, 1, SITE));
        assert!(!owns_hit(SITE, 0, SITE, 1, SITE));
        assert!(!owns_hit(SITE, 0b1010, SITE, 1, SITE));
        assert!(!owns_hit(SITE, 1, other, 1, SITE));
        assert!(!owns_hit(SITE, 1, 0, 1, SITE));
        assert!(!owns_hit(SITE, 1, SITE, 0, SITE));
        assert!(!owns_hit(SITE, 1, SITE, 0x5A5A_0000, SITE));
        assert!(!owns_hit(0, 1, 0, 1, 0));
        assert!(identity_matches(4242, 0xBEEF, 4242, Some(0xBEEF)));
        assert!(!identity_matches(4242, 0xBEEF, 4243, Some(0xBEEF)));
        assert!(!identity_matches(4242, 0xBEEF, 4242, Some(0xDEAD)));
        assert!(!identity_matches(4242, 0xBEEF, 4242, None));
        assert!(!identity_matches(0, 0xBEEF, 0, Some(0xBEEF)));
        assert_eq!(
            handler_disposition(ProcessAction::Captured, 0),
            EXCEPTION_CONTINUE_EXECUTION
        );
        assert_eq!(
            handler_disposition(ProcessAction::Captured, 1 << 16),
            EXCEPTION_CONTINUE_EXECUTION
        );
        assert_eq!(
            handler_disposition(ProcessAction::Dropped, 0),
            EXCEPTION_CONTINUE_EXECUTION
        );
        assert_eq!(
            handler_disposition(ProcessAction::Captured, 0xA),
            EXCEPTION_CONTINUE_SEARCH
        );
        assert_eq!(
            handler_disposition(ProcessAction::PassThrough, 0),
            EXCEPTION_CONTINUE_SEARCH
        );
        assert!(debug_slot_is_free([0, 0, 0, 0], 0));
        assert!(debug_slot_is_free([0, 0, 0, 0], 1 << 2));
        assert!(!debug_slot_is_free([0x1000, 0, 0, 0], 0));
        assert!(!debug_slot_is_free([0, 0, 0, 0], 1));
        assert!(!debug_slot_is_free([0, 0, 0, 0], 1 << 1));
        assert!(!debug_slot_is_free([0, 0, 0, 0], 1 << 16));
        assert!(!debug_slot_is_free([0, 0, 0, 0], 1 << 18));
        assert!(!owns_hit(SITE, 1, SITE, 0x5A50_0001 | (1 << 1), SITE));
        assert!(!owns_hit(SITE, 1, SITE, 0x5A50_0001 | (1 << 16), SITE));
        assert!(!owns_hit(SITE, 1, SITE, 0x5A50_0001 | (1 << 18), SITE));
        assert_eq!(
            classify_slot(SITE, 0x5A50_0001, SITE, 0, 0x5A50_0000),
            SlotClass::ExactArmed
        );
        assert_eq!(
            classify_slot(0, 0x5A50_0000, SITE, 0, 0x5A50_0000),
            SlotClass::ExactPrior
        );
        assert_eq!(
            classify_slot(SITE + 0x1000, 0x5A50_0001, SITE, 0, 0x5A50_0000),
            SlotClass::Foreign
        );
        assert_eq!(
            classify_slot(SITE, 0x5A5A_0001, SITE, 0, 0x5A50_0000),
            SlotClass::Foreign
        );
        assert_eq!(
            classify_slot(SITE, 0x5A50_0000, SITE, 0, 0x5A50_0000),
            SlotClass::Foreign
        );
        assert_eq!(
            classify_slot(0, 0x5A50_0001, SITE, 0, 0x5A50_0000),
            SlotClass::Foreign
        );
    }

    #[test]
    fn process_context_owned_hit_captures_preserving_foreign_bits_and_regs() {
        let (_z, selected, _a, addr) = tls_fixture();
        let sampled = sample_at_array(2, addr).expect("slot 2 sample");
        let observer = DiagnosticObserver::from_gate(gate(2));
        let mut ctx = owned_ctx();
        assert_eq!(RegisterSnapshot::from_context(&ctx), regs());
        let before = probe(&ctx);
        assert_eq!(
            observer.process_context(&mut ctx, SITE, 4242, Some(0xBEEF), Some(sampled)),
            ProcessAction::Captured
        );
        assert_eq!(ctx.Dr6, before.6 & !1);
        assert_eq!(ctx.Dr6, 1 << 16);
        assert_eq!(ctx.EFlags, 0x202 | RF);
        assert_eq!(probe(&ctx), before.with_dr6(ctx.Dr6));
        assert_eq!(
            handler_disposition(ProcessAction::Captured, ctx.Dr6),
            EXCEPTION_CONTINUE_EXECUTION
        );
        let cap = observer.get_capture(0).expect("published");
        assert_eq!(
            (cap.rcx, cap.rdx, cap.r15, cap.tid, cap.birth, cap.tls_index),
            (0xAAAA_0001, 0xBBBB_0002, 0xCCCC_0003, 4242, 0xBEEF, 2)
        );
        assert_eq!(
            cap.tls,
            TlsCapture {
                array: addr as u64,
                slot: (addr + 16) as u64,
                block: selected.as_ptr() as u64,
                plus_1470: 0xAAAA,
                plus_1478: 0xBBBB
            }
        );
        assert_eq!((observer.capture_count(), observer.dropped_count()), (1, 0));
    }

    #[test]
    fn owned_count_survives_ring_saturation_and_tls_drops() {
        let (_z, _selected, _a, addr) = tls_fixture();
        let observer = DiagnosticObserver::from_gate(gate(2));
        let mut ctx = owned_ctx();
        let sampled = sample_at_array(2, addr).expect("slot 2 sample");
        for _ in 0..=MAX_CAPTURES {
            ctx.Dr6 |= 1;
            observer.process_context(&mut ctx, SITE, 4242, Some(1), Some(sampled));
        }
        ctx.Dr6 |= 1;
        observer.process_context(&mut ctx, SITE, 4242, Some(1), None);
        let counts = observer.diagnostic_counts();
        assert_eq!(counts.owned_hits, MAX_CAPTURES as u64 + 2);
        assert_eq!((counts.ring_full, counts.missing_tls_sample), (1, 1));
    }

    #[test]
    fn process_context_foreign_hits_pass_through_untouched() {
        let (_z, _s, _a, addr) = tls_fixture();
        let observer = DiagnosticObserver::from_gate(gate(2));
        let mutations: Vec<Box<dyn Fn(&mut CONTEXT)>> = vec![
            Box::new(|c| c.Rip += 0x1000),
            Box::new(|c| c.Dr0 += 0x1000),
            Box::new(|c| c.Dr0 = 0),
            Box::new(|c| c.Dr6 &= !1),
            Box::new(|c| c.Dr7 &= !DR7_L0_ENABLE),
            Box::new(|c| c.Dr7 |= 1 << 1),
            Box::new(|c| c.Dr7 |= 1 << 16),
            Box::new(|c| c.Dr7 |= 1 << 18),
        ];
        for mutate in mutations {
            let mut ctx = owned_ctx();
            mutate(&mut ctx);
            let before = probe(&ctx);
            let eflags = ctx.EFlags;
            let sampled = sample_at_array(2, addr).expect("slot 2 sample");
            assert_eq!(
                observer.process_context(&mut ctx, SITE, 4242, Some(1), Some(sampled)),
                ProcessAction::PassThrough
            );
            assert_eq!(probe(&ctx), before);
            assert_eq!(ctx.EFlags, eflags);
        }
        for bit in [1u32, 2, 3, 13, 14, 15] {
            let mut ctx = owned_ctx();
            ctx.Dr6 |= 1u64 << bit;
            let before = probe(&ctx);
            let eflags = ctx.EFlags;
            let sampled = sample_at_array(2, addr).expect("slot 2 sample");
            assert_eq!(
                observer.process_context(&mut ctx, SITE, 4242, Some(1), Some(sampled)),
                ProcessAction::PassThrough
            );
            assert_eq!(probe(&ctx), before);
            assert_eq!(ctx.EFlags, eflags);
        }
        let mut cold = owned_ctx();
        let before = probe(&cold);
        let sampled = sample_at_array(2, addr).expect("slot 2 sample");
        assert_eq!(
            observer.process_context(&mut cold, 0, 4242, Some(1), Some(sampled)),
            ProcessAction::PassThrough
        );
        assert_eq!(probe(&cold), before);
        assert_eq!(observer.diagnostic_counts().owned_hits, 0);
        assert_eq!((observer.capture_count(), observer.dropped_count()), (0, 0));
    }

    #[test]
    fn process_context_owned_hit_failclosed_drops_publish_nothing() {
        let (_z, _s, _a, addr) = tls_fixture();
        let sampled = sample_at_array(2, addr).expect("slot 2 sample");
        let observer = DiagnosticObserver::from_gate(gate(2));
        let mut ctx = owned_ctx();
        assert_eq!(
            observer.process_context(&mut ctx, SITE, 4242, Some(1), None),
            ProcessAction::Dropped
        );
        assert_eq!(
            (ctx.Dr6, ctx.Dr7, ctx.EFlags),
            (1 << 16, 0x5A50_0001, 0x202 | RF)
        );
        let mut ctx = owned_ctx();
        assert_eq!(
            observer.process_context(&mut ctx, SITE, 4242, None, Some(sampled)),
            ProcessAction::Dropped
        );
        assert_eq!(
            (observer.capture_count(), observer.get_capture(0)),
            (0, None)
        );
        assert_eq!(observer.dropped_count(), 2);
    }

    #[test]
    fn capture_at_injected_tls_saved_zero_slot_mismatch_and_rejections() {
        let (_z, selected, _a, addr) = tls_fixture();
        let at2 = sample_at_array(2, addr).expect("slot 2");
        let at0 = sample_at_array(0, addr).expect("slot 0");
        let observer = DiagnosticObserver::from_gate(gate(2));
        let cap = observer
            .capture_at(regs(), 4242, Some(0x1122_3344_5566_7788), Some(at2))
            .expect("admitted");
        assert_eq!(
            (cap.tid, cap.birth, cap.tls_index),
            (4242, 0x1122_3344_5566_7788, 2)
        );
        assert_eq!(
            cap.tls,
            TlsCapture {
                array: addr as u64,
                slot: (addr + 16) as u64,
                block: selected.as_ptr() as u64,
                plus_1470: 0xAAAA,
                plus_1478: 0xBBBB
            }
        );
        assert_eq!(observer.capture_at(regs(), 4242, Some(1), Some(at0)), None);
        assert_eq!(observer.capture_at(regs(), 4242, None, Some(at2)), None);
        assert_eq!(observer.capture_at(regs(), 4242, Some(1), None), None);
        let empty = Sample {
            array: addr as u64,
            slot: (addr + 16) as u64,
            block: 0,
            plus_1470: 0xAAAA,
            plus_1478: 0xBBBB,
        };
        assert_eq!(
            observer.capture_at(regs(), 4242, Some(1), Some(empty)),
            None
        );
        assert_eq!((observer.capture_count(), observer.dropped_count()), (1, 4));
        let wrong_gate = DiagnosticObserver::from_gate(gate(7));
        assert_eq!(
            wrong_gate.capture_at(regs(), 4242, Some(1), Some(at2)),
            None
        );
        assert_eq!(
            (wrong_gate.capture_count(), wrong_gate.dropped_count()),
            (0, 1)
        );
        let zero_obs = DiagnosticObserver::from_gate(gate(0));
        let cap0 = zero_obs
            .capture_at(regs(), 99, Some(7), Some(at0))
            .expect("admitted");
        assert_eq!(
            (cap0.tls_index, cap0.tls.plus_1470, cap0.tls.plus_1478),
            (0, 0x1111, 0x2222)
        );
        assert_eq!(sample_at_array(1, addr), None);
        assert_eq!(sample_at_array(u32::MAX, addr), None);
        assert_eq!(sample_at_array(0, 0), None);
        let s = Sample {
            array: 1,
            slot: 2,
            block: 3,
            plus_1470: 4,
            plus_1478: 5,
        };
        assert_eq!(
            TlsCapture::from_sample(s),
            TlsCapture {
                array: 1,
                slot: 2,
                block: 3,
                plus_1470: 4,
                plus_1478: 5
            }
        );
    }

    #[test]
    fn capture_at_drops_beyond_bounded_capacity() {
        let (_z, _s, _a, addr) = tls_fixture();
        let sampled = sample_at_array(2, addr).expect("slot 2");
        let observer = DiagnosticObserver::from_gate(gate(2));
        for _ in 0..MAX_CAPTURES {
            assert!(
                observer
                    .capture_at(regs(), 1, Some(1), Some(sampled))
                    .is_some()
            );
        }
        assert_eq!(observer.capture_at(regs(), 1, Some(1), Some(sampled)), None);
        assert_eq!(
            (observer.capture_count(), observer.dropped_count()),
            (MAX_CAPTURES as u64, 1)
        );
        assert!(observer.get_capture(MAX_CAPTURES - 1).is_some());
        assert_eq!(observer.get_capture(MAX_CAPTURES), None);
    }

    #[test]
    fn classify_hit_and_tls_gate_split_each_rejection() {
        assert_eq!(classify_hit(SITE, 1, SITE, 1, SITE), HitClass::Owned);
        assert_eq!(
            classify_hit(SITE, 1, SITE, 1, 0),
            HitClass::InactiveActivation
        );
        assert_eq!(
            classify_hit(SITE + 0x1000, 1, SITE, 1, SITE),
            HitClass::ForeignRip
        );
        assert_eq!(
            classify_hit(SITE, 1, SITE + 0x1000, 1, SITE),
            HitClass::ForeignDr0
        );
        for bit in [1u32, 2, 3, 13, 14, 15] {
            assert_eq!(
                classify_hit(SITE, 1 | (1u64 << bit), SITE, 1, SITE),
                HitClass::MixedDr6
            );
        }
        assert_eq!(
            classify_hit(SITE, 0, SITE, 1, SITE),
            HitClass::MissingOwnedDr6
        );
        assert_eq!(
            classify_hit(SITE, 1 << 16, SITE, 1, SITE),
            HitClass::MissingOwnedDr6
        );
        assert_eq!(classify_hit(SITE, 1, SITE, 0, SITE), HitClass::Dr7NotOwned);
        assert_eq!(
            classify_hit(SITE, 1, SITE, 1 | (1 << 16), SITE),
            HitClass::Dr7NotOwned
        );
        assert!(owns_hit(SITE, 1, SITE, 1, SITE));
        assert!(!owns_hit(SITE + 1, 1, SITE, 1, SITE));

        let (_z, _s, _a, addr) = tls_fixture();
        let valid = sample_at_array(2, addr).expect("slot 2");
        let g = gate(2);
        assert_eq!(classify_tls_gate(&g, &valid), TlsGateClass::Match);
        assert!(tls_matches_gate(&g, &valid));
        let mut s = valid;
        s.array = 0;
        assert_eq!(classify_tls_gate(&g, &s), TlsGateClass::MissingArray);
        let mut s = valid;
        s.block = 0;
        assert_eq!(classify_tls_gate(&g, &s), TlsGateClass::MissingBlock);
        let mut s = valid;
        s.slot += 8;
        assert_eq!(classify_tls_gate(&g, &s), TlsGateClass::SlotMismatch);
        let mut s = valid;
        s.array = u64::MAX;
        assert_eq!(classify_tls_gate(&g, &s), TlsGateClass::SlotMismatch);
    }

    #[test]
    fn capture_at_stamps_unix_ms_timestamp_and_round_trips_slot() {
        let (_z, _s, _a, addr) = tls_fixture();
        let sampled = sample_at_array(2, addr).expect("slot 2");
        let observer = DiagnosticObserver::from_gate(gate(2));
        let cap = observer
            .capture_at(regs(), 4242, Some(0xBEEF), Some(sampled))
            .expect("admitted");
        assert!(cap.timestamp_unix_ms > 0);
        let stored = observer.get_capture(0).expect("published slot 0");
        assert_eq!(stored.timestamp_unix_ms, cap.timestamp_unix_ms);
        let cap2 = observer
            .capture_at(regs(), 4242, Some(0xBEEF), Some(sampled))
            .expect("admitted 2");
        assert!(cap2.timestamp_unix_ms > 0);
        assert_eq!(
            observer.get_capture(1).expect("slot 1").timestamp_unix_ms,
            cap2.timestamp_unix_ms
        );
        assert_eq!(observer.capture_count(), 2);
    }

    #[test]
    fn saturating_counter_is_bounded_at_max() {
        let capped = AtomicU64::new(u64::MAX);
        inc_saturating(&capped);
        assert_eq!(capped.load(Ordering::Relaxed), u64::MAX);
        let normal = AtomicU64::new(41);
        inc_saturating(&normal);
        assert_eq!(normal.load(Ordering::Relaxed), 42);
    }

    #[test]
    fn process_context_each_foreign_rejection_counts_once_and_passes_through() {
        let (_z, _s, _a, addr) = tls_fixture();
        let sampled = sample_at_array(2, addr).expect("slot 2");
        let foreign_total = |o: &DiagnosticObserver| {
            let c = o.diagnostic_counts();
            c.foreign_rip
                + c.foreign_dr0
                + c.mixed_dr6
                + c.missing_owned_dr6
                + c.dr7_not_owned
                + c.inactive_activation
                + c.identity_mismatch
        };
        let run = |mutate: &dyn Fn(&mut CONTEXT), activation: u64| {
            let observer = DiagnosticObserver::from_gate(gate(2));
            let mut ctx = owned_ctx();
            mutate(&mut ctx);
            let before = probe(&ctx);
            let eflags = ctx.EFlags;
            let action =
                observer.process_context(&mut ctx, activation, 4242, Some(1), Some(sampled));
            assert_eq!(action, ProcessAction::PassThrough);
            assert_eq!(
                handler_disposition(action, ctx.Dr6),
                EXCEPTION_CONTINUE_SEARCH
            );
            assert_eq!(probe(&ctx), before);
            assert_eq!(ctx.EFlags, eflags);
            assert_eq!((observer.capture_count(), observer.dropped_count()), (0, 0));
            assert_eq!(foreign_total(&observer), 1);
            observer
        };

        let o = run(&|c: &mut CONTEXT| c.Rip += 0x1000, SITE);
        assert_eq!(o.diagnostic_counts().foreign_rip, 1);

        let o = run(&|c: &mut CONTEXT| c.Dr0 += 0x1000, SITE);
        assert_eq!(o.diagnostic_counts().foreign_dr0, 1);

        for bit in [1u32, 2, 3, 13, 14, 15] {
            let o = run(&|c: &mut CONTEXT| c.Dr6 |= 1u64 << bit, SITE);
            assert_eq!(o.diagnostic_counts().mixed_dr6, 1, "foreign Dr6 bit {bit}");
        }

        let o = run(&|c: &mut CONTEXT| c.Dr6 &= !1, SITE);
        assert_eq!(o.diagnostic_counts().missing_owned_dr6, 1);

        let o = run(&|c: &mut CONTEXT| c.Dr7 |= 1 << 16, SITE);
        assert_eq!(o.diagnostic_counts().dr7_not_owned, 1);

        let o = run(&|c: &mut CONTEXT| c.Dr7 &= !DR7_L0_ENABLE, SITE);
        assert_eq!(o.diagnostic_counts().dr7_not_owned, 1);

        let o = run(&|_c: &mut CONTEXT| {}, 0);
        assert_eq!(o.diagnostic_counts().inactive_activation, 1);
    }

    #[test]
    fn capture_at_each_failclosed_rejection_counts_its_cause() {
        let (_z, _s, _a, addr) = tls_fixture();
        let valid = sample_at_array(2, addr).expect("slot 2");
        let observer = DiagnosticObserver::from_gate(gate(2));

        assert_eq!(observer.capture_at(regs(), 4242, None, Some(valid)), None);
        assert_eq!(observer.capture_at(regs(), 4242, Some(1), None), None);

        let mut no_array = valid;
        no_array.array = 0;
        assert_eq!(
            observer.capture_at(regs(), 4242, Some(1), Some(no_array)),
            None
        );

        let mut no_block = valid;
        no_block.block = 0;
        assert_eq!(
            observer.capture_at(regs(), 4242, Some(1), Some(no_block)),
            None
        );

        let mut wrong_slot = valid;
        wrong_slot.slot += 8;
        assert_eq!(
            observer.capture_at(regs(), 4242, Some(1), Some(wrong_slot)),
            None
        );

        let mut overflow_slot = valid;
        overflow_slot.array = u64::MAX;
        assert_eq!(
            observer.capture_at(regs(), 4242, Some(1), Some(overflow_slot)),
            None
        );

        assert_eq!(
            (observer.capture_count(), observer.get_capture(0)),
            (0, None)
        );
        assert_eq!(
            observer.diagnostic_counts(),
            DiagnosticCounts {
                missing_birth: 1,
                missing_tls_sample: 1,
                missing_tls_array: 1,
                missing_tls_block: 1,
                tls_slot_mismatch: 2,
                dropped: 6,
                ..DiagnosticCounts::default()
            }
        );
    }

    #[test]
    fn capture_at_ring_full_counts_separately_from_other_drops() {
        let (_z, _s, _a, addr) = tls_fixture();
        let sampled = sample_at_array(2, addr).expect("slot 2");
        let observer = DiagnosticObserver::from_gate(gate(2));
        for _ in 0..MAX_CAPTURES {
            assert!(
                observer
                    .capture_at(regs(), 1, Some(1), Some(sampled))
                    .is_some()
            );
        }
        assert_eq!(observer.capture_at(regs(), 1, Some(1), Some(sampled)), None);
        assert_eq!(
            observer.diagnostic_counts(),
            DiagnosticCounts {
                ring_full: 1,
                published: MAX_CAPTURES as u64,
                dropped: 1,
                ..DiagnosticCounts::default()
            }
        );
    }

    #[test]
    fn veh_handler_foreign_and_identity_rejections_count_and_search() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_observer::tests::veh_rejection_child",
                "--nocapture",
            ])
            .env("SENTINEL_OBSERVER_VEH_CHILD", "1")
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "VEH rejection child: {status}");
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("VEH rejection child timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn veh_rejection_child() {
        if std::env::var_os("SENTINEL_OBSERVER_VEH_CHILD").is_none() {
            return;
        }
        use windows_sys::Win32::System::Diagnostics::Debug::{
            EXCEPTION_POINTERS, EXCEPTION_RECORD,
        };
        let mut observer = DiagnosticObserver::from_gate(gate(2));
        observer.armed_tid = 0xDEAD_BEEF; // odd: can never be a real (x4) TID
        observer.armed_birth = 1;
        observer.armed.store(true, Ordering::Release);
        let root: &'static DiagnosticObserver = Box::leak(Box::new(observer));
        assert!(ROOT.set(root).is_ok());
        BP_ADDR.store(SITE, Ordering::Release);

        let call = |ctx: &mut CONTEXT| {
            let mut rec: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
            rec.ExceptionCode = EXCEPTION_SINGLE_STEP;
            let mut ptrs = EXCEPTION_POINTERS {
                ExceptionRecord: &mut rec,
                ContextRecord: ctx,
            };
            unsafe { DiagnosticObserver::veh_handler(&mut ptrs) }
        };

        let mut foreign = owned_ctx();
        foreign.Rip += 0x1000;
        let foreign_before = probe(&foreign);
        let r_foreign = call(&mut foreign);

        let mut mixed = owned_ctx();
        mixed.Dr6 |= 1u64 << 14;
        let mixed_before = probe(&mixed);
        let r_mixed = call(&mut mixed);

        let mut owned_wrong_thread = owned_ctx();
        let owned_before = probe(&owned_wrong_thread);
        let owned_eflags = owned_wrong_thread.EFlags;
        let r_identity = call(&mut owned_wrong_thread);

        BP_ADDR.store(0, Ordering::Release);
        root.armed.store(false, Ordering::Release);

        assert_eq!(r_foreign, EXCEPTION_CONTINUE_SEARCH);
        assert_eq!(probe(&foreign), foreign_before);
        assert_eq!(r_mixed, EXCEPTION_CONTINUE_SEARCH);
        assert_eq!(probe(&mixed), mixed_before);
        assert_eq!(r_identity, EXCEPTION_CONTINUE_SEARCH);
        assert_eq!(probe(&owned_wrong_thread), owned_before);
        assert_eq!(owned_wrong_thread.EFlags, owned_eflags);
        assert_eq!(
            root.diagnostic_counts(),
            DiagnosticCounts {
                foreign_rip: 1,
                mixed_dr6: 1,
                identity_mismatch: 1,
                ..DiagnosticCounts::default()
            }
        );
        assert_eq!((root.capture_count(), root.dropped_count()), (0, 0));
    }

    #[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn owned_hit_service_dispatches_with_live_getter_disabled() {
        use crate::native_service::{
            OwnedContextObservation, OwnedHitDrainOutcome, register_owned_hit_drain,
        };
        use std::cell::Cell;

        struct DrainRecord {
            calls: Cell<u32>,
            hit: Cell<Option<(OwnedContextObservation, usize, usize)>>,
        }
        unsafe extern "system" fn record_drain(
            ctx: *mut c_void,
            observation: OwnedContextObservation,
            loaded_base: usize,
            image_size: usize,
        ) -> OwnedHitDrainOutcome {
            let record = unsafe { &*ctx.cast::<DrainRecord>() };
            record.calls.set(record.calls.get() + 1);
            record.hit.set(Some((observation, loaded_base, image_size)));
            OwnedHitDrainOutcome::RefusedNoPending
        }

        let _guard = crate::native_service::REGISTRATION_TEST_LOCK.lock().unwrap();
        assert!(!LIVE_ENABLED.load(Ordering::Acquire));
        let record = DrainRecord {
            calls: Cell::new(0),
            hit: Cell::new(None),
        };
        let mut observation = OwnedContextObservation {
            thread_id: 4242,
            thread_birth: 27,
            sequence: 22,
            captured_qpc: 1000,
            script_context: 0x10000,
            tls_index: 7,
            tls_block: 0x20000,
            tls_context: 0x30000,
            tls_owner: 0x40000,
        };
        let gate = gate(7);
        // SAFETY: record outlives the registration; only this test dispatches
        // the callback, and guard drop fences callbacks before record is dropped.
        let registration = unsafe {
            register_owned_hit_drain(record_drain, &record as *const DrainRecord as *mut c_void)
                .unwrap()
        };
        assert_eq!(
            unsafe { owned_hit_service_call(&mut observation, &gate) },
            Some(OwnedHitDrainOutcome::RefusedNoObserver)
        );
        assert_eq!(record.calls.get(), 0);

        registration.set_enabled(true);
        assert_eq!(
            unsafe { owned_hit_service_call(&mut observation, &gate) },
            Some(OwnedHitDrainOutcome::RefusedNoPending)
        );
        assert_eq!(record.calls.get(), 1);
        assert_eq!(record.hit.get(), Some((observation, LOADED_BASE, IMAGE_SIZE)));
        assert!(!LIVE_ENABLED.load(Ordering::Acquire));

        let mut invalid = observation;
        invalid.script_context = 0;
        assert_eq!(unsafe { owned_hit_service_call(&mut invalid, &gate) }, None);
        assert_eq!(record.calls.get(), 1);

        registration.set_enabled(false);
        assert_eq!(
            unsafe { owned_hit_service_call(&mut observation, &gate) },
            Some(OwnedHitDrainOutcome::RefusedNoObserver)
        );
        assert_eq!(record.calls.get(), 1);
        registration.set_enabled(true);
        drop(registration);
        assert_eq!(
            unsafe { owned_hit_service_call(&mut observation, &gate) },
            Some(OwnedHitDrainOutcome::RefusedNoObserver)
        );
        assert_eq!(record.calls.get(), 1);
    }

    /// Tests accessing `LIVE_*` share the registration lock. This checks both
    /// modes, refusal before commitment, one-shot execution, and retained faults.
    #[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn live_getter_first_hit_calls_despite_wrong_r15_and_never_retries() {
        let _guard = crate::native_service::REGISTRATION_TEST_LOCK.lock().unwrap();
        static SLOT: AtomicU32 = AtomicU32::new(0xFFFF_FFF0);

        fn reset() {
            LIVE_MODE.store(0, Ordering::Release);
            LIVE_ENABLE_CLAIM.store(false, Ordering::Release);
            LIVE_ENABLED.store(false, Ordering::Release);
            LIVE_PERMIT.store(PERMIT_UNUSED, Ordering::Release);
            LIVE_TARGET.store(0, Ordering::Release);
            LIVE_GLOBAL.store(0, Ordering::Release);
            LIVE_SITE.store(0, Ordering::Release);
            LIVE_HITS.store(0, Ordering::Release);
            LIVE_WRONG_TARGET.store(0, Ordering::Release);
            LIVE_CONTEXT_REFUSED.store(0, Ordering::Release);
            LIVE_RET.store(0, Ordering::Release);
            LIVE_RET_WRITTEN.store(false, Ordering::Release);
            LIVE_GLOBAL_BEFORE.store(0, Ordering::Release);
            LIVE_GLOBAL_AFTER.store(0, Ordering::Release);
            LIVE_RCX.store(0, Ordering::Release);
            LIVE_SCRIPT_CONTEXT.store(0, Ordering::Release);
            LIVE_RET_PTR.store(0, Ordering::Release);
            LIVE_SIGN_EXTENDED.store(0, Ordering::Release);
            LIVE_MATCHES.store(false, Ordering::Release);
            LIVE_TID.store(0, Ordering::Release);
        }

        reset();
        let target = crate::native_fault::fixture(false) as usize as u64;
        LIVE_TARGET.store(target, Ordering::Release);
        LIVE_GLOBAL.store(std::ptr::addr_of!(SLOT) as u64, Ordering::Release);
        LIVE_SITE.store(SITE, Ordering::Release);
        LIVE_ENABLED.store(true, Ordering::Release);

        LIVE_MODE.store(1, Ordering::Release);
        unsafe { live_getter_call_validated(0xAAAA, 0xBBBB, target, false) };
        assert_eq!(live_getter_snapshot().permit, LivePermit::Unused);
        assert_eq!(live_getter_snapshot().context_refused, 1);
        LIVE_HITS.store(0, Ordering::Release);
        LIVE_CONTEXT_REFUSED.store(0, Ordering::Release);
        unsafe { live_getter_fixture_call(0xAAAA, 0xBBBB, 0xCCCC) };
        assert_eq!(live_getter_snapshot().permit, LivePermit::Unused);
        assert_eq!(live_getter_snapshot().wrong_target, 1);
        assert!(!live_getter_snapshot().ret_written);
        LIVE_MODE.store(0, Ordering::Release);
        LIVE_HITS.store(0, Ordering::Release);
        LIVE_WRONG_TARGET.store(0, Ordering::Release);

        // A live R15 that is not the target is evidence, not a gate.
        unsafe { live_getter_fixture_call(0xAAAA, 0xBBBB, 0xCCCC) };
        let first = live_getter_snapshot();
        assert_eq!(first.permit, LivePermit::FinishedClean);
        assert!(first.permit.is_real_return());
        assert!(first.ret_written);
        assert_eq!(first.ret, 0x1234_5678);
        assert_eq!(first.hits, 1);
        assert_eq!(first.wrong_target, 1);
        assert_eq!(first.rcx, 0xAAAA);
        assert_eq!(first.script_context, 0xBBBB);
        assert_eq!(first.global_before, 0xFFFF_FFF0);
        assert_eq!(first.sign_extended, 0xFFFF_FFFF_FFFF_FFF0);
        assert!(!first.matches_expected);

        // A second owned hit is counted and still never calls again.
        unsafe { live_getter_fixture_call(0xDDDD, 0xEEEE, target) };
        let second = live_getter_snapshot();
        assert_eq!(second.permit, LivePermit::FinishedClean);
        assert_eq!(second.ret, 0x1234_5678);
        assert_eq!(second.rcx, 0xAAAA, "second hit must not re-enter the call");
        assert_eq!(second.hits, 2);
        assert_eq!(second.wrong_target, 1);

        reset();
        LIVE_TARGET.store(target, Ordering::Release);
        LIVE_GLOBAL.store(std::ptr::addr_of!(SLOT) as u64, Ordering::Release);
        LIVE_SITE.store(SITE, Ordering::Release);
        LIVE_MODE.store(1, Ordering::Release);
        LIVE_ENABLED.store(true, Ordering::Release);
        unsafe { live_getter_fixture_call(0xAAAA, 0xBBBB, target) };
        assert_eq!(live_getter_snapshot().permit, LivePermit::FinishedClean);
        assert_eq!(live_getter_snapshot().mode, LiveCallMode::Dispatched);
        assert_eq!(live_getter_snapshot().wrong_target, 0);

        // An access violation is retained as `FaultedOrUnknown`, never retried.
        reset();
        LIVE_TARGET.store(
            crate::native_fault::fixture(true) as usize as u64,
            Ordering::Release,
        );
        LIVE_GLOBAL.store(std::ptr::addr_of!(SLOT) as u64, Ordering::Release);
        LIVE_SITE.store(SITE, Ordering::Release);
        LIVE_ENABLED.store(true, Ordering::Release);
        unsafe { live_getter_fixture_call(0x1111, 0x2222, 0x3333) };
        let faulted = live_getter_snapshot();
        assert_eq!(faulted.permit, LivePermit::FaultedOrUnknown);
        assert!(!faulted.permit.is_real_return());
        assert!(!faulted.ret_written);
        assert_eq!(faulted.rcx, 0x1111);
        assert_eq!(faulted.script_context, 0x2222);
        unsafe { live_getter_fixture_call(0x4444, 0x5555, 0x6666) };
        let after_fault = live_getter_snapshot();
        assert_eq!(after_fault.permit, LivePermit::FaultedOrUnknown);
        assert_eq!(after_fault.hits, 2, "the retry is counted, never entered");

        reset();
    }

    #[test]
    fn live_permit_maps_only_a_clean_return_to_real() {
        assert!(LivePermit::FinishedClean.is_real_return());
        assert_eq!(
            LivePermit::from_raw(PERMIT_FINISHED),
            LivePermit::FinishedClean
        );
        assert_eq!(
            LivePermit::from_raw(PERMIT_FAULTED),
            LivePermit::FaultedOrUnknown
        );
        assert_eq!(
            LivePermit::from_raw(PERMIT_COMMITTED),
            LivePermit::Committed
        );
        assert_eq!(LivePermit::from_raw(PERMIT_UNUSED), LivePermit::Unused);
        assert_eq!(LivePermit::from_raw(0xEE), LivePermit::Unused);
        for permit in [
            LivePermit::Unused,
            LivePermit::Committed,
            LivePermit::FaultedOrUnknown,
        ] {
            assert!(!permit.is_real_return());
        }
        assert_eq!(
            [
                LivePermit::Unused.as_str(),
                LivePermit::Committed.as_str(),
                LivePermit::FinishedClean.as_str(),
                LivePermit::FaultedOrUnknown.as_str(),
            ],
            ["Unused", "Committed", "FinishedClean", "FaultedOrUnknown"]
        );
    }

    #[test]
    fn live_modes_refuse_missing_targets_and_gate_dispatch() {
        assert!(LiveCallMode::HostInitiated.permits(10, 20));
        assert!(!LiveCallMode::Dispatched.permits(10, 20));
        assert!(LiveCallMode::Dispatched.permits(10, 10));
        for mode in [LiveCallMode::HostInitiated, LiveCallMode::Dispatched] {
            assert!(!mode.permits(0, 0));
        }
    }
}
