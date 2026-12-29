//! How often a table's list repeats one the same command list has built
//! (`SENTINEL_CARD_TIMES` only): what a store of built lists, or of their
//! entries, could save `crate::draw`'s `State::stand`. Counts alone; nothing
//! is reused from here.

use std::cell::RefCell;
use std::hash::{BuildHasher, Hash};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Why a transient list was not built from the list of the fill before.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Fresh {
    /// It was.
    Carried,
    /// No list stood at the root slot when the fill was bound.
    NoneBefore,
    /// The list before was of another layout.
    Layout,
    /// A staged slot moved since.
    Moved,
    /// Another part, host list, live serial, view heap or shape.
    Other,
}

const KINDS: usize = 5;
/// What an entry's word is, as `crate::draw`'s `Own` numbers it.
const OWNS: usize = 4;

/// Lists by [`Fresh`], and those of them with the layout and the records of a
/// list built before in the command list.
static LISTS: [[AtomicU64; 2]; KINDS] = [const { [const { AtomicU64::new(0) }; 2] }; KINDS];
/// Entries found anew by what their word is, and those of them whose record
/// was looked up before in the command list for the same class.
static ENTRIES: [[AtomicU64; 2]; OWNS] = [const { [const { AtomicU64::new(0) }; 2] }; OWNS];

#[derive(Default)]
struct Had {
    /// What the words found stand under: a repeat under another is none.
    under: [u64; 5],
    lists: crate::host::FastSet<u64>,
    records: crate::host::FastSet<u64>,
}

thread_local! {
    static HAD: RefCell<Had> = RefCell::default();
}

fn hash(of: impl Hash) -> u64 {
    // (One state for the process: hashes are compared across calls.)
    static STATE: std::sync::OnceLock<std::hash::RandomState> = std::sync::OnceLock::new();
    STATE.get_or_init(Default::default).hash_one(of)
}

/// A transient list was built. `entries`: its entries found anew, each with
/// its class, its record and what its word is.
pub(crate) fn built(
    under: [u64; 5],
    fresh: Fresh,
    layout: u64,
    records: &[Option<[u64; 4]>],
    entries: impl Iterator<Item = (u32, Option<[u64; 4]>, usize)>,
) {
    HAD.with_borrow_mut(|had| {
        if had.under != under {
            had.under = under;
            had.lists.clear();
            had.records.clear();
        }
        let lists = &LISTS[fresh as usize];
        lists[0].fetch_add(1, Relaxed);
        if !had.lists.insert(hash((layout, records))) {
            lists[1].fetch_add(1, Relaxed);
        }
        for (class, record, own) in entries {
            let Some(record) = record else { continue };
            let n = &ENTRIES[own % OWNS];
            n[0].fetch_add(1, Relaxed);
            if !had.records.insert(hash((class, record))) {
                n[1].fetch_add(1, Relaxed);
            }
        }
    });
}

/// The counts since the last report, `frames` being its frames.
pub(crate) fn report(frames: f64) {
    let take = |n: &[AtomicU64; 2]| {
        let [all, again] = [0, 1].map(|i| n[i].swap(0, Relaxed) as f64 / frames);
        format!("{all:.0}/{again:.0}")
    };
    let [carried, none, layout, moved, other] = LISTS.each_ref().map(take);
    let [shared, view, refused, place] = ENTRIES.each_ref().map(take);
    tracing::info!(
        "table list repeats (SENTINEL_CARD_TIMES), a frame, all/repeating one of the same command list: lists carried={carried} \
         none_before={none} other_layout={layout} moved={moved} other={other}; entries found anew shared_slot={shared} \
         own_view={view} refused={refused} place={place}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_is_counted_only_under_the_same_list() {
        let record = Some([1, 2, 3, 4]);
        let other = Some([1, 2, 3, 5]);
        let count = |n: &[AtomicU64; 2]| [n[0].load(Relaxed), n[1].load(Relaxed)];
        let (lists, entries) = (&LISTS[Fresh::Other as usize], &ENTRIES[2]);
        let build = |under, record| {
            built([under, 0, 0, 0, 0], Fresh::Other, 7, &[record], std::iter::once((0, record, 2)));
        };
        let (l, e) = (count(lists), count(entries));
        build(1, record);
        build(1, other);
        assert_eq!((count(lists), count(entries)), ([l[0] + 2, l[1]], [e[0] + 2, e[1]]));
        build(1, record);
        assert_eq!((count(lists), count(entries)), ([l[0] + 3, l[1] + 1], [e[0] + 3, e[1] + 1]));
        build(2, record);
        assert_eq!((count(lists), count(entries)), ([l[0] + 4, l[1] + 1], [e[0] + 4, e[1] + 1]));
    }
}
