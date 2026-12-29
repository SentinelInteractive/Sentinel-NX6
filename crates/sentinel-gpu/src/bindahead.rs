//! What a bind of a pipeline reads of it, asked into the processor's caches
//! when the title sets the pipeline (`SENTINEL_BIND_AHEAD`, on unless `0`;
//! `SENTINEL_AB=bind_ahead` turns it by turns).
//!
//! The title's long recording tasks bind most of their pipelines about once
//! a frame, by when their layouts have left the caches. A bind then follows
//! them pointer by pointer (the pipeline, its stages, each stage's plan, the
//! plan's tables, their bits, the program's user data) and waits for memory
//! at each: about 9% of the time of the two longest tasks in a sampled run.
//! Where those lines are is known once the pipeline is made, so they can be
//! fetched together, while the title still fills the tables and sets the
//! constants the draw or dispatch needs.
//!
//! Only hints: nothing is read or changed by them, and an address that is
//! no longer mapped is ignored by the processor.

/// The most lines one pipeline asks for: about as many fetches as a core
/// has under way at once, twice over.
const MOST: usize = 48;
const LINE: usize = 64;

/// The lines of the things given, each once, in the order given.
#[derive(Default)]
pub(crate) struct Lines(Vec<usize>);

impl Lines {
    /// The lines `items` lie in.
    pub(crate) fn of<T>(&mut self, items: &[T]) {
        let bytes = std::mem::size_of_val(items);
        if bytes == 0 {
            return;
        }
        let from = items.as_ptr() as usize;
        for line in (from / LINE..=(from + bytes - 1) / LINE).map(|n| n * LINE) {
            if self.0.len() < MOST && !self.0.contains(&line) {
                self.0.push(line);
            }
        }
    }

    pub(crate) fn one<T>(&mut self, item: &T) {
        self.of(std::slice::from_ref(item));
    }

    pub(crate) fn done(self) -> Box<[usize]> {
        self.0.into_boxed_slice()
    }
}

/// Asks for `lines`.
#[inline]
pub(crate) fn fetch(lines: &[usize]) {
    use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
    for &line in lines {
        // SAFETY: a hint, which faults on no address.
        unsafe { _mm_prefetch::<_MM_HINT_T0>(line as *const i8) };
    }
}

/// Asks for the line `at` lies in.
#[inline]
pub(crate) fn fetch_at(at: usize) {
    fetch(&[at]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(64))]
    struct Aligned([u8; 64 * 64]);

    #[test]
    fn each_line_is_named_once_in_order() {
        let a = Aligned([0; 64 * 64]);
        let base = a.0.as_ptr() as usize;
        let mut lines = Lines::default();
        lines.of(&a.0[130..131]);
        lines.of(&a.0[60..70]);
        lines.of(&a.0[0..64]);
        lines.of::<u8>(&[]);
        lines.of(&a.0[128..193]);
        assert_eq!(*lines.done(), [base + 128, base, base + 64, base + 192]);
    }

    #[test]
    fn no_more_than_the_most_are_named_and_fetching_changes_nothing() {
        let a = Aligned([7; 64 * 64]);
        let mut lines = Lines::default();
        lines.of(&a.0);
        let lines = lines.done();
        assert_eq!(lines.len(), MOST);
        fetch(&lines);
        // (Nor does an address nothing is mapped at.)
        fetch(&[0, 64, usize::MAX - 63]);
        assert!(a.0.iter().all(|&b| b == 7));
    }
}
