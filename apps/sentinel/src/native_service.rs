//! Default-off copied native service configuration and durable call receipts.

use sentinel_plugin_host::native_call::{CallEvidence, EvidenceSink, NativeCallService};
use sentinel_title_tick::native_service::{
    ExecutionMode as CoreExecutionMode, ServiceImage, TitleNativeSource,
};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Execution authority source for copied native calls. `Refused` is the
/// default: the service records evidence but never executes a reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecMode {
    #[default]
    Refused,
    VehOwnedHit,
}

/// Strict `SENTINEL_NATIVE_CALL_EXEC` parse: unset/`refused`/`0` refuse,
/// only the exact bytes `veh_owned_hit` select VEH-owned execution, and any
/// other value (including case or whitespace variants) is an error.
pub(crate) fn parse_exec(raw: Option<&std::ffi::OsStr>) -> Result<ExecMode, String> {
    match raw.map(std::ffi::OsStr::as_encoded_bytes) {
        None | Some(b"refused") | Some(b"0") => Ok(ExecMode::Refused),
        Some(b"veh_owned_hit") => Ok(ExecMode::VehOwnedHit),
        Some(_) => Err(
            "SENTINEL_NATIVE_CALL_EXEC must be unset, \"refused\", or exactly \"veh_owned_hit\""
                .into(),
        ),
    }
}

/// VEH-owned execution is meaningful only when the native service exists
/// and the observer (the VEH owner) is the execution path.
pub fn validate_exec_mode(
    mode: ExecMode,
    service_enabled: bool,
    observer_enabled: bool,
) -> Result<(), String> {
    if mode == ExecMode::VehOwnedHit && !(service_enabled && observer_enabled) {
        return Err(format!(
            "SENTINEL_NATIVE_CALL_EXEC=veh_owned_hit requires SENTINEL_NATIVE_CALL_SERVICE=1 and SENTINEL_OBSERVE_0X8B=1 (service_enabled={service_enabled}, observer_enabled={observer_enabled})"
        ));
    }
    Ok(())
}

/// Map the app env mode onto the core execution mode carried by the
/// service source and reported back by `NativeCallService::execution_mode`.
fn core_execution_mode(mode: ExecMode) -> CoreExecutionMode {
    match mode {
        ExecMode::Refused => CoreExecutionMode::Refused,
        ExecMode::VehOwnedHit => CoreExecutionMode::VehOwnedHit,
    }
}

/// True only for evidence of a reader actually started under VEH-owned
/// authority granted by the core, carrying its own per-hit observation.
/// Configuration alone never claims it, and the latest readiness snapshot
/// is never substituted for the hit that executed.
pub(crate) fn is_executed_hit(evidence: &CallEvidence, configured: ExecMode) -> bool {
    configured == ExecMode::VehOwnedHit
        && evidence.started
        && evidence.hit.is_some()
        && evidence.readiness.execution_authority
}

/// Per-hit global pre/post values recorded by the core around execution.
fn global_evidence(evidence: &CallEvidence) -> (Option<u32>, Option<u32>, Option<bool>) {
    (
        evidence.global_before,
        evidence.global_after,
        evidence.global_matches,
    )
}

fn json_u32(value: Option<u32>) -> String {
    value.map_or_else(|| "null".to_owned(), |value| value.to_string())
}

fn json_opt_bool(value: Option<bool>) -> String {
    match value {
        Some(true) => "true".to_owned(),
        Some(false) => "false".to_owned(),
        None => "null".to_owned(),
    }
}

pub struct Options {
    log_path: PathBuf,
    exec: ExecMode,
}

impl Options {
    pub fn from_env() -> Result<Option<Self>, String> {
        parse(
            std::env::var_os("SENTINEL_NATIVE_CALL_SERVICE"),
            std::env::var_os("SENTINEL_NATIVE_CALL_PATH"),
            std::env::var_os("SENTINEL_NATIVE_CALL_EXEC"),
        )
    }

    pub fn exec_mode(&self) -> ExecMode {
        self.exec
    }

    pub fn create(self, image: ServiceImage) -> Result<Arc<NativeCallService>, String> {
        sentinel_core::ensure_outside_repo(&self.log_path)
            .map_err(|error| format!("native call evidence output policy: {error}"))?;
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.log_path)
            .map_err(|error| {
                format!(
                    "creating native call evidence {}: {error}",
                    self.log_path.display()
                )
            })?;
        eprintln!("native-call-service evidence={}", self.log_path.display());
        let exec_mode = self.exec;
        let file = Mutex::new(file);
        let sink: EvidenceSink = Arc::new(move |evidence: &CallEvidence| {
            if let Err(error) = append(&file, evidence, exec_mode) {
                eprintln!("native call evidence write failed: {error}");
            }
        });
        let service = NativeCallService::with_evidence_sink(
            Arc::new(TitleNativeSource::with_execution_mode(
                true,
                image,
                core_execution_mode(exec_mode),
            )),
            Some(sink),
        );
        let readiness = service.readiness();
        eprintln!(
            "native-call-service status={:?} reason={:?} context={:?} boundary_compiled={} exec_mode={:?} execution_authority={}",
            readiness.status,
            readiness.reason,
            readiness.context,
            readiness.boundary_compiled,
            service.execution_mode(),
            readiness.execution_authority
        );
        Ok(service)
    }
}

fn parse(
    flag: Option<std::ffi::OsString>,
    log: Option<std::ffi::OsString>,
    exec_raw: Option<std::ffi::OsString>,
) -> Result<Option<Options>, String> {
    // Parse the execution mode first so a misspelled or unsupported value
    // fails even when the service itself is disabled.
    let exec = parse_exec(exec_raw.as_deref())?;
    let enabled = match flag.as_deref().map(std::ffi::OsStr::as_encoded_bytes) {
        None | Some(b"0") => false,
        Some(b"1") => true,
        Some(_) => return Err("SENTINEL_NATIVE_CALL_SERVICE must be exactly 0 or 1".into()),
    };
    if exec == ExecMode::VehOwnedHit && !enabled {
        return Err(
            "SENTINEL_NATIVE_CALL_EXEC=veh_owned_hit requires SENTINEL_NATIVE_CALL_SERVICE=1"
                .into(),
        );
    }
    if !enabled {
        return Ok(None);
    }
    let log_path = if let Some(log) = log {
        PathBuf::from(log)
    } else {
        let unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| format!("native call evidence clock: {error}"))?
            .as_millis();
        PathBuf::from(format!(
            r"D:\GTA6\native-call-{}-{unix_ms}.ndjson",
            std::process::id()
        ))
    };
    if !log_path.is_absolute() {
        return Err("SENTINEL_NATIVE_CALL_PATH must be absolute".into());
    }
    sentinel_core::ensure_outside_repo(&log_path)
        .map_err(|error| format!("native call evidence output policy: {error}"))?;
    Ok(Some(Options { log_path, exec }))
}

fn append(
    file: &Mutex<File>,
    evidence: &CallEvidence,
    configured: ExecMode,
) -> std::io::Result<()> {
    // The per-hit evidence owns hit rows; the latest readiness snapshot
    // is only the fallback for observation-only rows, never for a hit.
    let (script_context, thread_id, thread_birth, sequence, captured_qpc) =
        if let Some(hit) = evidence.hit {
            (
                hit.script_context,
                hit.thread_id,
                hit.thread_birth,
                hit.sequence,
                hit.captured_qpc,
            )
        } else {
            let observation = evidence.readiness.observation.unwrap_or_default();
            (
                observation.script_context,
                observation.thread_id,
                observation.thread_birth,
                observation.sequence,
                observation.captured_qpc,
            )
        };
    // Only an actually executed VEH-owned hit may claim hit authority or a
    // live script context; every other row stays observation-only.
    let executed_hit = is_executed_hit(evidence, configured);
    let mode = if executed_hit {
        "veh_owned_hit"
    } else {
        "host_initiated"
    };
    let execution_authority = if executed_hit {
        "\"veh_owned_hit\""
    } else {
        "false"
    };
    let script_context_validity = if executed_hit {
        "hit_live"
    } else {
        "observation_only"
    };
    let (global_before, global_after, global_matches) = global_evidence(evidence);
    let mut file = file.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Only internal enum names and numbers enter this JSON line. No caller text
    // or title contents are interpolated into the evidence format.
    writeln!(
        file,
        "{{\"kind\":\"native_call\",\"mode\":\"{}\",\"selector\":\"0x{:016x}\",\"rva\":{},\"hash\":null,\"native_name\":null,\"status\":{},\"started\":{},\"fault\":{},\"reason\":\"{}\",\"readiness\":\"{:?}\",\"context\":\"{:?}\",\"script_context\":\"0x{:x}\",\"script_context_validity\":\"{}\",\"execution_authority\":{},\"observed_tid\":{},\"thread_birth\":{},\"observation_sequence\":{},\"captured_qpc\":{},\"args\":[],\"arguments_validated\":{},\"raw_return\":{},\"global_before\":{},\"global_after\":{},\"global_matches\":{},\"retained\":{}}}",
        mode,
        evidence.selector,
        evidence.rva.map_or("null".into(), |rva| rva.to_string()),
        evidence.status as i32,
        evidence.started,
        evidence.status as i32 == -5,
        evidence.reason,
        evidence.readiness.reason,
        evidence.readiness.context,
        script_context,
        script_context_validity,
        execution_authority,
        thread_id,
        thread_birth,
        sequence,
        captured_qpc,
        evidence.request_validated,
        evidence.returns.map_or("null".into(), |returns| format!(
            "\"0x{:016x}\"",
            returns[0]
        )),
        json_u32(global_before),
        json_u32(global_after),
        json_opt_bool(global_matches),
        evidence.retained
    )?;
    file.flush()?;
    file.sync_data()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_plugin_abi::managed_native::{NativeCallStatus, GTA6_1_0_2_1_ORIGINAL_SHA256};
    use sentinel_title_tick::native_service::{
        BlockReason, ContextState, OwnedContextObservation, Readiness,
    };

    fn service_image() -> ServiceImage {
        ServiceImage {
            original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
            mapped_original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
            loaded_base: 0x140000000,
            image_size: 0xb06d000,
            saved_tls_index: Some(0),
        }
    }

    fn evidence(started: bool, execution_authority: bool, hit_present: bool) -> CallEvidence {
        let status = if started {
            NativeCallStatus::Ok
        } else {
            NativeCallStatus::NotReady
        };
        CallEvidence {
            selector: sentinel_plugin_host::native_call::explicit_rva_selector(0x03e85810),
            rva: Some(0x03e85810),
            status,
            started,
            reason: "completed_wait",
            returns: started.then_some([7; 8]),
            readiness: Readiness {
                status,
                reason: BlockReason::NoProvenOffVehTickSeam,
                context: ContextState::RecentObservationOnly,
                observation: Some(OwnedContextObservation {
                    thread_id: 17,
                    thread_birth: 23,
                    sequence: 1,
                    captured_qpc: 1000,
                    script_context: 0x10000,
                    tls_index: 0,
                    tls_block: 0x20000,
                    tls_context: 0x30000,
                    tls_owner: 0x40000,
                }),
                boundary_compiled: true,
                execution_authority,
            },
            hit: hit_present.then_some(OwnedContextObservation {
                thread_id: 19,
                thread_birth: 29,
                sequence: 7,
                captured_qpc: 2000,
                script_context: 0x500d,
                tls_index: 0,
                tls_block: 0x21000,
                tls_context: 0x31000,
                tls_owner: 0x41000,
            }),
            global_before: Some(41),
            global_after: Some(42),
            global_matches: Some(false),
            retained: false,
            request_validated: true,
        }
    }

    fn append_text(evidence: &CallEvidence, configured: ExecMode, tag: &str) -> String {
        let path = std::env::temp_dir().join(format!(
            "native-evidence-{tag}-{}.ndjson",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let file = Mutex::new(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap(),
        );
        append(&file, evidence, configured).unwrap();
        drop(file);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        text
    }

    #[test]
    fn native_service_requires_explicit_opt_in() {
        assert!(parse(None, None, None).unwrap().is_none());
        assert!(parse(Some("0".into()), None, None).unwrap().is_none());
        assert!(parse(Some("1".into()), None, None).unwrap().is_some());
        assert!(parse(Some("true".into()), None, None).is_err());
        assert!(parse(Some("1".into()), Some("relative.ndjson".into()), None).is_err());
        assert_eq!(
            parse(Some("1".into()), None, Some("veh_owned_hit".into()))
                .unwrap()
                .unwrap()
                .exec,
            ExecMode::VehOwnedHit
        );
        assert_eq!(
            parse(Some("1".into()), None, None)
                .unwrap()
                .unwrap()
                .exec,
            ExecMode::Refused
        );
    }

    #[test]
    fn exec_env_is_strict_and_defaults_to_refused() {
        use std::ffi::OsStr;
        assert_eq!(parse_exec(None).unwrap(), ExecMode::Refused);
        assert_eq!(ExecMode::default(), ExecMode::Refused);
        for refused in ["refused", "0"] {
            assert_eq!(
                parse_exec(Some(OsStr::new(refused))).unwrap(),
                ExecMode::Refused
            );
        }
        assert_eq!(
            parse_exec(Some(OsStr::new("veh_owned_hit"))).unwrap(),
            ExecMode::VehOwnedHit
        );
        for invalid in [
            "",
            "1",
            "true",
            "veh_owned",
            "VEH_OWNED_HIT",
            "Veh_Owned_Hit",
            " veh_owned_hit",
            "veh_owned_hit ",
            "veh_owned_hit\n",
            "host_initiated",
            "dispatched",
        ] {
            assert!(
                parse_exec(Some(OsStr::new(invalid))).is_err(),
                "{invalid:?} must be refused as an error"
            );
        }
        // Even a disabled service fails closed on a bad or unauthorized mode.
        assert!(parse(None, None, Some("veh_owned".into())).is_err());
        assert!(parse(None, None, Some("veh_owned_hit".into())).is_err());
        assert!(parse(Some("0".into()), None, Some("veh_owned_hit".into())).is_err());
        assert!(parse(Some("1".into()), None, Some("veh_owned_hit".into())).is_ok());
    }

    #[test]
    fn veh_mode_requires_service_and_observer() {
        assert!(validate_exec_mode(ExecMode::VehOwnedHit, true, true).is_ok());
        assert!(validate_exec_mode(ExecMode::VehOwnedHit, true, false).is_err());
        assert!(validate_exec_mode(ExecMode::VehOwnedHit, false, true).is_err());
        assert!(validate_exec_mode(ExecMode::VehOwnedHit, false, false).is_err());
        for service in [false, true] {
            for observer in [false, true] {
                assert!(validate_exec_mode(ExecMode::Refused, service, observer).is_ok());
            }
        }
    }

    #[test]
    fn only_executed_hit_evidence_claims_veh_authority() {
        let hit = evidence(true, true, true);
        assert!(is_executed_hit(&hit, ExecMode::VehOwnedHit));
        assert!(!is_executed_hit(&hit, ExecMode::Refused));
        for row in [
            evidence(true, false, true),
            evidence(true, true, false),
            evidence(false, true, true),
            evidence(false, false, false),
        ] {
            assert!(!is_executed_hit(&row, ExecMode::VehOwnedHit));
        }

        let text = append_text(&hit, ExecMode::VehOwnedHit, "hit");
        assert_eq!(text.lines().count(), 1);
        for field in [
            "\"mode\":\"veh_owned_hit\"",
            "\"execution_authority\":\"veh_owned_hit\"",
            "\"script_context_validity\":\"hit_live\"",
            "\"started\":true",
            // Per-hit observation (0x500d / tid 19), not the readiness
            // snapshot (0x10000 / tid 17).
            "\"script_context\":\"0x500d\"",
            "\"observed_tid\":19",
            "\"global_before\":41",
            "\"global_after\":42",
            "\"global_matches\":false",
        ] {
            assert!(text.contains(field), "missing {field}: {text}");
        }
        assert!(!text.contains("0x10000"), "{text}");

        for (row, configured) in [
            (evidence(true, true, true), ExecMode::Refused),
            (evidence(true, false, true), ExecMode::VehOwnedHit),
            (evidence(true, true, false), ExecMode::VehOwnedHit),
            (evidence(false, true, true), ExecMode::VehOwnedHit),
        ] {
            assert!(!is_executed_hit(&row, configured));
            let text = append_text(&row, configured, "nonhit");
            for field in [
                "\"mode\":\"host_initiated\"",
                "\"execution_authority\":false",
                "\"script_context_validity\":\"observation_only\"",
            ] {
                assert!(text.contains(field), "missing {field}: {text}");
            }
            assert!(!text.contains("veh_owned_hit"), "{text}");
            assert!(!text.contains("hit_live"), "{text}");
        }
    }

    #[test]
    fn app_mode_maps_to_core_execution_mode() {
        assert_eq!(
            core_execution_mode(ExecMode::Refused),
            CoreExecutionMode::Refused
        );
        assert_eq!(
            core_execution_mode(ExecMode::VehOwnedHit),
            CoreExecutionMode::VehOwnedHit
        );
        for expected in [CoreExecutionMode::Refused, CoreExecutionMode::VehOwnedHit] {
            let service = NativeCallService::new(Arc::new(
                TitleNativeSource::with_execution_mode(true, service_image(), expected),
            ));
            assert_eq!(service.execution_mode(), expected);
        }
    }

    #[test]
    fn refused_call_evidence_never_invents_return_or_context_authority() {
        use sentinel_plugin_abi::managed_native::NativeCallV1;
        let source = Arc::new(TitleNativeSource::with_execution_mode(
            true,
            service_image(),
            CoreExecutionMode::Refused,
        ));
        let service = NativeCallService::new(source);
        let mut request = NativeCallV1 {
            native_id: sentinel_plugin_host::native_call::explicit_rva_selector(0x03e85810),
            return_count: 1,
            timeout_milliseconds: 100,
            returns: [0xfeed; 8],
            ..NativeCallV1::default()
        };
        assert_eq!(service.call(&mut request), NativeCallStatus::NotReady);
        let text = append_text(
            &service.take_evidence().0[0],
            ExecMode::Refused,
            "refused",
        );
        assert_eq!(text.lines().count(), 1);
        for field in [
            "\"mode\":\"host_initiated\"",
            "\"hash\":null",
            "\"raw_return\":null",
            "\"execution_authority\":false",
            "\"script_context_validity\":\"observation_only\"",
            "\"global_before\":null",
            "\"global_after\":null",
            "\"global_matches\":null",
            "\"started\":false",
            "\"arguments_validated\":true",
            "\"retained\":false",
        ] {
            assert!(text.contains(field), "missing {field}: {text}");
        }
        assert_eq!(request.returns, [0xfeed; 8]);
    }
}
