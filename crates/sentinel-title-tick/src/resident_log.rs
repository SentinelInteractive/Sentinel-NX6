//! LIVE `title-tick-log/1` NDJSON formatter for the resident title-tick logger.
//!
//! Field sets, tokens, and value encodings match `Verify-TitleTickLog.ps1`
//! (`$headerFields`/`$entryFields`/`$returnFields`/`$disarmFields`/
//! `$footerFields`): header 15 fields, entry 22, return 21, `source_disarm`
//! 6, footer 12. Pinned image identity comes from the crate production
//! reexports ([`crate::SUPPORTED_TITLE_SHA256`],
//! [`crate::SUPPORTED_TITLE_PREFERRED_BASE`], [`crate::SUPPORTED_TITLE_TARGET_RVA`],
//! [`crate::SUPPORTED_TITLE_TARGET_VA`]); the loaded base and saved TLS index
//! come from [`Identity`]. Admission generation is always `1` and capacity is
//! always [`CAPACITY_RECORDS`].
//!
//! The caller (parent state) validates [`Identity::session_id`] before
//! construction (`^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$`); the formatter writes it
//! verbatim inside JSON quotes and performs no escaping or revalidation.
//! Hex values are canonical lowercase `0x{:x}` strings (`0x0` for zero),
//! sequence/count/index values are JSON integers, and the return claim is a
//! JSON boolean. Records are written with `write!` directly to the output;
//! there is no serialization dependency and no intermediate line buffer.

use std::io;

use crate::{
    SUPPORTED_TITLE_PREFERRED_BASE, SUPPORTED_TITLE_SHA256, SUPPORTED_TITLE_TARGET_RVA,
    SUPPORTED_TITLE_TARGET_VA,
};

/// Records declared in the header and accepted by the verifier bound.
pub(super) const CAPACITY_RECORDS: usize = 10_000;

/// Verifier per-record byte bound (16 KiB). Every emitted line, including the
/// widest values, stays far below this; the tests assert it.
#[allow(dead_code)]
pub(super) const MAX_LINE_BYTES: usize = 16 * 1024;

/// Per-log identity repeated on every record. `session_id` must already be
/// validated by the parent (see module docs); `loaded_base` is the actual
/// loaded base claimed for this log; `tls_index` is the saved title TLS
/// index (`0` is a saved OS-assigned zero, not a missing value).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) session_id: String,
    pub(super) loaded_base: u64,
    pub(super) tls_index: u32,
}

/// One entry/return edge snapshot. Entry records carry all five registers;
/// return records carry `rax` plus the logger before/after claim pair and
/// `instrumentation_restoration_claimed` from `restoration_claimed`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Edge {
    pub tid: u32,
    pub per_tid_seq: u64,
    pub activation_id: u64,
    pub tls_block: u64,
    pub tls_1470: u64,
    pub tls_1478: u64,
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub r8: u64,
    pub r9: u64,
    pub logger_before: u64,
    pub logger_after: u64,
    pub restoration_claimed: bool,
}

/// One NDJSON record to emit. `seq` is supplied by the caller on every call
/// and must be the record's 1-based contiguous position; the footer derives
/// both `total_records` and `final_seq` from it.
#[derive(Clone, Copy, Debug)]
pub(super) enum Record {
    Header,
    Entry(Edge),
    Return(Edge),
    SourceDisarm {
        active_pairs: usize,
    },
    Footer {
        entries: u64,
        returns: u64,
        clean_pairs: u64,
        lost: u64,
        active: usize,
        observation_limit: bool,
    },
}

impl Identity {
    /// Writes exactly one NDJSON line (compact object plus `\n`) to `out`.
    ///
    /// Footer `stop_reason` is `"observation_limit"` only when
    /// `observation_limit` is true; false emits `"stop_requested"`, which
    /// the verifier intentionally rejects (a non-expiry stop is incomplete
    /// evidence). `source_disarm` always emits
    /// `"disarm_reason":"stop_requested"`.
    #[allow(clippy::write_with_newline)] // Keep the complete NDJSON wire record in one format string.
    pub(super) fn write_record(
        &self,
        out: &mut impl io::Write,
        seq: usize,
        record: Record,
    ) -> io::Result<()> {
        let provenance = if self.tls_index == 0 {
            "saved_os_assigned_zero"
        } else {
            "saved_os_assigned"
        };
        match record {
            Record::Header => {
                let expected_sha256 = SUPPORTED_TITLE_SHA256.to_hex();
                write!(
                    out,
                    "{{\"kind\":\"header\",\"schema\":\"title-tick-log/1\",\"schema_status\":\"proposed\",\"session_id\":\"{}\",\"expected_sha256\":\"{}\",\"preferred_base\":\"0x{:x}\",\"loaded_base\":\"0x{:x}\",\"target_rva\":\"0x{:x}\",\"target_preferred_va\":\"0x{:x}\",\"title_tls_index\":{},\"title_tls_index_provenance\":\"{}\",\"tls_block_selection\":\"saved_title_tls_index\",\"admission_generation\":1,\"capacity_records\":{},\"seq\":{}}}\n",
                    self.session_id,
                    expected_sha256,
                    SUPPORTED_TITLE_PREFERRED_BASE,
                    self.loaded_base,
                    SUPPORTED_TITLE_TARGET_RVA,
                    SUPPORTED_TITLE_TARGET_VA,
                    self.tls_index,
                    provenance,
                    CAPACITY_RECORDS,
                    seq
                )
            }
            Record::Entry(edge) => write!(
                out,
                "{{\"kind\":\"entry\",\"seq\":{},\"session_id\":\"{}\",\"admission_generation\":1,\"tid\":{},\"per_tid_seq\":{},\"activation_id\":{},\"phase\":\"entry_before_original\",\"preferred_base\":\"0x{:x}\",\"loaded_base\":\"0x{:x}\",\"target_rva\":\"0x{:x}\",\"title_tls_index\":{},\"title_tls_index_provenance\":\"{}\",\"tls_block_selection\":\"saved_title_tls_index\",\"tls_block_addr\":\"0x{:x}\",\"tls_plus_1470\":\"0x{:x}\",\"tls_plus_1478\":\"0x{:x}\",\"register_rax\":\"0x{:x}\",\"register_rcx\":\"0x{:x}\",\"register_rdx\":\"0x{:x}\",\"register_r8\":\"0x{:x}\",\"register_r9\":\"0x{:x}\"}}\n",
                seq,
                self.session_id,
                edge.tid,
                edge.per_tid_seq,
                edge.activation_id,
                SUPPORTED_TITLE_PREFERRED_BASE,
                self.loaded_base,
                SUPPORTED_TITLE_TARGET_RVA,
                self.tls_index,
                provenance,
                edge.tls_block,
                edge.tls_1470,
                edge.tls_1478,
                edge.rax,
                edge.rcx,
                edge.rdx,
                edge.r8,
                edge.r9
            ),
            Record::Return(edge) => write!(
                out,
                "{{\"kind\":\"return\",\"seq\":{},\"session_id\":\"{}\",\"admission_generation\":1,\"tid\":{},\"per_tid_seq\":{},\"activation_id\":{},\"phase\":\"return_after_original\",\"preferred_base\":\"0x{:x}\",\"loaded_base\":\"0x{:x}\",\"target_rva\":\"0x{:x}\",\"title_tls_index\":{},\"title_tls_index_provenance\":\"{}\",\"tls_block_selection\":\"saved_title_tls_index\",\"tls_block_addr\":\"0x{:x}\",\"tls_plus_1470\":\"0x{:x}\",\"tls_plus_1478\":\"0x{:x}\",\"register_rax\":\"0x{:x}\",\"logger_tls_1478_before_hook\":\"0x{:x}\",\"logger_tls_1478_after_restore\":\"0x{:x}\",\"instrumentation_restoration_claimed\":{}}}\n",
                seq,
                self.session_id,
                edge.tid,
                edge.per_tid_seq,
                edge.activation_id,
                SUPPORTED_TITLE_PREFERRED_BASE,
                self.loaded_base,
                SUPPORTED_TITLE_TARGET_RVA,
                self.tls_index,
                provenance,
                edge.tls_block,
                edge.tls_1470,
                edge.tls_1478,
                edge.rax,
                edge.logger_before,
                edge.logger_after,
                edge.restoration_claimed
            ),
            Record::SourceDisarm { active_pairs } => write!(
                out,
                "{{\"kind\":\"source_disarm\",\"seq\":{},\"session_id\":\"{}\",\"admission_generation\":1,\"disarm_reason\":\"stop_requested\",\"active_pairs_at_disarm\":{}}}\n",
                seq, self.session_id, active_pairs
            ),
            Record::Footer {
                entries,
                returns,
                clean_pairs,
                lost,
                active,
                observation_limit,
            } => {
                let stop_reason = if observation_limit {
                    "observation_limit"
                } else {
                    "stop_requested"
                };
                write!(
                    out,
                    "{{\"kind\":\"footer\",\"seq\":{},\"session_id\":\"{}\",\"admission_generation\":1,\"stop_reason\":\"{}\",\"total_records\":{},\"entry_count\":{},\"return_count\":{},\"clean_pair_count\":{},\"lost_records\":{},\"active_at_stop\":{},\"final_seq\":{}}}\n",
                    seq,
                    self.session_id,
                    stop_reason,
                    seq,
                    entries,
                    returns,
                    clean_pairs,
                    lost,
                    active,
                    seq
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity {
            session_id: "test-session-1".to_string(),
            loaded_base: 0x1_8000_0000,
            tls_index: 7,
        }
    }

    fn edge() -> Edge {
        Edge {
            tid: 4242,
            per_tid_seq: 1,
            activation_id: 1,
            tls_block: 0x7000,
            tls_1470: 0x7010,
            tls_1478: 0x7018,
            rax: 0x10,
            rcx: 0x20,
            rdx: 0x30,
            r8: 0x40,
            r9: 0x50,
            logger_before: 0x7018,
            logger_after: 0x7018,
            restoration_claimed: true,
        }
    }

    fn render(identity: &Identity, seq: usize, record: Record) -> String {
        let mut out = Vec::new();
        identity.write_record(&mut out, seq, record).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Tiny field extractor: quoted token immediately followed by `:` is a
    /// key (values in this schema are never followed by `:`).
    fn field_names(line: &str) -> Vec<&str> {
        let bytes = line.as_bytes();
        let mut names = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += 1;
                }
                if end + 1 < bytes.len() && bytes[end + 1] == b':' {
                    names.push(&line[start..end]);
                }
                i = end + 1;
            } else {
                i += 1;
            }
        }
        names
    }

    /// Raw JSON value for `name`: quoted string, integer, or boolean token.
    fn field_raw<'a>(line: &'a str, name: &str) -> &'a str {
        let needle = format!("\"{name}\":");
        let start = line.find(&needle).unwrap() + needle.len();
        let rest = &line[start..];
        let end = rest.find([',', '}']).unwrap();
        &rest[..end]
    }

    fn assert_one_line(line: &str) {
        assert!(line.starts_with('{'));
        assert!(line.ends_with("}\n"));
        assert_eq!(line.matches('\n').count(), 1);
    }

    #[test]
    fn header_exact_fields_and_tokens() {
        let line = render(&identity(), 1, Record::Header);
        assert_one_line(&line);
        assert_eq!(
            field_names(&line),
            [
                "kind",
                "schema",
                "schema_status",
                "session_id",
                "expected_sha256",
                "preferred_base",
                "loaded_base",
                "target_rva",
                "target_preferred_va",
                "title_tls_index",
                "title_tls_index_provenance",
                "tls_block_selection",
                "admission_generation",
                "capacity_records",
                "seq",
            ]
        );
        assert_eq!(field_names(&line).len(), 15);
        assert_eq!(field_raw(&line, "kind"), "\"header\"");
        assert_eq!(field_raw(&line, "schema"), "\"title-tick-log/1\"");
        assert_eq!(field_raw(&line, "schema_status"), "\"proposed\"");
        assert_eq!(field_raw(&line, "session_id"), "\"test-session-1\"");
        assert_eq!(
            field_raw(&line, "expected_sha256"),
            "\"e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993\""
        );
        assert_eq!(field_raw(&line, "preferred_base"), "\"0x140000000\"");
        assert_eq!(field_raw(&line, "loaded_base"), "\"0x180000000\"");
        assert_eq!(field_raw(&line, "target_rva"), "\"0x3de1f10\"");
        assert_eq!(field_raw(&line, "target_preferred_va"), "\"0x143de1f10\"");
        assert_eq!(field_raw(&line, "title_tls_index"), "7");
        assert_eq!(
            field_raw(&line, "title_tls_index_provenance"),
            "\"saved_os_assigned\""
        );
        assert_eq!(
            field_raw(&line, "tls_block_selection"),
            "\"saved_title_tls_index\""
        );
        assert_eq!(field_raw(&line, "admission_generation"), "1");
        assert_eq!(field_raw(&line, "capacity_records"), "10000");
        assert_eq!(field_raw(&line, "seq"), "1");
    }

    #[test]
    fn header_tls_zero_uses_saved_os_assigned_zero() {
        let mut zero = identity();
        zero.tls_index = 0;
        let line = render(&zero, 1, Record::Header);
        assert_eq!(field_raw(&line, "title_tls_index"), "0");
        assert_eq!(
            field_raw(&line, "title_tls_index_provenance"),
            "\"saved_os_assigned_zero\""
        );
        let entry = render(&zero, 2, Record::Entry(edge()));
        assert_eq!(
            field_raw(&entry, "title_tls_index_provenance"),
            "\"saved_os_assigned_zero\""
        );
    }

    #[test]
    fn entry_exact_fields_and_tokens() {
        let mut sample = edge();
        sample.rax = 0;
        sample.rcx = 0xABC_DEF;
        let line = render(&identity(), 2, Record::Entry(sample));
        assert_one_line(&line);
        assert_eq!(
            field_names(&line),
            [
                "kind",
                "seq",
                "session_id",
                "admission_generation",
                "tid",
                "per_tid_seq",
                "activation_id",
                "phase",
                "preferred_base",
                "loaded_base",
                "target_rva",
                "title_tls_index",
                "title_tls_index_provenance",
                "tls_block_selection",
                "tls_block_addr",
                "tls_plus_1470",
                "tls_plus_1478",
                "register_rax",
                "register_rcx",
                "register_rdx",
                "register_r8",
                "register_r9",
            ]
        );
        assert_eq!(field_names(&line).len(), 22);
        assert_eq!(field_raw(&line, "kind"), "\"entry\"");
        assert_eq!(field_raw(&line, "seq"), "2");
        assert_eq!(field_raw(&line, "session_id"), "\"test-session-1\"");
        assert_eq!(field_raw(&line, "admission_generation"), "1");
        assert_eq!(field_raw(&line, "tid"), "4242");
        assert_eq!(field_raw(&line, "per_tid_seq"), "1");
        assert_eq!(field_raw(&line, "activation_id"), "1");
        assert_eq!(field_raw(&line, "phase"), "\"entry_before_original\"");
        assert_eq!(field_raw(&line, "preferred_base"), "\"0x140000000\"");
        assert_eq!(field_raw(&line, "loaded_base"), "\"0x180000000\"");
        assert_eq!(field_raw(&line, "target_rva"), "\"0x3de1f10\"");
        assert_eq!(field_raw(&line, "title_tls_index"), "7");
        assert_eq!(
            field_raw(&line, "title_tls_index_provenance"),
            "\"saved_os_assigned\""
        );
        assert_eq!(
            field_raw(&line, "tls_block_selection"),
            "\"saved_title_tls_index\""
        );
        assert_eq!(field_raw(&line, "tls_block_addr"), "\"0x7000\"");
        assert_eq!(field_raw(&line, "tls_plus_1470"), "\"0x7010\"");
        assert_eq!(field_raw(&line, "tls_plus_1478"), "\"0x7018\"");
        // Canonical hex: `0x0` for zero, lowercase, no leading zeros.
        assert_eq!(field_raw(&line, "register_rax"), "\"0x0\"");
        assert_eq!(field_raw(&line, "register_rcx"), "\"0xabcdef\"");
        assert_eq!(field_raw(&line, "register_rdx"), "\"0x30\"");
        assert_eq!(field_raw(&line, "register_r8"), "\"0x40\"");
        assert_eq!(field_raw(&line, "register_r9"), "\"0x50\"");
        assert!(!field_names(&line).contains(&"instrumentation_restoration_claimed"));
    }

    #[test]
    fn return_exact_fields_and_tokens() {
        let line = render(&identity(), 3, Record::Return(edge()));
        assert_one_line(&line);
        assert_eq!(
            field_names(&line),
            [
                "kind",
                "seq",
                "session_id",
                "admission_generation",
                "tid",
                "per_tid_seq",
                "activation_id",
                "phase",
                "preferred_base",
                "loaded_base",
                "target_rva",
                "title_tls_index",
                "title_tls_index_provenance",
                "tls_block_selection",
                "tls_block_addr",
                "tls_plus_1470",
                "tls_plus_1478",
                "register_rax",
                "logger_tls_1478_before_hook",
                "logger_tls_1478_after_restore",
                "instrumentation_restoration_claimed",
            ]
        );
        assert_eq!(field_names(&line).len(), 21);
        assert_eq!(field_raw(&line, "kind"), "\"return\"");
        assert_eq!(field_raw(&line, "seq"), "3");
        assert_eq!(field_raw(&line, "phase"), "\"return_after_original\"");
        assert_eq!(field_raw(&line, "register_rax"), "\"0x10\"");
        assert_eq!(field_raw(&line, "tls_block_addr"), "\"0x7000\"");
        assert_eq!(field_raw(&line, "tls_plus_1470"), "\"0x7010\"");
        assert_eq!(field_raw(&line, "tls_plus_1478"), "\"0x7018\"");
        assert_eq!(
            field_raw(&line, "logger_tls_1478_before_hook"),
            "\"0x7018\""
        );
        assert_eq!(
            field_raw(&line, "logger_tls_1478_after_restore"),
            "\"0x7018\""
        );
        assert_eq!(
            field_raw(&line, "instrumentation_restoration_claimed"),
            "true"
        );
        for entry_only in ["register_rcx", "register_rdx", "register_r8", "register_r9"] {
            assert!(!field_names(&line).contains(&entry_only));
        }

        let mut unclaimed = edge();
        unclaimed.restoration_claimed = false;
        let line = render(&identity(), 3, Record::Return(unclaimed));
        assert_eq!(
            field_raw(&line, "instrumentation_restoration_claimed"),
            "false"
        );
    }

    #[test]
    fn source_disarm_exact_fields_and_tokens() {
        let line = render(&identity(), 6, Record::SourceDisarm { active_pairs: 2 });
        assert_one_line(&line);
        assert_eq!(
            field_names(&line),
            [
                "kind",
                "seq",
                "session_id",
                "admission_generation",
                "disarm_reason",
                "active_pairs_at_disarm",
            ]
        );
        assert_eq!(field_names(&line).len(), 6);
        assert_eq!(field_raw(&line, "kind"), "\"source_disarm\"");
        assert_eq!(field_raw(&line, "seq"), "6");
        assert_eq!(field_raw(&line, "session_id"), "\"test-session-1\"");
        assert_eq!(field_raw(&line, "admission_generation"), "1");
        assert_eq!(field_raw(&line, "disarm_reason"), "\"stop_requested\"");
        assert_eq!(field_raw(&line, "active_pairs_at_disarm"), "2");
    }

    #[test]
    fn footer_exact_fields_and_observation_limit_token() {
        let line = render(
            &identity(),
            7,
            Record::Footer {
                entries: 2,
                returns: 2,
                clean_pairs: 2,
                lost: 0,
                active: 0,
                observation_limit: true,
            },
        );
        assert_one_line(&line);
        assert_eq!(
            field_names(&line),
            [
                "kind",
                "seq",
                "session_id",
                "admission_generation",
                "stop_reason",
                "total_records",
                "entry_count",
                "return_count",
                "clean_pair_count",
                "lost_records",
                "active_at_stop",
                "final_seq",
            ]
        );
        assert_eq!(field_names(&line).len(), 12);
        assert_eq!(field_raw(&line, "kind"), "\"footer\"");
        assert_eq!(field_raw(&line, "seq"), "7");
        assert_eq!(field_raw(&line, "session_id"), "\"test-session-1\"");
        assert_eq!(field_raw(&line, "admission_generation"), "1");
        assert_eq!(field_raw(&line, "stop_reason"), "\"observation_limit\"");
        assert_eq!(field_raw(&line, "total_records"), "7");
        assert_eq!(field_raw(&line, "entry_count"), "2");
        assert_eq!(field_raw(&line, "return_count"), "2");
        assert_eq!(field_raw(&line, "clean_pair_count"), "2");
        assert_eq!(field_raw(&line, "lost_records"), "0");
        assert_eq!(field_raw(&line, "active_at_stop"), "0");
        assert_eq!(field_raw(&line, "final_seq"), "7");
    }

    #[test]
    fn footer_without_observation_limit_emits_stop_requested() {
        // Intentional: the verifier rejects this token as incomplete
        // evidence; only an expiry stop passes.
        let line = render(
            &identity(),
            7,
            Record::Footer {
                entries: 2,
                returns: 2,
                clean_pairs: 2,
                lost: 0,
                active: 0,
                observation_limit: false,
            },
        );
        assert_eq!(field_raw(&line, "stop_reason"), "\"stop_requested\"");
    }

    #[test]
    fn edge_default_is_all_zero() {
        let edge = Edge::default();
        assert_eq!(edge.tid, 0);
        assert_eq!(edge.per_tid_seq, 0);
        assert_eq!(edge.activation_id, 0);
        assert_eq!(edge.tls_block, 0);
        assert_eq!(edge.tls_1470, 0);
        assert_eq!(edge.tls_1478, 0);
        assert_eq!(edge.rax, 0);
        assert_eq!(edge.rcx, 0);
        assert_eq!(edge.rdx, 0);
        assert_eq!(edge.r8, 0);
        assert_eq!(edge.r9, 0);
        assert_eq!(edge.logger_before, 0);
        assert_eq!(edge.logger_after, 0);
        assert!(!edge.restoration_claimed);
    }

    #[test]
    fn capacity_and_line_bound_hold_for_widest_values() {
        assert_eq!(CAPACITY_RECORDS, 10_000);
        const { assert!(MAX_LINE_BYTES <= 16 * 1024) };

        let widest = Identity {
            session_id: "a".repeat(64),
            loaded_base: u64::MAX,
            tls_index: u32::MAX - 1,
        };
        let widest_edge = Edge {
            tid: u32::MAX,
            per_tid_seq: u64::MAX,
            activation_id: u64::MAX,
            tls_block: u64::MAX,
            tls_1470: u64::MAX,
            tls_1478: u64::MAX,
            rax: u64::MAX,
            rcx: u64::MAX,
            rdx: u64::MAX,
            r8: u64::MAX,
            r9: u64::MAX,
            logger_before: u64::MAX,
            logger_after: u64::MAX,
            restoration_claimed: true,
        };
        for (seq, record) in [
            (1usize, Record::Header),
            (2, Record::Entry(widest_edge)),
            (3, Record::Return(widest_edge)),
            (
                4,
                Record::SourceDisarm {
                    active_pairs: usize::MAX,
                },
            ),
            (
                5,
                Record::Footer {
                    entries: u64::MAX,
                    returns: u64::MAX,
                    clean_pairs: u64::MAX,
                    lost: u64::MAX,
                    active: usize::MAX,
                    observation_limit: true,
                },
            ),
        ] {
            let line = render(&widest, seq, record);
            assert!(
                line.len() <= MAX_LINE_BYTES,
                "line of {} bytes exceeds {MAX_LINE_BYTES}",
                line.len()
            );
        }
    }
}
