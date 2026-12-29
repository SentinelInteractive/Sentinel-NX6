//! Lightweight CPU timers for compute-related layer hot paths
//! (`SENTINEL_COMPUTE_PROFILE` set and not 0).
//!
//! Each [`span`] adds one call and its wall time to its slot; [`amount`] adds
//! a count for the call (entries scanned, slots walked). [`report`] prints
//! and resets the sums alongside the card-times report.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

pub(crate) const HEAP_STRUCTURES: usize = 0;
pub(crate) const WALKS_BOUND: usize = 1;
pub(crate) const WALKS_UNBUILT: usize = 2;
pub(crate) const SHADOW_WRITING: usize = 3;
pub(crate) const STAND_RETAKE: usize = 4;
/// The part of [`STAND_RETAKE`] that writes the changed list anew.
pub(crate) const STAND_RETAKE_PUT: usize = 5;

const N: usize = 6;
const NAMES: [&str; N] = [
    "rt::heap_structures",
    "rt::walks_bound",
    "rt::walks_unbuilt",
    "shadow::writing",
    "draw::stand_retake",
    "draw::stand_retake, writing the list",
];
static CALLS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static NS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static MAX_NS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static AMOUNT: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("SENTINEL_COMPUTE_PROFILE").is_ok_and(|v| !v.is_empty() && v != "0")
    })
}

pub(crate) struct Span {
    idx: usize,
    start: Option<Instant>,
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            let ns = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            CALLS[self.idx].fetch_add(1, Ordering::Relaxed);
            NS[self.idx].fetch_add(ns, Ordering::Relaxed);
            MAX_NS[self.idx].fetch_max(ns, Ordering::Relaxed);
        }
    }
}

#[inline]
pub(crate) fn span(idx: usize) -> Span {
    Span {
        idx,
        start: on().then(Instant::now),
    }
}

#[inline]
pub(crate) fn amount(idx: usize, n: u64) {
    if on() {
        AMOUNT[idx].fetch_add(n, Ordering::Relaxed);
    }
}

pub(crate) fn report(frames: f64) {
    if !on() {
        return;
    }
    let frames = frames.max(1.0);
    let mut parts = Vec::new();
    for idx in 0..N {
        let calls = CALLS[idx].swap(0, Ordering::Relaxed);
        let ns = NS[idx].swap(0, Ordering::Relaxed);
        let max_ns = MAX_NS[idx].swap(0, Ordering::Relaxed);
        let amount = AMOUNT[idx].swap(0, Ordering::Relaxed);
        if calls == 0 && ns == 0 {
            continue;
        }
        let ms = ns as f64 / 1e6 / frames;
        let avg_us = ns as f64 / 1e3 / calls.max(1) as f64;
        parts.push(format!(
            "{}: {:.2} calls/frame, {:.3} ms/frame, avg {:.2} us, max {:.2} us, amount/frame {:.1}",
            NAMES[idx],
            calls as f64 / frames,
            ms,
            avg_us,
            max_ns as f64 / 1e3,
            amount as f64 / frames,
        ));
    }
    if !parts.is_empty() {
        tracing::info!(
            "compute profile (SENTINEL_COMPUTE_PROFILE), per frame over {frames:.0} frames: {}",
            parts.join("; ")
        );
    }
}
