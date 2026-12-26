use super::*;

#[test]
fn t3_qualified_constructor_requires_independent_observer_authority() {
    let (_experiment, env, clock) = fixture();
    let observer = ObserverAuthority::diagnostic();
    assert!(matches!(
        QualifiedT2Lease::new(&observer, env.observed, &clock),
        Err(NativeCallStatus::NotReady)
    ));
}

#[test]
fn t3_qualified_constructor_rejects_invalid_fields_even_when_observer_agrees() {
    let cases: [fn(&mut Observation); 12] = [
        |o| o.binding.session = 0,
        |o| o.binding.thread_birth = 0,
        |o| o.binding.saved_index = Some(SavedTlsIndex(u32::MAX)),
        |o| o.binding.original_sha256 = TitleSha256::from_bytes([0; 32]),
        |o| o.context_oracle = 0,
        |o| o.tls.as_mut().unwrap().initialized_08 = Some(0),
        |o| o.tls.as_mut().unwrap().plus_1470 = 0,
        |o| o.tls.as_mut().unwrap().counter.as_mut().unwrap().index = 9,
        |o| o.tls.as_mut().unwrap().counter.as_mut().unwrap().writable = false,
        |o| o.site_matches = false,
        |o| o.global_dword = None,
        |o| o.nested = true,
    ];
    for change in cases {
        let (_, mut env, clock) = fixture();
        change(&mut env.observed);
        let observer = ObserverAuthority::qualified_fixture(
            env.observed,
            Duration::ZERO,
            Duration::from_secs(20),
        );
        assert!(QualifiedT2Lease::new(&observer, env.observed, &clock).is_err());
        assert!(!observer.issued.get());
    }
}

#[test]
fn t3_qualified_issuer_binds_full_capture_and_consumes_one_token() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    assert!(matches!(
        QualifiedT2Lease::new(&observer, env.observed, &clock),
        Err(NativeCallStatus::Duplicate)
    ));
    let mut boundary = QualifiedBoundary {
        observed: env.observed,
        calls: 0,
    };
    let mut first = Request::getter();
    assert_eq!(
        call_once(
            &experiment,
            Some(&lease),
            &mut boundary,
            &mut first,
            Duration::from_secs(10)
        ),
        NativeCallStatus::Ok
    );
    assert!(first.started);
    assert_eq!(boundary.calls, 1);
    let mut second = Request::getter();
    assert_eq!(
        call_once(
            &experiment,
            Some(&lease),
            &mut boundary,
            &mut second,
            Duration::from_secs(10)
        ),
        NativeCallStatus::Duplicate
    );
    assert!(!second.started);
    assert_eq!(boundary.calls, 1);
}

#[test]
fn t3_qualified_issuer_rejects_forged_copied_stale_and_post_return() {
    for case in 0..12 {
        let (experiment, env, clock) = fixture();
        let observer = ObserverAuthority::qualified_fixture(
            env.observed,
            Duration::ZERO,
            Duration::from_secs(20),
        );
        let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
        let mut current = env.observed;
        match case {
            0 => current.binding.activation += 1,
            1 => current.binding.callback += 1,
            2 => current.binding.generation += 1,
            3 => current.binding.thread_birth += 1,
            4 => current.tls.as_mut().unwrap().block += 8,
            5 => observer.revoke(),
            6 => {
                clock.advance(Duration::from_secs(20)).unwrap();
            }
            7 => current.binding.script_context = current.tls.unwrap().plus_1478,
            8 => current.context_oracle ^= 1,
            9 => current.site_matches = false,
            10 => current.executable_end += 1,
            11 => current.global_dword = Some(0x1234_5679),
            _ => unreachable!(),
        }
        if matches!(case, 0..=4 | 7..=11) {
            observer.replace_current(current);
        }
        let mut boundary = QualifiedBoundary {
            observed: env.observed,
            calls: 0,
        };
        let mut request = Request::getter();
        assert_ne!(
            call_once(
                &experiment,
                Some(&lease),
                &mut boundary,
                &mut request,
                Duration::from_secs(30)
            ),
            NativeCallStatus::Ok
        );
        assert!(!request.started);
        assert_eq!(boundary.calls, 0);
        assert_eq!(experiment.snapshot().commitments, 0);
    }
}

#[test]
fn t3_qualified_context_and_tls_object_require_independent_provenance_not_inequality() {
    for equal in [false, true] {
        let (_old, mut env, clock) = fixture();
        if equal {
            env.observed.tls.as_mut().unwrap().plus_1478 = env.observed.binding.script_context;
        }
        let experiment = Experiment::new(env.observed.binding, clock.clone());
        let observer = ObserverAuthority::qualified_fixture(
            env.observed,
            Duration::ZERO,
            Duration::from_secs(20),
        );
        let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
        let mut boundary = unqualified_boundary(env.observed);
        let mut request = Request::getter();
        assert_eq!(
            call_once(
                &experiment,
                Some(&lease),
                &mut boundary,
                &mut request,
                Duration::from_secs(10)
            ),
            NativeCallStatus::Ok
        );
    }
}

#[test]
fn t3_reentry_during_precommit_observation_rejects_without_spending_permit() {
    struct Reenter {
        experiment: Experiment,
        observed: Observation,
        attempted: bool,
        rejection: Option<NativeCallStatus>,
        inner_calls: usize,
    }
    impl Boundary for Reenter {
        fn observe(&mut self) -> Observation {
            if !self.attempted {
                self.attempted = true;
                let (_, mut env, _) = fixture();
                let live = Cell::new(true);
                let lease = env.lease(&live);
                let mut request = Request::getter();
                self.rejection = Some(invoke(
                    &self.experiment,
                    &lease,
                    &mut env,
                    &mut request,
                    |_, _| self.inner_calls += 1,
                ));
                assert!(!request.started);
            }
            self.observed
        }
        fn after_commit(&mut self) {}
        fn invoke(&mut self, call: &mut Invocation<'_>) {
            call.returns.value[0] = 0x1234_5678;
        }
        fn restore_host(&mut self) -> bool {
            true
        }
    }
    let (experiment, env, _) = fixture();
    let live = Cell::new(true);
    let lease = env.lease(&live);
    let mut boundary = Reenter {
        experiment: experiment.clone(),
        observed: env.observed,
        attempted: false,
        rejection: None,
        inner_calls: 0,
    };
    let mut request = Request::getter();
    assert_eq!(
        experiment.execute(&lease, &mut boundary, &mut request, Duration::from_secs(10)),
        NativeCallStatus::Ok
    );
    assert_eq!(boundary.rejection, Some(NativeCallStatus::NotReady));
    assert_eq!(boundary.inner_calls, 0);
    assert_eq!(experiment.snapshot().native_entries, 1);
}

#[test]
fn t3_qualified_constructor_rejects_incomplete_binding_before_mint() {
    let mutations: [fn(&mut Observation); 9] = [
        |o| o.binding.session = 0,
        |o| o.binding.thread_birth = 0,
        |o| o.binding.saved_index = None,
        |o| o.binding.mapped_original_sha256 = TitleSha256::from_bytes([0; 32]),
        |o| o.binding.script_context = o.tls.unwrap().plus_1478,
        |o| o.context_oracle = 0,
        |o| o.tls = None,
        |o| o.tls.as_mut().unwrap().counter.as_mut().unwrap().writable = false,
        |o| o.site_matches = false,
    ];
    for mutate in mutations {
        let (_experiment, env, clock) = fixture();
        let observer = ObserverAuthority::qualified_fixture(
            env.observed,
            Duration::ZERO,
            Duration::from_secs(20),
        );
        let mut forged = env.observed;
        mutate(&mut forged);
        assert!(QualifiedT2Lease::new(&observer, forged, &clock).is_err());
        assert!(
            QualifiedT2Lease::new(&observer, env.observed, &clock).is_ok(),
            "pre-mint rejection spent token"
        );
    }
}

pub(super) struct QualifiedBoundary {
    observed: Observation,
    calls: usize,
}

#[test]
fn t3_qualified_lease_cannot_be_copied_to_another_experiment() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let mut boundary = unqualified_boundary(env.observed);
    let mut first = Request::getter();
    assert_eq!(
        call_once(
            &experiment,
            Some(&lease),
            &mut boundary,
            &mut first,
            Duration::from_secs(10)
        ),
        NativeCallStatus::Ok
    );
    let copied_experiment = Experiment::new(env.observed.binding, clock);
    let mut copied = Request::getter();
    assert_eq!(
        call_once(
            &copied_experiment,
            Some(&lease),
            &mut boundary,
            &mut copied,
            Duration::from_secs(10)
        ),
        NativeCallStatus::Duplicate
    );
    assert!(!copied.started);
    assert_eq!(boundary.calls, 1);
}

#[test]
fn t3_two_qualified_authorities_share_the_experiment_permit() {
    let (experiment, env, clock) = fixture();
    let first_authority =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let second_authority =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let first_lease = QualifiedT2Lease::new(&first_authority, env.observed, &clock).unwrap();
    let second_lease = QualifiedT2Lease::new(&second_authority, env.observed, &clock).unwrap();
    let mut boundary = unqualified_boundary(env.observed);
    let mut first = Request::getter();
    assert_eq!(
        call_once(
            &experiment,
            Some(&first_lease),
            &mut boundary,
            &mut first,
            Duration::from_secs(10)
        ),
        NativeCallStatus::Ok
    );
    let mut second = Request::getter();
    assert_eq!(
        call_once(
            &experiment,
            Some(&second_lease),
            &mut boundary,
            &mut second,
            Duration::from_secs(10)
        ),
        NativeCallStatus::Duplicate
    );
    assert!(!second.started);
    assert_eq!(boundary.calls, 1);
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn t3_native_av_boundary_is_connected_to_policy_retention_and_one_shot() {
    for fault in [false, true] {
        let (_, mut env, clock) = fixture();
        let target = crate::native_fault::fixture(fault) as usize as u64;
        // A synthetic relocated base resolves the fixed RVA to the C fixture.
        // No title mapping or title function is used by this experiment.
        env.observed.binding.title_base = target.checked_sub(GETTER_RVA).unwrap();
        env.observed.executable_start = target;
        env.observed.executable_end = target + 1;
        let experiment = Experiment::new(env.observed.binding, clock.clone());
        let observer = ObserverAuthority::qualified_fixture(
            env.observed,
            Duration::ZERO,
            Duration::from_secs(20),
        );
        let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
        let mut boundary = unsafe { NativeBoundary::new(|| env.observed) };
        let mut first = Request::getter();
        assert_eq!(
            call_once(
                &experiment,
                Some(&lease),
                &mut boundary,
                &mut first,
                Duration::from_secs(10)
            ),
            if fault {
                NativeCallStatus::Fault
            } else {
                NativeCallStatus::Ok
            }
        );
        assert!(first.started);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.commitments, 1);
        assert_eq!(snapshot.native_entries, 1);
        assert_eq!(snapshot.normal_returns, u64::from(!fault));
        if fault {
            assert_eq!(first.returns, PAYLOAD_CANARIES);
            assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
            assert!(snapshot.storage_retained && snapshot.root_retained);
            assert_eq!(
                (
                    snapshot.active_source,
                    snapshot.active_callback,
                    snapshot.active_native
                ),
                (1, 1, 1)
            );
            assert_eq!(snapshot.completions, 0);
            assert!(!experiment.fake_qualified_fence_and_drain());
            assert_eq!(
                experiment.unload(),
                UnloadOutcome::Retained(RetainReason::SourceNotFenced)
            );
        } else {
            assert_eq!(first.returns[0], 0x1234_5678);
        }
        let mut retry = Request::getter();
        assert_eq!(
            call_once(
                &experiment,
                Some(&lease),
                &mut boundary,
                &mut retry,
                Duration::from_secs(10)
            ),
            NativeCallStatus::Duplicate
        );
        assert!(!retry.started);
        assert_eq!(experiment.snapshot().native_entries, 1);
        if fault {
            let weak_inner = Arc::downgrade(&experiment.inner);
            let weak_storage =
                Arc::downgrade(lock(&experiment.inner.state).storage.as_ref().unwrap());
            drop(experiment);
            assert!(
                weak_inner.upgrade().is_some(),
                "fault lost the actual host root"
            );
            let retained = weak_storage
                .upgrade()
                .expect("fault lost actual call storage");
            let storage = lock(&retained);
            assert!(storage.after.is_none() && storage.after_restore.is_none());
            assert_eq!(storage.returns.value[0], RET_SENTINEL);
        }
    }
}

pub(super) fn unqualified_boundary(observed: Observation) -> QualifiedBoundary {
    QualifiedBoundary { observed, calls: 0 }
}

impl Boundary for QualifiedBoundary {
    fn observe(&mut self) -> Observation {
        self.observed
    }
    fn after_commit(&mut self) {}
    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        self.calls += 1;
        invocation.returns.value[0] = 0x1234_5678;
    }
    fn restore_host(&mut self) -> bool {
        true
    }
}
