//! Owned context observations and the blocked off-VEH native scheduling seam.
//! Observations contain addresses as evidence; they never extend a title lifetime.

#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::convert::Infallible;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use sentinel_plugin_abi::NativeCtx;
use sentinel_plugin_abi::managed_native::{GTA6_1_0_2_1_ORIGINAL_SHA256, NativeCallStatus};

pub const EXPLICIT_RVA_TAG: u64 = 0x5256_4100_0000_0000;
pub const EXPLICIT_RVA_MASK: u64 = 0xffff_ffff_0000_0000;
pub const MAX_CONTEXT_AGE_MILLISECONDS: u64 = 250;
pub const AV_BOUNDARY_COMPILED: bool =
    cfg!(all(windows, target_arch = "x86_64", target_env = "msvc"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeReader {
    pub rva: u32,
    pub global_rva: u32,
    pub argument_count: u32,
    pub return_count: u32,
}

/// Exact RVA selectors only. None of these rows has a proven public name/hash.
pub const NATIVE_READERS: [NativeReader; 3] = [
    NativeReader {
        rva: 0x03e8_5810,
        global_rva: 0x0abb_ef40,
        argument_count: 0,
        return_count: 1,
    },
    NativeReader {
        rva: 0x03e8_57d0,
        global_rva: 0x0a94_3768,
        argument_count: 0,
        return_count: 1,
    },
    NativeReader {
        rva: 0x03e8_5700,
        global_rva: 0x0abb_ef44,
        argument_count: 0,
        return_count: 1,
    },
];

pub const fn explicit_rva_selector(rva: u32) -> u64 {
    EXPLICIT_RVA_TAG | rva as u64
}

pub const fn selector_rva(selector: u64) -> Option<u32> {
    if selector & EXPLICIT_RVA_MASK == EXPLICIT_RVA_TAG {
        Some(selector as u32)
    } else {
        None
    }
}

pub fn native_reader(selector: u64) -> Option<&'static NativeReader> {
    let rva = selector_rva(selector)?;
    NATIVE_READERS.iter().find(|entry| entry.rva == rva)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadIdentity {
    pub thread_id: u32,
    pub thread_birth: u64,
}

/// Publish only after the observer has authenticated ownership of the hit.
/// TLS context/owner are the sampled +0x1478/+0x1470 values, respectively.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct OwnedContextObservation {
    pub thread_id: u32,
    pub thread_birth: u64,
    pub sequence: u64,
    pub captured_qpc: u64,
    pub script_context: u64,
    pub tls_index: u32,
    pub tls_block: u64,
    pub tls_context: u64,
    pub tls_owner: u64,
}

impl OwnedContextObservation {
    pub const fn thread(self) -> ThreadIdentity {
        ThreadIdentity {
            thread_id: self.thread_id,
            thread_birth: self.thread_birth,
        }
    }
}

struct ContextStore {
    stamp: AtomicU64,
    thread_id: AtomicU32,
    thread_birth: AtomicU64,
    sequence: AtomicU64,
    captured_qpc: AtomicU64,
    script_context: AtomicU64,
    tls_index: AtomicU32,
    tls_block: AtomicU64,
    tls_context: AtomicU64,
    tls_owner: AtomicU64,
}

impl ContextStore {
    const fn new() -> Self {
        Self {
            stamp: AtomicU64::new(0),
            thread_id: AtomicU32::new(0),
            thread_birth: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
            captured_qpc: AtomicU64::new(0),
            script_context: AtomicU64::new(0),
            tls_index: AtomicU32::new(0),
            tls_block: AtomicU64::new(0),
            tls_context: AtomicU64::new(0),
            tls_owner: AtomicU64::new(0),
        }
    }

    fn publish(&self, value: OwnedContextObservation) -> bool {
        if value.thread_id == 0
            || value.thread_birth == 0
            || value.sequence == 0
            || value.captured_qpc == 0
            || value.script_context == 0
            || value.tls_block == 0
        {
            return false;
        }
        let stamp = self.stamp.load(Ordering::Acquire);
        if stamp & 1 != 0
            || stamp > u64::MAX - 2
            || self
                .stamp
                .compare_exchange(stamp, stamp + 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return false;
        }
        // Sequentially consistent field operations keep each accepted snapshot
        // between the two matching stamp reads, including on weak architectures.
        self.thread_id.store(value.thread_id, Ordering::SeqCst);
        self.thread_birth
            .store(value.thread_birth, Ordering::SeqCst);
        self.sequence.store(value.sequence, Ordering::SeqCst);
        self.captured_qpc
            .store(value.captured_qpc, Ordering::SeqCst);
        self.script_context
            .store(value.script_context, Ordering::SeqCst);
        self.tls_index.store(value.tls_index, Ordering::SeqCst);
        self.tls_block.store(value.tls_block, Ordering::SeqCst);
        self.tls_context.store(value.tls_context, Ordering::SeqCst);
        self.tls_owner.store(value.tls_owner, Ordering::SeqCst);
        self.stamp.store(stamp + 2, Ordering::SeqCst);
        true
    }

    fn snapshot(&self) -> Option<OwnedContextObservation> {
        for _ in 0..3 {
            let stamp = self.stamp.load(Ordering::SeqCst);
            if stamp == 0 {
                return None;
            }
            if stamp & 1 != 0 {
                continue;
            }
            let value = OwnedContextObservation {
                thread_id: self.thread_id.load(Ordering::SeqCst),
                thread_birth: self.thread_birth.load(Ordering::SeqCst),
                sequence: self.sequence.load(Ordering::SeqCst),
                captured_qpc: self.captured_qpc.load(Ordering::SeqCst),
                script_context: self.script_context.load(Ordering::SeqCst),
                tls_index: self.tls_index.load(Ordering::SeqCst),
                tls_block: self.tls_block.load(Ordering::SeqCst),
                tls_context: self.tls_context.load(Ordering::SeqCst),
                tls_owner: self.tls_owner.load(Ordering::SeqCst),
            };
            if self.stamp.load(Ordering::SeqCst) == stamp {
                return Some(value);
            }
        }
        None
    }
}

static OWNED_CONTEXT: ContextStore = ContextStore::new();

/// Bounded, atomic-only publication. Does not allocate, log, dereference title
/// storage, lock, call a native, or grant execution authority. Contention drops
/// this observation instead of waiting inside an exception handler.
pub fn publish_owned_context(value: OwnedContextObservation) -> bool {
    OWNED_CONTEXT.publish(value)
}

pub fn owned_context_snapshot() -> Option<OwnedContextObservation> {
    OWNED_CONTEXT.snapshot()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextState {
    Unavailable,
    ClockUnavailable,
    ClockRegressed,
    Stale,
    WrongThread,
    WrongThreadBirth,
    MissingTlsContext,
    RecentObservationOnly,
}

pub fn context_state(
    observation: Option<OwnedContextObservation>,
    expected: Option<ThreadIdentity>,
    now_qpc: u64,
    qpc_frequency: u64,
) -> ContextState {
    let Some(value) = observation else {
        return ContextState::Unavailable;
    };
    if qpc_frequency == 0 || now_qpc == 0 {
        return ContextState::ClockUnavailable;
    }
    let Some(age) = now_qpc.checked_sub(value.captured_qpc) else {
        return ContextState::ClockRegressed;
    };
    if u128::from(age) * 1000 > u128::from(qpc_frequency) * u128::from(MAX_CONTEXT_AGE_MILLISECONDS)
    {
        return ContextState::Stale;
    }
    if let Some(expected) = expected {
        if expected.thread_id != value.thread_id {
            return ContextState::WrongThread;
        }
        if expected.thread_birth != value.thread_birth {
            return ContextState::WrongThreadBirth;
        }
    }
    if value.tls_context == 0 || value.tls_owner == 0 {
        return ContextState::MissingTlsContext;
    }
    ContextState::RecentObservationOnly
}

/// QPC clock for evidence freshness only. Call outside the VEH, or publish the
/// observer's already-sampled counter. Clock readings never qualify a lifetime.
pub fn qpc_clock() -> Option<(u64, u64)> {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
    {
        use windows_sys::Win32::System::Performance::{
            QueryPerformanceCounter, QueryPerformanceFrequency,
        };
        let mut counter = 0i64;
        let mut frequency = 0i64;
        if unsafe { QueryPerformanceCounter(&mut counter) } == 0
            || unsafe { QueryPerformanceFrequency(&mut frequency) } == 0
            || counter <= 0
            || frequency <= 0
        {
            return None;
        }
        Some((counter as u64, frequency as u64))
    }
    #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64")))]
    {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    Disabled,
    OriginalBuildMismatch,
    MappedBuildMismatch,
    InvalidImageRange,
    MissingSavedTlsIndex,
    BoundaryUnavailable,
    NoProvenOffVehTickSeam,
    Closing,
    RetainedAfterFault,
    VehOwnedHitReady,
    VehOwnedHitObserverUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceImage {
    pub original_sha256: [u8; 32],
    pub mapped_original_sha256: [u8; 32],
    pub loaded_base: usize,
    pub image_size: usize,
    pub saved_tls_index: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readiness {
    pub status: NativeCallStatus,
    pub reason: BlockReason,
    pub context: ContextState,
    pub observation: Option<OwnedContextObservation>,
    pub boundary_compiled: bool,
    pub execution_authority: bool,
}

/// Execution admission mode of a [`TitleNativeSource`].
///
/// `Refused` (default) retains the fail-closed diagnostic behavior.
/// `VehOwnedHit` admits execution only through a live observer-owned hit
/// (see `drain_veh_owned_hit`); it never admits based on the last published
/// observation, so a call may pend before the first hit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionMode {
    #[default]
    Refused,
    VehOwnedHit,
}

pub struct TitleNativeSource {
    enabled: bool,
    image: ServiceImage,
    mode: ExecutionMode,
}

impl TitleNativeSource {
    /// Image metadata is checked here; this constructor does not inspect memory
    /// and cannot issue a qualified tick permit.
    pub const fn new(enabled: bool, image: ServiceImage) -> Self {
        Self {
            enabled,
            image,
            mode: ExecutionMode::Refused,
        }
    }

    /// Explicit-mode constructor. `ExecutionMode::VehOwnedHit` still requires
    /// a registered, enabled observer at readiness time; pending service
    /// calls wait for the next owned hit even before the first observation.
    pub const fn with_execution_mode(
        enabled: bool,
        image: ServiceImage,
        mode: ExecutionMode,
    ) -> Self {
        Self { enabled, image, mode }
    }

    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    pub const fn execution_mode(&self) -> ExecutionMode {
        self.mode
    }

    pub const fn image(&self) -> ServiceImage {
        self.image
    }

    pub fn readiness(&self) -> Readiness {
        let observation = owned_context_snapshot();
        let (now, frequency) = qpc_clock().unwrap_or((0, 0));
        let context = context_state(observation, None, now, frequency);
        let (status, reason) = if !self.enabled {
            (NativeCallStatus::Unsupported, BlockReason::Disabled)
        } else if self.image.original_sha256 != GTA6_1_0_2_1_ORIGINAL_SHA256 {
            (
                NativeCallStatus::BuildMismatch,
                BlockReason::OriginalBuildMismatch,
            )
        } else if self.image.mapped_original_sha256 != GTA6_1_0_2_1_ORIGINAL_SHA256 {
            (
                NativeCallStatus::BuildMismatch,
                BlockReason::MappedBuildMismatch,
            )
        } else if self.image.loaded_base == 0
            || self
                .image
                .loaded_base
                .checked_add(self.image.image_size)
                .is_none()
            || NATIVE_READERS.iter().any(|entry| {
                entry.rva as usize >= self.image.image_size
                    || (entry.global_rva as usize)
                        .checked_add(4)
                        .is_none_or(|end| end > self.image.image_size)
            })
        {
            (NativeCallStatus::NotReady, BlockReason::InvalidImageRange)
        } else if self
            .image
            .saved_tls_index
            .is_none_or(|index| index == u32::MAX)
        {
            (
                NativeCallStatus::NotReady,
                BlockReason::MissingSavedTlsIndex,
            )
        } else if !AV_BOUNDARY_COMPILED {
            (NativeCallStatus::NotReady, BlockReason::BoundaryUnavailable)
        } else if self.mode == ExecutionMode::VehOwnedHit
            && (!veh_observer_ready(&self.image) || !owned_hit_observer_ready())
        {
            // Freshness of the last observation is deliberately not an
            // admission input here: an armed, registered observer admits
            // pending calls that wait for the next owned hit.
            (
                NativeCallStatus::NotReady,
                BlockReason::VehOwnedHitObserverUnavailable,
            )
        } else if self.mode == ExecutionMode::VehOwnedHit {
            (NativeCallStatus::Ok, BlockReason::VehOwnedHitReady)
        } else {
            (
                NativeCallStatus::NotReady,
                BlockReason::NoProvenOffVehTickSeam,
            )
        };
        let execution_authority = reason == BlockReason::VehOwnedHitReady;
        Readiness {
            status,
            reason,
            context,
            observation,
            boundary_compiled: AV_BOUNDARY_COMPILED,
            execution_authority,
        }
    }

    /// There is no safe seam issuer in this source. A recent observation remains
    /// diagnostic, including when the caller happens to be on title-main.
    pub fn acquire_tick_permit(&self) -> Result<QualifiedOffVehTick<'_>, Readiness> {
        Err(self.readiness())
    }
}

/// No production constructor exists. A cached context, a boolean or a thread
/// marker cannot fill the independent lifetime/phase/restoration proof.
pub struct QualifiedOffVehTick<'a> {
    _unproven: Infallible,
    source: &'a TitleNativeSource,
    observation: OwnedContextObservation,
    _same_thread: PhantomData<Rc<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryOutcome {
    Returned,
    AccessViolation,
    Refused,
}

impl QualifiedOffVehTick<'_> {
    /// The only service native-entry path. It requires the currently unavailable
    /// tick permit, and uses the existing AV-only shim. It is never a VEH drain.
    ///
    /// # Safety
    /// `ctx` and its argument/return storage must remain valid for the complete
    /// synchronous call. The permit issuer must independently authenticate the
    /// image, live activation, current OS thread/birth, title TLS, global-read
    /// stability, error-state restoration and source fencing. An AV must retain
    /// the request and source; no retry is authorized.
    pub unsafe fn invoke_reader(&self, target_rva: u32, ctx: &mut NativeCtx) -> BoundaryOutcome {
        let Some(reader) = NATIVE_READERS
            .iter()
            .find(|reader| reader.rva == target_rva)
        else {
            return BoundaryOutcome::Refused;
        };
        if ctx.arg_count != reader.argument_count
            || ctx.ret_count != reader.return_count
            || !ctx.args.is_null()
            || ctx.ret.is_null()
        {
            return BoundaryOutcome::Refused;
        }
        let Some(target) = self
            .source
            .image
            .loaded_base
            .checked_add(target_rva as usize)
        else {
            return BoundaryOutcome::Refused;
        };
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        {
            let function: crate::native_fault::NativeGetter =
                unsafe { std::mem::transmute(target) };
            if unsafe {
                crate::native_fault::call(
                    function,
                    ctx,
                    self.observation.script_context as *mut std::ffi::c_void,
                )
            } {
                BoundaryOutcome::Returned
            } else {
                BoundaryOutcome::AccessViolation
            }
        }
        #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
        {
            let _ = (target, &self.observation);
            BoundaryOutcome::Refused
        }
    }
}

// ---------------------------------------------------------------------------
// Owned-hit single slot (production VEH authority path)
// ---------------------------------------------------------------------------
//
// Exactly one request may pend process-wide. A service call fills the slot
// off-VEH (`try_fill`); only a live observer hit may drain it
// (`drain_execute_with_image`, reached in production solely via
// `drain_veh_owned_hit` from the observer-minted authority). Take/execute/
// publish use atomics only: no lock, allocation, logging, or panic path.
// A fault retains the slot in `SLOT_FAULT` and closes admission forever.
// The app must reject `SENTINEL_T3_LIVE_GETTER=1` combined with
// `ExecutionMode::VehOwnedHit` (parent/app leaf enforces); this core does
// not arbitrate against the legacy one-shot getter.
//
// The fixed callback type below is host-internal trusted plumbing: the
// app-facing registration API is
// `sentinel_plugin_host::NativeCallService::register_veh_service`, which
// exposes no raw pointers. Never hand the title-level registration to a
// plugin or managed caller.

/// Return-slot canaries; must stay identical to
/// `sentinel_plugin_host::native_call_marshal::poisoned_returns`.
pub const OWNED_HIT_POISONED_RETURNS: [u64; 8] = [
    0x5052_504F_4953_0101,
    0x5052_504F_4953_0102,
    0x5052_504F_4953_0103,
    0x5052_504F_4953_0104,
    0x5052_504F_4953_0105,
    0x5052_504F_4953_0106,
    0x5052_504F_4953_0107,
    0x5052_504F_4953_0108,
];

const SLOT_EMPTY: u8 = 0;
const SLOT_FILLING: u8 = 1;
const SLOT_FILLED: u8 = 2;
const SLOT_ACTIVE: u8 = 3;
const SLOT_DONE: u8 = 4;
const SLOT_CANCELLED: u8 = 5;
const SLOT_FAULT: u8 = 6;

/// One validated pending request. `deadline_qpc == 0` disables the drain-side
/// expiry check (the waiting caller's own deadline still governs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnedHitFill {
    pub generation: u64,
    pub request_id: u64,
    pub rva: u32,
    pub target: usize,
    pub global: usize,
    pub image_base: usize,
    pub image_size: usize,
    pub saved_tls_index: u32,
    pub deadline_qpc: u64,
    pub qpc_frequency: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedHitFillError {
    Busy,
    FaultRetained,
    Closed,
    UnknownReader,
    InvalidTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedHitPoll {
    Pending,
    Active,
    Done { ret: u64 },
    Cancelled,
    Fault,
    Empty,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OwnedHitDrainOutcome {
    ExecutedClean = 1,
    FaultRetained = 2,
    RefusedNoPending = 3,
    RefusedClosed = 4,
    RefusedExpiredPending = 5,
    RefusedStaleHit = 6,
    RefusedBoundaryUnavailable = 7,
    RefusedNoObserver = 8,
    RefusedNotVehOwnedHitMode = 9,
}

/// Per-hit execution evidence, published by the drain before its terminal
/// state store and cleared at fill. `matches_expected` is
/// `global_before == global_after && ret == sign_extend(global_before)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnedHitEvidence {
    pub generation: u64,
    pub request_id: u64,
    pub rva: u32,
    pub thread_id: u32,
    pub thread_birth: u64,
    pub sequence: u64,
    pub captured_qpc: u64,
    pub script_context: u64,
    pub global_before: u32,
    pub global_after: u32,
    pub ret: u64,
    pub ret_written: bool,
    pub matches_expected: bool,
}

/// Preallocated single-slot state. The return buffer is touched only under
/// atomic state ownership: filler while `FILLING`, title entry while
/// `ACTIVE`, waiter read while `DONE`. All transitions are `SeqCst`.
pub struct OwnedHitSlot {
    state: AtomicU8,
    closed: AtomicBool,
    waiter_gone: AtomicBool,
    generation: AtomicU64,
    request_id: AtomicU64,
    rva: AtomicU32,
    target: AtomicUsize,
    global: AtomicUsize,
    image_base: AtomicUsize,
    image_size: AtomicUsize,
    saved_tls_index: AtomicU32,
    deadline_qpc: AtomicU64,
    qpc_frequency: AtomicU64,
    ev_thread_id: AtomicU32,
    ev_thread_birth: AtomicU64,
    ev_sequence: AtomicU64,
    ev_captured_qpc: AtomicU64,
    ev_script_context: AtomicU64,
    ev_global_before: AtomicU64,
    ev_global_after: AtomicU64,
    ev_ret: AtomicU64,
    ev_ret_written: AtomicBool,
    ev_matches: AtomicBool,
    ev_valid: AtomicBool,
    returns: UnsafeCell<[u64; 8]>,
}

// SAFETY: every access to `returns` is gated by the `SeqCst` state machine
// above, giving exactly one owning phase at a time; see `OwnedHitSlot` docs.
unsafe impl Sync for OwnedHitSlot {}

impl OwnedHitSlot {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(SLOT_EMPTY),
            closed: AtomicBool::new(false),
            waiter_gone: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            request_id: AtomicU64::new(0),
            rva: AtomicU32::new(0),
            target: AtomicUsize::new(0),
            global: AtomicUsize::new(0),
            image_base: AtomicUsize::new(0),
            image_size: AtomicUsize::new(0),
            saved_tls_index: AtomicU32::new(0),
            deadline_qpc: AtomicU64::new(0),
            qpc_frequency: AtomicU64::new(0),
            ev_thread_id: AtomicU32::new(0),
            ev_thread_birth: AtomicU64::new(0),
            ev_sequence: AtomicU64::new(0),
            ev_captured_qpc: AtomicU64::new(0),
            ev_script_context: AtomicU64::new(0),
            ev_global_before: AtomicU64::new(0),
            ev_global_after: AtomicU64::new(0),
            ev_ret: AtomicU64::new(0),
            ev_ret_written: AtomicBool::new(false),
            ev_matches: AtomicBool::new(false),
            ev_valid: AtomicBool::new(false),
            returns: UnsafeCell::new(OWNED_HIT_POISONED_RETURNS),
        }
    }

    fn returns_ptr(&self) -> *mut u64 {
        self.returns.get().cast::<u64>()
    }

    fn read_returns(&self) -> [u64; 8] {
        // SAFETY: caller holds ACTIVE (drain) or DONE (waiter) ownership.
        unsafe { *self.returns.get() }
    }

    fn matches(&self, generation: u64, request_id: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
            && self.request_id.load(Ordering::SeqCst) == request_id
    }

    /// Fill the slot off-VEH. Validates the prevalidated 0-arg/1-return
    /// reader table and the target/global image ranges before claiming.
    /// No script pointer is stored: the drain uses only the live hit's.
    pub fn try_fill(&self, fill: OwnedHitFill) -> Result<(), OwnedHitFillError> {
        let reader_ok = NATIVE_READERS
            .iter()
            .any(|entry| entry.rva == fill.rva && entry.argument_count == 0 && entry.return_count == 1);
        if !reader_ok {
            return Err(OwnedHitFillError::UnknownReader);
        }
        if fill.generation == 0
            || fill.request_id == 0
            || fill.target == 0
            || fill.global == 0
            || fill.saved_tls_index == u32::MAX
            || fill.image_size == 0
        {
            return Err(OwnedHitFillError::InvalidTarget);
        }
        let target_ok = fill.target >= fill.image_base
            && fill
                .target
                .checked_sub(fill.image_base)
                .is_some_and(|off| off < fill.image_size);
        let global_ok = fill.global >= fill.image_base
            && fill
                .global
                .checked_sub(fill.image_base)
                .and_then(|off| off.checked_add(4))
                .is_some_and(|end| end <= fill.image_size);
        if !target_ok || !global_ok {
            return Err(OwnedHitFillError::InvalidTarget);
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(OwnedHitFillError::Closed);
        }
        if self.state.load(Ordering::SeqCst) == SLOT_FAULT {
            return Err(OwnedHitFillError::FaultRetained);
        }
        if self
            .state
            .compare_exchange(SLOT_EMPTY, SLOT_FILLING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return if self.state.load(Ordering::SeqCst) == SLOT_FAULT {
                Err(OwnedHitFillError::FaultRetained)
            } else {
                Err(OwnedHitFillError::Busy)
            };
        }
        // Exclusive filler phase: no drain can take before FILLED publishes.
        self.generation.store(fill.generation, Ordering::SeqCst);
        self.request_id.store(fill.request_id, Ordering::SeqCst);
        self.rva.store(fill.rva, Ordering::SeqCst);
        self.target.store(fill.target, Ordering::SeqCst);
        self.global.store(fill.global, Ordering::SeqCst);
        self.image_base.store(fill.image_base, Ordering::SeqCst);
        self.image_size.store(fill.image_size, Ordering::SeqCst);
        self.saved_tls_index.store(fill.saved_tls_index, Ordering::SeqCst);
        self.deadline_qpc.store(fill.deadline_qpc, Ordering::SeqCst);
        self.qpc_frequency.store(fill.qpc_frequency, Ordering::SeqCst);
        self.ev_thread_id.store(0, Ordering::SeqCst);
        self.ev_thread_birth.store(0, Ordering::SeqCst);
        self.ev_sequence.store(0, Ordering::SeqCst);
        self.ev_captured_qpc.store(0, Ordering::SeqCst);
        self.ev_script_context.store(0, Ordering::SeqCst);
        self.ev_global_before.store(0, Ordering::SeqCst);
        self.ev_global_after.store(0, Ordering::SeqCst);
        self.ev_ret.store(0, Ordering::SeqCst);
        self.ev_ret_written.store(false, Ordering::SeqCst);
        self.ev_matches.store(false, Ordering::SeqCst);
        self.ev_valid.store(false, Ordering::SeqCst);
        self.waiter_gone.store(false, Ordering::SeqCst);
        // SAFETY: filler-exclusive phase (see Sync justification).
        unsafe {
            *self.returns.get() = OWNED_HIT_POISONED_RETURNS;
        }
        self.state.store(SLOT_FILLED, Ordering::SeqCst);
        Ok(())
    }

    pub fn poll_fill(&self, generation: u64, request_id: u64) -> OwnedHitPoll {
        match self.state.load(Ordering::SeqCst) {
            SLOT_EMPTY => OwnedHitPoll::Empty,
            SLOT_FILLING | SLOT_FILLED => {
                if self.matches(generation, request_id) {
                    OwnedHitPoll::Pending
                } else {
                    OwnedHitPoll::Stale
                }
            }
            SLOT_ACTIVE => {
                if self.matches(generation, request_id) {
                    OwnedHitPoll::Active
                } else {
                    OwnedHitPoll::Stale
                }
            }
            SLOT_DONE => {
                if self.matches(generation, request_id) {
                    OwnedHitPoll::Done {
                        ret: self.read_returns().first().copied().unwrap_or(0),
                    }
                } else {
                    OwnedHitPoll::Stale
                }
            }
            SLOT_CANCELLED => {
                if self.matches(generation, request_id) {
                    OwnedHitPoll::Cancelled
                } else {
                    OwnedHitPoll::Stale
                }
            }
            SLOT_FAULT => {
                if self.matches(generation, request_id) {
                    OwnedHitPoll::Fault
                } else {
                    OwnedHitPoll::Stale
                }
            }
            _ => OwnedHitPoll::Stale,
        }
    }

    /// Waiter release of a terminal DONE/CANCELLED publish.
    pub fn release_completed(&self) -> bool {
        for from in [SLOT_DONE, SLOT_CANCELLED] {
            if self
                .state
                .compare_exchange(from, SLOT_EMPTY, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return true;
            }
        }
        false
    }

    /// Waiter timeout/close while still pending: only FILLED may cancel.
    /// Returns false once ACTIVE, where the drain owns publish.
    pub fn try_cancel_pending(&self) -> bool {
        self.state
            .compare_exchange(SLOT_FILLED, SLOT_EMPTY, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Waiter gave up after ACTIVE (or raced a terminal publish): flag the
    /// drain to reap instead of publishing DONE, and reap if already done.
    /// Never disturbs ACTIVE execution or FAULT retention.
    pub fn abandon_timed_out(&self) {
        self.waiter_gone.store(true, Ordering::SeqCst);
        let _ = self.release_completed();
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn is_fault_retained(&self) -> bool {
        self.state.load(Ordering::SeqCst) == SLOT_FAULT
    }

    pub fn is_idle(&self) -> bool {
        self.state.load(Ordering::SeqCst) == SLOT_EMPTY
    }

    pub fn state(&self) -> u8 {
        self.state.load(Ordering::SeqCst)
    }

    /// Stored `(loaded_base, image_size)` of the current/last fill.
    pub fn stored_image(&self) -> (usize, usize) {
        (
            self.image_base.load(Ordering::SeqCst),
            self.image_size.load(Ordering::SeqCst),
        )
    }

    pub fn owned_hit_evidence_snapshot(&self) -> Option<OwnedHitEvidence> {
        if !matches!(
            self.state.load(Ordering::SeqCst),
            SLOT_DONE | SLOT_CANCELLED | SLOT_FAULT
        ) || !self.ev_valid.load(Ordering::SeqCst)
        {
            return None;
        }
        Some(OwnedHitEvidence {
            generation: self.generation.load(Ordering::SeqCst),
            request_id: self.request_id.load(Ordering::SeqCst),
            rva: self.rva.load(Ordering::SeqCst),
            thread_id: self.ev_thread_id.load(Ordering::SeqCst),
            thread_birth: self.ev_thread_birth.load(Ordering::SeqCst),
            sequence: self.ev_sequence.load(Ordering::SeqCst),
            captured_qpc: self.ev_captured_qpc.load(Ordering::SeqCst),
            script_context: self.ev_script_context.load(Ordering::SeqCst),
            global_before: self.ev_global_before.load(Ordering::SeqCst) as u32,
            global_after: self.ev_global_after.load(Ordering::SeqCst) as u32,
            ret: self.ev_ret.load(Ordering::SeqCst),
            ret_written: self.ev_ret_written.load(Ordering::SeqCst),
            matches_expected: self.ev_matches.load(Ordering::SeqCst),
        })
    }

    fn write_evidence(
        &self,
        observation: OwnedContextObservation,
        global_before: u32,
        global_after: u32,
        ret: u64,
        ret_written: bool,
        matches_expected: bool,
    ) {
        self.ev_thread_id.store(observation.thread_id, Ordering::SeqCst);
        self.ev_thread_birth
            .store(observation.thread_birth, Ordering::SeqCst);
        self.ev_sequence.store(observation.sequence, Ordering::SeqCst);
        self.ev_captured_qpc
            .store(observation.captured_qpc, Ordering::SeqCst);
        self.ev_script_context
            .store(observation.script_context, Ordering::SeqCst);
        self.ev_global_before
            .store(u64::from(global_before), Ordering::SeqCst);
        self.ev_global_after
            .store(u64::from(global_after), Ordering::SeqCst);
        self.ev_ret.store(ret, Ordering::SeqCst);
        self.ev_ret_written.store(ret_written, Ordering::SeqCst);
        self.ev_matches.store(matches_expected, Ordering::SeqCst);
        self.ev_valid.store(true, Ordering::SeqCst);
    }

    fn publish_from_active(&self, to: u8) {
        self.state.store(to, Ordering::SeqCst);
    }

    fn publish_cancelled_from_active(
        &self,
        observation: OwnedContextObservation,
        global_addr: usize,
    ) {
        // SAFETY: range-validated at fill and revalidated before take;
        // the zero guard keeps a corrupt fill from ever dereferencing.
        let dword = if global_addr == 0 {
            0
        } else {
            unsafe { (global_addr as *const u32).read_volatile() }
        };
        self.write_evidence(
            observation,
            dword,
            dword,
            OWNED_HIT_POISONED_RETURNS
                .first()
                .copied()
                .unwrap_or(0),
            false,
            false,
        );
        let to = if self.waiter_gone.load(Ordering::SeqCst) {
            SLOT_EMPTY
        } else {
            SLOT_CANCELLED
        };
        self.publish_from_active(to);
    }

    /// Host-internal execution core. Production callers reach this only via
    /// `drain_veh_owned_hit` (observer-minted authority) through
    /// `NativeCallService::drain_owned_hit`. Identity is proven before any
    /// read or call: hit base/size vs stored fill base/size, and stored
    /// saved TLS index vs `observation.tls_index`. Refusals before the take
    /// leave the pending fill untouched; refusals after the take publish
    /// CANCELLED without executing. Bounded: one CAS attempt, no retry.
    ///
    /// # Safety
    /// `observation` and the image identity must come from a live
    /// observer-minted `VehOwnedHit` for the armed gate (never fabricated
    /// or cached): this executes title code with the observation's live
    /// script context. The plugin-host drain core enforces this by taking
    /// its observation only from the authority-typed entry/dispatch.
    pub unsafe fn drain_execute_with_image(
        &self,
        observation: OwnedContextObservation,
        loaded_base: usize,
        image_size: usize,
    ) -> OwnedHitDrainOutcome {
        if observation.thread_id == 0
            || observation.thread_birth == 0
            || observation.sequence == 0
            || observation.captured_qpc == 0
            || observation.script_context == 0
            || observation.tls_block == 0
            || observation.tls_context == 0
            || observation.tls_owner == 0
        {
            return OwnedHitDrainOutcome::RefusedStaleHit;
        }
        if !AV_BOUNDARY_COMPILED {
            return OwnedHitDrainOutcome::RefusedBoundaryUnavailable;
        }
        if self.closed.load(Ordering::SeqCst) {
            return OwnedHitDrainOutcome::RefusedClosed;
        }
        if self.state.load(Ordering::SeqCst) != SLOT_FILLED
            || self.image_base.load(Ordering::SeqCst) != loaded_base
            || self.image_size.load(Ordering::SeqCst) != image_size
            || self.saved_tls_index.load(Ordering::SeqCst) != observation.tls_index
        {
            return if self.state.load(Ordering::SeqCst) == SLOT_FILLED {
                OwnedHitDrainOutcome::RefusedStaleHit
            } else {
                OwnedHitDrainOutcome::RefusedNoPending
            };
        }
        if self
            .state
            .compare_exchange(SLOT_FILLED, SLOT_ACTIVE, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return OwnedHitDrainOutcome::RefusedNoPending;
        }
        // ACTIVE: this drain is the sole owner until it publishes.
        let target = self.target.load(Ordering::SeqCst);
        let global = self.global.load(Ordering::SeqCst);
        let base = self.image_base.load(Ordering::SeqCst);
        let size = self.image_size.load(Ordering::SeqCst);
        let target_ok = target >= base
            && target
                .checked_sub(base)
                .is_some_and(|off| off < size);
        let global_ok = global >= base
            && global
                .checked_sub(base)
                .and_then(|off| off.checked_add(4))
                .is_some_and(|end| end <= size);
        if !target_ok || !global_ok {
            self.publish_cancelled_from_active(observation, 0);
            return OwnedHitDrainOutcome::RefusedStaleHit;
        }
        let deadline_qpc = self.deadline_qpc.load(Ordering::SeqCst);
        let qpc_frequency = self.qpc_frequency.load(Ordering::SeqCst);
        if deadline_qpc != 0
            && qpc_frequency != 0
            && observation.captured_qpc >= deadline_qpc
        {
            self.publish_cancelled_from_active(observation, global);
            return OwnedHitDrainOutcome::RefusedExpiredPending;
        }
        let stale_hit = match qpc_clock() {
            Some((now, frequency)) => {
                context_state(Some(observation), None, now, frequency)
                    == ContextState::Stale
            }
            None => true,
        };
        if stale_hit {
            self.publish_cancelled_from_active(observation, global);
            return OwnedHitDrainOutcome::RefusedStaleHit;
        }
        // SAFETY: range-validated above; synchronous AV-only boundary.
        let before = unsafe { (global as *const u32).read_volatile() };
        let ret_ptr = self.returns_ptr();
        let mut ctx = NativeCtx {
            args: std::ptr::null_mut(),
            ret: ret_ptr,
            arg_count: 0,
            ret_count: 1,
        };
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        let returned = {
            let function: crate::native_fault::NativeGetter =
                unsafe { std::mem::transmute(target) };
            // SAFETY: exact range-validated target; RDX is the live hit's
            // script context, never a cached pointer.
            unsafe {
                crate::native_fault::call(
                    function,
                    &mut ctx,
                    observation.script_context as *mut std::ffi::c_void,
                )
            }
        };
        #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
        let returned = {
            let _ = (target, &ctx);
            false
        };
        // SAFETY: range-validated above; synchronous call has returned.
        let after = unsafe { (global as *const u32).read_volatile() };
        let rets = self.read_returns();
        let ret0 = rets.first().copied().unwrap_or(0);
        let poison0 = OWNED_HIT_POISONED_RETURNS.first().copied().unwrap_or(0);
        let ret_written = ret0 != poison0;
        let decoded = ret0 as u32 as i32;
        let canonical = ret0 == i64::from(decoded) as u64;
        let tail_poison = rets.get(1..) == OWNED_HIT_POISONED_RETURNS.get(1..);
        let ctx_intact = ctx.args.is_null()
            && ctx.ret == ret_ptr
            && ctx.arg_count == 0
            && ctx.ret_count == 1;
        let matches_expected = before == after
            && ret0 == i64::from(before as i32) as u64;
        self.write_evidence(observation, before, after, ret0, ret_written, matches_expected);
        let clean = returned && ret_written && canonical && tail_poison && ctx_intact;
        if clean {
            let to = if self.waiter_gone.load(Ordering::SeqCst) {
                SLOT_EMPTY
            } else {
                SLOT_DONE
            };
            self.publish_from_active(to);
            OwnedHitDrainOutcome::ExecutedClean
        } else {
            self.publish_from_active(SLOT_FAULT);
            OwnedHitDrainOutcome::FaultRetained
        }
    }

    /// Convenience core using the slot's stored image identity. Production
    /// authority paths must use `drain_execute_with_image` via
    /// `drain_veh_owned_hit`.
    ///
    /// # Safety
    /// Same contract as `drain_execute_with_image`: the observation must
    /// derive from a live observer-minted authority.
    pub unsafe fn drain_execute_observation(
        &self,
        observation: OwnedContextObservation,
    ) -> OwnedHitDrainOutcome {
        let (base, size) = self.stored_image();
        unsafe { self.drain_execute_with_image(observation, base, size) }
    }
}

static PROCESSWIDE_OWNED_HIT_SLOT: OwnedHitSlot = OwnedHitSlot::new();

/// The single process-wide production slot.
pub fn processwide_owned_hit_slot() -> &'static OwnedHitSlot {
    &PROCESSWIDE_OWNED_HIT_SLOT
}

// --- Registered drain dispatch (observer -> host service) ------------------

/// Host-internal drain callback. App-facing registration is
/// `NativeCallService::register_veh_service`; never expose this type to a
/// plugin or managed caller.
pub type OwnedHitDrainFn = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    OwnedContextObservation,
    usize,
    usize,
) -> OwnedHitDrainOutcome;

static REGISTRATION_FN: AtomicUsize = AtomicUsize::new(0);
static REGISTRATION_CTX: AtomicUsize = AtomicUsize::new(0);
static REGISTRATION_ENABLED: AtomicBool = AtomicBool::new(false);
static REGISTRATION_ACTIVE: AtomicU32 = AtomicU32::new(0);
static REGISTRATION_TOKEN: AtomicU64 = AtomicU64::new(0);
static NEXT_REGISTRATION_TOKEN: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
pub(crate) static REGISTRATION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterOwnedHitDrainError {
    AlreadyRegistered,
}

/// Registration guard. Drop (off-VEH only) disables, clears, and fences:
/// it waits for in-flight drains before the registrant may release the
/// retained service. Registering before the observer arms is supported:
/// pending calls may fill, execution still requires a live owned hit.
pub struct OwnedHitDrainRegistration {
    token: u64,
}

impl OwnedHitDrainRegistration {
    pub fn set_enabled(&self, enabled: bool) {
        if REGISTRATION_TOKEN.load(Ordering::SeqCst) == self.token {
            REGISTRATION_ENABLED.store(enabled, Ordering::SeqCst);
        }
    }

    pub fn is_enabled(&self) -> bool {
        REGISTRATION_TOKEN.load(Ordering::SeqCst) == self.token
            && REGISTRATION_ENABLED.load(Ordering::SeqCst)
    }
}

/// Claim sentinel published before function/context; the valid token is
/// stored last, so dispatch/unregister never observe a half-registration.
const REGISTRATION_RESERVED: u64 = u64::MAX;

impl Drop for OwnedHitDrainRegistration {
    fn drop(&mut self) {
        if REGISTRATION_TOKEN.load(Ordering::SeqCst) != self.token {
            return;
        }
        // Freeze: stop new dispatches loading a callback, but keep CTX
        // intact until in-flight dispatches drain (off-VEH spin here;
        // the VEH dispatch path itself never waits).
        REGISTRATION_ENABLED.store(false, Ordering::SeqCst);
        REGISTRATION_FN.store(0, Ordering::SeqCst);
        while REGISTRATION_ACTIVE.load(Ordering::SeqCst) != 0 {
            std::thread::yield_now();
        }
        REGISTRATION_CTX.store(0, Ordering::SeqCst);
        REGISTRATION_TOKEN.store(0, Ordering::SeqCst);
    }
}

/// Host-internal registration (single process-wide). Starts disabled until
/// the guard calls `set_enabled(true)`. Trusted host code only.
///
/// # Safety
/// `ctx` must point to storage retained for as long as the returned guard
/// may be enabled (the plugin-host registration retains its service `Arc`
/// in the guard; guard drop fences in-flight dispatches before release).
/// `cb` must be the matching drain entry. Calling this, or enabling the
/// guard, from plugin/managed code is prohibited.
#[doc(hidden)]
pub unsafe fn register_owned_hit_drain(
    cb: OwnedHitDrainFn,
    ctx: *mut std::ffi::c_void,
) -> Result<OwnedHitDrainRegistration, RegisterOwnedHitDrainError> {
    // Claim first with the RESERVED sentinel: a competing caller loses
    // here and touches nothing, so it cannot clear the winner's entries.
    if REGISTRATION_TOKEN
        .compare_exchange(0, REGISTRATION_RESERVED, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(RegisterOwnedHitDrainError::AlreadyRegistered);
    }
    let mut token = NEXT_REGISTRATION_TOKEN.fetch_add(1, Ordering::SeqCst);
    if token == 0 || token == REGISTRATION_RESERVED {
        token = NEXT_REGISTRATION_TOKEN.fetch_add(1, Ordering::SeqCst);
    }
    REGISTRATION_ENABLED.store(false, Ordering::SeqCst);
    REGISTRATION_FN.store(cb as usize, Ordering::SeqCst);
    REGISTRATION_CTX.store(ctx as usize, Ordering::SeqCst);
    // Valid token published last.
    REGISTRATION_TOKEN.store(token, Ordering::SeqCst);
    Ok(OwnedHitDrainRegistration { token })
}

/// Armed-observer gate for `VehOwnedHit` readiness: a validated observer
/// root exists, is armed, and its gate matches this source image. Checked
/// before any hit (pending calls wait for the next owned hit); the last
/// observation's freshness is never an admission input. Without the
/// resident observer compiled in (the plugin-host default `t3`-only build)
/// this is false. Parent provides
/// `native_observer::service_observer_ready(base, size, saved_tls_index)`.
fn veh_observer_ready(image: &ServiceImage) -> bool {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
    {
        crate::native_observer::service_observer_ready(
            image.loaded_base,
            image.image_size,
            image.saved_tls_index,
        )
    }
    #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64")))]
    {
        let _ = image;
        false
    }
}

/// True iff a drain callback is registered and enabled. Consulted by
/// `VehOwnedHit` readiness indirectly only through dispatch; freshness
/// is not consulted anywhere on this path.
pub fn owned_hit_observer_ready() -> bool {
    let token = REGISTRATION_TOKEN.load(Ordering::SeqCst);
    token != 0
        && token != REGISTRATION_RESERVED
        && REGISTRATION_ENABLED.load(Ordering::SeqCst)
}

/// Bounded dispatch of one hit evidence record to the registered service.
/// The active refcount is incremented before loading the callback (and the
/// callback is cleared before unregister waits), so a concurrent guard drop
/// cannot release the service mid-dispatch. No retry, no allocation.
pub(crate) fn drain_registered_owned_hit_observation(
    observation: OwnedContextObservation,
    loaded_base: usize,
    image_size: usize,
) -> OwnedHitDrainOutcome {
    REGISTRATION_ACTIVE.fetch_add(1, Ordering::SeqCst);
    let enabled = REGISTRATION_ENABLED.load(Ordering::SeqCst);
    let cb_addr = REGISTRATION_FN.load(Ordering::SeqCst);
    let ctx_addr = REGISTRATION_CTX.load(Ordering::SeqCst);
    if !enabled || cb_addr == 0 {
        REGISTRATION_ACTIVE.fetch_sub(1, Ordering::SeqCst);
        return OwnedHitDrainOutcome::RefusedNoObserver;
    }
    let cb: OwnedHitDrainFn = unsafe { std::mem::transmute(cb_addr) };
    // SAFETY: seq-cst active-before-load vs clear-before-wait (see Drop).
    let outcome = unsafe { cb(ctx_addr as *mut std::ffi::c_void, observation, loaded_base, image_size) };
    REGISTRATION_ACTIVE.fetch_sub(1, Ordering::SeqCst);
    outcome
}

/// Observer entry point, called from `owned_hit_service_call` with the
/// just-minted authority after the TLS/RDX gate. Bounded and allocation
/// free; takes the registered service's pending slot at most once.
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
pub fn drain_veh_owned_hit(
    authority: &crate::native_observer::VehOwnedHit<'_>,
) -> OwnedHitDrainOutcome {
    drain_registered_owned_hit_observation(
        authority.observation(),
        authority.loaded_base(),
        authority.image_size(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> OwnedContextObservation {
        OwnedContextObservation {
            thread_id: 19,
            thread_birth: 27,
            sequence: 1,
            captured_qpc: 1000,
            script_context: 0x10000,
            tls_index: 0,
            tls_block: 0x20000,
            tls_context: 0x30000,
            tls_owner: 0x40000,
        }
    }

    fn source(enabled: bool) -> TitleNativeSource {
        TitleNativeSource::new(
            enabled,
            ServiceImage {
                original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                mapped_original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                loaded_base: 0x140000000,
                image_size: 0xb06d000,
                saved_tls_index: Some(0),
            },
        )
    }

    #[test]
    fn explicit_selector_domain_and_only_three_unnamed_readers() {
        assert_eq!(NATIVE_READERS.len(), 3);
        for reader in NATIVE_READERS {
            assert_eq!((reader.argument_count, reader.return_count), (0, 1));
            assert_eq!(
                native_reader(explicit_rva_selector(reader.rva)),
                Some(&reader)
            );
            assert!(native_reader(u64::from(reader.rva)).is_none());
        }
        assert!(native_reader(0x582c0998b0981713).is_none());
        assert!(native_reader(explicit_rva_selector(0x03e85740)).is_none());
        for id in 0..=9 {
            assert!(native_reader(id).is_none());
        }
    }

    #[test]
    fn bounded_context_publication_is_evidence_only() {
        let store = ContextStore::new();
        assert_eq!(store.snapshot(), None);
        assert!(!store.publish(OwnedContextObservation::default()));
        assert!(store.publish(sample()));
        assert_eq!(store.snapshot(), Some(sample()));
        store.stamp.store(3, Ordering::SeqCst);
        assert!(!store.publish(sample()));
        assert_eq!(store.snapshot(), None);
        assert!(source(true).acquire_tick_permit().is_err());
        assert!(!source(true).readiness().execution_authority);
    }

    #[test]
    fn context_freshness_and_birth_do_not_create_a_lease() {
        let sample = sample();
        assert_eq!(
            context_state(Some(sample), Some(sample.thread()), 1250, 1000),
            ContextState::RecentObservationOnly
        );
        assert_eq!(
            context_state(Some(sample), Some(sample.thread()), 1251, 1000),
            ContextState::Stale
        );
        assert_eq!(
            context_state(Some(sample), None, 999, 1000),
            ContextState::ClockRegressed
        );
        assert_eq!(
            context_state(Some(sample), None, 1000, 0),
            ContextState::ClockUnavailable
        );
        assert_eq!(
            context_state(
                Some(sample),
                Some(ThreadIdentity {
                    thread_id: 20,
                    ..sample.thread()
                }),
                1000,
                1000
            ),
            ContextState::WrongThread
        );
        assert_eq!(
            context_state(
                Some(sample),
                Some(ThreadIdentity {
                    thread_birth: 28,
                    ..sample.thread()
                }),
                1000,
                1000
            ),
            ContextState::WrongThreadBirth
        );
        assert_eq!(source(false).readiness().reason, BlockReason::Disabled);
        let ready = source(true).readiness();
        assert_eq!(ready.status, NativeCallStatus::NotReady);
        assert!(matches!(
            ready.reason,
            BlockReason::NoProvenOffVehTickSeam | BlockReason::BoundaryUnavailable
        ));
    }

    use std::sync::Arc;

    unsafe extern "system" fn fake_clean_getter(
        ctx: *mut NativeCtx,
        _script: *mut std::ffi::c_void,
    ) {
        unsafe {
            *(*ctx).ret = (-7i64) as u64;
        }
    }

    static NOOP_ENTRIES: AtomicU32 = AtomicU32::new(0);
    unsafe extern "system" fn fake_noop_getter(
        _ctx: *mut NativeCtx,
        _script: *mut std::ffi::c_void,
    ) {
        NOOP_ENTRIES.fetch_add(1, Ordering::SeqCst);
    }

    static BLOCKING_ENTRIES: AtomicU32 = AtomicU32::new(0);
    static BLOCKING_RELEASE: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn fake_blocking_getter(
        ctx: *mut NativeCtx,
        _script: *mut std::ffi::c_void,
    ) {
        BLOCKING_ENTRIES.fetch_add(1, Ordering::SeqCst);
        let mut spins = 0u32;
        while !BLOCKING_RELEASE.load(Ordering::SeqCst) && spins < 100_000_000 {
            spins += 1;
            std::thread::yield_now();
        }
        unsafe {
            *(*ctx).ret = 5;
        }
    }

    fn getter_target(
        f: unsafe extern "system" fn(*mut NativeCtx, *mut std::ffi::c_void),
    ) -> usize {
        f as usize
    }

    /// SAFETY (tests): observations here are fabricated test hits for the
    /// in-process fake getters, never production authority.
    unsafe fn drain_obs(
        slot: &OwnedHitSlot,
        observation: OwnedContextObservation,
    ) -> OwnedHitDrainOutcome {
        unsafe { slot.drain_execute_observation(observation) }
    }

    fn hit_observation(sequence: u64) -> OwnedContextObservation {
        let mut observation = sample();
        observation.sequence = sequence;
        if let Some((now, _frequency)) = qpc_clock() {
            observation.captured_qpc = now;
        }
        observation
    }

    fn test_fill(target: usize, deadline_qpc: u64) -> OwnedHitFill {
        let base = target & !0xfff;
        OwnedHitFill {
            generation: 1,
            request_id: 7,
            rva: NATIVE_READERS[0].rva,
            target,
            global: base,
            image_base: base,
            image_size: 0x2000,
            saved_tls_index: 0,
            deadline_qpc,
            qpc_frequency: if deadline_qpc == 0 { 0 } else { 10_000_000 },
        }
    }

    fn drain_test(
        slot: &OwnedHitSlot,
        observation: OwnedContextObservation,
    ) -> OwnedHitDrainOutcome {
        // SAFETY: test-only fake getter targets and synthetic observations.
        unsafe { drain_obs(slot, observation) }
    }

    #[test]
    fn slot_pending_cancel_size_and_fill_validation() {
        assert!(std::mem::size_of::<OwnedHitSlot>() <= 1024);
        let slot = OwnedHitSlot::new();
        let target = getter_target(fake_noop_getter);
        let mut fill = test_fill(target, 0);
        fill.rva = 0x03e8_5740;
        assert_eq!(slot.try_fill(fill), Err(OwnedHitFillError::UnknownReader));
        let mut fill = test_fill(target, 0);
        fill.target = 0;
        assert_eq!(slot.try_fill(fill), Err(OwnedHitFillError::InvalidTarget));
        assert_eq!(slot.try_fill(test_fill(target, 0)), Ok(()));
        assert_eq!(slot.try_fill(test_fill(target, 0)), Err(OwnedHitFillError::Busy));
        assert_eq!(slot.poll_fill(1, 7), OwnedHitPoll::Pending);
        assert_eq!(slot.poll_fill(1, 8), OwnedHitPoll::Stale);
        assert!(slot.try_cancel_pending());
        assert!(slot.is_idle());
        assert_eq!(slot.poll_fill(1, 7), OwnedHitPoll::Empty);
        assert!(!slot.try_cancel_pending());
    }

    #[test]
    fn slot_zero_and_mismatched_hits_refused_without_take() {
        let slot = OwnedHitSlot::new();
        let target = getter_target(fake_noop_getter);
        slot.try_fill(test_fill(target, 0)).unwrap();
        assert_eq!(
            drain_test(&slot, OwnedContextObservation::default()),
            OwnedHitDrainOutcome::RefusedStaleHit
        );
        assert_eq!(slot.poll_fill(1, 7), OwnedHitPoll::Pending);
        let (base, size) = slot.stored_image();
        let outcome =
            unsafe { slot.drain_execute_with_image(hit_observation(5), base + 0x1000, size) };
        assert_ne!(outcome, OwnedHitDrainOutcome::ExecutedClean);
        assert_eq!(slot.poll_fill(1, 7), OwnedHitPoll::Pending);
        assert!(slot.try_cancel_pending());
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn slot_clean_drain_poll_release_and_refill() {
        let slot = OwnedHitSlot::new();
        let target = getter_target(fake_clean_getter);
        slot.try_fill(test_fill(target, 0)).unwrap();
        assert_eq!(
            drain_test(&slot, hit_observation(11)),
            OwnedHitDrainOutcome::ExecutedClean
        );
        assert_eq!(
            slot.poll_fill(1, 7),
            OwnedHitPoll::Done {
                ret: (-7i64) as u64
            }
        );
        let evidence = slot.owned_hit_evidence_snapshot().unwrap();
        assert_eq!(evidence.thread_id, 19);
        assert_eq!(evidence.sequence, 11);
        assert_eq!(evidence.ret, (-7i64) as u64);
        assert!(evidence.ret_written);
        assert_eq!(evidence.global_before, evidence.global_after);
        assert!(slot.release_completed());
        assert!(slot.is_idle());
        slot.try_fill(test_fill(target, 0)).unwrap();
        assert_eq!(
            drain_test(&slot, hit_observation(12)),
            OwnedHitDrainOutcome::ExecutedClean
        );
        assert!(slot.release_completed());
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn slot_unwritten_return_fault_retains_and_closes_admission() {
        NOOP_ENTRIES.store(0, Ordering::SeqCst);
        let slot = OwnedHitSlot::new();
        slot.try_fill(test_fill(getter_target(fake_noop_getter), 0))
            .unwrap();
        assert_eq!(
            drain_test(&slot, hit_observation(13)),
            OwnedHitDrainOutcome::FaultRetained
        );
        assert_eq!(slot.poll_fill(1, 7), OwnedHitPoll::Fault);
        assert!(NOOP_ENTRIES.load(Ordering::SeqCst) >= 1);
        let evidence = slot.owned_hit_evidence_snapshot().unwrap();
        assert!(!evidence.ret_written);
        assert_eq!(
            slot.try_fill(test_fill(getter_target(fake_noop_getter), 0)),
            Err(OwnedHitFillError::FaultRetained)
        );
        assert!(!slot.release_completed());
        assert!(slot.is_fault_retained());
        slot.abandon_timed_out();
        assert!(slot.is_fault_retained());
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn slot_singleflight_active_timeout_reaped_by_drain() {
        BLOCKING_ENTRIES.store(0, Ordering::SeqCst);
        BLOCKING_RELEASE.store(false, Ordering::SeqCst);
        let slot = Arc::new(OwnedHitSlot::new());
        slot.try_fill(test_fill(getter_target(fake_blocking_getter), 0))
            .unwrap();
        let drain_slot = Arc::clone(&slot);
        let drainer = std::thread::spawn(move || {
            drain_test(&drain_slot, hit_observation(17))
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while BLOCKING_ENTRIES.load(Ordering::SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(
            drain_test(&slot, hit_observation(18)),
            OwnedHitDrainOutcome::RefusedNoPending
        );
        assert!(!slot.try_cancel_pending());
        slot.abandon_timed_out();
        BLOCKING_RELEASE.store(true, Ordering::SeqCst);
        assert_eq!(drainer.join().unwrap(), OwnedHitDrainOutcome::ExecutedClean);
        assert_eq!(BLOCKING_ENTRIES.load(Ordering::SeqCst), 1);
        assert!(slot.is_idle(), "gone waiter must let drain reap the slot");
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn slot_expired_pending_cancelled_without_execution() {
        NOOP_ENTRIES.store(0, Ordering::SeqCst);
        let observation = hit_observation(19);
        let slot = OwnedHitSlot::new();
        slot.try_fill(test_fill(
            getter_target(fake_noop_getter),
            observation.captured_qpc,
        ))
        .unwrap();
        assert_eq!(
            drain_test(&slot, observation),
            OwnedHitDrainOutcome::RefusedExpiredPending
        );
        assert_eq!(slot.poll_fill(1, 7), OwnedHitPoll::Cancelled);
        assert_eq!(NOOP_ENTRIES.load(Ordering::SeqCst), 0);
        assert!(slot.release_completed());
        assert!(slot.is_idle());
    }

    static FAKE_REG_CALLS: AtomicU32 = AtomicU32::new(0);
    static FAKE_REG_SEQ: AtomicU64 = AtomicU64::new(0);
    unsafe extern "system" fn fake_owned_hit_drain(
        _ctx: *mut std::ffi::c_void,
        observation: OwnedContextObservation,
        _loaded_base: usize,
        _image_size: usize,
    ) -> OwnedHitDrainOutcome {
        FAKE_REG_CALLS.fetch_add(1, Ordering::SeqCst);
        FAKE_REG_SEQ.store(observation.sequence, Ordering::SeqCst);
        OwnedHitDrainOutcome::ExecutedClean
    }

    #[test]
    fn registry_dispatch_disabled_then_enabled_then_dropped() {
        let _guard = REGISTRATION_TEST_LOCK.lock().unwrap();
        FAKE_REG_CALLS.store(0, Ordering::SeqCst);
        // SAFETY (tests): null ctx is never dereferenced by the fake
        // callback, and the guard drop in this test fences it before reuse.
        let registration = unsafe {
            register_owned_hit_drain(fake_owned_hit_drain, std::ptr::null_mut()).unwrap()
        };
        assert!(
            unsafe { register_owned_hit_drain(fake_owned_hit_drain, std::ptr::null_mut()) }
                .is_err()
        );
        assert!(!registration.is_enabled());
        assert!(!owned_hit_observer_ready());
        assert_eq!(
            drain_registered_owned_hit_observation(hit_observation(21), 0x1000, 0x2000),
            OwnedHitDrainOutcome::RefusedNoObserver
        );
        registration.set_enabled(true);
        assert!(registration.is_enabled());
        assert!(owned_hit_observer_ready());
        assert_eq!(
            drain_registered_owned_hit_observation(hit_observation(22), 0x1000, 0x2000),
            OwnedHitDrainOutcome::ExecutedClean
        );
        assert_eq!(FAKE_REG_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(FAKE_REG_SEQ.load(Ordering::SeqCst), 22);
        // Readiness additionally requires the armed observer gate, which no
        // unit test arms; authority stays false here by design.
        let veh = TitleNativeSource::with_execution_mode(
            true,
            ServiceImage {
                original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                mapped_original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                loaded_base: 0x140000000,
                image_size: 0xb06d000,
                saved_tls_index: Some(0),
            },
            ExecutionMode::VehOwnedHit,
        );
        assert!(!veh.readiness().execution_authority);
        registration.set_enabled(false);
        assert_eq!(
            drain_registered_owned_hit_observation(hit_observation(23), 0x1000, 0x2000),
            OwnedHitDrainOutcome::RefusedNoObserver
        );
        drop(registration);
        assert!(!owned_hit_observer_ready());
        assert_eq!(
            drain_registered_owned_hit_observation(hit_observation(24), 0x1000, 0x2000),
            OwnedHitDrainOutcome::RefusedNoObserver
        );
    }
}
