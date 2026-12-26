//! Synthetic integration of the private T3 policy with the existing
//! `FakeScriptCallDriver` / `TickSession` / `SyntheticSource` fixtures.
//! No resident source, FFI, or title memory is involved. The
//! `NotificationLease` seen by the callback is never converted into a T3
//! lease: the T3 lease is the synthetic fixture lease only, built from a
//! fresh `fixture()` environment on every callback invocation.
//!
//! These tests prove the two layers account independently: TickSession
//! callback admission (`starts`/`returns`, source entries) advances on
//! every driver call, while the experiment-global T3 permit commits and
//! enters native code at most once.

use super::*;
use crate::{
    AdapterUnloadOutcome, BudgetPolicy, DispatchOutcome, FakeScriptCallDriver, Lifecycle,
    NotificationMetadata, TickPhase, TickSession, UninstallOutcome, UnloadOutcome,
};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

thread_local! {
    /// Live-cell for the synthetic fixture lease on whichever thread runs
    /// the callback. Set on every callback invocation before use.
    static T3_FAKE_LIVE: Cell<bool> = const { Cell::new(false) };
}

fn integration_budget() -> BudgetPolicy {
    BudgetPolicy {
        max_work: 100,
        max_elapsed: Duration::from_secs(60),
    }
}

type RecordedT3 = Vec<(usize, NativeCallStatus, bool, [u64; 8])>;

/// Two fresh driver calls on the creating (selected) thread: both are
/// admitted as callbacks (session starts/returns = 2), but the second
/// carries a changed synthetic activation (8) and is refused by the
/// experiment-global T3 permit as `Duplicate` with no second entry and
/// its payload canaries preserved. Original return values pass through
/// the driver exactly, in both calls.
#[test]
fn t3_driver_callbacks_admit_twice_but_native_commits_once() {
    let (experiment, _designated_env, _designated_clock) = fixture();
    let bodies = Arc::new(AtomicUsize::new(0));
    let native_calls = Arc::new(AtomicUsize::new(0));
    let metadata: Arc<Mutex<Vec<NotificationMetadata>>> = Arc::new(Mutex::new(Vec::new()));
    let t3_results: Arc<Mutex<RecordedT3>> = Arc::new(Mutex::new(Vec::new()));

    let callback_experiment = experiment.clone();
    let callback_bodies = bodies.clone();
    let callback_native_calls = native_calls.clone();
    let callback_metadata = metadata.clone();
    let callback_results = t3_results.clone();
    let session = TickSession::new_synthetic(integration_budget(), move |lease| {
        let index = callback_bodies.fetch_add(1, Ordering::SeqCst);
        callback_metadata
            .lock()
            .expect("metadata lock")
            .push(lease.metadata());
        // Fresh synthetic environment per callback; the local experiment
        // from fixture() is discarded, the external designated one is used.
        let (_local_experiment, mut env, _local_clock) = fixture();
        if index == 1 {
            env.observed.binding.activation = 8;
        }
        T3_FAKE_LIVE.with(|live| {
            live.set(true);
            let fake_lease = env.lease(live);
            let mut request = Request::getter();
            let mut mock_calls = 0usize;
            let status = invoke(
                &callback_experiment,
                &fake_lease,
                &mut env,
                &mut request,
                |call, env| {
                    mock_calls += 1;
                    callback_native_calls.fetch_add(1, Ordering::SeqCst);
                    write_low(call, env);
                },
            );
            callback_results.lock().expect("results lock").push((
                index,
                status,
                request.started,
                request.returns,
            ));
        });
        Ok(())
    });
    let driver = FakeScriptCallDriver::new(session);
    let _handle = driver.install_source().expect("install fake source");

    let first = driver.call(|| 0x1111_2222_3333_4444u64);
    let second = driver.call(|| 0x5555_6666_7777_8888u64);

    // Original values preserved exactly, distinct per call.
    assert_eq!(first.value, 0x1111_2222_3333_4444u64);
    assert_eq!(second.value, 0x5555_6666_7777_8888u64);
    for outcome in [&first, &second] {
        assert!(outcome.source_entered);
        assert!(outcome.was_outermost);
        let report = outcome.dispatch_report.expect("callback admitted");
        assert_eq!(report.outcome, DispatchOutcome::Completed);
        assert!(report.started);
        assert!(report.context_restored);
        assert!(!report.over_budget);
    }

    // Both callbacks ran and completed at the session layer.
    assert_eq!(bodies.load(Ordering::SeqCst), 2);
    let counts = driver.session().snapshot();
    assert_eq!(counts.starts, 2);
    assert_eq!(counts.returns, 2);
    assert_eq!(counts.active_callbacks, 0);
    assert_eq!(counts.rejected, 0);
    assert_eq!(counts.callback_faults, 0);
    assert_eq!(counts.callback_panics, 0);
    assert_eq!(counts.retained_sources, 1);
    assert_eq!(counts.lifecycle, Lifecycle::Open);
    assert_eq!(driver.source().active_entries(), 0);

    // Notification metadata: same session/callback/selected thread and
    // phase, different activation sequences. (Recorded only; never
    // converted into a T3 lease.)
    let seen_metadata = metadata.lock().expect("metadata lock").clone();
    assert_eq!(seen_metadata.len(), 2);
    assert_eq!(seen_metadata[0].activation(), 1);
    assert_eq!(seen_metadata[1].activation(), 2);
    assert_ne!(seen_metadata[0].activation(), seen_metadata[1].activation());
    assert_eq!(seen_metadata[0].session(), seen_metadata[1].session());
    assert_eq!(seen_metadata[0].callback(), seen_metadata[1].callback());
    assert_eq!(seen_metadata[0].thread(), thread::current().id());
    assert_eq!(seen_metadata[1].thread(), thread::current().id());
    assert_eq!(
        seen_metadata[0].phase(),
        TickPhase::SyntheticOutermostScriptReturn
    );
    assert_eq!(
        seen_metadata[1].phase(),
        TickPhase::SyntheticOutermostScriptReturn
    );

    // T3 layer: exactly one commitment/entry; second is Duplicate with
    // payload canaries preserved and no mock invocation.
    let seen_t3 = t3_results.lock().expect("results lock").clone();
    assert_eq!(seen_t3.len(), 2);
    assert_eq!(seen_t3[0].0, 0);
    assert_eq!(seen_t3[0].1, NativeCallStatus::Ok);
    assert!(seen_t3[0].2);
    assert_eq!(seen_t3[0].3[0], 0x0000_0000_1234_5678);
    assert!(seen_t3[0].3[1..].iter().all(|&slot| slot == 0));
    assert_eq!(seen_t3[1].0, 1);
    assert_eq!(seen_t3[1].1, NativeCallStatus::Duplicate);
    assert!(!seen_t3[1].2);
    assert_eq!(seen_t3[1].3, PAYLOAD_CANARIES);
    assert_eq!(native_calls.load(Ordering::SeqCst), 1);

    let t3 = experiment.snapshot();
    assert_eq!(t3.permit, Permit::FinishedClean);
    assert_eq!(t3.commitments, 1);
    assert_eq!(t3.native_entries, 1);
    assert_eq!(t3.normal_returns, 1);
    assert_eq!(t3.completions, 1);
    assert_eq!(t3.active_native, 0);
    assert_eq!(t3.active_source, 0);
    assert_eq!(t3.active_callback, 0);

    // Real combined unload releases the fake source/session exactly once.
    assert_eq!(
        driver.unload(Duration::ZERO),
        AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
    );
    assert_eq!(driver.source().removed_count(), 1);
    assert_eq!(driver.source().installed_count(), 1);
    assert_eq!(driver.session().snapshot().release_commits, 1);
    assert_eq!(driver.session().snapshot().retained_sources, 0);
}

/// Held-call retention with a driver whose selected thread is a worker:
/// the worker creates the session/driver, sends a clone to main, then
/// invokes; the callback blocks inside the held T3 mock. While held, the
/// actual source entry, session callback and T3 native entry are each
/// active; closing T3 and attempting the combined unload retains the
/// source with no release. After release, exactly one normal return
/// completes, both layers drain to zero, one combined unload releases
/// the real source/session, and only then does the T3 fake fence report
/// drained (once) followed by a clean T3 unload.
#[test]
fn t3_driver_held_call_retains_actual_source_and_session_until_release() {
    const ORIGINAL: u64 = 0x5EED_1234_5678_9ABC;

    let (experiment, _designated_env, _designated_clock) = fixture();
    let t3_results: Arc<Mutex<RecordedT3>> = Arc::new(Mutex::new(Vec::new()));

    let (ready_tx, ready_rx) = mpsc::channel::<FakeScriptCallDriver>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<crate::CallOutcome<u64>>();

    let entered_shared = Arc::new(Mutex::new(entered_tx));
    // Receiver behind a mutex: the session callback is Fn + Sync.
    let release_shared = Arc::new(Mutex::new(Some(release_rx)));

    let worker_experiment = experiment.clone();
    let worker_results = t3_results.clone();
    let worker_entered = entered_shared.clone();
    let worker_release = release_shared.clone();
    let worker = thread::spawn(move || {
        let callback_experiment = worker_experiment;
        let callback_results = worker_results;
        let callback_entered = worker_entered.clone();
        let callback_release = worker_release.clone();
        // Created on this worker: it is the session's selected thread.
        let session = TickSession::new_synthetic(integration_budget(), move |_lease| {
            let (_local_experiment, mut env, _local_clock) = fixture();
            T3_FAKE_LIVE.with(|live| {
                live.set(true);
                let fake_lease = env.lease(live);
                let mut request = Request::getter();
                let status = invoke(
                    &callback_experiment,
                    &fake_lease,
                    &mut env,
                    &mut request,
                    |call, env| {
                        callback_entered
                            .lock()
                            .expect("entered lock")
                            .send(())
                            .expect("entered signal");
                        let release_rx = callback_release
                            .lock()
                            .expect("release lock")
                            .take()
                            .expect("single release receiver");
                        release_rx
                            .recv_timeout(Duration::from_secs(5))
                            .expect("release signal within 5s");
                        write_low(call, env);
                    },
                );
                callback_results.lock().expect("results lock").push((
                    0,
                    status,
                    request.started,
                    request.returns,
                ));
            });
            Ok(())
        });
        let driver = FakeScriptCallDriver::new(session);
        let _handle = driver.install_source().expect("install fake source");
        ready_tx.send(driver.clone()).expect("driver clone ready");
        go_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("main go signal within 5s");
        let outcome = driver.call(|| ORIGINAL);
        done_tx.send(outcome).expect("held outcome");
    });

    // Main receives the driver clone before the worker invokes.
    let driver = ready_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("driver clone within 5s");
    go_tx.send(()).expect("go signal");

    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("held mock entered within 5s");

    // Actual layers, not just modeled counters, are each active once.
    assert_eq!(driver.source().active_entries(), 1);
    let held_counts = driver.session().snapshot();
    assert_eq!(held_counts.starts, 1);
    assert_eq!(held_counts.returns, 0);
    assert_eq!(held_counts.active_callbacks, 1);
    assert_eq!(held_counts.retained_sources, 1);
    assert_eq!(held_counts.release_commits, 0);
    let held_t3 = experiment.snapshot();
    assert_eq!(held_t3.permit, Permit::Committed);
    assert_eq!(held_t3.commitments, 1);
    assert_eq!(held_t3.native_entries, 1);
    assert_eq!(held_t3.normal_returns, 0);
    assert_eq!(held_t3.active_native, 1);
    assert_eq!(held_t3.active_source, 1);
    assert_eq!(held_t3.active_callback, 1);

    // Closing T3 admission does not release the in-flight call, the T3
    // fake fence cannot yet report drained, and the combined unload
    // retains the actual source without touching session release.
    experiment.close();
    assert!(!experiment.fake_qualified_fence_and_drain());
    let generation = driver
        .source()
        .generation()
        .expect("installed generation while held");
    assert_eq!(
        driver.unload(Duration::ZERO),
        AdapterUnloadOutcome::RetainedSource(UninstallOutcome::Retained {
            active_entries: 1,
            generation,
        })
    );
    assert_eq!(driver.source().active_entries(), 1);
    assert_eq!(driver.source().removed_count(), 0);
    let retained_counts = driver.session().snapshot();
    assert_eq!(retained_counts.active_callbacks, 1);
    assert_eq!(retained_counts.retained_sources, 1);
    assert_eq!(retained_counts.release_commits, 0);
    assert!(!experiment.fake_qualified_fence_and_drain());

    // Release the held mock with the valid low return.
    release_tx.send(()).expect("release signal");
    let outcome = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("held outcome within 5s");
    assert_eq!(outcome.value, ORIGINAL);
    assert!(outcome.source_entered);
    assert!(outcome.was_outermost);
    let report = outcome.dispatch_report.expect("callback completed");
    assert_eq!(report.outcome, DispatchOutcome::Completed);
    assert!(report.started);
    assert!(report.context_restored);

    // Actual and modeled actives drain to zero; exactly one normal return.
    assert_eq!(driver.source().active_entries(), 0);
    let drained_counts = driver.session().snapshot();
    assert_eq!(drained_counts.starts, 1);
    assert_eq!(drained_counts.returns, 1);
    assert_eq!(drained_counts.active_callbacks, 0);
    let seen_t3 = t3_results.lock().expect("results lock").clone();
    assert_eq!(seen_t3.len(), 1);
    assert_eq!(seen_t3[0].1, NativeCallStatus::Ok);
    assert!(seen_t3[0].2);
    assert_eq!(seen_t3[0].3[0], 0x0000_0000_1234_5678);
    assert!(seen_t3[0].3[1..].iter().all(|&slot| slot == 0));
    let finished_t3 = experiment.snapshot();
    assert_eq!(finished_t3.permit, Permit::FinishedClean);
    assert_eq!(finished_t3.commitments, 1);
    assert_eq!(finished_t3.native_entries, 1);
    assert_eq!(finished_t3.normal_returns, 1);
    assert_eq!(finished_t3.active_native, 0);
    assert_eq!(finished_t3.active_source, 0);
    assert_eq!(finished_t3.active_callback, 0);

    // One combined unload now releases the real fake source/session.
    assert_eq!(
        driver.unload(Duration::ZERO),
        AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
    );
    assert_eq!(driver.source().removed_count(), 1);
    assert_eq!(driver.source().installed_count(), 1);
    assert_eq!(driver.session().snapshot().release_commits, 1);
    assert_eq!(driver.session().snapshot().retained_sources, 0);
    assert_eq!(driver.session().snapshot().lifecycle, Lifecycle::Released);

    // Only now does the T3 fake fence report drained, exactly once,
    // followed by a clean T3 unload with one release commit.
    assert!(experiment.fake_qualified_fence_and_drain());
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(experiment.unload(), UnloadOutcome::Released);
    assert_eq!(experiment.snapshot().release_commits, 1);

    worker.join().expect("worker thread joins");
}
