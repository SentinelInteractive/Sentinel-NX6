use super::*;
use crate::host_getter::{
    AV_BOUNDARY_COMPILED, BlockReason, ImageClaim, LeaseState, Options, Receipt,
};
use std::ffi::OsStr;

fn options(dry_run: bool) -> Options {
    Options::parse(
        Some(OsStr::new("1")),
        Some(OsStr::new("0")),
        dry_run.then_some(OsStr::new("1")),
        true,
    )
    .unwrap()
    .unwrap()
}

fn image_claim() -> ImageClaim {
    ImageClaim {
        original_sha256: SUPPORTED_TITLE_SHA256,
        mapped_original_sha256: SUPPORTED_TITLE_SHA256,
        title_base: BASE,
        target_rva: 0x03E8_5810,
    }
}

struct CountingBoundary {
    observed: Observation,
    observations: usize,
    commits: usize,
    invocations: usize,
    restorations: usize,
}

impl CountingBoundary {
    fn new(observed: Observation) -> Self {
        Self {
            observed,
            observations: 0,
            commits: 0,
            invocations: 0,
            restorations: 0,
        }
    }

    fn assert_untouched(&self) {
        assert_eq!(
            (
                self.observations,
                self.commits,
                self.invocations,
                self.restorations,
            ),
            (0, 0, 0, 0),
        );
    }
}

impl Boundary for CountingBoundary {
    fn observe(&mut self) -> Observation {
        self.observations += 1;
        self.observed
    }

    fn after_commit(&mut self) {
        self.commits += 1;
    }

    fn invoke(&mut self, invocation: &mut Invocation<'_>) {
        self.invocations += 1;
        invocation.returns.value[0] = 0x1234_5678;
    }

    fn restore_host(&mut self) -> bool {
        self.restorations += 1;
        true
    }
}

fn blocked(result: Result<Request, Receipt>) -> Receipt {
    match result {
        Err(receipt) => receipt,
        Ok(_) => panic!("diagnostic unexpectedly entered the call policy"),
    }
}

#[test]
fn getter_diagnostic_rejects_image_claims_without_boundary_calls() {
    let cases: [(ImageClaim, NativeCallStatus, BlockReason); 7] = [
        (
            ImageClaim {
                original_sha256: TitleSha256::from_bytes([0; 32]),
                ..image_claim()
            },
            NativeCallStatus::BuildMismatch,
            BlockReason::OriginalHashMismatch,
        ),
        (
            ImageClaim {
                mapped_original_sha256: TitleSha256::from_bytes([0; 32]),
                ..image_claim()
            },
            NativeCallStatus::BuildMismatch,
            BlockReason::MappingIdentityMismatch,
        ),
        (
            ImageClaim {
                target_rva: 0x0318_2920,
                ..image_claim()
            },
            NativeCallStatus::InvalidArgument,
            BlockReason::WrongTarget,
        ),
        (
            ImageClaim {
                title_base: 0,
                ..image_claim()
            },
            NativeCallStatus::BuildMismatch,
            BlockReason::MissingBase,
        ),
        (
            ImageClaim {
                title_base: u64::MAX,
                ..image_claim()
            },
            NativeCallStatus::NotReady,
            BlockReason::AddressOverflow,
        ),
        (
            ImageClaim {
                title_base: u64::MAX - 0x0ABB_EF40 + 1,
                ..image_claim()
            },
            NativeCallStatus::NotReady,
            BlockReason::AddressOverflow,
        ),
        (
            ImageClaim {
                title_base: u64::MAX - 0x0ABB_EF40 - 3,
                ..image_claim()
            },
            NativeCallStatus::NotReady,
            BlockReason::AddressOverflow,
        ),
    ];
    let (_, env, _) = fixture();
    for (image, expected_status, expected_reason) in cases {
        let mut boundary = CountingBoundary::new(env.observed);
        let receipt = blocked(call_getter_with_boundary(
            &AtomicBool::new(false),
            &options(true),
            image,
            None,
            None,
            &mut boundary,
            Duration::from_secs(10),
        ));
        assert_eq!(receipt.status, expected_status);
        assert_eq!(receipt.reason, expected_reason);
        assert_eq!(receipt.lease, LeaseState::Unavailable);
        assert_eq!(receipt.target, None);
        assert_eq!(receipt.global, None);
        assert!(!receipt.started);
        boundary.assert_untouched();
    }
}

#[test]
fn getter_diagnostic_cannot_promote_a_diagnostic_observer() {
    let (experiment, env, clock) = fixture();
    let observer = ObserverAuthority::diagnostic();
    assert!(matches!(
        QualifiedT2Lease::new(&observer, env.observed, &clock),
        Err(NativeCallStatus::NotReady),
    ));
    let mut boundary = CountingBoundary::new(env.observed);
    let receipt = blocked(call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(true),
        image_claim(),
        Some(&experiment),
        None,
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(receipt.status, NativeCallStatus::NotReady);
    assert_eq!(
        receipt.reason,
        if AV_BOUNDARY_COMPILED {
            BlockReason::MissingQualification
        } else {
            BlockReason::BoundaryUnavailable
        },
    );
    assert_eq!(receipt.lease, LeaseState::Unavailable);
    assert_eq!(receipt.target, Some(0x0000_7FF6_13E8_5810));
    assert_eq!(receipt.global, Some(0x0000_7FF6_1ABB_EF40));
    assert!(!receipt.started);
    boundary.assert_untouched();
}

#[test]
fn getter_dry_run_with_valid_fixture_lease_never_touches_boundary() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let mut boundary = CountingBoundary::new(env.observed);
    let attempted = AtomicBool::new(false);
    let receipt = blocked(call_getter_with_boundary(
        &attempted,
        &options(true),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(receipt.status, NativeCallStatus::NotReady);
    assert_eq!(receipt.lease, LeaseState::Validated);
    assert_eq!(
        receipt.reason,
        if AV_BOUNDARY_COMPILED {
            BlockReason::DryRun
        } else {
            BlockReason::BoundaryUnavailable
        },
    );
    assert!(receipt.dry_run);
    assert!(!receipt.started);
    assert!(attempted.load(Ordering::Acquire));
    boundary.assert_untouched();
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::Unused);
    assert_eq!(snapshot.commitments, 0);
    assert_eq!(snapshot.native_entries, 0);
    assert_eq!(snapshot.active_source, 0);
    assert!(!snapshot.storage_retained && !snapshot.root_retained);

    let second = blocked(call_getter_with_boundary(
        &attempted,
        &options(false),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(second.status, NativeCallStatus::Duplicate);
    assert_eq!(second.reason, BlockReason::AlreadyAttempted);
    boundary.assert_untouched();
}

#[test]
fn getter_diagnostic_rejects_stale_lease_without_reobservation() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    clock.advance(Duration::from_secs(20)).unwrap();
    let mut boundary = CountingBoundary::new(env.observed);
    let receipt = blocked(call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(true),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(30),
    ));
    assert_eq!(receipt.status, NativeCallStatus::StaleRequest);
    assert_eq!(receipt.reason, BlockReason::LeaseRejected);
    assert_eq!(receipt.lease, LeaseState::Rejected);
    assert!(!receipt.started);
    boundary.assert_untouched();
    assert_eq!(experiment.snapshot().commitments, 0);
}

#[test]
fn getter_diagnostic_checks_claimed_base_against_qualified_binding() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let mut boundary = CountingBoundary::new(env.observed);
    let receipt = blocked(call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(true),
        ImageClaim {
            title_base: BASE + 0x1000,
            ..image_claim()
        },
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(receipt.status, NativeCallStatus::BuildMismatch);
    assert_eq!(receipt.reason, BlockReason::LeaseRejected);
    assert_eq!(receipt.lease, LeaseState::Rejected);
    boundary.assert_untouched();
    assert_eq!(experiment.snapshot().native_entries, 0);
}

#[test]
fn getter_diagnostic_rejects_revoked_lease_without_boundary_calls() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    observer.revoke();
    let mut boundary = CountingBoundary::new(env.observed);
    let receipt = blocked(call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(true),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(receipt.status, NativeCallStatus::NotReady);
    assert_eq!(receipt.reason, BlockReason::LeaseRejected);
    assert_eq!(receipt.lease, LeaseState::Rejected);
    boundary.assert_untouched();
    assert_eq!(experiment.snapshot().native_entries, 0);
}

#[test]
fn getter_diagnostic_rejects_expired_deadline_without_boundary_calls() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let mut boundary = CountingBoundary::new(env.observed);
    let receipt = blocked(call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(true),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::ZERO,
    ));
    assert_eq!(receipt.status, NativeCallStatus::TimedOut);
    assert_eq!(receipt.reason, BlockReason::LeaseRejected);
    assert_eq!(receipt.lease, LeaseState::Rejected);
    boundary.assert_untouched();
    assert_eq!(experiment.snapshot().commitments, 0);
}

#[test]
fn getter_diagnostic_does_not_admit_even_a_valid_live_fixture_lease() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let receipt = diagnose_getter(
        &AtomicBool::new(false),
        &options(false),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        Duration::from_secs(10),
    );
    assert_eq!(receipt.status, NativeCallStatus::NotReady);
    assert_eq!(receipt.lease, LeaseState::Validated);
    assert_eq!(
        receipt.reason,
        if AV_BOUNDARY_COMPILED {
            BlockReason::LiveAdmissionUnavailable
        } else {
            BlockReason::BoundaryUnavailable
        },
    );
    assert!(!receipt.started);
    assert_eq!(experiment.snapshot().native_entries, 0);
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn getter_private_mock_call_cannot_reset_the_experiment_permit() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let mut boundary = CountingBoundary::new(env.observed);
    let first = call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(false),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(10),
    )
    .ok()
    .expect("qualified synthetic mock request");
    assert_eq!(
        first.result(),
        (
            NativeCallStatus::Ok,
            true,
            [0x1234_5678, 0, 0, 0, 0, 0, 0, 0]
        )
    );
    assert_eq!(boundary.invocations, 1);

    let second = blocked(call_getter_with_boundary(
        &AtomicBool::new(false),
        &options(false),
        image_claim(),
        Some(&experiment),
        Some(&lease),
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(second.status, NativeCallStatus::Duplicate);
    assert_eq!(boundary.invocations, 1);
    assert_eq!(experiment.snapshot().native_entries, 1);
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn getter_private_native_adapter_dry_run_never_reads_the_provider() {
    let (experiment, env, clock) = fixture();
    let observer =
        ObserverAuthority::qualified_fixture(env.observed, Duration::ZERO, Duration::from_secs(20));
    let lease = QualifiedT2Lease::new(&observer, env.observed, &clock).unwrap();
    let mut boundary =
        unsafe { NativeBoundary::new(|| panic!("dry-run must not read a live provider")) };
    let receipt = blocked(call_qualified_getter(
        &AtomicBool::new(false),
        &options(true),
        image_claim(),
        &experiment,
        &lease,
        &mut boundary,
        Duration::from_secs(10),
    ));
    assert_eq!(receipt.reason, BlockReason::DryRun);
    assert!(!receipt.started);
    assert_eq!(experiment.snapshot().native_entries, 0);
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn getter_private_native_fixture_reports_av_and_retains_without_retry() {
    for fault in [false, true] {
        let (_, mut env, clock) = fixture();
        let target = crate::native_fault::fixture(fault) as usize as u64;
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
        let image = ImageClaim {
            title_base: env.observed.binding.title_base,
            ..image_claim()
        };
        let mut boundary = unsafe { NativeBoundary::new(|| env.observed) };
        let first = call_qualified_getter(
            &AtomicBool::new(false),
            &options(false),
            image,
            &experiment,
            &lease,
            &mut boundary,
            Duration::from_secs(10),
        )
        .ok()
        .expect("native fixture produces a request outcome, never a live receipt");
        assert_eq!(
            first.result().0,
            if fault {
                NativeCallStatus::Fault
            } else {
                NativeCallStatus::Ok
            },
        );
        assert!(first.result().1);
        if fault {
            assert_eq!(first.result().2, PAYLOAD_CANARIES);
            let snapshot = experiment.snapshot();
            assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
            assert!(snapshot.storage_retained && snapshot.root_retained);
            assert_eq!(snapshot.release_commits, 0);
        } else {
            assert_eq!(first.result().2, [0x1234_5678, 0, 0, 0, 0, 0, 0, 0]);
        }
        let second = blocked(call_qualified_getter(
            &AtomicBool::new(false),
            &options(false),
            image,
            &experiment,
            &lease,
            &mut boundary,
            Duration::from_secs(10),
        ));
        assert_eq!(second.status, NativeCallStatus::Duplicate);
        assert_eq!(experiment.snapshot().native_entries, 1);
    }
}
