use super::*;

mod admission;
mod boundary;
mod diagnostic;
mod integration;
mod ownership;
mod qualified;
mod races;
mod retention;

const BASE: u64 = 0x0000_7FF6_1000_0000;
const NATIVE_BASE: u64 = 0x0000_7FF5_0000_0000;
const PAYLOAD_CANARIES: [u64; 8] = [0xC0FF_EE11_2233_4455; 8];

fn fixture() -> (Experiment, FakeEnvironment, SyntheticClock) {
    let binding = Binding {
        session: 11,
        generation: 5,
        activation: 7,
        callback: 9,
        phase: 0xAA,
        tid: 17,
        thread_birth: 0x1700_0001,
        original_sha256: SUPPORTED_TITLE_SHA256,
        mapped_original_sha256: SUPPORTED_TITLE_SHA256,
        title_base: BASE,
        native_base: Some(NATIVE_BASE),
        saved_index: Some(SavedTlsIndex(7)),
        script_context: 0x5C12_0000_0000_0007,
    };
    let clock = SyntheticClock::default();
    (
        Experiment::new(binding, clock.clone()),
        FakeEnvironment {
            observed: Observation {
                binding,
                context_oracle: binding.script_context,
                tls: Some(TlsSnapshot {
                    block: 0xB10C_0000_0000_0007,
                    initialized_08: Some(1),
                    plus_1470: 0x1470_0000_0000_0007,
                    object_3988: Some(3),
                    plus_1478: 0x1478_0000_0000_0007,
                    counter: Some(QualifiedCounter {
                        index: 3,
                        value: 41,
                        writable: true,
                    }),
                    depth: Some(3),
                    pc_b2c: Some(0xB2C0_0000_0000_0007),
                }),
                global_dword: Some(0x1234_5678),
                site_matches: true,
                executable_start: BASE + 0x03E8_5810,
                executable_end: BASE + 0x03E8_5810 + 32,
                nested: false,
            },
            host: HostState {
                last_error: 0x1234,
                last_status: 0x5678_9ABC,
            },
            restore_fails: false,
        },
        clock,
    )
}

fn invoke<F>(
    experiment: &Experiment,
    lease: &Lease<'_>,
    environment: &mut FakeEnvironment,
    request: &mut Request,
    native: F,
) -> NativeCallStatus
where
    F: FnOnce(&mut MockInvocation<'_>, &mut FakeEnvironment),
{
    experiment.call_mock(
        lease,
        environment,
        request,
        Duration::from_secs(30),
        |_| {},
        native,
    )
}

fn write_low(call: &mut MockInvocation<'_>, _: &mut FakeEnvironment) {
    call.returns.value[0] = 0x0000_0000_1234_5678;
}

fn assert_rejected(
    experiment: &Experiment,
    request: &Request,
    calls: usize,
    status: NativeCallStatus,
) {
    assert_eq!(request.status, status);
    assert!(!request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls, 0);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::Unused);
    assert_eq!(snapshot.commitments, 0);
    assert_eq!(snapshot.native_entries, 0);
}

#[test]
fn t3_live_admission_requires_a_qualified_t2_lease() {
    let (experiment, env, _clock) = fixture();
    let mut boundary = qualified::unqualified_boundary(env.observed);
    let mut request = Request::getter();
    assert_eq!(
        call_once(
            &experiment,
            None,
            &mut boundary,
            &mut request,
            Duration::from_secs(30)
        ),
        NativeCallStatus::NotReady
    );
}
