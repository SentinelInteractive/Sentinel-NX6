use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use super::*;

fn assert_retained_inflight(snapshot: &Snapshot) {
    assert_eq!(snapshot.active_source, 1);
    assert_eq!(snapshot.active_callback, 1);
    assert_eq!(snapshot.active_native, 1);
    assert!(snapshot.storage_retained);
    assert!(snapshot.root_retained);
    assert_eq!(snapshot.release_commits, 0);
}

fn assert_no_active(snapshot: &Snapshot) {
    assert_eq!(snapshot.active_source, 0);
    assert_eq!(snapshot.active_callback, 0);
    assert_eq!(snapshot.active_native, 0);
}

#[test]
fn t3_deadline_before_start_rejects() {
    // Pre-expired: the shared synthetic clock is already past the deadline
    // before admission, so the mock must never be entered.
    let (experiment, mut environment, clock) = fixture();
    clock.advance(Duration::from_secs(31)).unwrap();
    let live = Cell::new(true);
    let lease = environment.lease(&live);
    let mut request = Request::getter();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_in_mock = Arc::clone(&calls);
    let status = experiment.call_mock(
        &lease,
        &mut environment,
        &mut request,
        Duration::from_secs(30),
        |_| {},
        move |call, env| {
            calls_in_mock.fetch_add(1, Ordering::SeqCst);
            write_low(call, env);
        },
    );
    assert_eq!(status, NativeCallStatus::TimedOut);
    assert_rejected(
        &experiment,
        &request,
        calls.load(Ordering::SeqCst),
        NativeCallStatus::TimedOut,
    );

    // Held mock: advancing the clock past the deadline while the safe mock is
    // blocked cannot make the synchronous tick return a timeout. The tick
    // stays active and retained until the mock is released; only then does
    // the post-return deadline excess report TimedOut with Started=true and
    // no published payload.
    let (experiment, mut environment, clock) = fixture();
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let calls = Arc::new(AtomicUsize::new(0));
    let finished = Arc::new(AtomicBool::new(false));
    let mut retry_environment = FakeEnvironment {
        observed: environment.observed,
        host: environment.host,
        restore_fails: environment.restore_fails,
    };
    let (status, request) = thread::scope(|scope| {
        let worker_experiment = experiment.clone();
        let worker_calls = Arc::clone(&calls);
        let worker_finished = Arc::clone(&finished);
        let handle = scope.spawn(move || {
            let live = Cell::new(true);
            let lease = environment.lease(&live);
            let mut request = Request::getter();
            let status = worker_experiment.call_mock(
                &lease,
                &mut environment,
                &mut request,
                Duration::from_secs(30),
                |_| {},
                move |call, env| {
                    worker_calls.fetch_add(1, Ordering::SeqCst);
                    let _ = entered_tx.send(());
                    release_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("release before watchdog");
                    write_low(call, env);
                },
            );
            worker_finished.store(true, Ordering::SeqCst);
            (status, request)
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("held mock entry signal");
        clock.advance(Duration::from_secs(31)).unwrap();
        assert!(
            !finished.load(Ordering::SeqCst),
            "held tick returned before mock release"
        );
        let held = experiment.snapshot();
        assert_retained_inflight(&held);
        assert_eq!(held.permit, Permit::Committed);
        assert_eq!(held.commitments, 1);
        assert_eq!(held.native_entries, 1);
        assert_eq!(held.normal_returns, 0);
        assert_eq!(held.completions, 0);
        release_tx.send(()).expect("release held mock");
        handle.join().expect("held worker panicked")
    });
    assert_eq!(status, NativeCallStatus::TimedOut);
    assert!(request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // A timeout failure keeps the debt counters and retained storage/root;
    // no fence or clean unload is available for a failed call.
    let snapshot = experiment.snapshot();
    assert_retained_inflight(&snapshot);
    assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    assert_eq!(snapshot.completions, 0);
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(
        experiment.unload(),
        UnloadOutcome::Retained(RetainReason::SourceNotFenced)
    );
    assert_retained_inflight(&experiment.snapshot());

    // No second entry after the timed-out call: the consumed permit makes
    // any later request a global Duplicate without invoking the mock.
    let retry_live = Cell::new(true);
    let retry_lease = retry_environment.lease(&retry_live);
    let mut retry_request = Request::getter();
    let retry_calls = Arc::new(AtomicUsize::new(0));
    let retry_calls_in_mock = Arc::clone(&retry_calls);
    let retry_status = experiment.call_mock(
        &retry_lease,
        &mut retry_environment,
        &mut retry_request,
        Duration::from_secs(60),
        |_| {},
        move |call, env| {
            retry_calls_in_mock.fetch_add(1, Ordering::SeqCst);
            write_low(call, env);
        },
    );
    assert_eq!(retry_status, NativeCallStatus::Duplicate);
    assert_eq!(retry_calls.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!retry_request.started);
    assert_eq!(retry_request.returns, PAYLOAD_CANARIES);
    assert_eq!(experiment.snapshot().native_entries, 1);
}

#[test]
fn t3_panic_after_start_is_uncertain() {
    // Safe Rust mock unwind only. This does not qualify Windows SEH or
    // access-violation containment, which remains a separate live prerequisite.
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
            call.returns.value[0] = 0xDEAD_0000_0000_0001;
            panic!("synthetic mock panic after start");
        },
    );
    assert_eq!(status, NativeCallStatus::Fault);
    assert_eq!(request.status, NativeCallStatus::Fault);
    assert!(request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 0);
    assert_eq!(snapshot.completions, 0);
    assert_retained_inflight(&snapshot);
    assert!(!snapshot.source_fenced);
    assert_eq!(snapshot.fence_drains, 0);

    // No cleanup or fence release is possible without independent proof.
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(
        experiment.unload(),
        UnloadOutcome::Retained(RetainReason::SourceNotFenced)
    );
    assert_retained_inflight(&experiment.snapshot());

    // No retry: a later request must not enter the mock again or publish.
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
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!retry_request.started);
    assert_eq!(retry_request.returns, PAYLOAD_CANARIES);
    assert_eq!(experiment.snapshot().native_entries, 1);
}

#[test]
fn t3_close_retains_inflight_call_and_never_reports_clean_unload() {
    // Close-first: the worker signals ready and waits before entering
    // call_mock, so main's close must win before any commitment. The
    // released worker then rejects with zero native entries.
    let (experiment, mut environment, _clock) = fixture();
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let calls = Arc::new(AtomicUsize::new(0));
    let worker_calls = Arc::clone(&calls);
    let worker_experiment = experiment.clone();
    let (status, request) = thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let live = Cell::new(true);
            let lease = environment.lease(&live);
            let mut request = Request::getter();
            let _ = ready_tx.send(());
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("release before watchdog");
            let status = worker_experiment.call_mock(
                &lease,
                &mut environment,
                &mut request,
                Duration::from_secs(30),
                |_| {},
                move |call, env| {
                    worker_calls.fetch_add(1, Ordering::SeqCst);
                    write_low(call, env);
                },
            );
            (status, request)
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("close-first worker ready signal");
        experiment.close();
        release_tx.send(()).expect("release close-first worker");
        handle.join().expect("close-first worker panicked")
    });
    assert_eq!(status, NativeCallStatus::StaleRequest);
    assert_rejected(
        &experiment,
        &request,
        calls.load(Ordering::SeqCst),
        NativeCallStatus::StaleRequest,
    );
    let snapshot = experiment.snapshot();
    assert!(!snapshot.admission_open);
    assert_no_active(&snapshot);
    assert_eq!(snapshot.normal_returns, 0);
    assert_eq!(snapshot.completions, 0);
    assert!(experiment.fake_qualified_fence_and_drain());
    let snapshot = experiment.snapshot();
    assert!(snapshot.source_fenced);
    assert_eq!(snapshot.fence_drains, 1);
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(experiment.snapshot().fence_drains, 1);
    assert_eq!(experiment.unload(), UnloadOutcome::Released);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.release_commits, 1);
    assert!(!snapshot.storage_retained);
    assert!(!snapshot.root_retained);
    assert_eq!(experiment.unload(), UnloadOutcome::AlreadyReleased);

    // Commit-first: the mock blocks after native entry. Close and unload
    // while held retain source/callback/native counts at one each and
    // release nothing. A competing thread request is a global Duplicate
    // with total native entries still exactly one.
    let (experiment, mut environment, _clock) = fixture();
    let mut competing_environment = FakeEnvironment {
        observed: environment.observed,
        host: environment.host,
        restore_fails: environment.restore_fails,
    };
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let calls = Arc::new(AtomicUsize::new(0));
    let worker_calls = Arc::clone(&calls);
    let worker_experiment = experiment.clone();
    let (status, request) = thread::scope(|scope| {
        let handle = scope.spawn(move || {
            let live = Cell::new(true);
            let lease = environment.lease(&live);
            let mut request = Request::getter();
            let status = worker_experiment.call_mock(
                &lease,
                &mut environment,
                &mut request,
                Duration::from_secs(30),
                |_| {},
                move |call, env| {
                    worker_calls.fetch_add(1, Ordering::SeqCst);
                    let _ = entered_tx.send(());
                    release_rx
                        .recv_timeout(Duration::from_secs(5))
                        .expect("release before watchdog");
                    write_low(call, env);
                },
            );
            (status, request)
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("commit-first mock entry signal");

        let competing_live = Cell::new(true);
        let competing_lease = competing_environment.lease(&competing_live);
        let mut competing_request = Request::getter();
        let competing_calls = Arc::new(AtomicUsize::new(0));
        let competing_calls_in_mock = Arc::clone(&competing_calls);
        let competing_status = experiment.call_mock(
            &competing_lease,
            &mut competing_environment,
            &mut competing_request,
            Duration::from_secs(30),
            |_| {},
            move |call, env| {
                competing_calls_in_mock.fetch_add(1, Ordering::SeqCst);
                write_low(call, env);
            },
        );
        assert_eq!(competing_status, NativeCallStatus::Duplicate);
        assert!(!competing_request.started);
        assert_eq!(competing_request.returns, PAYLOAD_CANARIES);
        assert_eq!(competing_calls.load(Ordering::SeqCst), 0);
        assert_eq!(experiment.snapshot().native_entries, 1);

        experiment.close();
        let held = experiment.snapshot();
        assert!(!held.admission_open);
        assert_retained_inflight(&held);
        assert_eq!(held.permit, Permit::Committed);
        assert_eq!(held.commitments, 1);
        assert_eq!(held.native_entries, 1);
        assert_eq!(held.normal_returns, 0);
        assert_eq!(held.completions, 0);
        assert_eq!(
            experiment.unload(),
            UnloadOutcome::Retained(RetainReason::SourceNotFenced)
        );
        assert!(!experiment.fake_qualified_fence_and_drain());
        assert_retained_inflight(&experiment.snapshot());

        release_tx.send(()).expect("release held mock");
        handle.join().expect("commit-first worker panicked")
    });

    // Exactly one normal return/completion after release. Storage and the
    // resident root stay retained, and unload stays retained until the one
    // qualified fence/drain, after which release commits exactly once.
    assert_eq!(status, NativeCallStatus::Ok);
    assert!(request.started);
    assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
    assert_eq!(&request.returns[1..], &[0u64; 7][..]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    assert_eq!(snapshot.completions, 1);
    assert_no_active(&snapshot);
    assert!(snapshot.storage_retained);
    assert!(snapshot.root_retained);
    assert_eq!(snapshot.release_commits, 0);
    assert!(!snapshot.source_fenced);
    assert_eq!(
        experiment.unload(),
        UnloadOutcome::Retained(RetainReason::SourceNotFenced)
    );
    assert!(experiment.fake_qualified_fence_and_drain());
    let snapshot = experiment.snapshot();
    assert!(snapshot.source_fenced);
    assert_eq!(snapshot.fence_drains, 1);
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(experiment.snapshot().fence_drains, 1);
    assert_no_active(&snapshot);
    assert_eq!(experiment.unload(), UnloadOutcome::Released);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.release_commits, 1);
    assert!(!snapshot.storage_retained);
    assert!(!snapshot.root_retained);
    assert_eq!(experiment.unload(), UnloadOutcome::AlreadyReleased);
    assert_eq!(experiment.snapshot().release_commits, 1);

    // No retries after release: the mock is never entered again.
    let retry_live = Cell::new(true);
    let retry_lease = competing_environment.lease(&retry_live);
    let mut retry_request = Request::getter();
    let retry_calls = Arc::new(AtomicUsize::new(0));
    let retry_calls_in_mock = Arc::clone(&retry_calls);
    let retry_status = experiment.call_mock(
        &retry_lease,
        &mut competing_environment,
        &mut retry_request,
        Duration::from_secs(30),
        |_| {},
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
}
