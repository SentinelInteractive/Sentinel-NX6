//! Host-private one-call policy and observer-gated lease construction.
//!
//! The diagnostic observer is not a qualified issuer. Independent live context,
//! phase, executable ownership and stability proofs are still absent. The C
//! boundary contains access violations only on Windows x64 MSVC.
//! Equal global samples do not prove a live stability interval or exclude ABA.

#![expect(
    dead_code,
    reason = "T3 remains private and live T2 admission is unproven"
)]
#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::Duration;

use sentinel_plugin_abi::NativeCtx;
use sentinel_plugin_abi::managed_native::NativeCallStatus;

use crate::host_getter::{
    AV_BOUNDARY_COMPILED, BlockReason, ImageClaim, LeaseState, Options, Receipt,
};
use crate::{RetainReason, SUPPORTED_TITLE_SHA256, SyntheticClock, TitleSha256, UnloadOutcome};

const GETTER_RVA: u64 = crate::host_getter::GETTER_RVA;
const GLOBAL_RVA: u64 = crate::host_getter::GLOBAL_RVA;
const RET_SENTINEL: u64 = 0x5E17_5E17_5E17_5E17;
const LEFT_CANARY: u64 = 0xCA11_CA11_CA11_CA11;
const RIGHT_CANARY: u64 = 0xCA22_CA22_CA22_CA22;

// The historical ABI passes the independently leased context in RDX.
type TitleGetter = unsafe extern "system" fn(*mut NativeCtx, *mut c_void);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Permit {
    Unused,
    Committed,
    FinishedClean,
    FaultedOrUnknown,
}

/// A saved loader index, distinct from an absent index. Zero remains valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SavedTlsIndex(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub(crate) session: u64,
    pub(crate) generation: u64,
    pub(crate) activation: u64,
    pub(crate) callback: u64,
    // An opaque token, never a named or asserted production phase.
    pub(crate) phase: u64,
    pub(crate) tid: u32,
    pub(crate) thread_birth: u64,
    pub(crate) original_sha256: TitleSha256,
    pub(crate) mapped_original_sha256: TitleSha256,
    pub(crate) title_base: u64,
    pub(crate) native_base: Option<u64>,
    pub(crate) saved_index: Option<SavedTlsIndex>,
    pub(crate) script_context: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QualifiedCounter {
    pub(crate) index: u32,
    pub(crate) value: u32,
    pub(crate) writable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TlsSnapshot {
    pub(crate) block: u64,
    pub(crate) initialized_08: Option<u64>,
    pub(crate) plus_1470: u64,
    pub(crate) object_3988: Option<u32>,
    pub(crate) plus_1478: u64,
    pub(crate) counter: Option<QualifiedCounter>,
    pub(crate) depth: Option<u32>,
    pub(crate) pc_b2c: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Observation {
    pub(crate) binding: Binding,
    pub(crate) context_oracle: u64,
    pub(crate) tls: Option<TlsSnapshot>,
    pub(crate) global_dword: Option<u32>,
    pub(crate) site_matches: bool,
    pub(crate) executable_start: u64,
    pub(crate) executable_end: u64,
    pub(crate) nested: bool,
}

enum LeaseAuthority<'a> {
    Live(&'a ObserverAuthority),
    #[cfg(test)]
    Synthetic,
}

impl LeaseAuthority<'_> {
    fn is_proven(&self) -> bool {
        match self {
            Self::Live(observer) => observer.qualified && observer.live.get(),
            #[cfg(test)]
            Self::Synthetic => true,
        }
    }

    fn observer(&self) -> Option<&ObserverAuthority> {
        match self {
            Self::Live(observer) => Some(observer),
            #[cfg(test)]
            Self::Synthetic => None,
        }
    }
}

struct Lease<'a> {
    authority: LeaseAuthority<'a>,
    binding: Binding,
    tls: TlsSnapshot,
    live: &'a Cell<bool>,
    thread: ThreadId,
    valid_from: Duration,
    valid_until: Duration,
    nested: bool,
    captured: Option<Observation>,
    _calling_thread_only: PhantomData<Rc<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    ScalarGetter,
    #[cfg(test)]
    Unknown,
    #[cfg(test)]
    RawRva(u64),
    #[cfg(test)]
    CallerContext(u64),
}

/// In-memory private call storage, not a wire record or evidence schema.
pub(crate) struct Request {
    action: Action,
    argument_count: u32,
    return_count: u32,
    returns: [u64; 8],
    status: NativeCallStatus,
    started: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GuardedReturn {
    left: u64,
    value: [u64; 1],
    right: u64,
}

struct Storage {
    before: Observation,
    after: Option<Observation>,
    after_restore: Option<Observation>,
    returns: GuardedReturn,
}

#[derive(Clone, Copy, Debug)]
struct Snapshot {
    permit: Permit,
    admission_open: bool,
    commitments: u64,
    native_entries: u64,
    normal_returns: u64,
    completions: u64,
    active_source: usize,
    active_callback: usize,
    active_native: usize,
    fence_drains: u64,
    release_commits: u64,
    storage_retained: bool,
    root_retained: bool,
    source_fenced: bool,
}

struct State {
    snapshot: Snapshot,
    storage: Option<Arc<Mutex<Storage>>>,
    preparing_threads: Vec<ThreadId>,
}

struct Inner {
    designated: Binding,
    clock: SyntheticClock,
    state: Mutex<State>,
    root: Mutex<Option<Arc<Inner>>>,
}

#[derive(Clone)]
pub(crate) struct Experiment {
    inner: Arc<Inner>,
}

/// A qualified live observation provider remains unimplemented. Observations
/// must stay valid across entry; restoration may touch only host-owned state.
pub(crate) trait Boundary {
    // Each read must preserve its own instrumentation-owned host error state.
    fn observe(&mut self) -> Observation;
    fn after_commit(&mut self);
    fn invoke(&mut self, invocation: &mut Invocation<'_>);
    fn restore_host(&mut self) -> bool;
}

/// Host-owned adapter for a separately qualified observation provider. It is
/// deliberately unwired: no diagnostic observer creates or calls this value.
pub(crate) struct NativeBoundary<O> {
    observe: O,
}

impl<O: FnMut() -> Observation> NativeBoundary<O> {
    /// # Safety
    /// The provider must preserve host error state and measure every field for
    /// the current activation. All qualification and process-lifetime mapping
    /// obligations of `ObserverQualification::from_independent_proof` apply.
    /// Only the exact checked scalar getter is callable through this adapter.
    pub(crate) unsafe fn new(observe: O) -> Self {
        Self { observe }
    }
}

impl<O: FnMut() -> Observation> Boundary for NativeBoundary<O> {
    fn observe(&mut self) -> Observation {
        (self.observe)()
    }
    fn after_commit(&mut self) {}
    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        invocation.boundary_returned = false;
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        {
            // The executor resolved this fixed address from the qualified base
            // and checked its executable range before committing the token.
            let function: TitleGetter = unsafe { std::mem::transmute(invocation.target as usize) };
            unsafe {
                invocation.call_through_av_boundary(function);
            }
        }
    }
    fn restore_host(&mut self) -> bool {
        true
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

impl Request {
    pub(crate) fn getter() -> Self {
        Self {
            action: Action::ScalarGetter,
            argument_count: 0,
            return_count: 1,
            returns: [0xC0FF_EE11_2233_4455; 8],
            status: NativeCallStatus::NotReady,
            started: false,
        }
    }

    pub(crate) fn result(&self) -> (NativeCallStatus, bool, [u64; 8]) {
        (self.status, self.started, self.returns)
    }
}

impl Experiment {
    pub(crate) fn new(designated: Binding, clock: SyntheticClock) -> Self {
        Self {
            inner: Arc::new(Inner {
                designated,
                clock,
                state: Mutex::new(State {
                    snapshot: Snapshot {
                        permit: Permit::Unused,
                        admission_open: true,
                        commitments: 0,
                        native_entries: 0,
                        normal_returns: 0,
                        completions: 0,
                        active_source: 0,
                        active_callback: 0,
                        active_native: 0,
                        fence_drains: 0,
                        release_commits: 0,
                        storage_retained: false,
                        root_retained: false,
                        source_fenced: false,
                    },
                    storage: None,
                    preparing_threads: Vec::new(),
                }),
                root: Mutex::new(None),
            }),
        }
    }

    fn snapshot(&self) -> Snapshot {
        lock(&self.inner.state).snapshot
    }

    fn close(&self) {
        lock(&self.inner.state).snapshot.admission_open = false;
    }

    fn unload(&self) -> UnloadOutcome {
        let mut state = lock(&self.inner.state);
        state.snapshot.admission_open = false;
        if state.snapshot.release_commits != 0 {
            return UnloadOutcome::AlreadyReleased;
        }
        if !state.snapshot.source_fenced
            || state.snapshot.active_source != 0
            || state.snapshot.active_callback != 0
            || state.snapshot.active_native != 0
            || state.snapshot.permit == Permit::FaultedOrUnknown
        {
            return UnloadOutcome::Retained(RetainReason::SourceNotFenced);
        }
        state.snapshot.release_commits += 1;
        state.snapshot.storage_retained = false;
        state.snapshot.root_retained = false;
        let storage = state.storage.take();
        let root = lock(&self.inner.root).take();
        drop(state);
        drop(storage);
        drop(root);
        UnloadOutcome::Released
    }

    #[cfg(test)]
    fn fake_qualified_fence_and_drain(&self) -> bool {
        let mut state = lock(&self.inner.state);
        let counts = &mut state.snapshot;
        if counts.admission_open
            || counts.source_fenced
            || counts.active_source != 0
            || counts.active_callback != 0
            || counts.active_native != 0
            || !matches!(counts.permit, Permit::Unused | Permit::FinishedClean)
        {
            return false;
        }
        counts.source_fenced = true;
        counts.fence_drains += 1;
        true
    }

    fn validate_identity(&self, lease: &Lease<'_>) -> Result<(), NativeCallStatus> {
        if !lease.authority.is_proven() {
            return Err(NativeCallStatus::NotReady);
        }
        let expected = self.inner.designated;
        let claimed = lease.binding;
        let now = self.inner.clock.now();
        if !lease.live.get()
            || now < lease.valid_from
            || now >= lease.valid_until
            || claimed.session == 0
            || claimed.generation == 0
            || claimed.activation == 0
            || claimed.callback == 0
            || (
                claimed.session,
                claimed.generation,
                claimed.activation,
                claimed.callback,
            ) != (
                expected.session,
                expected.generation,
                expected.activation,
                expected.callback,
            )
        {
            return Err(NativeCallStatus::StaleRequest);
        }
        if let Some(observer) = lease.authority.observer() {
            if !observer.issued.get()
                || observer.thread != lease.thread
                || observer.valid_from != lease.valid_from
                || observer.valid_until != lease.valid_until
                || lease.captured.is_none()
                || observer.current.get() != lease.captured
            {
                return Err(NativeCallStatus::StaleRequest);
            }
        }
        if thread::current().id() != lease.thread
            || claimed.tid == 0
            || claimed.tid != expected.tid
            || claimed.thread_birth == 0
            || claimed.thread_birth != expected.thread_birth
        {
            return Err(NativeCallStatus::WrongThread);
        }
        if lease.nested || claimed.phase == 0 || claimed.phase != expected.phase {
            return Err(NativeCallStatus::NotReady);
        }
        if expected.original_sha256 != SUPPORTED_TITLE_SHA256
            || expected.mapped_original_sha256 != SUPPORTED_TITLE_SHA256
            || claimed.original_sha256 != SUPPORTED_TITLE_SHA256
            || claimed.mapped_original_sha256 != SUPPORTED_TITLE_SHA256
            || expected.title_base == 0
            || claimed.title_base != expected.title_base
        {
            return Err(NativeCallStatus::BuildMismatch);
        }
        if claimed.native_base.is_none_or(|base| base == 0)
            || claimed.native_base != expected.native_base
        {
            return Err(NativeCallStatus::NotReady);
        }
        let Some(SavedTlsIndex(index)) = claimed.saved_index else {
            return Err(NativeCallStatus::NotReady);
        };
        if index == u32::MAX
            || claimed.saved_index != expected.saved_index
            || claimed.script_context == 0
            || claimed.script_context != expected.script_context
        {
            return Err(NativeCallStatus::NotReady);
        }
        Ok(())
    }

    fn validate_lease(
        &self,
        lease: &Lease<'_>,
        observed: &Observation,
    ) -> Result<(u64, u64), NativeCallStatus> {
        self.validate_identity(lease)?;
        if lease.captured.is_some_and(|captured| captured != *observed) {
            return Err(NativeCallStatus::NotReady);
        }
        let claimed = lease.binding;
        let actual = observed.binding;
        if (
            actual.session,
            actual.generation,
            actual.activation,
            actual.callback,
        ) != (
            claimed.session,
            claimed.generation,
            claimed.activation,
            claimed.callback,
        ) {
            return Err(NativeCallStatus::StaleRequest);
        }
        if actual.tid != claimed.tid || actual.thread_birth != claimed.thread_birth {
            return Err(NativeCallStatus::WrongThread);
        }
        if actual.phase != claimed.phase {
            return Err(NativeCallStatus::NotReady);
        }
        if actual.original_sha256 != claimed.original_sha256
            || actual.mapped_original_sha256 != claimed.mapped_original_sha256
            || actual.title_base != claimed.title_base
            || !observed.site_matches
        {
            return Err(NativeCallStatus::BuildMismatch);
        }
        if actual.native_base != claimed.native_base
            || actual.saved_index != claimed.saved_index
            || actual.script_context != claimed.script_context
            || observed.context_oracle != claimed.script_context
        {
            return Err(NativeCallStatus::NotReady);
        }
        let tls = lease.tls;
        if observed.tls != Some(tls)
            || tls.block == 0
            || tls.initialized_08.is_none_or(|flag| flag == 0)
            || tls.plus_1470 == 0
            || tls.plus_1478 == 0
            || tls.object_3988.is_none()
            || tls
                .counter
                .is_none_or(|counter| !counter.writable || Some(counter.index) != tls.object_3988)
            || observed.global_dword.is_none()
            || observed.nested
        {
            return Err(NativeCallStatus::NotReady);
        }
        let target = claimed
            .title_base
            .checked_add(GETTER_RVA)
            .ok_or(NativeCallStatus::NotReady)?;
        let global = claimed
            .title_base
            .checked_add(GLOBAL_RVA)
            .filter(|address| address.checked_add(4).is_some())
            .ok_or(NativeCallStatus::NotReady)?;
        if observed.executable_start > target || target >= observed.executable_end {
            return Err(NativeCallStatus::NotReady);
        }
        Ok((target, global))
    }

    fn fault(&self) {
        let mut state = lock(&self.inner.state);
        state.snapshot.permit = Permit::FaultedOrUnknown;
        state.snapshot.admission_open = false;
        // A returned Rust frame or an elapsed deadline is not a cleanup proof.
        // Leave source/callback/native obligations, storage and root untouched.
    }

    fn execute<B: Boundary>(
        &self,
        lease: &Lease<'_>,
        boundary: &mut B,
        request: &mut Request,
        deadline: Duration,
    ) -> NativeCallStatus {
        request.started = false;
        request.status = NativeCallStatus::NotReady;
        let result = self.execute_inner(lease, boundary, request, deadline);
        if result != NativeCallStatus::Ok {
            request.status = result;
        }
        result
    }

    fn execute_inner<B: Boundary>(
        &self,
        lease: &Lease<'_>,
        boundary: &mut B,
        request: &mut Request,
        deadline: Duration,
    ) -> NativeCallStatus {
        if !matches!(request.action, Action::ScalarGetter) {
            return NativeCallStatus::InvalidArgument;
        }
        if request.argument_count != 0 || request.return_count != 1 {
            return NativeCallStatus::BadSignature;
        }
        // Close and irreversible native commitment share this gate. Lease
        // issuance/callback admission are separate, already-live obligations.
        {
            let state = lock(&self.inner.state);
            if state.snapshot.permit != Permit::Unused {
                return NativeCallStatus::Duplicate;
            }
            if state.preparing_threads.contains(&thread::current().id()) {
                return NativeCallStatus::NotReady;
            }
            if !state.snapshot.admission_open || state.snapshot.source_fenced {
                return NativeCallStatus::StaleRequest;
            }
        }
        if lease
            .authority
            .observer()
            .is_some_and(|authority| authority.commitment.load(Ordering::Acquire))
        {
            return NativeCallStatus::Duplicate;
        }
        #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
        if lease.authority.observer().is_some() {
            return NativeCallStatus::NotReady;
        }
        // Reject copied lease identity mismatches before any title observation.
        if let Err(status) = self.validate_identity(lease) {
            return status;
        }
        if self.inner.clock.now() >= deadline {
            return NativeCallStatus::TimedOut;
        }
        let mut preparation = {
            let mut state = lock(&self.inner.state);
            if state.snapshot.permit != Permit::Unused {
                return NativeCallStatus::Duplicate;
            }
            if !state.snapshot.admission_open || state.snapshot.source_fenced {
                return NativeCallStatus::StaleRequest;
            }
            let preparation_thread = thread::current().id();
            if state.preparing_threads.contains(&preparation_thread) {
                return NativeCallStatus::NotReady;
            }
            state.preparing_threads.push(preparation_thread);
            state.snapshot.active_source += 1;
            state.snapshot.active_callback += 1;
            state.snapshot.root_retained = true;
            *lock(&self.inner.root) = Some(Arc::clone(&self.inner));
            Preparation {
                experiment: self,
                transferred_or_uncertain: false,
                thread: preparation_thread,
            }
        };
        let before = match catch_unwind(AssertUnwindSafe(|| boundary.observe())) {
            Ok(before) => before,
            Err(payload) => {
                std::mem::forget(payload);
                self.close();
                if !restore_host(boundary) {
                    preparation.transferred_or_uncertain = true;
                }
                return NativeCallStatus::Fault;
            }
        };
        let (target, global_address) = match self.validate_lease(lease, &before) {
            Ok(resolved) => resolved,
            Err(status) => return status,
        };
        if self.inner.clock.now() >= deadline {
            return NativeCallStatus::TimedOut;
        }
        let Some(global_dword) = before.global_dword else {
            return NativeCallStatus::NotReady;
        };
        let expected_value = (global_dword as i32 as i64) as u64;
        let storage_arc = Arc::new(Mutex::new(Storage {
            before,
            after: None,
            after_restore: None,
            returns: GuardedReturn {
                left: LEFT_CANARY,
                value: [RET_SENTINEL],
                right: RIGHT_CANARY,
            },
        }));
        let mut state = lock(&self.inner.state);
        if state.snapshot.permit != Permit::Unused {
            return NativeCallStatus::Duplicate;
        }
        if !state.snapshot.admission_open || state.snapshot.source_fenced {
            return NativeCallStatus::StaleRequest;
        }
        if let Err(status) = self.validate_identity(lease) {
            return status;
        }
        if self.inner.clock.now() >= deadline {
            return NativeCallStatus::TimedOut;
        }
        if lease.authority.observer().is_some_and(|authority| {
            authority
                .commitment
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        }) {
            return NativeCallStatus::Duplicate;
        }
        state.storage = Some(Arc::clone(&storage_arc));
        *lock(&self.inner.root) = Some(Arc::clone(&self.inner));
        state.snapshot.permit = Permit::Committed;
        state.snapshot.commitments += 1;
        // Transfer this separately admitted callback/source obligation into
        // the irreversible commitment without changing either active count.
        // These policy obligations are not resident logger counters.
        preparation.transferred_or_uncertain = true;
        state
            .preparing_threads
            .retain(|tid| *tid != preparation.thread);
        state.snapshot.storage_retained = true;
        state.snapshot.root_retained = true;
        let mut commitment = Commitment {
            experiment: self,
            resolved: false,
        };
        drop(state);

        // No gate is held over this boundary or the native entry. Losing a
        // post-commit check spends the permit even when no target was entered.
        let prepared = catch_unwind(AssertUnwindSafe(|| {
            boundary.after_commit();
            let current = boundary.observe();
            if self.inner.clock.now() >= deadline {
                Err(NativeCallStatus::TimedOut)
            } else if self.validate_lease(lease, &current).is_err() || current != before {
                Err(NativeCallStatus::Fault)
            } else {
                Ok(())
            }
        }));
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(payload) => {
                std::mem::forget(payload);
                Err(NativeCallStatus::Fault)
            }
        };
        if let Err(status) = prepared {
            let _ = restore_host(boundary);
            return status;
        }
        {
            let mut state = lock(&self.inner.state);
            state.snapshot.native_entries += 1;
            state.snapshot.active_native = 1;
        }
        request.started = true;
        let mut storage = lock(&storage_arc);
        let expected_ctx = NativeCtx {
            args: std::ptr::null_mut(),
            ret: storage.returns.value.as_mut_ptr(),
            arg_count: 0,
            ret_count: 1,
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut invocation = Invocation {
                target_rva: GETTER_RVA,
                target,
                global_address,
                native_ctx: expected_ctx,
                script_context_rdx: lease.binding.script_context as usize as *mut c_void,
                returns: &mut storage.returns,
                boundary_returned: true,
            };
            boundary.invoke(&mut invocation);
            let intact = invocation.native_ctx == expected_ctx
                && invocation.target_rva == GETTER_RVA
                && invocation.target == target
                && invocation.global_address == global_address
                && invocation.script_context_rdx as usize as u64 == lease.binding.script_context;
            (intact, invocation.boundary_returned)
        }));
        let context_intact = match result {
            Ok((_, false)) => {
                let _ = restore_host(boundary);
                return NativeCallStatus::Fault;
            }
            Ok((intact, true)) => {
                lock(&self.inner.state).snapshot.normal_returns += 1;
                intact
            }
            Err(payload) => {
                // Destruction of an arbitrary panic payload may itself panic.
                // Retention is deliberate; this is not a native SEH boundary.
                std::mem::forget(payload);
                let _ = restore_host(boundary);
                return NativeCallStatus::Fault;
            }
        };
        let after = catch_unwind(AssertUnwindSafe(|| boundary.observe()));
        let after = match after {
            Ok(after) => after,
            Err(payload) => {
                std::mem::forget(payload);
                let _ = restore_host(boundary);
                return NativeCallStatus::Fault;
            }
        };
        storage.after = Some(after);
        let restored = restore_host(boundary);
        let final_observation = match catch_unwind(AssertUnwindSafe(|| boundary.observe())) {
            Ok(observed) => observed,
            Err(payload) => {
                std::mem::forget(payload);
                return NativeCallStatus::Fault;
            }
        };
        storage.after_restore = Some(final_observation);
        if self.inner.clock.now() >= deadline {
            return NativeCallStatus::TimedOut;
        }
        if !restored
            || !context_intact
            || self.validate_lease(lease, &after).is_err()
            || before != after
            || after != final_observation
            || storage.returns.left != LEFT_CANARY
            || storage.returns.right != RIGHT_CANARY
            || storage.returns.value[0] != expected_value
        {
            return NativeCallStatus::Fault;
        }
        // No title TLS fields are restored or written. In particular, natural
        // original-wrapper changes are part of `before`, never rolled back.
        let value = storage.returns.value[0];
        drop(storage);
        // Keep state ownership until the local storage reference is gone, then
        // publish under the same gate before declaring callback quiescence.
        drop(storage_arc);
        {
            let mut state = lock(&self.inner.state);
            request.returns = [0; 8];
            request.returns[0] = value;
            request.status = NativeCallStatus::Ok;
            commitment.resolved = true;
            state.snapshot.permit = Permit::FinishedClean;
            state.snapshot.completions += 1;
            state.snapshot.active_native -= 1;
            state.snapshot.active_callback -= 1;
            state.snapshot.active_source -= 1;
        }
        NativeCallStatus::Ok
    }

    #[cfg(test)]
    fn call_mock<F, C>(
        &self,
        lease: &Lease<'_>,
        environment: &mut FakeEnvironment,
        request: &mut Request,
        deadline: Duration,
        after_commit: C,
        native: F,
    ) -> NativeCallStatus
    where
        C: FnOnce(&mut FakeEnvironment),
        F: FnOnce(&mut MockInvocation<'_>, &mut FakeEnvironment),
    {
        let saved_host = environment.host;
        self.execute(
            lease,
            &mut MockBoundary {
                environment,
                saved_host,
                after_commit: Some(after_commit),
                native: Some(native),
            },
            request,
            deadline,
        )
    }
}

struct Commitment<'a> {
    experiment: &'a Experiment,
    resolved: bool,
}

struct Preparation<'a> {
    experiment: &'a Experiment,
    transferred_or_uncertain: bool,
    thread: ThreadId,
}

impl Drop for Preparation<'_> {
    fn drop(&mut self) {
        if !self.transferred_or_uncertain {
            let mut state = lock(&self.experiment.inner.state);
            state.preparing_threads.retain(|tid| *tid != self.thread);
            state.snapshot.active_callback -= 1;
            state.snapshot.active_source -= 1;
            if state.snapshot.permit == Permit::Unused
                && state.snapshot.active_source == 0
                && state.snapshot.active_callback == 0
                && state.snapshot.active_native == 0
                && state.storage.is_none()
            {
                state.snapshot.root_retained = false;
                let root = lock(&self.experiment.inner.root).take();
                drop(state);
                drop(root);
            }
        }
    }
}

impl Drop for Commitment<'_> {
    fn drop(&mut self) {
        if !self.resolved {
            self.experiment.fault();
        }
    }
}

fn restore_host(boundary: &mut impl Boundary) -> bool {
    match catch_unwind(AssertUnwindSafe(|| boundary.restore_host())) {
        Ok(restored) => restored,
        Err(payload) => {
            std::mem::forget(payload);
            false
        }
    }
}

#[cfg(test)]
struct MockBoundary<'a, C, F> {
    environment: &'a mut FakeEnvironment,
    saved_host: HostState,
    after_commit: Option<C>,
    native: Option<F>,
}

#[cfg(test)]
impl<C, F> Boundary for MockBoundary<'_, C, F>
where
    C: FnOnce(&mut FakeEnvironment),
    F: FnOnce(&mut MockInvocation<'_>, &mut FakeEnvironment),
{
    fn observe(&mut self) -> Observation {
        self.environment.observed
    }

    fn after_commit(&mut self) {
        (self.after_commit.take().expect("one commitment boundary"))(self.environment);
    }

    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        (self.native.take().expect("one mock entry"))(invocation, self.environment);
    }

    fn restore_host(&mut self) -> bool {
        if self.environment.restore_fails {
            return false;
        }
        // Reverse the acquisition order: last status, then last error. These
        // are fixture scalars only; title TLS is never written or copied back.
        self.environment.host.last_status = self.saved_host.last_status;
        self.environment.host.last_error = self.saved_host.last_error;
        self.environment.host == self.saved_host
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HostState {
    last_error: u32,
    last_status: u32,
}

#[cfg(test)]
struct FakeEnvironment {
    observed: Observation,
    host: HostState,
    restore_fails: bool,
}

#[cfg(test)]
impl FakeEnvironment {
    fn lease<'a>(&self, live: &'a Cell<bool>) -> Lease<'a> {
        Lease {
            authority: LeaseAuthority::Synthetic,
            binding: self.observed.binding,
            tls: self.observed.tls.expect("fixture TLS"),
            live,
            thread: thread::current().id(),
            valid_from: Duration::ZERO,
            valid_until: Duration::from_secs(60),
            nested: false,
            captured: None,
            _calling_thread_only: PhantomData,
        }
    }
}

pub(crate) struct Invocation<'a> {
    target_rva: u64,
    target: u64,
    global_address: u64,
    native_ctx: NativeCtx,
    script_context_rdx: *mut c_void,
    returns: &'a mut GuardedReturn,
    boundary_returned: bool,
}

impl Invocation<'_> {
    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    unsafe fn call_through_av_boundary(&mut self, function: TitleGetter) {
        self.boundary_returned = false;
        self.boundary_returned = unsafe {
            crate::native_fault::call(function, &mut self.native_ctx, self.script_context_rdx)
        };
    }
}

#[cfg(test)]
type MockInvocation<'a> = Invocation<'a>;

pub(crate) struct ObserverAuthority {
    current: Cell<Option<Observation>>,
    live: Cell<bool>,
    issued: Cell<bool>,
    qualified: bool,
    commitment: Arc<AtomicBool>,
    thread: ThreadId,
    valid_from: Duration,
    valid_until: Duration,
    _calling_thread_only: PhantomData<Rc<()>>,
}

/// Evidence identities refer to independent qualification records, never to a
/// diagnostic capture. The unsafe issuer owns verification of their contents.
pub(crate) struct IndependentObserverProof {
    pub(crate) mapped_identity: u64,
    pub(crate) context_lifetime: u64,
    pub(crate) tls_fields: u64,
    pub(crate) phase_and_thread: u64,
    pub(crate) source_fence: u64,
    pub(crate) av_boundary: u64,
    pub(crate) global_stability: u64,
}

pub(crate) struct ObserverQualification {
    current: Observation,
    valid_from: Duration,
    valid_until: Duration,
    thread: ThreadId,
    activated: Cell<bool>,
    commitment: Arc<AtomicBool>,
    _calling_thread_only: PhantomData<Rc<()>>,
}

impl ObserverQualification {
    /// # Safety
    /// Each evidence identity must name an independently reviewed proof for this
    /// exact binding: mapped image, live context and TLS ownership, measured
    /// thread/phase, source fence, AV boundary, and getter stability throughout
    /// the interval. Repeated or equal samples are not such a proof. The host
    /// must revoke before the context can expire, drive the supplied clock from
    /// a qualified monotonic source, and retain every executable mapping for
    /// the process lifetime after an uncertain call. The Arc root below owns
    /// host storage; it is not an HMODULE pin. These functions currently reside
    /// in the statically linked host executable and tests.
    /// No diagnostic capture type can create this qualification.
    pub(crate) unsafe fn from_independent_proof(
        current: Observation,
        valid_from: Duration,
        valid_until: Duration,
        proof: IndependentObserverProof,
    ) -> Result<Self, NativeCallStatus> {
        if valid_from >= valid_until
            || [
                proof.mapped_identity,
                proof.context_lifetime,
                proof.tls_fields,
                proof.phase_and_thread,
                proof.source_fence,
                proof.av_boundary,
                proof.global_stability,
            ]
            .contains(&0)
        {
            return Err(NativeCallStatus::NotReady);
        }
        Ok(Self {
            current,
            valid_from,
            valid_until,
            thread: thread::current().id(),
            activated: Cell::new(false),
            commitment: Arc::new(AtomicBool::new(false)),
            _calling_thread_only: PhantomData,
        })
    }
}

impl ObserverAuthority {
    pub(crate) fn diagnostic() -> Self {
        Self {
            current: Cell::new(None),
            live: Cell::new(false),
            issued: Cell::new(false),
            qualified: false,
            commitment: Arc::new(AtomicBool::new(false)),
            thread: thread::current().id(),
            valid_from: Duration::ZERO,
            valid_until: Duration::ZERO,
            _calling_thread_only: PhantomData,
        }
    }

    pub(crate) fn revoke(&self) {
        self.live.set(false);
        self.current.set(None);
    }

    pub(crate) fn begin_activation(
        qualification: &ObserverQualification,
        current: Observation,
        clock: &SyntheticClock,
    ) -> Result<Self, NativeCallStatus> {
        if thread::current().id() != qualification.thread {
            return Err(NativeCallStatus::WrongThread);
        }
        if current != qualification.current
            || clock.now() < qualification.valid_from
            || clock.now() >= qualification.valid_until
        {
            return Err(NativeCallStatus::StaleRequest);
        }
        if qualification.activated.replace(true) {
            return Err(NativeCallStatus::Duplicate);
        }
        Ok(Self {
            current: Cell::new(Some(current)),
            live: Cell::new(true),
            issued: Cell::new(false),
            qualified: true,
            commitment: Arc::clone(&qualification.commitment),
            thread: qualification.thread,
            valid_from: qualification.valid_from,
            valid_until: qualification.valid_until,
            _calling_thread_only: PhantomData,
        })
    }

    #[cfg(test)]
    fn qualified_fixture(
        current: Observation,
        valid_from: Duration,
        valid_until: Duration,
    ) -> Self {
        // These records prove a synthetic fixture only. No title is observed.
        let qualification = unsafe {
            ObserverQualification::from_independent_proof(
                current,
                valid_from,
                valid_until,
                IndependentObserverProof {
                    mapped_identity: 1,
                    context_lifetime: 2,
                    tls_fields: 3,
                    phase_and_thread: 4,
                    source_fence: 5,
                    av_boundary: 6,
                    global_stability: 7,
                },
            )
        }
        .unwrap();
        Self::begin_activation(&qualification, current, &SyntheticClock::default()).unwrap()
    }

    #[cfg(test)]
    fn replace_current(&self, current: Observation) {
        self.current.set(Some(current));
    }
}

impl Drop for ObserverAuthority {
    fn drop(&mut self) {
        self.revoke();
    }
}

pub(crate) struct QualifiedT2Lease<'a> {
    lease: Lease<'a>,
}

impl<'a> QualifiedT2Lease<'a> {
    pub(crate) fn new(
        observer: &'a ObserverAuthority,
        observed: Observation,
        clock: &SyntheticClock,
    ) -> Result<Self, NativeCallStatus> {
        if !observer.qualified || !observer.live.get() {
            return Err(NativeCallStatus::NotReady);
        }
        if observer.issued.get() {
            return Err(NativeCallStatus::Duplicate);
        }
        if thread::current().id() != observer.thread {
            return Err(NativeCallStatus::WrongThread);
        }
        if clock.now() < observer.valid_from
            || clock.now() >= observer.valid_until
            || observer.current.get() != Some(observed)
        {
            return Err(NativeCallStatus::StaleRequest);
        }
        let tls = observed.tls.ok_or(NativeCallStatus::NotReady)?;
        let lease = Lease {
            authority: LeaseAuthority::Live(observer),
            binding: observed.binding,
            tls,
            live: &observer.live,
            thread: observer.thread,
            valid_from: observer.valid_from,
            valid_until: observer.valid_until,
            nested: observed.nested,
            captured: Some(observed),
            _calling_thread_only: PhantomData,
        };
        // Run the same complete binding/TLS/target validation as the executor,
        // before minting. The authority token is consumed only on success.
        let designation = Experiment::new(observed.binding, clock.clone());
        observer.issued.set(true);
        if let Err(error) = designation.validate_lease(&lease, &observed) {
            observer.issued.set(false);
            return Err(error);
        }
        Ok(Self { lease })
    }
}

pub(crate) fn call_once(
    experiment: &Experiment,
    lease: Option<&QualifiedT2Lease<'_>>,
    boundary: &mut impl Boundary,
    request: &mut Request,
    deadline: Duration,
) -> NativeCallStatus {
    match lease {
        None => NativeCallStatus::NotReady,
        Some(lease) => experiment.execute(&lease.lease, boundary, request, deadline),
    }
}

/// Checks copied host metadata and a privately issued lease without observing
/// title memory. The diagnostic latch is distinct from native commitment: a dry
/// run spends only this latch, never the experiment's native permit.
fn validate_getter_diagnostic(
    attempted: &AtomicBool,
    options: &Options,
    image: ImageClaim,
    experiment: Option<&Experiment>,
    lease: Option<&QualifiedT2Lease<'_>>,
    deadline: Duration,
) -> Result<Receipt, Receipt> {
    let mut receipt = Receipt {
        status: NativeCallStatus::NotReady,
        dry_run: options.dry_run(),
        target: None,
        global: None,
        lease: LeaseState::Unavailable,
        boundary_compiled: AV_BOUNDARY_COMPILED,
        reason: BlockReason::MissingQualification,
        started: false,
    };
    let reject = |mut receipt: Receipt, status, reason| {
        receipt.status = status;
        receipt.reason = reason;
        Err(receipt)
    };
    if attempted
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return reject(
            receipt,
            NativeCallStatus::Duplicate,
            BlockReason::AlreadyAttempted,
        );
    }
    if !options.observer_requested() {
        return reject(
            receipt,
            NativeCallStatus::NotReady,
            BlockReason::MissingObserver,
        );
    }
    if image.original_sha256 != SUPPORTED_TITLE_SHA256 {
        return reject(
            receipt,
            NativeCallStatus::BuildMismatch,
            BlockReason::OriginalHashMismatch,
        );
    }
    if image.mapped_original_sha256 != SUPPORTED_TITLE_SHA256 {
        return reject(
            receipt,
            NativeCallStatus::BuildMismatch,
            BlockReason::MappingIdentityMismatch,
        );
    }
    if image.target_rva != GETTER_RVA {
        return reject(
            receipt,
            NativeCallStatus::InvalidArgument,
            BlockReason::WrongTarget,
        );
    }
    if image.title_base == 0 {
        return reject(
            receipt,
            NativeCallStatus::BuildMismatch,
            BlockReason::MissingBase,
        );
    }
    let resolved = image
        .title_base
        .checked_add(GETTER_RVA)
        .zip(image.title_base.checked_add(GLOBAL_RVA))
        .filter(|(target, global)| {
            target.checked_add(1).is_some() && global.checked_add(4).is_some()
        });
    let Some((target, global)) = resolved else {
        return reject(
            receipt,
            NativeCallStatus::NotReady,
            BlockReason::AddressOverflow,
        );
    };
    receipt.target = Some(target);
    receipt.global = Some(global);

    // A captured observation is historical host storage. Rechecking it never
    // calls the provider; a real call must still take fresh boundary samples.
    if let (Some(experiment), Some(qualified)) = (experiment, lease) {
        receipt.lease = LeaseState::Rejected;
        let snapshot = experiment.snapshot();
        if snapshot.permit != Permit::Unused
            || qualified
                .lease
                .authority
                .observer()
                .is_some_and(|authority| authority.commitment.load(Ordering::Acquire))
        {
            return reject(
                receipt,
                NativeCallStatus::Duplicate,
                BlockReason::AlreadyAttempted,
            );
        }
        if !snapshot.admission_open || snapshot.source_fenced {
            return reject(
                receipt,
                NativeCallStatus::StaleRequest,
                BlockReason::LeaseRejected,
            );
        }
        let binding = qualified.lease.binding;
        if binding.title_base != image.title_base
            || binding.original_sha256 != image.original_sha256
            || binding.mapped_original_sha256 != image.mapped_original_sha256
        {
            return reject(
                receipt,
                NativeCallStatus::BuildMismatch,
                BlockReason::LeaseRejected,
            );
        }
        let Some(captured) = qualified.lease.captured else {
            return reject(
                receipt,
                NativeCallStatus::NotReady,
                BlockReason::LeaseRejected,
            );
        };
        if let Err(status) = experiment.validate_lease(&qualified.lease, &captured) {
            return reject(receipt, status, BlockReason::LeaseRejected);
        }
        if experiment.inner.clock.now() >= deadline {
            return reject(
                receipt,
                NativeCallStatus::TimedOut,
                BlockReason::LeaseRejected,
            );
        }
        receipt.lease = LeaseState::Validated;
    }
    if !AV_BOUNDARY_COMPILED {
        return reject(
            receipt,
            NativeCallStatus::NotReady,
            BlockReason::BoundaryUnavailable,
        );
    }
    if receipt.lease != LeaseState::Validated {
        return reject(
            receipt,
            NativeCallStatus::NotReady,
            BlockReason::MissingQualification,
        );
    }
    if options.dry_run() {
        return reject(receipt, NativeCallStatus::NotReady, BlockReason::DryRun);
    }
    Ok(receipt)
}

/// Public diagnostics have no observation provider and cannot mint a lease or
/// call the getter. Even an internal supplied lease is diagnostic-only here.
pub(crate) fn diagnose_getter(
    attempted: &AtomicBool,
    options: &Options,
    image: ImageClaim,
    experiment: Option<&Experiment>,
    lease: Option<&QualifiedT2Lease<'_>>,
    deadline: Duration,
) -> Receipt {
    match validate_getter_diagnostic(attempted, options, image, experiment, lease, deadline) {
        Ok(mut receipt) => {
            receipt.reason = BlockReason::LiveAdmissionUnavailable;
            receipt
        }
        Err(receipt) => receipt,
    }
}

/// Future internally qualified calls must supply the concrete native adapter.
/// Constructing that adapter and its lease still requires independent proofs;
/// no public diagnostic configuration or capture reaches this function.
fn call_qualified_getter<O: FnMut() -> Observation>(
    attempted: &AtomicBool,
    options: &Options,
    image: ImageClaim,
    experiment: &Experiment,
    lease: &QualifiedT2Lease<'_>,
    boundary: &mut NativeBoundary<O>,
    deadline: Duration,
) -> Result<Request, Receipt> {
    validate_getter_diagnostic(
        attempted,
        options,
        image,
        Some(experiment),
        Some(lease),
        deadline,
    )?;
    let mut request = Request::getter();
    call_once(experiment, Some(lease), boundary, &mut request, deadline);
    Ok(request)
}

#[cfg(test)]
fn call_getter_with_boundary(
    attempted: &AtomicBool,
    options: &Options,
    image: ImageClaim,
    experiment: Option<&Experiment>,
    lease: Option<&QualifiedT2Lease<'_>>,
    boundary: &mut impl Boundary,
    deadline: Duration,
) -> Result<Request, Receipt> {
    let receipt =
        validate_getter_diagnostic(attempted, options, image, experiment, lease, deadline)?;
    let (Some(experiment), Some(lease)) = (experiment, lease) else {
        return Err(receipt);
    };
    let mut request = Request::getter();
    call_once(experiment, Some(lease), boundary, &mut request, deadline);
    Ok(request)
}

#[cfg(test)]
mod tests;
