//! External check: run the PowerShell title-tick log verifier against a
//! synthetic producer log with explicit evidence-kind expectations.

pub(super) fn verify_producer_log(ndjson: &str) {
    #[cfg(windows)]
    windows_impl::verify(ndjson);
    #[cfg(not(windows))]
    {
        let _ = ndjson;
        eprintln!("skipping external title-tick verifier check: Windows-only (requires pwsh)");
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitStatus, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const TIMEOUT: Duration = Duration::from_secs(30);
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Run {
        status: ExitStatus,
        stdout: String,
        stderr: String,
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let tmp = std::env::temp_dir();
            let opencode = tmp.join("opencode");
            let root = if opencode.is_dir() { opencode } else { tmp };
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!(
                "sentinel-title-tick-verifier-{}-{nanos}-{n}",
                std::process::id()
            ));
            fs::create_dir(&dir).unwrap_or_else(|e| panic!("creating {}: {e}", dir.display()));
            Self(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn verify(ndjson: &str) {
        assert!(!ndjson.trim().is_empty(), "producer log is empty");
        let temp = TempDir::new();
        let log = temp.path("producer.ndjson");
        let mut text = String::from(ndjson);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        fs::write(&log, &text).unwrap_or_else(|e| panic!("writing {}: {e}", log.display()));

        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/title-tick/Verify-TitleTickLog.ps1");
        assert!(script.is_file(), "verifier not found: {}", script.display());

        let accepted = run(&script, &log, "SyntheticFake", &temp);
        assert_eq!(
            accepted.status.code(),
            Some(0),
            "SyntheticFake run must exit 0\nstdout:\n{}\nstderr:\n{}",
            accepted.stdout,
            accepted.stderr
        );
        assert_verdict(
            &accepted,
            "SYNTHETIC_RECORDS_CONSISTENT",
            &["RECORDS_CONSISTENT", "SYNTHETIC_RECORDS_INCONSISTENT"],
        );

        let refused = run(&script, &log, "LiveProposed", &temp);
        assert_eq!(
            refused.status.code(),
            Some(1),
            "LiveProposed run on a synthetic log must exit 1 (fail-closed refusal)\nstdout:\n{}\nstderr:\n{}",
            refused.stdout,
            refused.stderr
        );
        assert_verdict(
            &refused,
            "SYNTHETIC_RECORDS_INCONSISTENT",
            &["SYNTHETIC_RECORDS_CONSISTENT", "RECORDS_CONSISTENT"],
        );
        assert!(
            refused
                .stdout
                .contains("FAIL: evidence kind mismatch: -ExpectedEvidenceKind LiveProposed"),
            "refusal must report the evidence-kind mismatch\nstdout:\n{}\nstderr:\n{}",
            refused.stdout,
            refused.stderr
        );
    }

    fn run(script: &Path, log: &Path, kind: &str, temp: &TempDir) -> Run {
        let out_path = temp.path(&format!("{kind}.stdout.txt"));
        let err_path = temp.path(&format!("{kind}.stderr.txt"));
        let out = File::create(&out_path).expect("creating verifier stdout file");
        let err = File::create(&err_path).expect("creating verifier stderr file");
        let mut child = Command::new("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(script)
            .args(["-LogPath"])
            .arg(log)
            .args(["-ExpectedEvidenceKind", kind])
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .spawn()
            .expect("spawning pwsh: verifier requires PowerShell 7 on PATH");
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            match child.try_wait().expect("polling pwsh verifier") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("pwsh verifier timed out after {TIMEOUT:?} ({kind})");
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        Run {
            status,
            stdout: fs::read_to_string(&out_path).expect("reading verifier stdout"),
            stderr: fs::read_to_string(&err_path).expect("reading verifier stderr"),
        }
    }

    fn assert_verdict(run: &Run, verdict: &str, forbidden: &[&str]) {
        let dump = || format!("stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
        assert!(
            run.stdout.lines().any(|line| line == verdict),
            "missing exact verdict {verdict:?}\n{}",
            dump()
        );
        for line in forbidden {
            assert!(
                !run.stdout.lines().any(|l| l == *line),
                "unexpected verdict {line:?}\n{}",
                dump()
            );
        }
        for needle in [
            "EVIDENCE_KIND=SYNTHETIC_FAKE",
            "T2_STATUS=NOT_RUN_UNPROVEN",
            "T3_STATUS=NOT_RUN_UNPROVEN",
            "T4_STATUS=NOT_RUN_UNPROVEN",
        ] {
            assert!(
                run.stdout.contains(needle),
                "missing {needle:?}\n{}",
                dump()
            );
        }
    }
}
