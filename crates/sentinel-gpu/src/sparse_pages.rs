use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Default)]
pub(crate) struct SparsePages(BTreeMap<usize, u64>);

impl SparsePages {
    pub(crate) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub(crate) fn contains(&self, page: &usize) -> bool {
        self.0
            .get(&(page / 64))
            .is_some_and(|word| word & (1 << (page % 64)) != 0)
    }

    pub(crate) fn insert(&mut self, page: usize) -> bool {
        let word = self.0.entry(page / 64).or_default();
        let bit = 1 << (page % 64);
        let added = *word & bit == 0;
        *word |= bit;
        added
    }

    pub(crate) fn remove(&mut self, page: &usize) -> bool {
        let index = page / 64;
        let Some(word) = self.0.get_mut(&index) else {
            return false;
        };
        let bit = 1 << (page % 64);
        let removed = *word & bit != 0;
        *word &= !bit;
        if *word == 0 {
            self.0.remove(&index);
        }
        removed
    }

    pub(crate) fn extend(&mut self, pages: impl IntoIterator<Item = usize>) {
        for page in pages {
            self.insert(page);
        }
    }

    pub(crate) fn range(&self, range: Range<usize>) -> impl Iterator<Item = usize> + '_ {
        let first = range.start / 64;
        let last = range.end.saturating_sub(1) / 64;
        self.0
            .range(first..=last.max(first))
            .flat_map(move |(&index, &word)| {
                let mut remaining = if range.start < range.end { word } else { 0 };
                let range = range.clone();
                std::iter::from_fn(move || {
                    while remaining != 0 {
                        let bit = remaining.trailing_zeros() as usize;
                        remaining &= remaining - 1;
                        let page = index * 64 + bit;
                        if range.contains(&page) {
                            return Some(page);
                        }
                    }
                    None
                })
            })
    }

    pub(crate) fn contains_all(&self, range: Range<usize>) -> bool {
        if range.start >= range.end {
            return true;
        }
        let mut at = range.start;
        while at < range.end {
            let index = at / 64;
            let stop = range.end.saturating_sub(index * 64).min(64);
            let hi = u64::MAX >> (64 - stop);
            let mask = hi & (u64::MAX << (at % 64));
            if self.0.get(&index).is_none_or(|word| word & mask != mask) {
                return false;
            }
            if stop == 64 && index == usize::MAX / 64 {
                break;
            }
            at = index * 64 + stop;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_ranges_match_tree_set_across_word_and_address_boundaries() {
        let mut pages = SparsePages::new();
        let mut tree = std::collections::BTreeSet::new();
        for page in [0, 1, 63, 64, 65, 127, 128, 1 << 30, usize::MAX - 1] {
            assert_eq!(pages.insert(page), tree.insert(page));
            assert!(!pages.insert(page));
        }
        for range in [0..1, 1..64, 63..129, 66..126, 0..usize::MAX] {
            assert_eq!(
                pages.range(range.clone()).collect::<Vec<_>>(),
                tree.range(range).copied().collect::<Vec<_>>()
            );
        }
        for page in [63, 64, 128, usize::MAX - 1, 63] {
            assert_eq!(pages.remove(&page), tree.remove(&page));
            assert_eq!(pages.contains(&page), tree.contains(&page));
        }
        assert_eq!(
            pages.range(0..usize::MAX).collect::<Vec<_>>(),
            tree.into_iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn whole_span_checks_holes_and_empty_spans() {
        let mut pages = SparsePages::new();
        pages.extend(63..131);
        assert!(pages.contains_all(63..131));
        assert!(!pages.contains_all(62..131));
        pages.remove(&64);
        assert!(!pages.contains_all(63..131));
        assert!(pages.contains_all(65..131));
        assert!(pages.contains_all(90..90));
    }
}
