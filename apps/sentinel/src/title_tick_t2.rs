//! Explicit opt-in boundary for the resident, read-only T2 observer.

use anyhow::{Context, Result, ensure};
use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) struct Options {
    pub log_path: PathBuf,
    pub arm_path: PathBuf,
}

impl Options {
    pub fn from_env() -> Result<Option<Self>> {
        Self::parse(
            std::env::var_os("SENTINEL_TITLE_TICK_T2"),
            std::env::var_os("SENTINEL_TITLE_TICK_T2_LOG"),
            std::env::var_os("SENTINEL_TITLE_TICK_T2_ARM_FILE"),
        )
    }

    fn parse(
        flag: Option<OsString>,
        log: Option<OsString>,
        arm: Option<OsString>,
    ) -> Result<Option<Self>> {
        if flag.as_deref() != Some(std::ffi::OsStr::new("1")) {
            return Ok(None);
        }
        let log_path = PathBuf::from(log.context("T2 requires SENTINEL_TITLE_TICK_T2_LOG")?);
        let arm_path = PathBuf::from(arm.context("T2 requires SENTINEL_TITLE_TICK_T2_ARM_FILE")?);
        ensure!(
            log_path.is_absolute() && arm_path.is_absolute(),
            "T2 log and arm paths must be absolute"
        );
        ensure!(log_path != arm_path, "T2 log and arm paths must differ");
        ensure!(!log_path.exists(), "T2 log must be a fresh path");
        ensure!(
            !arm_path.exists(),
            "T2 arm file must not exist at installation"
        );
        Ok(Some(Self { log_path, arm_path }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_is_inert_even_with_incomplete_paths() {
        for flag in [None, Some("0"), Some("true"), Some(" 1"), Some("1 ")] {
            assert!(
                Options::parse(flag.map(Into::into), None, None)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn enabled_requires_both_paths() {
        assert!(Options::parse(Some("1".into()), None, None).is_err());
        assert!(Options::parse(Some("1".into()), Some("relative.ndjson".into()), None).is_err());
    }

    #[test]
    fn rejects_relative_and_same_paths() {
        assert!(
            Options::parse(
                Some("1".into()),
                Some("relative.ndjson".into()),
                Some("arm".into())
            )
            .is_err()
        );
        let path = std::env::temp_dir().join("sentinel-t2-same-path-test");
        assert!(
            Options::parse(
                Some("1".into()),
                Some(path.clone().into()),
                Some(path.into())
            )
            .is_err()
        );
    }

    #[test]
    fn requires_fresh_paths_and_accepts_explicit_opt_in() {
        let root = std::env::temp_dir().join(format!(
            "sentinel-t2-options-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let log = root.join("observe.ndjson");
        let arm = root.join("observe.arm");
        let parse = || {
            Options::parse(
                Some("1".into()),
                Some(log.clone().into()),
                Some(arm.clone().into()),
            )
        };
        let options = parse().unwrap().unwrap();
        assert_eq!(options.log_path, log);
        assert_eq!(options.arm_path, arm);
        std::fs::write(&log, b"existing evidence").unwrap();
        assert!(parse().is_err());
        std::fs::remove_file(&log).unwrap();
        std::fs::write(&arm, b"").unwrap();
        assert!(parse().is_err());
        std::fs::remove_file(&arm).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
