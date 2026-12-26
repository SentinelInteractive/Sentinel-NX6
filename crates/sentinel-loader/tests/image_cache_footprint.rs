#![allow(unexpected_cfgs)]

#[cfg(not(footprint_baseline))]
#[path = "../src/image_cache.rs"]
mod image_cache;
#[cfg(footprint_baseline)]
#[path = "fixtures/image_cache_eager.rs"]
mod image_cache;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

#[derive(Clone, Copy, Default, Debug)]
struct Counts {
    enabled: bool,
    live: usize,
    peak: usize,
    allocations: usize,
}

thread_local! {
    static COUNTS: Cell<Counts> = const { Cell::new(Counts {
        enabled: false, live: 0, peak: 0, allocations: 0,
    }) };
}

struct Counted;

fn change(added: usize, removed: usize) {
    let _ = COUNTS.try_with(|cell| {
        let mut c = cell.get();
        if c.enabled {
            c.live = c
                .live
                .checked_sub(removed)
                .expect("allocation escaped measurement")
                + added;
            c.peak = c.peak.max(c.live);
            c.allocations += usize::from(added > 0);
            cell.set(c);
        }
    });
}

unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            change(layout.size(), 0);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            change(layout.size(), 0);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        change(0, layout.size());
        unsafe { System.dealloc(p, layout) };
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(p, layout, size) };
        if !next.is_null() {
            change(size, layout.size());
        }
        next
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

fn measured(f: impl FnOnce() -> bool) -> (bool, Counts) {
    COUNTS.with(|c| {
        c.set(Counts {
            enabled: true,
            ..Counts::default()
        })
    });
    let value = f();
    let counts = COUNTS.with(|c| {
        let v = c.get();
        c.set(Counts::default());
        v
    });
    (value, counts)
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::var_os("SENTINEL_FOOTPRINT_TMP")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target/night-footprint/fixtures"));
        std::fs::create_dir_all(&root).unwrap();
        Self(PathBuf::from(root).join(format!("{name}-{}.bin", std::process::id())))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn startup_cache_comparison_has_bounded_peak_and_releases_each_cycle() {
    let file = Fixture::new("startup");
    let bytes = vec![0x5a; 120_181_760];
    std::fs::write(&file.0, &bytes).unwrap();
    for cycle in 0..3 {
        let (equal, counts) = measured(|| image_cache::matches_file(&file.0, &bytes));
        println!(
            "FOOTPRINT cycle={cycle} bytes={} equal={equal} peak={} retained={} allocations={}",
            bytes.len(),
            counts.peak,
            counts.live,
            counts.allocations
        );
        assert!(equal);
        assert_eq!(counts.live, 0);
        if cfg!(footprint_baseline) {
            assert_eq!(
                counts.peak, 120_181_760,
                "baseline must observe the whole-image allocation"
            );
        } else {
            assert!(
                counts.peak <= 65_536,
                "whole cached image was allocated: {counts:?}"
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // A leaked read handle would conflict with this new handle's exclusive sharing.
            let exclusive = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&file.0)
                .expect("comparison file handle must be released");
            drop(exclusive);
        }
        std::fs::remove_file(&file.0).unwrap();
        let (equal, failed) = measured(|| image_cache::matches_file(&file.0, &bytes));
        assert!(!equal);
        assert_eq!(failed.live, 0);
        std::fs::write(&file.0, &bytes).unwrap();
    }
}

#[test]
fn cache_equality_rejects_corruption_length_changes_and_missing_files() {
    let file = Fixture::new("equality");
    let expected = vec![0x79; 131_073];
    for at in [0, 65_535, 65_536, 131_072] {
        let mut corrupt = expected.clone();
        corrupt[at] ^= 1;
        std::fs::write(&file.0, corrupt).unwrap();
        assert!(
            !image_cache::matches_file(&file.0, &expected),
            "offset {at}"
        );
    }
    std::fs::write(&file.0, &expected[..expected.len() - 1]).unwrap();
    assert!(!image_cache::matches_file(&file.0, &expected));
    let mut longer = expected.clone();
    longer.push(0);
    std::fs::write(&file.0, longer).unwrap();
    assert!(!image_cache::matches_file(&file.0, &expected));
    std::fs::write(&file.0, &expected).unwrap();
    assert!(image_cache::matches_file(&file.0, &expected));
    std::fs::remove_file(&file.0).unwrap();
    assert!(!image_cache::matches_file(&file.0, &expected));
}

#[test]
fn cache_equality_accepts_empty_and_chunk_boundary_lengths() {
    let file = Fixture::new("boundaries");
    for len in [0, 1, 65_535, 65_536, 65_537, 131_072] {
        let bytes = vec![0x31; len];
        std::fs::write(&file.0, &bytes).unwrap();
        assert!(image_cache::matches_file(&file.0, &bytes), "length {len}");
    }
}
