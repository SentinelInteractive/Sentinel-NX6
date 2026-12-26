//! Rule #1, enforced at runtime: game-derived data never lands in the repo.
//!
//! Everything Sentinel AMD produces from the user's files (converted assets,
//! prepared images, shader caches, crash dumps) is as much "from the game"
//! as the files themselves. Every tool that writes such output must call
//! [`ensure_outside_repo`] on the destination first.
//!
//! Missing-path resolution and regression cases adapted from skuza-oss/vodka,
//! `crates/larp-core/src/policy.rs` at ad61e45734ef790fe2de3f16e425eb566e48fc2d
//! (GPL-3.0-or-later). Adapted for Sentinel AMD on 2026-12-12.

use std::path::{Component, Path, PathBuf};

/// Marker file at the root of the source tree.
pub const ROOT_MARKER: &str = ".sentinel-root";

/// The source tree this binary was compiled from.
fn compiled_workspace_root() -> PathBuf {
    // crates/sentinel-core -> workspace root
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error(
        "refusing to use {path} for game-derived data: it is inside the Sentinel AMD source tree \
         ({root}). Keep game files, caches and outputs outside the repository"
    )]
    InsideRepo { path: PathBuf, root: PathBuf },
    #[error("cannot resolve {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Returns `Ok` only if `path` is outside every Sentinel AMD source tree.
///
/// `path` does not have to exist yet. Two checks are made:
/// 1. it is not below the source tree this binary was built from;
/// 2. none of its ancestors contains the [`ROOT_MARKER`] file (catches
///    other clones/copies of the repository).
pub fn ensure_outside_repo(path: &Path) -> Result<(), PolicyError> {
    let resolved = resolve(path)?;

    if let Ok(root) = std::fs::canonicalize(compiled_workspace_root())
        && root.join(ROOT_MARKER).is_file()
        && resolved.starts_with(&root)
    {
        return Err(PolicyError::InsideRepo {
            path: path.to_path_buf(),
            root,
        });
    }

    for ancestor in resolved.ancestors() {
        if ancestor.join(ROOT_MARKER).is_file() {
            return Err(PolicyError::InsideRepo {
                path: path.to_path_buf(),
                root: ancestor.to_path_buf(),
            });
        }
    }
    Ok(())
}

/// Canonicalizes the longest existing prefix of `path` and re-appends the
/// rest, so that paths which do not exist yet can still be compared.
fn resolve(path: &Path) -> Result<PathBuf, PolicyError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| PolicyError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .join(path)
    };

    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(mut out) => {
                // A parent step can bring us back to an existing directory.
                // Follow links there before checking the resulting ancestors.
                let mut recheck = false;
                for component in rest.into_iter().rev() {
                    if component == Component::ParentDir {
                        out.pop();
                        recheck = true;
                    } else {
                        out.push(component);
                        if recheck {
                            match out.canonicalize() {
                                Ok(canon) => out = canon,
                                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                                    recheck = false
                                }
                                Err(source) => return Err(PolicyError::Io { path: out, source }),
                            }
                        }
                    }
                }
                return Ok(out);
            }
            // file_name() omits a final .. after a missing directory.
            Err(source) => match (existing.parent(), existing.components().next_back()) {
                (Some(parent), Some(last)) => {
                    rest.push(last);
                    existing = parent;
                }
                _ => {
                    return Err(PolicyError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PolicyError, ROOT_MARKER, ensure_outside_repo, resolve};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "sentinel-policy-{}-{stamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(std::fs::canonicalize(path).unwrap())
        }

        fn marked_tree(&self) -> PathBuf {
            let root = self.0.join("copy");
            std::fs::create_dir_all(root.join("child")).unwrap();
            std::fs::write(root.join(ROOT_MARKER), b"").unwrap();
            root
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // PathBuf::join collapses .. on verbatim Windows paths before resolve sees it.
    fn with_tail(root: &Path, tail: &str) -> PathBuf {
        let mut raw = root.as_os_str().to_os_string();
        raw.push(std::path::MAIN_SEPARATOR_STR);
        raw.push(tail.replace('/', std::path::MAIN_SEPARATOR_STR));
        raw.into()
    }

    fn assert_inside(path: &Path, expected_root: &Path) {
        match ensure_outside_repo(path) {
            Err(PolicyError::InsideRepo {
                path: reported,
                root,
            }) => {
                assert_eq!(reported, path);
                assert_eq!(root, expected_root);
            }
            result => panic!("expected {path:?} inside {expected_root:?}, got {result:?}"),
        }
    }

    #[cfg(any(unix, windows))]
    fn link_directory(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_dir(target, link);
        match result {
            Ok(()) => true,
            // A Windows host without Developer Mode or link privileges cannot run this case.
            #[cfg(windows)]
            Err(err) if err.raw_os_error() == Some(1314) => {
                eprintln!("symlink test unavailable: {err}");
                false
            }
            Err(err) => panic!("cannot link {link:?} to {target:?}: {err}"),
        }
    }

    #[test]
    fn compiled_tree_rejects_existing_and_missing_paths() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = std::fs::canonicalize(here.join("../..")).unwrap();
        for path in [
            here.to_path_buf(),
            here.join("src/policy.rs"),
            here.join("not/there/yet"),
            here.join("../../target/cache"),
        ] {
            assert_inside(&path, &root);
        }
    }

    #[test]
    fn outside_paths_are_allowed_existing_or_missing() {
        let scratch = Scratch::new();
        std::fs::write(scratch.0.join("existing.txt"), b"").unwrap();
        for path in [
            scratch.0.clone(),
            scratch.0.join("existing.txt"),
            scratch.0.join("not/there/yet"),
        ] {
            ensure_outside_repo(&path).unwrap();
        }
    }

    #[test]
    fn copied_tree_marker_rejects_existing_and_missing_paths() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        for path in [
            root.clone(),
            root.join("child"),
            root.join("target/cache/ab"),
        ] {
            assert_inside(&path, &root);
        }
        ensure_outside_repo(&scratch.0.join("copy-beside/cache")).unwrap();
    }

    #[test]
    fn directory_named_like_marker_does_not_mark_a_tree() {
        let scratch = Scratch::new();
        std::fs::create_dir(scratch.0.join(ROOT_MARKER)).unwrap();
        ensure_outside_repo(&scratch.0.join("cache")).unwrap();
    }

    #[test]
    fn parent_after_missing_directory_can_end_at_existing_root() {
        let scratch = Scratch::new();
        let path = with_tail(&scratch.0, "missing/..");
        assert_eq!(resolve(&path).unwrap(), scratch.0);
        ensure_outside_repo(&path).unwrap();
    }

    #[test]
    fn parent_after_missing_directory_preserves_a_missing_ancestor() {
        let scratch = Scratch::new();
        for tail in ["missing/deeper/..", "missing/deeper/../cache"] {
            let path = with_tail(&scratch.0, tail);
            let expected = if tail.ends_with("cache") {
                scratch.0.join("missing/cache")
            } else {
                scratch.0.join("missing")
            };
            assert_eq!(resolve(&path).unwrap(), expected);
            ensure_outside_repo(&path).unwrap();
        }
    }

    #[test]
    fn parent_after_missing_directory_preserves_a_missing_marked_descendant() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        assert_inside(&with_tail(&root, "missing/deeper/.."), &root);
        assert_inside(&with_tail(&root, "missing/deeper/../cache"), &root);
    }

    #[test]
    fn multiple_parents_after_missing_directories_keep_the_marker() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        assert_inside(&with_tail(&root, "missing/deeper/../.."), &root);
    }

    #[test]
    fn parents_after_missing_directories_can_leave_a_marked_tree() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        let path = with_tail(&root, "missing/../../cache");
        assert_eq!(resolve(&path).unwrap(), scratch.0.join("cache"));
        ensure_outside_repo(&path).unwrap();
    }

    #[test]
    fn parent_after_missing_directory_can_enter_a_marked_tree() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        assert_inside(&with_tail(&scratch.0, "missing/../copy/cache"), &root);
    }

    #[test]
    fn current_directory_steps_preserve_missing_tail_components() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        let path = with_tail(&root, "missing/./cache");
        assert_eq!(resolve(&path).unwrap(), root.join("missing/cache"));
        assert_inside(&path, &root);
    }

    #[test]
    fn relative_missing_paths_are_resolved_against_current_directory() {
        let current = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let missing = format!("sentinel-policy-missing-{}", std::process::id());
        assert!(!current.join(&missing).exists());
        let path = Path::new(&missing).join("../src/policy.rs");
        assert_eq!(
            resolve(&path).unwrap(),
            std::fs::canonicalize(current.join("src/policy.rs")).unwrap()
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn existing_symlink_prefix_follows_its_target_before_parent_steps() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        let alias = scratch.0.join("alias");
        if !link_directory(&root.join("child"), &alias) {
            return;
        }
        assert_inside(&with_tail(&alias, "cache"), &root);
        assert_inside(&with_tail(&alias, "../cache"), &root);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn existing_symlink_can_leave_a_marked_tree() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        let outside = scratch.0.join("outside");
        std::fs::create_dir_all(outside.join("child")).unwrap();
        let alias = root.join("alias");
        if !link_directory(&outside.join("child"), &alias) {
            return;
        }
        for tail in ["cache", "../cache"] {
            ensure_outside_repo(&with_tail(&alias, tail)).unwrap();
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn symlinks_after_missing_directory_reenter_marked_tree() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        if !link_directory(&root.join("child"), &scratch.0.join("alias")) {
            return;
        }
        assert_inside(&with_tail(&scratch.0, "missing/../alias/cache"), &root);
        assert_inside(&with_tail(&scratch.0, "missing/../alias/../cache"), &root);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn recanonicalization_resumes_after_another_missing_parent_pair() {
        let scratch = Scratch::new();
        let root = scratch.marked_tree();
        std::fs::create_dir(scratch.0.join("outside")).unwrap();
        if !link_directory(&scratch.0.join("outside"), &scratch.0.join("first"))
            || !link_directory(&root.join("child"), &scratch.0.join("outside/second"))
        {
            return;
        }
        assert_inside(
            &with_tail(&scratch.0, "missing/../first/not-there/../second/cache"),
            &root,
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn recanonicalization_errors_are_reported_instead_of_allowing_output() {
        let scratch = Scratch::new();
        let alias = scratch.0.join("loop");
        if !link_directory(Path::new("loop"), &alias) {
            return;
        }
        match ensure_outside_repo(&with_tail(&scratch.0, "missing/../loop/cache")) {
            Err(PolicyError::Io { path, source }) => {
                assert_eq!(path, alias);
                assert_ne!(source.kind(), std::io::ErrorKind::NotFound);
            }
            result => panic!("expected a symlink loop error, got {result:?}"),
        }
    }
}
