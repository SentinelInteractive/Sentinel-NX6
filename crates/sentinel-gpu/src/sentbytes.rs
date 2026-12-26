//! What of a buffer object changed since its bytes last went up.
//!
//! The title says only that a write lock on an object closed, not which bytes
//! it wrote, so the whole object went up at each close (`crate::bufobj`): in
//! runs of builds `165bd41` and `d2ee190` some 16 MB a frame, much the same
//! whatever was drawn, on the copy queue every submission waits for. Here the
//! PC keeps the bytes that last went up to an object's copy, and a close sends
//! the runs that differ from them.
//!
//! **Why that is all of it.** The copy holds what was sent to it and nothing
//! else: the card never writes an object of the class (one that shaders or
//! copies write leaves it and gets another copy), and the sends to one copy
//! run in the order they were queued. So where the title's bytes equal the
//! kept ones, the copy has them. The bytes sent are the kept ones, read from
//! title memory once, so what is kept is what went up even while another
//! thread writes the object.
//!
//! An object is kept from its second close on, while [`MOST`] has room. One
//! whose closes mostly change it goes whole again for a while
//! ([`Sent::weigh`]).
//!
//! `SENTINEL_OBJECT_DIFF=1` turns it on ([`crate::perf_flags::object_diff`]).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Bytes compared at once; a run is a number of these, but for the last.
const BLOCK: usize = 256;
/// Unchanged bytes between two runs that go up with them rather than split
/// the copy.
const GAP: usize = 1024;
/// Runs sent at most: over it, wider gaps are closed.
const RUNS: usize = 32;
/// The least bytes of an object worth keeping: a copy costs about as much.
const LEAST: usize = 4096;
/// The most bytes kept for all objects.
const MOST: u64 = 128 << 20;
/// After this many closes in a row that changed most of the object, it goes
/// whole for [`REST`] closes.
const POOR: u32 = 4;
const REST: u32 = 256;

/// Bytes kept now.
static KEPT: AtomicU64 = AtomicU64::new(0);

/// Since the last frame line: closes compared, their objects' bytes, the
/// bytes of them sent, closes that sent nothing; closes sent whole, and their
/// bytes.
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// The report's line, per frame (`crate::host`).
pub(crate) fn line(frames: f64) {
    let [compared, looked, sent, same, whole, bytes] =
        COUNTS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    tracing::info!(
        "object uploads: frames={frames:.0} compared={compared:.1} compared_mb={:.3} changed_mb={:.3} \
         unchanged={same:.1} whole={whole:.1} whole_mb={:.3} kept_mb={:.1}",
        looked / 1e6,
        sent / 1e6,
        bytes / 1e6,
        KEPT.load(Relaxed) as f64 / 1e6,
    );
}

/// A run of an object's bytes: where it starts, and its length.
pub(crate) type Run = (usize, usize);

/// What last went up to one object's copy. Behind a lock of the copy's own,
/// held from the reading of the title's bytes to the queueing of what goes
/// up, so that the sends of one copy are queued in the order their bytes were
/// read.
pub(crate) struct Sent {
    /// Empty while the object is not kept.
    bytes: Vec<u8>,
    /// Closes to go whole before the object is kept.
    skip: u32,
    /// Comparisons in a row that found most of it changed.
    poor: u32,
}

impl Sent {
    pub(crate) const fn new() -> Sent {
        Sent {
            bytes: Vec::new(),
            skip: 1,
            poor: 0,
        }
    }

    /// The whole object, `len` bytes, is to go up: memory of its size where it
    /// is to be kept from now on. The caller reads the title's bytes into it
    /// and sends those.
    pub(crate) fn keep(&mut self, len: usize) -> Option<&mut [u8]> {
        COUNTS[4].fetch_add(1, Relaxed);
        COUNTS[5].fetch_add(len as u64, Relaxed);
        self.forget();
        if len < LEAST {
            return None;
        }
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        if KEPT.fetch_add(len as u64, Relaxed) + len as u64 > MOST {
            KEPT.fetch_sub(len as u64, Relaxed);
            return None;
        }
        self.bytes = vec![0; len];
        Some(&mut self.bytes)
    }

    /// The runs of the `len` bytes at `title` that differ from what last went
    /// up, now kept in their place ([`Sent::kept`]). `None` where nothing is
    /// kept to compare with: the whole object is to go up.
    ///
    /// # Safety
    ///
    /// `[title, title + len)` is readable for the call; other threads may
    /// write it meanwhile.
    pub(crate) unsafe fn changed(&mut self, title: *const u8, len: usize) -> Option<Vec<Run>> {
        if self.bytes.len() != len || len == 0 {
            return None;
        }
        let mut runs: Vec<Run> = Vec::new();
        for at in (0..len).step_by(BLOCK) {
            let n = BLOCK.min(len - at);
            let kept = &mut self.bytes[at..at + n];
            // SAFETY: inside the caller's range and the kept bytes.
            unsafe {
                if same(title.add(at), kept.as_ptr(), n) {
                    continue;
                }
                std::ptr::copy_nonoverlapping(title.add(at), kept.as_mut_ptr(), n);
            }
            match runs.last_mut() {
                Some((from, l)) if at - (*from + *l) <= GAP => *l = at + n - *from,
                _ => runs.push((at, n)),
            }
        }
        let mut gap = GAP;
        while runs.len() > RUNS {
            gap *= 4;
            runs.dedup_by(|next, last| {
                let near = next.0 - (last.0 + last.1) <= gap;
                if near {
                    last.1 = next.0 + next.1 - last.0;
                }
                near
            });
        }
        let sent: usize = runs.iter().map(|r| r.1).sum();
        for (count, n) in COUNTS.iter().zip([1, len, sent, usize::from(sent == 0)]) {
            count.fetch_add(n as u64, Relaxed);
        }
        self.poor = if sent > len / 4 * 3 { self.poor + 1 } else { 0 };
        Some(runs)
    }

    /// The bytes that last went up (or do so now).
    pub(crate) fn kept(&self) -> &[u8] {
        &self.bytes
    }

    /// Once what a comparison found is queued: an object most of which
    /// changed at each of its last closes is not worth comparing, and goes
    /// whole for the next [`REST`].
    pub(crate) fn weigh(&mut self) {
        if self.poor >= POOR {
            self.forget();
            self.poor = 0;
            self.skip = REST;
        }
    }

    /// What was to go up did not, or the copy holds other bytes: the next
    /// close sends the whole object.
    pub(crate) fn forget(&mut self) {
        KEPT.fetch_sub(self.bytes.len() as u64, Relaxed);
        self.bytes = Vec::new();
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        self.forget();
    }
}

/// Whether the `len` bytes at `a` and at `b` are the same.
///
/// # Safety
///
/// Both ranges are readable.
#[cfg(target_arch = "x86_64")]
unsafe fn same(a: *const u8, b: *const u8, len: usize) -> bool {
    use std::arch::x86_64::*;
    let mut at = 0;
    // SAFETY: loads inside the caller's ranges.
    unsafe {
        while at + 64 <= len {
            let differ = |i: usize| {
                _mm_xor_si128(
                    _mm_loadu_si128(a.add(at + i).cast()),
                    _mm_loadu_si128(b.add(at + i).cast()),
                )
            };
            let any = _mm_or_si128(
                _mm_or_si128(differ(0), differ(16)),
                _mm_or_si128(differ(32), differ(48)),
            );
            if _mm_movemask_epi8(_mm_cmpeq_epi8(any, _mm_setzero_si128())) != 0xffff {
                return false;
            }
            at += 64;
        }
        (at..len).all(|i| a.add(i).read_volatile() == b.add(i).read())
    }
}

/// As above.
///
/// # Safety
///
/// Both ranges are readable.
#[cfg(not(target_arch = "x86_64"))]
unsafe fn same(a: *const u8, b: *const u8, len: usize) -> bool {
    // SAFETY: inside the caller's ranges.
    (0..len).all(|i| unsafe { a.add(i).read_volatile() == b.add(i).read() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kept from the close after the first.
    fn kept(title: &[u8]) -> Sent {
        let mut sent = Sent::new();
        assert!(sent.keep(title.len()).is_none(), "one close is no habit");
        sent.keep(title.len()).unwrap().copy_from_slice(title);
        sent
    }

    fn changed(sent: &mut Sent, title: &[u8]) -> Option<Vec<Run>> {
        // SAFETY: a slice.
        unsafe { sent.changed(title.as_ptr(), title.len()) }
    }

    #[test]
    fn nothing_kept_goes_whole_and_nothing_changed_sends_nothing() {
        let title = vec![7u8; 10_000];
        assert!(changed(&mut Sent::new(), &title).is_none());
        let mut sent = kept(&title);
        assert_eq!(changed(&mut sent, &title), Some(vec![]));
        sent.forget();
        assert!(changed(&mut sent, &title).is_none());
    }

    #[test]
    fn small_objects_are_never_kept() {
        let mut sent = Sent::new();
        for _ in 0..10 {
            assert!(sent.keep(LEAST - 1).is_none());
        }
    }

    #[test]
    fn single_bytes_are_found_wherever_they_lie() {
        let len = 5 * BLOCK + 77;
        for at in 0..len {
            let mut title = vec![0u8; len.max(LEAST)];
            let mut sent = kept(&title);
            title[at] = 1;
            let from = at / BLOCK * BLOCK;
            assert_eq!(changed(&mut sent, &title), Some(vec![(from, BLOCK)]));
            assert_eq!(sent.kept(), title);
        }
        // In a last block that is a short one.
        let mut title = vec![0u8; LEAST + 77];
        let mut sent = kept(&title);
        title[LEAST + 76] = 1;
        assert_eq!(changed(&mut sent, &title), Some(vec![(LEAST, 77)]));
    }

    #[test]
    fn near_runs_join_and_far_ones_do_not() {
        let mut title = vec![0u8; 64 << 10];
        let mut sent = kept(&title);
        title[0] = 1;
        title[BLOCK + GAP] = 1;
        title[40_000] = 1;
        let far = 40_000 / BLOCK * BLOCK;
        assert_eq!(
            changed(&mut sent, &title),
            Some(vec![(0, 2 * BLOCK + GAP), (far, BLOCK)])
        );
    }

    /// A card's copy given only the runs, against the title's bytes, over
    /// closes that change some, none or all of them.
    #[test]
    fn the_runs_alone_keep_a_copy_whole() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for len in [LEAST, LEAST + 1, 100_003, 1 << 20] {
            let mut title: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut sent = kept(&title);
            let mut copy = title.clone();
            for round in 0..60 {
                for _ in 0..[0, 1, 3, 200][round % 4] {
                    let at = next(len);
                    let n = (1 + next(3000)).min(len - at);
                    let value = next(256) as u8;
                    title[at..at + n].fill(value);
                }
                let runs = changed(&mut sent, &title).unwrap();
                assert!(runs.len() <= RUNS);
                for pair in runs.windows(2) {
                    assert!(pair[0].0 + pair[0].1 < pair[1].0);
                }
                for (at, n) in runs {
                    copy[at..at + n].copy_from_slice(&sent.kept()[at..at + n]);
                }
                assert!(copy == title, "{len} bytes, round {round}");
            }
        }
    }

    #[test]
    fn an_object_that_always_changes_rests() {
        let mut title = vec![0u8; 8192];
        let mut sent = kept(&title);
        for close in 1..=POOR {
            assert!(!sent.kept().is_empty());
            title.fill(close as u8);
            assert_eq!(changed(&mut sent, &title), Some(vec![(0, 8192)]));
            sent.weigh();
        }
        assert!(changed(&mut sent, &title).is_none());
        for _ in 0..REST {
            assert!(sent.keep(8192).is_none());
        }
        assert!(sent.keep(8192).is_some());
    }
}