//! Whole-page write history. Address striping follows skuza-oss/vodka
//! 0f331e0875b1fec4acfb663a098a4d4bd7bc0fdc (GPL-3.0-or-later).
//! A transaction holds all overlapping stripes from before GetWriteWatch's
//! destructive reset until its answer has been published to the page history.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

const SHARDS: usize = 64;
const STRIPE_PAGES: usize = 1024;

struct Shard {
    written: BTreeMap<usize, u64>,
    found: Vec<usize>,
}

pub(crate) struct PageJournal {
    shards: [RwLock<Shard>; SHARDS],
    waits: [AtomicU64; 2],
}

fn selected(first: usize, last: usize) -> [bool; SHARDS] {
    let mut used = [false; SHARDS];
    if first < last {
        let a = first / STRIPE_PAGES;
        let b = (last - 1) / STRIPE_PAGES;
        if b - a >= SHARDS - 1 {
            used.fill(true);
        } else {
            for stripe in a..=b {
                used[stripe % SHARDS] = true;
            }
        }
    }
    used
}

impl PageJournal {
    pub(crate) const fn new() -> Self {
        Self {
            shards: [const {
                RwLock::new(Shard {
                    written: BTreeMap::new(),
                    found: Vec::new(),
                })
            }; SHARDS],
            waits: [const { AtomicU64::new(0) }; 2],
        }
    }

    fn waited(&self, started: std::time::Instant) {
        let us = started.elapsed().as_micros() as u64;
        self.waits[0].fetch_add(us, Relaxed);
        if us >= 100 {
            self.waits[1].fetch_add(1, Relaxed);
        }
    }

    fn write(&self, i: usize) -> RwLockWriteGuard<'_, Shard> {
        match self.shards[i].try_write() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let started = std::time::Instant::now();
                let held = self.shards[i].write().unwrap_or_else(|e| e.into_inner());
                self.waited(started);
                held
            }
        }
    }

    fn shared(&self, i: usize) -> RwLockReadGuard<'_, Shard> {
        match self.shards[i].try_read() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let started = std::time::Instant::now();
                let held = self.shards[i].read().unwrap_or_else(|e| e.into_inner());
                self.waited(started);
                held
            }
        }
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn take_waits(&self) -> [u64; 2] {
        self.waits.each_ref().map(|w| w.swap(0, Relaxed))
    }

    pub(crate) fn transaction(&self, first: usize, last: usize) -> Transaction<'_> {
        let used = selected(first, last);
        // Every caller locks in shard order, including ranges wrapping shard 63.
        let held = std::array::from_fn(|i| used[i].then(|| self.write(i)));
        let scratch = used.iter().position(|&selected| selected);
        let single = (first < last && first / STRIPE_PAGES == (last - 1) / STRIPE_PAGES)
            .then_some(first / STRIPE_PAGES % SHARDS);
        Transaction {
            held,
            scratch,
            single,
        }
    }

    pub(crate) fn read(&self, first: usize, last: usize) -> Vec<(usize, u64)> {
        if first < last && first / STRIPE_PAGES == (last - 1) / STRIPE_PAGES {
            return self
                .shared(first / STRIPE_PAGES % SHARDS)
                .written
                .range(first..last)
                .map(|(&p, &w)| (p, w))
                .collect();
        }
        let used = selected(first, last);
        let held: [_; SHARDS] = std::array::from_fn(|i| used[i].then(|| self.shared(i)));
        let mut out: Vec<_> = held
            .iter()
            .flatten()
            .flat_map(|s| s.written.range(first..last).map(|(&p, &w)| (p, w)))
            .collect();
        out.sort_unstable_by_key(|&(p, _)| p);
        out
    }

    pub(crate) fn busy(&self) -> bool {
        self.shards
            .iter()
            .any(|s| matches!(s.try_write(), Err(std::sync::TryLockError::WouldBlock)))
    }
}

pub(crate) struct Transaction<'a> {
    held: [Option<RwLockWriteGuard<'a, Shard>>; SHARDS],
    scratch: Option<usize>,
    single: Option<usize>,
}

impl Transaction<'_> {
    pub(crate) fn found(&mut self, count: usize) -> &mut Vec<usize> {
        let found = &mut self.held[self.scratch.expect("nonempty query")]
            .as_mut()
            .expect("locked scratch stripe")
            .found;
        found.resize(count.max(found.len()), 0);
        found
    }

    pub(crate) fn record(&mut self, pages: impl IntoIterator<Item = usize>, now: u64) {
        for page in pages {
            let shard = self.held[page / STRIPE_PAGES % SHARDS]
                .as_mut()
                .expect("locked page stripe");
            let written = shard.written.entry(page).or_default();
            *written = (*written).max(now);
        }
    }

    pub(crate) fn record_found(&mut self, count: usize, page_bytes: usize, now: u64) {
        let mut previous = usize::MAX;
        for i in 0..count {
            let page = self.found(0)[i] / page_bytes;
            if page != previous {
                self.record([page], now);
                previous = page;
            }
        }
    }

    pub(crate) fn snapshot(&self, first: usize, last: usize) -> Vec<(usize, u64)> {
        if let Some(i) = self.single {
            return self.held[i]
                .as_ref()
                .expect("locked page stripe")
                .written
                .range(first..last)
                .map(|(&p, &w)| (p, w))
                .collect();
        }
        let mut out: Vec<_> = self
            .held
            .iter()
            .flatten()
            .flat_map(|s| s.written.range(first..last).map(|(&p, &w)| (p, w)))
            .collect();
        out.sort_unstable_by_key(|&(p, _)| p);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_crossing_stripes_is_sorted_and_preserves_outside_writes() {
        let log = PageJournal::new();
        let first = STRIPE_PAGES - 2;
        let last = 2 * STRIPE_PAGES + 2;
        let mut tx = log.transaction(first, last);
        tx.record([last - 1, first, STRIPE_PAGES, last], 7);
        tx.record([first], 8);
        assert_eq!(
            tx.snapshot(first, last),
            [(first, 8), (STRIPE_PAGES, 7), (last - 1, 7)]
        );
        drop(tx);
        assert_eq!(log.read(last, last + 1), [(last, 7)]);
    }

    #[test]
    fn wraparound_stripes_lock_each_shard_once() {
        let log = PageJournal::new();
        let last = (SHARDS + 3) * STRIPE_PAGES;
        let mut tx = log.transaction(0, last);
        tx.record([0, SHARDS * STRIPE_PAGES, last - 1], 11);
        assert_eq!(
            tx.snapshot(0, last),
            [(0, 11), (SHARDS * STRIPE_PAGES, 11), (last - 1, 11)]
        );
        assert_eq!(tx.snapshot(last, last), []);
    }

    #[test]
    fn unrelated_writer_and_parallel_readers_progress_while_a_stripe_is_busy() {
        let log = PageJournal::new();
        let mut held = log.transaction(0, 1);
        held.record([0], 1);
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut tx = log.transaction(STRIPE_PAGES, STRIPE_PAGES + 1);
                    tx.record([STRIPE_PAGES], 2);
                })
                .join()
                .unwrap();
            let (sent, received) = std::sync::mpsc::channel();
            for _ in 0..4 {
                let sent = sent.clone();
                let log = &log;
                scope.spawn(move || {
                    sent.send(log.read(STRIPE_PAGES, STRIPE_PAGES + 1)).unwrap();
                });
            }
            for _ in 0..4 {
                assert_eq!(
                    received
                        .recv_timeout(std::time::Duration::from_secs(2))
                        .unwrap(),
                    [(STRIPE_PAGES, 2)]
                );
            }
        });
    }

    #[test]
    fn overlapping_transactions_publish_before_the_next_reset() {
        let log = PageJournal::new();
        std::thread::scope(|scope| {
            let mut tx = log.transaction(0, 2);
            let next = scope.spawn(|| {
                let mut tx = log.transaction(1, 3);
                assert_eq!(tx.snapshot(1, 3), [(1, 3)]);
                tx.record([2], 4);
            });
            tx.record([1], 3);
            drop(tx);
            next.join().unwrap();
        });
        assert_eq!(log.read(0, 3), [(1, 3), (2, 4)]);
    }

    #[test]
    fn empty_ranges_and_unwind_release_transaction_storage() {
        let log = PageJournal::new();
        assert_eq!(log.read(1, 1), []);
        let _ = std::panic::catch_unwind(|| {
            let mut tx = log.transaction(0, 1);
            tx.record([0], 6);
            panic!("unwind a page query");
        });
        assert_eq!(log.read(0, 1), [(0, 6)]);
    }

    #[test]
    fn kernel_answer_deduplicates_subpages_and_keeps_history_after_reuse() {
        let log = PageJournal::new();
        let mut tx = log.transaction(0, 3);
        tx.found(4)[..4].copy_from_slice(&[0, 4096, 65536, 65536 + 4096]);
        tx.record_found(4, 65536, 10);
        assert_eq!(tx.snapshot(0, 3), [(0, 10), (1, 10)]);
        drop(tx);
        assert!(!log.busy());
        let mut tx = log.transaction(0, 3);
        tx.found(0);
        tx.record_found(0, 65536, 11);
        assert_eq!(tx.snapshot(0, 3), [(0, 10), (1, 10)]);
    }
}
