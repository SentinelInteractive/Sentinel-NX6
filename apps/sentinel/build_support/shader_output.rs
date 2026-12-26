// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from skuza-oss/vodka, commit ad61e45734ef790fe2de3f16e425eb566e48fc2d,
// apps/larp/build_support/shader_output.rs and build.rs (stage_replacements).
// Modified for Sentinel's marker, Cargo output discovery and checked file staging.

use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_PART: AtomicU64 = AtomicU64::new(0);

pub fn replacement_dir(cargo_out: &Path, compiled: &Path) -> io::Result<Option<PathBuf>> {
    if !cargo_out.is_absolute()
        || cargo_out.file_name().is_none_or(|name| name != "out")
        || cargo_out
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err(invalid(
            "expected an absolute Cargo OUT_DIR ending in build/<package>/out",
        ));
    }
    let bin = cargo_out
        .ancestors()
        .nth(2)
        .filter(|p| p.ends_with("build"))
        .and_then(Path::parent)
        .filter(|p| p.file_name().is_some())
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidInput,
                "cannot locate Cargo profile directory",
            )
        })?;
    if bin.ancestors().nth(2) == compiled.parent() {
        return Ok(None);
    }
    Ok(Some(bin.join("shader-replace")))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points can redirect writes too.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn linked_ancestor(path: &Path) -> io::Result<bool> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if linked(&metadata) => return Ok(true),
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn owned(dir: &Path, marker: &Path) -> io::Result<bool> {
    for path in [dir, marker] {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() && !linked(&metadata) => (),
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn output_name(source: &Path) -> io::Result<&str> {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("replacement output has no UTF-8 filename"))?;
    let (stem, extension) = name
        .rsplit_once('.')
        .ok_or_else(|| invalid("replacement output has no extension"))?;
    let (hash, stage) = stem
        .split_once('.')
        .ok_or_else(|| invalid("replacement output has no shader stage"))?;
    if hash.len() != 16
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || !matches!(stage, "compute" | "pixel" | "vertex" | "mesh")
        || !matches!(extension, "dxil" | "views" | "interface")
    {
        return Err(invalid(
            "expected <16 lowercase hex>.<compute|pixel|vertex|mesh>.<dxil|views|interface>",
        ));
    }
    Ok(name)
}

fn part_file(marker: &Path) -> io::Result<(fs::File, PathBuf)> {
    for _ in 0..128 {
        let id = NEXT_PART.fetch_add(1, Ordering::Relaxed);
        let path = marker.join(format!("stage-{}-{id}.part", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "cannot allocate a shader staging file",
    ))
}

/// Only update a folder created by this build. The loader scans regular
/// files, so keep temporary files inside the marker directory.
pub fn stage(dir: &Path, built: &[PathBuf]) -> io::Result<bool> {
    let mut names = HashSet::new();
    for source in built {
        if !names.insert(output_name(source)?) {
            return Err(invalid("duplicate replacement output filename"));
        }
        if linked_ancestor(source)? || !fs::symlink_metadata(source)?.is_file() {
            return Err(invalid(
                "replacement output must be a regular file without symlinks",
            ));
        }
    }
    if dir.components().any(|part| part == Component::ParentDir) {
        return Err(invalid(
            "replacement destination must not contain parent directory components",
        ));
    }
    if linked_ancestor(dir)? {
        return Ok(false);
    }
    let marker = dir.join(".sentinel-build");
    if fs::symlink_metadata(dir).is_ok() && !owned(dir, &marker)? {
        return Ok(false);
    }
    // Check every destination before updating any files in an existing pack.
    for name in &names {
        match fs::symlink_metadata(dir.join(name)) {
            Ok(metadata) if linked(&metadata) || !metadata.is_file() => {
                return Err(invalid(
                    "replacement destination must be a regular file without symlinks",
                ));
            }
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    match fs::create_dir(dir) {
        Ok(()) => fs::create_dir(&marker)?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if !owned(dir, &marker)? {
                return Ok(false);
            }
        }
        Err(e) => return Err(e),
    }
    for source in built {
        let name = output_name(source)?;
        let dest = dir.join(name);
        let bytes = fs::read(source)?;
        match fs::read(&dest) {
            Ok(current) if current == bytes => continue,
            Ok(_) => (),
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let (mut file, part) = part_file(&marker)?;
        let written = file.write_all(&bytes);
        drop(file);
        if let Err(error) = written.and_then(|()| fs::rename(&part, &dest)) {
            let _ = fs::remove_file(&part);
            return Err(error);
        }
    }
    Ok(true)
}
