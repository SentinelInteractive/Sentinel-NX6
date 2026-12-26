//! Exact epoch snapshots for guarded memory. Colliding slots only invalidate
//! additional spans; no digest is used as evidence that bytes are unchanged.

use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const REGION: usize = 1 << 20;
const MAX_REGIONS: usize = 16;

#[derive(Clone, Copy)]
pub(crate) struct Stamp {
    entries: [(usize, u64); MAX_REGIONS],
    len: usize,
}

pub(crate) struct RegionEpochs<const N: usize> {
    slots: [AtomicU64; N],
}

impl<const N: usize> RegionEpochs<N> {
    pub(crate) const fn new() -> Self {
        assert!(N >= MAX_REGIONS);
        Self {
            slots: [const { AtomicU64::new(0) }; N],
        }
    }

    pub(crate) fn bump(&self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let first = start / REGION;
        let count = ((end - 1) / REGION - first + 1).min(N);
        for region in first..first + count {
            // Saturation permanently disables reuse of this slot instead of
            // allowing an old generation to reappear after wraparound.
            let _ = self.slots[region % N].fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                Some(n.saturating_add(1))
            });
        }
    }

    pub(crate) fn capture(&self, start: usize, end: usize) -> Option<Stamp> {
        if start >= end {
            return None;
        }
        let first = start / REGION;
        let count = (end - 1) / REGION - first + 1;
        if count > MAX_REGIONS {
            return None;
        }
        let mut stamp = Stamp {
            entries: [(0, 0); MAX_REGIONS],
            len: count,
        };
        for (i, region) in (first..first + count).enumerate() {
            let slot = region % N;
            let epoch = self.slots[slot].load(Ordering::Acquire);
            if epoch == u64::MAX {
                return None;
            }
            stamp.entries[i] = (slot, epoch);
        }
        Some(stamp)
    }

    pub(crate) fn matches(&self, stamp: &Stamp) -> bool {
        stamp.entries[..stamp.len].iter().all(|&(slot, epoch)| {
            epoch != u64::MAX && self.slots[slot].load(Ordering::Acquire) == epoch
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_and_unrelated_regions_keep_the_snapshot() {
        let epochs = RegionEpochs::<64>::new();
        let stamp = epochs.capture(7, 99).unwrap();
        assert!(epochs.matches(&stamp));
        epochs.bump(REGION * 3, REGION * 3 + 1);
        assert!(epochs.matches(&stamp));
        epochs.bump(98, 99);
        assert!(!epochs.matches(&stamp));
    }

    #[test]
    fn range_boundaries_and_slot_collisions_invalidate() {
        let epochs = RegionEpochs::<64>::new();
        let stamp = epochs.capture(REGION - 1, REGION + 1).unwrap();
        epochs.bump(REGION, REGION + 1);
        assert!(!epochs.matches(&stamp));
        let stamp = epochs.capture(0, 1).unwrap();
        epochs.bump(64 * REGION, 64 * REGION + 1);
        assert!(!epochs.matches(&stamp));
    }

    #[test]
    fn empty_oversized_and_exhausted_snapshots_fall_back() {
        let epochs = RegionEpochs::<64>::new();
        assert!(epochs.capture(9, 9).is_none());
        assert!(epochs.capture(0, REGION * (MAX_REGIONS + 1)).is_none());
        epochs.slots[0].store(u64::MAX - 1, Ordering::Release);
        let stamp = epochs.capture(0, 1).unwrap();
        epochs.bump(0, 1);
        assert!(!epochs.matches(&stamp));
        epochs.bump(0, 1);
        assert!(epochs.capture(0, 1).is_none());
    }

    #[test]
    fn completed_concurrent_writes_never_match_an_old_snapshot() {
        let epochs = RegionEpochs::<64>::new();
        let stamp = epochs.capture(0, REGION * 2).unwrap();
        std::thread::scope(|s| {
            for region in 0..2 {
                let epochs = &epochs;
                s.spawn(move || {
                    for _ in 0..1000 {
                        epochs.bump(region * REGION, region * REGION + 1);
                    }
                });
            }
        });
        assert!(!epochs.matches(&stamp));
        assert!(epochs.matches(&epochs.capture(0, REGION * 2).unwrap()));
    }
}
