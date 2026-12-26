use crate::context::{ContextError, ContextGuard, SyntheticContextProvider};
use std::any::Any;
use std::cell::Cell;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickPhase {
    SyntheticOutermostScriptReturn,
    UpdateNotification,
    PostPresentNotification,
    DiagnosticException,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionId(u64);

impl SessionId {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallbackId(u64);

impl CallbackId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Work units are voluntary checkpoints, not a count of native operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetPolicy {
    pub max_work: u32,
    pub max_elapsed: Duration,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        Self {
            max_work: 64,
            max_elapsed: Duration::from_millis(2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockOverflow;

/// A fixture clock for deterministic budget tests. It never schedules work.
#[derive(Clone, Debug, Default)]
pub struct SyntheticClock(Arc<AtomicU64>);

impl SyntheticClock {
    pub fn advance(&self, elapsed: Duration) -> Result<(), ClockOverflow> {
        let nanos = u64::try_from(elapsed.as_nanos()).map_err(|_| ClockOverflow)?;
        self.0
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |now| {
                now.checked_add(nanos)
            })
            .map(|_| ())
            .map_err(|_| ClockOverflow)
    }

    pub fn now(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::SeqCst))
    }
}

enum Clock {
    Host(Instant),
    Synthetic(SyntheticClock),
}

impl Clock {
    fn now(&self) -> Duration {
        match self {
            Self::Host(epoch) => epoch.elapsed(),
            Self::Synthetic(clock) => clock.now(),
        }
    }
}

/// A copied fault code. It carries no plugin-owned object or destructor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallbackFault(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Closed,
    WrongSession,
    WrongThread,
    WrongPhase,
    ExpiredLease,
    StaleActivation,
    Reentrant,
    InvalidContext,
    ContextBusy,
    IdentityExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetCheckpoint {
    Exhausted,
    InvalidLease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchOutcome {
    Completed,
    CallbackFault(CallbackFault),
    Panicked { payload_drop_panicked: bool },
    BudgetExceeded,
    ContextRestoreFailed,
    Rejected(RejectReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchReport {
    pub outcome: DispatchOutcome,
    pub started: bool,
    pub work_used: u32,
    pub elapsed: Duration,
    pub over_budget: bool,
    pub context_restored: bool,
}

impl DispatchReport {
    fn rejected(reason: RejectReason) -> Self {
        Self {
            outcome: DispatchOutcome::Rejected(reason),
            started: false,
            work_used: 0,
            elapsed: Duration::ZERO,
            over_budget: false,
            context_restored: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationMetadata {
    session: SessionId,
    callback: CallbackId,
    activation: u64,
    phase: TickPhase,
    thread: ThreadId,
}

impl NotificationMetadata {
    pub fn session(self) -> SessionId {
        self.session
    }
    pub fn callback(self) -> CallbackId {
        self.callback
    }
    pub fn activation(self) -> u64 {
        self.activation
    }
    pub fn phase(self) -> TickPhase {
        self.phase
    }
    pub fn thread(self) -> ThreadId {
        self.thread
    }
}

/// A notification-only borrow. Copied metadata is historical data, not authority.
/// There is no raw context, native entrypoint, yield, sleep, or work queue here.
pub struct NotificationLease<'a> {
    metadata: NotificationMetadata,
    live: &'a Cell<bool>,
    session: &'a Inner,
    context: &'a ContextGuard,
    clock: &'a Clock,
    started_at: Duration,
    budget: BudgetPolicy,
    used: Cell<u32>,
    exhausted: Cell<bool>,
    _calling_thread_only: PhantomData<Rc<()>>,
}

impl Drop for NotificationLease<'_> {
    fn drop(&mut self) {
        self.live.set(false);
    }
}

impl NotificationLease<'_> {
    pub fn metadata(&self) -> NotificationMetadata {
        self.metadata
    }

    pub fn validate(&self) -> Result<(), RejectReason> {
        if !self.live.get() {
            return Err(RejectReason::ExpiredLease);
        }
        if thread::current().id() != self.metadata.thread {
            return Err(RejectReason::WrongThread);
        }
        let state = self.session.lock();
        if state.lifecycle != Lifecycle::Open {
            return Err(RejectReason::Closed);
        }
        if state.counts.active_callbacks != 1 || state.last_started != self.metadata.activation {
            return Err(RejectReason::ExpiredLease);
        }
        drop(state);
        if !self.context.is_current() {
            return Err(RejectReason::InvalidContext);
        }
        Ok(())
    }

    pub fn checkpoint(&mut self, work: u32) -> Result<(), BudgetCheckpoint> {
        self.validate()
            .map_err(|_| BudgetCheckpoint::InvalidLease)?;
        let used = self.used.get().checked_add(work);
        match used {
            Some(used) => self.used.set(used),
            None => {
                self.used.set(u32::MAX);
                self.exhausted.set(true);
            }
        }
        if self.exhausted.get()
            || self.used.get() > self.budget.max_work
            || self.elapsed() >= self.budget.max_elapsed
        {
            self.exhausted.set(true);
            return Err(BudgetCheckpoint::Exhausted);
        }
        Ok(())
    }

    pub fn work_used(&self) -> u32 {
        self.used.get()
    }

    pub fn elapsed(&self) -> Duration {
        self.clock.now().saturating_sub(self.started_at)
    }
}

const FRESH: u8 = 0;
const RUNNING: u8 = 1;
const EXPIRED: u8 = 2;

#[cfg(test)]
thread_local! {
    static FORCE_RESTORE_FAILURE: Cell<bool> = const { Cell::new(false) };
}

/// Host-side fixture ticket. Its phase, issuing thread and generation are sealed.
/// It contains synthetic scalar sentinels only, never a borrowed title pointer.
pub struct SyntheticActivation {
    session: SessionId,
    callback: CallbackId,
    sequence: u64,
    phase: TickPhase,
    issuing_thread: ThreadId,
    context: SyntheticContextProvider,
    validity: AtomicU8,
}

impl SyntheticActivation {
    pub fn session(&self) -> SessionId {
        self.session
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn phase(&self) -> TickPhase {
        self.phase
    }
    pub fn issuing_thread(&self) -> ThreadId {
        self.issuing_thread
    }
    /// Expiry can win before start. It cannot interrupt an admitted callback.
    pub fn expire(&self) -> bool {
        self.validity
            .compare_exchange(FRESH, EXPIRED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
    pub fn is_expired(&self) -> bool {
        self.validity.load(Ordering::SeqCst) == EXPIRED
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Open,
    Closed,
    Reclaiming,
    Retained,
    Released,
    ReleaseFault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainReason {
    ActiveCallback,
    WouldDeadlock,
    CleanupInProgress,
    CleanupPanicked,
    PanicPayloadDestructor,
    DeadlineOverflow,
    ContextRestoreFailed,
    SourceNotFenced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnloadOutcome {
    Released,
    AlreadyReleased,
    Retained(RetainReason),
    /// The retention object's destructor faulted after cleanup. Its effects are
    /// unknown; this is neither a successful release nor a retained-root claim.
    ReleaseFault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub session: SessionId,
    pub callback: CallbackId,
    pub selected_thread: ThreadId,
    pub phase: TickPhase,
    pub lifecycle: Lifecycle,
    pub active_callbacks: usize,
    pub retained_sources: usize,
    pub starts: u64,
    pub returns: u64,
    pub rejected: u64,
    pub callback_faults: u64,
    pub callback_panics: u64,
    pub payload_drop_panics: u64,
    pub budget_overruns: u64,
    pub cleanup_attempts: u64,
    pub release_commits: u64,
    pub context_restore_failures: u64,
}

type Callback =
    dyn for<'a> Fn(&mut NotificationLease<'a>) -> Result<(), CallbackFault> + Send + Sync;
type Retention = Box<dyn Any + Send + Sync>;

struct State {
    lifecycle: Lifecycle,
    next_activation: Option<u64>,
    last_started: u64,
    callback: Option<Arc<Callback>>,
    retention: Option<Retention>,
    permanent_retention: Option<RetainReason>,
    counts: SessionSnapshot,
}

struct Inner {
    session: SessionId,
    callback: CallbackId,
    selected_thread: ThreadId,
    budget: BudgetPolicy,
    clock: Clock,
    state: Mutex<State>,
    idle: Condvar,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(|error| error.into_inner());
        // Abandoning an owner is not a release proof. Keep arbitrary plugin
        // destructors and the code root alive unless explicit unload succeeded.
        if let Some(callback) = state.callback.take() {
            std::mem::forget(callback);
        }
        if let Some(retention) = state.retention.take() {
            std::mem::forget(retention);
        }
    }
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct TickSession {
    inner: Arc<Inner>,
}

impl TickSession {
    pub fn new_synthetic<F>(budget: BudgetPolicy, callback: F) -> Self
    where
        F: for<'a> Fn(&mut NotificationLease<'a>) -> Result<(), CallbackFault>
            + Send
            + Sync
            + 'static,
    {
        Self::create(budget, Clock::Host(Instant::now()), (), callback)
    }

    /// The root models host-owned module/runtime retention, with no mapping API.
    /// Its destructor runs only after all callback and callback-cleanup code left.
    pub fn with_retention<F, R>(budget: BudgetPolicy, retention: R, callback: F) -> Self
    where
        F: for<'a> Fn(&mut NotificationLease<'a>) -> Result<(), CallbackFault>
            + Send
            + Sync
            + 'static,
        R: Any + Send + Sync,
    {
        Self::create(budget, Clock::Host(Instant::now()), retention, callback)
    }

    pub fn with_clock<F>(budget: BudgetPolicy, clock: SyntheticClock, callback: F) -> Self
    where
        F: for<'a> Fn(&mut NotificationLease<'a>) -> Result<(), CallbackFault>
            + Send
            + Sync
            + 'static,
    {
        Self::create(budget, Clock::Synthetic(clock), (), callback)
    }

    pub fn with_clock_and_retention<F, R>(
        budget: BudgetPolicy,
        clock: SyntheticClock,
        retention: R,
        callback: F,
    ) -> Self
    where
        F: for<'a> Fn(&mut NotificationLease<'a>) -> Result<(), CallbackFault>
            + Send
            + Sync
            + 'static,
        R: Any + Send + Sync,
    {
        Self::create(budget, Clock::Synthetic(clock), retention, callback)
    }

    fn create<F, R>(budget: BudgetPolicy, clock: Clock, retention: R, callback: F) -> Self
    where
        F: for<'a> Fn(&mut NotificationLease<'a>) -> Result<(), CallbackFault>
            + Send
            + Sync
            + 'static,
        R: Any + Send + Sync,
    {
        let identity = NEXT_SESSION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("synthetic session identity exhausted; no identity was reused");
        let session = SessionId(identity);
        let callback_id = CallbackId(identity);
        let selected_thread = thread::current().id();
        Self {
            inner: Arc::new(Inner {
                session,
                callback: callback_id,
                selected_thread,
                budget,
                clock,
                state: Mutex::new(State {
                    lifecycle: Lifecycle::Open,
                    next_activation: Some(1),
                    last_started: 0,
                    callback: Some(Arc::new(callback)),
                    retention: Some(Box::new(retention)),
                    permanent_retention: None,
                    counts: SessionSnapshot {
                        session,
                        callback: callback_id,
                        selected_thread,
                        phase: TickPhase::SyntheticOutermostScriptReturn,
                        lifecycle: Lifecycle::Open,
                        active_callbacks: 0,
                        retained_sources: 0,
                        starts: 0,
                        returns: 0,
                        rejected: 0,
                        callback_faults: 0,
                        callback_panics: 0,
                        payload_drop_panics: 0,
                        budget_overruns: 0,
                        cleanup_attempts: 0,
                        release_commits: 0,
                        context_restore_failures: 0,
                    },
                }),
                idle: Condvar::new(),
            }),
        }
    }

    /// Fixture producer API; the current thread is measured here and at start.
    /// Only the declared synthetic phase is accepted by dispatch.
    pub fn activation(
        &self,
        phase: TickPhase,
        context: SyntheticContextProvider,
    ) -> Result<SyntheticActivation, RejectReason> {
        let mut state = self.inner.lock();
        if state.lifecycle != Lifecycle::Open {
            return Err(RejectReason::Closed);
        }
        let Some(sequence) = state.next_activation else {
            state.lifecycle = Lifecycle::Closed;
            return Err(RejectReason::IdentityExhausted);
        };
        state.next_activation = sequence.checked_add(1);
        Ok(SyntheticActivation {
            session: self.inner.session,
            callback: self.inner.callback,
            sequence,
            phase,
            issuing_thread: thread::current().id(),
            context,
            validity: AtomicU8::new(FRESH),
        })
    }

    pub fn close(&self) {
        let mut state = self.inner.lock();
        if state.lifecycle == Lifecycle::Open {
            state.lifecycle = Lifecycle::Closed;
        }
        self.inner.idle.notify_all();
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        let state = self.inner.lock();
        SessionSnapshot {
            lifecycle: state.lifecycle,
            ..state.counts
        }
    }

    pub fn dispatch(&self, activation: &SyntheticActivation) -> DispatchReport {
        self.dispatch_with_boundary(activation, || {})
    }

    fn dispatch_with_boundary<F: FnOnce()>(
        &self,
        activation: &SyntheticActivation,
        before_body: F,
    ) -> DispatchReport {
        let mut state = self.inner.lock();
        let reason = if state.lifecycle != Lifecycle::Open {
            Some(RejectReason::Closed)
        } else if activation.session != self.inner.session
            || activation.callback != self.inner.callback
        {
            Some(RejectReason::WrongSession)
        } else if activation.phase != TickPhase::SyntheticOutermostScriptReturn {
            Some(RejectReason::WrongPhase)
        } else if thread::current().id() != self.inner.selected_thread
            || activation.issuing_thread != self.inner.selected_thread
        {
            Some(RejectReason::WrongThread)
        } else if activation.validity.load(Ordering::SeqCst) != FRESH {
            Some(RejectReason::ExpiredLease)
        } else if state.counts.active_callbacks != 0 {
            Some(RejectReason::Reentrant)
        } else if activation.sequence <= state.last_started {
            Some(RejectReason::StaleActivation)
        } else if !activation.context.is_valid() {
            Some(RejectReason::InvalidContext)
        } else {
            None
        };
        if let Some(reason) = reason {
            state.counts.rejected += 1;
            return DispatchReport::rejected(reason);
        }
        let context = match activation.context.enter() {
            Ok(context) => context,
            Err(error) => {
                state.counts.rejected += 1;
                return DispatchReport::rejected(match error {
                    ContextError::InvalidContext => RejectReason::InvalidContext,
                    ContextError::Busy | ContextError::AlreadyScoped => RejectReason::ContextBusy,
                });
            }
        };
        if activation
            .validity
            .compare_exchange(FRESH, RUNNING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            state.counts.rejected += 1;
            return DispatchReport::rejected(RejectReason::ExpiredLease);
        }
        let callback = state.callback.as_ref().expect("open callback root").clone();
        // This is the single start boundary, serialized with close. From here
        // the code root is retained even if close wins before the first body instruction.
        state.counts.starts += 1;
        state.counts.active_callbacks += 1;
        state.last_started = activation.sequence;
        let started_at = self.inner.clock.now();
        let mut admission = Admission {
            inner: self.inner.clone(),
            activation,
            context: Some(context),
            callback: Some(callback),
            completed: false,
        };
        drop(state);
        before_body();

        let live = Cell::new(true);
        let mut lease = NotificationLease {
            metadata: NotificationMetadata {
                session: self.inner.session,
                callback: self.inner.callback,
                activation: activation.sequence,
                phase: activation.phase,
                thread: self.inner.selected_thread,
            },
            live: &live,
            session: &self.inner,
            context: admission.context.as_ref().expect("admitted context"),
            clock: &self.inner.clock,
            started_at,
            budget: self.inner.budget,
            used: Cell::new(0),
            exhausted: Cell::new(false),
            _calling_thread_only: PhantomData,
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            (admission.callback.as_ref().expect("admitted callback"))(&mut lease)
        }));
        let work_used = lease.used.get();
        let exhausted = lease.exhausted.get();
        drop(lease);
        let outcome = match result {
            Ok(Ok(())) => DispatchOutcome::Completed,
            Ok(Err(fault)) => DispatchOutcome::CallbackFault(fault),
            Err(payload) => DispatchOutcome::Panicked {
                payload_drop_panicked: dispose_panic_payload(payload),
            },
        };
        let elapsed = self.inner.clock.now().saturating_sub(started_at);
        let over_budget = exhausted
            || work_used > self.inner.budget.max_work
            || elapsed >= self.inner.budget.max_elapsed;
        let context_restored = admission.restore_context();
        let report = DispatchReport {
            outcome: if outcome == DispatchOutcome::Completed && !context_restored {
                DispatchOutcome::ContextRestoreFailed
            } else if outcome == DispatchOutcome::Completed && over_budget {
                DispatchOutcome::BudgetExceeded
            } else {
                outcome
            },
            started: true,
            work_used,
            elapsed,
            over_budget,
            context_restored,
        };
        admission.complete(report);
        drop(admission);
        report
    }

    // The adapter must explicitly disarm and drain its resident source before
    // releasing this obligation. Dropping it is deliberately not a fence proof.
    pub(crate) fn retain_source(&self) -> Option<SessionSourceRetention> {
        let mut state = self.inner.lock();
        if matches!(
            state.lifecycle,
            Lifecycle::Reclaiming | Lifecycle::Released | Lifecycle::ReleaseFault
        ) {
            return None;
        }
        state.counts.retained_sources = state
            .counts
            .retained_sources
            .checked_add(1)
            .expect("synthetic source retention count exhausted");
        Some(SessionSourceRetention {
            inner: self.inner.clone(),
        })
    }

    /// Close and observe quiescence. Timeout bounds waiting, not plugin execution
    /// or destruction. A timed-out callback stays counted and keeps its code root.
    pub fn unload(&self, timeout: Duration) -> UnloadOutcome {
        self.close();
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return UnloadOutcome::Retained(RetainReason::DeadlineOverflow);
        };
        let mut state = self.inner.lock();
        loop {
            match state.lifecycle {
                Lifecycle::Released => return UnloadOutcome::AlreadyReleased,
                Lifecycle::ReleaseFault => return UnloadOutcome::ReleaseFault,
                Lifecycle::Reclaiming => {
                    return UnloadOutcome::Retained(RetainReason::CleanupInProgress);
                }
                _ => {}
            }
            if let Some(reason) = state.permanent_retention {
                return UnloadOutcome::Retained(reason);
            }
            if state.counts.retained_sources != 0 {
                return UnloadOutcome::Retained(RetainReason::SourceNotFenced);
            }
            if state.counts.active_callbacks == 0 {
                break;
            }
            if thread::current().id() == self.inner.selected_thread {
                return UnloadOutcome::Retained(RetainReason::WouldDeadlock);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return UnloadOutcome::Retained(RetainReason::ActiveCallback);
            }
            state = match self.inner.idle.wait_timeout(state, remaining) {
                Ok((state, _)) => state,
                Err(error) => error.into_inner().0,
            };
        }
        state.lifecycle = Lifecycle::Reclaiming;
        state.counts.cleanup_attempts += 1;
        let callback = state.callback.take();
        drop(state);

        // Destructors may run plugin code or request unload themselves. No
        // admission lock is held, and the separate code root remains retained.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(callback))) {
            let payload_panicked = dispose_panic_payload(payload);
            let mut state = self.inner.lock();
            state.permanent_retention = Some(RetainReason::CleanupPanicked);
            state.lifecycle = Lifecycle::Retained;
            state.counts.payload_drop_panics += u64::from(payload_panicked);
            self.inner.idle.notify_all();
            return UnloadOutcome::Retained(RetainReason::CleanupPanicked);
        }
        let retention = self.inner.lock().retention.take();
        let release = catch_unwind(AssertUnwindSafe(|| drop(retention)));
        let mut state = self.inner.lock();
        match release {
            Ok(()) => {
                state.counts.release_commits += 1;
                state.lifecycle = Lifecycle::Released;
                self.inner.idle.notify_all();
                UnloadOutcome::Released
            }
            Err(payload) => {
                // Payload destruction is arbitrary code too; release the lock first.
                drop(state);
                let payload_panicked = dispose_panic_payload(payload);
                let mut state = self.inner.lock();
                state.counts.payload_drop_panics += u64::from(payload_panicked);
                state.lifecycle = Lifecycle::ReleaseFault;
                self.inner.idle.notify_all();
                UnloadOutcome::ReleaseFault
            }
        }
    }
}

struct Admission<'a> {
    inner: Arc<Inner>,
    activation: &'a SyntheticActivation,
    context: Option<ContextGuard>,
    callback: Option<Arc<Callback>>,
    completed: bool,
}

impl Admission<'_> {
    fn restore_context(&mut self) -> bool {
        let Some(mut context) = self.context.take() else {
            return true;
        };
        let restored = restore_guard(&mut context);
        drop(context);
        if !restored {
            let mut state = self.inner.lock();
            state.counts.context_restore_failures += 1;
            state.permanent_retention = Some(RetainReason::ContextRestoreFailed);
            state.lifecycle = Lifecycle::Retained;
        }
        restored
    }

    fn complete(&mut self, report: DispatchReport) {
        let mut state = self.inner.lock();
        match report.outcome {
            DispatchOutcome::CallbackFault(_) => state.counts.callback_faults += 1,
            DispatchOutcome::Panicked {
                payload_drop_panicked,
            } => {
                state.counts.callback_panics += 1;
                if payload_drop_panicked {
                    state.counts.payload_drop_panics += 1;
                    state.permanent_retention = Some(RetainReason::PanicPayloadDestructor);
                    state.lifecycle = Lifecycle::Retained;
                }
            }
            _ => {}
        }
        state.counts.budget_overruns += u64::from(report.over_budget);
        if report.outcome != DispatchOutcome::Completed && state.lifecycle == Lifecycle::Open {
            state.lifecycle = Lifecycle::Closed;
        }
        self.completed = true;
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        // These roots must leave before a waiter can observe active == zero.
        self.restore_context();
        drop(self.callback.take());
        self.activation.validity.store(EXPIRED, Ordering::SeqCst);
        let mut state = self.inner.lock();
        if !self.completed && state.lifecycle == Lifecycle::Open {
            state.lifecycle = Lifecycle::Closed;
        }
        state.counts.active_callbacks -= 1;
        state.counts.returns += 1;
        self.inner.idle.notify_all();
    }
}

pub(crate) struct SessionSourceRetention {
    inner: Arc<Inner>,
}

impl SessionSourceRetention {
    pub(crate) fn release(self) {
        let mut state = self.inner.lock();
        state.counts.retained_sources -= 1;
        self.inner.idle.notify_all();
    }
}

/// A second panic object may itself have a hostile destructor. Leak that object
/// and retain the owner's code root rather than running a third destructor.
fn dispose_panic_payload(payload: Box<dyn Any + Send>) -> bool {
    match catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        Ok(()) => false,
        Err(secondary) => {
            std::mem::forget(secondary);
            true
        }
    }
}

fn restore_guard(context: &mut ContextGuard) -> bool {
    #[cfg(test)]
    if FORCE_RESTORE_FAILURE.with(|force| force.replace(false)) {
        return crate::context::with_borrowed_tls_for_test(|| context.restore());
    }
    context.restore()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SyntheticTitleFields, synthetic_tls_snapshot};
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(5);

    fn budget() -> BudgetPolicy {
        BudgetPolicy {
            max_work: 100,
            max_elapsed: Duration::from_secs(60),
        }
    }

    fn context() -> SyntheticContextProvider {
        SyntheticContextProvider::new(
            7,
            SyntheticTitleFields {
                sentinel: 17,
                script: 19,
            },
        )
    }

    fn activation(session: &TickSession) -> SyntheticActivation {
        session
            .activation(TickPhase::SyntheticOutermostScriptReturn, context())
            .unwrap()
    }

    struct ReleaseProbe(Arc<AtomicUsize>);

    impl Drop for ReleaseProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn close_wins_before_start_boundary_body_never_runs() {
        let bodies = Arc::new(AtomicUsize::new(0));
        let releases = Arc::new(AtomicUsize::new(0));
        let body_count = bodies.clone();
        let session =
            TickSession::with_retention(budget(), ReleaseProbe(releases.clone()), move |_| {
                body_count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
        let ticket = activation(&session);
        let (closed_tx, closed_rx) = mpsc::channel();
        thread::scope(|scope| {
            let closer = &session;
            scope.spawn(move || {
                closer.close();
                closed_tx.send(()).unwrap();
            });
            closed_rx.recv_timeout(WAIT).unwrap();
            let report = session.dispatch(&ticket);
            assert_eq!(
                report.outcome,
                DispatchOutcome::Rejected(RejectReason::Closed)
            );
            assert!(!report.started);
        });
        assert_eq!(bodies.load(Ordering::SeqCst), 0);
        let counts = session.snapshot();
        assert_eq!(
            (
                counts.starts,
                counts.returns,
                counts.active_callbacks,
                counts.rejected
            ),
            (0, 0, 0, 1)
        );
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        assert_eq!(session.unload(WAIT), UnloadOutcome::Released);
        assert_eq!(session.unload(WAIT), UnloadOutcome::AlreadyReleased);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        assert_eq!(session.snapshot().release_commits, 1);
    }

    #[test]
    fn start_wins_then_close_before_first_body_instruction_retains_exactly_one() {
        let bodies = Arc::new(AtomicUsize::new(0));
        let releases = Arc::new(AtomicUsize::new(0));
        let body_count = bodies.clone();
        let session =
            TickSession::with_retention(budget(), ReleaseProbe(releases.clone()), move |lease| {
                body_count.fetch_add(1, Ordering::SeqCst);
                assert_eq!(lease.validate(), Err(RejectReason::Closed));
                Ok(())
            });
        let ticket = activation(&session);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (continue_tx, continue_rx) = mpsc::channel();
        let report = thread::scope(|scope| {
            let observer = &session;
            let body_count = bodies.clone();
            let release_count = releases.clone();
            scope.spawn(move || {
                entered_rx.recv_timeout(WAIT).unwrap();
                let counts = observer.snapshot();
                assert_eq!(
                    (counts.starts, counts.returns, counts.active_callbacks),
                    (1, 0, 1)
                );
                assert_eq!(body_count.load(Ordering::SeqCst), 0);
                observer.close();
                assert_eq!(
                    observer.unload(Duration::ZERO),
                    UnloadOutcome::Retained(RetainReason::ActiveCallback)
                );
                assert_eq!(release_count.load(Ordering::SeqCst), 0);
                assert_eq!(observer.snapshot().release_commits, 0);
                continue_tx.send(()).unwrap();
            });
            session.dispatch_with_boundary(&ticket, || {
                entered_tx.send(()).unwrap();
                continue_rx.recv_timeout(WAIT).unwrap();
            })
        });
        assert_eq!(report.outcome, DispatchOutcome::Completed);
        assert!(report.context_restored);
        assert!(ticket.is_expired());
        assert_eq!(bodies.load(Ordering::SeqCst), 1);
        let counts = session.snapshot();
        assert_eq!(
            (counts.starts, counts.returns, counts.active_callbacks),
            (1, 1, 0)
        );
        assert_eq!(session.unload(WAIT), UnloadOutcome::Released);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }

    struct CleanupBomb(Arc<AtomicUsize>);

    impl Drop for CleanupBomb {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
            panic!("synthetic callback capture cleanup fault");
        }
    }

    #[test]
    fn callback_capture_cleanup_panic_is_contained_and_code_root_retained() {
        let cleanup = Arc::new(AtomicUsize::new(0));
        let releases = Arc::new(AtomicUsize::new(0));
        let bomb = CleanupBomb(cleanup.clone());
        let session =
            TickSession::with_retention(budget(), ReleaseProbe(releases.clone()), move |_| {
                let _keep_capture = &bomb;
                Ok(())
            });
        assert_eq!(
            session.dispatch(&activation(&session)).outcome,
            DispatchOutcome::Completed
        );
        let result = catch_unwind(AssertUnwindSafe(|| session.unload(WAIT)));
        assert_eq!(
            result.unwrap(),
            UnloadOutcome::Retained(RetainReason::CleanupPanicked)
        );
        assert_eq!(
            session.unload(WAIT),
            UnloadOutcome::Retained(RetainReason::CleanupPanicked)
        );
        assert_eq!(cleanup.load(Ordering::SeqCst), 1);
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        let counts = session.snapshot();
        assert_eq!(
            (
                counts.cleanup_attempts,
                counts.release_commits,
                counts.active_callbacks
            ),
            (1, 0, 0)
        );
        drop(session);
        assert_eq!(releases.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn retention_destructor_fault_is_reported_without_retry_or_release_claim() {
        let root_drops = Arc::new(AtomicUsize::new(0));
        let session =
            TickSession::with_retention(budget(), CleanupBomb(root_drops.clone()), |_| Ok(()));
        assert_eq!(session.unload(WAIT), UnloadOutcome::ReleaseFault);
        assert_eq!(session.unload(WAIT), UnloadOutcome::ReleaseFault);
        assert_eq!(root_drops.load(Ordering::SeqCst), 1);
        let counts = session.snapshot();
        assert_eq!((counts.cleanup_attempts, counts.release_commits), (1, 0));
        assert_eq!(counts.lifecycle, Lifecycle::ReleaseFault);
    }

    struct CleanupReentry {
        owner: Arc<Mutex<Option<TickSession>>>,
        observed: Arc<Mutex<Option<UnloadOutcome>>>,
        drops: Arc<AtomicUsize>,
    }

    impl Drop for CleanupReentry {
        fn drop(&mut self) {
            let owner = self.owner.lock().unwrap().as_ref().unwrap().clone();
            let outcome = owner.unload(Duration::ZERO);
            *self.observed.lock().unwrap() = Some(outcome);
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn cleanup_can_reenter_unload_without_a_lock_or_second_cleanup() {
        let owner = Arc::new(Mutex::new(None));
        let observed = Arc::new(Mutex::new(None));
        let drops = Arc::new(AtomicUsize::new(0));
        let probe = CleanupReentry {
            owner: owner.clone(),
            observed: observed.clone(),
            drops: drops.clone(),
        };
        let session = TickSession::new_synthetic(budget(), move |_| {
            let _keep_capture = &probe;
            Ok(())
        });
        *owner.lock().unwrap() = Some(session.clone());
        assert_eq!(session.unload(WAIT), UnloadOutcome::Released);
        assert_eq!(
            *observed.lock().unwrap(),
            Some(UnloadOutcome::Retained(RetainReason::CleanupInProgress))
        );
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(
            (
                session.snapshot().cleanup_attempts,
                session.snapshot().release_commits
            ),
            (1, 1)
        );
        owner.lock().unwrap().take();
    }

    #[test]
    fn unfenced_source_retains_root_until_explicit_fence_release() {
        let releases = Arc::new(AtomicUsize::new(0));
        let session =
            TickSession::with_retention(budget(), ReleaseProbe(releases.clone()), |_| Ok(()));
        let source = session.retain_source().unwrap();
        assert_eq!(session.snapshot().retained_sources, 1);
        assert_eq!(
            session.unload(Duration::ZERO),
            UnloadOutcome::Retained(RetainReason::SourceNotFenced)
        );
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        source.release();
        assert_eq!(session.snapshot().retained_sources, 0);
        assert_eq!(session.unload(WAIT), UnloadOutcome::Released);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn abandoning_source_obligation_never_proves_release() {
        let releases = Arc::new(AtomicUsize::new(0));
        let session =
            TickSession::with_retention(budget(), ReleaseProbe(releases.clone()), |_| Ok(()));
        drop(session.retain_source().unwrap());
        assert_eq!(session.snapshot().retained_sources, 1);
        assert_eq!(
            session.unload(WAIT),
            UnloadOutcome::Retained(RetainReason::SourceNotFenced)
        );
        drop(session);
        assert_eq!(releases.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn failed_context_restore_through_dispatch_retains_and_fault_closes() {
        thread::scope(|scope| {
            scope
                .spawn(|| {
                    let releases = Arc::new(AtomicUsize::new(0));
                    let bodies = Arc::new(AtomicUsize::new(0));
                    let body_count = bodies.clone();
                    let session = TickSession::with_retention(
                        budget(),
                        ReleaseProbe(releases.clone()),
                        move |_| {
                            body_count.fetch_add(1, Ordering::SeqCst);
                            FORCE_RESTORE_FAILURE.with(|force| force.set(true));
                            Ok(())
                        },
                    );
                    let report = session.dispatch(&activation(&session));
                    assert_eq!(report.outcome, DispatchOutcome::ContextRestoreFailed);
                    assert!(!report.context_restored);
                    assert_eq!(bodies.load(Ordering::SeqCst), 1);
                    let counts = session.snapshot();
                    assert_eq!(
                        (
                            counts.starts,
                            counts.returns,
                            counts.active_callbacks,
                            counts.context_restore_failures
                        ),
                        (1, 1, 0, 1)
                    );
                    assert_eq!(
                        session.unload(WAIT),
                        UnloadOutcome::Retained(RetainReason::ContextRestoreFailed)
                    );
                    assert_eq!(session.snapshot().release_commits, 0);
                    assert_eq!(releases.load(Ordering::SeqCst), 0);
                })
                .join()
                .unwrap();
        });
    }

    #[test]
    fn activation_exhaustion_closes_without_wrapping_and_stale_order_rejects() {
        let session = TickSession::new_synthetic(budget(), |_| Ok(()));
        let older = activation(&session);
        let newer = activation(&session);
        assert_eq!(session.dispatch(&newer).outcome, DispatchOutcome::Completed);
        assert_eq!(
            session.dispatch(&older).outcome,
            DispatchOutcome::Rejected(RejectReason::StaleActivation)
        );
        session.inner.lock().next_activation = Some(u64::MAX);
        let final_ticket = activation(&session);
        assert_eq!(final_ticket.sequence(), u64::MAX);
        assert_eq!(
            session.dispatch(&final_ticket).outcome,
            DispatchOutcome::Completed
        );
        assert!(matches!(
            session.activation(TickPhase::SyntheticOutermostScriptReturn, context()),
            Err(RejectReason::IdentityExhausted)
        ));
        assert!(matches!(
            session.activation(TickPhase::SyntheticOutermostScriptReturn, context()),
            Err(RejectReason::Closed)
        ));
        assert_eq!(
            (session.snapshot().starts, session.snapshot().returns),
            (2, 2)
        );
        assert_eq!(session.unload(WAIT), UnloadOutcome::Released);
    }

    #[test]
    fn wrong_callback_identity_is_rejected_before_context_mutation() {
        let session = TickSession::new_synthetic(budget(), |_| Ok(()));
        let mut ticket = activation(&session);
        ticket.callback = CallbackId(ticket.callback.0 + 1);
        let before = synthetic_tls_snapshot().unwrap();
        assert_eq!(
            session.dispatch(&ticket).outcome,
            DispatchOutcome::Rejected(RejectReason::WrongSession)
        );
        assert_eq!(synthetic_tls_snapshot().unwrap(), before);
        assert_eq!(
            (session.snapshot().starts, session.snapshot().returns),
            (0, 0)
        );
        assert_eq!(session.unload(WAIT), UnloadOutcome::Released);
    }
}
