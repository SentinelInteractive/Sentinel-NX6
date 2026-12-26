//! Copied NativeCallV1 service for explicitly tagged, unnamed RVA readers.
//! The production source refuses admission until an off-VEH tick is proven.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sentinel_plugin_abi::NativeCtx;
use sentinel_plugin_abi::managed_native::*;
use sentinel_title_tick::native_service::{
    BoundaryOutcome, OwnedContextObservation, OwnedHitDrainOutcome, OwnedHitFill,
    OwnedHitFillError, OwnedHitPoll, OwnedHitSlot, QualifiedOffVehTick, Readiness,
    TitleNativeSource, processwide_owned_hit_slot, qpc_clock, register_owned_hit_drain,
    OwnedHitDrainRegistration as TitleOwnedHitDrainRegistration,
};
pub use sentinel_title_tick::native_service::{
    EXPLICIT_RVA_TAG, ExecutionMode, NATIVE_READERS, explicit_rva_selector, native_reader,
};

use crate::native_call_marshal::{NativeReturnKind, decode_returns, poisoned_returns};

pub const MAX_QUEUED_CALLS: usize = 16;
pub const MAX_RETAINED_RECEIPTS: usize = 64;
const MAX_EVIDENCE: usize = 64;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static IN_SERVICE_TICK: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Debug)]
pub struct CallEvidence {
    pub selector: u64,
    pub rva: Option<u32>,
    pub status: NativeCallStatus,
    pub started: bool,
    pub reason: &'static str,
    pub returns: Option<[u64; NATIVE_RETURN_SLOTS_V1]>,
    pub readiness: Readiness,
    pub retained: bool,
    pub request_validated: bool,
    /// Per-hit evidence from a VEH-owned execution; `None` for every
    /// observation-only or refused row.
    pub hit: Option<OwnedContextObservation>,
    pub global_before: Option<u32>,
    pub global_after: Option<u32>,
    pub global_matches: Option<bool>,
}

pub type EvidenceSink = Arc<dyn Fn(&CallEvidence) + Send + Sync>;

struct Buffers {
    returns: [u64; NATIVE_RETURN_SLOTS_V1],
}

struct Work {
    call: NativeCallV1,
    deadline: Instant,
    state: NativeRequestStateV1,
    status: NativeCallStatus,
    started: bool,
    // Internal receipt fixtures keep their consumer attached until discarded.
    // Synchronous calls detach before returning, even if execution is active.
    waiter_attached: bool,
    returns: [u64; NATIVE_RETURN_SLOTS_V1],
    retained: Option<Box<Buffers>>,
}

struct State {
    closed: bool,
    retained_after_fault: bool,
    next_id: u64,
    queue: VecDeque<u64>,
    work: BTreeMap<u64, Work>,
    inflight: Option<u64>,
    evidence: VecDeque<CallEvidence>,
    evidence_dropped: u64,
}

enum SlotRef {
    Processwide,
    Owned(Arc<OwnedHitSlot>),
}

impl SlotRef {
    fn get(&self) -> &OwnedHitSlot {
        match self {
            SlotRef::Processwide => processwide_owned_hit_slot(),
            SlotRef::Owned(slot) => slot,
        }
    }
}

pub struct NativeCallService {
    source: Arc<TitleNativeSource>,
    generation: u64,
    state: Mutex<State>,
    changed: Condvar,
    evidence_sink: Option<EvidenceSink>,
    slot_ref: SlotRef,
    next_owned_request: AtomicU64,
    #[cfg(test)]
    fixture_ready: bool,
    #[cfg(test)]
    owned_hit_target_override: Option<usize>,
}

/// Guard for `register_veh_service`. Field order matters: the title
/// registration drops first (disable/clear/fence off-VEH), only then is
/// the retained service `Arc` released. Drop off-VEH only.
pub struct VehServiceRegistration {
    title: TitleOwnedHitDrainRegistration,
    _service: Arc<NativeCallService>,
}

impl VehServiceRegistration {
    pub fn set_enabled(&self, enabled: bool) {
        self.title.set_enabled(enabled);
    }

    pub fn is_enabled(&self) -> bool {
        self.title.is_enabled()
    }
}

/// # Safety
/// `ctx` must be a stable retained `NativeCallService` (see
/// `register_veh_service`); `observation` and image identity come from the
/// observer-minted authority.
unsafe extern "system" fn owned_hit_drain_entry(
    ctx: *mut c_void,
    observation: OwnedContextObservation,
    loaded_base: usize,
    image_size: usize,
) -> OwnedHitDrainOutcome {
    if ctx.is_null() {
        return OwnedHitDrainOutcome::RefusedNoObserver;
    }
    let service = unsafe { &*ctx.cast::<NativeCallService>() };
    service.drain_owned_hit_with_image(observation, loaded_base, image_size)
}

impl NativeCallService {
    pub fn new(source: Arc<TitleNativeSource>) -> Arc<Self> {
        Self::with_evidence_sink(source, None)
    }

    pub fn with_evidence_sink(
        source: Arc<TitleNativeSource>,
        evidence_sink: Option<EvidenceSink>,
    ) -> Arc<Self> {
        Self::construct(source, SlotRef::Processwide, evidence_sink)
    }

    /// Service on an injected slot (tests / non-production hosts). The
    /// execution mode always comes from `source`; production uses the
    /// process-wide slot via `new`/`with_evidence_sink`.
    pub fn with_owned_hit_slot(
        source: Arc<TitleNativeSource>,
        slot: Arc<OwnedHitSlot>,
    ) -> Arc<Self> {
        Self::construct(source, SlotRef::Owned(slot), None)
    }

    fn construct(
        source: Arc<TitleNativeSource>,
        slot_ref: SlotRef,
        evidence_sink: Option<EvidenceSink>,
    ) -> Arc<Self> {
        let generation = NEXT_GENERATION
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .expect("native service generation exhausted");
        Arc::new(Self {
            source,
            generation,
            state: Mutex::new(State {
                closed: false,
                retained_after_fault: false,
                next_id: 1,
                queue: VecDeque::new(),
                work: BTreeMap::new(),
                inflight: None,
                evidence: VecDeque::new(),
                evidence_dropped: 0,
            }),
            changed: Condvar::new(),
            evidence_sink,
            slot_ref,
            next_owned_request: AtomicU64::new(1),
            #[cfg(test)]
            fixture_ready: false,
            #[cfg(test)]
            owned_hit_target_override: None,
        })
    }

    fn slot(&self) -> &OwnedHitSlot {
        self.slot_ref.get()
    }

    fn veh_mode(&self) -> bool {
        self.source.execution_mode() == ExecutionMode::VehOwnedHit
    }

    /// Execution mode of the underlying source (managed tick dispatch
    /// gates the persistent async path on `VehOwnedHit`).
    pub fn execution_mode(&self) -> ExecutionMode {
        self.source.execution_mode()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn readiness(&self) -> Readiness {
        let mut readiness = self.source.readiness();
        let state = self.state();
        if state.retained_after_fault {
            readiness.status = NativeCallStatus::Fault;
            readiness.reason = sentinel_title_tick::native_service::BlockReason::RetainedAfterFault;
        } else if state.closed {
            readiness.status = NativeCallStatus::Cancelled;
            readiness.reason = sentinel_title_tick::native_service::BlockReason::Closing;
        } else if self.veh_mode() && self.slot().is_fault_retained() {
            readiness.status = NativeCallStatus::Fault;
            readiness.reason = sentinel_title_tick::native_service::BlockReason::RetainedAfterFault;
        } else if self.veh_mode() && self.slot().is_closed() {
            readiness.status = NativeCallStatus::Cancelled;
            readiness.reason = sentinel_title_tick::native_service::BlockReason::Closing;
        }
        readiness
    }

    /// Synchronous copied-record adapter. A worker may wait here; execution can
    /// occur only in `drain_on_tick`. No caller buffer is kept by the queue.
    /// A readiness rejection issues no receipt and never queues late work.
    pub fn call(&self, call: &mut NativeCallV1) -> NativeCallStatus {
        let original = *call;
        let mut hit_snapshot = None;
        let result = self.call_inner(&original, &mut hit_snapshot);
        if original.size == NATIVE_CALL_V1_SIZE && original.version == NATIVE_CALL_VERSION_V1 {
            call.status = result.0 as i32;
            call.flags = if result.1 {
                NATIVE_CALL_STARTED_FLAG_V1
            } else {
                0
            };
            if let Some(returns) = result.2 {
                call.returns = returns;
            }
        }
        let hit = hit_snapshot.map(|hit| OwnedContextObservation {
            thread_id: hit.thread_id,
            thread_birth: hit.thread_birth,
            sequence: hit.sequence,
            captured_qpc: hit.captured_qpc,
            script_context: hit.script_context,
            tls_index: 0,
            tls_block: 0,
            tls_context: 0,
            tls_owner: 0,
        });
        let evidence = CallEvidence {
            selector: original.native_id,
            rva: native_reader(original.native_id).map(|entry| entry.rva),
            status: result.0,
            started: result.1,
            reason: result.3,
            returns: result.2,
            readiness: self.readiness(),
            retained: self.state().retained_after_fault,
            request_validated: validate_call(&original).is_ok(),
            hit,
            global_before: hit_snapshot.map(|hit| hit.global_before),
            global_after: hit_snapshot.map(|hit| hit.global_after),
            global_matches: hit_snapshot.map(|hit| hit.matches_expected),
        };
        self.record(evidence);
        result.0
    }

    fn call_inner(
        &self,
        call: &NativeCallV1,
        hit_snapshot: &mut Option<sentinel_title_tick::native_service::OwnedHitEvidence>,
    ) -> (NativeCallStatus, bool, Option<[u64; 8]>, &'static str) {
        if let Err(status) = validate_call(call) {
            return (status, false, None, "request_rejected");
        }
        if IN_SERVICE_TICK.with(Cell::get) {
            return (
                NativeCallStatus::WouldDeadlock,
                false,
                None,
                "caller_is_tick_drainer",
            );
        }
        if self.veh_mode() {
            return self.call_owned_hit(call, hit_snapshot);
        }
        let receipt = match self.enqueue(call) {
            Ok(receipt) => receipt,
            Err(status) => return (status, false, None, "admission_refused"),
        };
        let mut state = self.state();
        loop {
            expire(&mut state, receipt.request_id);
            let work = &state.work[&receipt.request_id];
            if terminal(work.state) {
                let result = (
                    work.status,
                    work.started,
                    (work.status == NativeCallStatus::Ok).then_some(work.returns),
                    "completed_wait",
                );
                state
                    .work
                    .get_mut(&receipt.request_id)
                    .unwrap()
                    .waiter_attached = false;
                let work = &state.work[&receipt.request_id];
                if state.inflight != Some(receipt.request_id) && work.retained.is_none() {
                    state.work.remove(&receipt.request_id);
                }
                self.changed.notify_all();
                return result;
            }
            let remaining = work.deadline.saturating_duration_since(Instant::now());
            state = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    fn enqueue(&self, call: &NativeCallV1) -> Result<NativeRequestIdV1, NativeCallStatus> {
        let readiness = self.readiness();
        #[cfg(test)]
        let can_start = self.fixture_ready || readiness.execution_authority;
        #[cfg(not(test))]
        let can_start = readiness.execution_authority;
        if !can_start {
            return Err(readiness.status);
        }
        let mut state = self.state();
        if state.retained_after_fault {
            return Err(NativeCallStatus::Fault);
        }
        if state.closed {
            return Err(NativeCallStatus::Cancelled);
        }
        if state.queue.len() >= MAX_QUEUED_CALLS || state.work.len() >= MAX_RETAINED_RECEIPTS {
            return Err(NativeCallStatus::LimitExceeded);
        }
        let id = state.next_id;
        state.next_id = id.checked_add(1).ok_or(NativeCallStatus::LimitExceeded)?;
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(u64::from(call.timeout_milliseconds)))
            .ok_or(NativeCallStatus::InvalidArgument)?;
        state.work.insert(
            id,
            Work {
                call: *call,
                deadline,
                state: NativeRequestStateV1::Requested,
                status: NativeCallStatus::Ok,
                started: false,
                waiter_attached: true,
                returns: [0; 8],
                retained: None,
            },
        );
        state.queue.push_back(id);
        self.changed.notify_all();
        Ok(NativeRequestIdV1 {
            owner_generation: self.generation,
            request_id: id,
            ..NativeRequestIdV1::default()
        })
    }

    /// No public drain callback or observed pointer can manufacture this permit.
    /// There is currently no production issuer, so this path cannot enter title code.
    pub fn drain_on_tick(&self, tick: &QualifiedOffVehTick<'_>) -> u32 {
        self.drain_with(|rva, ctx| unsafe { tick.invoke_reader(rva, ctx) })
    }

    fn drain_with(&self, mut invoke: impl FnMut(u32, &mut NativeCtx) -> BoundaryOutcome) -> u32 {
        if IN_SERVICE_TICK.with(|active| active.replace(true)) {
            return 0;
        }
        struct TickGuard;
        impl Drop for TickGuard {
            fn drop(&mut self) {
                IN_SERVICE_TICK.with(|active| active.set(false));
            }
        }
        let _guard = TickGuard;
        let (id, call) = {
            let mut state = self.state();
            if state.closed || state.retained_after_fault || state.inflight.is_some() {
                return 0;
            }
            let mut selected = None;
            while let Some(id) = state.queue.pop_front() {
                expire(&mut state, id);
                if let Some(work) = state.work.get_mut(&id) {
                    if !terminal(work.state) {
                        work.started = true;
                        work.state = NativeRequestStateV1::Pending;
                        selected = Some((id, work.call));
                        break;
                    }
                }
            }
            let Some(selected) = selected else {
                self.changed.notify_all();
                return 0;
            };
            state.inflight = Some(selected.0);
            selected
        };
        let mut buffers = Box::new(Buffers {
            returns: poisoned_returns(),
        });
        let mut ctx = NativeCtx {
            args: std::ptr::null_mut(),
            ret: buffers.returns.as_mut_ptr(),
            arg_count: 0,
            ret_count: 1,
        };
        // The registry admitted exactly zero arguments. Typed string/vector
        // helpers cannot broaden this signature or carry pointers through it.
        let rva = native_reader(call.native_id)
            .expect("validated queued selector")
            .rva;
        let result = catch_unwind(AssertUnwindSafe(|| invoke(rva, &mut ctx)));
        let clean = matches!(result, Ok(BoundaryOutcome::Returned))
            && decode_returns(NativeReturnKind::I32, &buffers.returns, 1).is_ok()
            && buffers.returns[1..] == poisoned_returns()[1..]
            && ctx.args.is_null()
            && ctx.ret == buffers.returns.as_mut_ptr()
            && ctx.arg_count == 0
            && ctx.ret_count == 1;
        let mut state = self.state();
        expire(&mut state, id);
        // A refused boundary is conservatively treated as an unknown outcome:
        // retain its storage and close admission just as for a caught fault.
        let failed = !clean;
        if let Some(work) = state.work.get_mut(&id) {
            if failed {
                work.state = NativeRequestStateV1::Failed;
                work.status = NativeCallStatus::Fault;
                work.retained = Some(buffers);
            } else if !terminal(work.state) {
                work.returns = [0; 8];
                work.returns[0] = buffers.returns[0];
                work.state = NativeRequestStateV1::Ready;
                work.status = NativeCallStatus::Ok;
            }
        }
        state.inflight = None;
        if failed {
            state.retained_after_fault = true;
            state.closed = true;
            cancel_queued(&mut state);
        }
        if state
            .work
            .get(&id)
            .is_some_and(|work| !work.waiter_attached && work.retained.is_none())
        {
            state.work.remove(&id);
        }
        self.changed.notify_all();
        1
    }

    /// VEH-mode synchronous call: validate (done by caller), fill the
    /// single slot, poll atomics until the owned-hit drain publishes.
    /// Pending timeout cancels safely; active timeout abandons the waiter
    /// while the drain retains the slot until it completes. The drain
    /// side (take/execute/publish) never locks, allocates, or logs.
    fn call_owned_hit(
        &self,
        call: &NativeCallV1,
        hit_snapshot: &mut Option<sentinel_title_tick::native_service::OwnedHitEvidence>,
    ) -> (NativeCallStatus, bool, Option<[u64; 8]>, &'static str) {
        let readiness = self.readiness();
        #[cfg(test)]
        let can_start = self.fixture_ready || readiness.execution_authority;
        #[cfg(not(test))]
        let can_start = readiness.execution_authority;
        if !can_start {
            return (readiness.status, false, None, "veh_not_ready");
        }
        let Some(reader) = native_reader(call.native_id) else {
            return (NativeCallStatus::NotFound, false, None, "veh_unknown_reader");
        };
        let Some(deadline) = Instant::now()
            .checked_add(Duration::from_millis(u64::from(call.timeout_milliseconds)))
        else {
            return (
                NativeCallStatus::InvalidArgument,
                false,
                None,
                "veh_timeout_overflow",
            );
        };
        #[cfg(test)]
        let target_override = self.owned_hit_target_override;
        #[cfg(not(test))]
        let target_override: Option<usize> = None;
        let image = self.source.image();
        let (target, global, image_base, image_size) = match target_override {
            Some(fixture_target) => {
                let base = fixture_target & !0xfff;
                (fixture_target, base, base, 0x2000)
            }
            None => {
                let Some(fixture_target) =
                    image.loaded_base.checked_add(reader.rva as usize)
                else {
                    return (NativeCallStatus::NotReady, false, None, "veh_target_overflow");
                };
                let Some(fixture_global) =
                    image.loaded_base.checked_add(reader.global_rva as usize)
                else {
                    return (NativeCallStatus::NotReady, false, None, "veh_global_overflow");
                };
                (
                    fixture_target,
                    fixture_global,
                    image.loaded_base,
                    image.image_size,
                )
            }
        };
        let (deadline_qpc, qpc_frequency) = match qpc_clock() {
            Some((now, frequency)) => {
                let add = (u128::from(call.timeout_milliseconds) * u128::from(frequency))
                    / 1000;
                let add = u64::try_from(add).unwrap_or(u64::MAX);
                (now.saturating_add(add), frequency)
            }
            None => (0, 0),
        };
        let request_id = self.next_owned_request.fetch_add(1, Ordering::SeqCst);
        if request_id == 0 {
            return (NativeCallStatus::LimitExceeded, false, None, "veh_request_exhausted");
        }
        let generation = self.generation;
        match self.slot().try_fill(OwnedHitFill {
            generation,
            request_id,
            rva: reader.rva,
            target,
            global,
            image_base,
            image_size,
            saved_tls_index: image.saved_tls_index.unwrap_or(u32::MAX),
            deadline_qpc,
            qpc_frequency,
        }) {
            Ok(()) => {}
            Err(OwnedHitFillError::Busy) => {
                return (NativeCallStatus::LimitExceeded, false, None, "veh_slot_busy")
            }
            Err(OwnedHitFillError::FaultRetained) => {
                return (NativeCallStatus::Fault, false, None, "veh_slot_fault_retained")
            }
            Err(OwnedHitFillError::Closed) => {
                return (NativeCallStatus::Cancelled, false, None, "veh_slot_closed")
            }
            Err(OwnedHitFillError::UnknownReader) => {
                return (NativeCallStatus::NotFound, false, None, "veh_unknown_reader")
            }
            Err(OwnedHitFillError::InvalidTarget) => {
                return (NativeCallStatus::NotReady, false, None, "veh_invalid_target")
            }
        }
        let mut started = false;
        loop {
            match self.slot().poll_fill(generation, request_id) {
                OwnedHitPoll::Done { ret } => {
                    *hit_snapshot = self.slot().owned_hit_evidence_snapshot();
                    self.slot().release_completed();
                    let mut returns = [0u64; 8];
                    returns[0] = ret;
                    return (NativeCallStatus::Ok, true, Some(returns), "veh_owned_hit_ok");
                }
                OwnedHitPoll::Fault => {
                    *hit_snapshot = self.slot().owned_hit_evidence_snapshot();
                    return (NativeCallStatus::Fault, true, None, "veh_owned_hit_fault")
                }
                OwnedHitPoll::Cancelled => {
                    self.slot().release_completed();
                    return (NativeCallStatus::Cancelled, started, None, "veh_owned_hit_cancelled");
                }
                OwnedHitPoll::Empty => {
                    return (NativeCallStatus::Cancelled, started, None, "veh_owned_hit_empty")
                }
                OwnedHitPoll::Stale => {
                    return (NativeCallStatus::StaleRequest, started, None, "veh_owned_hit_stale")
                }
                OwnedHitPoll::Active => started = true,
                OwnedHitPoll::Pending => {}
            }
            if self.slot().is_closed()
                && self.slot().poll_fill(generation, request_id) == OwnedHitPoll::Pending
                && self.slot().try_cancel_pending()
            {
                return (NativeCallStatus::Cancelled, started, None, "veh_owned_hit_closed");
            }
            if Instant::now() >= deadline {
                if self.slot().try_cancel_pending() {
                    return (NativeCallStatus::TimedOut, started, None, "veh_timeout_pending");
                }
                self.slot().abandon_timed_out();
                return (NativeCallStatus::TimedOut, started, None, "veh_timeout_active");
            }
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    /// Drain core with explicit hit image identity. Compares, before any
    /// read or call: hit base/size vs this service's source image, source
    /// saved TLS index vs `observation.tls_index` (via the stored fill),
    /// and stored fill base/size (inside the slot drain).
    fn drain_owned_hit_with_image(
        &self,
        observation: OwnedContextObservation,
        loaded_base: usize,
        image_size: usize,
    ) -> OwnedHitDrainOutcome {
        if !self.veh_mode() {
            return OwnedHitDrainOutcome::RefusedNotVehOwnedHitMode;
        }
        let image = self.source.image();
        if loaded_base != image.loaded_base || image_size != image.image_size {
            return OwnedHitDrainOutcome::RefusedStaleHit;
        }
        if image.saved_tls_index != Some(observation.tls_index) {
            return OwnedHitDrainOutcome::RefusedStaleHit;
        }
        #[cfg(test)]
        let target_override = self.owned_hit_target_override;
        #[cfg(not(test))]
        let target_override: Option<usize> = None;
        if target_override.is_none() && !self.slot().is_idle() {
            let (base, size) = self.slot().stored_image();
            if base != image.loaded_base || size != image.image_size {
                return OwnedHitDrainOutcome::RefusedStaleHit;
            }
        }
        // SAFETY: observation + identity were compared above against this
        // service's source image; production observations reaching this
        // core derive from the observer-minted authority via
        // `drain_veh_owned_hit` dispatch (identity from its gate).
        unsafe {
            self.slot()
                .drain_execute_with_image(observation, loaded_base, image_size)
        }
    }

    fn drain_owned_hit_observation(
        &self,
        observation: OwnedContextObservation,
    ) -> OwnedHitDrainOutcome {
        let image = self.source.image();
        #[cfg(test)]
        if self.owned_hit_target_override.is_some() {
            let (base, size) = self.slot().stored_image();
            return unsafe { self.slot().drain_execute_with_image(observation, base, size) };
        }
        self.drain_owned_hit_with_image(observation, image.loaded_base, image.image_size)
    }

    /// Register this service as the process-wide owned-hit drain. The
    /// returned guard retains the service; dropping it (off-VEH) disables,
    /// clears, and fences in-flight drains. Registration may precede the
    /// observer arm; execution still requires a live owned hit.
    pub fn register_veh_service(
        self: &Arc<Self>,
    ) -> Result<VehServiceRegistration, NativeCallStatus> {
        if !self.veh_mode() {
            return Err(NativeCallStatus::Unsupported);
        }
        // SAFETY: `ctx` is this service allocation, retained by the
        // returned guard's `Arc` clone for the guard's whole life; the
        // title guard's drop fences in-flight dispatches before the
        // outer guard releases that clone (field drop order).
        let title = unsafe {
            register_owned_hit_drain(owned_hit_drain_entry, Arc::as_ptr(self).cast_mut().cast())
        }
        .map_err(|_| NativeCallStatus::LimitExceeded)?;
        Ok(VehServiceRegistration {
            title,
            _service: Arc::clone(self),
        })
    }

    pub fn poll(
        &self,
        request: &NativeRequestIdV1,
        output: &mut NativeCompletionV1,
        cancel: bool,
    ) -> NativeCallStatus {
        let input_returns = output.returns;
        let mut state = self.state();
        let status = if request.size != NATIVE_REQUEST_V1_SIZE
            || request.version != NATIVE_REQUEST_VERSION_V1
        {
            Some(NativeCallStatus::BadVersion)
        } else if request.owner_generation != self.generation
            || request.request_id == 0
            || !state.work.contains_key(&request.request_id)
        {
            Some(NativeCallStatus::StaleRequest)
        } else {
            None
        };
        if let Some(status) = status {
            normalize_failed_completion(request, output, status);
            return status;
        }
        expire(&mut state, request.request_id);
        let work = state.work.get_mut(&request.request_id).unwrap();
        if cancel && !terminal(work.state) {
            work.state = NativeRequestStateV1::Cancelled;
            work.status = NativeCallStatus::Cancelled;
        }
        let status = if terminal(work.state) {
            work.status
        } else {
            NativeCallStatus::NotReady
        };
        *output = NativeCompletionV1 {
            owner_generation: self.generation,
            request_id: request.request_id,
            state: work.state as u32,
            status: work.status as i32,
            flags: if work.started {
                NATIVE_CALL_STARTED_FLAG_V1
            } else {
                0
            },
            return_count: if work.status == NativeCallStatus::Ok && terminal(work.state) {
                1
            } else {
                0
            },
            returns: if status == NativeCallStatus::Ok {
                work.returns
            } else {
                input_returns
            },
            ..NativeCompletionV1::default()
        };
        if cancel {
            state.queue.retain(|queued| *queued != request.request_id);
        }
        self.changed.notify_all();
        status
    }

    pub fn close(&self) {
        if self.veh_mode() {
            self.slot().close();
        }
        let mut state = self.state();
        state.closed = true;
        cancel_queued(&mut state);
        if let Some(id) = state.inflight {
            let work = state.work.get_mut(&id).unwrap();
            if !terminal(work.state) {
                work.state = NativeRequestStateV1::Cancelled;
                work.status = NativeCallStatus::Cancelled;
            }
        }
        self.changed.notify_all();
    }

    /// A timeout never interrupts native execution or authorizes buffer release.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        if self.veh_mode() {
            if self.slot().is_fault_retained() {
                return false;
            }
            let Some(deadline) = Instant::now().checked_add(timeout) else {
                return false;
            };
            loop {
                if self.slot().is_fault_retained() {
                    return false;
                }
                if self.slot().is_idle() {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_micros(100));
            }
        }
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return false;
        };
        let mut state = self.state();
        loop {
            if state.retained_after_fault {
                return false;
            }
            if state.inflight.is_none() && state.queue.is_empty() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    fn record(&self, evidence: CallEvidence) {
        {
            let mut state = self.state();
            if state.evidence.len() == MAX_EVIDENCE {
                state.evidence.pop_front();
                state.evidence_dropped = state.evidence_dropped.saturating_add(1);
            }
            state.evidence.push_back(evidence.clone());
        }
        if let Some(sink) = &self.evidence_sink {
            let _ = catch_unwind(AssertUnwindSafe(|| sink(&evidence)));
        }
    }

    pub fn take_evidence(&self) -> (Vec<CallEvidence>, u64) {
        let mut state = self.state();
        (state.evidence.drain(..).collect(), state.evidence_dropped)
    }

    /// Publish the existing ABI tail without changing the V1 prefix layout.
    ///
    /// # Safety
    /// The returned table contains borrowed raw context and callback pointers.
    /// Keep this exact service allocation, callback code, and every V1 context
    /// and metadata pointee valid for all uses of the table or any copied entry.
    /// Before releasing them, revoke every published copy, prevent callback
    /// admission, and wait for all callbacks and active native work to finish.
    /// `close`/`wait_idle` alone do not fence foreign copies of the callbacks.
    /// A process-resident consumer requires process-lifetime retention.
    pub unsafe fn host_api(self: &Arc<Self>, mut v1: sentinel_plugin_abi::HostApiV1) -> HostApiV2 {
        v1.prefix_size = host_api_v2_prefix();
        HostApiV2 {
            v1,
            native_version: NATIVE_HOST_EXTENSION_VERSION_V1,
            native_size: host_api_v2_prefix(),
            native_ctx: Arc::as_ptr(self).cast_mut().cast(),
            call_native: Some(call_native_v1),
            poll_native: Some(poll_native_v1),
            cancel_native: Some(cancel_native_v1),
        }
    }
}

impl Drop for NativeCallService {
    fn drop(&mut self) {
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.retained_after_fault {
            for work in state.work.values_mut() {
                if let Some(buffers) = work.retained.take() {
                    std::mem::forget(buffers);
                }
            }
            std::mem::forget(Arc::clone(&self.source));
        }
        if self.veh_mode() && self.slot().is_fault_retained() {
            // Retain an injected faulted slot exactly like retained work
            // above; the process-wide production slot is static anyway.
            if let SlotRef::Owned(slot) = &self.slot_ref {
                std::mem::forget(Arc::clone(slot));
            }
        }
    }
}

fn terminal(state: NativeRequestStateV1) -> bool {
    !matches!(
        state,
        NativeRequestStateV1::Requested | NativeRequestStateV1::Pending
    )
}

fn normalize_failed_completion(
    request: &NativeRequestIdV1,
    output: &mut NativeCompletionV1,
    status: NativeCallStatus,
) {
    let valid_header =
        request.size == NATIVE_REQUEST_V1_SIZE && request.version == NATIVE_REQUEST_VERSION_V1;
    *output = NativeCompletionV1 {
        owner_generation: if valid_header {
            request.owner_generation
        } else {
            0
        },
        request_id: if valid_header { request.request_id } else { 0 },
        state: NativeRequestStateV1::Failed as u32,
        status: status as i32,
        flags: 0,
        return_count: 0,
        returns: output.returns,
        ..NativeCompletionV1::default()
    };
}

fn expire(state: &mut State, id: u64) {
    if let Some(work) = state.work.get_mut(&id) {
        if !terminal(work.state) && Instant::now() >= work.deadline {
            work.state = NativeRequestStateV1::TimedOut;
            work.status = NativeCallStatus::TimedOut;
        }
    }
    if state.work.get(&id).is_none_or(|work| terminal(work.state)) {
        state.queue.retain(|queued| *queued != id);
    }
}

fn cancel_queued(state: &mut State) {
    for id in state.queue.drain(..) {
        if let Some(work) = state.work.get_mut(&id) {
            if !terminal(work.state) {
                work.state = NativeRequestStateV1::Cancelled;
                work.status = NativeCallStatus::Cancelled;
            }
        }
    }
}

pub fn validate_call(call: &NativeCallV1) -> Result<(), NativeCallStatus> {
    if call.size != NATIVE_CALL_V1_SIZE || call.version != NATIVE_CALL_VERSION_V1 {
        return Err(NativeCallStatus::BadVersion);
    }
    if call.argument_count as usize > NATIVE_ARGUMENT_SLOTS_V1
        || call.return_count as usize > NATIVE_RETURN_SLOTS_V1
    {
        return Err(NativeCallStatus::Bounds);
    }
    if call.flags != 0
        || call.status != 0
        || call.reserved != 0
        || call.timeout_milliseconds == 0
        || call.timeout_milliseconds > NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1
    {
        return Err(NativeCallStatus::InvalidArgument);
    }
    let entry = native_reader(call.native_id).ok_or(NativeCallStatus::NotFound)?;
    if call.argument_count != entry.argument_count || call.return_count != entry.return_count {
        return Err(NativeCallStatus::BadSignature);
    }
    if call.arguments.iter().any(|value| *value != 0) {
        return Err(NativeCallStatus::InvalidArgument);
    }
    Ok(())
}

fn disjoint(a: usize, a_size: usize, b: usize, b_size: usize) -> bool {
    match (a.checked_add(a_size), b.checked_add(b_size)) {
        (Some(a_end), Some(b_end)) => a_end <= b || b_end <= a,
        _ => false,
    }
}

unsafe fn header(record: *const u8, size: u32, version: u32) -> Result<(), NativeCallStatus> {
    if record.is_null() {
        return Err(NativeCallStatus::InvalidArgument);
    }
    if unsafe { record.cast::<u32>().read_unaligned() } != size
        || unsafe { record.add(4).cast::<u32>().read_unaligned() } != version
    {
        return Err(NativeCallStatus::BadVersion);
    }
    Ok(())
}

/// # Safety
/// `ctx` must be a stable NativeCallService; record buffers must be complete,
/// initialized, exclusive, and disjoint from each other and the service. Header
/// checks cannot prove the accessibility of a foreign allocation.
pub unsafe extern "system" fn call_native_v1(
    ctx: *mut c_void,
    call: *mut NativeCallV1,
    receipt: *mut NativeRequestIdV1,
) -> i32 {
    if ctx.is_null() {
        return NativeCallStatus::InvalidArgument as i32;
    }
    if let Err(status) = unsafe { header(call.cast(), NATIVE_CALL_V1_SIZE, NATIVE_CALL_VERSION_V1) }
    {
        return status as i32;
    }
    if let Err(status) = unsafe {
        header(
            receipt.cast(),
            NATIVE_REQUEST_V1_SIZE,
            NATIVE_REQUEST_VERSION_V1,
        )
    } {
        return status as i32;
    }
    if !disjoint(
        call as usize,
        NATIVE_CALL_V1_SIZE as usize,
        receipt as usize,
        NATIVE_REQUEST_V1_SIZE as usize,
    ) || !disjoint(
        call as usize,
        NATIVE_CALL_V1_SIZE as usize,
        ctx as usize,
        std::mem::size_of::<NativeCallService>(),
    ) || !disjoint(
        receipt as usize,
        NATIVE_REQUEST_V1_SIZE as usize,
        ctx as usize,
        std::mem::size_of::<NativeCallService>(),
    ) {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let mut copied = unsafe { call.read_unaligned() };
    let service = unsafe { &*ctx.cast::<NativeCallService>() };
    let status =
        catch_unwind(AssertUnwindSafe(|| service.call(&mut copied))).unwrap_or_else(|_| {
            copied.status = NativeCallStatus::Fault as i32;
            copied.flags = NATIVE_CALL_STARTED_FLAG_V1;
            NativeCallStatus::Fault
        });
    unsafe {
        call.write_unaligned(copied);
        receipt.write_unaligned(NativeRequestIdV1::default());
    }
    status as i32
}

/// # Safety
/// Same context and disjoint full-buffer requirements as `call_native_v1`.
/// No FFI receipt is issued by this synchronous service. Every well-formed
/// poll is a normalized StaleRequest rejection, including guessed internal IDs.
pub unsafe extern "system" fn poll_native_v1(
    ctx: *mut c_void,
    request: *const NativeRequestIdV1,
    completion: *mut NativeCompletionV1,
) -> i32 {
    unsafe { completion_boundary(ctx, request, completion) }
}

/// # Safety
/// Same context and disjoint full-buffer requirements as `call_native_v1`.
/// No FFI receipt is issued; cancellation cannot reach internal queued work.
pub unsafe extern "system" fn cancel_native_v1(
    ctx: *mut c_void,
    request: *const NativeRequestIdV1,
    completion: *mut NativeCompletionV1,
) -> i32 {
    unsafe { completion_boundary(ctx, request, completion) }
}

unsafe fn completion_boundary(
    ctx: *mut c_void,
    request: *const NativeRequestIdV1,
    completion: *mut NativeCompletionV1,
) -> i32 {
    if ctx.is_null() {
        return NativeCallStatus::InvalidArgument as i32;
    }
    if let Err(status) = unsafe {
        header(
            request.cast(),
            NATIVE_REQUEST_V1_SIZE,
            NATIVE_REQUEST_VERSION_V1,
        )
    } {
        return status as i32;
    }
    if let Err(status) = unsafe {
        header(
            completion.cast(),
            NATIVE_COMPLETION_V1_SIZE,
            NATIVE_COMPLETION_VERSION_V1,
        )
    } {
        return status as i32;
    }
    if !disjoint(
        request as usize,
        NATIVE_REQUEST_V1_SIZE as usize,
        completion as usize,
        NATIVE_COMPLETION_V1_SIZE as usize,
    ) || !disjoint(
        request as usize,
        NATIVE_REQUEST_V1_SIZE as usize,
        ctx as usize,
        std::mem::size_of::<NativeCallService>(),
    ) || !disjoint(
        completion as usize,
        NATIVE_COMPLETION_V1_SIZE as usize,
        ctx as usize,
        std::mem::size_of::<NativeCallService>(),
    ) {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let request = unsafe { request.read_unaligned() };
    let mut copied = unsafe { completion.read_unaligned() };
    // Internal queue IDs are never issued across this synchronous ABI, so no
    // input receipt can authorize observation or cancellation of that queue.
    let status = NativeCallStatus::StaleRequest;
    normalize_failed_completion(&request, &mut copied, status);
    unsafe {
        completion.write_unaligned(copied);
    }
    status as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_title_tick::native_service::ServiceImage;
    use std::sync::mpsc;

    fn source(enabled: bool) -> Arc<TitleNativeSource> {
        Arc::new(TitleNativeSource::new(
            enabled,
            ServiceImage {
                original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                mapped_original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                loaded_base: 0x140000000,
                image_size: 0xb06d000,
                saved_tls_index: Some(0),
            },
        ))
    }
    fn call() -> NativeCallV1 {
        NativeCallV1 {
            native_id: explicit_rva_selector(0x03e85810),
            return_count: 1,
            timeout_milliseconds: 2000,
            returns: [0xfeed; 8],
            ..NativeCallV1::default()
        }
    }
    fn fixture() -> Arc<NativeCallService> {
        let mut service = NativeCallService::new(source(true));
        Arc::get_mut(&mut service).unwrap().fixture_ready = true;
        service
    }
    fn wait_queued(service: &NativeCallService) {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut state = service.state();
        while state.queue.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero());
            state = service.changed.wait_timeout(state, remaining).unwrap().0;
        }
    }

    #[test]
    fn exact_tag_and_three_signatures_only() {
        assert_eq!(EXPLICIT_RVA_TAG, 0x5256_4100_0000_0000);
        for entry in NATIVE_READERS {
            let mut request = call();
            request.native_id = explicit_rva_selector(entry.rva);
            assert_eq!(validate_call(&request), Ok(()));
        }
        for unknown in [
            1,
            9,
            0x03e85810,
            0x582c0998b0981713,
            0x5256413103e85810,
            explicit_rva_selector(0x03e85740),
        ] {
            let mut request = call();
            request.native_id = unknown;
            assert_eq!(validate_call(&request), Err(NativeCallStatus::NotFound));
        }
        let mut request = call();
        request.argument_count = 1;
        assert_eq!(validate_call(&request), Err(NativeCallStatus::BadSignature));
        request = call();
        request.arguments[31] = 1;
        assert_eq!(
            validate_call(&request),
            Err(NativeCallStatus::InvalidArgument)
        );
        request = call();
        request.flags = 1;
        assert_eq!(
            validate_call(&request),
            Err(NativeCallStatus::InvalidArgument)
        );
    }

    #[test]
    fn default_off_and_unproven_source_preserve_all_payloads() {
        for enabled in [false, true] {
            let service = NativeCallService::new(source(enabled));
            let mut request = call();
            let before = request;
            let status = service.call(&mut request);
            assert_eq!(
                status,
                if enabled {
                    NativeCallStatus::NotReady
                } else {
                    NativeCallStatus::Unsupported
                }
            );
            assert_eq!(request.arguments, before.arguments);
            assert_eq!(request.returns, before.returns);
            assert_eq!(request.flags, 0);
            assert!(service.state().queue.is_empty());
            assert!(!service.readiness().execution_authority);
            assert_eq!(service.take_evidence().0.len(), 1);
        }
    }

    #[test]
    fn synchronous_worker_call_runs_only_in_explicit_fixture_drain() {
        let service = fixture();
        let worker_service = service.clone();
        let worker = std::thread::spawn(move || {
            let mut call = call();
            let status = worker_service.call(&mut call);
            (status, call)
        });
        wait_queued(&service);
        assert_eq!(
            service.drain_with(|rva, ctx| {
                assert_eq!(rva, 0x03e85810);
                assert!(ctx.args.is_null());
                unsafe {
                    *ctx.ret = (-7i64) as u64;
                }
                BoundaryOutcome::Returned
            }),
            1
        );
        let (status, call) = worker.join().unwrap();
        assert_eq!(status, NativeCallStatus::Ok);
        assert_eq!(call.flags, 1);
        assert_eq!(call.returns, [(-7i64) as u64, 0, 0, 0, 0, 0, 0, 0]);
        assert!(service.wait_idle(Duration::ZERO));
    }

    #[test]
    fn unwritten_or_malformed_returns_retain_and_close_source() {
        for value in [None, Some(0x1_0000_0000)] {
            let service = fixture();
            let worker_service = service.clone();
            let worker = std::thread::spawn(move || {
                let mut call = call();
                let status = worker_service.call(&mut call);
                (status, call)
            });
            wait_queued(&service);
            service.drain_with(|_, ctx| {
                if let Some(value) = value {
                    unsafe {
                        *ctx.ret = value;
                    }
                }
                BoundaryOutcome::Returned
            });
            let (status, request) = worker.join().unwrap();
            assert_eq!(status, NativeCallStatus::Fault);
            assert_eq!(request.flags, 1);
            assert_eq!(request.returns, [0xfeed; 8]);
            assert!(!service.wait_idle(Duration::ZERO));
            assert!(
                service
                    .state()
                    .work
                    .values()
                    .any(|work| work.retained.is_some())
            );
        }
    }

    #[test]
    fn in_flight_timeout_keeps_storage_and_blocks_second_entry() {
        let service = fixture();
        let mut request = call();
        request.timeout_milliseconds = 50;
        let receipt = service.enqueue(&request).unwrap();
        let drainer = service.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            drainer.drain_with(|_, ctx| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                unsafe {
                    *ctx.ret = 5;
                }
                BoundaryOutcome::Returned
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(service.drain_with(|_, _| panic!("second native entry")), 0);
        service
            .state()
            .work
            .get_mut(&receipt.request_id)
            .unwrap()
            .deadline = Instant::now();
        let mut completion = NativeCompletionV1 {
            returns: [0xbeef; 8],
            ..NativeCompletionV1::default()
        };
        assert_eq!(
            service.poll(&receipt, &mut completion, false),
            NativeCallStatus::TimedOut
        );
        assert_eq!(completion.flags, 1);
        assert_eq!(completion.returns, [0xbeef; 8]);
        assert!(!service.wait_idle(Duration::ZERO));
        release_tx.send(()).unwrap();
        thread.join().unwrap();
        assert!(service.wait_idle(Duration::ZERO));
        assert_eq!(
            service.poll(&receipt, &mut completion, false),
            NativeCallStatus::TimedOut
        );
    }

    #[test]
    fn bounded_queue_cancel_before_start_and_foreign_receipts() {
        let service = fixture();
        let request = call();
        let receipt = service.enqueue(&request).unwrap();
        let mut completion = NativeCompletionV1 {
            returns: [0xbeef; 8],
            ..NativeCompletionV1::default()
        };
        assert_eq!(
            service.poll(&receipt, &mut completion, true),
            NativeCallStatus::Cancelled
        );
        assert_eq!(completion.flags, 0);
        assert!(service.state().queue.is_empty());
        assert!(service.wait_idle(Duration::ZERO));
        assert_eq!(
            service.drain_with(|_, _| panic!("cancelled request executed")),
            0
        );
        let foreign = NativeRequestIdV1 {
            owner_generation: receipt.owner_generation + 1,
            ..receipt
        };
        assert_eq!(
            service.poll(&foreign, &mut completion, false),
            NativeCallStatus::StaleRequest
        );
        for _ in 0..MAX_QUEUED_CALLS {
            service.enqueue(&request).unwrap();
        }
        assert_eq!(
            service.enqueue(&request),
            Err(NativeCallStatus::LimitExceeded)
        );
        service.close();
        assert!(service.wait_idle(Duration::ZERO));
    }

    fn ready_completion_canary() -> NativeCompletionV1 {
        NativeCompletionV1 {
            owner_generation: 91,
            request_id: 92,
            state: NativeRequestStateV1::Ready as u32,
            status: NativeCallStatus::Ok as i32,
            flags: NATIVE_CALL_STARTED_FLAG_V1,
            return_count: NATIVE_RETURN_SLOTS_V1 as u32,
            returns: [0xbeef; NATIVE_RETURN_SLOTS_V1],
            ..NativeCompletionV1::default()
        }
    }

    fn assert_failed_completion(
        completion: &NativeCompletionV1,
        status: NativeCallStatus,
        owner: u64,
        id: u64,
    ) {
        assert_eq!(completion.size, NATIVE_COMPLETION_V1_SIZE);
        assert_eq!(completion.version, NATIVE_COMPLETION_VERSION_V1);
        assert_eq!(completion.owner_generation, owner);
        assert_eq!(completion.request_id, id);
        assert_eq!(completion.state, NativeRequestStateV1::Failed as u32);
        assert_eq!(completion.status, status as i32);
        assert_eq!(completion.flags, 0);
        assert_eq!(completion.return_count, 0);
        assert_eq!(completion.returns, [0xbeef; NATIVE_RETURN_SLOTS_V1]);
    }

    #[test]
    fn invalid_or_stale_poll_overwrites_ready_metadata_and_preserves_return_canaries() {
        let service = fixture();
        let receipt = service.enqueue(&call()).unwrap();
        let requests = [
            (
                NativeRequestIdV1 { size: 8, ..receipt },
                NativeCallStatus::BadVersion,
                0,
                0,
            ),
            (
                NativeRequestIdV1 {
                    version: 7,
                    ..receipt
                },
                NativeCallStatus::BadVersion,
                0,
                0,
            ),
            (
                NativeRequestIdV1 {
                    owner_generation: receipt.owner_generation + 1,
                    ..receipt
                },
                NativeCallStatus::StaleRequest,
                receipt.owner_generation + 1,
                receipt.request_id,
            ),
            (
                NativeRequestIdV1 {
                    request_id: 0,
                    ..receipt
                },
                NativeCallStatus::StaleRequest,
                receipt.owner_generation,
                0,
            ),
            (
                NativeRequestIdV1 {
                    request_id: receipt.request_id + 1,
                    ..receipt
                },
                NativeCallStatus::StaleRequest,
                receipt.owner_generation,
                receipt.request_id + 1,
            ),
        ];
        for cancel in [false, true] {
            for (request, status, owner, id) in requests {
                let mut completion = ready_completion_canary();
                assert_eq!(service.poll(&request, &mut completion, cancel), status);
                assert_failed_completion(&completion, status, owner, id);
                assert_eq!(service.state().queue.front(), Some(&receipt.request_id));
                assert_eq!(
                    service.state().work[&receipt.request_id].state,
                    NativeRequestStateV1::Requested
                );
            }
        }
    }

    #[test]
    fn detached_synchronous_timeout_reaps_only_after_clean_native_return() {
        for fault in [false, true] {
            let service = fixture();
            let worker_service = service.clone();
            let (worker_tx, worker_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let mut request = call();
                request.timeout_milliseconds = NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1;
                let status = worker_service.call(&mut request);
                worker_tx.send((status, request)).unwrap();
            });
            wait_queued(&service);
            let drainer_service = service.clone();
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let drainer = std::thread::spawn(move || {
                drainer_service.drain_with(|_, ctx| {
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                    if fault {
                        BoundaryOutcome::AccessViolation
                    } else {
                        unsafe {
                            *ctx.ret = 17;
                        }
                        BoundaryOutcome::Returned
                    }
                })
            });
            entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            let id = {
                let mut state = service.state();
                let id = state.inflight.unwrap();
                assert!(state.work[&id].waiter_attached);
                state.work.get_mut(&id).unwrap().deadline = Instant::now();
                service.changed.notify_all();
                id
            };
            let (status, request) = worker_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            worker.join().unwrap();
            assert_eq!(status, NativeCallStatus::TimedOut);
            assert_eq!(request.flags, NATIVE_CALL_STARTED_FLAG_V1);
            assert_eq!(request.returns, [0xfeed; NATIVE_RETURN_SLOTS_V1]);
            {
                let state = service.state();
                assert_eq!(state.inflight, Some(id));
                assert!(!state.work[&id].waiter_attached);
                assert!(state.work[&id].retained.is_none());
            }
            assert!(!service.wait_idle(Duration::ZERO));
            assert_eq!(
                service.drain_with(|_, _| panic!("overlapping native entry")),
                0
            );
            release_tx.send(()).unwrap();
            assert_eq!(drainer.join().unwrap(), 1);
            let state = service.state();
            assert!(state.inflight.is_none());
            assert!(state.queue.is_empty());
            if fault {
                assert!(state.retained_after_fault);
                assert!(state.work[&id].retained.is_some());
                assert!(!state.work[&id].waiter_attached);
                assert_eq!(state.work[&id].status, NativeCallStatus::Fault);
            } else {
                assert!(
                    state.work.is_empty(),
                    "detached clean work must release receipt capacity"
                );
            }
            drop(state);
            assert_eq!(service.wait_idle(Duration::ZERO), !fault);
        }
    }

    #[test]
    fn cancellation_releases_queue_capacity_without_a_drain() {
        let service = fixture();
        for _ in 0..=MAX_QUEUED_CALLS {
            let receipt = service.enqueue(&call()).unwrap();
            let mut completion = ready_completion_canary();
            assert_eq!(
                service.poll(&receipt, &mut completion, true),
                NativeCallStatus::Cancelled
            );
            assert_eq!(completion.state, NativeRequestStateV1::Cancelled as u32);
            assert_eq!(completion.flags, 0);
            assert_eq!(completion.return_count, 0);
            assert_eq!(completion.returns, [0xbeef; NATIVE_RETURN_SLOTS_V1]);
            assert!(service.state().queue.is_empty());
            assert!(service.wait_idle(Duration::ZERO));
        }
        assert_eq!(
            service.drain_with(|_, _| panic!("cancelled native executed")),
            0
        );
    }

    #[test]
    fn ffi_guessed_internal_receipts_cannot_poll_or_cancel_work() {
        let service = fixture();
        let receipt = service.enqueue(&call()).unwrap();
        let ctx = Arc::as_ptr(&service).cast_mut().cast();
        let callbacks: [PollNativeV1Fn; 2] = [poll_native_v1, cancel_native_v1];
        for callback in callbacks {
            let mut completion = ready_completion_canary();
            assert_eq!(
                unsafe { callback(ctx, &receipt, &mut completion) },
                NativeCallStatus::StaleRequest as i32
            );
            assert_failed_completion(
                &completion,
                NativeCallStatus::StaleRequest,
                receipt.owner_generation,
                receipt.request_id,
            );
            let state = service.state();
            assert_eq!(state.queue.front(), Some(&receipt.request_id));
            assert_eq!(
                state.work[&receipt.request_id].state,
                NativeRequestStateV1::Requested
            );
            assert!(!state.work[&receipt.request_id].started);
        }
        assert_eq!(
            service.drain_with(|_, ctx| {
                unsafe {
                    *ctx.ret = 23;
                }
                BoundaryOutcome::Returned
            }),
            1
        );
        for callback in callbacks {
            let mut completion = ready_completion_canary();
            assert_eq!(
                unsafe { callback(ctx, &receipt, &mut completion) },
                NativeCallStatus::StaleRequest as i32
            );
            assert_failed_completion(
                &completion,
                NativeCallStatus::StaleRequest,
                receipt.owner_generation,
                receipt.request_id,
            );
            assert_eq!(
                service.state().work[&receipt.request_id].state,
                NativeRequestStateV1::Ready
            );
        }
        let mut internal_completion = NativeCompletionV1::default();
        assert_eq!(
            service.poll(&receipt, &mut internal_completion, false),
            NativeCallStatus::Ok
        );
        assert_eq!(internal_completion.returns[0], 23);
    }

    #[test]
    fn ffi_rejects_headers_and_overlap_and_preserves_blocked_returns() {
        let service = NativeCallService::new(source(true));
        let ctx = Arc::as_ptr(&service).cast_mut().cast();
        let mut request = call();
        let mut receipt = NativeRequestIdV1::default();
        assert_eq!(
            unsafe { call_native_v1(ctx, &mut request, &mut receipt) },
            NativeCallStatus::NotReady as i32
        );
        assert_eq!(request.returns, [0xfeed; 8]);
        assert_eq!(receipt.request_id, 0);
        request = call();
        let before = request;
        let request_ptr = &raw mut request;
        assert_eq!(
            unsafe { call_native_v1(ctx, request_ptr, request_ptr.cast()) },
            NativeCallStatus::BadVersion as i32
        );
        assert_eq!(request, before);
        assert_eq!(
            unsafe { call_native_v1(std::ptr::null_mut(), &mut request, &mut receipt) },
            NativeCallStatus::InvalidArgument as i32
        );
        request.size = 8;
        assert_eq!(
            unsafe { call_native_v1(ctx, &mut request, &mut receipt) },
            NativeCallStatus::BadVersion as i32
        );
    }

    use std::sync::atomic::AtomicBool;

    unsafe extern "system" fn fake_clean(
        ctx: *mut NativeCtx,
        _script: *mut std::ffi::c_void,
    ) {
        unsafe {
            *(*ctx).ret = 17;
        }
    }

    unsafe extern "system" fn fake_noop(
        _ctx: *mut NativeCtx,
        _script: *mut std::ffi::c_void,
    ) {
    }

    static BLOCKING_ENTRIES: AtomicU64 = AtomicU64::new(0);
    static BLOCKING_RELEASE: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn fake_blocking(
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
            *(*ctx).ret = 9;
        }
    }

    fn target_of(f: unsafe extern "system" fn(*mut NativeCtx, *mut std::ffi::c_void)) -> usize {
        f as usize
    }

    fn veh_source() -> Arc<TitleNativeSource> {
        Arc::new(TitleNativeSource::with_execution_mode(
            true,
            ServiceImage {
                original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                mapped_original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                loaded_base: 0x140000000,
                image_size: 0xb06d000,
                saved_tls_index: Some(0),
            },
            ExecutionMode::VehOwnedHit,
        ))
    }

    fn veh_service(slot: Arc<OwnedHitSlot>, target: Option<usize>) -> Arc<NativeCallService> {
        let mut service = NativeCallService::with_owned_hit_slot(veh_source(), slot);
        let inner = Arc::get_mut(&mut service).unwrap();
        inner.fixture_ready = true;
        inner.owned_hit_target_override = target;
        service
    }

    fn hit_observation(sequence: u64) -> OwnedContextObservation {
        OwnedContextObservation {
            thread_id: 19,
            thread_birth: 27,
            sequence,
            captured_qpc: qpc_clock().map_or(1, |(now, _)| now),
            script_context: 0x10000,
            tls_index: 0,
            tls_block: 0x20000,
            tls_context: 0x30000,
            tls_owner: 0x40000,
        }
    }

    fn wait_slot_filled(service: &NativeCallService) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while service.slot().state() != 2 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn veh_pending_timeout_cancels_safely_and_preserves_payloads() {
        let service = veh_service(
            Arc::new(OwnedHitSlot::new()),
            Some(target_of(fake_clean)),
        );
        let mut request = call();
        request.timeout_milliseconds = 50;
        let before = request;
        assert_eq!(service.call(&mut request), NativeCallStatus::TimedOut);
        assert_eq!(request.flags, 0);
        assert_eq!(request.arguments, before.arguments);
        assert_eq!(request.returns, before.returns);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !service.slot().is_idle() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            service.drain_owned_hit_observation(hit_observation(1)),
            OwnedHitDrainOutcome::RefusedNoPending
        );
    }

    #[test]
    fn veh_registration_gate_and_unregistered_refusal() {
        // Unregistered / unarmed: refused before any fill, payloads kept.
        let service = NativeCallService::with_owned_hit_slot(
            veh_source(),
            Arc::new(OwnedHitSlot::new()),
        );
        let mut request = call();
        let before = request;
        assert_eq!(service.call(&mut request), NativeCallStatus::NotReady);
        assert_eq!(request.flags, 0);
        assert_eq!(request.returns, before.returns);
        assert!(service.slot().is_idle());
        assert_eq!(service.execution_mode(), ExecutionMode::VehOwnedHit);

        let refused = NativeCallService::new(source(true));
        assert_eq!(refused.execution_mode(), ExecutionMode::Refused);
        assert_eq!(
            refused.register_veh_service().err(),
            Some(NativeCallStatus::Unsupported)
        );

        let guard = service.register_veh_service().unwrap();
        assert!(!guard.is_enabled());
        assert_eq!(
            service.register_veh_service().err(),
            Some(NativeCallStatus::LimitExceeded)
        );
        guard.set_enabled(true);
        assert!(guard.is_enabled());
        // Authority also requires the armed observer gate, which this
        // unit binary never arms: execution still cannot be admitted here.
        assert!(!service.readiness().execution_authority);
        drop(guard);
        let guard = service.register_veh_service().unwrap();
        guard.set_enabled(false);
        drop(guard);
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn veh_clean_call_completes_only_on_owned_hit_drain() {
        let service = veh_service(
            Arc::new(OwnedHitSlot::new()),
            Some(target_of(fake_clean)),
        );
        let worker_service = service.clone();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut request = call();
            let status = worker_service.call(&mut request);
            tx.send((status, request)).unwrap();
        });
        wait_slot_filled(&service);
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        assert_eq!(
            service.drain_owned_hit_observation(hit_observation(2)),
            OwnedHitDrainOutcome::ExecutedClean
        );
        let (status, request) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        worker.join().unwrap();
        assert_eq!(status, NativeCallStatus::Ok);
        assert_eq!(request.flags, 1);
        assert_eq!(request.returns, [17, 0, 0, 0, 0, 0, 0, 0]);
        assert!(service.wait_idle(Duration::ZERO));
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn veh_active_timeout_retains_slot_until_drain_completes() {
        BLOCKING_ENTRIES.store(0, Ordering::SeqCst);
        BLOCKING_RELEASE.store(false, Ordering::SeqCst);
        let service = veh_service(
            Arc::new(OwnedHitSlot::new()),
            Some(target_of(fake_blocking)),
        );
        let worker_service = service.clone();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut request = call();
            request.timeout_milliseconds = 50;
            let status = worker_service.call(&mut request);
            tx.send((status, request)).unwrap();
        });
        let drainer_service = service.clone();
        wait_slot_filled(&service);
        let drainer = std::thread::spawn(move || {
            drainer_service.drain_owned_hit_observation(hit_observation(3))
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while BLOCKING_ENTRIES.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let (status, request) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        worker.join().unwrap();
        assert_eq!(status, NativeCallStatus::TimedOut);
        assert_eq!(request.flags, 1);
        assert_eq!(request.returns, [0xfeed; 8]);
        assert!(!service.slot().is_idle());
        assert!(!service.wait_idle(Duration::ZERO));
        BLOCKING_RELEASE.store(true, Ordering::SeqCst);
        assert_eq!(drainer.join().unwrap(), OwnedHitDrainOutcome::ExecutedClean);
        assert!(service.wait_idle(Duration::ZERO));
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn veh_fault_retains_slot_and_closes_admission() {
        let service = veh_service(
            Arc::new(OwnedHitSlot::new()),
            Some(target_of(fake_noop)),
        );
        let worker_service = service.clone();
        let worker = std::thread::spawn(move || {
            let mut request = call();
            let status = worker_service.call(&mut request);
            (status, request)
        });
        wait_slot_filled(&service);
        assert_eq!(
            service.drain_owned_hit_observation(hit_observation(4)),
            OwnedHitDrainOutcome::FaultRetained
        );
        let (status, request) = worker.join().unwrap();
        assert_eq!(status, NativeCallStatus::Fault);
        assert_eq!(request.flags, 1);
        assert_eq!(request.returns, [0xfeed; 8]);
        let readiness = service.readiness();
        assert_eq!(readiness.status, NativeCallStatus::Fault);
        assert_eq!(
            readiness.reason,
            sentinel_title_tick::native_service::BlockReason::RetainedAfterFault
        );
        let mut second = call();
        assert_eq!(service.call(&mut second), NativeCallStatus::Fault);
        assert_eq!(second.flags, 0);
        assert_eq!(second.returns, [0xfeed; 8]);
        assert!(!service.wait_idle(Duration::ZERO));
    }

    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn veh_singleflight_second_service_is_busy() {
        let slot = Arc::new(OwnedHitSlot::new());
        let first = veh_service(Arc::clone(&slot), Some(target_of(fake_clean)));
        let second = veh_service(slot, Some(target_of(fake_clean)));
        let worker_service = first.clone();
        let worker = std::thread::spawn(move || {
            let mut request = call();
            let status = worker_service.call(&mut request);
            (status, request)
        });
        wait_slot_filled(&first);
        let mut rival = call();
        assert_eq!(second.call(&mut rival), NativeCallStatus::LimitExceeded);
        assert_eq!(rival.flags, 0);
        assert_eq!(rival.returns, [0xfeed; 8]);
        assert_eq!(
            first.drain_owned_hit_observation(hit_observation(5)),
            OwnedHitDrainOutcome::ExecutedClean
        );
        let (status, request) = worker.join().unwrap();
        assert_eq!(status, NativeCallStatus::Ok);
        assert_eq!(request.returns[0], 17);
    }
}
