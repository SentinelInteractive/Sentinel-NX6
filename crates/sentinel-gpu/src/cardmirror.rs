//! Memory the CPU writes and shaders read at nearly every draw, kept in the
//! card's own memory on hosts without a GPU upload heap.
//!
//! The lists' scratch memory (slot lists, constants filled at submission)
//! and the tables of strides, raw view shifts and pages are written by the
//! CPU alone. With a GPU upload heap (`GPUUploadHeapSupported`, a large BAR)
//! they are mapped in the card's memory. Without one they were upload
//! buffers in the PC's memory, and every shader that read them waited for
//! the bus. Here each is a [`Pair`]: an upload buffer the CPU writes and a
//! buffer in the card's memory the shaders read, brought up to date on the
//! copy queue ahead of the submission that reads it (`crate::host`,
//! `CopyClass::Bind`).
//!
//! `SENTINEL_CARD_TABLES=0` turns it off ([`crate::perf_flags::card_tables`]).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::Host;
use crate::hostmem::Pool;

/// An upload buffer the CPU writes and its twin in the card's memory.
pub(crate) struct Pair {
    pub(crate) staged: ID3D12Resource,
    pub(crate) card: ID3D12Resource,
    /// The upload buffer's mapping.
    pub(crate) data: usize,
    /// The twin's GPU address.
    pub(crate) gpu: u64,
    /// Bytes given back to this count when the pair goes.
    counted: Option<(&'static AtomicU64, u64)>,
}

// SAFETY: D3D12 resources are free-threaded; the mapping is plain memory,
// whose writers keep apart as each user says.
unsafe impl Send for Pair {}
// SAFETY: as above.
unsafe impl Sync for Pair {}

impl Pair {
    /// A pair of `size` bytes, both holding whatever their memory held (the
    /// CPU's rasterizer gives a committed buffer an earlier one's bytes).
    /// `counted`: a count the bytes are in while the pair lives.
    pub(crate) fn new(
        host: &Host,
        size: u64,
        what: &str,
        counted: Option<&'static AtomicU64>,
    ) -> Option<Pair> {
        let card = host.uav_buffer(Pool::Bind, size)?;
        let (staged, data) = host.upload_buffer(Pool::Bind, size)?;
        crate::host::name(&card, || format!("{what}, in the card's memory"));
        crate::host::name(&staged, || format!("{what}, staged"));
        // SAFETY: a live buffer.
        let gpu = unsafe { card.GetGPUVirtualAddress() };
        if let Some(count) = counted {
            count.fetch_add(size, Ordering::Relaxed);
        }
        Some(Pair {
            staged,
            card,
            data: data as usize,
            gpu,
            counted: counted.map(|c| (c, size)),
        })
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        if let Some((count, size)) = self.counted {
            count.fetch_sub(size, Ordering::Relaxed);
        }
    }
}

/// Bytes `[at, at + len)` of a pair to be copied to the card.
pub(crate) struct Part {
    pub(crate) pair: Arc<Pair>,
    pub(crate) at: u64,
    pub(crate) len: u64,
}

/// Dwords a bit of [`Dirty`] stands for.
const GRAIN: usize = 64;
/// Clean grains between two dirty ones that are copied with them rather
/// than splitting the copy.
const GAP: usize = 4;

/// Which dwords of a table were stored since it was last taken. No lock:
/// recording threads mark while a submission takes.
struct Dirty {
    /// Set after a mark, so that a clean table costs one load.
    any: AtomicBool,
    bits: Box<[AtomicU64]>,
    dwords: usize,
}

impl Dirty {
    fn new(dwords: usize) -> Dirty {
        Dirty {
            any: AtomicBool::new(false),
            bits: (0..dwords.div_ceil(GRAIN * 64))
                .map(|_| AtomicU64::new(0))
                .collect(),
            dwords,
        }
    }

    /// Dword `index` was stored. Marked after the store: the locked
    /// instruction also sends the store out of the processor's
    /// write-combining buffer, before a taker can see the mark.
    fn mark(&self, index: usize) {
        let grain = index / GRAIN;
        let Some(word) = self.bits.get(grain / 64) else {
            return;
        };
        word.fetch_or(1 << (grain % 64), Ordering::AcqRel);
        // A mark a taker missed was made after it cleared `any`, and sees
        // that (the taker clears `any` before it looks at the bits).
        if !self.any.load(Ordering::Acquire) {
            self.any.store(true, Ordering::Release);
        }
    }

    /// Every dword is to be copied.
    fn mark_all(&self) {
        for grain in 0..self.dwords.div_ceil(GRAIN) {
            self.bits[grain / 64].fetch_or(1 << (grain % 64), Ordering::Relaxed);
        }
        self.any.store(true, Ordering::Release);
    }

    /// The marked runs as (first dword, dwords), ascending; none marked after.
    fn take(&self) -> Vec<(usize, usize)> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        if !self.any.load(Ordering::Acquire) || !self.any.swap(false, Ordering::AcqRel) {
            return runs;
        }
        // In grains while gathering.
        for (i, word) in self.bits.iter().enumerate() {
            if word.load(Ordering::Relaxed) == 0 {
                continue;
            }
            let mut bits = word.swap(0, Ordering::AcqRel);
            while bits != 0 {
                let grain = i * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                match runs.last_mut() {
                    Some((first, n)) if grain <= *first + *n + GAP => *n = grain + 1 - *first,
                    _ => runs.push((grain, 1)),
                }
            }
        }
        for (first, n) in &mut runs {
            let end = ((*first + *n) * GRAIN).min(self.dwords);
            *first *= GRAIN;
            *n = end - *first;
        }
        runs
    }
}

/// A table of dwords the CPU stores one at a time and shaders read from the
/// card's memory.
pub(crate) struct Mirror {
    pub(crate) pair: Arc<Pair>,
    dirty: Dirty,
}

/// Every live table.
static MIRRORS: Mutex<Vec<Weak<Mirror>>> = Mutex::new(Vec::new());

impl Mirror {
    /// A table of `dwords` zeros; none where the host maps the card's memory
    /// itself, with the switch off, or without the memory for it.
    pub(crate) fn new(host: &Host, dwords: u64, what: &str) -> Option<Arc<Mirror>> {
        if !host.mirrors_bind_memory() {
            return None;
        }
        let pair = Pair::new(host, dwords * 4, what, None)?;
        // SAFETY: a fresh mapping of that many bytes.
        unsafe { std::ptr::write_bytes(pair.data as *mut u8, 0, (dwords * 4) as usize) };
        let mirror = Arc::new(Mirror {
            pair: Arc::new(pair),
            dirty: Dirty::new(dwords as usize),
        });
        // The twin's own bytes are no zeros until a copy makes them so.
        mirror.dirty.mark_all();
        let mut mirrors = MIRRORS.lock().unwrap_or_else(|e| e.into_inner());
        mirrors.retain(|m| m.strong_count() != 0);
        mirrors.push(Arc::downgrade(&mirror));
        Some(mirror)
    }

    /// Dword `index` was stored in the mapping: the next submission's copies
    /// carry it. Called after the store, before a list that reads the dword
    /// is submitted.
    pub(crate) fn stored(&self, index: usize) {
        self.dirty.mark(index);
    }
}

/// What was stored in the tables since the last call, for the copy queue. The
/// copies read the upload buffers as they are when they run: a dword stored
/// again before then is marked again, and copied again.
pub(crate) fn take_tables(parts: &mut Vec<Part>) {
    let mirrors = MIRRORS.lock().unwrap_or_else(|e| e.into_inner());
    for mirror in mirrors.iter().filter_map(Weak::upgrade) {
        for (first, n) in mirror.dirty.take() {
            parts.push(Part {
                pair: mirror.pair.clone(),
                at: first as u64 * 4,
                len: n as u64 * 4,
            });
        }
    }
}

/// A table of `dwords` zeros for shaders to read and the CPU to store in: the
/// buffer shaders read, its GPU address, the mapping, and the mirror to tell
/// of each store if the mapping is of another buffer. In the card's memory
/// where the host can, else an upload buffer.
#[allow(clippy::type_complexity)]
pub(crate) fn table(
    host: &Host,
    dwords: u64,
    what: &str,
) -> Option<(ID3D12Resource, u64, usize, Option<Arc<Mirror>>)> {
    let bytes = dwords * 4;
    let mut made = host.card_mapped_buffer(Pool::Bind, bytes);
    if made.is_none() {
        if let Some(m) = Mirror::new(host, dwords, what) {
            return Some((m.pair.card.clone(), m.pair.gpu, m.pair.data, Some(m)));
        }
        made = host.upload_buffer(Pool::Bind, bytes);
    }
    let (buffer, data) = made?;
    // SAFETY: the buffer's whole mapping; a live buffer.
    let gpu = unsafe {
        std::ptr::write_bytes(data, 0, bytes as usize);
        buffer.GetGPUVirtualAddress()
    };
    crate::host::name(&buffer, || what.to_owned());
    Some((buffer, gpu, data as usize, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_table_gives_nothing_and_a_mark_is_taken_once() {
        let d = Dirty::new(1 << 21);
        assert!(d.take().is_empty());
        d.mark(5);
        d.mark(6);
        assert_eq!(d.take(), [(0, GRAIN)]);
        assert!(d.take().is_empty());
    }

    #[test]
    fn near_marks_join_and_far_marks_do_not() {
        let d = Dirty::new(1 << 21);
        d.mark(0);
        d.mark((GAP + 1) * GRAIN);
        d.mark((GAP + 1 + GAP + 2) * GRAIN);
        assert_eq!(
            d.take(),
            [
                (0, (GAP + 2) * GRAIN),
                ((GAP + 1 + GAP + 2) * GRAIN, GRAIN)
            ]
        );
    }

    #[test]
    fn runs_cross_words_and_stop_at_the_end() {
        let dwords = 64 * GRAIN + GRAIN + 3;
        let d = Dirty::new(dwords);
        d.mark(63 * GRAIN);
        d.mark(64 * GRAIN);
        d.mark(dwords - 1);
        assert_eq!(d.take(), [(63 * GRAIN, dwords - 63 * GRAIN)]);
        // Past the table: nothing to copy, and no panic.
        d.mark(1 << 30);
        assert!(d.take().is_empty());
    }

    #[test]
    fn a_new_table_is_one_whole_copy() {
        for dwords in [1usize, 65, 64 * GRAIN, 1 << 21, (1 << 21) + 3] {
            let d = Dirty::new(dwords);
            d.mark_all();
            assert_eq!(d.take(), [(0, dwords)]);
        }
    }

    #[test]
    fn no_mark_is_lost_to_a_taker() {
        const N: usize = 1 << 16;
        let d = Dirty::new(N);
        let values: Vec<AtomicU64> = (0..N).map(|_| AtomicU64::new(0)).collect();
        let mut seen = vec![0u64; N];
        let done = AtomicU64::new(0);
        std::thread::scope(|s| {
            for t in 0..4usize {
                let (d, values, done) = (&d, &values, &done);
                s.spawn(move || {
                    for i in 0..20_000usize {
                        // Each thread its own dwords, sharing grains.
                        let at = ((i * 7919) % (N / 4)) * 4 + t;
                        values[at].fetch_add(1, Ordering::Relaxed);
                        d.mark(at);
                    }
                    done.fetch_add(1, Ordering::Release);
                });
            }
            loop {
                let last = done.load(Ordering::Acquire) == 4;
                for (first, n) in d.take() {
                    for at in first..first + n {
                        seen[at] = values[at].load(Ordering::Relaxed);
                    }
                }
                if last {
                    break;
                }
            }
        });
        for at in 0..N {
            assert_eq!(seen[at], values[at].load(Ordering::Relaxed), "dword {at}");
        }
    }
}
