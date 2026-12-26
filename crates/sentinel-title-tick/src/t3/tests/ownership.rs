use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::*;

const SCRATCH: u64 = 0x5C12_5C12_5C12_5C12;

fn storage_weak(experiment: &Experiment) -> Weak<Mutex<Storage>> {
    let state = experiment
        .inner
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    Arc::downgrade(
        state
            .storage
            .as_ref()
            .expect("committed storage retained in state"),
    )
}

fn assert_inflight_debt(snapshot: &Snapshot) {
    assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 0);
    assert_eq!(snapshot.completions, 0);
    assert_eq!(snapshot.active_source, 1);
    assert_eq!(snapshot.active_callback, 1);
    assert_eq!(snapshot.active_native, 1);
    assert!(snapshot.storage_retained);
    assert!(snapshot.root_retained);
}

#[test]
fn t3_panic_retains_actual_inner_and_storage_after_handles_dropped() {
    let (experiment, mut environment, _clock) = fixture();
    let live = Cell::new(true);
    let lease = environment.lease(&live);
    let mut request = Request::getter();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_mock = Arc::clone(&calls);
    let status = invoke(
        &experiment,
        &lease,
        &mut environment,
        &mut request,
        move |call, _env| {
            calls_in_mock.fetch_add(1, Ordering::SeqCst);
            call.returns.value[0] = SCRATCH;
            panic!("synthetic ownership panic");
        },
    );
    assert_eq!(status, NativeCallStatus::Fault);
    assert_eq!(request.status, NativeCallStatus::Fault);
    assert!(request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_inflight_debt(&experiment.snapshot());
    assert_eq!(
        experiment.unload(),
        UnloadOutcome::Retained(RetainReason::SourceNotFenced)
    );

    // Actual ownership, not boolean flags: both weak handles are taken
    // before the only Experiment handle is dropped.
    let inner_weak = Arc::downgrade(&experiment.inner);
    let storage_weak = storage_weak(&experiment);
    drop(experiment);

    // The self-root cycle in Inner and the retained state storage keep the
    // real allocations alive after every Experiment handle is gone.
    let inner = inner_weak
        .upgrade()
        .expect("root cycle retains Inner after handles dropped");
    {
        let root = inner.root.lock().unwrap_or_else(|error| error.into_inner());
        assert!(root.is_some(), "actual root Arc slot retained");
    }
    {
        let state = inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert_inflight_debt(&state.snapshot);
    }
    let storage_arc = storage_weak
        .upgrade()
        .expect("state storage retained after handles dropped");
    let storage = storage_arc
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    assert_eq!(storage.returns.value[0], SCRATCH);
    assert_eq!(storage.returns.left, LEFT_CANARY);
    assert_eq!(storage.returns.right, RIGHT_CANARY);
    assert_eq!(storage.before.global_dword, Some(0x1234_5678));
    assert!(storage.after.is_none());
}

#[test]
fn t3_clean_fence_and_unload_release_actual_inner_and_storage() {
    let (experiment, mut environment, _clock) = fixture();
    let live = Cell::new(true);
    let lease = environment.lease(&live);
    let mut request = Request::getter();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_mock = Arc::clone(&calls);
    let status = invoke(
        &experiment,
        &lease,
        &mut environment,
        &mut request,
        move |call, env| {
            calls_in_mock.fetch_add(1, Ordering::SeqCst);
            write_low(call, env);
        },
    );
    assert_eq!(status, NativeCallStatus::Ok);
    assert!(request.started);
    assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // No retry after the clean call: entries stay at exactly one.
    let mut retry_request = Request::getter();
    let retry_calls = Arc::new(AtomicUsize::new(0));
    let retry_calls_in_mock = Arc::clone(&retry_calls);
    let retry_status = invoke(
        &experiment,
        &lease,
        &mut environment,
        &mut retry_request,
        move |call, env| {
            retry_calls_in_mock.fetch_add(1, Ordering::SeqCst);
            write_low(call, env);
        },
    );
    assert_eq!(retry_status, NativeCallStatus::Duplicate);
    assert_eq!(retry_calls.load(Ordering::SeqCst), 0);
    assert!(!retry_request.started);
    assert_eq!(retry_request.returns, PAYLOAD_CANARIES);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    assert_eq!(snapshot.completions, 1);

    let inner_weak = Arc::downgrade(&experiment.inner);
    let storage_weak = storage_weak(&experiment);
    assert!(inner_weak.upgrade().is_some());
    assert!(storage_weak.upgrade().is_some());

    experiment.close();
    assert!(experiment.fake_qualified_fence_and_drain());
    assert_eq!(experiment.unload(), UnloadOutcome::Released);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.release_commits, 1);
    assert!(!snapshot.storage_retained);
    assert!(!snapshot.root_retained);

    drop(experiment);
    assert!(
        inner_weak.upgrade().is_none(),
        "Inner released once root and handles are gone"
    );
    assert!(
        storage_weak.upgrade().is_none(),
        "storage released once unload takes it and handles are gone"
    );
}

#[test]
fn t3_precommit_rejection_releases_preparation_root() {
    let (experiment, mut environment, _clock) = fixture();
    let live = Cell::new(true);
    let lease = environment.lease(&live);
    environment.observed.tls.as_mut().unwrap().block = 0;
    let mut request = Request::getter();
    let mut calls = 0;
    assert_eq!(
        invoke(
            &experiment,
            &lease,
            &mut environment,
            &mut request,
            |_, _| calls += 1
        ),
        NativeCallStatus::NotReady
    );
    assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.active_source, 0);
    assert_eq!(snapshot.active_callback, 0);
    assert_eq!(snapshot.active_native, 0);
    assert!(!snapshot.storage_retained);
    assert!(!snapshot.root_retained);
    assert!(lock(&experiment.inner.root).is_none());
    let weak = Arc::downgrade(&experiment.inner);
    drop(experiment);
    assert!(weak.upgrade().is_none());
}

struct PanicPayload(Arc<AtomicUsize>);

impl Drop for PanicPayload {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("hostile mock payload destructor");
    }
}

#[test]
fn t3_panic_payload_is_forgotten_and_never_dropped() {
    let (experiment, mut environment, _clock) = fixture();
    let live = Cell::new(true);
    let lease = environment.lease(&live);
    let mut request = Request::getter();
    let calls = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let calls_in_mock = Arc::clone(&calls);
    let payload_drops = Arc::clone(&drops);
    let status = invoke(
        &experiment,
        &lease,
        &mut environment,
        &mut request,
        move |_call, _env| {
            calls_in_mock.fetch_add(1, Ordering::SeqCst);
            std::panic::panic_any(PanicPayload(payload_drops));
        },
    );
    assert_eq!(status, NativeCallStatus::Fault);
    assert_eq!(request.status, NativeCallStatus::Fault);
    assert!(request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The core forgets the unwind payload rather than destroying it across
    // the boundary, so its Drop counter must stay at zero.
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    assert_inflight_debt(&experiment.snapshot());
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(
        experiment.unload(),
        UnloadOutcome::Retained(RetainReason::SourceNotFenced)
    );
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    assert_inflight_debt(&experiment.snapshot());
}

#[test]
fn t3_reentry_during_mock_is_duplicate_without_deadlock() {
    let (experiment, mut environment, _clock) = fixture();
    let live = Cell::new(true);
    let lease = environment.lease(&live);
    let mut inner_environment = FakeEnvironment {
        observed: environment.observed,
        host: environment.host,
        restore_fails: environment.restore_fails,
    };
    let inner_live = Cell::new(true);
    let inner_lease = inner_environment.lease(&inner_live);
    let inner_experiment = experiment.clone();
    let outer_calls = Arc::new(AtomicUsize::new(0));
    let inner_calls = Arc::new(AtomicUsize::new(0));
    let inner_outcome: Arc<Mutex<Option<(NativeCallStatus, bool, [u64; 8])>>> =
        Arc::new(Mutex::new(None));
    let outer_calls_in_mock = Arc::clone(&outer_calls);
    let inner_calls_in_mock = Arc::clone(&inner_calls);
    let inner_outcome_in_mock = Arc::clone(&inner_outcome);
    let mut request = Request::getter();
    let status = invoke(
        &experiment,
        &lease,
        &mut environment,
        &mut request,
        move |call, env| {
            outer_calls_in_mock.fetch_add(1, Ordering::SeqCst);
            // Reenter the same experiment on this thread while the outer
            // mock is in flight. Commitment already happened, so this must
            // reject as Duplicate without deadlocking on the policy gate.
            let mut inner_request = Request::getter();
            let inner_status = inner_experiment.call_mock(
                &inner_lease,
                &mut inner_environment,
                &mut inner_request,
                std::time::Duration::from_secs(30),
                |_| {},
                move |inner_call, inner_env| {
                    inner_calls_in_mock.fetch_add(1, Ordering::SeqCst);
                    write_low(inner_call, inner_env);
                },
            );
            *inner_outcome_in_mock
                .lock()
                .unwrap_or_else(|error| error.into_inner()) =
                Some((inner_status, inner_request.started, inner_request.returns));
            write_low(call, env);
        },
    );
    assert_eq!(status, NativeCallStatus::Ok);
    assert!(request.started);
    assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
    assert_eq!(&request.returns[1..], &[0u64; 7][..]);
    assert_eq!(outer_calls.load(Ordering::SeqCst), 1);
    let (inner_status, inner_started, inner_returns) = inner_outcome
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .expect("inner reentry outcome recorded");
    assert_eq!(inner_status, NativeCallStatus::Duplicate);
    assert!(!inner_started);
    assert_eq!(inner_returns, PAYLOAD_CANARIES);
    assert_eq!(inner_calls.load(Ordering::SeqCst), 0);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::FinishedClean);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    assert_eq!(snapshot.completions, 1);
    assert_eq!(snapshot.active_source, 0);
    assert_eq!(snapshot.active_callback, 0);
    assert_eq!(snapshot.active_native, 0);
}
