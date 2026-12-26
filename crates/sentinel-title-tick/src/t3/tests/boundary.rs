use super::*;

struct ProbeBoundary {
    observed: Observation,
    reads: usize,
    calls: usize,
    change_tls_during_restore: bool,
}

impl Boundary for ProbeBoundary {
    fn observe(&mut self) -> Observation {
        self.reads += 1;
        self.observed
    }

    fn after_commit(&mut self) {}

    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        self.calls += 1;
        invocation.returns.value[0] = 0x0000_0000_1234_5678;
    }

    fn restore_host(&mut self) -> bool {
        if self.change_tls_during_restore {
            self.observed
                .tls
                .as_mut()
                .unwrap()
                .counter
                .as_mut()
                .unwrap()
                .value = 42;
        }
        true
    }
}

#[test]
fn t3_invalid_lease_rejects_before_any_title_observation() {
    let foreign = std::thread::spawn(|| std::thread::current().id())
        .join()
        .unwrap();
    for (case, expected) in [
        NativeCallStatus::WrongThread,
        NativeCallStatus::NotReady,
        NativeCallStatus::StaleRequest,
        NativeCallStatus::StaleRequest,
    ]
    .into_iter()
    .enumerate()
    {
        let (experiment, env, _clock) = fixture();
        let live = Cell::new(case != 3);
        let mut lease = env.lease(&live);
        match case {
            0 => lease.thread = foreign,
            1 => lease.binding.phase = 0xBB,
            2 => lease.binding.session = 99,
            3 => {}
            _ => unreachable!(),
        }
        let mut boundary = ProbeBoundary {
            observed: env.observed,
            reads: 0,
            calls: 0,
            change_tls_during_restore: false,
        };
        let mut request = Request::getter();
        assert_eq!(
            experiment.execute(&lease, &mut boundary, &mut request, Duration::from_secs(30)),
            expected,
        );
        assert_rejected(&experiment, &request, boundary.calls, expected);
        assert_eq!(
            boundary.reads, 0,
            "invalid lease touched the observation boundary"
        );
    }
}

#[test]
fn t3_restoration_must_preserve_qualified_title_fields_before_publication() {
    let (experiment, env, _clock) = fixture();
    let live = Cell::new(true);
    let lease = env.lease(&live);
    let mut boundary = ProbeBoundary {
        observed: env.observed,
        reads: 0,
        calls: 0,
        change_tls_during_restore: true,
    };
    let mut request = Request::getter();
    assert_eq!(
        experiment.execute(&lease, &mut boundary, &mut request, Duration::from_secs(30)),
        NativeCallStatus::Fault,
    );
    assert_eq!(boundary.calls, 1);
    assert!(request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(boundary.observed.tls.unwrap().counter.unwrap().value, 42);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
    assert_eq!(snapshot.active_source, 1);
    assert_eq!(snapshot.active_callback, 1);
    assert_eq!(snapshot.active_native, 1);
    assert_eq!(snapshot.release_commits, 0);
    assert!(!experiment.fake_qualified_fence_and_drain());
}

#[test]
fn t3_deadline_and_panic_after_commit_never_enter_or_retry() {
    for panic_after_commit in [false, true] {
        let (experiment, mut env, clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0;
        let status = experiment.call_mock(
            &lease,
            &mut env,
            &mut request,
            Duration::from_secs(30),
            |_| {
                if panic_after_commit {
                    panic!("synthetic post-commit panic");
                }
                clock.advance(Duration::from_secs(31)).unwrap();
            },
            |_, _| calls += 1,
        );
        assert_eq!(
            status,
            if panic_after_commit {
                NativeCallStatus::Fault
            } else {
                NativeCallStatus::TimedOut
            }
        );
        assert!(!request.started);
        assert_eq!(request.returns, PAYLOAD_CANARIES);
        assert_eq!(calls, 0);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
        assert_eq!(snapshot.commitments, 1);
        assert_eq!(snapshot.native_entries, 0);
        assert_eq!(snapshot.active_native, 0);
        assert_eq!(snapshot.active_source, 1);
        assert_eq!(snapshot.active_callback, 1);
        assert!(!experiment.fake_qualified_fence_and_drain());
        let mut retry = Request::getter();
        assert_eq!(
            invoke(&experiment, &lease, &mut env, &mut retry, |_, _| calls += 1),
            NativeCallStatus::Duplicate
        );
        assert_eq!(calls, 0);
    }
}

struct BlockingRead {
    observed: Observation,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    first: bool,
    calls: usize,
}

impl Boundary for BlockingRead {
    fn observe(&mut self) -> Observation {
        if self.first {
            self.first = false;
            self.entered.send(()).unwrap();
            self.release.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        self.observed
    }

    fn after_commit(&mut self) {}

    fn invoke(&mut self, _: &mut Invocation<'_>) {
        self.calls += 1;
    }

    fn restore_host(&mut self) -> bool {
        true
    }
}

#[test]
fn t3_close_does_not_wait_for_precommit_observation() {
    let (experiment, env, _clock) = fixture();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (closed_tx, closed_rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let caller = experiment.clone();
        let worker = scope.spawn(move || {
            let live = Cell::new(true);
            let lease = env.lease(&live);
            let mut request = Request::getter();
            let mut boundary = BlockingRead {
                observed: env.observed,
                entered: entered_tx,
                release: release_rx,
                first: true,
                calls: 0,
            };
            let status =
                caller.execute(&lease, &mut boundary, &mut request, Duration::from_secs(30));
            (status, request, boundary.calls)
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let closer = experiment.clone();
        let close_thread = scope.spawn(move || {
            closer.close();
            closed_tx.send(()).unwrap();
        });
        let closed_without_release = closed_rx.recv_timeout(Duration::from_secs(1));
        let fenced_during_read = if closed_without_release.is_ok() {
            experiment.fake_qualified_fence_and_drain()
        } else {
            false
        };
        let held = experiment.snapshot();
        release_tx.send(()).unwrap();
        close_thread.join().unwrap();
        let (status, request, calls) = worker.join().unwrap();
        assert!(
            closed_without_release.is_ok(),
            "observation held the close gate"
        );
        assert!(
            !fenced_during_read,
            "precommit callback observation was still active"
        );
        assert_eq!(held.active_source, 1);
        assert_eq!(held.active_callback, 1);
        assert_eq!(held.active_native, 0);
        assert_eq!(held.commitments, 0);
        assert!(held.root_retained);
        assert_eq!(status, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    });
}

struct PanicBoundary {
    observed: Observation,
    panic_read: Option<usize>,
    panic_restore: bool,
    reads: usize,
    calls: usize,
}

impl Boundary for PanicBoundary {
    fn observe(&mut self) -> Observation {
        self.reads += 1;
        if self.panic_read == Some(self.reads) {
            panic!("synthetic observation panic");
        }
        self.observed
    }

    fn after_commit(&mut self) {}

    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        self.calls += 1;
        invocation.returns.value[0] = 0x0000_0000_1234_5678;
    }

    fn restore_host(&mut self) -> bool {
        assert!(!self.panic_restore, "synthetic host restoration panic");
        true
    }
}

#[test]
fn t3_observation_and_restoration_panics_fail_closed() {
    // Reads 1/2/3/4 are precommit, preentry, immediately post-native and
    // post-restoration. No injected unwind crosses a native ABI boundary.
    for (panic_read, panic_restore, expected_entries) in [
        (Some(1), false, 0),
        (Some(1), true, 0),
        (Some(2), false, 0),
        (Some(3), false, 1),
        (Some(4), false, 1),
        (None, true, 1),
    ] {
        let (experiment, env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut boundary = PanicBoundary {
            observed: env.observed,
            panic_read,
            panic_restore,
            reads: 0,
            calls: 0,
        };
        let mut request = Request::getter();
        assert_eq!(
            experiment.execute(&lease, &mut boundary, &mut request, Duration::from_secs(30)),
            NativeCallStatus::Fault
        );
        assert_eq!(request.started, expected_entries == 1);
        assert_eq!(request.returns, PAYLOAD_CANARIES);
        assert_eq!(boundary.calls, expected_entries);
        let snapshot = experiment.snapshot();
        assert!(!snapshot.admission_open);
        assert_eq!(snapshot.native_entries, expected_entries as u64);
        assert_eq!(snapshot.release_commits, 0);
        assert_eq!(snapshot.completions, 0);
        if panic_read == Some(1) {
            assert_eq!(snapshot.permit, Permit::Unused);
            assert_eq!(snapshot.commitments, 0);
            if panic_restore {
                assert_eq!(snapshot.active_source, 1);
                assert_eq!(snapshot.active_callback, 1);
                assert!(snapshot.root_retained);
                assert!(!experiment.fake_qualified_fence_and_drain());
            }
        } else {
            assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
            assert_eq!(snapshot.commitments, 1);
            assert_eq!(snapshot.active_source, 1);
            assert_eq!(snapshot.active_callback, 1);
            assert_eq!(snapshot.active_native, expected_entries);
            assert!(snapshot.storage_retained && snapshot.root_retained);
            assert!(!experiment.fake_qualified_fence_and_drain());
        }
    }
}
