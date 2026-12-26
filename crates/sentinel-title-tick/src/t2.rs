//! Bounded T2 preparation with a sealed fake wrapper, not a native detour.
//!
//! All TLS blocks and TIDs here are explicitly synthetic. No pointer is
//! dereferenced, no context is installed, and no observer callback is accepted.
//! The only supplied function is the fake original used by offline fixtures.
//! Production installation remains behind the separate fail-closed adapter.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use crate::{
    SUPPORTED_TITLE_ENTRY_BYTES, SUPPORTED_TITLE_PREFERRED_BASE, SUPPORTED_TITLE_SHA256,
    SUPPORTED_TITLE_TARGET_RVA, SyntheticClock, TitleSha256,
};

pub const PREFERRED_BASE: u64 = SUPPORTED_TITLE_PREFERRED_BASE;
pub const TARGET_RVA: u64 = SUPPORTED_TITLE_TARGET_RVA;
pub const MAX_RECORDS: usize = 10_000;
pub const MAX_LOG_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_LINE_BYTES: usize = 16 * 1024;
// Every field is a fixed token or bounded scalar. Check this smaller bound on
// every append and reserve it for each pending return and terminal record.
const RECORD_RESERVATION: usize = 2048;
const TERMINAL_RECORDS: usize = 3;
const MAX_SOURCE_THREADS: usize = 1024;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T2Error {
    Disabled,
    HashMismatch,
    MappedHashMismatch,
    MissingBase,
    BaseMismatch,
    AddressOverflow,
    SiteBytesMismatch,
    MissingSavedTlsIndex,
    InvalidTlsIndex,
    InvalidBudget,
    InvalidSessionId,
    AlreadyInstalled,
    Retired,
    LogInvariant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct T2Budget {
    pub max_elapsed: Duration,
    pub max_activations: u64,
    pub max_records: usize,
    pub max_log_bytes: usize,
    pub max_tracked_threads: usize,
}

impl Default for T2Budget {
    fn default() -> Self {
        Self {
            max_elapsed: Duration::from_secs(30),
            max_activations: 4096,
            max_records: MAX_RECORDS,
            max_log_bytes: MAX_LOG_BYTES,
            max_tracked_threads: 1024,
        }
    }
}

impl T2Budget {
    fn validate(self) -> Result<(), T2Error> {
        if self.max_elapsed.is_zero()
            || self.max_elapsed > Duration::from_secs(30)
            || self.max_activations == 0
            || self.max_activations > 4096
            || self.max_records < 6
            || self.max_records > MAX_RECORDS
            || self.max_log_bytes < 6 * RECORD_RESERVATION
            || self.max_log_bytes > MAX_LOG_BYTES
            || self.max_tracked_threads == 0
            || self.max_tracked_threads > 1024
        {
            return Err(T2Error::InvalidBudget);
        }
        Ok(())
    }
}

/// Caller claims for an offline fixture. These values are never production
/// identity evidence and are not accepted by `T2ProductionHook` as T0 proof.
#[derive(Clone, Debug)]
pub struct T2FakeConfig {
    pub enabled: bool,
    pub session_id: String,
    pub original_sha256: TitleSha256,
    /// Original-source provenance associated with the fixture mapping;
    /// never a digest computed over loader-rewritten runtime memory.
    pub mapped_original_sha256: TitleSha256,
    pub expected_loaded_base: u64,
    pub actual_loaded_base: u64,
    /// Caller-supplied copy of the 14-byte entry prefix, not a full-site or
    /// relocation/unwind qualification. This fixture reads no mapped bytes.
    pub mapped_site_bytes: Vec<u8>,
    pub saved_title_tls_index: Option<u32>,
    pub budget: T2Budget,
}

impl T2FakeConfig {
    fn validate(&self) -> Result<u32, T2Error> {
        if !self.enabled {
            return Err(T2Error::Disabled);
        }
        if self.original_sha256 != SUPPORTED_TITLE_SHA256 {
            return Err(T2Error::HashMismatch);
        }
        if self.mapped_original_sha256 != self.original_sha256 {
            return Err(T2Error::MappedHashMismatch);
        }
        if self.expected_loaded_base == 0 || self.actual_loaded_base == 0 {
            return Err(T2Error::MissingBase);
        }
        if self.expected_loaded_base != self.actual_loaded_base {
            return Err(T2Error::BaseMismatch);
        }
        self.actual_loaded_base
            .checked_add(TARGET_RVA)
            .ok_or(T2Error::AddressOverflow)?;
        if self.mapped_site_bytes != SUPPORTED_TITLE_ENTRY_BYTES {
            return Err(T2Error::SiteBytesMismatch);
        }
        let index = self
            .saved_title_tls_index
            .ok_or(T2Error::MissingSavedTlsIndex)?;
        if index == u32::MAX {
            return Err(T2Error::InvalidTlsIndex);
        }
        let id = self.session_id.as_bytes();
        if id.is_empty()
            || id.len() > 64
            || !id[0].is_ascii_alphanumeric()
            || !id
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(T2Error::InvalidSessionId);
        }
        self.budget.validate()?;
        Ok(index)
    }
}

/// A fixture TID, not an OS measurement. The log repeats its provenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct T2FakeTid(u32);

impl T2FakeTid {
    pub const fn new(value: u32) -> Option<Self> {
        if value == 0 { None } else { Some(Self(value)) }
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct T2FakeTlsBlock {
    pub address: u64,
    pub plus_1470: u64,
    pub plus_1478: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct T2FakeTls {
    pub host_sentinel: u64,
    pub slots: BTreeMap<u32, T2FakeTlsBlock>,
}

thread_local! {
    static TLS: RefCell<T2FakeTls> = RefCell::new(T2FakeTls::default());
}

pub fn t2_fake_tls_snapshot() -> T2FakeTls {
    TLS.with(|tls| tls.borrow().clone())
}

/// Changes fixture scalars only; never accesses the loader or a TEB.
pub fn replace_t2_fake_tls(snapshot: T2FakeTls) -> T2FakeTls {
    TLS.with(|tls| std::mem::replace(&mut *tls.borrow_mut(), snapshot))
}

/// Carrier copies for fake-original forwarding tests. This is not an ABI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct T2WrapperInputs {
    pub entry_rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub r8: u64,
    pub r9: u64,
    pub stack_28: u64,
    pub stack_30_low: u32,
}

/// Sealed fault injection affects fake scalar storage only. There is no user
/// sampling closure and no attempt to contain SEH or faults in the original.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum T2FakeProbeFault {
    #[default]
    None,
    ReadFailure,
    PanicAfterMutation,
    RestoreFailure,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct T2FakeProbePlan {
    pub entry: T2FakeProbeFault,
    pub returning: T2FakeProbeFault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T2StopReason {
    StopRequested,
    ObservationLimit,
    ActivationLimit,
    CapacityLimit,
    TrackingLimit,
    NestedEntry,
    ThreadIdentityMismatch,
    SamplingFault,
    SamplingPanic,
    RestorationFailure,
    TlsBlockChanged,
    OriginalUnwind,
    LogInvariant,
}

impl T2StopReason {
    const fn token(self) -> &'static str {
        match self {
            Self::StopRequested => "stop_requested",
            Self::ObservationLimit => "observation_limit",
            Self::ActivationLimit => "activation_limit",
            Self::CapacityLimit => "capacity_limit",
            Self::TrackingLimit => "tracking_limit",
            Self::NestedEntry => "nested_entry",
            Self::ThreadIdentityMismatch => "thread_identity_mismatch",
            Self::SamplingFault => "sampling_fault",
            Self::SamplingPanic => "sampling_panic",
            Self::RestorationFailure => "restoration_failure",
            Self::TlsBlockChanged => "tls_block_changed",
            Self::OriginalUnwind => "original_unwind",
            Self::LogInvariant => "log_invariant",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T2Observation {
    Recorded,
    Bypassed,
    Stopped(T2StopReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct T2CallOutcome {
    pub return_value: u64,
    pub source_entered: bool,
    pub activation_id: Option<u64>,
    pub nesting: usize,
    pub observation: T2Observation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct T2Snapshot {
    pub source_installed: bool,
    pub source_fenced: bool,
    pub source_active: usize,
    pub source_untracked_active: usize,
    pub observation_active: usize,
    pub uninstall_waiters: usize,
    pub max_nesting: usize,
    pub entry_count: u64,
    pub return_count: u64,
    pub record_count: usize,
    pub log_bytes: usize,
    pub stop_reason: Option<T2StopReason>,
    pub permanently_retained: bool,
    pub resident_root_retained: bool,
    pub released: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T2UninstallOutcome {
    Removed,
    AlreadyRemoved,
    /// Retired before the fake source was ever installed. No source-disarm
    /// event or successful observation footer is emitted for this path.
    NotInstalled,
    Retained {
        source_active: usize,
        observation_active: usize,
        permanent: bool,
    },
}

enum Clock {
    Host(Instant),
    Fake(SyntheticClock),
}

impl Clock {
    fn now(&self) -> Duration {
        match self {
            Self::Host(start) => start.elapsed(),
            Self::Fake(clock) => clock.now(),
        }
    }
}

struct TrackedThread {
    rust_id: ThreadId,
    tid: T2FakeTid,
    per_tid_seq: u64,
    tls_block_address: Option<u64>,
}

struct SourceThread {
    rust_id: ThreadId,
    active: usize,
}

struct State {
    installed: bool,
    ever_installed: bool,
    source_fenced: bool,
    admission_open: bool,
    started_at: Duration,
    source_active: usize,
    untracked_active: usize,
    observation_active: usize,
    uninstall_waiters: usize,
    max_nesting: usize,
    entries: u64,
    returns: u64,
    reserved_returns: usize,
    stop: Option<T2StopReason>,
    failure: Option<T2StopReason>,
    permanently_retained: bool,
    released: bool,
    footer_written: bool,
    fence_record_written: bool,
    source_threads: Vec<SourceThread>,
    threads: Vec<TrackedThread>,
    lines: Vec<String>,
    bytes: usize,
}

struct Inner {
    config: T2FakeConfig,
    saved_index: u32,
    clock: Clock,
    state: Mutex<State>,
    changed: Condvar,
    resident_root: Mutex<Option<Arc<Inner>>>,
}

impl Inner {
    fn common(&self, state: &State, kind: &str) -> String {
        format!(
            "\"kind\":\"{kind}\",\"seq\":{},\"session_id\":\"{}\",\"admission_generation\":1,\"evidence_kind\":\"synthetic_fake_wrapper\"",
            state.lines.len() + 1,
            self.config.session_id,
        )
    }

    fn identity(&self) -> String {
        let provenance = if self.saved_index == 0 {
            "saved_os_assigned_zero"
        } else {
            "saved_os_assigned"
        };
        format!(
            "\"original_sha256\":\"{}\",\"mapped_original_sha256\":\"{}\",\"preferred_base\":\"0x{PREFERRED_BASE:x}\",\"loaded_base\":\"0x{:x}\",\"target_rva\":\"0x{TARGET_RVA:x}\",\"target_loaded_va\":\"0x{:x}\",\"title_tls_index\":{},\"title_tls_index_provenance\":\"{provenance}\",\"tls_block_selection\":\"saved_title_tls_index\"",
            self.config.original_sha256.to_hex(),
            self.config.mapped_original_sha256.to_hex(),
            self.config.actual_loaded_base,
            self.config.actual_loaded_base + TARGET_RVA,
            self.saved_index,
        )
    }

    fn append(&self, state: &mut State, body: String) -> bool {
        let line = format!("{{{body}}}\n");
        if line.len() > RECORD_RESERVATION
            || line.len() > MAX_LINE_BYTES
            || state.lines.len() >= self.config.budget.max_records
            || state.bytes + line.len() > self.config.budget.max_log_bytes
        {
            state.stop.get_or_insert(T2StopReason::LogInvariant);
            state.permanently_retained = true;
            state.admission_open = false;
            return false;
        }
        state.bytes += line.len();
        state.lines.push(line);
        true
    }

    fn close(&self, state: &mut State, reason: T2StopReason) {
        state.admission_open = false;
        if !matches!(
            reason,
            T2StopReason::StopRequested | T2StopReason::ObservationLimit
        ) {
            state.failure.get_or_insert(reason);
        }
        if state.stop.is_some() {
            return;
        }
        state.stop = Some(reason);
        let body = format!(
            "{},\"reason\":\"{}\",\"source_active\":{},\"observation_active\":{},\"max_nesting\":{}",
            self.common(state, "admission_close"),
            reason.token(),
            state.source_active,
            state.observation_active,
            state.max_nesting,
        );
        self.append(state, body);
    }

    fn fault(&self, state: &mut State, activation: u64, reason: T2StopReason) {
        state.permanently_retained = true;
        state.admission_open = false;
        state.reserved_returns -= 1;
        let body = format!(
            "{},\"activation_id\":{activation},\"reason\":\"{}\",\"return_recorded\":false",
            self.common(state, "incomplete_activation"),
            reason.token(),
        );
        self.append(state, body);
        self.close(state, reason);
    }

    fn footer(&self, state: &mut State) {
        if state.footer_written
            || state.source_active != 0
            || !state.source_fenced
            || !state.ever_installed
            || !state.fence_record_written
        {
            return;
        }
        let total = state.lines.len() + 1;
        let terminal_state = if state.permanently_retained || state.observation_active != 0 {
            "retained_incomplete"
        } else {
            "fenced_drained"
        };
        let trace_complete = state.stop == Some(T2StopReason::ObservationLimit)
            && !state.permanently_retained
            && state.observation_active == 0
            && state.entries == state.returns
            && state.entries >= 2
            && state.failure.is_none()
            && state.max_nesting == 1;
        let failure = state.failure.map_or("none", T2StopReason::token);
        let body = format!(
            "{},\"total_records\":{total},\"entry_count\":{},\"return_count\":{},\"active_at_stop\":{},\"source_active\":0,\"max_nesting\":{},\"retained\":{},\"source_disarmed\":true,\"terminal_state\":\"{terminal_state}\",\"stop_reason\":\"{}\",\"failure_reason\":\"{failure}\",\"trace_complete\":{trace_complete},\"t2_status\":\"NOT_RUN_UNPROVEN\"",
            self.common(state, "footer"),
            state.entries,
            state.returns,
            state.observation_active,
            state.max_nesting,
            state.permanently_retained,
            state.stop.unwrap_or(T2StopReason::StopRequested).token(),
        );
        state.footer_written = self.append(state, body);
    }
}

/// One-shot resident fake source. Source entry, logging admission and removal
/// serialize on one mutex. The original runs once, outside that mutex.
#[derive(Clone)]
pub struct T2FakeWrapper {
    inner: Arc<Inner>,
}

impl T2FakeWrapper {
    pub fn new(config: T2FakeConfig) -> Result<Self, T2Error> {
        Self::construct(config, Clock::Host(Instant::now()))
    }

    pub fn with_clock(config: T2FakeConfig, clock: SyntheticClock) -> Result<Self, T2Error> {
        Self::construct(config, Clock::Fake(clock))
    }

    fn construct(config: T2FakeConfig, clock: Clock) -> Result<Self, T2Error> {
        let saved_index = config.validate()?;
        let inner = Arc::new(Inner {
            config,
            saved_index,
            clock,
            state: Mutex::new(State {
                installed: false,
                ever_installed: false,
                source_fenced: false,
                admission_open: false,
                started_at: Duration::ZERO,
                source_active: 0,
                untracked_active: 0,
                observation_active: 0,
                uninstall_waiters: 0,
                max_nesting: 0,
                entries: 0,
                returns: 0,
                reserved_returns: 0,
                stop: None,
                failure: None,
                permanently_retained: false,
                released: false,
                footer_written: false,
                fence_record_written: false,
                source_threads: Vec::new(),
                threads: Vec::new(),
                lines: Vec::new(),
                bytes: 0,
            }),
            changed: Condvar::new(),
            resident_root: Mutex::new(None),
        });
        {
            let mut state = lock(&inner.state);
            let entry_prefix = crate::production::bytes_as_hex(&inner.config.mapped_site_bytes);
            let body = format!(
                "{},\"schema\":\"sentinel-title-tick-t2-fake/1\",\"tid_provenance\":\"synthetic_fixture\",{},\"mapped_entry_prefix\":\"{entry_prefix}\",\"native_hook_installed\":false,\"capacity_records\":{},\"capacity_bytes\":{},\"t2_status\":\"NOT_RUN_UNPROVEN\"",
                inner.common(&state, "header"),
                inner.identity(),
                inner.config.budget.max_records,
                inner.config.budget.max_log_bytes,
            );
            if !inner.append(&mut state, body) {
                return Err(T2Error::LogInvariant);
            }
        }
        Ok(Self { inner })
    }

    pub fn install(&self) -> Result<(), T2Error> {
        let mut state = lock(&self.inner.state);
        if state.installed {
            return Err(T2Error::AlreadyInstalled);
        }
        if state.ever_installed || state.source_fenced || state.stop.is_some() {
            return Err(T2Error::Retired);
        }
        state.installed = true;
        state.ever_installed = true;
        state.admission_open = true;
        state.started_at = self.inner.clock.now();
        // A failed or abandoned removal cannot free the resident model just
        // because its public handles were dropped. Only a fenced drain breaks
        // this ownership cycle; permanent faults deliberately retain it.
        *lock(&self.inner.resident_root) = Some(Arc::clone(&self.inner));
        Ok(())
    }

    pub fn close(&self) {
        let mut state = lock(&self.inner.state);
        if state.source_fenced || state.released {
            return;
        }
        self.inner.close(&mut state, T2StopReason::StopRequested);
    }

    pub fn snapshot(&self) -> T2Snapshot {
        let state = lock(&self.inner.state);
        T2Snapshot {
            source_installed: state.installed,
            source_fenced: state.source_fenced,
            source_active: state.source_active,
            source_untracked_active: state.untracked_active,
            observation_active: state.observation_active,
            uninstall_waiters: state.uninstall_waiters,
            max_nesting: state.max_nesting,
            entry_count: state.entries,
            return_count: state.returns,
            record_count: state.lines.len(),
            log_bytes: state.bytes,
            stop_reason: state.stop,
            permanently_retained: state.permanently_retained,
            resident_root_retained: lock(&self.inner.resident_root).is_some(),
            released: state.released,
        }
    }

    /// Finite in-memory export only. Incomplete and retained traces stay
    /// explicitly incomplete; this schema cannot pass the proposed real log
    /// verifier as if it were live evidence.
    pub fn export_ndjson(&self) -> String {
        lock(&self.inner.state).lines.concat()
    }

    pub fn call<F>(
        &self,
        tid: T2FakeTid,
        inputs: T2WrapperInputs,
        probes: T2FakeProbePlan,
        original: F,
    ) -> T2CallOutcome
    where
        F: FnOnce(T2WrapperInputs) -> u64,
    {
        let mut guard = self.enter(tid, inputs, probes.entry);
        // Do not put the original in the sampling panic boundary.
        let return_value = original(inputs);
        let (activation_id, nesting, observation) = match guard.as_mut() {
            Some(guard) => {
                guard.original_returned = true;
                let observation = guard.finish(return_value, probes.returning);
                (guard.activation, guard.nesting, observation)
            }
            None => (None, 0, T2Observation::Bypassed),
        };
        let source_entered = guard.is_some();
        drop(guard);
        T2CallOutcome {
            return_value,
            source_entered,
            activation_id,
            nesting,
            observation,
        }
    }

    fn enter(
        &self,
        tid: T2FakeTid,
        inputs: T2WrapperInputs,
        probe: T2FakeProbeFault,
    ) -> Option<EntryGuard> {
        let mut admission = EntryAdmission::new(&self.inner)?;
        let (state, guard) = admission.parts();
        let actual_thread = thread::current().id();
        // Source ownership is independent of the bounded logging table and
        // of caller-supplied fixture TIDs. Vacant owner slots can be reused
        // only after their last guard leaves. An overflow of this separate
        // table retains conservatively without waiting on unknown owners.
        let source_slot = state
            .source_threads
            .iter()
            .position(|entry| entry.rust_id == actual_thread)
            .or_else(|| {
                state
                    .source_threads
                    .iter()
                    .position(|entry| entry.active == 0)
            });
        let source_slot = match source_slot {
            Some(slot) => slot,
            None if state.source_threads.len() < MAX_SOURCE_THREADS => {
                state.source_threads.push(SourceThread {
                    rust_id: actual_thread,
                    active: 0,
                });
                state.source_threads.len() - 1
            }
            None => {
                self.inner.close(state, T2StopReason::TrackingLimit);
                guard.observation = T2Observation::Stopped(T2StopReason::TrackingLimit);
                return admission.release();
            }
        };
        let Some(depth) = state.source_threads[source_slot].active.checked_add(1) else {
            state.permanently_retained = true;
            self.inner.close(state, T2StopReason::TrackingLimit);
            guard.observation = T2Observation::Stopped(T2StopReason::TrackingLimit);
            return admission.release();
        };
        state.source_threads[source_slot] = SourceThread {
            rust_id: actual_thread,
            active: depth,
        };
        guard.source_thread_slot = Some(source_slot);
        state.untracked_active -= 1;
        guard.nesting = depth;
        state.max_nesting = state.max_nesting.max(depth);
        let slot = match state
            .threads
            .iter()
            .position(|entry| entry.rust_id == actual_thread)
        {
            Some(slot) if state.threads[slot].tid == tid => slot,
            Some(_) => {
                self.inner
                    .close(state, T2StopReason::ThreadIdentityMismatch);
                guard.observation = T2Observation::Stopped(T2StopReason::ThreadIdentityMismatch);
                return admission.release();
            }
            None => {
                if state.threads.iter().any(|entry| entry.tid == tid) {
                    self.inner
                        .close(state, T2StopReason::ThreadIdentityMismatch);
                    guard.observation =
                        T2Observation::Stopped(T2StopReason::ThreadIdentityMismatch);
                    return admission.release();
                }
                if state.threads.len() >= self.inner.config.budget.max_tracked_threads {
                    self.inner.close(state, T2StopReason::TrackingLimit);
                    guard.observation = T2Observation::Stopped(T2StopReason::TrackingLimit);
                    return admission.release();
                }
                state.threads.push(TrackedThread {
                    rust_id: actual_thread,
                    tid,
                    per_tid_seq: 0,
                    tls_block_address: None,
                });
                state.threads.len() - 1
            }
        };
        guard.thread_slot = Some(slot);
        if guard.nesting != 1 {
            self.inner.close(state, T2StopReason::NestedEntry);
            guard.observation = T2Observation::Stopped(T2StopReason::NestedEntry);
            return admission.release();
        }
        if !state.admission_open {
            return admission.release();
        }
        let budget = self.inner.config.budget;
        let elapsed = self.inner.clock.now().saturating_sub(state.started_at);
        let stop = if elapsed >= budget.max_elapsed {
            Some(T2StopReason::ObservationLimit)
        } else if state.entries >= budget.max_activations {
            Some(T2StopReason::ActivationLimit)
        } else if state.lines.len() + state.reserved_returns + 2 + TERMINAL_RECORDS
            > budget.max_records
            || state.bytes + (state.reserved_returns + 2 + TERMINAL_RECORDS) * RECORD_RESERVATION
                > budget.max_log_bytes
        {
            Some(T2StopReason::CapacityLimit)
        } else {
            None
        };
        if let Some(reason) = stop {
            self.inner.close(state, reason);
            guard.observation = T2Observation::Stopped(reason);
            return admission.release();
        }
        let sample = match sample_boundary(self.inner.saved_index, probe) {
            Ok(sample) => sample,
            Err(reason) => {
                if reason == T2StopReason::RestorationFailure {
                    state.permanently_retained = true;
                }
                self.inner.close(state, reason);
                guard.observation = T2Observation::Stopped(reason);
                return admission.release();
            }
        };
        if state.threads[slot]
            .tls_block_address
            .is_some_and(|address| address != sample.block.address)
        {
            self.inner.close(state, T2StopReason::TlsBlockChanged);
            guard.observation = T2Observation::Stopped(T2StopReason::TlsBlockChanged);
            return admission.release();
        }
        state.threads[slot].tls_block_address = Some(sample.block.address);
        state.threads[slot].per_tid_seq += 1;
        let per_tid_seq = state.threads[slot].per_tid_seq;
        let activation = state.entries + 1;
        let body = format!(
            "{},\"phase\":\"entry_before_original\",{},\"tid\":{},\"tid_provenance\":\"synthetic_fixture\",\"per_tid_seq\":{per_tid_seq},\"activation_id\":{activation},\"nesting\":1,{},\"register_rax\":\"0x{:x}\",\"register_rcx\":\"0x{:x}\",\"register_rdx\":\"0x{:x}\",\"register_r8\":\"0x{:x}\",\"register_r9\":\"0x{:x}\",\"stack_28\":\"0x{:x}\",\"stack_30_low\":\"0x{:x}\"",
            self.inner.common(state, "entry"),
            self.inner.identity(),
            tid.get(),
            sample.fields(),
            inputs.entry_rax,
            inputs.rcx,
            inputs.rdx,
            inputs.r8,
            inputs.r9,
            inputs.stack_28,
            inputs.stack_30_low,
        );
        if !self.inner.append(state, body) {
            guard.observation = T2Observation::Stopped(T2StopReason::LogInvariant);
            return admission.release();
        }
        state.entries = activation;
        state.observation_active += 1;
        state.reserved_returns += 1;
        guard.activation = Some(activation);
        admission.release()
    }

    /// Fences future fake source entries before waiting. A timeout retains;
    /// it never interrupts the original or fabricates a returned pair.
    pub fn uninstall(&self, wait: Duration) -> T2UninstallOutcome {
        let deadline = Instant::now().checked_add(wait);
        let mut state = lock(&self.inner.state);
        if state.released {
            return T2UninstallOutcome::AlreadyRemoved;
        }
        if !state.ever_installed {
            state.source_fenced = true;
            state.released = true;
            return T2UninstallOutcome::NotInstalled;
        }
        if !state.source_fenced {
            state.installed = false;
            state.source_fenced = true;
            self.inner.close(&mut state, T2StopReason::StopRequested);
            let body = format!(
                "{},\"source_kind\":\"synthetic_fake_wrapper\",\"source_active\":{},\"active_pairs_at_disarm\":{}",
                self.inner.common(&state, "source_disarm"),
                state.source_active,
                state.observation_active,
            );
            state.fence_record_written = self.inner.append(&mut state, body);
        }
        loop {
            if state.released {
                return T2UninstallOutcome::AlreadyRemoved;
            }
            if state.source_active == 0 {
                if state.observation_active != 0 {
                    state.permanently_retained = true;
                }
                self.inner.footer(&mut state);
                if !state.permanently_retained && state.observation_active == 0 {
                    state.released = true;
                    let resident_root = lock(&self.inner.resident_root).take();
                    drop(state);
                    drop(resident_root);
                    return T2UninstallOutcome::Removed;
                }
            }
            // An untracked entry may be the caller itself. Retain immediately
            // rather than waiting for an identity that could not be recorded.
            let self_active = state.untracked_active != 0
                || state
                    .source_threads
                    .iter()
                    .any(|entry| entry.rust_id == thread::current().id() && entry.active != 0);
            let remaining =
                deadline.and_then(|deadline| deadline.checked_duration_since(Instant::now()));
            if self_active
                || state.permanently_retained
                || remaining.is_none_or(|left| left.is_zero())
            {
                return T2UninstallOutcome::Retained {
                    source_active: state.source_active,
                    observation_active: state.observation_active,
                    permanent: state.permanently_retained,
                };
            }
            state.uninstall_waiters += 1;
            state = self
                .inner
                .changed
                .wait_timeout(state, remaining.unwrap_or(Duration::ZERO))
                .unwrap_or_else(|error| error.into_inner())
                .0;
            state.uninstall_waiters -= 1;
        }
    }
}

struct Sample {
    block: T2FakeTlsBlock,
    logger_before: u64,
    logger_after: u64,
}

impl Sample {
    fn fields(&self) -> String {
        format!(
            "\"tls_block_addr\":\"0x{:x}\",\"tls_plus_1470\":\"0x{:x}\",\"tls_plus_1478\":\"0x{:x}\",\"logger_tls_1478_before_hook\":\"0x{:x}\",\"logger_tls_1478_after_restore\":\"0x{:x}\",\"instrumentation_restoration_claimed\":true,\"instrumentation_restoration_scope\":\"synthetic_probe_only\"",
            self.block.address,
            self.block.plus_1470,
            self.block.plus_1478,
            self.logger_before,
            self.logger_after,
        )
    }
}

fn sample_boundary(index: u32, fault: T2FakeProbeFault) -> Result<Sample, T2StopReason> {
    TLS.try_with(|tls| {
        let before = tls
            .try_borrow()
            .map_err(|_| T2StopReason::SamplingFault)?
            .clone();
        let block = before
            .slots
            .get(&index)
            .copied()
            .filter(|block| block.address != 0)
            .ok_or(T2StopReason::SamplingFault)?;
        let sampled = catch_unwind(AssertUnwindSafe(|| match fault {
            T2FakeProbeFault::None => Ok(block),
            T2FakeProbeFault::ReadFailure => Err(T2StopReason::SamplingFault),
            T2FakeProbeFault::PanicAfterMutation | T2FakeProbeFault::RestoreFailure => {
                let mut tls = tls
                    .try_borrow_mut()
                    .map_err(|_| T2StopReason::SamplingFault)?;
                tls.host_sentinel ^= u64::MAX;
                if let Some(block) = tls.slots.get_mut(&index) {
                    block.plus_1478 ^= u64::MAX;
                }
                drop(tls);
                if fault == T2FakeProbeFault::PanicAfterMutation {
                    panic!("sealed fake sampling fault");
                }
                Err(T2StopReason::RestorationFailure)
            }
        }));
        if fault != T2FakeProbeFault::RestoreFailure {
            // Only the artificial mutation modes write fixture TLS. The normal
            // sampler reads only and never restores over natural original changes.
            let changed = *tls
                .try_borrow()
                .map_err(|_| T2StopReason::RestorationFailure)?
                != before;
            if changed {
                *tls.try_borrow_mut()
                    .map_err(|_| T2StopReason::RestorationFailure)? = before.clone();
            }
        }
        let after = tls
            .try_borrow()
            .map_err(|_| T2StopReason::RestorationFailure)?;
        if *after != before {
            return Err(T2StopReason::RestorationFailure);
        }
        match sampled {
            Ok(Ok(block)) => Ok(Sample {
                block,
                logger_before: block.plus_1478,
                logger_after: after
                    .slots
                    .get(&index)
                    .ok_or(T2StopReason::RestorationFailure)?
                    .plus_1478,
            }),
            Ok(Err(reason)) => Err(reason),
            Err(payload) => {
                // The sealed panic uses a static string, so payload destruction
                // cannot call a user destructor. No original panic reaches here.
                drop(payload);
                Err(T2StopReason::SamplingPanic)
            }
        }
    })
    .unwrap_or(Err(T2StopReason::SamplingFault))
}

struct EntryAdmission<'a> {
    state: Option<MutexGuard<'a, State>>,
    entry: Option<EntryGuard>,
}

impl<'a> EntryAdmission<'a> {
    fn new(inner: &'a Arc<Inner>) -> Option<Self> {
        let mut state = lock(&inner.state);
        if !state.installed {
            return None;
        }
        let Some(source_active) = state.source_active.checked_add(1) else {
            state.permanently_retained = true;
            inner.close(&mut state, T2StopReason::TrackingLimit);
            return None;
        };
        state.source_active = source_active;
        // Until assigned a source-thread slot, cleanup owns this untracked
        // count even if thread-table setup unwinds.
        state.untracked_active += 1;
        Some(Self {
            state: Some(state),
            entry: Some(EntryGuard {
                inner: Arc::clone(inner),
                source_thread_slot: None,
                thread_slot: None,
                activation: None,
                nesting: 0,
                observation: T2Observation::Bypassed,
                finished: false,
                original_returned: false,
                _thread_only: PhantomData,
            }),
        })
    }

    fn parts(&mut self) -> (&mut State, &mut EntryGuard) {
        (
            self.state.as_deref_mut().expect("admission holds state"),
            self.entry.as_mut().expect("admission owns source entry"),
        )
    }

    fn release(mut self) -> Option<EntryGuard> {
        drop(self.state.take());
        self.entry.take()
    }
}

impl Drop for EntryAdmission<'_> {
    fn drop(&mut self) {
        // EntryGuard cleanup locks state. Release it explicitly, including
        // during unwind, before allowing that cleanup to run.
        drop(self.state.take());
        drop(self.entry.take());
    }
}

struct EntryGuard {
    inner: Arc<Inner>,
    source_thread_slot: Option<usize>,
    thread_slot: Option<usize>,
    activation: Option<u64>,
    nesting: usize,
    observation: T2Observation,
    finished: bool,
    original_returned: bool,
    _thread_only: PhantomData<Rc<()>>,
}

impl EntryGuard {
    fn finish(&mut self, value: u64, probe: T2FakeProbeFault) -> T2Observation {
        let Some(activation) = self.activation else {
            self.finished = true;
            return self.observation;
        };
        let mut state = lock(&self.inner.state);
        let slot = self.thread_slot.expect("admitted thread is tracked");
        let sampled = sample_boundary(self.inner.saved_index, probe).and_then(|sample| {
            if Some(sample.block.address) != state.threads[slot].tls_block_address {
                Err(T2StopReason::TlsBlockChanged)
            } else {
                Ok(sample)
            }
        });
        let sample = match sampled {
            Ok(sample) => sample,
            Err(reason) => {
                state.permanently_retained = true;
                self.finished = true;
                self.inner.fault(&mut state, activation, reason);
                return T2Observation::Stopped(reason);
            }
        };
        state.threads[slot].per_tid_seq += 1;
        let per_tid_seq = state.threads[slot].per_tid_seq;
        let body = format!(
            "{},\"phase\":\"return_after_original\",{},\"tid\":{},\"tid_provenance\":\"synthetic_fixture\",\"per_tid_seq\":{per_tid_seq},\"activation_id\":{activation},\"nesting\":1,{},\"register_rax\":\"0x{value:x}\",\"return_value\":\"0x{value:x}\"",
            self.inner.common(&state, "return"),
            self.inner.identity(),
            state.threads[slot].tid.get(),
            sample.fields(),
        );
        if !self.inner.append(&mut state, body) {
            state.reserved_returns -= 1;
            self.finished = true;
            return T2Observation::Stopped(T2StopReason::LogInvariant);
        }
        state.reserved_returns -= 1;
        state.observation_active -= 1;
        state.returns += 1;
        self.finished = true;
        let elapsed = self.inner.clock.now().saturating_sub(state.started_at);
        if elapsed >= self.inner.config.budget.max_elapsed {
            self.inner.close(&mut state, T2StopReason::ObservationLimit);
        }
        state
            .failure
            .map_or(T2Observation::Recorded, T2Observation::Stopped)
    }
}

impl Drop for EntryGuard {
    fn drop(&mut self) {
        let mut state = lock(&self.inner.state);
        if !self.finished
            && let Some(activation) = self.activation
        {
            let reason = if self.original_returned {
                T2StopReason::LogInvariant
            } else {
                T2StopReason::OriginalUnwind
            };
            self.inner.fault(&mut state, activation, reason);
        } else if !self.finished {
            state.permanently_retained = true;
            self.inner.close(&mut state, T2StopReason::OriginalUnwind);
        }
        if let Some(slot) = self.source_thread_slot {
            state.source_threads[slot].active -= 1;
        } else {
            state.untracked_active -= 1;
        }
        state.source_active -= 1;
        drop(state);
        self.inner.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn admission_unwind_unlocks_before_entry_cleanup() {
        let (finished_tx, finished_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let wrapper = T2FakeWrapper::with_clock(
                T2FakeConfig {
                    enabled: true,
                    session_id: "admission_unwind".into(),
                    original_sha256: SUPPORTED_TITLE_SHA256,
                    mapped_original_sha256: SUPPORTED_TITLE_SHA256,
                    expected_loaded_base: PREFERRED_BASE,
                    actual_loaded_base: PREFERRED_BASE,
                    mapped_site_bytes: SUPPORTED_TITLE_ENTRY_BYTES.to_vec(),
                    saved_title_tls_index: Some(7),
                    budget: T2Budget::default(),
                },
                SyntheticClock::default(),
            )
            .unwrap();
            wrapper.install().unwrap();
            let unwind = catch_unwind(AssertUnwindSafe(|| {
                let admission = EntryAdmission::new(&wrapper.inner).unwrap();
                assert_eq!(admission.state.as_ref().unwrap().source_active, 1);
                panic!("unwind while admission owns the state mutex");
            }));
            assert!(unwind.is_err());
            finished_tx.send(wrapper.snapshot()).unwrap();
        });
        let snapshot = finished_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("admission cleanup did not release its state mutex");
        worker.join().unwrap();
        assert_eq!(snapshot.source_active, 0);
        assert_eq!(snapshot.source_untracked_active, 0);
        assert_eq!(snapshot.observation_active, 0);
        assert_eq!(snapshot.entry_count, 0);
        assert_eq!(snapshot.return_count, 0);
        assert_eq!(snapshot.stop_reason, Some(T2StopReason::OriginalUnwind));
        assert!(snapshot.permanently_retained);
        assert!(snapshot.resident_root_retained);
        assert!(!snapshot.released);
    }
}
