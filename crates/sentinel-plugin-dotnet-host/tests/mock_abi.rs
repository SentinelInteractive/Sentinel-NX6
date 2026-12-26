//! Isolated HostApiV1 evidence for the asset-free D2 mock.
//!
//! This test target includes the mock source directly so it exercises the
//! published table pointer without starting the CLR or linking a managed
//! fixture. It uses pointers returned by `MockHost`, valid payload buffers,
//! and explicit null/oversize inputs; no dangling data pointer is passed.

#[path = "../src/mock.rs"]
mod mock;

use mock::MockHost;
use sentinel_plugin_abi::managed_native::{
    GTA6_1_0_2_1_NATIVE_TABLE, NativeCallStatus, NativeCallV1, NativeCompletionV1, NativeId,
    NativeRequestIdV1,
};
use sentinel_plugin_abi::{
    ABI_VERSION_V1, AbiError, HOST_API_V1_SIZE, HostApiV1, HostApiV2, host_api_v1_prefix, read_header,
    read_host_api_v1,
};
use std::ffi::c_void;
use std::mem::{align_of, offset_of, size_of};

fn table(host: &MockHost) -> HostApiV1 {
    unsafe { read_host_api_v1(host.api()).expect("default mock table must satisfy the ABI reader") }
}

fn emit(host: &MockHost, bytes: &[u8]) {
    let (log, ctx) = unsafe {
        let api = &*host.api();
        (
            api.log.expect("published mock table must expose log"),
            api.ctx,
        )
    };
    unsafe { log(ctx, bytes.as_ptr(), bytes.len()) };
}

fn emit_raw(host: &MockHost, ctx: *mut c_void, ptr: *const u8, len: usize) {
    let log = unsafe {
        (*host.api())
            .log
            .expect("published mock table must expose log")
    };
    unsafe { log(ctx, ptr, len) };
}

#[test]
fn default_table_has_ordered_header_hash_and_unsupported_slots() {
    let host = MockHost::new();
    let copied = table(&host);

    assert_eq!(
        unsafe { read_header(host.api().cast()) },
        (ABI_VERSION_V1, host_api_v1_prefix())
    );
    assert_eq!(copied.version, ABI_VERSION_V1);
    assert_eq!(copied.prefix_size, HOST_API_V1_SIZE as u32);
    assert!(copied.log.is_some());
    assert!(!copied.ctx.is_null());
    assert_eq!(copied.title_base, 0);
    assert!(copied.title_path_ptr.is_null());
    assert_eq!(copied.title_path_len, 0);
    assert_eq!(copied.original_hash, [0x53; 32]);
    assert!(copied.native_call_readonly.is_none());
    assert!(copied.register_command.is_none());
    assert!(copied.unregister_command.is_none());
    assert!(copied.execute_command.is_none());
    assert!(copied.invoke_native.is_none());
    assert!(copied.drain_native_invokes.is_none());
}

#[test]
fn prefix_boundary_is_visible_through_the_published_table() {
    let mut host = MockHost::new();
    let minimum = HOST_API_V1_SIZE as u32;

    host.set_prefix(minimum - 1);
    assert_eq!(
        unsafe { read_host_api_v1(host.api()) }
            .err()
            .expect("short prefix must be rejected"),
        AbiError::PrefixTooSmall {
            got: minimum - 1,
            need: minimum,
        }
    );

    host.set_prefix(8);
    assert_eq!(
        unsafe { read_host_api_v1(host.api()) }
            .err()
            .expect("eight-byte prefix must be rejected"),
        AbiError::PrefixTooSmall {
            got: 8,
            need: minimum,
        }
    );

    host.set_prefix(host_api_v1_prefix());
    assert!(unsafe { read_host_api_v1(host.api()) }.is_ok());
}

#[test]
fn hash_mutation_is_observable_and_copied_tables_are_stale_snapshots() {
    let mut host = MockHost::new();
    let before = table(&host);
    host.set_hash([0; 32]);
    let after = table(&host);

    assert_eq!(before.original_hash, [0x53; 32]);
    assert_eq!(after.original_hash, [0; 32]);
    assert_eq!(before.version, after.version);
    assert_eq!(before.prefix_size, after.prefix_size);
    assert_eq!(before.ctx, after.ctx);

    host.set_hash([0x53; 32]);
    assert_eq!(table(&host).original_hash, [0x53; 32]);
}

#[test]
fn log_pointer_enforces_null_bounds_utf8_and_control_guards() {
    let host = MockHost::new();
    let valid = b"valid";
    let ctx = table(&host).ctx;

    emit(&host, valid);
    assert_eq!(host.messages(), vec!["valid"]);

    emit(&host, b"h\0llo\x1b\x7f");
    assert_eq!(host.messages(), vec!["valid"]);
    emit(&host, &[0xc2, 0x85]);
    assert_eq!(host.messages(), vec!["valid"]);

    emit(&host, &[0xff]);
    emit(&host, &[0xc3]);
    emit(&host, &[0xed, 0xa0, 0x80]);
    assert_eq!(host.messages(), vec!["valid"]);

    let maximum_payload = vec![b'x'; 4096];
    emit(&host, &maximum_payload);
    assert_eq!(host.messages().len(), 2);
    assert_eq!(host.messages()[1].len(), 4096);

    emit_raw(&host, std::ptr::null_mut(), valid.as_ptr(), valid.len());
    emit_raw(&host, ctx, std::ptr::null(), 0);
    emit_raw(&host, ctx, std::ptr::null(), 1);
    let oversized_payload = vec![b'y'; 4097];
    emit_raw(
        &host,
        ctx,
        oversized_payload.as_ptr(),
        oversized_payload.len(),
    );
    assert_eq!(host.messages().len(), 2);
    assert_eq!(host.messages()[0], "valid");
    assert_eq!(host.messages()[1].len(), 4096);
}

#[test]
fn empty_message_is_accepted_with_a_valid_zero_length_pointer() {
    let host = MockHost::new();
    let empty = b"";
    emit_raw(&host, table(&host).ctx, empty.as_ptr(), 0);
    assert_eq!(host.messages(), vec![""]);
}

#[test]
fn independent_mocks_keep_context_selected_sinks_separate() {
    let first = MockHost::new();
    let second = MockHost::new();
    emit(&first, b"first");
    emit(&second, b"second");

    assert_eq!(first.messages(), vec!["first"]);
    assert_eq!(second.messages(), vec!["second"]);
}

#[test]
fn moving_the_outer_mock_preserves_inner_table_and_context_addresses() {
    let host = MockHost::new();
    let api = host.api();
    let ctx = table(&host).ctx;
    let boxed = Box::new(host);

    assert_eq!(boxed.api(), api);
    assert_eq!(table(&boxed).ctx, ctx);
    emit_raw(&boxed, ctx, b"moved".as_ptr(), 5);
    assert_eq!(boxed.messages(), vec!["moved"]);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn windows_x64_layout_matches_managed_offsets() {
    assert_eq!(size_of::<HostApiV1>(), 128);
    assert_eq!(offset_of!(HostApiV1, log), 8);
    assert_eq!(offset_of!(HostApiV1, ctx), 16);
    assert_eq!(offset_of!(HostApiV1, original_hash), 48);
}

#[test]
fn generic_layout_uses_the_declared_host_table_size() {
    assert_eq!(size_of::<HostApiV1>(), HOST_API_V1_SIZE);
    assert_eq!(offset_of!(HostApiV1, version), 0);
    assert_eq!(offset_of!(HostApiV1, prefix_size), 4);
    assert_eq!(offset_of!(HostApiV1, log), 8);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn copied_native_record_matches_the_managed_wire_offsets() {
    assert_eq!(size_of::<NativeCallV1>(), 360);
    assert_eq!(align_of::<NativeCallV1>(), 8);
    assert_eq!(offset_of!(NativeCallV1, size), 0);
    assert_eq!(offset_of!(NativeCallV1, version), 4);
    assert_eq!(offset_of!(NativeCallV1, native_id), 8);
    assert_eq!(offset_of!(NativeCallV1, argument_count), 16);
    assert_eq!(offset_of!(NativeCallV1, return_count), 20);
    assert_eq!(offset_of!(NativeCallV1, timeout_milliseconds), 24);
    assert_eq!(offset_of!(NativeCallV1, flags), 28);
    assert_eq!(offset_of!(NativeCallV1, status), 32);
    assert_eq!(offset_of!(NativeCallV1, reserved), 36);
    assert_eq!(offset_of!(NativeCallV1, arguments), 40);
    assert_eq!(offset_of!(NativeCallV1, returns), 296);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn native_tail_and_receipts_match_the_managed_callback_boundary() {
    assert_eq!(size_of::<HostApiV2>(), 168);
    assert_eq!(align_of::<HostApiV2>(), 8);
    assert_eq!(offset_of!(HostApiV2, v1), 0);
    assert_eq!(offset_of!(HostApiV2, native_version), 128);
    assert_eq!(offset_of!(HostApiV2, native_size), 132);
    assert_eq!(offset_of!(HostApiV2, native_ctx), 136);
    assert_eq!(offset_of!(HostApiV2, call_native), 144);
    assert_eq!(offset_of!(HostApiV2, poll_native), 152);
    assert_eq!(offset_of!(HostApiV2, cancel_native), 160);

    assert_eq!(size_of::<NativeRequestIdV1>(), 24);
    assert_eq!(align_of::<NativeRequestIdV1>(), 8);
    assert_eq!(offset_of!(NativeRequestIdV1, size), 0);
    assert_eq!(offset_of!(NativeRequestIdV1, version), 4);
    assert_eq!(offset_of!(NativeRequestIdV1, owner_generation), 8);
    assert_eq!(offset_of!(NativeRequestIdV1, request_id), 16);

    assert_eq!(size_of::<NativeCompletionV1>(), 104);
    assert_eq!(align_of::<NativeCompletionV1>(), 8);
    assert_eq!(offset_of!(NativeCompletionV1, size), 0);
    assert_eq!(offset_of!(NativeCompletionV1, version), 4);
    assert_eq!(offset_of!(NativeCompletionV1, owner_generation), 8);
    assert_eq!(offset_of!(NativeCompletionV1, request_id), 16);
    assert_eq!(offset_of!(NativeCompletionV1, state), 24);
    assert_eq!(offset_of!(NativeCompletionV1, status), 28);
    assert_eq!(offset_of!(NativeCompletionV1, flags), 32);
    assert_eq!(offset_of!(NativeCompletionV1, return_count), 36);
    assert_eq!(offset_of!(NativeCompletionV1, returns), 40);
}

#[test]
fn candidate_catalog_remains_bound_to_the_complete_build_hash_and_disabled() {
    assert_eq!(
        GTA6_1_0_2_1_NATIVE_TABLE.original_sha256,
        [
            0xe9, 0x50, 0x20, 0xb2, 0xfa, 0x4a, 0x72, 0x1d,
            0xb3, 0xdf, 0x59, 0xfd, 0xec, 0xf7, 0x56, 0x21,
            0x73, 0x0a, 0xc5, 0x59, 0xd8, 0x83, 0x52, 0x52,
            0xf6, 0xc3, 0xb6, 0x58, 0xd5, 0xa0, 0x89, 0x93,
        ]
    );
    let candidates: Vec<_> = GTA6_1_0_2_1_NATIVE_TABLE
        .entries
        .iter()
        .map(|entry| {
            (
                entry.native_id,
                entry.argument_count,
                entry.return_count,
                entry.production_enabled,
            )
        })
        .collect();
    assert_eq!(
        candidates,
        vec![
            (NativeId::RequestModel, 2, 0, false),
            (NativeId::HasModelLoaded, 1, 1, false),
            (NativeId::CreatePedFromModelAsync, 13, 1, false),
            (NativeId::CreatePedAsync, 14, 1, false),
            (NativeId::CreateVehicleAsync, 14, 1, false),
            (NativeId::ReleaseModel, 1, 0, false),
            (NativeId::CreateObjectAsync, 11, 1, false),
        ]
    );
}

#[test]
fn native_status_wire_values_preserve_host_mappings_and_new_failures() {
    use sentinel_plugin_abi::{
        HOST_STATUS_BAD_SIGNATURE, HOST_STATUS_BAD_STATE, HOST_STATUS_BOUNDS,
        HOST_STATUS_CANCELLED, HOST_STATUS_DUPLICATE, HOST_STATUS_INVALID_ARG,
        HOST_STATUS_NOT_FOUND, HOST_STATUS_OK, HOST_STATUS_PANIC, HOST_STATUS_TIMEOUT,
        HOST_STATUS_UNSUPPORTED, HOST_STATUS_WOULD_DEADLOCK, HOST_STATUS_WRONG_THREAD,
    };

    let host_mappings = [
        (NativeCallStatus::Ok, HOST_STATUS_OK, 0),
        (NativeCallStatus::InvalidArgument, HOST_STATUS_INVALID_ARG, -1),
        (NativeCallStatus::NotFound, HOST_STATUS_NOT_FOUND, -2),
        (NativeCallStatus::Duplicate, HOST_STATUS_DUPLICATE, -3),
        (NativeCallStatus::Bounds, HOST_STATUS_BOUNDS, -4),
        (NativeCallStatus::Fault, HOST_STATUS_PANIC, -5),
        (NativeCallStatus::Unsupported, HOST_STATUS_UNSUPPORTED, -6),
        (NativeCallStatus::BadState, HOST_STATUS_BAD_STATE, -7),
        (NativeCallStatus::TimedOut, HOST_STATUS_TIMEOUT, -10),
        (NativeCallStatus::Cancelled, HOST_STATUS_CANCELLED, -11),
        (NativeCallStatus::WouldDeadlock, HOST_STATUS_WOULD_DEADLOCK, -12),
        (NativeCallStatus::WrongThread, HOST_STATUS_WRONG_THREAD, -13),
        (NativeCallStatus::BadSignature, HOST_STATUS_BAD_SIGNATURE, -14),
    ];
    for (native_status, host_status, wire_value) in host_mappings {
        assert_eq!(native_status as i32, wire_value);
        assert_eq!(host_status, wire_value);
    }
    assert_eq!(NativeCallStatus::BadVersion as i32, -15);
    assert_eq!(NativeCallStatus::BuildMismatch as i32, -16);
    assert_eq!(NativeCallStatus::StaleRequest as i32, -17);
    assert_eq!(NativeCallStatus::NotReady as i32, -18);
    assert_eq!(NativeCallStatus::LimitExceeded as i32, -19);
}

#[test]
fn retained_closed_load_api_shape_is_visible_to_external_callers() {
    // API-shape only (not behavior proof; see the lib unit tests): external
    // callers can name the load signatures and read `LoadError` fields.
    use sentinel_plugin_dotnet_host::{LoadError, NetFxBackend};

    let _load: fn(&NetFxBackend, &str) -> Result<u64, LoadError> =
        NetFxBackend::load;
    let _load_detailed: fn(&mut NetFxBackend, &str) -> (i32, u64) =
        NetFxBackend::load_detailed;

    fn read_fields(error: &LoadError) -> (i32, Option<u64>) {
        (error.status, error.cleanup_token)
    }
    let _ = read_fields;
}
