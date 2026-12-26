//! The cache comparison expression in windows.rs at 7491072, measured by the same workload.
use std::path::Path;

pub(crate) fn matches_file(path: &Path, bytes: &[u8]) -> bool {
    std::fs::read(path).is_ok_and(|existing| existing == bytes)
}
