//! External public-behaviour T1 integration tests.
//!
//! These tests use direct `TickSession` dispatch on the creating (test)
//! thread. Callbacks are never spawned by the library: the only extra
//! threads are scoped observers that close/unload or advance the fixture
//! clock while a callback is latched, plus the scoped workers used to
//! prove wrong-thread rejection. Driver/original behaviour is covered by
//! the driver unit tests and is intentionally not duplicated here.

use sentinel_title_tick::{
    BudgetCheckpoint, BudgetPolicy, CallbackFault, DispatchOutcome, Lifecycle, NotificationLease,
    RejectReason, RetainReason, SyntheticClock, SyntheticContextProvider, SyntheticTitleFields,
    SyntheticTlsSnapshot, TickPhase, TickSession, UnloadOutcome, replace_synthetic_tls,
    synthetic_tls_snapshot,
};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PHASE: TickPhase = TickPhase::SyntheticOutermostScriptReturn;
const WAIT: Duration = Duration::from_secs(5);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn inc(counter: &AtomicUsize) {
    let _ = counter.fetch_add(1, Ordering::SeqCst);
}

fn load(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

fn fields(sentinel: u64, script: u64) -> SyntheticTitleFields {
    SyntheticTitleFields { sentinel, script }
}

fn provider(slot: u32, sentinel: u64, script: u64) -> SyntheticContextProvider {
    SyntheticContextProvider::new(slot, fields(sentinel, script))
}

fn ambient_snapshot() -> SyntheticTlsSnapshot {
    SyntheticTlsSnapshot {
        host_sentinel: 0xA500_0000_0000_0010,
        slots: BTreeMap::from([
            (0, fields(0x1000, 0x1001)),
            (3, fields(0x3000, 0x3003)),
            (7, fields(0x7000, 0x7007)),
        ]),
    }
}

fn tls_now() -> SyntheticTlsSnapshot {
    synthetic_tls_snapshot().expect("synthetic TLS snapshot on this thread")
}

fn reset_ambient() -> SyntheticTlsSnapshot {
    let ambient = ambient_snapshot();
    let _previous =
        replace_synthetic_tls(ambient.clone()).expect("ambient installs outside any scope");
    assert_eq!(tls_now(), ambient);
    ambient
}

fn generous_budget() -> BudgetPolicy {
    BudgetPolicy {
        max_work: 64,
        max_elapsed: Duration::from_secs(60),
    }
}

/// Retention root whose destructor is the release observation: it runs
/// exactly when the session actually releases the root.
struct RetentionPin {
    drops: Arc<AtomicUsize>,
}

impl RetentionPin {
    fn new(drops: Arc<AtomicUsize>) -> Self {
        Self { drops }
    }
}

impl Drop for RetentionPin {
    fn drop(&mut self) {
        inc(&self.drops);
    }
}

fn retention_pin() -> (Arc<AtomicUsize>, RetentionPin) {
    let drops = Arc::new(AtomicUsize::new(0));
    (Arc::clone(&drops), RetentionPin::new(drops))
}

/// One-shot rendezvous for latched callbacks. Every wait is bounded by
/// [`WAIT`]; there are no sleepers.
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

struct GateState {
    entered: bool,
    released: bool,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState {
                entered: false,
                released: false,
            }),
            changed: Condvar::new(),
        })
    }

    fn wait_for(&self, want_entered: bool) -> bool {
        let Some(deadline) = Instant::now().checked_add(WAIT) else {
            return false;
        };
        let mut state = lock(&self.state);
        loop {
            if (want_entered && state.entered) || (!want_entered && state.released) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(now);
            state = match self.changed.wait_timeout(state, remaining) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    /// Callback side: announce entry, then wait bounded for release.
    fn enter_and_wait(&self) -> bool {
        {
            let mut state = lock(&self.state);
            state.entered = true;
        }
        self.changed.notify_all();
        self.wait_for(false)
    }

    /// Observer side: bounded wait until a callback has entered.
    fn wait_entered(&self) -> bool {
        self.wait_for(true)
    }

    fn release(&self) {
        {
            let mut state = lock(&self.state);
            state.released = true;
        }
        self.changed.notify_all();
    }
}

#[test]
fn repeated_fresh_activations_install_changing_sentinels_and_restore_whole_tls() {
    let ambient = reset_ambient();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let validations = Arc::new(AtomicUsize::new(0));
    let thread_matches = Arc::new(AtomicUsize::new(0));
    let seen: Arc<Mutex<Vec<SyntheticTlsSnapshot>>> = Arc::new(Mutex::new(Vec::new()));
    let (pin_drops, pin) = retention_pin();

    let body_counter = Arc::clone(&body_runs);
    let validation_counter = Arc::clone(&validations);
    let thread_counter = Arc::clone(&thread_matches);
    let seen_in_body = Arc::clone(&seen);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            if lease.validate().is_ok() {
                inc(&validation_counter);
            }
            if lease.metadata().thread() == std::thread::current().id() {
                inc(&thread_counter);
            }
            if let Ok(snapshot) = synthetic_tls_snapshot() {
                lock(&seen_in_body).push(snapshot);
            }
            Ok(())
        },
    );

    let first = fields(0x1111_0000, 0x1111_0007);
    let second = fields(0x2222_0000, 0x2222_0007);

    let ticket1 = session
        .activation(PHASE, provider(7, first.sentinel, first.script))
        .expect("first fresh activation");
    assert_eq!(ticket1.sequence(), 1);
    assert_eq!(ticket1.issuing_thread(), std::thread::current().id());
    let report1 = session.dispatch(&ticket1);
    assert_eq!(report1.outcome, DispatchOutcome::Completed);
    assert!(report1.started);
    assert!(report1.context_restored);
    assert!(!report1.over_budget);
    assert_eq!(report1.work_used, 0);
    assert_eq!(tls_now(), ambient);

    let ticket2 = session
        .activation(PHASE, provider(7, second.sentinel, second.script))
        .expect("second fresh activation");
    assert_eq!(ticket2.sequence(), 2);
    let report2 = session.dispatch(&ticket2);
    assert_eq!(report2.outcome, DispatchOutcome::Completed);
    assert!(report2.started);
    assert!(report2.context_restored);
    assert!(!report2.over_budget);
    assert_eq!(tls_now(), ambient);

    let mut expected1 = ambient.clone();
    expected1.slots.insert(7, first);
    let mut expected2 = ambient.clone();
    expected2.slots.insert(7, second);
    assert_eq!(*lock(&seen), vec![expected1, expected2]);
    assert_eq!(load(&body_runs), 2);
    assert_eq!(load(&validations), 2);
    assert_eq!(load(&thread_matches), 2);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.session, ticket1.session());
    assert_eq!(snapshot.selected_thread, std::thread::current().id());
    assert_eq!(snapshot.phase, PHASE);
    assert_eq!(snapshot.lifecycle, Lifecycle::Open);
    assert_eq!(snapshot.starts, 2);
    assert_eq!(snapshot.returns, 2);
    assert_eq!(snapshot.rejected, 0);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(load(&pin_drops), 0);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
    assert_eq!(session.snapshot().release_commits, 1);
    assert_eq!(tls_now(), ambient);
}

#[test]
fn expired_and_replayed_tickets_add_no_starts() {
    let ambient = reset_ambient();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let (pin_drops, pin) = retention_pin();
    let body_counter = Arc::clone(&body_runs);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            Ok(())
        },
    );

    let expired = session
        .activation(PHASE, provider(7, 0xE001, 0xE107))
        .expect("expirable ticket");
    assert_eq!(expired.sequence(), 1);
    assert!(expired.expire());
    assert!(!expired.expire());
    assert!(expired.is_expired());

    let report = session.dispatch(&expired);
    assert_eq!(
        report.outcome,
        DispatchOutcome::Rejected(RejectReason::ExpiredLease)
    );
    assert!(!report.started);
    assert_eq!(report.work_used, 0);
    assert_eq!(report.elapsed, Duration::ZERO);
    assert!(report.context_restored);
    assert_eq!(session.snapshot().starts, 0);
    assert_eq!(session.snapshot().rejected, 1);
    assert_eq!(load(&body_runs), 0);
    assert_eq!(tls_now(), ambient);

    let fresh = session
        .activation(PHASE, provider(7, 0xE002, 0xE207))
        .expect("fresh ticket after expiry");
    assert_eq!(fresh.sequence(), 2);
    let report = session.dispatch(&fresh);
    assert_eq!(report.outcome, DispatchOutcome::Completed);
    assert!(report.started);
    assert_eq!(load(&body_runs), 1);
    assert!(fresh.is_expired());
    assert_eq!(tls_now(), ambient);

    let replay = session.dispatch(&fresh);
    assert_eq!(
        replay.outcome,
        DispatchOutcome::Rejected(RejectReason::ExpiredLease)
    );
    assert!(!replay.started);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.rejected, 2);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(load(&body_runs), 1);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
}

#[test]
fn wrong_session_wrong_phases_and_invalid_contexts_add_no_starts() {
    let ambient = reset_ambient();
    let runs1 = Arc::new(AtomicUsize::new(0));
    let runs2 = Arc::new(AtomicUsize::new(0));

    let counter1 = Arc::clone(&runs1);
    let session1 = TickSession::new_synthetic(
        generous_budget(),
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&counter1);
            Ok(())
        },
    );
    let (pin_drops, pin) = retention_pin();
    let counter2 = Arc::clone(&runs2);
    let session2 = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&counter2);
            Ok(())
        },
    );

    // Session 1's ticket presented to session 2.
    let foreign = session1
        .activation(PHASE, provider(7, 0xF001, 0xF101))
        .expect("session1 ticket");
    assert_ne!(foreign.session(), session2.snapshot().session);
    let report = session2.dispatch(&foreign);
    assert_eq!(
        report.outcome,
        DispatchOutcome::Rejected(RejectReason::WrongSession)
    );
    assert!(!report.started);
    assert_eq!(session2.snapshot().starts, 0);
    assert_eq!(session2.snapshot().rejected, 1);
    assert_eq!(tls_now(), ambient);

    // Every declared phase other than the synthetic tick phase.
    for phase in [
        TickPhase::UpdateNotification,
        TickPhase::PostPresentNotification,
        TickPhase::DiagnosticException,
    ] {
        let ticket = session2
            .activation(phase, provider(7, 0xF002, 0xF102))
            .expect("wrong-phase ticket");
        let report = session2.dispatch(&ticket);
        assert_eq!(
            report.outcome,
            DispatchOutcome::Rejected(RejectReason::WrongPhase)
        );
        assert!(!report.started);
    }

    // Every invalid-context shape: zero script, unsaved slot, both.
    for invalid in [
        provider(7, 0xBAD0, 0),
        provider(u32::MAX, 0xBAD1, 0x5C11),
        provider(u32::MAX, 0xBAD2, 0),
    ] {
        let ticket = session2
            .activation(PHASE, invalid)
            .expect("invalid-context ticket");
        let report = session2.dispatch(&ticket);
        assert_eq!(
            report.outcome,
            DispatchOutcome::Rejected(RejectReason::InvalidContext)
        );
        assert!(!report.started);
    }

    let snapshot = session2.snapshot();
    assert_eq!(snapshot.starts, 0);
    assert_eq!(snapshot.returns, 0);
    assert_eq!(snapshot.rejected, 7);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(load(&runs1), 0);
    assert_eq!(load(&runs2), 0);
    assert_eq!(tls_now(), ambient);

    // None of the rejections poisoned the session.
    let valid = session2
        .activation(PHASE, provider(7, 0xF003, 0xF103))
        .expect("valid ticket after rejections");
    let report = session2.dispatch(&valid);
    assert_eq!(report.outcome, DispatchOutcome::Completed);
    assert_eq!(load(&runs2), 1);
    let snapshot = session2.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.rejected, 7);
    assert_eq!(tls_now(), ambient);

    let snapshot1 = session1.snapshot();
    assert_eq!(snapshot1.starts, 0);
    assert_eq!(snapshot1.rejected, 0);

    assert_eq!(session1.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(session2.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
}

#[test]
fn main_ticket_rejected_on_scoped_worker_then_succeeds_on_main() {
    let ambient = reset_ambient();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let (pin_drops, pin) = retention_pin();
    let body_counter = Arc::clone(&body_runs);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            Ok(())
        },
    );
    let ticket = session
        .activation(PHASE, provider(7, 0xA001, 0xA101))
        .expect("main-thread ticket");
    assert_eq!(ticket.issuing_thread(), std::thread::current().id());

    // The ticket is transferred by reference only; no caller-supplied
    // thread id is involved anywhere in this test.
    let session_ref = &session;
    let ticket_ref = &ticket;
    let (worker_report, worker_before, worker_after) = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let before = tls_now();
            let report = session_ref.dispatch(ticket_ref);
            let after = tls_now();
            (report, before, after)
        });
        match worker.join() {
            Ok(outcome) => outcome,
            Err(_) => panic!("scoped worker panicked"),
        }
    });

    assert_eq!(
        worker_report.outcome,
        DispatchOutcome::Rejected(RejectReason::WrongThread)
    );
    assert!(!worker_report.started);
    assert_eq!(worker_before, worker_after);
    assert_eq!(session.snapshot().starts, 0);
    assert_eq!(session.snapshot().rejected, 1);
    assert_eq!(load(&body_runs), 0);
    assert_eq!(tls_now(), ambient);
    assert!(!ticket.is_expired());

    // The worker attempt neither started nor consumed the ticket.
    let report = session.dispatch(&ticket);
    assert_eq!(report.outcome, DispatchOutcome::Completed);
    assert_eq!(load(&body_runs), 1);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.rejected, 1);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
}

#[test]
fn worker_created_ticket_rejected_on_selected_thread() {
    let ambient = reset_ambient();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let (pin_drops, pin) = retention_pin();
    let body_counter = Arc::clone(&body_runs);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            Ok(())
        },
    );

    let session_in_worker = session.clone();
    let (ticket_result, worker_before, worker_after) = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let before = tls_now();
            let created = session_in_worker.activation(PHASE, provider(7, 0xB001, 0xB101));
            let after = tls_now();
            (created, before, after)
        });
        match worker.join() {
            Ok(outcome) => outcome,
            Err(_) => panic!("scoped worker panicked"),
        }
    });
    assert_eq!(worker_before, worker_after);

    // Ticket creation measured the worker thread at the producer call;
    // the selected thread is this test thread.
    let ticket = match ticket_result {
        Ok(ticket) => ticket,
        Err(reason) => panic!("worker ticket creation rejected: {reason:?}"),
    };
    assert_ne!(ticket.issuing_thread(), std::thread::current().id());
    assert_ne!(ticket.issuing_thread(), session.snapshot().selected_thread);
    assert_eq!(ticket.session(), session.snapshot().session);

    let report = session.dispatch(&ticket);
    assert_eq!(
        report.outcome,
        DispatchOutcome::Rejected(RejectReason::WrongThread)
    );
    assert!(!report.started);
    assert!(!ticket.is_expired());
    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 0);
    assert_eq!(snapshot.rejected, 1);
    assert_eq!(load(&body_runs), 0);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
}

#[test]
fn nested_dispatch_is_reentrant_and_outer_lease_stays_valid() {
    let ambient = reset_ambient();
    let session_slot: Arc<Mutex<Option<TickSession>>> = Arc::new(Mutex::new(None));
    let body_runs = Arc::new(AtomicUsize::new(0));
    let inner_activations = Arc::new(AtomicUsize::new(0));
    let valid_after_inner = Arc::new(AtomicUsize::new(0));
    let inner_report_slot: Arc<Mutex<Option<sentinel_title_tick::DispatchReport>>> =
        Arc::new(Mutex::new(None));
    let snapshot_after_inner: Arc<Mutex<Option<SyntheticTlsSnapshot>>> = Arc::new(Mutex::new(None));
    let (pin_drops, pin) = retention_pin();

    let slot_in_body = Arc::clone(&session_slot);
    let body_counter = Arc::clone(&body_runs);
    let activation_counter = Arc::clone(&inner_activations);
    let valid_counter = Arc::clone(&valid_after_inner);
    let inner_slot = Arc::clone(&inner_report_slot);
    let snapshot_slot = Arc::clone(&snapshot_after_inner);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            let session = lock(&slot_in_body)
                .clone()
                .expect("session installed before dispatch");
            let inner_report = match session.activation(PHASE, provider(9, 0xBEEF, 0xBEEF_0009)) {
                Ok(inner_ticket) => {
                    inc(&activation_counter);
                    Some(session.dispatch(&inner_ticket))
                }
                Err(_) => None,
            };
            *lock(&inner_slot) = inner_report;
            if lease.validate().is_ok() {
                inc(&valid_counter);
            }
            if let Ok(snapshot) = synthetic_tls_snapshot() {
                *lock(&snapshot_slot) = Some(snapshot);
            }
            Ok(())
        },
    );
    *lock(&session_slot) = Some(session.clone());

    let outer_fields = fields(0x0A07, 0x0A17);
    let ticket = session
        .activation(
            PHASE,
            provider(7, outer_fields.sentinel, outer_fields.script),
        )
        .expect("outer ticket");
    let report = session.dispatch(&ticket);
    assert_eq!(report.outcome, DispatchOutcome::Completed);

    let inner = (*lock(&inner_report_slot)).expect("inner dispatch attempted");
    assert_eq!(
        inner.outcome,
        DispatchOutcome::Rejected(RejectReason::Reentrant)
    );
    assert!(!inner.started);
    assert_eq!(inner.work_used, 0);

    let mut expected_inside = ambient.clone();
    expected_inside.slots.insert(7, outer_fields);
    assert_eq!(
        *lock(&snapshot_after_inner),
        Some(expected_inside),
        "inner attempt installed nothing and left the outer context current"
    );
    assert_eq!(load(&body_runs), 1);
    assert_eq!(load(&inner_activations), 1);
    assert_eq!(load(&valid_after_inner), 1);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.rejected, 1);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
}

#[test]
fn callback_close_and_self_unload_would_deadlock_and_closed_dispatch_rejects() {
    let ambient = reset_ambient();
    let session_slot: Arc<Mutex<Option<TickSession>>> = Arc::new(Mutex::new(None));
    let second_slot: Arc<Mutex<Option<sentinel_title_tick::SyntheticActivation>>> =
        Arc::new(Mutex::new(None));
    let body_runs = Arc::new(AtomicUsize::new(0));
    let valid_before_close = Arc::new(AtomicUsize::new(0));
    let closed_after_close = Arc::new(AtomicUsize::new(0));
    let other_validate = Arc::new(AtomicUsize::new(0));
    let pin_drops_during = Arc::new(AtomicUsize::new(0));
    let self_unload_slot: Arc<Mutex<Option<UnloadOutcome>>> = Arc::new(Mutex::new(None));
    let snapshot_during_slot: Arc<Mutex<Option<sentinel_title_tick::SessionSnapshot>>> =
        Arc::new(Mutex::new(None));
    let inner_report_slot: Arc<Mutex<Option<sentinel_title_tick::DispatchReport>>> =
        Arc::new(Mutex::new(None));
    let (pin_drops, pin) = retention_pin();

    let slot_in_body = Arc::clone(&session_slot);
    let second_in_body = Arc::clone(&second_slot);
    let body_counter = Arc::clone(&body_runs);
    let before_counter = Arc::clone(&valid_before_close);
    let closed_counter = Arc::clone(&closed_after_close);
    let other_counter = Arc::clone(&other_validate);
    let during_counter = Arc::clone(&pin_drops_during);
    let pin_drops_in_body = Arc::clone(&pin_drops);
    let unload_slot = Arc::clone(&self_unload_slot);
    let snapshot_slot = Arc::clone(&snapshot_during_slot);
    let inner_slot = Arc::clone(&inner_report_slot);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            match lease.validate() {
                Ok(()) => inc(&before_counter),
                Err(_) => inc(&other_counter),
            }
            let session = lock(&slot_in_body)
                .clone()
                .expect("session installed before dispatch");
            session.close();
            match lease.validate() {
                Err(RejectReason::Closed) => inc(&closed_counter),
                _ => inc(&other_counter),
            }
            let unload = session.unload(Duration::ZERO);
            *lock(&unload_slot) = Some(unload);
            *lock(&snapshot_slot) = Some(session.snapshot());
            during_counter.store(load(&pin_drops_in_body), Ordering::SeqCst);
            // A second, pre-created ticket presented mid-body after close.
            let inner_report = {
                let guard = lock(&second_in_body);
                guard.as_ref().map(|second| session.dispatch(second))
            };
            *lock(&inner_slot) = inner_report;
            Ok(())
        },
    );
    *lock(&session_slot) = Some(session.clone());

    let outer = session
        .activation(PHASE, provider(7, 0xC001, 0xC101))
        .expect("outer ticket");
    let second = session
        .activation(PHASE, provider(7, 0xC002, 0xC102))
        .expect("second ticket");
    assert_eq!(outer.sequence(), 1);
    assert_eq!(second.sequence(), 2);
    *lock(&second_slot) = Some(second);

    let report = session.dispatch(&outer);
    assert_eq!(report.outcome, DispatchOutcome::Completed);
    assert!(report.started);
    assert_eq!(load(&body_runs), 1);
    assert_eq!(load(&valid_before_close), 1);
    assert_eq!(load(&closed_after_close), 1);
    assert_eq!(load(&other_validate), 0);
    assert_eq!(
        *lock(&self_unload_slot),
        Some(UnloadOutcome::Retained(RetainReason::WouldDeadlock))
    );
    let during = (*lock(&snapshot_during_slot)).expect("snapshot during callback");
    assert_eq!(during.active_callbacks, 1);
    assert_eq!(during.starts, 1);
    assert_eq!(during.returns, 0);
    assert_eq!(during.release_commits, 0);
    assert_eq!(during.lifecycle, Lifecycle::Closed);
    assert_eq!(load(&pin_drops_during), 0);
    assert_eq!(load(&pin_drops), 0);

    let inner = (*lock(&inner_report_slot)).expect("mid-body dispatch attempted");
    assert_eq!(
        inner.outcome,
        DispatchOutcome::Rejected(RejectReason::Closed)
    );
    assert!(!inner.started);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.rejected, 1);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(tls_now(), ambient);

    // The same second ticket is still closed after the callback returns.
    let report2 = {
        let guard = lock(&second_slot);
        let second = guard.as_ref().expect("second ticket retained");
        session.dispatch(second)
    };
    assert_eq!(
        report2.outcome,
        DispatchOutcome::Rejected(RejectReason::Closed)
    );
    assert!(!report2.started);
    assert_eq!(load(&body_runs), 1);
    assert_eq!(session.snapshot().starts, 1);
    assert_eq!(session.snapshot().rejected, 2);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
    assert_eq!(session.snapshot().release_commits, 1);
}

#[test]
fn returned_callback_fault_closes_with_exact_counts() {
    let ambient = reset_ambient();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let seen: Arc<Mutex<Option<SyntheticTlsSnapshot>>> = Arc::new(Mutex::new(None));
    let (pin_drops, pin) = retention_pin();
    let body_counter = Arc::clone(&body_runs);
    let seen_in_body = Arc::clone(&seen);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            if let Ok(snapshot) = synthetic_tls_snapshot() {
                *lock(&seen_in_body) = Some(snapshot);
            }
            Err(CallbackFault(37))
        },
    );

    let installed = fields(0xFA07, 0xF107);
    let ticket = session
        .activation(PHASE, provider(7, installed.sentinel, installed.script))
        .expect("fault ticket");
    let report = session.dispatch(&ticket);
    assert_eq!(
        report.outcome,
        DispatchOutcome::CallbackFault(CallbackFault(37))
    );
    assert!(report.started);
    assert!(report.context_restored);
    assert!(!report.over_budget);

    let mut expected_inside = ambient.clone();
    expected_inside.slots.insert(7, installed);
    assert_eq!(*lock(&seen), Some(expected_inside));
    assert_eq!(load(&body_runs), 1);
    assert_eq!(tls_now(), ambient);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.lifecycle, Lifecycle::Closed);
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.rejected, 0);
    assert_eq!(snapshot.callback_faults, 1);
    assert_eq!(snapshot.callback_panics, 0);
    assert_eq!(snapshot.payload_drop_panics, 0);
    assert_eq!(snapshot.budget_overruns, 0);
    assert_eq!(snapshot.active_callbacks, 0);

    // A fault closes admission: no fresh activation, and the replayed
    // ticket is rejected Closed before anything else.
    let after = session.activation(PHASE, provider(7, 0xFA08, 0xF108));
    assert!(matches!(after, Err(RejectReason::Closed)));
    let replay = session.dispatch(&ticket);
    assert_eq!(
        replay.outcome,
        DispatchOutcome::Rejected(RejectReason::Closed)
    );
    assert_eq!(session.snapshot().starts, 1);
    assert_eq!(session.snapshot().rejected, 1);
    assert_eq!(load(&body_runs), 1);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
    assert_eq!(session.snapshot().release_commits, 1);
    assert_eq!(tls_now(), ambient);
}

#[test]
fn normal_panic_restores_tls_and_releases_after_unwind() {
    let ambient = reset_ambient();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let seen: Arc<Mutex<Option<SyntheticTlsSnapshot>>> = Arc::new(Mutex::new(None));
    let (pin_drops, pin) = retention_pin();
    let body_counter = Arc::clone(&body_runs);
    let seen_in_body = Arc::clone(&seen);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            if let Ok(snapshot) = synthetic_tls_snapshot() {
                *lock(&seen_in_body) = Some(snapshot);
            }
            panic!("normal Rust panic probe")
        },
    );

    let installed = fields(0x9A07, 0x9107);
    let ticket = session
        .activation(PHASE, provider(7, installed.sentinel, installed.script))
        .expect("panic ticket");
    let report = session.dispatch(&ticket);
    assert_eq!(
        report.outcome,
        DispatchOutcome::Panicked {
            payload_drop_panicked: false
        }
    );
    assert!(report.started);
    assert!(report.context_restored);
    assert!(!report.over_budget);

    let mut expected_inside = ambient.clone();
    expected_inside.slots.insert(7, installed);
    assert_eq!(*lock(&seen), Some(expected_inside));
    assert_eq!(load(&body_runs), 1);
    assert_eq!(tls_now(), ambient);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.lifecycle, Lifecycle::Closed);
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.callback_panics, 1);
    assert_eq!(snapshot.payload_drop_panics, 0);
    assert_eq!(snapshot.callback_faults, 0);
    assert_eq!(snapshot.rejected, 0);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(load(&pin_drops), 0);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
    assert_eq!(session.snapshot().release_commits, 1);
    assert_eq!(session.snapshot().lifecycle, Lifecycle::Released);
    assert_eq!(tls_now(), ambient);
}

/// Secondary panic payload. Its destructor must never run: the library
/// leaks the secondary payload instead of dropping it.
struct SecondaryPayload {
    drops: Arc<AtomicUsize>,
}

impl Drop for SecondaryPayload {
    fn drop(&mut self) {
        inc(&self.drops);
    }
}

/// Primary panic payload with a hostile destructor: it observes that the
/// callback is still counted active, attempts a self-unload (recorded),
/// then panics again with a [`SecondaryPayload`].
struct HostilePayload {
    primary_drops: Arc<AtomicUsize>,
    secondary_drops: Arc<AtomicUsize>,
    session_slot: Arc<Mutex<Option<TickSession>>>,
    active_during_drop: Arc<AtomicUsize>,
    unload_during_drop: Arc<Mutex<Option<UnloadOutcome>>>,
}

impl Drop for HostilePayload {
    fn drop(&mut self) {
        inc(&self.primary_drops);
        let session = lock(&self.session_slot).clone();
        if let Some(session) = session {
            let snapshot = session.snapshot();
            self.active_during_drop
                .store(snapshot.active_callbacks, Ordering::SeqCst);
            let outcome = session.unload(Duration::ZERO);
            *lock(&self.unload_during_drop) = Some(outcome);
        }
        std::panic::panic_any(SecondaryPayload {
            drops: Arc::clone(&self.secondary_drops),
        });
    }
}

#[test]
fn hostile_payload_drop_panic_is_contained_and_permanently_retains() {
    let ambient = reset_ambient();
    let session_slot: Arc<Mutex<Option<TickSession>>> = Arc::new(Mutex::new(None));
    let body_runs = Arc::new(AtomicUsize::new(0));
    let primary_drops = Arc::new(AtomicUsize::new(0));
    let secondary_drops = Arc::new(AtomicUsize::new(0));
    let active_during_drop = Arc::new(AtomicUsize::new(0));
    let unload_during_drop: Arc<Mutex<Option<UnloadOutcome>>> = Arc::new(Mutex::new(None));
    let (pin_drops, pin) = retention_pin();

    let slot_in_body = Arc::clone(&session_slot);
    let body_counter = Arc::clone(&body_runs);
    let primary_in_body = Arc::clone(&primary_drops);
    let secondary_in_body = Arc::clone(&secondary_drops);
    let active_in_body = Arc::clone(&active_during_drop);
    let unload_in_body = Arc::clone(&unload_during_drop);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            let session = lock(&slot_in_body)
                .clone()
                .expect("session installed before dispatch");
            std::panic::panic_any(HostilePayload {
                primary_drops: Arc::clone(&primary_in_body),
                secondary_drops: Arc::clone(&secondary_in_body),
                session_slot: Arc::new(Mutex::new(Some(session))),
                active_during_drop: Arc::clone(&active_in_body),
                unload_during_drop: Arc::clone(&unload_in_body),
            })
        },
    );
    *lock(&session_slot) = Some(session.clone());

    let ticket = session
        .activation(PHASE, provider(7, 0xDA07, 0xD107))
        .expect("hostile ticket");

    // Top-level containment proof: neither the primary panic nor the
    // secondary panic from its destructor escapes dispatch.
    let report = match catch_unwind(AssertUnwindSafe(|| session.dispatch(&ticket))) {
        Ok(report) => report,
        Err(_) => panic!("hostile payload panic escaped dispatch containment"),
    };
    assert_eq!(
        report.outcome,
        DispatchOutcome::Panicked {
            payload_drop_panicked: true
        }
    );
    assert!(report.started);
    assert!(report.context_restored);

    assert_eq!(load(&body_runs), 1);
    assert_eq!(load(&primary_drops), 1);
    assert_eq!(
        load(&secondary_drops),
        0,
        "secondary payload must be leaked, not dropped"
    );
    assert_eq!(load(&active_during_drop), 1);
    assert_eq!(
        *lock(&unload_during_drop),
        Some(UnloadOutcome::Retained(RetainReason::WouldDeadlock))
    );
    assert_eq!(tls_now(), ambient);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.lifecycle, Lifecycle::Retained);
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.callback_panics, 1);
    assert_eq!(snapshot.payload_drop_panics, 1);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(snapshot.cleanup_attempts, 0);
    assert_eq!(snapshot.release_commits, 0);
    assert_eq!(load(&pin_drops), 0);

    // Permanent retention: repeated unload stays retained, root pinned.
    for _ in 0..2 {
        assert_eq!(
            session.unload(Duration::ZERO),
            UnloadOutcome::Retained(RetainReason::PanicPayloadDestructor)
        );
    }
    assert_eq!(load(&pin_drops), 0);
    assert_eq!(session.snapshot().release_commits, 0);
    assert_eq!(load(&primary_drops), 1);
    assert_eq!(load(&secondary_drops), 0);
    assert_eq!(tls_now(), ambient);
}

struct ClockCase {
    session: TickSession,
    ok: Arc<AtomicUsize>,
    exhausted: Arc<AtomicUsize>,
    invalid: Arc<AtomicUsize>,
    pin_drops: Arc<AtomicUsize>,
}

fn clock_case(budget: BudgetPolicy, plan: Vec<(Duration, u32)>) -> ClockCase {
    let clock = SyntheticClock::default();
    let callback_clock = clock.clone();
    let ok = Arc::new(AtomicUsize::new(0));
    let exhausted = Arc::new(AtomicUsize::new(0));
    let invalid = Arc::new(AtomicUsize::new(0));
    let ok_in_body = Arc::clone(&ok);
    let exhausted_in_body = Arc::clone(&exhausted);
    let invalid_in_body = Arc::clone(&invalid);
    let (pin_drops, pin) = retention_pin();
    let session = TickSession::with_clock_and_retention(
        budget,
        clock,
        pin,
        move |lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            for (advance, work) in &plan {
                if !advance.is_zero() {
                    // Fixture-clock advances in these plans cannot overflow.
                    let _ = callback_clock.advance(*advance);
                }
                match lease.checkpoint(*work) {
                    Ok(()) => inc(&ok_in_body),
                    Err(BudgetCheckpoint::Exhausted) => inc(&exhausted_in_body),
                    Err(BudgetCheckpoint::InvalidLease) => inc(&invalid_in_body),
                }
            }
            Ok(())
        },
    );
    ClockCase {
        session,
        ok,
        exhausted,
        invalid,
        pin_drops,
    }
}

#[test]
fn synthetic_clock_work_and_elapsed_boundaries_are_exact() {
    let ambient = reset_ambient();

    // Work exactly at the maximum is accepted.
    {
        let case = clock_case(
            BudgetPolicy {
                max_work: 5,
                max_elapsed: Duration::from_secs(60),
            },
            vec![(Duration::ZERO, 2), (Duration::ZERO, 3)],
        );
        let ticket = case
            .session
            .activation(PHASE, provider(7, 0xCA01, 0xC101))
            .expect("work-boundary ticket");
        let report = case.session.dispatch(&ticket);
        assert_eq!(report.outcome, DispatchOutcome::Completed);
        assert_eq!(report.work_used, 5);
        assert_eq!(report.elapsed, Duration::ZERO);
        assert!(!report.over_budget);
        assert_eq!(load(&case.ok), 2);
        assert_eq!(load(&case.exhausted), 0);
        assert_eq!(load(&case.invalid), 0);
        let snapshot = case.session.snapshot();
        assert_eq!(snapshot.budget_overruns, 0);
        assert_eq!(snapshot.lifecycle, Lifecycle::Open);
        assert_eq!(tls_now(), ambient);
        assert_eq!(case.session.unload(Duration::ZERO), UnloadOutcome::Released);
        assert_eq!(load(&case.pin_drops), 1);
    }

    // One unit over the maximum exhausts; the callback ignores the
    // checkpoint error and returns Ok, yet dispatch is BudgetExceeded.
    {
        let case = clock_case(
            BudgetPolicy {
                max_work: 5,
                max_elapsed: Duration::from_secs(60),
            },
            vec![(Duration::ZERO, 2), (Duration::ZERO, 4)],
        );
        let ticket = case
            .session
            .activation(PHASE, provider(7, 0xCA02, 0xC102))
            .expect("over-work ticket");
        let report = case.session.dispatch(&ticket);
        assert_eq!(report.outcome, DispatchOutcome::BudgetExceeded);
        assert!(report.started);
        assert_eq!(report.work_used, 6);
        assert_eq!(report.elapsed, Duration::ZERO);
        assert!(report.over_budget);
        assert_eq!(load(&case.ok), 1);
        assert_eq!(load(&case.exhausted), 1);
        assert_eq!(load(&case.invalid), 0);
        let snapshot = case.session.snapshot();
        assert_eq!(snapshot.starts, 1);
        assert_eq!(snapshot.returns, 1);
        assert_eq!(snapshot.budget_overruns, 1);
        assert_eq!(snapshot.lifecycle, Lifecycle::Closed);
        assert_eq!(tls_now(), ambient);
        assert_eq!(case.session.unload(Duration::ZERO), UnloadOutcome::Released);
        assert_eq!(load(&case.pin_drops), 1);
    }

    // Elapsed one nanosecond below the boundary is accepted.
    {
        let just_below = Duration::new(0, 999_999_999);
        let case = clock_case(
            BudgetPolicy {
                max_work: 64,
                max_elapsed: Duration::from_secs(1),
            },
            vec![(just_below, 1)],
        );
        let ticket = case
            .session
            .activation(PHASE, provider(7, 0xCA03, 0xC103))
            .expect("below-elapsed ticket");
        let report = case.session.dispatch(&ticket);
        assert_eq!(report.outcome, DispatchOutcome::Completed);
        assert_eq!(report.elapsed, just_below);
        assert!(!report.over_budget);
        assert_eq!(load(&case.ok), 1);
        assert_eq!(load(&case.exhausted), 0);
        assert_eq!(case.session.snapshot().budget_overruns, 0);
        assert_eq!(tls_now(), ambient);
        assert_eq!(case.session.unload(Duration::ZERO), UnloadOutcome::Released);
        assert_eq!(load(&case.pin_drops), 1);
    }

    // Elapsed exactly at the boundary exhausts (no sleeping involved).
    {
        let case = clock_case(
            BudgetPolicy {
                max_work: 64,
                max_elapsed: Duration::from_secs(1),
            },
            vec![(Duration::from_secs(1), 1)],
        );
        let ticket = case
            .session
            .activation(PHASE, provider(7, 0xCA04, 0xC104))
            .expect("at-elapsed ticket");
        let report = case.session.dispatch(&ticket);
        assert_eq!(report.outcome, DispatchOutcome::BudgetExceeded);
        assert_eq!(report.elapsed, Duration::from_secs(1));
        assert!(report.over_budget);
        assert_eq!(report.work_used, 1);
        assert_eq!(load(&case.ok), 0);
        assert_eq!(load(&case.exhausted), 1);
        assert_eq!(load(&case.invalid), 0);
        assert_eq!(case.session.snapshot().budget_overruns, 1);
        assert_eq!(tls_now(), ambient);
        assert_eq!(case.session.unload(Duration::ZERO), UnloadOutcome::Released);
        assert_eq!(load(&case.pin_drops), 1);
    }
}

struct LatchedObserved {
    entered: bool,
    active_before_unload: usize,
    starts_before_unload: u64,
    unload: UnloadOutcome,
    active_after_unload: usize,
    release_commits_after_unload: u64,
    pin_drops_during_unload: usize,
}

#[test]
fn latched_callback_observer_close_and_zero_unload_retain_until_release() {
    let ambient = reset_ambient();
    let gate = Gate::new();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let wait_released = Arc::new(AtomicUsize::new(0));
    let (pin_drops, pin) = retention_pin();

    let gate_in_body = Arc::clone(&gate);
    let body_counter = Arc::clone(&body_runs);
    let wait_counter = Arc::clone(&wait_released);
    let session = TickSession::with_retention(
        generous_budget(),
        pin,
        move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            if gate_in_body.enter_and_wait() {
                inc(&wait_counter);
                Ok(())
            } else {
                Err(CallbackFault(99))
            }
        },
    );
    let ticket = session
        .activation(PHASE, provider(7, 0x1A01, 0x1A01))
        .expect("latched ticket");

    // Main (creating) thread dispatches; the scoped observer only
    // controls close/unload and releases the latch afterwards.
    let session_ref = &session;
    let gate_observer = Arc::clone(&gate);
    let pin_drops_observer = Arc::clone(&pin_drops);
    let (report, observed) = std::thread::scope(|scope| {
        let observer = scope.spawn(move || {
            let entered = gate_observer.wait_entered();
            let before = session_ref.snapshot();
            session_ref.close();
            let unload = session_ref.unload(Duration::ZERO);
            let after = session_ref.snapshot();
            let observed = LatchedObserved {
                entered,
                active_before_unload: before.active_callbacks,
                starts_before_unload: before.starts,
                unload,
                active_after_unload: after.active_callbacks,
                release_commits_after_unload: after.release_commits,
                pin_drops_during_unload: load(&pin_drops_observer),
            };
            gate_observer.release();
            observed
        });
        let report = session.dispatch(&ticket);
        let observed = match observer.join() {
            Ok(observed) => observed,
            Err(_) => panic!("scoped observer panicked"),
        };
        (report, observed)
    });

    assert!(observed.entered);
    assert_eq!(observed.active_before_unload, 1);
    assert_eq!(observed.starts_before_unload, 1);
    assert_eq!(
        observed.unload,
        UnloadOutcome::Retained(RetainReason::ActiveCallback)
    );
    assert_eq!(observed.active_after_unload, 1);
    assert_eq!(observed.release_commits_after_unload, 0);
    assert_eq!(observed.pin_drops_during_unload, 0);

    assert_eq!(report.outcome, DispatchOutcome::Completed);
    assert!(report.started);
    assert!(report.context_restored);
    assert_eq!(load(&body_runs), 1);
    assert_eq!(load(&wait_released), 1);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(snapshot.lifecycle, Lifecycle::Closed);
    assert_eq!(load(&pin_drops), 0);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
    assert_eq!(session.snapshot().release_commits, 1);
}

struct ClockLatchedObserved {
    entered: bool,
    active_before_advance: usize,
    starts_before_advance: u64,
    advance_ok: bool,
    clock_now: Duration,
}

#[test]
fn latched_callback_clock_advance_by_observer_reports_overrun_and_releases_once() {
    let ambient = reset_ambient();
    let gate = Gate::new();
    let clock = SyntheticClock::default();
    let observer_clock = clock.clone();
    let body_runs = Arc::new(AtomicUsize::new(0));
    let wait_released = Arc::new(AtomicUsize::new(0));
    let (pin_drops, pin) = retention_pin();

    let gate_in_body = Arc::clone(&gate);
    let body_counter = Arc::clone(&body_runs);
    let wait_counter = Arc::clone(&wait_released);
    let session = TickSession::with_clock_and_retention(
        BudgetPolicy {
            max_work: 64,
            max_elapsed: Duration::from_secs(10),
        },
        clock,
        pin,
        move |lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
            inc(&body_counter);
            if gate_in_body.enter_and_wait() {
                inc(&wait_counter);
            }
            // Checkpoint result deliberately ignored; cooperative budget
            // reporting is the dispatcher's job. The callback itself is
            // never interrupted while latched.
            let _ = lease.checkpoint(1);
            Ok(())
        },
    );
    let ticket = session
        .activation(PHASE, provider(7, 0x2B01, 0x2B01))
        .expect("clock-latched ticket");

    let session_ref = &session;
    let gate_observer = Arc::clone(&gate);
    let (report, observed) = std::thread::scope(|scope| {
        let observer = scope.spawn(move || {
            let entered = gate_observer.wait_entered();
            let before = session_ref.snapshot();
            let advance_ok = observer_clock.advance(Duration::from_secs(11)).is_ok();
            let clock_now = observer_clock.now();
            let observed = ClockLatchedObserved {
                entered,
                active_before_advance: before.active_callbacks,
                starts_before_advance: before.starts,
                advance_ok,
                clock_now,
            };
            gate_observer.release();
            observed
        });
        let report = session.dispatch(&ticket);
        let observed = match observer.join() {
            Ok(observed) => observed,
            Err(_) => panic!("scoped observer panicked"),
        };
        (report, observed)
    });

    assert!(observed.entered);
    assert_eq!(observed.active_before_advance, 1);
    assert_eq!(observed.starts_before_advance, 1);
    assert!(observed.advance_ok);
    assert_eq!(observed.clock_now, Duration::from_secs(11));

    assert_eq!(report.outcome, DispatchOutcome::BudgetExceeded);
    assert!(report.started);
    assert!(report.context_restored);
    assert!(report.over_budget);
    assert_eq!(report.work_used, 1);
    assert_eq!(report.elapsed, Duration::from_secs(11));
    assert_eq!(load(&body_runs), 1);
    assert_eq!(load(&wait_released), 1);

    let snapshot = session.snapshot();
    assert_eq!(snapshot.starts, 1);
    assert_eq!(snapshot.returns, 1);
    assert_eq!(snapshot.budget_overruns, 1);
    assert_eq!(snapshot.active_callbacks, 0);
    assert_eq!(snapshot.lifecycle, Lifecycle::Closed);
    assert_eq!(load(&pin_drops), 0);
    assert_eq!(tls_now(), ambient);

    assert_eq!(session.unload(Duration::ZERO), UnloadOutcome::Released);
    assert_eq!(load(&pin_drops), 1);
    assert_eq!(session.snapshot().release_commits, 1);
    assert_eq!(tls_now(), ambient);
}
