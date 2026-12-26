//! Exercise the native tail as a consumer would, without starting the CLR.

use sentinel_plugin_abi::managed_native::{
    NativeCallStatus, NativeCallV1, NativeCompletionV1, NativeRequestIdV1,
};
use sentinel_plugin_abi::{HostApiV2, read_host_api_v2};
use sentinel_plugin_dotnet_host::native::{
    SyntheticCallbackFault, SyntheticEntityKind, SyntheticNativeConfig, SyntheticOutcomes,
};
use sentinel_plugin_dotnet_host::MockHost;
use std::time::Duration;

const CANARY: [u64; 8] = [0xfeed_face_cafe_beef; 8];

fn fixture(config: SyntheticNativeConfig) -> MockHost {
    MockHost::with_native(config).expect("valid synthetic configuration")
}

fn table(host: &MockHost) -> HostApiV2 {
    unsafe { read_host_api_v2(host.api()).expect("complete native tail") }
}

fn record(id: u64, arguments: u32, returns: u32) -> NativeCallV1 {
    let mut call = NativeCallV1 {
        native_id: id,
        argument_count: arguments,
        return_count: returns,
        timeout_milliseconds: 100,
        returns: CANARY,
        ..NativeCallV1::default()
    };
    call.arguments[0] = 42;
    call
}

fn invoke(api: &HostApiV2, call: &mut NativeCallV1) -> (i32, NativeRequestIdV1) {
    let mut receipt = NativeRequestIdV1::default();
    let status = unsafe { api.call_native.unwrap()(api.native_ctx, call, &mut receipt) };
    (status, receipt)
}

fn observe(api: &HostApiV2, receipt: &NativeRequestIdV1, cancel: bool)
    -> (i32, NativeCompletionV1)
{
    let mut completion = NativeCompletionV1 {
        returns: CANARY,
        ..NativeCompletionV1::default()
    };
    let callback = if cancel { api.cancel_native.unwrap() } else { api.poll_native.unwrap() };
    let status = unsafe { callback(api.native_ctx, receipt, &mut completion) };
    (status, completion)
}

/// Fully allocated, 8-aligned backing for hostile-pointer tests. Every byte
/// a callback could touch (header or full record) is inside this storage.
#[repr(C, align(8))]
struct Backing<const N: usize>([u8; N]);

impl<const N: usize> Backing<N> {
    fn filled(byte: u8) -> Self { Self([byte; N]) }
    fn ptr(&mut self) -> *mut u8 { self.0.as_mut_ptr() }
    fn set_u32(&mut self, offset: usize, value: u32) {
        self.0[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn write(&mut self, offset: usize, bytes: &[u8]) {
        self.0[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
}

fn record_bytes<T>(value: &T) -> Vec<u8> {
    unsafe { std::slice::from_raw_parts(value as *const T as *const u8, std::mem::size_of::<T>()) }.to_vec()
}

fn read_record<T: Copy>(bytes: &[u8]) -> T {
    unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<T>()) }
}

fn load_model(host: &MockHost, api: &HostApiV2) {
    let mut request = record(1, 2, 0);
    assert_eq!(invoke(api, &mut request), (0, NativeRequestIdV1::default()));
    assert_eq!(request.flags, 1);
    assert_eq!(request.returns, [0; 8]);
    let mut readiness = record(2, 1, 1);
    assert_eq!(invoke(api, &mut readiness).0, 0);
    assert_eq!(readiness.returns, [0; 8]);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let mut readiness = record(2, 1, 1);
    assert_eq!(invoke(api, &mut readiness).0, 0);
    assert_eq!(readiness.returns, [1, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn published_tail_and_context_survive_moving_the_mock() {
    assert!(unsafe { read_host_api_v2(MockHost::new().api()) }.is_err());
    let host = fixture(SyntheticNativeConfig::default());
    let api_pointer = host.api();
    let api = table(&host);
    let moved = Box::new(host);
    assert_eq!(moved.api(), api_pointer);
    assert_eq!(table(&moved).native_ctx, api.native_ctx);
    assert_eq!(api.v1.version, 1);
    assert_eq!(api.v1.prefix_size, 168);
    assert_eq!(api.native_version, 1);
    assert_eq!(api.native_size, 168);
    assert_eq!(api.v1.original_hash, [0x53; 32]);
    load_model(&moved, &api);
}

#[test]
fn callbacks_copy_all_creator_payloads_and_publish_only_completed_entities() {
    for (id, count, kind) in [
        (3, 13, SyntheticEntityKind::Ped),
        (4, 14, SyntheticEntityKind::Ped),
        (5, 14, SyntheticEntityKind::Vehicle),
        (7, 11, SyntheticEntityKind::Object),
    ] {
        let host = fixture(SyntheticNativeConfig::default());
        let api = table(&host);
        load_model(&host, &api);
        let mut create = record(id, count, 1);
        create.arguments[1] = 12.5f32.to_bits() as u64;
        create.arguments[2] = (-2.0f32).to_bits() as u64;
        create.arguments[4] = 45.0f32.to_bits() as u64;
        let (status, receipt) = invoke(&api, &mut create);
        assert_eq!(status, -18);
        assert_eq!(create.status, -18);
        assert_eq!(create.flags, 0);
        assert_eq!(create.returns, CANARY);
        assert_ne!(receipt.request_id, 0);
        assert_eq!(receipt.owner_generation, host.native_bridge().owner_generation());
        create.arguments.fill(u64::MAX);
        let starts = host.native_bridge().stats().unwrap().handler_starts;
        for _ in 0..2 {
            let (status, queued) = observe(&api, &receipt, false);
            assert_eq!((status, queued.state, queued.status, queued.flags), (-18, 0, 0, 0));
            assert_eq!(queued.return_count, 0);
            assert_eq!(queued.returns, CANARY);
        }
        assert_eq!(host.native_bridge().stats().unwrap().handler_starts, starts);
        assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
        let (status, pending) = observe(&api, &receipt, false);
        assert_eq!((status, pending.state, pending.status, pending.flags), (-18, 1, 0, 1));
        assert_eq!(pending.returns, CANARY);
        assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
        let (status, completed) = observe(&api, &receipt, false);
        assert_eq!((status, completed.state, completed.status, completed.return_count), (0, 2, 0, 1));
        assert_eq!(completed.owner_generation, receipt.owner_generation);
        assert_eq!(completed.request_id, receipt.request_id);
        assert_ne!(completed.returns[0], 0);
        assert_eq!(completed.returns[1..], [0; 7]);
        let issuance = completed.returns[0];
        let entity = host.native_bridge().entity(receipt.owner_generation, issuance).unwrap();
        assert_eq!(entity.kind, kind);
        assert_eq!(entity.model_key, 42);
        assert_eq!(entity.placement.x, 12.5);
        assert_eq!(entity.placement.y, -2.0);
        assert_eq!(entity.placement.heading_degrees, 45.0);
        assert_eq!(observe(&api, &receipt, false), (0, completed));

        let mut place = record(8, 5, 0);
        place.arguments[0] = issuance;
        place.arguments[1] = 25.0f32.to_bits() as u64;
        assert_eq!(invoke(&api, &mut place).0, 0);
        assert_eq!(place.returns, [0; 8]);
        assert_eq!(host.native_bridge().entity(receipt.owner_generation, issuance).unwrap().placement.x, 25.0);
        assert_eq!(invoke(&api, &mut record(6, 1, 0)).0, 0);
        let mut delete = record(9, 1, 0);
        delete.arguments[0] = issuance;
        assert_eq!(invoke(&api, &mut delete).0, 0);
        assert!(host.native_bridge().entity(receipt.owner_generation, issuance).is_none());
        let mut repeated = record(9, 1, 0);
        repeated.arguments[0] = issuance;
        assert_eq!(invoke(&api, &mut repeated).0, -17);
        assert_eq!(repeated.returns, CANARY);
        let stats = host.native_bridge().stats().unwrap();
        assert_eq!((stats.created_entities, stats.deleted_entities, stats.model_holds, stats.task_holds), (1, 1, 0, 0));
    }
}

#[test]
fn unavailable_execution_rejects_without_a_receipt_and_defers_accepted_work() {
    let host = fixture(SyntheticNativeConfig {
        execution_ready: false,
        ..SyntheticNativeConfig::default()
    });
    let api = table(&host);
    let mut request = record(1, 2, 0);
    assert_eq!(invoke(&api, &mut request), (-18, NativeRequestIdV1::default()));
    assert_eq!(request.flags, 0);
    assert_eq!(request.returns, CANARY);
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, 0);
    assert_eq!(host.native_bridge().set_execution_ready(true), NativeCallStatus::Ok);
    load_model(&host, &api);
    assert_eq!(host.native_bridge().set_execution_ready(false), NativeCallStatus::Ok);
    let mut rejected = record(7, 11, 1);
    assert_eq!(invoke(&api, &mut rejected), (-18, NativeRequestIdV1::default()));
    assert_eq!(rejected.returns, CANARY);
    assert_eq!(host.native_bridge().set_execution_ready(true), NativeCallStatus::Ok);
    let (status, receipt) = invoke(&api, &mut record(7, 11, 1));
    assert_eq!(status, -18);
    assert_ne!(receipt.request_id, 0);
    assert_eq!(host.native_bridge().set_execution_ready(false), NativeCallStatus::Ok);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let (status, queued) = observe(&api, &receipt, false);
    assert_eq!((status, queued.state, queued.flags), (-18, 0, 0));
    assert_eq!(queued.returns, CANARY);
    assert_eq!(host.native_bridge().set_execution_ready(true), NativeCallStatus::Ok);
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert_eq!(observe(&api, &receipt, false).1.state, 1);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    assert_eq!(observe(&api, &receipt, false).0, 0);
}

#[test]
fn callback_rejections_preserve_payloads_and_never_start_handlers() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    for (case, expected) in [(0, -2), (1, -4), (2, -14), (3, -14), (4, -1),
        (5, -1), (6, -1), (7, -1), (8, -1), (9, -1), (10, -1), (11, -1)]
    {
        let mut call = record(5, 14, 1);
        match case {
            0 => call.native_id = 10,
            1 => call.argument_count = 33,
            2 => call.argument_count = 13,
            3 => call.return_count = 0,
            4 => call.arguments[1] = f32::NAN.to_bits() as u64,
            5 => call.arguments[1] = 1u64 << 32,
            6 => call.arguments[5] = 1,
            7 => call.arguments[31] = 1,
            8 => call.timeout_milliseconds = 0,
            9 => call.timeout_milliseconds = 60001,
            10 => call.reserved = 1,
            11 => call.flags = 1,
            _ => unreachable!(),
        }
        let input = call;
        assert_eq!(invoke(&api, &mut call), (expected, NativeRequestIdV1::default()));
        assert_eq!(call.status, expected);
        assert_eq!(call.flags, 0);
        assert_eq!(call.arguments, input.arguments);
        assert_eq!(call.returns, CANARY);
    }
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, 0);

    let mut wrong_build = fixture(SyntheticNativeConfig {
        original_sha256: [0x53; 32],
        ..SyntheticNativeConfig::default()
    });
    wrong_build.set_hash([0xe9; 32]);
    let mut request = record(1, 2, 0);
    assert_eq!(invoke(&table(&wrong_build), &mut request).0, -16);
    assert_eq!(request.returns, CANARY);
    assert_eq!(wrong_build.native_bridge().stats().unwrap().handler_starts, 0);
}

#[test]
fn short_record_headers_are_rejected_before_payload_access() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    let call = api.call_native.unwrap();
    let mut receipt = NativeRequestIdV1::default();
    for mut short in [[8u32, 1], [359, 1], [361, 1], [360, 2]] {
        let input = short;
        assert_eq!(unsafe { call(api.native_ctx, short.as_mut_ptr().cast(), &mut receipt) }, -15);
        assert_eq!(short, input);
        assert_eq!(receipt, NativeRequestIdV1::default());
    }
    let mut request = record(1, 2, 0);
    let input = request;
    let mut short_receipt = [8u32, 1];
    assert_eq!(unsafe { call(api.native_ctx, &mut request, short_receipt.as_mut_ptr().cast()) }, -15);
    assert_eq!(request, input);
    assert_eq!(short_receipt, [8, 1]);
    for callback in [api.poll_native.unwrap(), api.cancel_native.unwrap()] {
        let mut short_completion = [8u32, 1];
        assert_eq!(unsafe { callback(api.native_ctx, &receipt, short_completion.as_mut_ptr().cast()) }, -15);
        assert_eq!(short_completion, [8, 1]);
    }
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, 0);
}

#[test]
fn cancellation_before_and_after_start_preserves_canaries_and_cleans_late_work() {
    for started in [false, true] {
        let host = fixture(SyntheticNativeConfig::default());
        let api = table(&host);
        load_model(&host, &api);
        let (_, receipt) = invoke(&api, &mut record(7, 11, 1));
        if started {
            assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
        }
        let (status, cancelled) = observe(&api, &receipt, true);
        assert_eq!((status, cancelled.state, cancelled.status), (-11, 5, -11));
        assert_eq!(cancelled.flags, u32::from(started));
        assert_eq!(cancelled.return_count, 0);
        assert_eq!(cancelled.returns, CANARY);
        assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
        assert_eq!(observe(&api, &receipt, false), (-11, cancelled));
        let stats = host.native_bridge().stats().unwrap();
        assert_eq!(stats.cancel_calls, 1);
        assert_eq!(stats.created_entities, u64::from(started));
        assert_eq!(stats.deleted_entities, u64::from(started));
        assert_eq!(stats.entities, 0);
        assert_eq!(stats.task_holds, 0);
        assert!(stats.quiescent);
    }
}

#[test]
fn deadline_expiry_does_not_restart_work_or_publish_late_results() {
    for started in [false, true] {
        let host = fixture(SyntheticNativeConfig {
            create_delay_milliseconds: 10,
            ..SyntheticNativeConfig::default()
        });
        let api = table(&host);
        load_model(&host, &api);
        let mut create = record(5, 14, 1);
        create.timeout_milliseconds = 1;
        let (_, receipt) = invoke(&api, &mut create);
        if started {
            assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
        }
        for _ in 0..2 {
            assert_eq!(observe(&api, &receipt, false).0, -18);
        }
        assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
        let (status, timed_out) = observe(&api, &receipt, false);
        assert_eq!((status, timed_out.state, timed_out.status), (-10, 4, -10));
        assert_eq!(timed_out.flags, u32::from(started));
        assert_eq!(timed_out.returns, CANARY);
        assert_eq!(host.native_bridge().stats().unwrap().quiescent, !started);
        assert_eq!(host.advance_native(Duration::from_millis(9)), NativeCallStatus::Ok);
        assert_eq!(observe(&api, &receipt, false), (-10, timed_out));
        let stats = host.native_bridge().stats().unwrap();
        assert_eq!(stats.cancel_calls, 0);
        assert_eq!(stats.created_entities, u64::from(started));
        assert_eq!(stats.deleted_entities, u64::from(started));
        assert!(stats.quiescent);
    }
}

#[test]
fn cancel_callback_after_expiry_is_attributed_without_changing_terminal_result() {
    let host = fixture(SyntheticNativeConfig {
        create_delay_milliseconds: 10,
        ..SyntheticNativeConfig::default()
    });
    let api = table(&host);
    load_model(&host, &api);
    let mut create = record(5, 14, 1);
    create.timeout_milliseconds = 1;
    let (_, receipt) = invoke(&api, &mut create);
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert_eq!(host.native_bridge().stats().unwrap().creator_starts, 1);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let (status, timed_out) = observe(&api, &receipt, false);
    assert_eq!((status, timed_out.state, timed_out.status, timed_out.flags), (-10, 4, -10, 1));
    let expired = host.native_bridge().stats().unwrap();
    assert_eq!(expired.cancel_calls, 0, "expiry and Poll must not attribute Cancel");
    assert_eq!((expired.task_completions, expired.task_holds), (0, 1));

    assert_eq!(observe(&api, &receipt, true), (-10, timed_out));
    let stopped = host.native_bridge().stats().unwrap();
    assert_eq!(stopped.cancel_calls, 1, "terminal work must still attribute the Cancel callback");
    assert_eq!((stopped.task_completions, stopped.task_holds), (0, 1));
    for _ in 0..2 {
        assert_eq!(observe(&api, &receipt, false), (-10, timed_out));
    }
    assert_eq!(host.advance_native(Duration::from_millis(9)), NativeCallStatus::Ok);
    assert_eq!(observe(&api, &receipt, false), (-10, timed_out));
    let cleaned = host.native_bridge().stats().unwrap();
    assert_eq!(cleaned.cancel_calls, 1, "Poll and late cleanup must not attribute another Cancel");
    assert_eq!((cleaned.task_completions, cleaned.created_entities, cleaned.deleted_entities), (1, 1, 1));
    assert_eq!((cleaned.entities, cleaned.task_holds, cleaned.placement_calls), (0, 0, 0));
    assert!(cleaned.quiescent);
}

#[test]
fn failed_direct_deletion_is_retried_without_another_caller_request() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let (_, receipt) = invoke(&api, &mut record(5, 14, 1));
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let (status, completed) = observe(&api, &receipt, false);
    assert_eq!(status, 0);
    let issuance = completed.returns[0];
    assert_eq!(host.native_bridge().set_outcomes(SyntheticOutcomes {
        fail_delete: true,
        ..SyntheticOutcomes::default()
    }), NativeCallStatus::Ok);
    let mut delete = record(9, 1, 0);
    delete.arguments[0] = issuance;
    assert_eq!(invoke(&api, &mut delete).0, -5);
    assert_eq!(delete.returns, CANARY);
    assert!(host.native_bridge().entity(receipt.owner_generation, issuance).is_some());
    assert!(!host.native_bridge().stats().unwrap().quiescent);
    assert_eq!(host.native_bridge().set_outcomes(SyntheticOutcomes::default()), NativeCallStatus::Ok);
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert!(host.native_bridge().entity(receipt.owner_generation, issuance).is_none());
    let stats = host.native_bridge().stats().unwrap();
    assert_eq!((stats.created_entities, stats.deleted_entities, stats.entities), (1, 1, 0));
    assert!(stats.quiescent);
}

#[test]
fn failed_late_deletion_remains_owned_until_close_can_retry() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let (_, receipt) = invoke(&api, &mut record(3, 13, 1));
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert_eq!(observe(&api, &receipt, true).0, -11);
    assert_eq!(host.native_bridge().set_outcomes(SyntheticOutcomes {
        fail_delete: true,
        ..SyntheticOutcomes::default()
    }), NativeCallStatus::Ok);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let stats = host.native_bridge().stats().unwrap();
    assert_eq!(stats.entities, 1);
    assert!(!stats.quiescent);
    assert_eq!(host.native_bridge().close_owner(), NativeCallStatus::NotReady);
    assert!(!host.native_bridge().cleanup_complete());
    assert_eq!(host.native_bridge().set_outcomes(SyntheticOutcomes::default()), NativeCallStatus::Ok);
    assert_eq!(host.native_bridge().close_owner(), NativeCallStatus::Ok);
    assert!(host.native_bridge().cleanup_complete());
    let stats = host.native_bridge().stats().unwrap();
    assert_eq!((stats.created_entities, stats.deleted_entities, stats.entities), (1, 1, 0));
    assert_eq!(observe(&api, &receipt, false).0, -11);
}

#[test]
fn foreign_and_forged_receipts_never_select_another_owners_work() {
    let first = fixture(SyntheticNativeConfig::default());
    let second = fixture(SyntheticNativeConfig::default());
    let first_api = table(&first);
    let second_api = table(&second);
    load_model(&first, &first_api);
    load_model(&second, &second_api);
    let (_, receipt) = invoke(&first_api, &mut record(4, 14, 1));
    for cancel in [false, true] {
        let (status, rejected) = observe(&second_api, &receipt, cancel);
        assert_eq!(status, -17);
        assert_eq!(rejected.returns, CANARY);
        let forged = NativeRequestIdV1 {
            owner_generation: second.native_bridge().owner_generation(),
            ..receipt
        };
        assert_eq!(observe(&second_api, &forged, cancel).0, -17);
    }
    assert_eq!(second.native_bridge().stats().unwrap().cancel_calls, 0);
    assert_eq!(observe(&first_api, &receipt, false).0, -18);
    assert_eq!(first.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert_eq!(first.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let (_, completed) = observe(&first_api, &receipt, false);
    let mut delete = record(9, 1, 0);
    delete.arguments[0] = completed.returns[0];
    assert_eq!(invoke(&second_api, &mut delete).0, -17);
    assert_eq!(delete.returns, CANARY);
    assert!(first.native_bridge().entity(receipt.owner_generation, completed.returns[0]).is_some());
}

#[test]
fn null_context_call_receipt_and_completion_are_rejected_without_writes() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    let call_native = api.call_native.unwrap();
    let poll_native = api.poll_native.unwrap();
    let cancel_native = api.cancel_native.unwrap();
    let ctx = api.native_ctx;
    let null_ctx: *mut std::ffi::c_void = std::ptr::null_mut();

    let mut call = record(5, 14, 1);
    let call_before = call;
    let mut receipt = NativeRequestIdV1 {
        size: 24, version: 1, owner_generation: 0xCAFE, request_id: 0xBEEF,
    };
    let receipt_before = receipt;
    assert_eq!(unsafe { call_native(null_ctx, &mut call, &mut receipt) }, -1);
    assert_eq!((call, receipt), (call_before, receipt_before));

    assert_eq!(unsafe { call_native(ctx, std::ptr::null_mut(), &mut receipt) }, -1);
    assert_eq!(receipt, receipt_before);
    assert_eq!(unsafe { call_native(ctx, &mut call, std::ptr::null_mut()) }, -1);
    assert_eq!(call, call_before);

    let mut completion = NativeCompletionV1 {
        owner_generation: 0xCAFE,
        request_id: 0xBEEF,
        state: 99,
        status: 123,
        flags: 77,
        return_count: 55,
        returns: CANARY,
        ..NativeCompletionV1::default()
    };
    let completion_before = completion;
    let mut request = NativeRequestIdV1 {
        size: 24, version: 1, owner_generation: 0xCAFE, request_id: 0xBEEF,
    };
    let request_before = request;
    for callback in [poll_native, cancel_native] {
        assert_eq!(unsafe { callback(null_ctx, &request, &mut completion) }, -1);
        assert_eq!((request, completion), (request_before, completion_before));
        assert_eq!(unsafe { callback(ctx, std::ptr::null(), &mut completion) }, -1);
        assert_eq!(completion, completion_before);
        assert_eq!(unsafe { callback(ctx, &request, std::ptr::null_mut()) }, -1);
        assert_eq!(request, request_before);
    }
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, 0);
    assert_eq!(host.native_bridge().stats().unwrap().creator_starts, 0);
}

#[test]
fn overlapping_valid_call_and_receipt_records_are_rejected_without_writes() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let call_native = api.call_native.unwrap();
    let starts_before = host.native_bridge().stats().unwrap().handler_starts;

    // Receipt at offset 352 overlaps the call record's last return slot,
    // whose bytes double as the receipt's valid 24/1 header. The receipt
    // record extends to byte 376, inside the fully allocated backing.
    let mut backing = Backing::<384>::filled(0xA5);
    let mut overlapping_call = record(5, 14, 1);
    overlapping_call.returns[7] = 24u64 | (1u64 << 32);
    backing.write(0, &record_bytes(&overlapping_call));
    let before = backing.0;
    let call_ptr = backing.ptr().cast::<NativeCallV1>();
    let receipt_ptr = unsafe { backing.ptr().add(352) }.cast::<NativeRequestIdV1>();
    assert_eq!(unsafe { call_native(api.native_ctx, call_ptr, receipt_ptr) }, -1);
    assert_eq!(backing.0, before);
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, starts_before);
    assert_eq!(host.native_bridge().stats().unwrap().retained_requests, 0);

    // Positive control: exactly adjacent records (call 0..360, receipt
    // 360..384) are disjoint and accepted.
    let mut adjacent = Backing::<384>::filled(0xA5);
    adjacent.write(0, &record_bytes(&record(5, 14, 1)));
    adjacent.write(360, &record_bytes(&NativeRequestIdV1::default()));
    let call_ptr = adjacent.ptr().cast::<NativeCallV1>();
    let receipt_ptr = unsafe { adjacent.ptr().add(360) }.cast::<NativeRequestIdV1>();
    assert_eq!(unsafe { call_native(api.native_ctx, call_ptr, receipt_ptr) }, -18);
    let written_call: NativeCallV1 = read_record(&adjacent.0[0..360]);
    assert_eq!(written_call.returns, CANARY);
    let written_receipt: NativeRequestIdV1 = read_record(&adjacent.0[360..384]);
    assert_ne!(written_receipt.request_id, 0);
    assert_eq!(written_receipt.owner_generation, host.native_bridge().owner_generation());
    assert_eq!(host.native_bridge().stats().unwrap().retained_requests, 1);
}

#[test]
fn overlapping_valid_receipt_and_completion_records_are_rejected_without_writes() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let (_, receipt) = invoke(&api, &mut record(5, 14, 1));
    let starts_before = host.native_bridge().stats().unwrap().handler_starts;

    // Completion at offset 16 overlaps the receipt's request_id bytes,
    // whose value doubles as the completion's valid 104/1 header. The
    // completion record extends to byte 120, inside the backing.
    let mut backing = Backing::<128>::filled(0xA5);
    let mut overlapping_receipt = receipt;
    overlapping_receipt.request_id = 104u64 | (1u64 << 32);
    backing.write(0, &record_bytes(&overlapping_receipt));
    let before = backing.0;
    let request_ptr = backing.ptr().cast::<NativeRequestIdV1>();
    let completion_ptr = unsafe { backing.ptr().add(16) }.cast::<NativeCompletionV1>();
    for callback in [api.poll_native.unwrap(), api.cancel_native.unwrap()] {
        assert_eq!(unsafe { callback(api.native_ctx, request_ptr, completion_ptr) }, -1);
        assert_eq!(backing.0, before);
    }
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, starts_before);

    // Positive control: exactly adjacent records (receipt 0..24,
    // completion 24..128) are disjoint and observe legitimately.
    let mut adjacent = Backing::<128>::filled(0xA5);
    adjacent.write(0, &record_bytes(&receipt));
    let seeded = NativeCompletionV1 { returns: CANARY, ..NativeCompletionV1::default() };
    adjacent.write(24, &record_bytes(&seeded));
    let request_ptr = adjacent.ptr().cast::<NativeRequestIdV1>();
    let completion_ptr = unsafe { adjacent.ptr().add(24) }.cast::<NativeCompletionV1>();
    assert_eq!(unsafe { api.poll_native.unwrap()(api.native_ctx, request_ptr, completion_ptr) }, -18);
    let written: NativeCompletionV1 = read_record(&adjacent.0[24..128]);
    assert_eq!((written.state, written.status, written.flags, written.return_count), (0, 0, 0, 0));
    assert_eq!(written.returns, CANARY);
}

#[test]
fn poisoned_wrong_headers_preserve_outputs_and_canaries() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let (_, real_receipt) = invoke(&api, &mut record(5, 14, 1));
    let starts_before = host.native_bridge().stats().unwrap().handler_starts;
    let call_native = api.call_native.unwrap();

    // Wrong call size, poisoned payloads on both records.
    let mut call_backing = Backing::<360>::filled(0xA5);
    call_backing.set_u32(0, 359);
    call_backing.set_u32(4, 1);
    let mut receipt_backing = Backing::<24>::filled(0x5A);
    receipt_backing.set_u32(0, 24);
    receipt_backing.set_u32(4, 1);
    let (call_before, receipt_before) = (call_backing.0, receipt_backing.0);
    assert_eq!(
        unsafe {
            call_native(
                api.native_ctx,
                call_backing.ptr().cast::<NativeCallV1>(),
                receipt_backing.ptr().cast::<NativeRequestIdV1>(),
            )
        },
        -15
    );
    assert_eq!((call_backing.0, receipt_backing.0), (call_before, receipt_before));

    // Wrong call version.
    let mut call_backing = Backing::<360>::filled(0xA5);
    call_backing.set_u32(0, 360);
    call_backing.set_u32(4, 2);
    let mut receipt_backing = Backing::<24>::filled(0x5A);
    receipt_backing.set_u32(0, 24);
    receipt_backing.set_u32(4, 1);
    let (call_before, receipt_before) = (call_backing.0, receipt_backing.0);
    assert_eq!(
        unsafe {
            call_native(
                api.native_ctx,
                call_backing.ptr().cast::<NativeCallV1>(),
                receipt_backing.ptr().cast::<NativeRequestIdV1>(),
            )
        },
        -15
    );
    assert_eq!((call_backing.0, receipt_backing.0), (call_before, receipt_before));

    // Valid call, wrong receipt header: nothing is written either side.
    let mut call_backing = Backing::<360>::filled(0xA5);
    call_backing.write(0, &record_bytes(&record(5, 14, 1)));
    let mut receipt_backing = Backing::<24>::filled(0x5A);
    receipt_backing.set_u32(0, 8);
    receipt_backing.set_u32(4, 1);
    let (call_before, receipt_before) = (call_backing.0, receipt_backing.0);
    assert_eq!(
        unsafe {
            call_native(
                api.native_ctx,
                call_backing.ptr().cast::<NativeCallV1>(),
                receipt_backing.ptr().cast::<NativeRequestIdV1>(),
            )
        },
        -15
    );
    assert_eq!((call_backing.0, receipt_backing.0), (call_before, receipt_before));

    // Wrong request header in poll/cancel: poisoned completion canaries stay.
    let mut request_backing = Backing::<24>::filled(0xA5);
    request_backing.set_u32(0, 8);
    request_backing.set_u32(4, 1);
    let mut completion_backing = Backing::<104>::filled(0x3C);
    let seeded = NativeCompletionV1 { returns: CANARY, ..NativeCompletionV1::default() };
    completion_backing.write(0, &record_bytes(&seeded));
    let (request_before, completion_before) = (request_backing.0, completion_backing.0);
    for callback in [api.poll_native.unwrap(), api.cancel_native.unwrap()] {
        assert_eq!(
            unsafe {
                callback(
                    api.native_ctx,
                    request_backing.ptr().cast::<NativeRequestIdV1>(),
                    completion_backing.ptr().cast::<NativeCompletionV1>(),
                )
            },
            -15
        );
        assert_eq!((request_backing.0, completion_backing.0), (request_before, completion_before));
    }

    // Valid receipt, wrong completion header.
    let mut request_backing = Backing::<24>::filled(0xA5);
    request_backing.write(0, &record_bytes(&real_receipt));
    let mut completion_backing = Backing::<104>::filled(0x3C);
    completion_backing.set_u32(0, 999);
    completion_backing.set_u32(4, 1);
    let (request_before, completion_before) = (request_backing.0, completion_backing.0);
    for callback in [api.poll_native.unwrap(), api.cancel_native.unwrap()] {
        assert_eq!(
            unsafe {
                callback(
                    api.native_ctx,
                    request_backing.ptr().cast::<NativeRequestIdV1>(),
                    completion_backing.ptr().cast::<NativeCompletionV1>(),
                )
            },
            -15
        );
        assert_eq!((request_backing.0, completion_backing.0), (request_before, completion_before));
    }
    let written_completion: NativeCompletionV1 = read_record(&completion_backing.0[0..104]);
    assert_eq!(written_completion.size, 999);
    assert_eq!(host.native_bridge().stats().unwrap().handler_starts, starts_before);
}

#[test]
fn synthetic_receipt_wrong_owner_only_corrupts_table_copy() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    assert_eq!(
        host.set_callback_fault(SyntheticCallbackFault::ReceiptWrongOwner),
        NativeCallStatus::Ok
    );
    load_model(&host, &api);
    let (status, emitted) = invoke(&api, &mut record(5, 14, 1));
    assert_eq!(status, -18);
    assert_eq!(emitted.owner_generation, 0);
    assert_ne!(emitted.request_id, 0);
    assert_eq!(host.callback_fault_injections(), 1);
    assert_eq!(host.native_bridge().stats().unwrap().callback_fault_injections, 1);
    let (poll_status, rejected) = observe(&api, &emitted, false);
    assert_eq!((poll_status, rejected.state, rejected.status), (-17, 3, -17));
    assert_eq!(rejected.returns, CANARY);
    let true_receipt = NativeRequestIdV1 {
        owner_generation: host.native_bridge().owner_generation(),
        ..emitted
    };
    let direct = host.native_bridge().poll(&true_receipt);
    assert_eq!((direct.state, direct.status), (0, 0));
    let stats = host.native_bridge().stats().unwrap();
    assert_eq!(stats.retained_requests, 1);
    assert_eq!(stats.creator_starts, 0);
    assert_eq!(host.native_bridge().close_owner(), NativeCallStatus::Ok);
    assert!(host.native_bridge().cleanup_complete());
}

#[test]
fn synthetic_pending_regression_only_corrupts_table_copy() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let (_, receipt) = invoke(&api, &mut record(5, 14, 1));
    assert_eq!(
        host.native_bridge().set_callback_fault(SyntheticCallbackFault::CompletionPendingRegression),
        NativeCallStatus::Ok
    );
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    let (status, pending) = observe(&api, &receipt, false);
    assert_eq!((status, pending.state, pending.flags), (-18, 1, 1));
    assert_eq!(host.callback_fault_injections(), 0);
    assert_eq!(host.native_bridge().stats().unwrap().creator_starts, 1);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let (status, regressed) = observe(&api, &receipt, false);
    assert_eq!(status, -18);
    assert_eq!((regressed.state, regressed.status, regressed.flags, regressed.return_count), (0, 0, 0, 0));
    assert_eq!(regressed.returns, [0; 8]);
    assert_eq!(
        (regressed.owner_generation, regressed.request_id),
        (receipt.owner_generation, receipt.request_id)
    );
    assert_eq!(host.callback_fault_injections(), 1);
    let direct = host.native_bridge().poll(&receipt);
    assert_eq!(direct.state, 2);
    assert_ne!(direct.returns[0], 0);
    let live = host.entities().unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].issuance, direct.returns[0]);
    assert_eq!(live[0].kind, SyntheticEntityKind::Vehicle);
    assert_eq!(live[0].model_key, 42);
    assert_eq!(host.native_bridge().close_owner(), NativeCallStatus::Ok);
    assert!(host.native_bridge().cleanup_complete());
}

#[test]
fn synthetic_ready_no_entity_only_corrupts_table_copy() {
    let host = fixture(SyntheticNativeConfig::default());
    let api = table(&host);
    load_model(&host, &api);
    let (_, receipt) = invoke(&api, &mut record(5, 14, 1));
    assert_eq!(
        host.set_callback_fault(SyntheticCallbackFault::CompletionReadyNoEntity),
        NativeCallStatus::Ok
    );
    assert_eq!(host.advance_native(Duration::ZERO), NativeCallStatus::Ok);
    assert_eq!(host.advance_native(Duration::from_millis(1)), NativeCallStatus::Ok);
    let (status, completed) = observe(&api, &receipt, false);
    assert_eq!((status, completed.state, completed.status, completed.return_count), (0, 2, 0, 1));
    assert_eq!(completed.returns, [0; 8]);
    assert_eq!(host.callback_fault_injections(), 1);
    let direct = host.native_bridge().poll(&receipt);
    assert_eq!(direct.state, 2);
    assert_ne!(direct.returns[0], 0);
    let stats = host.native_bridge().stats().unwrap();
    assert_eq!(
        (stats.creator_starts, stats.task_completions, stats.created_entities, stats.entities, stats.retained_requests),
        (1, 1, 1, 1, 1)
    );
    let live = host.entities().unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].issuance, direct.returns[0]);
    assert_eq!(live[0].kind, SyntheticEntityKind::Vehicle);
    let (_, again) = observe(&api, &receipt, false);
    assert_eq!(again.returns[0], direct.returns[0]);
    assert_eq!(host.native_bridge().close_owner(), NativeCallStatus::Ok);
    assert!(host.native_bridge().cleanup_complete());
    assert_eq!(host.native_bridge().stats().unwrap().delete_calls, 0);
    assert!(host.entities().unwrap().is_empty());
}
