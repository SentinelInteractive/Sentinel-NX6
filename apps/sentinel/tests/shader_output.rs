// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

#[path = "../build_support/shader_output.rs"]
mod shader_output;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
const SHADER: &str = "0123456789abcdef.compute.dxil";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let root = std::env::temp_dir().join("opencode");
        fs::create_dir_all(&root).unwrap();
        let tick = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "sentinel-shader-output-{}-{tick}-{id}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn source(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let sources = self.0.join("built");
        fs::create_dir_all(&sources).unwrap();
        let path = sources.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn destination(&self) -> PathBuf {
        self.0.join("shader-replace")
    }

    fn owned(&self) -> PathBuf {
        let dir = self.destination();
        fs::create_dir_all(dir.join(".sentinel-build")).unwrap();
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cargo_build_exposes_compiled_shaders_in_the_runtime_search_path() {
    let out_dir = Path::new(env!("OUT_DIR"));
    let binary = Path::new(env!("CARGO_BIN_EXE_sentinel"));
    let bin = binary.parent().unwrap();
    let beside = bin.join("shader-replace");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let compiled = repo.join("target/shader-replace");
    let fallback = bin
        .parent()
        .and_then(Path::parent)
        .map(|dir| dir.join("shader-replace"));
    let expected = (fallback.as_deref() != Some(compiled.as_path())).then_some(beside);
    assert_eq!(
        shader_output::replacement_dir(out_dir, &compiled).unwrap(),
        expected
    );
    let staged = if let Some(staged) = expected {
        assert!(staged.join(".sentinel-build").is_dir());
        staged
    } else {
        compiled.clone()
    };
    assert!(
        staged.is_dir(),
        "the build must expose replacements in the runtime search path: {}",
        staged.display()
    );

    let mut checked = 0;
    for entry in fs::read_dir(&compiled).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if !matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("dxil" | "views" | "interface")
        ) {
            continue;
        }
        assert_eq!(
            fs::read(staged.join(entry.file_name())).unwrap(),
            fs::read(&path).unwrap(),
            "staged output differs from {}",
            path.display()
        );
        checked += 1;
    }
    assert!(checked > 0, "the build must compile replacement shaders");
}

#[test]
fn discovers_profile_directory_for_custom_targets_and_profiles() {
    let temp = TempDir::new();
    let compiled = temp.0.join("repo/target/shader-replace");
    for (out, expected) in [
        (
            "custom/release/build/sentinel-123/out",
            "custom/release/shader-replace",
        ),
        (
            "custom/x86_64-pc-windows-msvc/diag/build/sentinel-123/out",
            "custom/x86_64-pc-windows-msvc/diag/shader-replace",
        ),
        (
            "custom/tracy/build/sentinel-123/out",
            "custom/tracy/shader-replace",
        ),
    ] {
        assert_eq!(
            shader_output::replacement_dir(&temp.0.join(out), &compiled).unwrap(),
            Some(temp.0.join(expected))
        );
    }
}

#[test]
fn skips_staging_when_runtime_fallback_already_reaches_compiled_output() {
    let temp = TempDir::new();
    let out = temp
        .0
        .join("target/x86_64-pc-windows-msvc/release/build/sentinel-123/out");
    let compiled = temp.0.join("target/shader-replace");
    assert_eq!(
        shader_output::replacement_dir(&out, &compiled).unwrap(),
        None
    );
}

#[test]
fn malformed_out_dir_returns_invalid_input_without_creating_directories() {
    let temp = TempDir::new();
    for out in [
        PathBuf::new(),
        PathBuf::from("relative/release/build/sentinel/out"),
        temp.0.join("release/build/sentinel/not-out"),
        temp.0.join("release/not-build/sentinel/out"),
        temp.0.join("out"),
    ] {
        assert_eq!(
            shader_output::replacement_dir(&out, &temp.0.join("compiled"))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput,
            "{}",
            out.display()
        );
    }
    assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 0);
}

#[test]
fn stages_every_supported_stage_and_companion_as_opaque_bytes() {
    let temp = TempDir::new();
    let mut built = Vec::new();
    for stage in ["compute", "pixel", "vertex", "mesh"] {
        for extension in ["dxil", "views", "interface"] {
            let name = format!("0123456789abcdef.{stage}.{extension}");
            built.push(temp.source(&name, name.as_bytes()));
        }
    }
    let dir = temp.destination();
    assert!(shader_output::stage(&dir, &built).unwrap());
    assert!(dir.join(".sentinel-build").is_dir());
    for source in built {
        assert_eq!(
            fs::read(dir.join(source.file_name().unwrap())).unwrap(),
            fs::read(source).unwrap()
        );
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 13);
    assert_eq!(
        fs::read_dir(dir.join(".sentinel-build")).unwrap().count(),
        0
    );
}

#[test]
fn preserves_unmarked_custom_folders_including_empty_ones() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"built");
    let dir = temp.destination();
    fs::create_dir(&dir).unwrap();
    assert!(!shader_output::stage(&dir, std::slice::from_ref(&source)).unwrap());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    fs::write(dir.join(SHADER), b"custom").unwrap();
    assert!(!shader_output::stage(&dir, &[source]).unwrap());
    assert_eq!(fs::read(dir.join(SHADER)).unwrap(), b"custom");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn refuses_a_file_in_place_of_the_marker() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"built");
    let dir = temp.destination();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(".sentinel-build"), b"custom marker").unwrap();
    assert!(!shader_output::stage(&dir, &[source]).unwrap());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn identical_outputs_preserve_modification_time_but_changed_bytes_replace() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"same");
    let dir = temp.owned();
    let dest = dir.join(SHADER);
    fs::write(&dest, b"same").unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::File::options()
        .write(true)
        .open(&dest)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let before = fs::metadata(&dest).unwrap().modified().unwrap();
    assert!(shader_output::stage(&dir, std::slice::from_ref(&source)).unwrap());
    assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), before);
    fs::write(&source, b"diff").unwrap();
    assert!(shader_output::stage(&dir, &[source]).unwrap());
    assert_eq!(fs::read(&dest).unwrap(), b"diff");
    assert_ne!(fs::metadata(&dest).unwrap().modified().unwrap(), before);
}

#[test]
fn missing_filenames_return_invalid_input_instead_of_panicking() {
    let temp = TempDir::new();
    for source in [
        PathBuf::new(),
        PathBuf::from(".."),
        temp.0.ancestors().last().unwrap().to_owned(),
    ] {
        let result =
            std::panic::catch_unwind(|| shader_output::stage(&temp.destination(), &[source]));
        assert!(result.is_ok(), "a path without a filename must not panic");
        assert_eq!(result.unwrap().unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    assert!(!temp.destination().exists());
}

#[test]
fn invalid_shader_names_are_rejected_before_any_output_is_changed() {
    for invalid in [
        "0123456789abcde.compute.dxil",
        "0123456789abcdef0.compute.dxil",
        "0123456789abcdeg.compute.dxil",
        "0123456789abcdeF.compute.dxil",
        "0123456789abcdef.geometry.dxil",
        "0123456789abcdef.Compute.dxil",
        "0123456789abcdef.compute.hlsl",
        "0123456789abcdef.compute.dxil.part",
        "0123456789abcdef.compute.DXIL",
        "README",
        ".sentinel-build",
    ] {
        let temp = TempDir::new();
        let source = temp.source(SHADER, b"new");
        let invalid = temp.source(invalid, b"invalid");
        let dir = temp.owned();
        fs::write(dir.join(SHADER), b"old").unwrap();
        assert_eq!(
            shader_output::stage(&dir, &[source, invalid])
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(dir.join(SHADER)).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }
}

#[test]
fn duplicate_basenames_are_rejected_before_staging() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"first");
    let other = temp.0.join("elsewhere");
    fs::create_dir(&other).unwrap();
    let duplicate = other.join(SHADER);
    fs::write(&duplicate, b"second").unwrap();
    assert_eq!(
        shader_output::stage(&temp.destination(), &[source, duplicate])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert!(!temp.destination().exists());
}

#[test]
fn missing_sources_and_directories_are_rejected_before_staging() {
    let temp = TempDir::new();
    let missing = temp.0.join(SHADER);
    assert!(shader_output::stage(&temp.destination(), std::slice::from_ref(&missing)).is_err());
    assert!(!temp.destination().exists());
    fs::create_dir(&missing).unwrap();
    assert!(shader_output::stage(&temp.destination(), &[missing]).is_err());
    assert!(!temp.destination().exists());
}

#[test]
fn replacing_hardlinked_outputs_keeps_the_external_file_intact() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"new");
    let victim = temp.0.join("victim");
    fs::write(&victim, b"old").unwrap();
    let dir = temp.owned();
    fs::hard_link(&victim, dir.join(SHADER)).unwrap();
    assert!(shader_output::stage(&dir, &[source]).unwrap());
    assert_eq!(fs::read(dir.join(SHADER)).unwrap(), b"new");
    assert_eq!(fs::read(victim).unwrap(), b"old");
}

#[test]
fn temporary_files_stay_in_the_marker_and_are_removed_after_rename_failure() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"new");
    let dir = temp.owned();
    let marker = dir.join(".sentinel-build");
    fs::write(marker.join(SHADER), b"pre-existing temporary file").unwrap();
    let dest = dir.join(SHADER);
    fs::write(&dest, b"old").unwrap();
    // A non-delete-sharing handle on Windows forces rename to fail after the temp is written.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&dest)
            .unwrap();
        assert!(shader_output::stage(&dir, std::slice::from_ref(&source)).is_err());
        drop(held);
        assert_eq!(fs::read(&dest).unwrap(), b"old");
        assert_eq!(
            fs::read(marker.join(SHADER)).unwrap(),
            b"pre-existing temporary file"
        );
        assert_eq!(fs::read_dir(&marker).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }
    assert!(shader_output::stage(&dir, &[source]).unwrap());
    assert_eq!(fs::read(&dest).unwrap(), b"new");
    assert_eq!(
        fs::read(marker.join(SHADER)).unwrap(),
        b"pre-existing temporary file"
    );
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
}

#[cfg(windows)]
fn directory_link(target: &Path, link: &Path) {
    let result = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "junction setup: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(unix)]
fn directory_link(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn refuses_linked_destination_and_marker_directories() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"new");
    let outside = temp.0.join("outside");
    fs::create_dir_all(outside.join(".sentinel-build")).unwrap();
    let linked = temp.0.join("linked");
    directory_link(&outside, &linked);
    assert!(!shader_output::stage(&linked, std::slice::from_ref(&source)).unwrap());
    assert!(!outside.join(SHADER).exists());
    let dir = temp.destination();
    fs::create_dir(&dir).unwrap();
    directory_link(&outside, &dir.join(".sentinel-build"));
    assert!(!shader_output::stage(&dir, &[source]).unwrap());
    assert!(!dir.join(SHADER).exists());
}

#[test]
fn refuses_staging_through_linked_ancestors() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"new");
    let outside = temp.0.join("outside");
    fs::create_dir(&outside).unwrap();
    let linked = temp.0.join("linked");
    directory_link(&outside, &linked);
    assert!(!shader_output::stage(&linked.join("shader-replace"), &[source]).unwrap());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn linked_source_ancestors_return_an_error_before_staging() {
    let temp = TempDir::new();
    let source = temp.source(SHADER, b"new");
    let linked = temp.0.join("linked");
    directory_link(source.parent().unwrap(), &linked);
    assert_eq!(
        shader_output::stage(&temp.destination(), &[linked.join(SHADER)])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert!(!temp.destination().exists());
    assert_eq!(fs::read(source).unwrap(), b"new");
}

#[test]
fn refuses_linked_source_and_destination_files() -> io::Result<()> {
    let temp = TempDir::new();
    let victim = temp.0.join("victim");
    fs::write(&victim, b"victim")?;
    let link = temp.0.join(SHADER);
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&victim, &link)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, &link)?;
    assert!(shader_output::stage(&temp.destination(), &[link]).is_err());
    assert!(!temp.destination().exists());
    let source = temp.source(SHADER, b"new");
    let dir = temp.owned();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&victim, dir.join(SHADER))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, dir.join(SHADER))?;
    assert!(shader_output::stage(&dir, &[source]).is_err());
    assert_eq!(fs::read(victim)?, b"victim");
    Ok(())
}

#[cfg(windows)]
#[test]
fn unpaired_utf16_filename_is_rejected_without_panicking() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    let temp = TempDir::new();
    let source = temp.0.join(OsString::from_wide(&[0xd800]));
    let result = std::panic::catch_unwind(|| shader_output::stage(&temp.destination(), &[source]));
    assert!(result.is_ok());
    assert_eq!(result.unwrap().unwrap_err().kind(), ErrorKind::InvalidInput);
    assert!(!temp.destination().exists());
}
