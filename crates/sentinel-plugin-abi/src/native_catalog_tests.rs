extern crate std;

use std::collections::HashSet;
use std::vec::Vec;

use super::*;

fn request(id: u64, args: u32, returns: u32) -> NativeCallV1 {
    let mut call = NativeCallV1 {
        native_id: id,
        argument_count: args,
        return_count: returns,
        timeout_milliseconds: 100,
        returns: [0xfeed_dead_a5a5_5a5a; 8],
        ..NativeCallV1::default()
    };
    call.arguments[0] = 0x1234_5678_9abc_def0;
    call
}

fn assert_provenance_complete(provenance: &[NativeEvidenceV1]) {
    assert!(!provenance.is_empty());
    for evidence in provenance {
        assert!(!evidence.source.is_empty());
        assert!(!evidence.locator.is_empty());
        assert!(!evidence.detail.is_empty());
    }
}

const RETAINED_REGISTRY_JSON: &str =
    include_str!("../../../rph-integration/gta6-native-registry.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RetainedRegistryNativeRowV1 {
    rva: u32,
    min_args: u32,
    max_args: u32,
    min_returns: u32,
    max_returns: u32,
}

fn retained_registry_number_field(line: &str, needle: &str, line_number: usize) -> u32 {
    assert_eq!(
        line.match_indices(needle).count(),
        1,
        "registry line {}: field must occur exactly once",
        line_number
    );
    let start = line.find(needle).expect("registry numeric field missing") + needle.len();
    let rest = line[start..].trim_start();
    let digits = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    assert!(
        digits > 0,
        "registry line {}: numeric field has no digits",
        line_number
    );
    assert!(
        matches!(rest.as_bytes().get(digits), Some(b',') | Some(b'}')),
        "registry line {}: numeric field is malformed",
        line_number
    );
    rest[..digits]
        .parse::<u32>()
        .expect("registry numeric field overflows u32")
}

fn retained_registry_hex_field(line: &str, needle: &str, line_number: usize) -> u32 {
    assert_eq!(
        line.match_indices(needle).count(),
        1,
        "registry line {}: hex field must occur exactly once",
        line_number
    );
    let start = line.find(needle).expect("registry hex field missing") + needle.len();
    let rest = line[start..].trim_start();
    assert!(
        rest.starts_with("\"0x"),
        "registry line {}: hex field does not start with 0x",
        line_number
    );
    let digits_start = 3;
    let digits_len = rest[digits_start..]
        .find('"')
        .expect("registry hex field is unterminated");
    let digits = &rest[digits_start..digits_start + digits_len];
    assert!(
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "registry line {}: hex field is malformed",
        line_number
    );
    u32::from_str_radix(digits, 16).expect("registry hex field overflows u32")
}

fn retained_registry_rows() -> (u32, Vec<RetainedRegistryNativeRowV1>) {
    let mut declared_unique_native_rvas: Option<u32> = None;
    let mut rows = Vec::new();
    for (index, line) in RETAINED_REGISTRY_JSON.lines().enumerate() {
        let line_number = index + 1;
        if line.contains("\"unique_native_rvas\":") {
            assert!(
                declared_unique_native_rvas.is_none(),
                "registry line {}: duplicate top-level unique_native_rvas",
                line_number
            );
            declared_unique_native_rvas = Some(retained_registry_number_field(
                line,
                "\"unique_native_rvas\":",
                line_number,
            ));
        }
        if line.trim_start().starts_with("{\"rva\":") {
            let rva = retained_registry_number_field(line, "\"rva\":", line_number);
            let rva_hex = retained_registry_hex_field(line, "\"rva_hex\":", line_number);
            assert_eq!(
                rva, rva_hex,
                "registry line {}: rva and rva_hex disagree",
                line_number
            );
            let row = RetainedRegistryNativeRowV1 {
                rva,
                min_args: retained_registry_number_field(line, "\"min_args\":", line_number),
                max_args: retained_registry_number_field(line, "\"max_args\":", line_number),
                min_returns: retained_registry_number_field(line, "\"min_returns\":", line_number),
                max_returns: retained_registry_number_field(line, "\"max_returns\":", line_number),
            };
            assert!(
                row.min_args <= row.max_args && row.min_returns <= row.max_returns,
                "registry line {}: min exceeds max",
                line_number
            );
            rows.push(row);
        }
    }
    (
        declared_unique_native_rvas.expect("registry missing unique_native_rvas"),
        rows,
    )
}

fn retained_registry_row_for_offset(
    rows: &[RetainedRegistryNativeRowV1],
    offset: u32,
) -> RetainedRegistryNativeRowV1 {
    let mut found: Option<RetainedRegistryNativeRowV1> = None;
    for row in rows {
        if row.rva == offset {
            assert!(
                found.is_none(),
                "duplicate retained registry row for offset"
            );
            found = Some(*row);
        }
    }
    found.expect("retained registry row absent for offset")
}

#[test]
fn native_catalog_validates_all_nine_existing_wire_operations() {
    for (id, args, returns) in [
        (1, 2, 0),
        (2, 1, 1),
        (3, 13, 1),
        (4, 14, 1),
        (5, 14, 1),
        (6, 1, 0),
        (7, 11, 1),
        (8, 5, 0),
        (9, 1, 0),
    ] {
        let call = request(id, args, returns);
        let entry = validate_synthetic_native_call_v1(&call).unwrap();
        assert_eq!(entry.native_id as u64, id);
        assert_eq!(entry.arguments.len(), args as usize);
        assert_eq!(entry.returns.len(), returns as usize);
        let compatibility = SYNTHETIC_NATIVE_SIGNATURES_V1
            .iter()
            .find(|signature| signature.native_id as u64 == id)
            .unwrap();
        assert_eq!(compatibility.argument_count, args);
        assert_eq!(compatibility.return_count, returns);
        assert!(!entry.production_enabled());
        assert!(entry.flags.contains(NativeFlagsV1::FIXTURE_SCHEMA));
        assert_eq!(entry.flags.contains(NativeFlagsV1::SYNTHETIC_ONLY), id >= 8);
        if let Some(candidate) = entry.title_candidate {
            assert_eq!(candidate.native_id, entry.native_id);
            assert_eq!(candidate.argument_count, args);
            assert_eq!(candidate.return_count, returns);
            assert!(!candidate.production_enabled);
        } else {
            assert!(id >= 8);
        }
        assert_eq!(
            entry.qualification,
            NativeQualificationV1::SyntheticFixtureOnly
        );
    }
}

#[test]
fn native_catalog_rejects_zero_unknown_and_raw_offsets_as_wire_ids() {
    for id in [
        0,
        10,
        u64::MAX,
        0x0318_2920,
        0x03e8_5810,
        0x03e8_7e10,
        0x03e8_7dd0,
    ] {
        let call = request(id, 1, 1);
        assert_eq!(
            validate_synthetic_native_call_v1(&call),
            Err(NativeCallStatus::NotFound)
        );
        assert!(native_catalog_entry_v1(id).is_none());
    }
}

#[test]
fn native_catalog_rejects_bad_header_capacities_and_exact_counts_without_mutation() {
    let baseline = request(5, 14, 1);
    let mut invalid = baseline;
    invalid.size = 8;
    let before = invalid;
    assert_eq!(
        validate_synthetic_native_call_v1(&invalid),
        Err(NativeCallStatus::BadVersion)
    );
    assert_eq!(invalid, before);
    invalid = baseline;
    invalid.version = 2;
    assert_eq!(
        validate_synthetic_native_call_v1(&invalid),
        Err(NativeCallStatus::BadVersion)
    );
    for (args, returns, expected) in [
        (33, 1, NativeCallStatus::Bounds),
        (14, 9, NativeCallStatus::Bounds),
        (13, 1, NativeCallStatus::BadSignature),
        (14, 0, NativeCallStatus::BadSignature),
    ] {
        let mut call = baseline;
        call.argument_count = args;
        call.return_count = returns;
        let before = call;
        assert_eq!(validate_synthetic_native_call_v1(&call), Err(expected));
        assert_eq!(call, before);
    }
}

#[test]
fn native_catalog_rejects_metadata_deadlines_and_unused_argument_data() {
    let baseline = request(1, 2, 0);
    for field in 0..7 {
        let mut call = baseline;
        match field {
            0 => call.flags = NATIVE_CALL_STARTED_FLAG_V1,
            1 => call.status = NativeCallStatus::Fault as i32,
            2 => call.reserved = 1,
            3 => call.timeout_milliseconds = 0,
            4 => call.timeout_milliseconds = 60001,
            5 => call.arguments[2] = 1,
            6 => call.arguments[31] = 1,
            _ => unreachable!(),
        }
        let before = call;
        assert_eq!(
            validate_synthetic_native_call_v1(&call),
            Err(NativeCallStatus::InvalidArgument)
        );
        assert_eq!(call, before);
    }
    for timeout in [1, 60000] {
        let mut call = baseline;
        call.timeout_milliseconds = timeout;
        assert!(validate_synthetic_native_call_v1(&call).is_ok());
    }
}

#[test]
fn native_catalog_checks_boolean_keys_issuances_and_reserved_creator_slots() {
    for (id, args, returns) in [
        (1, 2, 0),
        (2, 1, 1),
        (3, 13, 1),
        (4, 14, 1),
        (5, 14, 1),
        (6, 1, 0),
        (7, 11, 1),
        (8, 5, 0),
        (9, 1, 0),
    ] {
        let mut call = request(id, args, returns);
        call.arguments[0] = 0;
        assert_eq!(
            validate_synthetic_native_call_v1(&call),
            Err(NativeCallStatus::InvalidArgument)
        );
    }
    let mut call = request(1, 2, 0);
    call.arguments[1] = 1;
    assert!(validate_synthetic_native_call_v1(&call).is_ok());
    for invalid in [2, u64::MAX] {
        call.arguments[1] = invalid;
        assert_eq!(
            validate_synthetic_native_call_v1(&call),
            Err(NativeCallStatus::InvalidArgument)
        );
    }
    for (id, count) in [(3, 13), (4, 14), (5, 14), (7, 11)] {
        for slot in 5..count {
            let mut call = request(id, count as u32, 1);
            call.arguments[slot] = 1;
            assert_eq!(
                validate_synthetic_native_call_v1(&call),
                Err(NativeCallStatus::InvalidArgument)
            );
        }
    }
}

#[test]
fn native_catalog_checks_each_placement_cell_without_coercion() {
    for (id, args, returns) in [(3, 13, 1), (4, 14, 1), (5, 14, 1), (7, 11, 1), (8, 5, 0)] {
        for slot in 1..=4 {
            for bad in [
                f32::NAN.to_bits() as u64,
                f32::INFINITY.to_bits() as u64,
                f32::NEG_INFINITY.to_bits() as u64,
                1u64 << 32,
            ] {
                let mut call = request(id, args, returns);
                call.arguments[slot] = bad;
                let before = call;
                assert_eq!(
                    validate_synthetic_native_call_v1(&call),
                    Err(NativeCallStatus::InvalidArgument)
                );
                assert_eq!(call, before);
            }
            for good in [-3.5f32, -0.0, 0.0, f32::MAX] {
                let mut call = request(id, args, returns);
                call.arguments[slot] = good.to_bits() as u64;
                assert!(validate_synthetic_native_call_v1(&call).is_ok());
            }
        }
    }
}

#[test]
fn native_catalog_preserves_return_canaries_and_full_width_model_data() {
    let mut call = request(2, 1, 1);
    call.arguments[0] = u64::MAX;
    let before = call;
    assert!(validate_synthetic_native_call_v1(&call).is_ok());
    assert_eq!(call, before);
    assert_eq!(core::mem::size_of::<NativeCallV1>(), 360);
    assert_eq!(core::mem::offset_of!(NativeCallV1, returns), 296);
    assert_eq!(NativeCallStatus::BadSignature as i32, -14);
    assert_eq!(NativeCallStatus::Unsupported as i32, -6);
}

#[test]
fn readonly_catalog_covers_old_five_plus_two_without_allocating_wire_ids() {
    for (offset, args, kind, qualification, name) in [
        (
            0x0318_2920,
            1,
            NativeSlotKindV1::Boolean,
            NativeQualificationV1::HistoricalDiagnosticOnly,
            None,
        ),
        (
            0x03e8_5810,
            0,
            NativeSlotKindV1::SignedI32Extended,
            NativeQualificationV1::HistoricalDiagnosticOnly,
            None,
        ),
        (
            0x03e8_57d0,
            0,
            NativeSlotKindV1::SignedI32Extended,
            NativeQualificationV1::HistoricalDiagnosticOnly,
            None,
        ),
        (
            0x03e8_5700,
            0,
            NativeSlotKindV1::SignedI32Extended,
            NativeQualificationV1::HistoricalDiagnosticOnly,
            None,
        ),
        (
            0x03e8_5740,
            0,
            NativeSlotKindV1::F32Bits,
            NativeQualificationV1::HistoricalDiagnosticOnly,
            None,
        ),
        (
            0x03e8_7e10,
            0,
            NativeSlotKindV1::SignedI32Extended,
            NativeQualificationV1::StaticCandidateOnly,
            None,
        ),
        (
            0x03e8_7dd0,
            0,
            NativeSlotKindV1::F32Bits,
            NativeQualificationV1::StaticCandidateOnly,
            None,
        ),
    ] {
        let entry = readonly_native_candidate_v1(offset).unwrap();
        assert_eq!(entry.argument_count, args);
        assert_eq!(entry.return_count, 1);
        assert_eq!(entry.arguments.len(), args as usize);
        assert_eq!(entry.returns[0].kind, kind);
        assert_eq!(entry.qualification, qualification);
        assert_eq!(entry.name, name);
        assert!(!entry.production_enabled());
        assert!(NativeId::from_raw(offset as u64).is_none());
        assert_eq!(
            validate_synthetic_native_call_v1(&request(offset as u64, args, 1)),
            Err(NativeCallStatus::NotFound)
        );
    }
    assert_eq!(GTA6_1_0_2_1_READONLY_CANDIDATES_V1.len(), 7);
    assert!(readonly_native_candidate_v1(0x0450_3d50).is_none());
    assert!(readonly_native_candidate_v1(0).is_none());
    for candidate in &GTA6_1_0_2_1_CANDIDATES {
        assert!(readonly_native_candidate_v1(candidate.candidate_offset).is_none());
    }
}

#[test]
fn readonly_catalog_keeps_unknown_pointer_and_name_evidence_unqualified() {
    let pointer = readonly_native_candidate_v1(0x0318_2920).unwrap();
    assert_eq!(pointer.arguments[0].kind, NativeSlotKindV1::Unknown);
    assert!(
        pointer
            .flags
            .contains(NativeFlagsV1::UNQUALIFIED_POINTER_ARGUMENT)
    );
    assert!(pointer.name.is_none());
    for row in &GTA6_1_0_2_1_READONLY_CANDIDATES_V1 {
        assert!(row.flags.contains(NativeFlagsV1::COLD_PATH_WRITES_ARGUMENT));
        assert!(
            row.provenance
                .iter()
                .any(|e| e.classification == NativeEvidenceClassV1::Claimed)
        );
        assert!(row.name.is_none());
        assert!(
            !row.provenance
                .iter()
                .any(|e| e.classification == NativeEvidenceClassV1::Inferred)
        );
        assert!(!row.production_enabled());
    }
}

#[test]
fn native_catalog_keeps_fixture_results_distinct_from_title_tasks() {
    for id in [3, 4, 5, 7] {
        let entry = native_catalog_entry_v1(id).unwrap();
        assert!(entry.flags.contains(NativeFlagsV1::ASYNC_COMPLETION));
        assert_eq!(entry.returns[0].kind, NativeSlotKindV1::EntityIssuanceU64);
        assert!(entry.flags.contains(NativeFlagsV1::FIXTURE_SCHEMA));
        assert!(!entry.flags.contains(NativeFlagsV1::SYNTHETIC_ONLY));
        assert!(!entry.production_enabled());
    }
    for id in [8, 9] {
        assert!(
            native_catalog_entry_v1(id)
                .unwrap()
                .title_candidate
                .is_none()
        );
    }
}

#[test]
fn native_catalog_scopes_fixture_mutation_and_title_admission_requirements() {
    for id in 1..=9 {
        let entry = native_catalog_entry_v1(id).unwrap();
        assert_provenance_complete(entry.provenance);
        assert!(entry.flags.contains(NativeFlagsV1::REQUIRES_BUILD_SESSION));
        assert_eq!(entry.flags.contains(NativeFlagsV1::READ_ONLY), id == 2);
        assert_eq!(entry.flags.contains(NativeFlagsV1::MUTATING), id != 2);
        assert!(!entry.flags.contains(NativeFlagsV1::REQUIRES_TITLE_CONTEXT));
        assert!(!entry.flags.contains(NativeFlagsV1::REQUIRES_VM_THREAD));
        if id <= 7 {
            let title_flags = entry.title_flags.unwrap();
            assert!(title_flags.contains(NativeFlagsV1::REQUIRES_BUILD_SESSION));
            assert!(title_flags.contains(NativeFlagsV1::REQUIRES_TITLE_CONTEXT));
            assert!(title_flags.contains(NativeFlagsV1::REQUIRES_VM_THREAD));
            // A correlated name/count does not qualify its title-side behavior.
            assert!(!title_flags.contains(NativeFlagsV1::READ_ONLY));
            assert!(!title_flags.contains(NativeFlagsV1::MUTATING));
        } else {
            assert!(entry.title_flags.is_none());
        }
    }
    for row in &GTA6_1_0_2_1_READONLY_CANDIDATES_V1 {
        assert_provenance_complete(row.provenance);
        assert!(row.flags.contains(NativeFlagsV1::READ_ONLY_MAIN_PATH));
        assert!(!row.flags.contains(NativeFlagsV1::READ_ONLY));
        assert!(row.flags.contains(NativeFlagsV1::REQUIRES_BUILD_SESSION));
        assert!(row.flags.contains(NativeFlagsV1::REQUIRES_TITLE_CONTEXT));
        assert!(row.flags.contains(NativeFlagsV1::REQUIRES_VM_THREAD));
        assert!(!row.flags.contains(NativeFlagsV1::FIXTURE_SCHEMA));
        assert!(!row.flags.contains(NativeFlagsV1::SYNTHETIC_ONLY));
    }
}

#[test]
fn retained_registry_declares_6800_unique_native_offsets() {
    let (declared, rows) = retained_registry_rows();
    assert_eq!(declared, 6800);
    assert_eq!(rows.len() as u32, declared);
    let mut seen = HashSet::new();
    for row in &rows {
        assert_eq!(row.min_args, row.max_args);
        assert_eq!(row.min_returns, row.max_returns);
        assert!(seen.insert(row.rva));
    }
    assert_eq!(seen.len(), 6800);
}

#[test]
fn retained_registry_signatures_match_readers_and_title_candidates() {
    let (_declared, rows) = retained_registry_rows();
    for reader in &GTA6_1_0_2_1_READONLY_CANDIDATES_V1 {
        let registry = retained_registry_row_for_offset(&rows, reader.candidate_offset);
        assert_eq!(registry.min_args, reader.argument_count);
        assert_eq!(registry.max_args, reader.argument_count);
        assert_eq!(registry.min_returns, reader.return_count);
        assert_eq!(registry.max_returns, reader.return_count);
        assert!(!reader.production_enabled());
    }
    let mut title_candidates = 0usize;
    for entry in &NATIVE_CATALOG_V1 {
        if let Some(candidate) = entry.title_candidate {
            title_candidates += 1;
            assert!(!candidate.production_enabled);
            let registry = retained_registry_row_for_offset(&rows, candidate.candidate_offset);
            assert_eq!(registry.min_args, candidate.argument_count);
            assert_eq!(registry.max_args, candidate.argument_count);
            assert_eq!(registry.min_returns, candidate.return_count);
            assert_eq!(registry.max_returns, candidate.return_count);
        }
    }
    assert_eq!(title_candidates, 7);
}
