//! The title's views of its physical pages, as the runtime maps them
//! (`sentinel_hle` xmem: each allocation of physical pages a section, each
//! mapping a view of consecutive pages of it): which title memory views
//! show now ([`shown`], what makes it readable in place), and which other
//! addresses show the same bytes ([`aliases_of_block`], for the write
//! guards).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

struct Views {
    /// By address: bytes, the section's handle, the offset in it.
    views: BTreeMap<usize, (usize, usize, u64)>,
    /// By section bytes, one 64 KiB block at a time (section, offset): the
    /// addresses of the views' blocks that show them. The title maps the
    /// same physical pages at more than one address (Bink's video planes:
    /// once for the GPU, once 0x600000000 lower for its decoder), and the
    /// write guards must guard every address a block shows at
    /// ([`aliases_of_block`]).
    by_bytes: BTreeMap<(usize, u64), BTreeSet<usize>>,
}

static VIEWS: RwLock<Views> = RwLock::new(Views {
    views: BTreeMap::new(),
    by_bytes: BTreeMap::new(),
});

/// The unit of [`Views::by_bytes`]: the write guards' block.
const ALIAS_BLOCK: usize = 64 << 10;

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct MappedCache(Option<(u64, usize, usize)>);

impl MappedCache {
    fn put(&mut self, generation: u64, start: usize, end: usize) {
        self.0 = (generation != u64::MAX && generation % 2 == 0)
            .then_some((generation, start, end));
    }

    fn holds(&self, generation: u64, start: usize, end: usize) -> bool {
        self.0.is_some_and(|(g, a, b)| {
            g == generation && a <= start && start < end && end <= b
        })
    }
}

fn changed() {
    let _ = GENERATION.fetch_update(Ordering::AcqRel, Ordering::Acquire,
        |n| Some(n.saturating_add(1)));
}

impl Views {
    /// Adds (or, with `add` false, removes) the blocks of the view at `at`
    /// to [`Views::by_bytes`]. Views not aligned to blocks are left out.
    fn index(&mut self, at: usize, (len, section, offset): (usize, usize, u64), add: bool) {
        if at % ALIAS_BLOCK != 0 || offset % ALIAS_BLOCK as u64 != 0 {
            return;
        }
        for i in 0..len / ALIAS_BLOCK {
            let key = (section, offset + (i * ALIAS_BLOCK) as u64);
            let address = at + i * ALIAS_BLOCK;
            if add {
                self.by_bytes.entry(key).or_default().insert(address);
            } else if let Some(set) = self.by_bytes.get_mut(&key) {
                set.remove(&address);
                if set.is_empty() {
                    self.by_bytes.remove(&key);
                }
            }
        }
    }
}

/// The other addresses (block starts) whose views show the same section
/// bytes as the block at `block` (a block start), if a view holds it.
pub(crate) fn aliases_of_block(block: usize) -> Vec<usize> {
    let v = views();
    let Some((&base, &(_, section, offset))) = v
        .views
        .range(..=block)
        .next_back()
        .filter(|(b, w)| **b + w.0 > block)
    else {
        return Vec::new();
    };
    let key = (section, offset + (block - base) as u64);
    v.by_bytes
        .get(&key)
        .map(|set| set.iter().copied().filter(|&a| a != block).collect())
        .unwrap_or_default()
}

fn views() -> std::sync::RwLockReadGuard<'static, Views> {
    VIEWS.read().unwrap_or_else(|e| e.into_inner())
}

/// The runtime mapped `[at, at + len)` as a view of `section` from
/// `offset` on. Call after [`crate::title_memory_remapped`] of the range.
pub fn title_memory_view(at: usize, len: usize, section: usize, offset: u64) {
    {
        let mut v = VIEWS.write().unwrap_or_else(|e| e.into_inner());
        changed();
        if let Some(old) = v.views.insert(at, (len, section, offset)) {
            v.index(at, old, false);
        }
        v.index(at, (len, section, offset), true);
        changed();
    }
    // Writable from now on: guarded blocks at other addresses of these
    // bytes are noted written (`crate::watch`; not under our lock, which
    // the guards take after their own).
    crate::watch::views_mapped(at, len);
}

/// What `[at, at + len)` showed is gone ([`crate::title_memory_remapped`]):
/// the views that touch it are forgotten (the runtime tells again those it
/// maps anew).
pub(crate) fn views_gone(at: usize, len: usize) {
    let mut v = VIEWS.write().unwrap_or_else(|e| e.into_inner());
    if v.views.is_empty() {
        return;
    }
    changed();
    let end = at.saturating_add(len);
    let first = v
        .views
        .range(..=at)
        .next_back()
        .filter(|(base, view)| *base + view.0 > at)
        .map(|(base, _)| *base);
    let gone: Vec<usize> = first
        .into_iter()
        .chain(
            v.views
                .range(at.saturating_add(1)..end)
                .map(|(base, _)| *base),
        )
        .collect();
    for base in gone {
        if let Some(view) = v.views.remove(&base) {
            v.index(base, view, false);
        }
    }
    changed();
}

/// Whether views the runtime mapped show every byte of `[at, at + len)`
/// now (`crate::safecopy::read`: what makes a step's source readable
/// in place). Holds only while the caller excludes changes of the mapping
/// over the range (`crate::watch::title_memory_reading_now`).
pub(crate) fn shown(at: usize, len: usize) -> bool {
    let Some(end) = at.checked_add(len.max(1)) else { return false; };
    thread_local! {
        static CACHE: std::cell::RefCell<MappedCache> = std::cell::RefCell::default();
    }
    let generation = GENERATION.load(Ordering::Acquire);
    if CACHE.with(|cache| cache.borrow().holds(generation, at, end))
        && GENERATION.load(Ordering::Acquire) == generation {
        return true;
    }
    let v = views();
    let Some((&base, &(bytes, ..))) = v
        .views
        .range(..=at)
        .next_back()
        .filter(|(base, view)| *base + view.0 > at)
    else {
        return false;
    };
    let mut reached = base + bytes;
    while reached < end {
        let Some(&(bytes, ..)) = v.views.get(&reached) else {
            return false;
        };
        reached += bytes;
    }
    CACHE.with(|cache| cache.borrow_mut().put(GENERATION.load(Ordering::Acquire), base, reached));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_cache_never_crosses_a_hole_or_survives_a_generation() {
        let mut cache = MappedCache::default();
        cache.put(4, 100, 200);
        assert!(cache.holds(4, 110, 190));
        assert!(!cache.holds(6, 110, 190));
        assert!(!cache.holds(5, 110, 190));
        assert!(!cache.holds(4, 99, 190));
        assert!(!cache.holds(4, 110, 201));
        cache.put(u64::MAX, 100, 200);
        assert!(!cache.holds(u64::MAX, 100, 200));
    }
}
