#![cfg(feature = "t2")]

//! Offline fake-wrapper evidence only. No title, native hook or OS TLS reads.

use sentinel_title_tick::t2::{
    T2Budget, T2CallOutcome, T2Error, T2FakeConfig, T2FakeProbeFault, T2FakeProbePlan, T2FakeTid,
    T2FakeTls, T2FakeTlsBlock, T2FakeWrapper, T2Observation, T2StopReason, T2UninstallOutcome,
    T2WrapperInputs, replace_t2_fake_tls, t2_fake_tls_snapshot,
};
use sentinel_title_tick::{
    SUPPORTED_TITLE_ENTRY_BYTES, SUPPORTED_TITLE_SHA256, SyntheticClock, TitleSha256,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[path = "support/tls_teardown.rs"]
mod tls_teardown;
#[path = "support/verifier.rs"]
mod verifier;

const WAIT: Duration = Duration::from_secs(5);
const BASE: u64 = 0x7FF6_0000_0000;
const INPUTS: T2WrapperInputs = T2WrapperInputs {
    entry_rax: u64::MAX,
    rcx: 0x101,
    rdx: 0x202,
    r8: 0x303,
    r9: 0x404,
    stack_28: 0x505,
    stack_30_low: u32::MAX,
};

fn config() -> T2FakeConfig {
    T2FakeConfig {
        enabled: true,
        session_id: "offline_t2".into(),
        original_sha256: SUPPORTED_TITLE_SHA256,
        mapped_original_sha256: SUPPORTED_TITLE_SHA256,
        expected_loaded_base: BASE,
        actual_loaded_base: BASE,
        mapped_site_bytes: SUPPORTED_TITLE_ENTRY_BYTES.to_vec(),
        saved_title_tls_index: Some(7),
        budget: T2Budget::default(),
    }
}

fn tls() -> T2FakeTls {
    T2FakeTls {
        host_sentinel: 0xCAFE,
        slots: BTreeMap::from([
            (
                0,
                T2FakeTlsBlock {
                    address: 0x1000,
                    plus_1470: 10,
                    plus_1478: 11,
                },
            ),
            (
                7,
                T2FakeTlsBlock {
                    address: 0x7000,
                    plus_1470: 70,
                    plus_1478: 71,
                },
            ),
            (
                9,
                T2FakeTlsBlock {
                    address: 0x9000,
                    plus_1470: 90,
                    plus_1478: 91,
                },
            ),
        ]),
    }
}

fn setup(config: T2FakeConfig) -> (T2FakeWrapper, SyntheticClock) {
    let _previous = replace_t2_fake_tls(tls());
    let clock = SyntheticClock::default();
    let wrapper = T2FakeWrapper::with_clock(config, clock.clone()).expect("valid fixture");
    wrapper.install().unwrap();
    (wrapper, clock)
}

fn tid(value: u32) -> T2FakeTid {
    T2FakeTid::new(value).unwrap()
}

fn call(wrapper: &T2FakeWrapper, value: u64) -> T2CallOutcome {
    call_tid(wrapper, 17, T2FakeProbePlan::default(), value)
}

fn call_tid(
    wrapper: &T2FakeWrapper,
    thread: u32,
    probes: T2FakeProbePlan,
    value: u64,
) -> T2CallOutcome {
    let count = Cell::new(0);
    let outcome = wrapper.call(tid(thread), INPUTS, probes, |received| {
        count.set(count.get() + 1);
        assert_eq!(received, INPUTS);
        value
    });
    assert_eq!(
        count.get(),
        1,
        "original must run exactly once on every path"
    );
    assert_eq!(outcome.return_value, value);
    outcome
}

fn rows(wrapper: &T2FakeWrapper) -> Vec<String> {
    let records: Vec<String> = wrapper.export_ndjson().lines().map(str::to_owned).collect();
    for row in &records {
        assert_exact_row_keys(row);
    }
    records
}

// All producer fields are scalar tokens with no escaped delimiter characters.
// The parser below is deliberately stricter than a substring search: it scans
// the flat JSON object token by token, rejects duplicate keys, and returns
// only top-level fields. Exact allowed key sets mirror the fake schema in
// tools/title-tick/Verify-TitleTickLog.ps1 ($fakeHeaderFields and following).
const HEADER_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "schema",
    "tid_provenance",
    "original_sha256",
    "mapped_original_sha256",
    "preferred_base",
    "loaded_base",
    "target_rva",
    "target_loaded_va",
    "title_tls_index",
    "title_tls_index_provenance",
    "tls_block_selection",
    "mapped_entry_prefix",
    "native_hook_installed",
    "capacity_records",
    "capacity_bytes",
    "t2_status",
];
const ENTRY_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "phase",
    "original_sha256",
    "mapped_original_sha256",
    "preferred_base",
    "loaded_base",
    "target_rva",
    "target_loaded_va",
    "title_tls_index",
    "title_tls_index_provenance",
    "tls_block_selection",
    "tid",
    "tid_provenance",
    "per_tid_seq",
    "activation_id",
    "nesting",
    "tls_block_addr",
    "tls_plus_1470",
    "tls_plus_1478",
    "logger_tls_1478_before_hook",
    "logger_tls_1478_after_restore",
    "instrumentation_restoration_claimed",
    "instrumentation_restoration_scope",
    "register_rax",
    "register_rcx",
    "register_rdx",
    "register_r8",
    "register_r9",
    "stack_28",
    "stack_30_low",
];
const RETURN_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "phase",
    "original_sha256",
    "mapped_original_sha256",
    "preferred_base",
    "loaded_base",
    "target_rva",
    "target_loaded_va",
    "title_tls_index",
    "title_tls_index_provenance",
    "tls_block_selection",
    "tid",
    "tid_provenance",
    "per_tid_seq",
    "activation_id",
    "nesting",
    "tls_block_addr",
    "tls_plus_1470",
    "tls_plus_1478",
    "logger_tls_1478_before_hook",
    "logger_tls_1478_after_restore",
    "instrumentation_restoration_claimed",
    "instrumentation_restoration_scope",
    "register_rax",
    "return_value",
];
const ADMISSION_CLOSE_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "reason",
    "source_active",
    "observation_active",
    "max_nesting",
];
const INCOMPLETE_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "activation_id",
    "reason",
    "return_recorded",
];
const SOURCE_DISARM_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "source_kind",
    "source_active",
    "active_pairs_at_disarm",
];
const FOOTER_KEYS: &[&str] = &[
    "kind",
    "seq",
    "session_id",
    "admission_generation",
    "evidence_kind",
    "total_records",
    "entry_count",
    "return_count",
    "active_at_stop",
    "source_active",
    "max_nesting",
    "retained",
    "source_disarmed",
    "terminal_state",
    "stop_reason",
    "failure_reason",
    "trace_complete",
    "t2_status",
];

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\r' | b'\n') {
        *pos += 1;
    }
}

fn scan_hex4(row: &str, bytes: &[u8], pos: &mut usize) -> u32 {
    assert!(
        *pos <= bytes.len() && bytes.len() - *pos >= 4,
        "short \\u escape in JSON string in row {row}"
    );
    let mut value = 0u32;
    for _ in 0..4 {
        let digit = match bytes[*pos] {
            byte @ b'0'..=b'9' => u32::from(byte - b'0'),
            byte @ b'a'..=b'f' => u32::from(byte - b'a') + 10,
            byte @ b'A'..=b'F' => u32::from(byte - b'A') + 10,
            byte => panic!("invalid \\u escape byte {byte:?} in JSON string in row {row}"),
        };
        value = value * 16 + digit;
        *pos += 1;
    }
    value
}

fn scan_json_string<'a>(row: &'a str, bytes: &[u8], pos: &mut usize, is_key: bool) -> &'a str {
    assert!(
        *pos < bytes.len() && bytes[*pos] == b'"',
        "expected JSON string in row {row}"
    );
    *pos += 1;
    let start = *pos;
    loop {
        assert!(*pos < bytes.len(), "unterminated JSON string in row {row}");
        match bytes[*pos] {
            b'"' => {
                let text = &row[start..*pos];
                *pos += 1;
                return text;
            }
            b'\\' => {
                // Keys are canonical unescaped producer spellings only: any
                // escape in a key is rejected, even a JSON-valid one, so the
                // raw key slice used for duplicate detection stays sound.
                assert!(
                    !is_key,
                    "escaped JSON keys are not canonical producer keys in row {row}"
                );
                *pos += 1;
                assert!(
                    *pos < bytes.len(),
                    "unterminated escape in JSON string in row {row}"
                );
                match bytes[*pos] {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => *pos += 1,
                    b'u' => {
                        *pos += 1;
                        let unit = scan_hex4(row, bytes, pos);
                        if (0xD800..=0xDBFF).contains(&unit) {
                            assert!(
                                *pos + 1 < bytes.len()
                                    && bytes[*pos] == b'\\'
                                    && bytes[*pos + 1] == b'u',
                                "unpaired high surrogate \\u escape in JSON string in row {row}"
                            );
                            *pos += 2;
                            let low = scan_hex4(row, bytes, pos);
                            assert!(
                                (0xDC00..=0xDFFF).contains(&low),
                                "high surrogate not followed by a low surrogate in row {row}"
                            );
                        } else {
                            assert!(
                                !(0xDC00..=0xDFFF).contains(&unit),
                                "lone low surrogate \\u escape in JSON string in row {row}"
                            );
                        }
                    }
                    byte => {
                        panic!("invalid JSON escape byte {byte:?} in JSON string in row {row}")
                    }
                }
            }
            byte @ 0x00..=0x1F => {
                panic!("unescaped control byte {byte:?} in JSON string in row {row}")
            }
            _ => *pos += 1,
        }
    }
}

fn is_valid_json_number(token: &str) -> bool {
    let bytes = token.as_bytes();
    let mut pos = 0usize;
    if pos < bytes.len() && bytes[pos] == b'-' {
        pos += 1;
    }
    if pos >= bytes.len() {
        return false;
    }
    if bytes[pos] == b'0' {
        pos += 1;
    } else if bytes[pos].is_ascii_digit() {
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
    } else {
        return false;
    }
    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        if pos >= bytes.len() || !bytes[pos].is_ascii_digit() {
            return false;
        }
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
    }
    if pos < bytes.len() && matches!(bytes[pos], b'e' | b'E') {
        pos += 1;
        if pos < bytes.len() && matches!(bytes[pos], b'+' | b'-') {
            pos += 1;
        }
        if pos >= bytes.len() || !bytes[pos].is_ascii_digit() {
            return false;
        }
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
    }
    pos == bytes.len()
}

fn assert_valid_bare_value(token: &str, row: &str) {
    if matches!(token, "true" | "false" | "null") {
        return;
    }
    assert!(
        is_valid_json_number(token),
        "invalid bare JSON value {token:?} in row {row}"
    );
    // Grammar first, then finiteness: an exponent with arbitrarily many
    // digits is grammar-valid here (never parsed as an integer), and the
    // f64 parse saturates huge spellings to a non-finite value or fails, so
    // either path rejects; underflow to finite zero (1e-999) is accepted.
    let value = token
        .parse::<f64>()
        .unwrap_or_else(|_| panic!("unparseable JSON number {token:?} in row {row}"));
    assert!(
        value.is_finite(),
        "non-finite JSON number {token:?} in row {row}"
    );
}

/// Parses one flat scalar JSON object. String values are returned unquoted
/// with their escape spellings intact (validated in place, never decoded;
/// an empty string is a valid value); bare values must be exactly
/// `true`/`false`/`null` or a JSON number that parses to a finite f64, and
/// are returned as their raw token. Keys must be canonical unescaped
/// spellings. Duplicate keys, nested values, trailing data, unterminated
/// strings and missing separators all panic, so a substring collision inside
/// a value can never masquerade as a field.
fn json_object(row: &str) -> Vec<(&str, &str)> {
    let bytes = row.as_bytes();
    let mut pos = 0usize;
    let mut seen = BTreeSet::new();
    let mut fields = Vec::new();
    skip_ws(bytes, &mut pos);
    assert!(
        pos < bytes.len() && bytes[pos] == b'{',
        "row must be a JSON object: {row}"
    );
    pos += 1;
    skip_ws(bytes, &mut pos);
    if pos < bytes.len() && bytes[pos] == b'}' {
        pos += 1;
    } else {
        loop {
            skip_ws(bytes, &mut pos);
            let key = scan_json_string(row, bytes, &mut pos, true);
            assert!(seen.insert(key), "duplicate JSON key {key:?} in row {row}");
            skip_ws(bytes, &mut pos);
            assert!(
                pos < bytes.len() && bytes[pos] == b':',
                "expected ':' after JSON key in row {row}"
            );
            pos += 1;
            skip_ws(bytes, &mut pos);
            assert!(pos < bytes.len(), "missing JSON value in row {row}");
            let value = if bytes[pos] == b'"' {
                // Quoted strings may be empty; the non-empty requirement
                // below applies only to bare tokens.
                scan_json_string(row, bytes, &mut pos, false)
            } else {
                assert!(
                    !matches!(bytes[pos], b'{' | b'['),
                    "nested JSON values are not allowed in flat object row {row}"
                );
                let start = pos;
                while pos < bytes.len()
                    && !matches!(bytes[pos], b',' | b'}' | b' ' | b'\t' | b'\r' | b'\n')
                {
                    pos += 1;
                }
                let token = &row[start..pos];
                assert!(!token.is_empty(), "empty JSON value in row {row}");
                assert_valid_bare_value(token, row);
                token
            };
            fields.push((key, value));
            skip_ws(bytes, &mut pos);
            assert!(pos < bytes.len(), "unterminated JSON object row {row}");
            if bytes[pos] == b',' {
                pos += 1;
            } else if bytes[pos] == b'}' {
                pos += 1;
                break;
            } else {
                panic!("expected ',' or closing brace in JSON object row {row}");
            }
        }
    }
    skip_ws(bytes, &mut pos);
    assert_eq!(
        pos,
        bytes.len(),
        "trailing data after JSON object row {row}"
    );
    fields
}

fn field<'a>(row: &'a str, key: &str) -> &'a str {
    for (name, value) in json_object(row) {
        if name == key {
            return value;
        }
    }
    panic!("field {key} not present in row {row}");
}

fn assert_exact_keys(row: &str, expected: &[&str]) {
    let actual: BTreeSet<&str> = json_object(row).into_iter().map(|(name, _)| name).collect();
    let allowed: BTreeSet<&str> = expected.iter().copied().collect();
    assert_eq!(actual, allowed, "exact JSON key set mismatch for row {row}");
}

fn assert_exact_row_keys(row: &str) {
    match field(row, "kind") {
        "header" => assert_exact_keys(row, HEADER_KEYS),
        "entry" => assert_exact_keys(row, ENTRY_KEYS),
        "return" => assert_exact_keys(row, RETURN_KEYS),
        "admission_close" => assert_exact_keys(row, ADMISSION_CLOSE_KEYS),
        "incomplete_activation" => assert_exact_keys(row, INCOMPLETE_KEYS),
        "source_disarm" => assert_exact_keys(row, SOURCE_DISARM_KEYS),
        "footer" => assert_exact_keys(row, FOOTER_KEYS),
        other => panic!("unknown row kind {other:?} in row {row}"),
    }
}

fn kind_count(wrapper: &T2FakeWrapper, name: &str) -> usize {
    rows(wrapper)
        .iter()
        .filter(|row| field(row, "kind") == name)
        .count()
}

fn assert_admission_close(
    wrapper: &T2FakeWrapper,
    reason: &str,
    source_active: &str,
    observation_active: &str,
    max_nesting: &str,
) {
    assert_eq!(kind_count(wrapper, "admission_close"), 1);
    let close = kind(wrapper, "admission_close");
    assert_eq!(field(&close, "reason"), reason);
    assert_eq!(field(&close, "source_active"), source_active);
    assert_eq!(field(&close, "observation_active"), observation_active);
    assert_eq!(field(&close, "max_nesting"), max_nesting);
}

fn assert_incomplete(wrapper: &T2FakeWrapper, activation_id: &str, reason: &str) {
    assert_eq!(kind_count(wrapper, "incomplete_activation"), 1);
    let incomplete = kind(wrapper, "incomplete_activation");
    assert_eq!(field(&incomplete, "activation_id"), activation_id);
    assert_eq!(field(&incomplete, "reason"), reason);
    assert_eq!(field(&incomplete, "return_recorded"), "false");
}

fn assert_footer(
    wrapper: &T2FakeWrapper,
    stop_reason: &str,
    failure_reason: &str,
    terminal_state: &str,
    retained: &str,
    counts: [&str; 3],
) {
    assert_eq!(kind_count(wrapper, "footer"), 1);
    let footer = kind(wrapper, "footer");
    assert_eq!(field(&footer, "stop_reason"), stop_reason);
    assert_eq!(field(&footer, "failure_reason"), failure_reason);
    assert_eq!(field(&footer, "terminal_state"), terminal_state);
    assert_eq!(field(&footer, "retained"), retained);
    for (key, expected) in ["active_at_stop", "entry_count", "return_count"]
        .into_iter()
        .zip(counts)
    {
        assert_eq!(field(&footer, key), expected, "footer field {key}");
    }
    assert_eq!(field(&footer, "trace_complete"), "false");
    assert_eq!(field(&footer, "source_disarmed"), "true");
    assert_eq!(field(&footer, "source_active"), "0");
    assert_eq!(field(&footer, "t2_status"), "NOT_RUN_UNPROVEN");
    assert_eq!(
        field(&footer, "total_records").parse::<usize>().unwrap(),
        rows(wrapper).len()
    );
}

fn hex(row: &str, key: &str) -> u64 {
    u64::from_str_radix(field(row, key).strip_prefix("0x").unwrap(), 16).unwrap()
}

fn kind(wrapper: &T2FakeWrapper, name: &str) -> String {
    rows(wrapper)
        .into_iter()
        .find(|row| field(row, "kind") == name)
        .unwrap()
}

fn assert_bounds(wrapper: &T2FakeWrapper, max_records: usize, max_bytes: usize) {
    let log = wrapper.export_ndjson();
    let records = rows(wrapper);
    assert!(log.len() <= max_bytes);
    assert!(records.len() <= max_records);
    assert_eq!(wrapper.snapshot().log_bytes, log.len());
    assert_eq!(wrapper.snapshot().record_count, records.len());
    for (index, row) in records.iter().enumerate() {
        assert!(row.len() < 2048, "each reservation includes a newline");
        assert_eq!(field(row, "seq").parse::<usize>().unwrap(), index + 1);
        assert_eq!(field(row, "evidence_kind"), "synthetic_fake_wrapper");
    }
}

fn assert_retained(wrapper: &T2FakeWrapper, active: usize, observations: usize, permanent: bool) {
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Retained {
            source_active: active,
            observation_active: observations,
            permanent,
        }
    );
    assert!(wrapper.snapshot().resident_root_retained);
    assert!(!wrapper.snapshot().released);
}

#[test]
fn accepted_exact_identity_logs_relocated_base_and_checked_prefix() {
    let (wrapper, _) = setup(config());
    let header = kind(&wrapper, "header");
    assert_eq!(field(&header, "schema"), "sentinel-title-tick-t2-fake/1");
    assert_eq!(
        field(&header, "original_sha256"),
        SUPPORTED_TITLE_SHA256.to_hex()
    );
    assert_eq!(
        field(&header, "mapped_original_sha256"),
        SUPPORTED_TITLE_SHA256.to_hex()
    );
    assert_eq!(hex(&header, "preferred_base"), 0x1_4000_0000);
    assert_eq!(hex(&header, "loaded_base"), BASE);
    assert_eq!(hex(&header, "target_loaded_va"), BASE + 0x03DE_1F10);
    assert_eq!(
        field(&header, "mapped_entry_prefix"),
        "415741564154565755534883ec30"
    );
    assert_eq!(field(&header, "native_hook_installed"), "false");
    assert_eq!(field(&header, "t2_status"), "NOT_RUN_UNPROVEN");
    // The strict object parser (not a substring search) must reject duplicate
    // keys, unknown fields, missing fields and unknown row kinds.
    let duplicate_row = "{\"kind\":\"entry\",\"kind\":\"return\"}";
    assert!(
        catch_unwind(AssertUnwindSafe(|| field(duplicate_row, "kind"))).is_err(),
        "duplicate JSON keys must be rejected"
    );
    let extra_key_row = format!("{},\"unexpected\":1}}", header.strip_suffix('}').unwrap());
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            assert_exact_keys(&extra_key_row, HEADER_KEYS)
        }))
        .is_err(),
        "unknown JSON keys must be rejected by the exact header key set"
    );
    let missing_key_row = "{\"kind\":\"header\"}";
    assert!(
        catch_unwind(AssertUnwindSafe(|| assert_exact_keys(
            missing_key_row,
            HEADER_KEYS
        )))
        .is_err(),
        "missing JSON keys must be rejected by the exact header key set"
    );
    let unknown_kind_row = "{\"kind\":\"bogus\"}";
    assert!(
        catch_unwind(AssertUnwindSafe(|| assert_exact_row_keys(unknown_kind_row))).is_err(),
        "unknown row kinds must be rejected"
    );
    // Strict flat-scalar JSON validation for the hand parser above
    // (json_object/scan_json_string): only canonical producer spellings are
    // accepted. String escapes are validated in place and never decoded, so
    // the borrowed &str API keeps returning the raw spelling; keys are
    // canonical unescaped spellings only (any key escape is rejected, even a
    // JSON-valid one, keeping raw-slice duplicate detection sound); bare
    // values must be exactly true/false/null or a JSON number that parses to
    // a finite f64 (underflow such as 1e-999 is finite 0, overflow such as
    // 1e999 is not); nested objects/arrays are rejected. Literal note: the
    // ordinary strings with \t/\n/\u{1} below put the actual control byte in
    // the row, while raw strings put the literal JSON escape in the row.
    let rejected_rows: &[&str] = &[
        // Unescaped controls U+0000..=U+001F inside strings.
        "{\"v\":\"a\tb\"}",
        "{\"v\":\"a\nb\"}",
        "{\"v\":\"a\rb\"}",
        "{\"v\":\"a\u{1}b\"}",
        "{\"v\":\"a\u{1f}b\"}",
        "{\"v\":\"a\u{0}b\"}",
        // Invalid, short, and non-hex escapes.
        r#"{"v":"\x"}"#,
        r#"{"v":"\a"}"#,
        r#"{"v":"\v"}"#,
        r#"{"v":"\0"}"#,
        r#"{"v":"\'"}"#,
        r#"{"v":"\ "}"#,
        r#"{"v":"\e"}"#,
        r#"{"v":"\u12"}"#,
        r#"{"v":"\u123"}"#,
        r#"{"v":"\u"}"#,
        r#"{"v":"\u12G4"}"#,
        r#"{"v":"\uXYZW"}"#,
        r#"{"v":"\uD83D\uDE0G"}"#,
        // Lone or mismatched surrogates.
        r#"{"v":"\uD800"}"#,
        r#"{"v":"\uDBFF"}"#,
        r#"{"v":"\uDC00"}"#,
        r#"{"v":"\uDFFF"}"#,
        r#"{"v":"\uD800\u0041"}"#,
        r#"{"v":"\uD800\uD800"}"#,
        r#"{"v":"\uD800abc"}"#,
        r#"{"v":"\uD800\n"}"#,
        r#"{"v":"\uDE00abc"}"#,
        // Escaped keys: canonical producer keys are unescaped only.
        r#"{"\u006bey":1}"#,
        r#"{"ke\"y":1}"#,
        r#"{"ke\\y":1}"#,
        r#"{"ke\ny":1}"#,
        r#"{"kind":1,"\u006bind":2}"#,
        // Bare tokens that are not true/false/null or a JSON number.
        "{\"v\":NaN}",
        "{\"v\":Infinity}",
        "{\"v\":-Infinity}",
        "{\"v\":nan}",
        "{\"v\":inf}",
        "{\"v\":undefined}",
        "{\"v\":none}",
        "{\"v\":abc}",
        "{\"v\":hello}",
        "{\"v\":yes}",
        "{\"v\":True}",
        "{\"v\":FALSE}",
        "{\"v\":Null}",
        "{\"v\":tru}",
        "{\"v\":fals}",
        "{\"v\":nul}",
        "{\"v\":truth}",
        "{\"v\":truex}",
        "{\"v\":falsey}",
        "{\"v\":nullx}",
        "{\"v\":e5}",
        // Malformed numbers.
        "{\"v\":+1}",
        "{\"v\":+0}",
        "{\"v\":01}",
        "{\"v\":-01}",
        "{\"v\":00}",
        "{\"v\":01.0}",
        "{\"v\":1.}",
        "{\"v\":1.e5}",
        "{\"v\":.5}",
        "{\"v\":-.5}",
        "{\"v\":-.}",
        "{\"v\":.}",
        "{\"v\":-}",
        "{\"v\":1e}",
        "{\"v\":1e+}",
        "{\"v\":1e-}",
        "{\"v\":1E}",
        "{\"v\":2.5e+}",
        "{\"v\":1a}",
        "{\"v\":123abc}",
        "{\"v\":true1}",
        "{\"v\":0x10}",
        "{\"v\":1_000}",
        "{\"v\":--1}",
        "{\"v\":1..2}",
        "{\"v\":1.2.3}",
        // Grammatically valid numbers that overflow f64 to non-finite.
        "{\"v\":1e999}",
        "{\"v\":-1e999}",
        "{\"v\":1e309}",
        "{\"v\":1.8e308}",
        "{\"v\":1E999}",
        "{\"v\":1e999999999999999999999999}",
        "{\"v\":123e99999999999999999999}",
        // Nested values: flat scalar object only.
        "{\"v\":{}}",
        "{\"v\":{\"a\":1}}",
        "{\"v\":[]}",
        "{\"v\":[1,2]}",
        "{\"v\":[[1]]}",
        // Single-quoted string is not a JSON string.
        "{\"v\":'x'}",
        // Missing values, separators, terminators, and trailing data.
        "{\"v\":}",
        "{\"v\":1,}",
        "{\"v\":1 \"w\":2}",
        "{\"v\":1 2}",
        "{\"v\":1",
        "{\"v\":1}garbage",
        "{\"v\":1}x",
        "{\"v\":\"x\"} {\"v\":2}",
        r#"{"v":"unterminated}"#,
    ];
    for &row in rejected_rows {
        assert!(
            catch_unwind(AssertUnwindSafe(|| json_object(row))).is_err(),
            "invalid flat JSON must be rejected: {row:?}"
        );
    }
    // Positive boundaries and spellings. Expected values are the raw
    // borrowed slices: string escapes stay spelled out, never decoded.
    let accepted_rows: &[(&str, &str, &str)] = &[
        (r#"{"v":true}"#, "v", "true"),
        (r#"{"v":false}"#, "v", "false"),
        (r#"{"v":null}"#, "v", "null"),
        (r#"{"key":1}"#, "key", "1"),
        ("{\"v\":0}", "v", "0"),
        ("{\"v\":-0}", "v", "-0"),
        ("{\"v\":0.0}", "v", "0.0"),
        ("{\"v\":-0.0}", "v", "-0.0"),
        ("{\"v\":0e0}", "v", "0e0"),
        ("{\"v\":123}", "v", "123"),
        ("{\"v\":-9223372036854775808}", "v", "-9223372036854775808"),
        (
            "{\"v\":123456789012345678901234567890}",
            "v",
            "123456789012345678901234567890",
        ),
        ("{\"v\":0.5}", "v", "0.5"),
        ("{\"v\":-0.5}", "v", "-0.5"),
        ("{\"v\":10.25}", "v", "10.25"),
        ("{\"v\":1e2}", "v", "1e2"),
        ("{\"v\":1E2}", "v", "1E2"),
        ("{\"v\":1e+2}", "v", "1e+2"),
        ("{\"v\":1e-2}", "v", "1e-2"),
        ("{\"v\":1.5E-10}", "v", "1.5E-10"),
        ("{\"v\":1E007}", "v", "1E007"),
        ("{\"v\":6.02e23}", "v", "6.02e23"),
        ("{\"v\":1e308}", "v", "1e308"),
        // f64::MAX spelled out, and its negation.
        (
            "{\"v\":1.7976931348623157e308}",
            "v",
            "1.7976931348623157e308",
        ),
        (
            "{\"v\":-1.7976931348623157e308}",
            "v",
            "-1.7976931348623157e308",
        ),
        // Smallest positive normal.
        (
            "{\"v\":2.2250738585072014e-308}",
            "v",
            "2.2250738585072014e-308",
        ),
        // Smallest positive subnormal, both spellings.
        ("{\"v\":5e-324}", "v", "5e-324"),
        (
            "{\"v\":4.9406564584124654e-324}",
            "v",
            "4.9406564584124654e-324",
        ),
        // Underflow to finite zero is still a finite JSON number.
        ("{\"v\":1e-999}", "v", "1e-999"),
        ("{\"v\":-1e-999}", "v", "-1e-999"),
        // Strings: empty, plain, raw space (0x20 boundary).
        ("{\"v\":\"\"}", "v", ""),
        ("{\"v\":\"plain\"}", "v", "plain"),
        ("{\"v\":\"a b\"}", "v", "a b"),
        // Every simple escape, exactly as spelled in the row.
        (r#"{"v":"\"\\\/\b\f\n\r\t"}"#, "v", r#"\"\\\/\b\f\n\r\t"#),
        // \u escapes: BMP, escaped controls/space, both hex cases.
        (r#"{"v":"\u0041"}"#, "v", r#"\u0041"#),
        (r#"{"v":"\u00E9\u00e9"}"#, "v", r#"\u00E9\u00e9"#),
        (
            r#"{"v":"\u0000\u001F\u0020"}"#,
            "v",
            r#"\u0000\u001F\u0020"#,
        ),
        // BMP either side of the surrogate range is not a surrogate.
        (r#"{"v":"\uD7FF\uE000"}"#, "v", r#"\uD7FF\uE000"#),
        // Correctly paired surrogates: range corners and astral planes.
        (r#"{"v":"\uD800\uDC00"}"#, "v", r#"\uD800\uDC00"#),
        (r#"{"v":"\uDBFF\uDFFF"}"#, "v", r#"\uDBFF\uDFFF"#),
        (r#"{"v":"\uD83D\uDE00"}"#, "v", r#"\uD83D\uDE00"#),
        (r#"{"v":"\ud83d\ude00"}"#, "v", r#"\ud83d\ude00"#),
        // Raw non-ASCII UTF-8 and raw DEL (0x7F, not a JSON control) pass.
        (
            "{\"v\":\"caf\u{e9} \u{1f600}\"}",
            "v",
            "caf\u{e9} \u{1f600}",
        ),
        ("{\"v\":\"a\u{7f}b\"}", "v", "a\u{7f}b"),
        // Whitespace between tokens (never inside a string) is allowed.
        ("  { \"v\" : 1 }  ", "v", "1"),
        ("{\"v\"\t:\n1\r\n}", "v", "1"),
    ];
    for &(row, key, expected) in accepted_rows {
        assert_eq!(
            field(row, key),
            expected,
            "valid flat JSON must be accepted: {row:?}"
        );
    }
    assert!(wrapper.snapshot().resident_root_retained);
    assert_eq!(wrapper.install(), Err(T2Error::AlreadyInstalled));
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert!(!wrapper.snapshot().resident_root_retained);
    assert_eq!(rows(&wrapper).len(), 4); // header, close, fence, footer
    assert_admission_close(&wrapper, "stop_requested", "0", "0", "0");
    assert_eq!(kind_count(&wrapper, "source_disarm"), 1);
    assert_eq!(kind_count(&wrapper, "entry"), 0);
    assert_eq!(kind_count(&wrapper, "return"), 0);
    assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
    assert_footer(
        &wrapper,
        "stop_requested",
        "none",
        "fenced_drained",
        "false",
        ["0", "0", "0"],
    );
    assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "0");
}

#[test]
fn identity_and_budget_refusals_distinguish_each_gate() {
    type Edit = fn(&mut T2FakeConfig);
    let cases: &[(Edit, T2Error)] = &[
        (|c| c.enabled = false, T2Error::Disabled),
        (
            |c| c.original_sha256 = TitleSha256::from_bytes([0; 32]),
            T2Error::HashMismatch,
        ),
        (
            |c| c.mapped_original_sha256 = TitleSha256::from_bytes([0; 32]),
            T2Error::MappedHashMismatch,
        ),
        (|c| c.expected_loaded_base = 0, T2Error::MissingBase),
        (|c| c.actual_loaded_base = 0, T2Error::MissingBase),
        (|c| c.actual_loaded_base += 1, T2Error::BaseMismatch),
        (
            |c| {
                c.actual_loaded_base = u64::MAX;
                c.expected_loaded_base = u64::MAX;
            },
            T2Error::AddressOverflow,
        ),
        (
            |c| {
                c.mapped_site_bytes.pop();
            },
            T2Error::SiteBytesMismatch,
        ),
        (|c| c.mapped_site_bytes.push(0), T2Error::SiteBytesMismatch),
        (|c| c.mapped_site_bytes[0] ^= 1, T2Error::SiteBytesMismatch),
        (
            |c| c.saved_title_tls_index = None,
            T2Error::MissingSavedTlsIndex,
        ),
        (
            |c| c.saved_title_tls_index = Some(u32::MAX),
            T2Error::InvalidTlsIndex,
        ),
        (|c| c.session_id = "\"\n".into(), T2Error::InvalidSessionId),
        (|c| c.session_id = "a".repeat(65), T2Error::InvalidSessionId),
        (
            |c| c.budget.max_elapsed = Duration::ZERO,
            T2Error::InvalidBudget,
        ),
        (
            |c| c.budget.max_elapsed = Duration::from_secs(31),
            T2Error::InvalidBudget,
        ),
        (|c| c.budget.max_activations = 0, T2Error::InvalidBudget),
        (|c| c.budget.max_activations = 4097, T2Error::InvalidBudget),
        (|c| c.budget.max_records = 5, T2Error::InvalidBudget),
        (|c| c.budget.max_records = 10_001, T2Error::InvalidBudget),
        (
            |c| c.budget.max_log_bytes = 6 * 2048 - 1,
            T2Error::InvalidBudget,
        ),
        (|c| c.budget.max_tracked_threads = 0, T2Error::InvalidBudget),
        (
            |c| c.budget.max_tracked_threads = 1025,
            T2Error::InvalidBudget,
        ),
    ];
    for &(edit, expected) in cases {
        let mut candidate = config();
        edit(&mut candidate);
        assert_eq!(T2FakeWrapper::new(candidate).err(), Some(expected));
    }
}

#[test]
fn close_before_install_never_reopens_or_logs_an_activation() {
    let wrapper = T2FakeWrapper::new(config()).unwrap();
    wrapper.close();
    let closed = wrapper.export_ndjson();
    assert_eq!(wrapper.install(), Err(T2Error::Retired));
    assert!(!call(&wrapper, 1).source_entered);
    wrapper.close();
    assert_eq!(wrapper.export_ndjson(), closed);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::NotInstalled
    );
    wrapper.close();
    assert_eq!(wrapper.export_ndjson(), closed);
    assert_eq!(rows(&wrapper).len(), 2);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::AlreadyRemoved
    );
}

#[test]
fn never_installed_uninstall_emits_no_fence_or_footer() {
    let wrapper = T2FakeWrapper::new(config()).unwrap();
    let initial = wrapper.export_ndjson();
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::NotInstalled
    );
    wrapper.close();
    assert!(!call(&wrapper, 1).source_entered);
    assert_eq!(wrapper.install(), Err(T2Error::Retired));
    assert_eq!(wrapper.export_ndjson(), initial);
    assert!(!wrapper.snapshot().resident_root_retained);
}

#[test]
fn repeated_pairs_forward_every_carrier_and_preserve_return_bits() {
    let (wrapper, _) = setup(config());
    for (index, value) in [u64::MAX, 0, 0xABCD].into_iter().enumerate() {
        let outcome = call(&wrapper, value);
        assert_eq!(outcome.activation_id, Some(index as u64 + 1));
        assert_eq!(outcome.observation, T2Observation::Recorded);
        let records = rows(&wrapper);
        let entry = &records[1 + 2 * index];
        let returning = &records[2 + 2 * index];
        for (key, expected) in [
            ("register_rax", INPUTS.entry_rax),
            ("register_rcx", INPUTS.rcx),
            ("register_rdx", INPUTS.rdx),
            ("register_r8", INPUTS.r8),
            ("register_r9", INPUTS.r9),
            ("stack_28", INPUTS.stack_28),
            ("stack_30_low", u64::from(INPUTS.stack_30_low)),
        ] {
            assert_eq!(hex(entry, key), expected);
        }
        assert_eq!(field(entry, "phase"), "entry_before_original");
        assert_eq!(field(returning, "phase"), "return_after_original");
        assert_eq!(
            field(entry, "per_tid_seq").parse::<usize>().unwrap(),
            index * 2 + 1
        );
        assert_eq!(
            field(returning, "per_tid_seq").parse::<usize>().unwrap(),
            index * 2 + 2
        );
        assert_eq!(hex(returning, "register_rax"), value);
        assert_eq!(hex(returning, "return_value"), value);
        assert_eq!(field(entry, "tid_provenance"), "synthetic_fixture");
    }
    assert_bounds(&wrapper, 10_000, 64 * 1024 * 1024);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_eq!(rows(&wrapper).len(), 10);
    assert_eq!(kind_count(&wrapper, "entry"), 3);
    assert_eq!(kind_count(&wrapper, "return"), 3);
    assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
    assert_admission_close(&wrapper, "stop_requested", "0", "0", "1");
    assert_eq!(kind_count(&wrapper, "source_disarm"), 1);
    assert_footer(
        &wrapper,
        "stop_requested",
        "none",
        "fenced_drained",
        "false",
        ["0", "3", "3"],
    );
}

#[test]
fn saved_zero_and_nonzero_indices_observe_the_selected_block_only() {
    for index in [0, 7] {
        let mut cfg = config();
        cfg.saved_title_tls_index = Some(index);
        let (wrapper, _) = setup(cfg);
        call(&wrapper, 7);
        let entry = kind(&wrapper, "entry");
        let block = tls().slots[&index];
        assert_eq!(hex(&entry, "tls_block_addr"), block.address);
        assert_eq!(hex(&entry, "tls_plus_1470"), block.plus_1470);
        assert_eq!(hex(&entry, "tls_plus_1478"), block.plus_1478);
        assert_eq!(
            field(&entry, "tls_block_selection"),
            "saved_title_tls_index"
        );
        assert_eq!(t2_fake_tls_snapshot(), tls());
        assert_eq!(
            wrapper.uninstall(Duration::ZERO),
            T2UninstallOutcome::Removed
        );
    }
    let (wrapper, _) = setup(config());
    let mut missing = tls();
    missing.slots.remove(&7);
    let _previous = replace_t2_fake_tls(missing.clone());
    assert_eq!(
        call(&wrapper, 8).observation,
        T2Observation::Stopped(T2StopReason::SamplingFault)
    );
    assert_eq!(wrapper.snapshot().entry_count, 0);
    assert_eq!(wrapper.snapshot().return_count, 0);
    assert_eq!(
        wrapper.snapshot().stop_reason,
        Some(T2StopReason::SamplingFault)
    );
    assert!(!wrapper.snapshot().permanently_retained);
    assert_eq!(wrapper.snapshot().observation_active, 0);
    assert_eq!(kind_count(&wrapper, "entry"), 0);
    assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
    assert_admission_close(&wrapper, "sampling_fault", "1", "0", "1");
    assert_eq!(t2_fake_tls_snapshot(), missing);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_footer(
        &wrapper,
        "sampling_fault",
        "sampling_fault",
        "fenced_drained",
        "false",
        ["0", "0", "0"],
    );
}

#[test]
fn natural_original_tls_changes_survive_return_sampling() {
    // Natural plus-field changes inside the original (address stable) are
    // recorded on the return edge and never restored over.
    let (wrapper, _) = setup(config());
    let mut changed = tls();
    changed.host_sentinel = 1;
    changed.slots.get_mut(&7).unwrap().plus_1470 = 2;
    changed.slots.get_mut(&7).unwrap().plus_1478 = 3;
    changed.slots.get_mut(&9).unwrap().plus_1478 = 4;
    let original_runs = Cell::new(0);
    let result = wrapper.call(tid(17), INPUTS, T2FakeProbePlan::default(), |_| {
        original_runs.set(original_runs.get() + 1);
        let _previous = replace_t2_fake_tls(changed.clone());
        42
    });
    assert_eq!(original_runs.get(), 1);
    assert_eq!(result.return_value, 42);
    assert_eq!(result.activation_id, Some(1));
    assert!(result.source_entered);
    assert_eq!(result.observation, T2Observation::Recorded);
    assert_eq!(wrapper.snapshot().entry_count, 1);
    assert_eq!(wrapper.snapshot().return_count, 1);
    assert_eq!(wrapper.snapshot().stop_reason, None);
    assert!(!wrapper.snapshot().permanently_retained);
    assert_eq!(wrapper.snapshot().observation_active, 0);
    assert_eq!(kind_count(&wrapper, "admission_close"), 0);
    assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
    assert_eq!(t2_fake_tls_snapshot(), changed);
    let entry = kind(&wrapper, "entry");
    assert_eq!(hex(&entry, "tls_block_addr"), 0x7000);
    assert_eq!(hex(&entry, "tls_plus_1470"), 70);
    assert_eq!(hex(&entry, "tls_plus_1478"), 71);
    let returning = kind(&wrapper, "return");
    assert_eq!(hex(&returning, "tls_block_addr"), 0x7000);
    assert_eq!(hex(&returning, "tls_plus_1470"), 2);
    assert_eq!(hex(&returning, "tls_plus_1478"), 3);
    assert_eq!(hex(&returning, "logger_tls_1478_before_hook"), 3);
    assert_eq!(hex(&returning, "logger_tls_1478_after_restore"), 3);
    assert_eq!(
        field(&returning, "instrumentation_restoration_scope"),
        "synthetic_probe_only"
    );

    // The block address changes between calls on the same tracked thread:
    // the next entry is refused before admission (non-permanent, no
    // incomplete activation, changed TLS preserved verbatim).
    let mut changed_between = changed.clone();
    changed_between.host_sentinel = 5;
    changed_between.slots.get_mut(&7).unwrap().address = 0x7001;
    changed_between.slots.get_mut(&7).unwrap().plus_1470 = 20;
    changed_between.slots.get_mut(&7).unwrap().plus_1478 = 21;
    let _previous = replace_t2_fake_tls(changed_between.clone());
    let between = call(&wrapper, 43);
    assert!(between.source_entered);
    assert_eq!(between.activation_id, None);
    assert_eq!(between.nesting, 1);
    assert_eq!(
        between.observation,
        T2Observation::Stopped(T2StopReason::TlsBlockChanged)
    );
    assert_eq!(wrapper.snapshot().entry_count, 1);
    assert_eq!(wrapper.snapshot().return_count, 1);
    assert_eq!(
        wrapper.snapshot().stop_reason,
        Some(T2StopReason::TlsBlockChanged)
    );
    assert!(!wrapper.snapshot().permanently_retained);
    assert_eq!(wrapper.snapshot().observation_active, 0);
    assert_eq!(wrapper.snapshot().source_active, 0);
    assert_eq!(kind_count(&wrapper, "entry"), 1);
    assert_eq!(kind_count(&wrapper, "return"), 1);
    assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
    assert_admission_close(&wrapper, "tls_block_changed", "1", "0", "1");
    assert_eq!(t2_fake_tls_snapshot(), changed_between);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_footer(
        &wrapper,
        "tls_block_changed",
        "tls_block_changed",
        "fenced_drained",
        "false",
        ["0", "1", "1"],
    );
    assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "1");
    let _changed = replace_t2_fake_tls(tls());

    // The block address changes inside the original: no return is fabricated,
    // the admitted activation becomes incomplete, retention is permanent and
    // the naturally changed TLS (new address included) is preserved.
    let (wrapper, _) = setup(config());
    let mut changed_inside = tls();
    changed_inside.host_sentinel = 6;
    changed_inside.slots.get_mut(&7).unwrap().address = 0x7777;
    changed_inside.slots.get_mut(&7).unwrap().plus_1470 = 30;
    changed_inside.slots.get_mut(&7).unwrap().plus_1478 = 31;
    let original_runs = Cell::new(0);
    let result = wrapper.call(tid(17), INPUTS, T2FakeProbePlan::default(), |_| {
        original_runs.set(original_runs.get() + 1);
        let _previous = replace_t2_fake_tls(changed_inside.clone());
        42
    });
    assert_eq!(original_runs.get(), 1);
    assert_eq!(result.return_value, 42);
    assert_eq!(result.activation_id, Some(1));
    assert!(result.source_entered);
    assert_eq!(result.nesting, 1);
    assert_eq!(
        result.observation,
        T2Observation::Stopped(T2StopReason::TlsBlockChanged)
    );
    assert_eq!(wrapper.snapshot().entry_count, 1);
    assert_eq!(wrapper.snapshot().return_count, 0);
    assert_eq!(wrapper.snapshot().observation_active, 1);
    assert_eq!(wrapper.snapshot().source_active, 0);
    assert_eq!(
        wrapper.snapshot().stop_reason,
        Some(T2StopReason::TlsBlockChanged)
    );
    assert!(wrapper.snapshot().permanently_retained);
    assert_eq!(t2_fake_tls_snapshot(), changed_inside);
    assert_eq!(hex(&kind(&wrapper, "entry"), "tls_block_addr"), 0x7000);
    assert_eq!(hex(&kind(&wrapper, "entry"), "tls_plus_1478"), 71);
    assert_eq!(kind_count(&wrapper, "entry"), 1);
    assert_eq!(kind_count(&wrapper, "return"), 0);
    assert_incomplete(&wrapper, "1", "tls_block_changed");
    assert_admission_close(&wrapper, "tls_block_changed", "1", "1", "1");
    assert_retained(&wrapper, 0, 1, true);
    assert_footer(
        &wrapper,
        "tls_block_changed",
        "tls_block_changed",
        "retained_incomplete",
        "true",
        ["1", "1", "0"],
    );
    assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "1");
    let _changed = replace_t2_fake_tls(tls());
}

#[test]
fn nested_reentry_runs_both_originals_once_but_admits_only_outer() {
    let (wrapper, _) = setup(config());
    let outer_runs = Cell::new(0);
    let result = wrapper.call(tid(17), INPUTS, T2FakeProbePlan::default(), |_| {
        outer_runs.set(outer_runs.get() + 1);
        let inner = call(&wrapper, 20);
        assert_eq!(inner.nesting, 2);
        assert_eq!(inner.activation_id, None);
        assert_eq!(
            inner.observation,
            T2Observation::Stopped(T2StopReason::NestedEntry)
        );
        inner.return_value + 22
    });
    assert_eq!(outer_runs.get(), 1);
    assert_eq!(result.return_value, 42);
    assert_eq!(
        result.observation,
        T2Observation::Stopped(T2StopReason::NestedEntry)
    );
    assert_eq!(wrapper.snapshot().entry_count, 1);
    assert_eq!(wrapper.snapshot().return_count, 1);
    assert_eq!(wrapper.snapshot().max_nesting, 2);
    assert_eq!(
        wrapper.snapshot().stop_reason,
        Some(T2StopReason::NestedEntry)
    );
    assert!(!wrapper.snapshot().permanently_retained);
    assert_eq!(wrapper.snapshot().observation_active, 0);
    assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
    assert_admission_close(&wrapper, "nested_entry", "2", "1", "2");
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_footer(
        &wrapper,
        "nested_entry",
        "nested_entry",
        "fenced_drained",
        "false",
        ["0", "1", "1"],
    );
    assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "2");
}

#[test]
fn entry_probe_faults_restore_exact_tls_or_retain_on_failed_restore() {
    tls_teardown::assert_tls_teardown_call_runs_original_once();
    for (probe, reason, token, permanent) in [
        (
            T2FakeProbeFault::ReadFailure,
            T2StopReason::SamplingFault,
            "sampling_fault",
            false,
        ),
        (
            T2FakeProbeFault::PanicAfterMutation,
            T2StopReason::SamplingPanic,
            "sampling_panic",
            false,
        ),
        (
            T2FakeProbeFault::RestoreFailure,
            T2StopReason::RestorationFailure,
            "restoration_failure",
            true,
        ),
    ] {
        let (wrapper, _) = setup(config());
        let outcome = call_tid(
            &wrapper,
            17,
            T2FakeProbePlan {
                entry: probe,
                returning: T2FakeProbeFault::None,
            },
            42,
        );
        assert_eq!(outcome.observation, T2Observation::Stopped(reason));
        assert_eq!(outcome.activation_id, None);
        assert_eq!(wrapper.snapshot().entry_count, 0);
        assert_eq!(wrapper.snapshot().return_count, 0);
        assert_eq!(wrapper.snapshot().stop_reason, Some(reason));
        assert_eq!(wrapper.snapshot().permanently_retained, permanent);
        assert_eq!(wrapper.snapshot().observation_active, 0);
        assert_eq!(wrapper.snapshot().source_active, 0);
        assert_eq!(kind_count(&wrapper, "entry"), 0);
        assert_eq!(kind_count(&wrapper, "return"), 0);
        assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
        assert_admission_close(&wrapper, token, "1", "0", "1");
        assert_eq!(t2_fake_tls_snapshot() == tls(), !permanent);
        if permanent {
            assert_retained(&wrapper, 0, 0, true);
        } else {
            assert_eq!(
                wrapper.uninstall(Duration::ZERO),
                T2UninstallOutcome::Removed
            );
        }
        assert_footer(
            &wrapper,
            token,
            token,
            if permanent {
                "retained_incomplete"
            } else {
                "fenced_drained"
            },
            if permanent { "true" } else { "false" },
            ["0", "0", "0"],
        );
        assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "1");
        let _current = replace_t2_fake_tls(tls());
    }
}

#[test]
fn return_probe_faults_keep_missing_pair_and_permanent_resident_root() {
    for (probe, reason, token) in [
        (
            T2FakeProbeFault::ReadFailure,
            T2StopReason::SamplingFault,
            "sampling_fault",
        ),
        (
            T2FakeProbeFault::PanicAfterMutation,
            T2StopReason::SamplingPanic,
            "sampling_panic",
        ),
        (
            T2FakeProbeFault::RestoreFailure,
            T2StopReason::RestorationFailure,
            "restoration_failure",
        ),
    ] {
        let (wrapper, _) = setup(config());
        let result = call_tid(
            &wrapper,
            17,
            T2FakeProbePlan {
                entry: T2FakeProbeFault::None,
                returning: probe,
            },
            42,
        );
        assert_eq!(result.observation, T2Observation::Stopped(reason));
        assert_eq!(result.activation_id, Some(1));
        assert_eq!(
            t2_fake_tls_snapshot() == tls(),
            probe != T2FakeProbeFault::RestoreFailure
        );
        assert_eq!(wrapper.snapshot().entry_count, 1);
        assert_eq!(wrapper.snapshot().return_count, 0);
        assert_eq!(wrapper.snapshot().stop_reason, Some(reason));
        assert!(wrapper.snapshot().permanently_retained);
        assert_eq!(wrapper.snapshot().observation_active, 1);
        assert_eq!(wrapper.snapshot().source_active, 0);
        assert_eq!(kind_count(&wrapper, "entry"), 1);
        assert_eq!(kind_count(&wrapper, "return"), 0);
        assert_incomplete(&wrapper, "1", token);
        assert_admission_close(&wrapper, token, "1", "1", "1");
        assert_retained(&wrapper, 0, 1, true);
        assert_footer(
            &wrapper,
            token,
            token,
            "retained_incomplete",
            "true",
            ["1", "1", "0"],
        );
        assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "1");
        let closed = wrapper.export_ndjson();
        assert!(!call(&wrapper, 7).source_entered);
        wrapper.close();
        assert_eq!(wrapper.export_ndjson(), closed);
        let _current = replace_t2_fake_tls(tls());
    }
}

#[test]
fn original_panic_propagates_without_fabricated_return_or_clean_release() {
    let (wrapper, _) = setup(config());
    let original_runs = Cell::new(0);
    let panic = catch_unwind(AssertUnwindSafe(|| {
        wrapper.call(tid(17), INPUTS, T2FakeProbePlan::default(), |_| {
            original_runs.set(original_runs.get() + 1);
            panic!("fake original");
        })
    }));
    assert!(panic.is_err());
    assert_eq!(original_runs.get(), 1);
    assert_eq!(t2_fake_tls_snapshot(), tls());
    assert_eq!(wrapper.snapshot().source_active, 0);
    assert_eq!(wrapper.snapshot().entry_count, 1);
    assert_eq!(wrapper.snapshot().return_count, 0);
    assert_eq!(wrapper.snapshot().observation_active, 1);
    assert_eq!(
        wrapper.snapshot().stop_reason,
        Some(T2StopReason::OriginalUnwind)
    );
    assert!(wrapper.snapshot().permanently_retained);
    assert_eq!(kind_count(&wrapper, "return"), 0);
    assert_incomplete(&wrapper, "1", "original_unwind");
    assert_admission_close(&wrapper, "original_unwind", "1", "1", "1");
    assert_retained(&wrapper, 0, 1, true);
    assert_footer(
        &wrapper,
        "original_unwind",
        "original_unwind",
        "retained_incomplete",
        "true",
        ["1", "1", "0"],
    );
    assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "1");
}

#[test]
fn exact_expiry_blocks_new_observations_and_preserves_original() {
    let (wrapper, clock) = setup(config());
    clock
        .advance(Duration::from_secs(30) - Duration::from_nanos(1))
        .unwrap();
    assert_eq!(call(&wrapper, 1).observation, T2Observation::Recorded);
    assert_eq!(call(&wrapper, 2).observation, T2Observation::Recorded);
    clock.advance(Duration::from_nanos(1)).unwrap();
    let expired = call(&wrapper, 3);
    assert_eq!(
        expired.observation,
        T2Observation::Stopped(T2StopReason::ObservationLimit)
    );
    assert_eq!(expired.activation_id, None);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    let footer = kind(&wrapper, "footer");
    assert_eq!(field(&footer, "stop_reason"), "observation_limit");
    assert_eq!(field(&footer, "trace_complete"), "true");
    assert_eq!(field(&footer, "failure_reason"), "none");
    assert_eq!(field(&footer, "t2_status"), "NOT_RUN_UNPROVEN");
    verifier::verify_producer_log(&wrapper.export_ndjson());
}

#[test]
fn admitted_original_can_finish_at_expiry_then_future_calls_bypass() {
    let (wrapper, clock) = setup(config());
    let result = wrapper.call(tid(17), INPUTS, T2FakeProbePlan::default(), |_| {
        clock.advance(Duration::from_secs(30)).unwrap();
        42
    });
    assert_eq!(result.return_value, 42);
    assert_eq!(result.observation, T2Observation::Recorded);
    assert_eq!(wrapper.snapshot().return_count, 1);
    assert_eq!(
        wrapper.snapshot().stop_reason,
        Some(T2StopReason::ObservationLimit)
    );
    let closed = wrapper.export_ndjson();
    assert_eq!(call(&wrapper, 7).observation, T2Observation::Bypassed);
    assert_eq!(wrapper.export_ndjson(), closed);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_eq!(field(&kind(&wrapper, "footer"), "trace_complete"), "false");
}

#[test]
fn activation_and_record_and_byte_limits_reserve_returns_and_terminal_rows() {
    // Exact activation admission: max_activations=2 admits precisely two
    // completed pairs; the next call runs the original but gets no activation.
    {
        let mut activation = config();
        activation.budget.max_activations = 2;
        let max_records = activation.budget.max_records;
        let max_bytes = activation.budget.max_log_bytes;
        let (wrapper, _) = setup(activation);
        let first = call(&wrapper, 10);
        assert!(first.source_entered);
        assert_eq!(first.activation_id, Some(1));
        assert_eq!(first.observation, T2Observation::Recorded);
        let second = call(&wrapper, 20);
        assert!(second.source_entered);
        assert_eq!(second.activation_id, Some(2));
        assert_eq!(second.observation, T2Observation::Recorded);
        assert_eq!(wrapper.snapshot().entry_count, 2);
        assert_eq!(wrapper.snapshot().return_count, 2);
        assert_eq!(wrapper.snapshot().stop_reason, None);
        assert!(!wrapper.snapshot().permanently_retained);
        assert_eq!(wrapper.snapshot().observation_active, 0);
        assert_eq!(kind_count(&wrapper, "admission_close"), 0);
        assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);

        let third = call(&wrapper, 30);
        assert!(third.source_entered);
        assert_eq!(third.activation_id, None);
        assert_eq!(third.nesting, 1);
        assert_eq!(
            third.observation,
            T2Observation::Stopped(T2StopReason::ActivationLimit)
        );
        assert_eq!(wrapper.snapshot().entry_count, 2);
        assert_eq!(wrapper.snapshot().return_count, 2);
        assert_eq!(
            wrapper.snapshot().stop_reason,
            Some(T2StopReason::ActivationLimit)
        );
        assert!(!wrapper.snapshot().permanently_retained);
        assert_eq!(wrapper.snapshot().observation_active, 0);
        assert_eq!(wrapper.snapshot().source_active, 0);
        assert_eq!(kind_count(&wrapper, "entry"), 2);
        assert_eq!(kind_count(&wrapper, "return"), 2);
        assert_eq!(kind_count(&wrapper, "incomplete_activation"), 0);
        assert_admission_close(&wrapper, "activation_limit", "1", "0", "1");
        assert_eq!(rows(&wrapper).len(), 6);

        let stopped_log = wrapper.export_ndjson();
        let fourth = call(&wrapper, 40);
        assert!(fourth.source_entered);
        assert_eq!(fourth.activation_id, None);
        assert_eq!(fourth.observation, T2Observation::Bypassed);
        assert_eq!(wrapper.export_ndjson(), stopped_log);
        assert_eq!(wrapper.snapshot().entry_count, 2);
        assert_eq!(wrapper.snapshot().return_count, 2);

        assert_eq!(
            wrapper.uninstall(Duration::ZERO),
            T2UninstallOutcome::Removed
        );
        assert_eq!(rows(&wrapper).len(), 8);
        assert_bounds(&wrapper, max_records, max_bytes);
        assert_footer(
            &wrapper,
            "activation_limit",
            "activation_limit",
            "fenced_drained",
            "false",
            ["0", "2", "2"],
        );
        assert_eq!(field(&kind(&wrapper, "footer"), "max_nesting"), "1");
    }

    let mut records = config();
    records.budget.max_records = 6;
    let mut bytes = config();
    bytes.session_id = "x".repeat(64);
    bytes.budget.max_log_bytes = 6 * 2048;
    for (cfg, stop) in [
        (records, T2StopReason::CapacityLimit),
        (bytes, T2StopReason::CapacityLimit),
    ] {
        let max_records = cfg.budget.max_records;
        let max_bytes = cfg.budget.max_log_bytes;
        let (wrapper, _) = setup(cfg);
        let mut stopped = false;
        for value in 0..64 {
            let outcome = call(&wrapper, value);
            if outcome.observation == T2Observation::Stopped(stop) {
                stopped = true;
                break;
            }
            assert_eq!(outcome.observation, T2Observation::Recorded);
        }
        assert!(stopped);
        assert_eq!(
            wrapper.snapshot().entry_count,
            wrapper.snapshot().return_count
        );
        assert_eq!(
            wrapper.uninstall(Duration::ZERO),
            T2UninstallOutcome::Removed
        );
        assert_bounds(&wrapper, max_records, max_bytes);
        assert_eq!(field(&kind(&wrapper, "footer"), "trace_complete"), "false");
        if max_records == 6 {
            assert_eq!(rows(&wrapper).len(), 6);
        }
    }
}

#[test]
fn self_uninstall_uses_actual_thread_ownership_after_tid_mismatch() {
    let (wrapper, _) = setup(config());
    call(&wrapper, 1);
    let result = wrapper.call(tid(18), INPUTS, T2FakeProbePlan::default(), |_| {
        let start = Instant::now();
        assert_eq!(
            wrapper.uninstall(WAIT),
            T2UninstallOutcome::Retained {
                source_active: 1,
                observation_active: 0,
                permanent: false,
            }
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(wrapper.snapshot().source_untracked_active, 0);
        42
    });
    assert_eq!(result.return_value, 42);
    assert_eq!(
        result.observation,
        T2Observation::Stopped(T2StopReason::ThreadIdentityMismatch)
    );
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
}

#[test]
fn self_uninstall_stays_nonblocking_when_logging_thread_table_is_full() {
    let mut cfg = config();
    cfg.budget.max_tracked_threads = 1;
    let (wrapper, _) = setup(cfg);
    call(&wrapper, 1);
    std::thread::scope(|scope| {
        let wrapper = &wrapper;
        scope
            .spawn(move || {
                let _previous = replace_t2_fake_tls(tls());
                let result = wrapper.call(tid(18), INPUTS, T2FakeProbePlan::default(), |_| {
                    let start = Instant::now();
                    assert_eq!(
                        wrapper.uninstall(WAIT),
                        T2UninstallOutcome::Retained {
                            source_active: 1,
                            observation_active: 0,
                            permanent: false,
                        }
                    );
                    assert!(start.elapsed() < Duration::from_secs(1));
                    42
                });
                assert_eq!(
                    result.observation,
                    T2Observation::Stopped(T2StopReason::TrackingLimit)
                );
            })
            .join()
            .unwrap();
    });
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
}

#[test]
fn nesting_after_expiry_is_still_recorded_as_failed_evidence() {
    let (wrapper, clock) = setup(config());
    call(&wrapper, 1);
    call(&wrapper, 2);
    clock.advance(Duration::from_secs(30)).unwrap();
    assert_eq!(
        call(&wrapper, 3).observation,
        T2Observation::Stopped(T2StopReason::ObservationLimit)
    );
    wrapper.call(tid(17), INPUTS, T2FakeProbePlan::default(), |_| {
        assert_eq!(call(&wrapper, 4).nesting, 2);
        42
    });
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    let footer = kind(&wrapper, "footer");
    assert_eq!(field(&footer, "stop_reason"), "observation_limit");
    assert_eq!(field(&footer, "failure_reason"), "nested_entry");
    assert_eq!(field(&footer, "max_nesting"), "2");
    assert_eq!(field(&footer, "trace_complete"), "false");
}

#[test]
fn active_uninstall_retains_original_then_fences_all_clones_and_drains_once() {
    let (wrapper, _) = setup(config());
    let stale = wrapper.clone();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (removed_tx, removed_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let worker_wrapper = wrapper.clone();
        let worker = scope.spawn(move || {
            let _previous = replace_t2_fake_tls(tls());
            worker_wrapper.call(tid(18), INPUTS, T2FakeProbePlan::default(), |received| {
                assert_eq!(received, INPUTS);
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(WAIT).unwrap();
                42
            })
        });
        entered_rx.recv_timeout(WAIT).unwrap();
        assert_retained(&wrapper, 1, 1, false);
        let fenced = wrapper.export_ndjson();
        assert_eq!(stale.install(), Err(T2Error::Retired));
        assert!(!call(&stale, 7).source_entered);
        assert_eq!(wrapper.export_ndjson(), fenced);
        let mut removers = Vec::new();
        for expected_waiters in 1..=2 {
            let remover_wrapper = wrapper.clone();
            let removed_tx = removed_tx.clone();
            removers.push(scope.spawn(move || {
                let outcome = remover_wrapper.uninstall(WAIT);
                removed_tx.send(outcome).unwrap();
            }));
            let deadline = Instant::now() + WAIT;
            while wrapper.snapshot().uninstall_waiters != expected_waiters {
                assert!(Instant::now() < deadline, "uninstall caller did not wait");
                std::thread::yield_now();
            }
        }
        assert_eq!(wrapper.snapshot().source_active, 1);
        release_tx.send(()).unwrap();
        let mut outcomes = [
            removed_rx.recv_timeout(WAIT).unwrap(),
            removed_rx.recv_timeout(WAIT).unwrap(),
        ];
        // Either waiter may win the mutex after the original drains.
        if outcomes[0] == T2UninstallOutcome::AlreadyRemoved {
            outcomes.swap(0, 1);
        }
        assert_eq!(
            outcomes,
            [
                T2UninstallOutcome::Removed,
                T2UninstallOutcome::AlreadyRemoved
            ]
        );
        let result = worker.join().unwrap();
        assert_eq!(result.return_value, 42);
        assert_eq!(result.observation, T2Observation::Recorded);
        for remover in removers {
            remover.join().unwrap();
        }
    });
    let drained = rows(&wrapper);
    assert_eq!(field(&drained[3], "kind"), "source_disarm");
    assert_eq!(field(&drained[4], "kind"), "return");
    let snapshot = wrapper.snapshot();
    assert_eq!(snapshot.uninstall_waiters, 0);
    assert!(snapshot.released);
    assert!(!snapshot.resident_root_retained);
    for terminal in ["source_disarm", "footer"] {
        assert_eq!(
            drained
                .iter()
                .filter(|row| field(row, "kind") == terminal)
                .count(),
            1
        );
    }
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::AlreadyRemoved
    );
    let complete = wrapper.export_ndjson();
    assert!(!call(&stale, 8).source_entered);
    stale.close();
    assert_eq!(wrapper.export_ndjson(), complete);
}

#[test]
fn concurrent_distinct_tids_keep_independent_pairs_and_source_counts() {
    let (wrapper, _) = setup(config());
    let (entered_tx, entered_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        let mut releases = Vec::new();
        for index in 0..4 {
            let worker_wrapper = wrapper.clone();
            let entered_tx = entered_tx.clone();
            let (release_tx, release_rx) = mpsc::channel();
            releases.push(release_tx);
            workers.push(scope.spawn(move || {
                let _previous = replace_t2_fake_tls(tls());
                worker_wrapper.call(tid(100 + index), INPUTS, T2FakeProbePlan::default(), |_| {
                    entered_tx.send(()).unwrap();
                    release_rx.recv_timeout(WAIT).unwrap();
                    u64::from(index)
                })
            }));
        }
        for _ in 0..4 {
            entered_rx.recv_timeout(WAIT).unwrap();
        }
        assert_eq!(wrapper.snapshot().source_active, 4);
        assert_eq!(wrapper.snapshot().observation_active, 4);
        for release in releases {
            release.send(()).unwrap();
        }
        for worker in workers {
            assert_eq!(worker.join().unwrap().observation, T2Observation::Recorded);
        }
    });
    let records = rows(&wrapper);
    let mut activations = BTreeSet::new();
    for entry in records.iter().filter(|row| field(row, "kind") == "entry") {
        let activation = field(entry, "activation_id");
        assert!(activations.insert(activation));
        let returning = records
            .iter()
            .find(|row| field(row, "kind") == "return" && field(row, "activation_id") == activation)
            .unwrap();
        assert_eq!(field(entry, "tid"), field(returning, "tid"));
        assert_eq!(field(entry, "per_tid_seq"), "1");
        assert_eq!(field(returning, "per_tid_seq"), "2");
    }
    assert_eq!(activations.len(), 4);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_bounds(&wrapper, 10_000, 64 * 1024 * 1024);
}
