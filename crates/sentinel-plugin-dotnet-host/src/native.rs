//! Copied, synthetic-only native service for the optional HostApiV2 tail.
//!
//! No branch in this module resolves an address, enters the legacy invoker, or
//! invokes title code. The production constructor always rejects known calls.
//! `synthetic` is explicit fixture injection, with an independent SHA-256 build
//! identity: HostApiV1.original_hash is not a SHA-256 source.
//!
//! The fixture clock advances only through `advance`. That method is also the
//! synthetic execution phase. Poll and cancel never start work, wait, or advance
//! deadlines. An accepted creator returns NotReady and a copied receipt; its
//! completion state distinguishes queued work from rejection. This versioned
//! tail uses NotReady as the callback's "no completed result" status. Requested
//! and Pending completion records themselves carry Ok, without return payload.

use sentinel_plugin_abi::managed_native::{
    GTA6_1_0_2_1_ORIGINAL_SHA256,
    NATIVE_CALL_STARTED_FLAG_V1, NATIVE_CALL_V1_SIZE, NATIVE_CALL_VERSION_V1,
    NATIVE_COMPLETION_V1_SIZE, NATIVE_COMPLETION_VERSION_V1, NATIVE_REQUEST_V1_SIZE,
    NativeCallStatus, NativeCallV1, NativeCompletionV1, NativeId, NativeRequestIdV1,
    NativeRequestStateV1, validate_synthetic_native_call_v1,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
static NEXT_ISSUANCE: AtomicU64 = AtomicU64::new(1);

fn issue(counter: &AtomicU64) -> Result<u64, NativeCallStatus> {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            if n == 0 { None } else { n.checked_add(1) }
        })
        .map_err(|_| NativeCallStatus::LimitExceeded)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyntheticOutcomes {
    pub fail_create: bool,
    pub fail_placement: bool,
    pub fail_delete: bool,
}

/// Synthetic-only callback corruption for hostile managed-output tests.
///
/// A fault is armed with [`NativeBridge::set_callback_fault`]. It is applied
/// inside the `call_native_v1` / `poll_native_v1` / `cancel_native_v1`
/// callbacks only, to the emitted copies after the legitimate bridge has
/// already processed the request, so true native stats and cleanup stay
/// independent of the corruption. Direct `call`/`poll`/`cancel`/`advance`
/// never consult it. At most one fault is armed at a time in a runner
/// process; applying a fault consumes it (one-shot), and it fires only on
/// the next *matching* legitimate output described per variant below.
/// `NativeBridgeStats::callback_fault_injections` counts applications.
///
/// Receipt variants fire only on an accepted synthetic creator callback
/// (callback status `NotReady`, issued receipt, creator native ID, Started
/// clear):
/// - `ReceiptWrongOwner`: emitted receipt `owner_generation` is zeroed while
///   `request_id` is preserved. This is deliberately half-zero rather than a
///   foreign nonzero owner: the managed backend adopts the first nonzero
///   receipt owner as its baseline, so a nonzero wrong owner would not fail
///   at acceptance. Zero fails the issued-receipt XOR check immediately.
///   Nonzero foreign-owner coverage is `CompletionWrongOwner`.
/// - `AcceptedReceiptWrongStatus`: emitted `NativeCallV1.status` and the
///   callback return are changed from `NotReady` to `Ok`; the issued receipt
///   and return canaries are preserved.
/// - `AcceptedReceiptStartedFlag`: emitted `NativeCallV1.flags` gains the
///   Started bit on an otherwise legitimate accepted receipt.
/// - `AcceptedReceiptChangedReturns`: every emitted return slot is XORed, so
///   caller canaries are changed.
///
/// Completion variants fire in the poll/cancel callbacks on the emitted
/// completion copy:
/// - `CompletionWrongSize`: `size` becomes 105 (any legitimate completion).
/// - `CompletionWrongVersion`: `version` becomes 2 (any legitimate completion).
/// - `CompletionWrongOwner`: `owner_generation` is incremented (any
///   legitimate completion); nonzero and unequal to the receipt owner.
/// - `CompletionWrongRequest`: `request_id` is incremented (any legitimate
///   completion).
/// - `CompletionStatusMismatch`: on a legitimate nonterminal
///   (`Requested`/`Pending`) completion, the record `status` field becomes
///   `Fault` while the callback still returns `NotReady`.
/// - `CompletionPendingRegression`: once this bridge has emitted a `Pending`
///   completion for the request, the next legitimate non-`Requested`
///   completion is rewritten as a clean `Requested` record (state/status/
///   flags/return_count cleared, returns zeroed), regressing
///   `Pending -> Requested` (also exercised on the following `Ready`).
/// - `CompletionClearStarted`: on a legitimate `Pending`/`Ready` completion
///   with Started set, `flags` is cleared to zero.
/// - `CompletionReadyNoEntity`: on a legitimate `Ready` completion,
///   `returns[0]` (the entity issuance) is zeroed; `return_count` stays 1.
/// - `CompletionHalfZeroEntity`: on a legitimate `Ready` completion,
///   `owner_generation` is zeroed while the entity issuance is preserved.
/// - `CompletionReturnShape`: on a legitimate `Ready` completion,
///   `returns[1]` is set to 1 (nonzero trailing return slot).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntheticCallbackFault {
    ReceiptWrongOwner,
    AcceptedReceiptWrongStatus,
    AcceptedReceiptStartedFlag,
    AcceptedReceiptChangedReturns,
    CompletionWrongSize,
    CompletionWrongVersion,
    CompletionWrongOwner,
    CompletionWrongRequest,
    CompletionStatusMismatch,
    CompletionPendingRegression,
    CompletionClearStarted,
    CompletionReadyNoEntity,
    CompletionHalfZeroEntity,
    CompletionReturnShape,
}

const CALLBACK_FAULT_RETURN_XOR_V1: u64 = 0xA5A5_A5A5_A5A5_A5A5;

fn corrupt_callback_id(value: u64) -> u64 {
    let corrupted = value.wrapping_add(1);
    if corrupted == 0 { 1 } else { corrupted }
}

/// These limits apply to one bound owner/session. Retained request tombstones
/// count against max_requests; identities are never recycled to evade the cap.
#[derive(Clone, Copy, Debug)]
pub struct SyntheticNativeConfig {
    pub original_sha256: [u8; 32],
    pub owner_generation: u64,
    pub execution_ready: bool,
    pub model_delay_milliseconds: u32,
    pub create_delay_milliseconds: u32,
    pub max_requests: usize,
    pub max_models: usize,
    pub max_entities: usize,
    pub max_model_holds: u32,
    pub outcomes: SyntheticOutcomes,
}

impl Default for SyntheticNativeConfig {
    fn default() -> Self {
        Self {
            original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
            // Zero requests a new host generation, never an unbound owner.
            owner_generation: 0,
            execution_ready: true,
            model_delay_milliseconds: 1,
            create_delay_milliseconds: 1,
            max_requests: 256,
            max_models: 64,
            max_entities: 64,
            max_model_holds: 256,
            outcomes: SyntheticOutcomes::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntheticEntityKind {
    Ped,
    Vehicle,
    Object,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntheticPlacement {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub heading_degrees: f32,
}

impl SyntheticPlacement {
    fn from_slots(slots: &[u64]) -> Result<Self, NativeCallStatus> {
        let mut values = [0.0; 4];
        for (value, &slot) in values.iter_mut().zip(slots) {
            let bits = u32::try_from(slot).map_err(|_| NativeCallStatus::InvalidArgument)?;
            *value = f32::from_bits(bits);
            if !value.is_finite() {
                return Err(NativeCallStatus::InvalidArgument);
            }
        }
        Ok(Self {
            x: values[0], y: values[1], z: values[2], heading_degrees: values[3],
        })
    }
}

/// A copied observation, not an engine reference. Issuance is meaningful only
/// with this bridge's owner generation; a deleted issuance is never reused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyntheticEntity {
    pub owner_generation: u64,
    pub issuance: u64,
    pub kind: SyntheticEntityKind,
    pub model_key: u64,
    pub placement: SyntheticPlacement,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeBridgeStats {
    /// Synchronous handler entries plus creator `Requested -> Pending`
    /// transitions. Prefer `creator_starts` to distinguish creator work.
    pub handler_starts: u64,
    /// Creator requests that actually transitioned `Requested -> Pending`
    /// (started) exactly once. Incremented only at that transition in
    /// `advance`; receiving a receipt alone does not count.
    pub creator_starts: u64,
    pub task_completions: u64,
    pub created_entities: u64,
    pub deleted_entities: u64,
    /// Successful explicit `SetEntityPosition` (ID 8) calls only.
    pub placement_calls: u64,
    /// Successful explicit `DeleteEntity` (ID 9) calls only; internal
    /// cleanup deletions (late work, close retry) are not counted here.
    pub delete_calls: u64,
    /// Validated `cancel` invocations resolved to a retained request on
    /// this bridge (direct `cancel`, and the `cancel_native_v1` callback
    /// which delegates to it). Counts invocations, not transitions: a
    /// cancel that finds the work already terminal (including expired
    /// to `TimedOut`) still counts. Poll/`advance` expiry and internal
    /// `close_owner` cancellations do not count, nor do stale or foreign
    /// receipts rejected before request lookup. This attributes a
    /// timeout stop's native Cancel callback to this bridge exactly,
    /// independent of synthetic `expire`.
    pub cancel_calls: u64,
    pub cleanup_failures: u64,
    /// Synthetic callback-corruption applications (see
    /// [`SyntheticCallbackFault`]). Callback path only.
    pub callback_fault_injections: u64,
    pub callback_fault_armed: bool,
    pub retained_requests: usize,
    pub entities: usize,
    pub model_holds: u64,
    pub task_holds: u64,
    pub closed: bool,
    pub quiescent: bool,
}

struct ModelState {
    holds: u32,
    task_holds: u32,
    ready_at: u64,
}

struct AsyncRequest {
    // The complete record is host-owned, including all 32 copied argument slots.
    call: NativeCallV1,
    state: NativeRequestStateV1,
    status: NativeCallStatus,
    started: bool,
    deadline: u64,
    complete_at: u64,
    quiescent: bool,
    entity: u64,
    kind: SyntheticEntityKind,
    placement: SyntheticPlacement,
    outcomes: SyntheticOutcomes,
}

impl AsyncRequest {
    fn terminal(&self) -> bool {
        !matches!(self.state, NativeRequestStateV1::Requested | NativeRequestStateV1::Pending)
    }
}

struct BridgeState {
    now: u64,
    closed: bool,
    execution_ready: bool,
    outcomes: SyntheticOutcomes,
    models: BTreeMap<u64, ModelState>,
    requests: BTreeMap<u64, AsyncRequest>,
    entities: BTreeMap<u64, SyntheticEntity>,
    // Failed deletes are ownership obligations, independent of caller state.
    cleanup: BTreeMap<u64, ()>,
    stats: NativeBridgeStats,
    // Callback-path-only synthetic corruption (see SyntheticCallbackFault).
    callback_fault: Option<SyntheticCallbackFault>,
    callback_fault_injections: u64,
    // Requests for which a Pending completion was emitted via callback.
    callback_seen_pending: BTreeSet<u64>,
}

pub struct NativeBridge {
    enabled_fixture: bool,
    config: SyntheticNativeConfig,
    state: Mutex<BridgeState>,
}

impl NativeBridge {
    /// A production-facing service with no enabled schema or handler. The
    /// SHA-256 value must come from an explicitly qualified host session.
    pub fn disabled(original_sha256: [u8; 32], owner_generation: u64) -> Self {
        Self::new(false, SyntheticNativeConfig {
            original_sha256, owner_generation, ..SyntheticNativeConfig::default()
        })
    }

    /// Explicit asset-free fixture injection. This does not enable any row in
    /// the production candidate catalog or the legacy live allowlist.
    pub fn synthetic(mut config: SyntheticNativeConfig) -> Result<Self, NativeCallStatus> {
        if config.owner_generation == 0 {
            config.owner_generation = issue(&NEXT_OWNER)?;
        }
        if config.max_requests == 0 || config.max_models == 0 || config.max_entities == 0
            || config.max_model_holds == 0
        {
            return Err(NativeCallStatus::InvalidArgument);
        }
        Ok(Self::new(true, config))
    }

    fn new(enabled_fixture: bool, config: SyntheticNativeConfig) -> Self {
        Self {
            enabled_fixture,
            config,
            state: Mutex::new(BridgeState {
                now: 0,
                closed: false,
                execution_ready: config.execution_ready,
                outcomes: config.outcomes,
                models: BTreeMap::new(),
                requests: BTreeMap::new(),
                entities: BTreeMap::new(),
                cleanup: BTreeMap::new(),
                stats: NativeBridgeStats::default(),
                callback_fault: None,
                callback_fault_injections: 0,
                callback_seen_pending: BTreeSet::new(),
            }),
        }
    }

    pub fn owner_generation(&self) -> u64 { self.config.owner_generation }

    /// Only status/flags change on error. Header failure changes nothing;
    /// successful synchronous calls publish declared slots and zero the rest.
    pub fn call(&self, call: &mut NativeCallV1) -> (NativeCallStatus, NativeRequestIdV1) {
        let empty = NativeRequestIdV1::default();
        if call.size != NATIVE_CALL_V1_SIZE || call.version != NATIVE_CALL_VERSION_V1 {
            return (NativeCallStatus::BadVersion, empty);
        }
        let input = *call;
        let result = self.call_copied(&input);
        call.status = result.status as i32;
        call.flags = if result.started { NATIVE_CALL_STARTED_FLAG_V1 } else { 0 };
        if result.status == NativeCallStatus::Ok {
            call.returns = result.returns;
        }
        (result.status, result.request)
    }

    fn call_copied(&self, call: &NativeCallV1) -> CallResult {
        let entry = match validate_synthetic_native_call_v1(call) {
            Ok(entry) => entry,
            Err(status) => return CallResult::error(status),
        };
        let id = entry.native_id;
        if self.config.original_sha256 != entry.original_sha256 {
            return CallResult::error(NativeCallStatus::BuildMismatch);
        }
        if !self.enabled_fixture {
            return CallResult::error(NativeCallStatus::Unsupported);
        }
        let plan = match synthetic_plan(id, call) {
            Ok(plan) => plan,
            Err(status) => return CallResult::error(status),
        };
        let Ok(mut state) = self.state.lock() else {
            return CallResult::error(NativeCallStatus::Fault);
        };
        if state.closed { return CallResult::error(NativeCallStatus::BadState); }
        if !state.execution_ready { return CallResult::error(NativeCallStatus::NotReady); }

        if let Some((kind, placement)) = plan {
            if !model_ready(&state, call.arguments[0]) {
                return CallResult::error(NativeCallStatus::NotReady);
            }
            let outstanding = state.requests.values().filter(|r| !r.quiescent).count();
            if state.requests.len() >= self.config.max_requests
                || state.entities.len().saturating_add(outstanding) >= self.config.max_entities
            {
                return CallResult::error(NativeCallStatus::LimitExceeded);
            }
            let Some(model) = state.models.get_mut(&call.arguments[0]) else {
                return CallResult::error(NativeCallStatus::BadState);
            };
            if model.task_holds >= self.config.max_model_holds {
                return CallResult::error(NativeCallStatus::LimitExceeded);
            }
            let request_id = match issue(&NEXT_ISSUANCE) {
                Ok(id) => id,
                Err(status) => return CallResult::error(status),
            };
            model.task_holds += 1;
            let request = NativeRequestIdV1 {
                owner_generation: self.config.owner_generation,
                request_id,
                ..NativeRequestIdV1::default()
            };
            let deadline = state.now.saturating_add(u64::from(call.timeout_milliseconds));
            let outcomes = state.outcomes;
            state.requests.insert(request_id, AsyncRequest {
                call: *call,
                state: NativeRequestStateV1::Requested,
                status: NativeCallStatus::Ok,
                started: false,
                deadline,
                complete_at: 0,
                quiescent: false,
                entity: 0,
                kind,
                placement,
                outcomes,
            });
            return CallResult {
                status: NativeCallStatus::NotReady, started: false, request, returns: [0; 8],
            };
        }

        // Only a validated, ready synchronous handler reaches this point.
        state.stats.handler_starts = state.stats.handler_starts.saturating_add(1);
        let mut result = CallResult { started: true, ..CallResult::error(NativeCallStatus::Ok) };
        let key = call.arguments[0];
        result.status = match id {
            NativeId::RequestModel => {
                if let Some(model) = state.models.get_mut(&key) {
                    if model.holds >= self.config.max_model_holds {
                        NativeCallStatus::LimitExceeded
                    } else {
                        model.holds += 1;
                        NativeCallStatus::Ok
                    }
                } else if state.models.len() >= self.config.max_models {
                    NativeCallStatus::LimitExceeded
                } else {
                    let ready_at = state.now.saturating_add(u64::from(self.config.model_delay_milliseconds));
                    state.models.insert(key, ModelState { holds: 1, task_holds: 0, ready_at });
                    NativeCallStatus::Ok
                }
            }
            NativeId::HasModelLoaded => {
                result.returns[0] = u64::from(model_ready(&state, key));
                NativeCallStatus::Ok
            }
            NativeId::ReleaseModel => release_model(&mut state, key),
            NativeId::SetEntityPosition => {
                let placement = SyntheticPlacement::from_slots(&call.arguments[1..5])
                    .expect("schema was validated before handler admission");
                if !state.entities.contains_key(&key) {
                    NativeCallStatus::StaleRequest
                } else if state.outcomes.fail_placement {
                    NativeCallStatus::Fault
                } else {
                    state.entities.get_mut(&key).expect("checked entity").placement = placement;
                    state.stats.placement_calls = state.stats.placement_calls.saturating_add(1);
                    NativeCallStatus::Ok
                }
            }
            NativeId::DeleteEntity => {
                let status = delete_entity(&mut state, key);
                if status == NativeCallStatus::Ok {
                    state.stats.delete_calls = state.stats.delete_calls.saturating_add(1);
                }
                status
            }
            _ => NativeCallStatus::Unsupported,
        };
        result
    }

    /// A copied completion; a bad owner/issuance never selects a task object.
    pub fn poll(&self, request: &NativeRequestIdV1) -> NativeCompletionV1 {
        if let Err(status) = self.validate_request(request) {
            return failed_completion(request, status);
        }
        let Ok(mut state) = self.state.lock() else {
            return failed_completion(request, NativeCallStatus::Fault);
        };
        let now = state.now;
        let Some(work) = state.requests.get_mut(&request.request_id) else {
            return failed_completion(request, NativeCallStatus::StaleRequest);
        };
        expire(work, now);
        let completion = snapshot(request, work);
        if work.terminal() && !work.started && !work.quiescent {
            let model = work.call.arguments[0];
            work.quiescent = true;
            release_task_hold(&mut state, model);
        }
        completion
    }

    pub fn cancel(&self, request: &NativeRequestIdV1) -> NativeCompletionV1 {
        if let Err(status) = self.validate_request(request) {
            return failed_completion(request, status);
        }
        let Ok(mut state) = self.state.lock() else {
            return failed_completion(request, NativeCallStatus::Fault);
        };
        let now = state.now;
        let Some(work) = state.requests.get_mut(&request.request_id) else {
            return failed_completion(request, NativeCallStatus::StaleRequest);
        };
        expire(work, now);
        if !work.terminal() {
            work.state = NativeRequestStateV1::Cancelled;
            work.status = NativeCallStatus::Cancelled;
        }
        let completion = snapshot(request, work);
        if !work.started && !work.quiescent {
            let model = work.call.arguments[0];
            work.quiescent = true;
            release_task_hold(&mut state, model);
        }
        // Invocation attribution for this bridge (see `cancel_calls`):
        // the request validated and resolved above, whatever terminal
        // state the snapshot carries. Counted under the same lock hold,
        // so `stats()` never observes it without the cancel effects.
        state.stats.cancel_calls = state.stats.cancel_calls.saturating_add(1);
        completion
    }

    fn validate_request(&self, request: &NativeRequestIdV1) -> Result<(), NativeCallStatus> {
        if request.size != NATIVE_REQUEST_V1_SIZE || request.version != 1 {
            return Err(NativeCallStatus::BadVersion);
        }
        if request.owner_generation == 0 || request.request_id == 0
            || request.owner_generation != self.config.owner_generation
        {
            return Err(NativeCallStatus::StaleRequest);
        }
        if self.config.original_sha256 != GTA6_1_0_2_1_ORIGINAL_SHA256 {
            return Err(NativeCallStatus::BuildMismatch);
        }
        if !self.enabled_fixture { return Err(NativeCallStatus::Unsupported); }
        Ok(())
    }

    /// One authenticated *synthetic* execution phase. Zero duration is useful
    /// for beginning queued work without advancing the fixture's clock.
    pub fn advance(&self, elapsed: Duration) -> NativeCallStatus {
        if !self.enabled_fixture { return NativeCallStatus::Unsupported; }
        let Ok(millis) = u64::try_from(elapsed.as_millis()) else { return NativeCallStatus::Bounds; };
        let Ok(mut state) = self.state.lock() else { return NativeCallStatus::Fault; };
        let Some(now) = state.now.checked_add(millis) else { return NativeCallStatus::Bounds; };
        state.now = now;
        let ids: Vec<u64> = state.requests.keys().copied().collect();
        for id in ids {
            // Removing one entry allows its storage to stay owned while the
            // model/entity registries are updated, without aliases into either.
            let mut work = state.requests.remove(&id).expect("collected request");
            expire(&mut work, now);
            if !work.quiescent {
                if work.terminal() && !work.started {
                    work.quiescent = true;
                    release_task_hold(&mut state, work.call.arguments[0]);
                } else if !work.started {
                    if state.execution_ready {
                        work.started = true;
                        work.state = NativeRequestStateV1::Pending;
                        work.complete_at = now.saturating_add(u64::from(self.config.create_delay_milliseconds));
                        state.stats.handler_starts = state.stats.handler_starts.saturating_add(1);
                        state.stats.creator_starts = state.stats.creator_starts.saturating_add(1);
                    }
                } else if state.execution_ready && now >= work.complete_at {
                    complete_task(&mut state, &mut work, self.config.owner_generation);
                }
            }
            state.requests.insert(id, work);
        }
        retry_cleanup(&mut state);
        if state.closed { finish_closed_models(&mut state); }
        NativeCallStatus::Ok
    }

    /// Close admission promptly. In-flight completion and failed deletion keep
    /// ownership here; call advance and retry close until cleanup_complete.
    pub fn close_owner(&self) -> NativeCallStatus {
        let Ok(mut state) = self.state.lock() else { return NativeCallStatus::Fault; };
        state.closed = true;
        let ids: Vec<u64> = state.requests.keys().copied().collect();
        for id in ids {
            let mut work = state.requests.remove(&id).expect("collected request");
            if !work.terminal() {
                work.state = NativeRequestStateV1::Cancelled;
                work.status = NativeCallStatus::Cancelled;
            }
            if !work.started && !work.quiescent {
                work.quiescent = true;
                release_task_hold(&mut state, work.call.arguments[0]);
            }
            state.requests.insert(id, work);
        }
        let entities: Vec<u64> = state.entities.keys().copied().collect();
        for issuance in entities { state.cleanup.insert(issuance, ()); }
        retry_cleanup(&mut state);
        finish_closed_models(&mut state);
        if cleanup_complete(&state) { NativeCallStatus::Ok } else { NativeCallStatus::NotReady }
    }

    pub fn cleanup_complete(&self) -> bool {
        self.state.lock().map(|state| cleanup_complete(&state)).unwrap_or(false)
    }

    pub fn set_execution_ready(&self, ready: bool) -> NativeCallStatus {
        let Ok(mut state) = self.state.lock() else { return NativeCallStatus::Fault; };
        state.execution_ready = ready;
        NativeCallStatus::Ok
    }

    /// Future requests capture this plan. Delete retries use the current plan
    /// so a fixture can release a simulated cleanup fault and prove retention.
    pub fn set_outcomes(&self, outcomes: SyntheticOutcomes) -> NativeCallStatus {
        let Ok(mut state) = self.state.lock() else { return NativeCallStatus::Fault; };
        state.outcomes = outcomes;
        NativeCallStatus::Ok
    }

    /// Arm one synthetic callback corruption for the next matching emitted
    /// copy (see [`SyntheticCallbackFault`]). Callback path only: direct
    /// `call`/`poll`/`cancel` results and all native state are unaffected.
    /// Arming replaces any previously armed (unfired) fault.
    pub fn set_callback_fault(&self, fault: SyntheticCallbackFault) -> NativeCallStatus {
        let Ok(mut state) = self.state.lock() else { return NativeCallStatus::Fault; };
        state.callback_fault = Some(fault);
        NativeCallStatus::Ok
    }

    pub fn clear_callback_fault(&self) -> NativeCallStatus {
        let Ok(mut state) = self.state.lock() else { return NativeCallStatus::Fault; };
        state.callback_fault = None;
        NativeCallStatus::Ok
    }

    pub fn callback_fault(&self) -> Option<SyntheticCallbackFault> {
        self.state.lock().ok().and_then(|state| state.callback_fault)
    }

    pub fn callback_fault_injections(&self) -> u64 {
        self.state.lock().map(|state| state.callback_fault_injections).unwrap_or(0)
    }

    fn apply_call_callback_fault(
        &self, call: &mut NativeCallV1, receipt: &mut NativeRequestIdV1, status: &mut i32,
    ) {
        let Ok(mut state) = self.state.lock() else { return; };
        let Some(fault) = state.callback_fault else { return; };
        let issued = receipt.owner_generation != 0 && receipt.request_id != 0;
        let creator = call.native_id == NativeId::CreatePedFromModelAsync as u64
            || call.native_id == NativeId::CreatePedAsync as u64
            || call.native_id == NativeId::CreateVehicleAsync as u64
            || call.native_id == NativeId::CreateObjectAsync as u64;
        let accepted = *status == NativeCallStatus::NotReady as i32 && issued
            && call.flags == 0 && creator;
        if !accepted { return; }
        match fault {
            SyntheticCallbackFault::ReceiptWrongOwner => {
                receipt.owner_generation = 0;
            }
            SyntheticCallbackFault::AcceptedReceiptWrongStatus => {
                call.status = NativeCallStatus::Ok as i32;
                *status = NativeCallStatus::Ok as i32;
            }
            SyntheticCallbackFault::AcceptedReceiptStartedFlag => {
                call.flags = NATIVE_CALL_STARTED_FLAG_V1;
            }
            SyntheticCallbackFault::AcceptedReceiptChangedReturns => {
                for slot in call.returns.iter_mut() { *slot ^= CALLBACK_FAULT_RETURN_XOR_V1; }
            }
            _ => return,
        }
        state.callback_fault = None;
        state.callback_fault_injections = state.callback_fault_injections.saturating_add(1);
    }

    fn apply_completion_callback_fault(
        &self, output: &mut NativeCompletionV1, status: &mut i32,
    ) {
        let legit_state = output.state;
        let legit_request = output.request_id;
        let Ok(mut state) = self.state.lock() else { return; };
        let seen_pending = state.callback_seen_pending.contains(&legit_request);
        let mut applied = false;
        if let Some(fault) = state.callback_fault {
            match fault {
                SyntheticCallbackFault::CompletionWrongSize => {
                    output.size = NATIVE_COMPLETION_V1_SIZE + 1;
                    applied = true;
                }
                SyntheticCallbackFault::CompletionWrongVersion => {
                    output.version = NATIVE_COMPLETION_VERSION_V1 + 1;
                    applied = true;
                }
                SyntheticCallbackFault::CompletionWrongOwner => {
                    output.owner_generation = corrupt_callback_id(output.owner_generation);
                    applied = true;
                }
                SyntheticCallbackFault::CompletionWrongRequest => {
                    output.request_id = corrupt_callback_id(output.request_id);
                    applied = true;
                }
                SyntheticCallbackFault::CompletionStatusMismatch => {
                    if legit_state == NativeRequestStateV1::Requested as u32
                        || legit_state == NativeRequestStateV1::Pending as u32
                    {
                        output.status = NativeCallStatus::Fault as i32;
                        applied = true;
                    }
                }
                SyntheticCallbackFault::CompletionPendingRegression => {
                    if seen_pending && legit_state != NativeRequestStateV1::Requested as u32 {
                        output.state = NativeRequestStateV1::Requested as u32;
                        output.status = NativeCallStatus::Ok as i32;
                        output.flags = 0;
                        output.return_count = 0;
                        output.returns = [0; 8];
                        applied = true;
                    }
                }
                SyntheticCallbackFault::CompletionClearStarted => {
                    if (legit_state == NativeRequestStateV1::Pending as u32
                        || legit_state == NativeRequestStateV1::Ready as u32)
                        && output.flags == NATIVE_CALL_STARTED_FLAG_V1
                    {
                        output.flags = 0;
                        applied = true;
                    }
                }
                SyntheticCallbackFault::CompletionReadyNoEntity => {
                    if legit_state == NativeRequestStateV1::Ready as u32 && output.returns[0] != 0 {
                        output.returns[0] = 0;
                        applied = true;
                    }
                }
                SyntheticCallbackFault::CompletionHalfZeroEntity => {
                    if legit_state == NativeRequestStateV1::Ready as u32
                        && output.owner_generation != 0 && output.returns[0] != 0
                    {
                        output.owner_generation = 0;
                        applied = true;
                    }
                }
                SyntheticCallbackFault::CompletionReturnShape => {
                    if legit_state == NativeRequestStateV1::Ready as u32 && output.returns[0] != 0 {
                        output.returns[1] = 1;
                        applied = true;
                    }
                }
                _ => {}
            }
        }
        if applied {
            state.callback_fault = None;
            state.callback_fault_injections = state.callback_fault_injections.saturating_add(1);
            *status = completion_status(output);
        } else if legit_state == NativeRequestStateV1::Pending as u32 {
            state.callback_seen_pending.insert(legit_request);
        }
    }

    pub fn entity(&self, owner_generation: u64, issuance: u64) -> Option<SyntheticEntity> {
        if owner_generation != self.config.owner_generation { return None; }
        self.state.lock().ok()?.entities.get(&issuance).copied()
    }

    /// Every live host-registry entity owned by this bridge, ordered by
    /// issuance. Deleted or cleanup-removed issuances are absent. This is
    /// the observation counterpart to [`Self::entity`], which needs an
    /// already-known issuance.
    pub fn entities(&self) -> Option<Vec<SyntheticEntity>> {
        let state = self.state.lock().ok()?;
        Some(state.entities.values().copied().collect())
    }

    pub fn stats(&self) -> Option<NativeBridgeStats> {
        let state = self.state.lock().ok()?;
        Some(NativeBridgeStats {
            callback_fault_injections: state.callback_fault_injections,
            callback_fault_armed: state.callback_fault.is_some(),
            retained_requests: state.requests.len(),
            entities: state.entities.len(),
            model_holds: state.models.values().map(|model| u64::from(model.holds)).sum(),
            task_holds: state.models.values().map(|model| u64::from(model.task_holds)).sum(),
            closed: state.closed,
            quiescent: state.requests.values().all(|work| work.quiescent) && state.cleanup.is_empty(),
            ..state.stats
        })
    }
}

struct CallResult {
    status: NativeCallStatus,
    started: bool,
    request: NativeRequestIdV1,
    returns: [u64; 8],
}

impl CallResult {
    fn error(status: NativeCallStatus) -> Self {
        Self { status, started: false, request: NativeRequestIdV1::default(), returns: [0; 8] }
    }
}

// The catalog has already checked every scalar slot. This step reconstructs
// only host-owned fixture data; it supplies no title descriptor or pointer.
fn synthetic_plan(id: NativeId, call: &NativeCallV1)
    -> Result<Option<(SyntheticEntityKind, SyntheticPlacement)>, NativeCallStatus>
{
    let kind = match id {
        NativeId::CreatePedFromModelAsync | NativeId::CreatePedAsync => Some(SyntheticEntityKind::Ped),
        NativeId::CreateVehicleAsync => Some(SyntheticEntityKind::Vehicle),
        NativeId::CreateObjectAsync => Some(SyntheticEntityKind::Object),
        _ => None,
    };
    if let Some(kind) = kind {
        let placement = SyntheticPlacement::from_slots(&call.arguments[1..5])?;
        return Ok(Some((kind, placement)));
    }
    match id {
        NativeId::RequestModel | NativeId::HasModelLoaded | NativeId::ReleaseModel
            | NativeId::SetEntityPosition | NativeId::DeleteEntity => Ok(None),
        _ => Err(NativeCallStatus::Unsupported),
    }
}

fn model_ready(state: &BridgeState, key: u64) -> bool {
    state.models.get(&key).is_some_and(|model| {
        (model.holds > 0 || model.task_holds > 0) && state.now >= model.ready_at
    })
}

fn release_model(state: &mut BridgeState, key: u64) -> NativeCallStatus {
    let Some(model) = state.models.get_mut(&key) else { return NativeCallStatus::BadState; };
    if model.holds == 0 { return NativeCallStatus::BadState; }
    model.holds -= 1;
    if model.holds == 0 && model.task_holds == 0 { state.models.remove(&key); }
    NativeCallStatus::Ok
}

fn release_task_hold(state: &mut BridgeState, key: u64) {
    if let Some(model) = state.models.get_mut(&key) {
        debug_assert!(model.task_holds > 0);
        model.task_holds = model.task_holds.saturating_sub(1);
        if model.holds == 0 && model.task_holds == 0 { state.models.remove(&key); }
    }
}

fn expire(work: &mut AsyncRequest, now: u64) {
    if !work.terminal() && now >= work.deadline {
        work.state = NativeRequestStateV1::TimedOut;
        work.status = NativeCallStatus::TimedOut;
    }
}

fn delete_entity(state: &mut BridgeState, issuance: u64) -> NativeCallStatus {
    if !state.entities.contains_key(&issuance) { return NativeCallStatus::StaleRequest; }
    if state.outcomes.fail_delete {
        state.cleanup.insert(issuance, ());
        state.stats.cleanup_failures = state.stats.cleanup_failures.saturating_add(1);
        return NativeCallStatus::Fault;
    }
    state.entities.remove(&issuance);
    state.cleanup.remove(&issuance);
    state.stats.deleted_entities = state.stats.deleted_entities.saturating_add(1);
    NativeCallStatus::Ok
}

fn complete_task(state: &mut BridgeState, work: &mut AsyncRequest, owner: u64) {
    state.stats.task_completions = state.stats.task_completions.saturating_add(1);
    let mut outcome = NativeCallStatus::Ok;
    let mut entity = 0;
    if work.outcomes.fail_create {
        outcome = NativeCallStatus::Fault;
    } else {
        match issue(&NEXT_ISSUANCE) {
            Ok(issuance) => {
                entity = issuance;
                state.entities.insert(issuance, SyntheticEntity {
                    owner_generation: owner, issuance, kind: work.kind,
                    model_key: work.call.arguments[0], placement: work.placement,
                });
                state.stats.created_entities = state.stats.created_entities.saturating_add(1);
                if work.outcomes.fail_placement { outcome = NativeCallStatus::Fault; }
            }
            Err(status) => outcome = status,
        }
    }
    if entity != 0 && (work.terminal() || outcome != NativeCallStatus::Ok || state.closed) {
        state.cleanup.insert(entity, ());
        // A failed deletion remains in the registry; no caller result escapes.
        let _ = delete_entity(state, entity);
        entity = 0;
    }
    if !work.terminal() {
        work.status = outcome;
        work.state = if outcome == NativeCallStatus::Ok {
            NativeRequestStateV1::Ready
        } else {
            NativeRequestStateV1::Failed
        };
        work.entity = entity;
    }
    work.quiescent = true;
    release_task_hold(state, work.call.arguments[0]);
}

fn retry_cleanup(state: &mut BridgeState) {
    let issuances: Vec<u64> = state.cleanup.keys().copied().collect();
    for issuance in issuances {
        if !state.entities.contains_key(&issuance) { state.cleanup.remove(&issuance); }
        else { let _ = delete_entity(state, issuance); }
    }
}

fn finish_closed_models(state: &mut BridgeState) {
    for model in state.models.values_mut() { model.holds = 0; }
    state.models.retain(|_, model| model.task_holds > 0);
}

fn cleanup_complete(state: &BridgeState) -> bool {
    state.closed && state.requests.values().all(|work| work.quiescent)
        && state.cleanup.is_empty() && state.entities.is_empty() && state.models.is_empty()
}

fn snapshot(request: &NativeRequestIdV1, work: &AsyncRequest) -> NativeCompletionV1 {
    let mut result = NativeCompletionV1 {
        owner_generation: request.owner_generation,
        request_id: request.request_id,
        state: work.state as u32,
        status: work.status as i32,
        flags: if work.started { NATIVE_CALL_STARTED_FLAG_V1 } else { 0 },
        ..NativeCompletionV1::default()
    };
    if work.state == NativeRequestStateV1::Ready && work.status == NativeCallStatus::Ok {
        result.return_count = 1;
        result.returns[0] = work.entity;
    }
    result
}

fn failed_completion(request: &NativeRequestIdV1, status: NativeCallStatus) -> NativeCompletionV1 {
    NativeCompletionV1 {
        owner_generation: request.owner_generation,
        request_id: request.request_id,
        state: NativeRequestStateV1::Failed as u32,
        status: status as i32,
        ..NativeCompletionV1::default()
    }
}

fn completion_status(completion: &NativeCompletionV1) -> i32 {
    if completion.state == NativeRequestStateV1::Requested as u32
        || completion.state == NativeRequestStateV1::Pending as u32
    { NativeCallStatus::NotReady as i32 } else { completion.status }
}

fn disjoint(a: usize, a_size: usize, b: usize, b_size: usize) -> bool {
    match (a.checked_add(a_size), b.checked_add(b_size)) {
        (Some(a_end), Some(b_end)) => a_end <= b || b_end <= a,
        _ => false,
    }
}

/// Only the eight-byte header is read before exact size/version validation.
/// Callers own readable/writable record storage and must not alias the bridge.
unsafe fn record_header(ptr: *const u8, size: u32, version: u32) -> Result<(), NativeCallStatus> {
    if ptr.is_null() { return Err(NativeCallStatus::InvalidArgument); }
    let got_size = unsafe { ptr.cast::<u32>().read_unaligned() };
    let got_version = unsafe { ptr.add(4).cast::<u32>().read_unaligned() };
    if got_size != size || got_version != version { return Err(NativeCallStatus::BadVersion); }
    Ok(())
}

/// # Safety
/// Context must be a live, stable NativeBridge. Both initialized record buffers
/// must be accessible, exclusive for writes, and disjoint from each other and
/// the bridge. No record or payload buffer is retained after this callback.
pub unsafe extern "system" fn call_native_v1(
    ctx: *mut c_void, call: *mut NativeCallV1, request: *mut NativeRequestIdV1,
) -> i32 {
    if ctx.is_null() { return NativeCallStatus::InvalidArgument as i32; }
    if let Err(status) = unsafe { record_header(call.cast(), NATIVE_CALL_V1_SIZE, 1) } {
        return status as i32;
    }
    if let Err(status) = unsafe { record_header(request.cast(), NATIVE_REQUEST_V1_SIZE, 1) } {
        return status as i32;
    }
    if !disjoint(call as usize, NATIVE_CALL_V1_SIZE as usize, request as usize, NATIVE_REQUEST_V1_SIZE as usize) {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let mut copied = unsafe { call.read_unaligned() };
    let bridge = unsafe { &*ctx.cast::<NativeBridge>() };
    let result = catch_unwind(AssertUnwindSafe(|| bridge.call(&mut copied)));
    match result {
        Ok((status, receipt)) => {
            let mut status = status as i32;
            let mut receipt = receipt;
            bridge.apply_call_callback_fault(&mut copied, &mut receipt, &mut status);
            unsafe { call.write_unaligned(copied); request.write_unaligned(receipt); }
            status
        }
        Err(_) => {
            copied.status = NativeCallStatus::Fault as i32;
            copied.flags = NATIVE_CALL_STARTED_FLAG_V1;
            unsafe { call.write_unaligned(copied); request.write_unaligned(NativeRequestIdV1::default()); }
            NativeCallStatus::Fault as i32
        }
    }
}

/// # Safety
/// Same record/context lifetime and disjointness requirements as call_native_v1.
pub unsafe extern "system" fn poll_native_v1(
    ctx: *mut c_void, request: *const NativeRequestIdV1, completion: *mut NativeCompletionV1,
) -> i32 {
    unsafe { completion_boundary(ctx, request, completion, false) }
}

/// # Safety
/// Same record/context lifetime and disjointness requirements as call_native_v1.
pub unsafe extern "system" fn cancel_native_v1(
    ctx: *mut c_void, request: *const NativeRequestIdV1, completion: *mut NativeCompletionV1,
) -> i32 {
    unsafe { completion_boundary(ctx, request, completion, true) }
}

unsafe fn completion_boundary(
    ctx: *mut c_void, request: *const NativeRequestIdV1, completion: *mut NativeCompletionV1, cancel: bool,
) -> i32 {
    if ctx.is_null() { return NativeCallStatus::InvalidArgument as i32; }
    if let Err(status) = unsafe { record_header(request.cast(), NATIVE_REQUEST_V1_SIZE, 1) } {
        return status as i32;
    }
    if let Err(status) = unsafe { record_header(completion.cast(), NATIVE_COMPLETION_V1_SIZE, 1) } {
        return status as i32;
    }
    if !disjoint(request as usize, NATIVE_REQUEST_V1_SIZE as usize, completion as usize, NATIVE_COMPLETION_V1_SIZE as usize) {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let copied_request = unsafe { request.read_unaligned() };
    let input = unsafe { completion.read_unaligned() };
    let bridge = unsafe { &*ctx.cast::<NativeBridge>() };
    let result = catch_unwind(AssertUnwindSafe(|| {
        if cancel { bridge.cancel(&copied_request) } else { bridge.poll(&copied_request) }
    }));
    let mut output = result.unwrap_or_else(|_| {
        let mut failed = failed_completion(&copied_request, NativeCallStatus::Fault);
        failed.flags = NATIVE_CALL_STARTED_FLAG_V1;
        failed
    });
    let mut status = completion_status(&output);
    if status != NativeCallStatus::Ok as i32 { output.returns = input.returns; }
    bridge.apply_completion_callback_fault(&mut output, &mut status);
    unsafe { completion.write_unaligned(output); }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_plugin_abi::managed_native::{native_catalog_entry_v1, NATIVE_CATALOG_V1,
        NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1};

    fn fixture() -> NativeBridge { NativeBridge::synthetic(SyntheticNativeConfig::default()).unwrap() }

    fn call(id: NativeId) -> NativeCallV1 {
        let signature = native_catalog_entry_v1(id as u64).unwrap();
        NativeCallV1 {
            native_id: id as u64, argument_count: signature.argument_count,
            return_count: signature.return_count, timeout_milliseconds: 100,
            arguments: { let mut slots = [0; 32]; slots[0] = 42; slots },
            returns: [0xa5; 8], ..NativeCallV1::default()
        }
    }

    fn load(bridge: &NativeBridge) {
        assert_eq!(bridge.call(&mut call(NativeId::RequestModel)).0, NativeCallStatus::Ok);
        assert_eq!(bridge.advance(Duration::from_millis(1)), NativeCallStatus::Ok);
    }

    fn spawn(bridge: &NativeBridge, id: NativeId) -> NativeRequestIdV1 {
        let (status, request) = bridge.call(&mut call(id));
        assert_eq!(status, NativeCallStatus::NotReady);
        assert_ne!(request.request_id, 0);
        request
    }

    fn complete(bridge: &NativeBridge, request: &NativeRequestIdV1) -> NativeCompletionV1 {
        assert_eq!(bridge.advance(Duration::ZERO), NativeCallStatus::Ok);
        assert_eq!(bridge.advance(Duration::from_millis(1)), NativeCallStatus::Ok);
        bridge.poll(request)
    }

    fn callback_ctx(bridge: &NativeBridge) -> *mut c_void {
        (bridge as *const NativeBridge).cast_mut().cast()
    }

    fn callback_call(
        bridge: &NativeBridge, id: NativeId,
    ) -> (i32, NativeCallV1, NativeRequestIdV1) {
        let mut record = call(id);
        let mut receipt = NativeRequestIdV1::default();
        let status = unsafe { call_native_v1(callback_ctx(bridge), &mut record, &mut receipt) };
        (status, record, receipt)
    }

    fn callback_observe(
        bridge: &NativeBridge, request: &NativeRequestIdV1, cancel: bool,
    ) -> (i32, NativeCompletionV1) {
        let mut completion = NativeCompletionV1 { returns: [0xfeed; 8], ..NativeCompletionV1::default() };
        let ctx = callback_ctx(bridge);
        let status = unsafe {
            if cancel { cancel_native_v1(ctx, request, &mut completion) }
            else { poll_native_v1(ctx, request, &mut completion) }
        };
        (status, completion)
    }

    #[test]
    fn rejects_headers_counts_schemas_and_preserves_canaries() {
        let bridge = fixture();
        let mut record = call(NativeId::CreateVehicleAsync);
        record.size = 8;
        let before = record;
        assert_eq!(bridge.call(&mut record).0, NativeCallStatus::BadVersion);
        assert_eq!(record, before);
        for (args, rets, expected) in [(33, 1, NativeCallStatus::Bounds), (14, 9, NativeCallStatus::Bounds),
            (13, 1, NativeCallStatus::BadSignature), (14, 0, NativeCallStatus::BadSignature)]
        {
            let mut record = call(NativeId::CreateVehicleAsync);
            record.argument_count = args; record.return_count = rets;
            assert_eq!(bridge.call(&mut record).0, expected);
            assert_eq!(record.returns, [0xa5; 8]); assert_eq!(record.flags, 0);
        }
        for bad in [f32::NAN.to_bits() as u64, f32::INFINITY.to_bits() as u64, 1u64 << 32] {
            let mut record = call(NativeId::CreateVehicleAsync); record.arguments[1] = bad;
            assert_eq!(bridge.call(&mut record).0, NativeCallStatus::InvalidArgument);
            assert_eq!(record.returns, [0xa5; 8]);
        }
        let mut record = call(NativeId::RequestModel); record.arguments[31] = 1;
        assert_eq!(bridge.call(&mut record).0, NativeCallStatus::InvalidArgument);
        assert_eq!(bridge.stats().unwrap().handler_starts, 0);
    }

    #[test]
    fn exact_sha_and_explicit_fixture_are_separate_gates() {
        let disabled = NativeBridge::disabled(GTA6_1_0_2_1_ORIGINAL_SHA256, 1);
        assert_eq!(disabled.call(&mut call(NativeId::RequestModel)).0, NativeCallStatus::Unsupported);
        let wrong = NativeBridge::synthetic(SyntheticNativeConfig {
            original_sha256: [0x53; 32], ..SyntheticNativeConfig::default()
        }).unwrap();
        assert_eq!(wrong.call(&mut call(NativeId::RequestModel)).0, NativeCallStatus::BuildMismatch);
        assert_eq!(wrong.stats().unwrap().handler_starts, 0);
    }

    #[test]
    fn catalog_drives_all_existing_copied_operations_and_production_rejections() {
        assert_eq!(NATIVE_CATALOG_V1.len(), 9);
        let disabled = NativeBridge::disabled(GTA6_1_0_2_1_ORIGINAL_SHA256, 1);
        let wrong = NativeBridge::synthetic(SyntheticNativeConfig {
            original_sha256: [0x53; 32], ..SyntheticNativeConfig::default()
        }).unwrap();
        for (index, entry) in NATIVE_CATALOG_V1.iter().enumerate() {
            assert_eq!(entry.native_id as usize, index + 1);
            assert!(!entry.production_enabled());
            assert!(entry.name.is_some());
            for (bridge, expected) in [(&disabled, NativeCallStatus::Unsupported),
                (&wrong, NativeCallStatus::BuildMismatch)]
            {
                let mut record = call(entry.native_id);
                let input = record;
                let (status, receipt) = bridge.call(&mut record);
                assert_eq!(status, expected, "{:?}", entry.native_id);
                assert_eq!(receipt, NativeRequestIdV1::default());
                assert_eq!(record.flags, 0);
                assert_eq!(record.arguments, input.arguments);
                assert_eq!(record.returns, input.returns);
            }
        }
        assert_eq!(disabled.stats().unwrap().handler_starts, 0);
        assert_eq!(wrong.stats().unwrap().handler_starts, 0);
    }

    #[test]
    fn unknown_ids_and_host_private_offsets_never_select_a_copied_handler() {
        use sentinel_plugin_abi::managed_native::GTA6_1_0_2_1_READONLY_CANDIDATES_V1;
        let bridge = fixture();
        let ids = [0, 10, u64::MAX].into_iter().chain(
            GTA6_1_0_2_1_READONLY_CANDIDATES_V1.iter().map(|row| u64::from(row.candidate_offset))
        );
        for native_id in ids {
            let mut record = call(NativeId::HasModelLoaded);
            record.native_id = native_id;
            let input = record;
            let (status, receipt) = bridge.call(&mut record);
            assert_eq!(status, NativeCallStatus::NotFound, "ID {native_id:#x}");
            assert_eq!(receipt, NativeRequestIdV1::default());
            assert_eq!(record.flags, 0);
            assert_eq!(record.arguments, input.arguments);
            assert_eq!(record.returns, input.returns);
        }
        assert_eq!(bridge.stats().unwrap().handler_starts, 0);
        assert_eq!(bridge.stats().unwrap().retained_requests, 0);
    }

    #[test]
    fn catalog_scalar_checks_reject_before_handler_entry_and_preserve_records() {
        let bridge = fixture();
        for entry in &NATIVE_CATALOG_V1 {
            let mut zero_key = call(entry.native_id);
            zero_key.arguments[0] = 0;
            let mut wrong_signature = call(entry.native_id);
            wrong_signature.argument_count += 1;
            for (mut record, expected) in [(zero_key, NativeCallStatus::InvalidArgument),
                (wrong_signature, NativeCallStatus::BadSignature)]
            {
                let input = record;
                assert_eq!(bridge.call(&mut record).0, expected);
                assert_eq!(record.flags, 0);
                assert_eq!(record.arguments, input.arguments);
                assert_eq!(record.returns, input.returns);
            }
        }
        for deadline in [0, NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1 + 1] {
            let mut record = call(NativeId::RequestModel);
            record.timeout_milliseconds = deadline;
            assert_eq!(bridge.call(&mut record).0, NativeCallStatus::InvalidArgument);
            assert_eq!(record.flags, 0);
            assert_eq!(record.returns, [0xa5; 8]);
        }
        let mut boolean = call(NativeId::RequestModel);
        boolean.arguments[1] = 2;
        assert_eq!(bridge.call(&mut boolean).0, NativeCallStatus::InvalidArgument);
        let mut padding = call(NativeId::CreatePedAsync);
        padding.arguments[5] = 1;
        assert_eq!(bridge.call(&mut padding).0, NativeCallStatus::InvalidArgument);
        assert_eq!(bridge.stats().unwrap().handler_starts, 0);
    }

    #[test]
    fn production_controls_and_other_threads_cannot_enable_copied_execution() {
        let bridge = std::sync::Arc::new(NativeBridge::disabled(GTA6_1_0_2_1_ORIGINAL_SHA256, 1));
        assert_eq!(bridge.set_execution_ready(true), NativeCallStatus::Ok);
        assert_eq!(bridge.set_outcomes(SyntheticOutcomes::default()), NativeCallStatus::Ok);
        assert_eq!(bridge.advance(Duration::ZERO), NativeCallStatus::Unsupported);
        let other = bridge.clone();
        let (status, record, receipt) = std::thread::spawn(move || {
            let mut record = call(NativeId::HasModelLoaded);
            let (status, receipt) = other.call(&mut record);
            (status, record, receipt)
        }).join().unwrap();
        assert_eq!(status, NativeCallStatus::Unsupported);
        assert_eq!(record.flags, 0);
        assert_eq!(record.returns, [0xa5; 8]);
        assert_eq!(receipt, NativeRequestIdV1::default());
        assert_eq!(bridge.stats().unwrap().handler_starts, 0);
        assert_eq!(bridge.stats().unwrap().retained_requests, 0);
    }

    #[test]
    fn queued_expiry_and_close_never_start_late_fixture_work() {
        let bridge = fixture(); load(&bridge);
        let mut record = call(NativeId::CreateVehicleAsync);
        record.timeout_milliseconds = 1;
        let (_, timed_out) = bridge.call(&mut record);
        assert_eq!(bridge.advance(Duration::from_millis(1)), NativeCallStatus::Ok);
        let expired = bridge.poll(&timed_out);
        assert_eq!(expired.state, NativeRequestStateV1::TimedOut as u32);
        assert_eq!(expired.flags, 0);
        let cancelled = spawn(&bridge, NativeId::CreateObjectAsync);
        assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
        assert!(bridge.cleanup_complete());
        assert_eq!(bridge.set_execution_ready(true), NativeCallStatus::Ok);
        assert_eq!(bridge.advance(Duration::from_millis(60000)), NativeCallStatus::Ok);
        assert_eq!(bridge.poll(&timed_out), expired);
        assert_eq!(bridge.poll(&cancelled).state, NativeRequestStateV1::Cancelled as u32);
        assert_eq!(bridge.poll(&cancelled).flags, 0);
        let mut rejected = call(NativeId::RequestModel);
        assert_eq!(bridge.call(&mut rejected).0, NativeCallStatus::BadState);
        assert_eq!(rejected.flags, 0);
        assert_eq!(rejected.returns, [0xa5; 8]);
        let stats = bridge.stats().unwrap();
        assert_eq!(stats.creator_starts, 0);
        assert_eq!(stats.created_entities, 0);
        assert_eq!(stats.task_holds, 0);
        assert!(bridge.cleanup_complete());
    }

    #[test]
    fn models_are_held_until_pending_work_quiesces() {
        let bridge = fixture(); load(&bridge);
        let request = spawn(&bridge, NativeId::CreatePedFromModelAsync);
        assert_eq!(bridge.call(&mut call(NativeId::ReleaseModel)).0, NativeCallStatus::Ok);
        let mut ready = call(NativeId::HasModelLoaded);
        assert_eq!(bridge.call(&mut ready).0, NativeCallStatus::Ok); assert_eq!(ready.returns[0], 1);
        assert_eq!(complete(&bridge, &request).state, NativeRequestStateV1::Ready as u32);
        let mut ready = call(NativeId::HasModelLoaded); bridge.call(&mut ready);
        assert_eq!(ready.returns, [0; 8]);
        assert_eq!(bridge.call(&mut call(NativeId::ReleaseModel)).0, NativeCallStatus::BadState);
    }

    #[test]
    fn creators_copy_placement_and_publish_only_completed_registry_issuance() {
        for id in [NativeId::CreatePedFromModelAsync, NativeId::CreatePedAsync,
            NativeId::CreateVehicleAsync, NativeId::CreateObjectAsync]
        {
            let bridge = fixture(); load(&bridge);
            let mut record = call(id); record.arguments[1] = 12.5f32.to_bits() as u64;
            let (status, request) = bridge.call(&mut record);
            assert_eq!(status, NativeCallStatus::NotReady); assert_eq!(record.returns, [0xa5; 8]);
            record.arguments[1] = 99f32.to_bits() as u64;
            assert_eq!(bridge.poll(&request).state, NativeRequestStateV1::Requested as u32);
            let done = complete(&bridge, &request);
            assert_eq!(done.status, 0); assert_eq!(done.return_count, 1);
            assert!(done.returns[1..].iter().all(|&slot| slot == 0));
            let entity = bridge.entity(request.owner_generation, done.returns[0]).unwrap();
            assert_eq!(entity.placement.x, 12.5);
            assert_eq!(bridge.poll(&request), done);
        }
    }

    #[test]
    fn cancel_before_start_prevents_effect_and_after_start_retains_cleanup() {
        let bridge = fixture(); load(&bridge);
        let before = spawn(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(bridge.stats().unwrap().cancel_calls, 0);
        assert_eq!(bridge.cancel(&before).flags, 0);
        assert_eq!(bridge.stats().unwrap().cancel_calls, 1);
        bridge.advance(Duration::from_millis(1));
        assert_eq!(bridge.stats().unwrap().created_entities, 0);
        let after = spawn(&bridge, NativeId::CreateVehicleAsync);
        bridge.advance(Duration::ZERO);
        let cancelled = bridge.cancel(&after);
        assert_eq!(cancelled.state, NativeRequestStateV1::Cancelled as u32); assert_eq!(cancelled.flags, 1);
        assert!(!bridge.stats().unwrap().quiescent);
        bridge.advance(Duration::from_millis(1));
        assert_eq!(bridge.poll(&after), cancelled);
        let stats = bridge.stats().unwrap();
        assert_eq!(stats.cancel_calls, 2);
        assert_eq!(stats.created_entities, 1); assert_eq!(stats.deleted_entities, 1);
        assert_eq!(stats.entities, 0); assert!(stats.quiescent);
    }

    #[test]
    fn timeout_at_deadline_wins_without_poll_extending_it() {
        let bridge = fixture(); load(&bridge);
        let mut record = call(NativeId::CreateObjectAsync); record.timeout_milliseconds = 1;
        let (_, request) = bridge.call(&mut record);
        bridge.advance(Duration::ZERO);
        for _ in 0..3 { assert_eq!(bridge.poll(&request).state, NativeRequestStateV1::Pending as u32); }
        bridge.advance(Duration::from_millis(1));
        let result = bridge.poll(&request);
        assert_eq!(result.state, NativeRequestStateV1::TimedOut as u32);
        assert_eq!(result.status, NativeCallStatus::TimedOut as i32); assert_eq!(result.flags, 1);
        assert_eq!(result.return_count, 0); assert_eq!(bridge.stats().unwrap().entities, 0);
        // Synthetic expiry alone is not a native Cancel invocation.
        assert_eq!(bridge.stats().unwrap().cancel_calls, 0);
    }

    #[test]
    fn cancel_calls_attribute_invocations_per_bridge_not_transitions() {
        let first = fixture(); load(&first);
        let second = fixture(); load(&second);
        let ready = spawn(&first, NativeId::CreateVehicleAsync);
        assert_eq!(complete(&first, &ready).state, NativeRequestStateV1::Ready as u32);
        assert_eq!(first.stats().unwrap().cancel_calls, 0);
        // Invocations on already-terminal work count, without changing it.
        assert_eq!(first.cancel(&ready).state, NativeRequestStateV1::Ready as u32);
        first.cancel(&ready);
        assert_eq!(first.stats().unwrap().cancel_calls, 2);
        // A foreign receipt is rejected before lookup on the other bridge.
        assert_eq!(second.cancel(&ready).status, NativeCallStatus::StaleRequest as i32);
        assert_eq!(second.stats().unwrap().cancel_calls, 0);
        assert_eq!(first.stats().unwrap().cancel_calls, 2);
        // Internal close cancellation is not a cancel invocation.
        let pending = spawn(&first, NativeId::CreateObjectAsync);
        assert_eq!(first.close_owner(), NativeCallStatus::Ok);
        assert!(first.cleanup_complete());
        assert_eq!(first.poll(&pending).state, NativeRequestStateV1::Cancelled as u32);
        assert_eq!(first.stats().unwrap().cancel_calls, 2);

        // A cancel arriving after synthetic expiry still attributes the
        // invocation, even though the snapshot stays `TimedOut`.
        let third = fixture(); load(&third);
        let mut record = call(NativeId::CreateObjectAsync); record.timeout_milliseconds = 1;
        let (_, timed_out) = third.call(&mut record);
        third.advance(Duration::from_millis(1));
        assert_eq!(third.stats().unwrap().cancel_calls, 0);
        let after_expiry = third.cancel(&timed_out);
        assert_eq!(after_expiry.state, NativeRequestStateV1::TimedOut as u32);
        assert_eq!(after_expiry.status, NativeCallStatus::TimedOut as i32);
        assert_eq!(third.stats().unwrap().cancel_calls, 1);
    }

    #[test]
    fn foreign_receipts_and_foreign_entities_never_resolve() {
        let first = fixture(); let second = fixture(); load(&first); load(&second);
        let request = spawn(&first, NativeId::CreatePedAsync);
        assert_eq!(second.poll(&request).status, NativeCallStatus::StaleRequest as i32);
        let done = complete(&first, &request);
        let mut delete = call(NativeId::DeleteEntity); delete.arguments[0] = done.returns[0];
        assert_eq!(second.call(&mut delete).0, NativeCallStatus::StaleRequest);
        assert!(first.entity(request.owner_generation, done.returns[0]).is_some());
    }

    #[test]
    fn placement_delete_and_cleanup_faults_keep_ownership() {
        let bridge = fixture(); load(&bridge);
        let request = spawn(&bridge, NativeId::CreateVehicleAsync);
        let entity = complete(&bridge, &request).returns[0];
        let mut place = call(NativeId::SetEntityPosition); place.arguments[0] = entity;
        place.arguments[1] = 25f32.to_bits() as u64;
        assert_eq!(bridge.call(&mut place).0, NativeCallStatus::Ok);
        assert_eq!(bridge.entity(request.owner_generation, entity).unwrap().placement.x, 25.0);
        bridge.set_outcomes(SyntheticOutcomes { fail_delete: true, ..SyntheticOutcomes::default() });
        assert_eq!(bridge.close_owner(), NativeCallStatus::NotReady);
        assert!(!bridge.cleanup_complete()); assert!(bridge.entity(request.owner_generation, entity).is_some());
        bridge.set_outcomes(SyntheticOutcomes::default());
        assert_eq!(bridge.close_owner(), NativeCallStatus::Ok); assert!(bridge.cleanup_complete());
        assert!(bridge.entity(request.owner_generation, entity).is_none());
        assert_eq!(bridge.poll(&request).state, NativeRequestStateV1::Ready as u32);
    }

    #[test]
    fn ffi_header_failures_write_nothing_and_pending_preserves_returns() {
        let bridge = fixture(); load(&bridge);
        let ctx = (&bridge as *const NativeBridge).cast_mut().cast();
        let mut short = [8u32, 1];
        let mut receipt = NativeRequestIdV1::default();
        assert_eq!(unsafe { call_native_v1(ctx, short.as_mut_ptr().cast(), &mut receipt) }, NativeCallStatus::BadVersion as i32);
        assert_eq!(short, [8, 1]);
        let mut record = call(NativeId::CreatePedAsync);
        assert_eq!(unsafe { call_native_v1(ctx, &mut record, &mut receipt) }, NativeCallStatus::NotReady as i32);
        let mut completion = NativeCompletionV1 { returns: [0xfeed; 8], ..NativeCompletionV1::default() };
        assert_eq!(unsafe { poll_native_v1(ctx, &receipt, &mut completion) }, NativeCallStatus::NotReady as i32);
        assert_eq!(completion.returns, [0xfeed; 8]); assert_eq!(completion.return_count, 0);
        complete(&bridge, &receipt);
        assert_eq!(unsafe { poll_native_v1(ctx, &receipt, &mut completion) }, 0);
        assert_ne!(completion.returns[0], 0); assert_eq!(completion.returns[1..], [0; 7]);
    }

    #[test]
    fn creator_placement_and_explicit_delete_counters_and_entity_list() {
        let bridge = fixture();
        let after_load = bridge.stats().unwrap();
        assert_eq!((after_load.creator_starts, after_load.placement_calls, after_load.delete_calls), (0, 0, 0));
        load(&bridge);
        let loaded = bridge.stats().unwrap();
        assert_eq!(loaded.handler_starts, 1);
        assert_eq!((loaded.creator_starts, loaded.placement_calls, loaded.delete_calls), (0, 0, 0));
        assert!(bridge.entities().unwrap().is_empty());
        let mut record = call(NativeId::CreateVehicleAsync);
        record.arguments[1] = 12.5f32.to_bits() as u64;
        let (_, receipt) = bridge.call(&mut record);
        let accepted = bridge.stats().unwrap();
        assert_eq!(accepted.retained_requests, 1);
        assert_eq!(accepted.creator_starts, 0);
        bridge.advance(Duration::ZERO);
        let started = bridge.stats().unwrap();
        assert_eq!(started.creator_starts, 1);
        assert_eq!((started.task_completions, started.created_entities), (0, 0));
        bridge.advance(Duration::ZERO);
        assert_eq!(bridge.stats().unwrap().creator_starts, 1);
        bridge.advance(Duration::from_millis(1));
        let done = bridge.poll(&receipt);
        assert_eq!(done.state, NativeRequestStateV1::Ready as u32);
        let finished = bridge.stats().unwrap();
        assert_eq!((finished.creator_starts, finished.task_completions, finished.created_entities), (1, 1, 1));
        assert_eq!(finished.entities, 1);
        let live = bridge.entities().unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].issuance, done.returns[0]);
        assert_eq!(live[0].owner_generation, receipt.owner_generation);
        assert_eq!(live[0].kind, SyntheticEntityKind::Vehicle);
        assert_eq!(live[0].model_key, 42);
        assert_eq!(live[0].placement.x, 12.5);
        let mut place = call(NativeId::SetEntityPosition);
        place.arguments[0] = done.returns[0];
        place.arguments[1] = 25f32.to_bits() as u64;
        assert_eq!(bridge.call(&mut place).0, NativeCallStatus::Ok);
        assert_eq!(bridge.stats().unwrap().placement_calls, 1);
        assert_eq!(bridge.entities().unwrap()[0].placement.x, 25.0);
        bridge.set_outcomes(SyntheticOutcomes { fail_placement: true, ..SyntheticOutcomes::default() });
        place.flags = 0; place.status = 0;
        assert_eq!(bridge.call(&mut place).0, NativeCallStatus::Fault);
        assert_eq!(bridge.stats().unwrap().placement_calls, 1);
        assert_eq!(bridge.entities().unwrap()[0].placement.x, 25.0);
        bridge.set_outcomes(SyntheticOutcomes { fail_delete: true, ..SyntheticOutcomes::default() });
        let mut delete = call(NativeId::DeleteEntity);
        delete.arguments[0] = done.returns[0];
        assert_eq!(bridge.call(&mut delete).0, NativeCallStatus::Fault);
        assert_eq!(bridge.stats().unwrap().delete_calls, 0);
        assert_eq!(bridge.entities().unwrap().len(), 1);
        bridge.set_outcomes(SyntheticOutcomes::default());
        delete.flags = 0; delete.status = 0;
        assert_eq!(bridge.call(&mut delete).0, NativeCallStatus::Ok);
        assert_eq!(bridge.stats().unwrap().delete_calls, 1);
        assert!(bridge.entities().unwrap().is_empty());
        delete.flags = 0; delete.status = 0;
        assert_eq!(bridge.call(&mut delete).0, NativeCallStatus::StaleRequest);
        assert_eq!(bridge.stats().unwrap().delete_calls, 1);
        assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
        assert!(bridge.cleanup_complete());
    }

    #[test]
    fn callback_receipt_wrong_owner_zeroes_owner_and_keeps_true_work_retained() {
        let bridge = fixture(); load(&bridge);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::ReceiptWrongOwner),
            NativeCallStatus::Ok
        );
        let (status, emitted_call, emitted_receipt) =
            callback_call(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(status, NativeCallStatus::NotReady as i32);
        assert_eq!(emitted_call.status, NativeCallStatus::NotReady as i32);
        assert_eq!(emitted_call.flags, 0);
        assert_eq!(emitted_call.returns, [0xa5; 8]);
        assert_eq!(emitted_receipt.owner_generation, 0);
        assert_ne!(emitted_receipt.request_id, 0);
        assert_eq!(bridge.callback_fault(), None);
        assert_eq!(bridge.callback_fault_injections(), 1);
        let stats = bridge.stats().unwrap();
        assert_eq!(stats.callback_fault_injections, 1);
        assert!(!stats.callback_fault_armed);
        assert_eq!(bridge.poll(&emitted_receipt).status, NativeCallStatus::StaleRequest as i32);
        let true_receipt = NativeRequestIdV1 {
            owner_generation: bridge.owner_generation(), ..emitted_receipt
        };
        assert_eq!(bridge.poll(&true_receipt).state, NativeRequestStateV1::Requested as u32);
        let retained = bridge.stats().unwrap();
        assert_eq!(retained.retained_requests, 1);
        assert_eq!(retained.creator_starts, 0);
        bridge.advance(Duration::ZERO);
        assert_eq!(bridge.stats().unwrap().creator_starts, 1);
        bridge.advance(Duration::from_millis(1));
        let done = bridge.poll(&true_receipt);
        assert_eq!(done.state, NativeRequestStateV1::Ready as u32);
        assert_ne!(done.returns[0], 0);
        assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
        assert!(bridge.cleanup_complete());
        let cleaned = bridge.stats().unwrap();
        assert_eq!((cleaned.created_entities, cleaned.deleted_entities, cleaned.delete_calls), (1, 1, 0));
    }

    #[test]
    fn callback_accepted_receipt_faults_are_one_shot_and_skip_direct_calls() {
        for fault in [
            SyntheticCallbackFault::AcceptedReceiptWrongStatus,
            SyntheticCallbackFault::AcceptedReceiptStartedFlag,
            SyntheticCallbackFault::AcceptedReceiptChangedReturns,
        ] {
            let bridge = fixture(); load(&bridge);
            assert_eq!(bridge.set_callback_fault(fault), NativeCallStatus::Ok);
            let mut direct = call(NativeId::CreatePedAsync);
            let (direct_status, direct_receipt) = bridge.call(&mut direct);
            assert_eq!(direct_status, NativeCallStatus::NotReady);
            assert_eq!(direct_receipt.owner_generation, bridge.owner_generation());
            assert_eq!(direct.flags, 0);
            assert_eq!(direct.returns, [0xa5; 8]);
            assert_eq!(bridge.callback_fault(), Some(fault));
            assert_eq!(bridge.callback_fault_injections(), 0);
            let (status, emitted, receipt) =
                callback_call(&bridge, NativeId::CreateVehicleAsync);
            assert_eq!(receipt.owner_generation, bridge.owner_generation());
            assert_ne!(receipt.request_id, 0);
            assert_ne!(receipt.request_id, direct_receipt.request_id);
            match fault {
                SyntheticCallbackFault::AcceptedReceiptWrongStatus => {
                    assert_eq!(status, NativeCallStatus::Ok as i32);
                    assert_eq!(emitted.status, NativeCallStatus::Ok as i32);
                    assert_eq!(emitted.flags, 0);
                    assert_eq!(emitted.returns, [0xa5; 8]);
                }
                SyntheticCallbackFault::AcceptedReceiptStartedFlag => {
                    assert_eq!(status, NativeCallStatus::NotReady as i32);
                    assert_eq!(emitted.status, NativeCallStatus::NotReady as i32);
                    assert_eq!(emitted.flags, NATIVE_CALL_STARTED_FLAG_V1);
                    assert_eq!(emitted.returns, [0xa5; 8]);
                }
                _ => {
                    assert_eq!(status, NativeCallStatus::NotReady as i32);
                    assert_eq!(emitted.status, NativeCallStatus::NotReady as i32);
                    assert_eq!(emitted.flags, 0);
                    assert_eq!(emitted.returns, [0xa5 ^ CALLBACK_FAULT_RETURN_XOR_V1; 8]);
                }
            }
            assert_eq!(bridge.callback_fault(), None);
            assert_eq!(bridge.callback_fault_injections(), 1);
            let (status2, emitted2, receipt2) =
                callback_call(&bridge, NativeId::CreateObjectAsync);
            assert_eq!(status2, NativeCallStatus::NotReady as i32);
            assert_eq!(emitted2.status, NativeCallStatus::NotReady as i32);
            assert_eq!(emitted2.flags, 0);
            assert_eq!(emitted2.returns, [0xa5; 8]);
            assert_ne!(receipt2.request_id, 0);
            assert_eq!(bridge.callback_fault_injections(), 1);
            assert_eq!(bridge.stats().unwrap().retained_requests, 3);
            assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
            assert!(bridge.cleanup_complete());
        }
    }

    #[test]
    fn callback_completion_header_identity_and_status_faults_only_touch_copies() {
        for fault in [
            SyntheticCallbackFault::CompletionWrongSize,
            SyntheticCallbackFault::CompletionWrongVersion,
            SyntheticCallbackFault::CompletionWrongOwner,
            SyntheticCallbackFault::CompletionWrongRequest,
            SyntheticCallbackFault::CompletionStatusMismatch,
        ] {
            let bridge = fixture(); load(&bridge);
            let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
            assert_eq!(bridge.set_callback_fault(fault), NativeCallStatus::Ok);
            let direct_before = bridge.poll(&receipt);
            assert_eq!(direct_before.state, NativeRequestStateV1::Requested as u32);
            assert_eq!(bridge.callback_fault_injections(), 0);
            let (status, out) = callback_observe(&bridge, &receipt, false);
            assert_eq!(status, NativeCallStatus::NotReady as i32);
            assert_eq!(out.state, NativeRequestStateV1::Requested as u32);
            assert_eq!(out.flags, 0);
            assert_eq!(out.return_count, 0);
            assert_eq!(out.returns, [0xfeed; 8]);
            let expected_size = if fault == SyntheticCallbackFault::CompletionWrongSize {
                NATIVE_COMPLETION_V1_SIZE + 1
            } else { NATIVE_COMPLETION_V1_SIZE };
            let expected_version = if fault == SyntheticCallbackFault::CompletionWrongVersion {
                NATIVE_COMPLETION_VERSION_V1 + 1
            } else { NATIVE_COMPLETION_VERSION_V1 };
            let expected_owner = if fault == SyntheticCallbackFault::CompletionWrongOwner {
                corrupt_callback_id(receipt.owner_generation)
            } else { receipt.owner_generation };
            let expected_request = if fault == SyntheticCallbackFault::CompletionWrongRequest {
                corrupt_callback_id(receipt.request_id)
            } else { receipt.request_id };
            let expected_status = if fault == SyntheticCallbackFault::CompletionStatusMismatch {
                NativeCallStatus::Fault as i32
            } else { NativeCallStatus::Ok as i32 };
            assert_eq!(out.size, expected_size);
            assert_eq!(out.version, expected_version);
            assert_eq!(out.owner_generation, expected_owner);
            assert_eq!(out.request_id, expected_request);
            assert_eq!(out.status, expected_status);
            assert_eq!(bridge.callback_fault(), None);
            assert_eq!(bridge.callback_fault_injections(), 1);
            let direct = bridge.poll(&receipt);
            assert_eq!((direct.size, direct.version), (NATIVE_COMPLETION_V1_SIZE, NATIVE_COMPLETION_VERSION_V1));
            assert_eq!((direct.owner_generation, direct.request_id), (receipt.owner_generation, receipt.request_id));
            assert_eq!(direct.status, NativeCallStatus::Ok as i32);
            let (status2, out2) = callback_observe(&bridge, &receipt, false);
            assert_eq!(status2, NativeCallStatus::NotReady as i32);
            assert_eq!((out2.size, out2.version, out2.owner_generation, out2.request_id), (direct.size, direct.version, direct.owner_generation, direct.request_id));
            assert_eq!(out2.status, NativeCallStatus::Ok as i32);
            assert_eq!(bridge.callback_fault_injections(), 1);
            assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
            assert!(bridge.cleanup_complete());
        }
    }

    #[test]
    fn callback_completion_fault_applies_to_cancel_copy() {
        let bridge = fixture(); load(&bridge);
        let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionWrongSize),
            NativeCallStatus::Ok
        );
        let (status, out) = callback_observe(&bridge, &receipt, true);
        assert_eq!(status, NativeCallStatus::Cancelled as i32);
        assert_eq!(out.size, NATIVE_COMPLETION_V1_SIZE + 1);
        assert_eq!(out.state, NativeRequestStateV1::Cancelled as u32);
        assert_eq!(out.status, NativeCallStatus::Cancelled as i32);
        assert_eq!(bridge.callback_fault_injections(), 1);
        let direct = bridge.poll(&receipt);
        assert_eq!(direct.size, NATIVE_COMPLETION_V1_SIZE);
        assert_eq!(direct.state, NativeRequestStateV1::Cancelled as u32);
    }

    #[test]
    fn callback_clear_started_and_pending_regression_only_touch_copies() {
        let bridge = fixture(); load(&bridge);
        let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
        bridge.advance(Duration::ZERO);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionClearStarted),
            NativeCallStatus::Ok
        );
        let (status, out) = callback_observe(&bridge, &receipt, false);
        assert_eq!(status, NativeCallStatus::NotReady as i32);
        assert_eq!(out.state, NativeRequestStateV1::Pending as u32);
        assert_eq!(out.flags, 0);
        assert_eq!(out.status, NativeCallStatus::Ok as i32);
        assert_eq!(out.returns, [0xfeed; 8]);
        assert_eq!(bridge.callback_fault_injections(), 1);
        assert_eq!(bridge.poll(&receipt).flags, NATIVE_CALL_STARTED_FLAG_V1);
        let (_, out2) = callback_observe(&bridge, &receipt, false);
        assert_eq!(out2.state, NativeRequestStateV1::Pending as u32);
        assert_eq!(out2.flags, NATIVE_CALL_STARTED_FLAG_V1);

        let bridge = fixture(); load(&bridge);
        let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionPendingRegression),
            NativeCallStatus::Ok
        );
        bridge.advance(Duration::ZERO);
        let (status1, pending) = callback_observe(&bridge, &receipt, false);
        assert_eq!(status1, NativeCallStatus::NotReady as i32);
        assert_eq!(pending.state, NativeRequestStateV1::Pending as u32);
        assert_eq!(pending.flags, NATIVE_CALL_STARTED_FLAG_V1);
        assert_eq!(bridge.callback_fault_injections(), 0);
        assert_eq!(bridge.callback_fault(), Some(SyntheticCallbackFault::CompletionPendingRegression));
        bridge.advance(Duration::from_millis(1));
        let (status2, regressed) = callback_observe(&bridge, &receipt, false);
        assert_eq!(status2, NativeCallStatus::NotReady as i32);
        assert_eq!(regressed.state, NativeRequestStateV1::Requested as u32);
        assert_eq!(regressed.status, NativeCallStatus::Ok as i32);
        assert_eq!(regressed.flags, 0);
        assert_eq!(regressed.return_count, 0);
        assert_eq!(regressed.returns, [0; 8]);
        assert_eq!((regressed.owner_generation, regressed.request_id), (receipt.owner_generation, receipt.request_id));
        assert_eq!(bridge.callback_fault_injections(), 1);
        let direct = bridge.poll(&receipt);
        assert_eq!(direct.state, NativeRequestStateV1::Ready as u32);
        assert_ne!(direct.returns[0], 0);
        let (_, again) = callback_observe(&bridge, &receipt, false);
        assert_eq!(again, direct);
        assert_eq!(again.state, NativeRequestStateV1::Ready as u32);

        let bridge = fixture(); load(&bridge);
        let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionPendingRegression),
            NativeCallStatus::Ok
        );
        bridge.advance(Duration::ZERO);
        let (_, first) = callback_observe(&bridge, &receipt, false);
        assert_eq!(first.state, NativeRequestStateV1::Pending as u32);
        let (status, regressed) = callback_observe(&bridge, &receipt, false);
        assert_eq!(status, NativeCallStatus::NotReady as i32);
        assert_eq!(regressed.state, NativeRequestStateV1::Requested as u32);
        assert_eq!(bridge.callback_fault_injections(), 1);
        assert_eq!(bridge.poll(&receipt).state, NativeRequestStateV1::Pending as u32);
    }

    #[test]
    fn callback_ready_faults_preserve_true_entity_and_stats() {
        for fault in [
            SyntheticCallbackFault::CompletionReadyNoEntity,
            SyntheticCallbackFault::CompletionHalfZeroEntity,
            SyntheticCallbackFault::CompletionReturnShape,
        ] {
            let bridge = fixture(); load(&bridge);
            let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
            assert_eq!(bridge.set_callback_fault(fault), NativeCallStatus::Ok);
            bridge.advance(Duration::ZERO);
            let (_, requested_or_pending) = callback_observe(&bridge, &receipt, false);
            assert_ne!(requested_or_pending.state, NativeRequestStateV1::Ready as u32);
            assert_eq!(bridge.callback_fault_injections(), 0);
            bridge.advance(Duration::from_millis(1));
            let (status, out) = callback_observe(&bridge, &receipt, false);
            assert_eq!(status, NativeCallStatus::Ok as i32);
            assert_eq!(out.state, NativeRequestStateV1::Ready as u32);
            assert_eq!(out.status, NativeCallStatus::Ok as i32);
            assert_eq!(out.flags, NATIVE_CALL_STARTED_FLAG_V1);
            assert_eq!(out.return_count, 1);
            assert_eq!(out.request_id, receipt.request_id);
            match fault {
                SyntheticCallbackFault::CompletionReadyNoEntity => {
                    assert_eq!(out.owner_generation, receipt.owner_generation);
                    assert_eq!(out.returns, [0; 8]);
                }
                SyntheticCallbackFault::CompletionHalfZeroEntity => {
                    assert_eq!(out.owner_generation, 0);
                    assert_ne!(out.returns[0], 0);
                    assert_eq!(out.returns[1..], [0; 7]);
                }
                _ => {
                    assert_eq!(out.owner_generation, receipt.owner_generation);
                    assert_ne!(out.returns[0], 0);
                    assert_eq!(out.returns[1], 1);
                    assert_eq!(out.returns[2..], [0; 6]);
                }
            }
            assert_eq!(bridge.callback_fault_injections(), 1);
            let direct = bridge.poll(&receipt);
            assert_eq!(direct.state, NativeRequestStateV1::Ready as u32);
            assert_ne!(direct.returns[0], 0);
            assert_eq!(direct.owner_generation, receipt.owner_generation);
            if fault == SyntheticCallbackFault::CompletionHalfZeroEntity {
                assert_eq!(out.returns[0], direct.returns[0]);
            }
            if fault == SyntheticCallbackFault::CompletionReturnShape {
                assert_eq!(out.returns[0], direct.returns[0]);
            }
            let stats = bridge.stats().unwrap();
            assert_eq!((stats.creator_starts, stats.task_completions, stats.created_entities, stats.entities), (1, 1, 1, 1));
            assert_eq!(bridge.entities().unwrap().len(), 1);
            assert_eq!(bridge.entities().unwrap()[0].issuance, direct.returns[0]);
            let (_, again) = callback_observe(&bridge, &receipt, false);
            assert_eq!(again.state, NativeRequestStateV1::Ready as u32);
            assert_eq!(again.returns, direct.returns);
            assert_eq!(again.owner_generation, receipt.owner_generation);
            assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
            assert!(bridge.cleanup_complete());
            assert_eq!(bridge.stats().unwrap().delete_calls, 0);
        }
    }

    #[test]
    fn callback_fault_waits_for_meaningful_matching_output() {
        let bridge = fixture();
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::ReceiptWrongOwner),
            NativeCallStatus::Ok
        );
        let (status, sync_call, sync_receipt) = callback_call(&bridge, NativeId::RequestModel);
        assert_eq!(status, NativeCallStatus::Ok as i32);
        assert_eq!(sync_call.flags, NATIVE_CALL_STARTED_FLAG_V1);
        assert_eq!(sync_receipt, NativeRequestIdV1::default());
        assert_eq!(bridge.callback_fault_injections(), 0);
        assert_eq!(bridge.callback_fault(), Some(SyntheticCallbackFault::ReceiptWrongOwner));
        assert_eq!(bridge.stats().unwrap().creator_starts, 0);
        bridge.advance(Duration::from_millis(1));
        let (_, _, emitted) = callback_call(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(emitted.owner_generation, 0);
        assert_ne!(emitted.request_id, 0);
        assert_eq!(bridge.callback_fault_injections(), 1);
        assert_eq!(bridge.stats().unwrap().retained_requests, 1);
        assert_eq!(bridge.close_owner(), NativeCallStatus::Ok);
        assert!(bridge.cleanup_complete());

        let bridge = fixture(); load(&bridge);
        let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionReadyNoEntity),
            NativeCallStatus::Ok
        );
        let _ = bridge.poll(&receipt);
        let (s1, o1) = callback_observe(&bridge, &receipt, false);
        assert_eq!(s1, NativeCallStatus::NotReady as i32);
        assert_eq!(o1.state, NativeRequestStateV1::Requested as u32);
        assert_eq!(bridge.callback_fault_injections(), 0);
        bridge.advance(Duration::ZERO);
        let (_, o2) = callback_observe(&bridge, &receipt, false);
        assert_eq!(o2.state, NativeRequestStateV1::Pending as u32);
        assert_eq!(bridge.callback_fault_injections(), 0);
        bridge.advance(Duration::from_millis(1));
        let (_, o3) = callback_observe(&bridge, &receipt, false);
        assert_eq!(o3.state, NativeRequestStateV1::Ready as u32);
        assert_eq!(o3.returns[0], 0);
        assert_eq!(bridge.callback_fault_injections(), 1);
    }

    #[test]
    fn callback_fault_stats_report_arm_clear_and_consume() {
        let bridge = fixture();
        assert_eq!(bridge.callback_fault(), None);
        assert_eq!(bridge.callback_fault_injections(), 0);
        let stats = bridge.stats().unwrap();
        assert_eq!(stats.callback_fault_injections, 0);
        assert!(!stats.callback_fault_armed);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionWrongSize),
            NativeCallStatus::Ok
        );
        assert_eq!(bridge.callback_fault(), Some(SyntheticCallbackFault::CompletionWrongSize));
        assert!(bridge.stats().unwrap().callback_fault_armed);
        assert_eq!(bridge.clear_callback_fault(), NativeCallStatus::Ok);
        assert_eq!(bridge.callback_fault(), None);
        assert!(!bridge.stats().unwrap().callback_fault_armed);
        load(&bridge);
        let receipt = spawn(&bridge, NativeId::CreateVehicleAsync);
        assert_eq!(
            bridge.set_callback_fault(SyntheticCallbackFault::CompletionWrongSize),
            NativeCallStatus::Ok
        );
        let (_, out) = callback_observe(&bridge, &receipt, false);
        assert_eq!(out.size, NATIVE_COMPLETION_V1_SIZE + 1);
        assert_eq!(bridge.callback_fault_injections(), 1);
        let stats = bridge.stats().unwrap();
        assert_eq!(stats.callback_fault_injections, 1);
        assert!(!stats.callback_fault_armed);
    }
}
