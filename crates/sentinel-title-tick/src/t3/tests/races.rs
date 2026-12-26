use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use super::*;

/// Boundary whose first observation in each worker signals readiness on a
/// shared channel, then waits on its own bounded preparation-release
/// channel. Main releases both workers only after both are ready, so both
/// threads prepare concurrently before either can reach the irreversible
/// commitment gate; a missing readiness fails under the watchdog instead
/// of hanging. Later observations return immediately. The fixture binding
/// TID (17) is a shared scalar sentinel, not a measured OS TID claim;
/// fresh synthetic leases are built inside each actual Rust thread only
/// to race the experiment-global permit.
struct RaceBoundary {
    environment: FakeEnvironment,
    saved_host: HostState,
    ready_tx: mpsc::Sender<()>,
    prepare_rx: mpsc::Receiver<()>,
    first_read_done: bool,
    release_slot: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
    entered_tx: mpsc::Sender<()>,
    calls: Arc<AtomicUsize>,
}

impl Boundary for RaceBoundary {
    fn observe(&mut self) -> Observation {
        if !self.first_read_done {
            self.first_read_done = true;
            self.ready_tx
                .send(())
                .expect("preparation ready before watchdog");
            self.prepare_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("preparation release before watchdog");
        }
        self.environment.observed
    }

    fn after_commit(&mut self) {}

    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.entered_tx.send(());
        // Exactly one worker ever invokes; it alone takes the receiver.
        let receiver = self
            .release_slot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .expect("exactly one native release receiver");
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("release native before watchdog");
        invocation.returns.value[0] = 0x0000_0000_1234_5678;
    }

    fn restore_host(&mut self) -> bool {
        if self.environment.restore_fails {
            return false;
        }
        self.environment.host.last_status = self.saved_host.last_status;
        self.environment.host.last_error = self.saved_host.last_error;
        self.environment.host == self.saved_host
    }
}

#[test]
fn t3_concurrent_preparation_only_one_commits() {
    let (experiment, environment, _clock) = fixture();
    let environment_a = FakeEnvironment {
        observed: environment.observed,
        host: environment.host,
        restore_fails: environment.restore_fails,
    };
    let environment_b = FakeEnvironment {
        observed: environment.observed,
        host: environment.host,
        restore_fails: environment.restore_fails,
    };
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (prepare_a_tx, prepare_a_rx) = mpsc::channel::<()>();
    let (prepare_b_tx, prepare_b_rx) = mpsc::channel::<()>();
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (finished_tx, finished_rx) = mpsc::channel::<(NativeCallStatus, bool, [u64; 8])>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_slot = Arc::new(Mutex::new(Some(release_rx)));
    let calls = Arc::new(AtomicUsize::new(0));

    thread::scope(|scope| {
        // Worker A: own lease, environment, boundary, and request.
        let experiment_a = experiment.clone();
        let ready_a = ready_tx.clone();
        let release_a = Arc::clone(&release_slot);
        let entered_a = entered_tx.clone();
        let finished_a = finished_tx.clone();
        let calls_a = Arc::clone(&calls);
        let handle_a = scope.spawn(move || {
            let live = Cell::new(true);
            let lease = environment_a.lease(&live);
            let mut request = Request::getter();
            let saved_host = environment_a.host;
            let mut boundary = RaceBoundary {
                environment: environment_a,
                saved_host,
                ready_tx: ready_a,
                prepare_rx: prepare_a_rx,
                first_read_done: false,
                release_slot: release_a,
                entered_tx: entered_a,
                calls: calls_a,
            };
            let status =
                experiment_a.execute(&lease, &mut boundary, &mut request, Duration::from_secs(30));
            let _ = finished_a.send((status, request.started, request.returns));
            (status, request)
        });

        // Worker B: independent everything except experiment, clock, ready
        // sender, release slot, and entry/finish channels.
        let experiment_b = experiment.clone();
        let ready_b = ready_tx.clone();
        let release_b = Arc::clone(&release_slot);
        let entered_b = entered_tx.clone();
        let finished_b = finished_tx.clone();
        let calls_b = Arc::clone(&calls);
        let handle_b = scope.spawn(move || {
            let live = Cell::new(true);
            let lease = environment_b.lease(&live);
            let mut request = Request::getter();
            let saved_host = environment_b.host;
            let mut boundary = RaceBoundary {
                environment: environment_b,
                saved_host,
                ready_tx: ready_b,
                prepare_rx: prepare_b_rx,
                first_read_done: false,
                release_slot: release_b,
                entered_tx: entered_b,
                calls: calls_b,
            };
            let status =
                experiment_b.execute(&lease, &mut boundary, &mut request, Duration::from_secs(30));
            let _ = finished_b.send((status, request.started, request.returns));
            (status, request)
        });

        // Both workers are prepared (active source/callback counted, no
        // commitment yet) before either is released into the commit gate.
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first preparation ready before watchdog");
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("second preparation ready before watchdog");
        let prepared = experiment.snapshot();
        assert_eq!(prepared.active_source, 2);
        assert_eq!(prepared.active_callback, 2);
        assert_eq!(prepared.commitments, 0);
        assert_eq!(prepared.native_entries, 0);
        prepare_a_tx.send(()).expect("release first preparation");
        prepare_b_tx.send(()).expect("release second preparation");

        // The winner enters the mock and blocks on the release channel; the
        // loser must finish first with Duplicate, never invoking the mock.
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("native entry before watchdog");
        let (loser_status, loser_started, loser_returns) = finished_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("loser completion before watchdog");
        assert_eq!(loser_status, NativeCallStatus::Duplicate);
        assert!(!loser_started);
        assert_eq!(loser_returns, PAYLOAD_CANARIES);

        let held = experiment.snapshot();
        assert_eq!(held.permit, Permit::Committed);
        assert_eq!(held.commitments, 1);
        assert_eq!(held.native_entries, 1);
        assert_eq!(held.active_source, 1);
        assert_eq!(held.active_callback, 1);
        assert_eq!(held.active_native, 1);
        assert_eq!(held.normal_returns, 0);
        assert_eq!(held.release_commits, 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        experiment.close();
        assert!(!experiment.fake_qualified_fence_and_drain());
        release_tx.send(()).expect("release native mock");

        let results = [
            handle_a.join().expect("worker A panicked"),
            handle_b.join().expect("worker B panicked"),
        ];
        let (winner_status, winner_request) = results
            .iter()
            .find(|(status, _)| *status == NativeCallStatus::Ok)
            .expect("exactly one winning worker");
        assert!(winner_request.started);
        assert_eq!(winner_request.returns[0], 0x0000_0000_1234_5678);
        assert_eq!(&winner_request.returns[1..], &[0u64; 7][..]);
        let (loser_status, loser_request) = results
            .iter()
            .find(|(status, _)| *status == NativeCallStatus::Duplicate)
            .expect("exactly one losing worker");
        assert_eq!(*loser_status, NativeCallStatus::Duplicate);
        assert!(!loser_request.started);
        assert_eq!(loser_request.returns, PAYLOAD_CANARIES);
        let _ = winner_status;
    });

    let snapshot = experiment.snapshot();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(snapshot.permit, Permit::FinishedClean);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    assert_eq!(snapshot.completions, 1);
    assert_eq!(snapshot.active_source, 0);
    assert_eq!(snapshot.active_callback, 0);
    assert_eq!(snapshot.active_native, 0);

    experiment.close();
    assert!(experiment.fake_qualified_fence_and_drain());
    assert!(!experiment.fake_qualified_fence_and_drain());
    assert_eq!(experiment.unload(), UnloadOutcome::Released);
    assert_eq!(experiment.snapshot().release_commits, 1);
}
