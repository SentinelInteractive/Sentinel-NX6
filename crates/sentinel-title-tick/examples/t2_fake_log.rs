//! Deterministic synthetic trace for offline verifier smoke checks.
//! Emits to stdout only; it does not install a native hook or access a title.

use sentinel_title_tick::t2::{
    T2Budget, T2FakeConfig, T2FakeProbePlan, T2FakeTid, T2FakeTls, T2FakeTlsBlock, T2FakeWrapper,
    T2Observation, T2StopReason, T2UninstallOutcome, T2WrapperInputs, replace_t2_fake_tls,
};
use sentinel_title_tick::{SUPPORTED_TITLE_ENTRY_BYTES, SUPPORTED_TITLE_SHA256, SyntheticClock};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::Duration;

fn main() {
    let clock = SyntheticClock::default();
    let wrapper = T2FakeWrapper::with_clock(
        T2FakeConfig {
            enabled: true,
            session_id: "deterministic_fake_trace".into(),
            original_sha256: SUPPORTED_TITLE_SHA256,
            mapped_original_sha256: SUPPORTED_TITLE_SHA256,
            expected_loaded_base: 0x1_8000_0000,
            actual_loaded_base: 0x1_8000_0000,
            mapped_site_bytes: SUPPORTED_TITLE_ENTRY_BYTES.to_vec(),
            saved_title_tls_index: Some(7),
            budget: T2Budget::default(),
        },
        clock.clone(),
    )
    .expect("fixed fake config");
    let previous = replace_t2_fake_tls(T2FakeTls {
        host_sentinel: 0x5000,
        slots: BTreeMap::from([
            (
                0,
                T2FakeTlsBlock {
                    address: 0x1000,
                    plus_1470: 1,
                    plus_1478: 2,
                },
            ),
            (
                7,
                T2FakeTlsBlock {
                    address: 0x7000,
                    plus_1470: 0x7010,
                    plus_1478: 0x7018,
                },
            ),
        ]),
    });
    wrapper.install().expect("one fake installation");
    let tid = T2FakeTid::new(17).expect("positive fake TID");
    let inputs = T2WrapperInputs {
        entry_rax: 0x10,
        rcx: 0x20,
        rdx: 0x30,
        r8: 0x40,
        r9: 0x50,
        stack_28: 0x60,
        stack_30_low: 0x70,
    };
    let total_original_calls = Cell::new(0_u64);
    let mut admitted_entry_return_pairs = 0_u64;
    for value in [0x1234, 0x5678] {
        let result = wrapper.call(tid, inputs, T2FakeProbePlan::default(), |forwarded| {
            assert_eq!(forwarded, inputs);
            total_original_calls.set(
                total_original_calls
                    .get()
                    .checked_add(1)
                    .expect("original call count overflow"),
            );
            value
        });
        assert_eq!(result.return_value, value);
        assert_eq!(result.observation, T2Observation::Recorded);
        assert!(result.activation_id.is_some());
        admitted_entry_return_pairs = admitted_entry_return_pairs
            .checked_add(1)
            .expect("admitted entry/return pair count overflow");
    }
    assert_eq!(total_original_calls.get(), 2);
    assert_eq!(admitted_entry_return_pairs, 2);
    clock
        .advance(Duration::from_secs(30))
        .expect("bounded fake time");
    let expiry = wrapper.call(tid, inputs, T2FakeProbePlan::default(), |forwarded| {
        assert_eq!(forwarded, inputs);
        total_original_calls.set(
            total_original_calls
                .get()
                .checked_add(1)
                .expect("original call count overflow"),
        );
        0
    });
    assert_eq!(expiry.return_value, 0);
    assert_eq!(expiry.activation_id, None);
    assert_eq!(
        expiry.observation,
        T2Observation::Stopped(T2StopReason::ObservationLimit)
    );
    assert_eq!(total_original_calls.get(), 3);
    assert_eq!(admitted_entry_return_pairs, 2);
    let snapshot = wrapper.snapshot();
    assert_eq!(snapshot.entry_count, 2);
    assert_eq!(snapshot.return_count, 2);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    let _current = replace_t2_fake_tls(previous);
    print!("{}", wrapper.export_ndjson());
}
