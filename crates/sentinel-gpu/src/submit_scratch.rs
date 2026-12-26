//! Submission-local storage. The grouping adaptation follows skuza-oss/vodka
//! 0f331e0875b1fec4acfb663a098a4d4bd7bc0fdc (GPL-3.0-or-later).

use std::cell::RefCell;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::thread::LocalKey;

pub(crate) trait Recycle: Default {
    fn recycle(&mut self);
}

pub(crate) fn drain_into<T>(producer: &mut Vec<T>, consumer: &mut Vec<T>) {
    consumer.clear();
    consumer.append(producer);
}

/// No pool borrow survives a callback or a resource's destructor. Taking a
/// nested lease gets independent storage, and all exits clear owned resources.
pub(crate) struct Lease<T: Recycle + 'static> {
    pool: &'static LocalKey<RefCell<T>>,
    value: Option<T>,
    _thread: PhantomData<Rc<()>>,
}

impl<T: Recycle + 'static> Lease<T> {
    pub(crate) fn take(pool: &'static LocalKey<RefCell<T>>) -> Self {
        Self {
            pool,
            value: Some(pool.with(|p| p.take())),
            _thread: PhantomData,
        }
    }
}

impl<T: Recycle + 'static> Deref for Lease<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value.as_ref().expect("a live scratch lease")
    }
}

impl<T: Recycle + 'static> DerefMut for Lease<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.value.as_mut().expect("a live scratch lease")
    }
}

impl<T: Recycle + 'static> Drop for Lease<T> {
    fn drop(&mut self) {
        if let Some(mut value) = self.value.take() {
            value.recycle();
            // During TLS teardown an unavailable pool simply drops the storage.
            let _ = self.pool.try_with(|p| p.replace(value));
        }
    }
}

#[derive(Default)]
pub(crate) struct WaitGroups {
    groups: Vec<Vec<(usize, usize)>>,
    active: bool,
}

impl WaitGroups {
    pub(crate) fn prepare(
        &mut self,
        lists: usize,
        waits: impl IntoIterator<Item = (usize, usize, usize)>,
    ) -> bool {
        self.recycle();
        let mut sized = false;
        for (list, from, to) in waits {
            // As with the previous per-list scan, an out-of-range plan is
            // never assigned to a different list in the submission.
            if list < lists {
                if !sized {
                    if self.groups.len() < lists {
                        self.groups.resize_with(lists, Vec::new);
                    }
                    sized = true;
                }
                self.groups[list].push((from, to));
            }
        }
        self.active = sized;
        sized
    }

    pub(crate) fn get(&self, list: usize) -> &[(usize, usize)] {
        self.groups.get(list).map_or(&[], Vec::as_slice)
    }

    fn retained_bytes(&self) -> usize {
        self.groups
            .capacity()
            .saturating_mul(size_of::<Vec<(usize, usize)>>())
            .saturating_add(self.groups.iter().fold(0usize, |total, group| {
                total.saturating_add(group.capacity().saturating_mul(size_of::<(usize, usize)>()))
            }))
    }
}

impl Recycle for WaitGroups {
    fn recycle(&mut self) {
        if !self.active {
            return;
        }
        if self.retained_bytes() > 256 << 10 {
            *self = Self::default();
        } else {
            for group in &mut self.groups {
                group.clear();
            }
            self.active = false;
        }
    }
}

pub(crate) fn sync_group_ends(
    ends: &mut Vec<usize>,
    lists: usize,
    compare_at: Option<usize>,
    timing_firsts: Option<&[usize]>,
) {
    ends.clear();
    if let Some(firsts) = timing_firsts {
        ends.extend(firsts.iter().skip(1).copied());
        if !firsts.is_empty() {
            ends.push(lists);
        }
    } else {
        if let Some(at) = compare_at.filter(|&at| at > 0) {
            ends.push(at);
        }
        ends.push(lists);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn groups_waits_once_in_encounter_order() {
        let mut groups = WaitGroups::default();
        let seen = std::cell::Cell::new(0);
        groups.prepare(
            4,
            [(2, 20, 24), (0, 1, 9), (2, 30, 34), (0, 4, 8)]
                .into_iter()
                .inspect(|_| seen.set(seen.get() + 1)),
        );
        assert_eq!(seen.get(), 4);
        assert_eq!(groups.get(0), &[(1, 9), (4, 8)]);
        assert_eq!(groups.get(1), &[]);
        assert_eq!(groups.get(2), &[(20, 24), (30, 34)]);
        assert_eq!(groups.get(3), &[]);
    }

    #[test]
    fn draining_keeps_producer_capacity_and_releases_previous_resources() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut producer = Vec::with_capacity(32);
        producer.push(Resource(drops.clone()));
        producer.push(Resource(drops.clone()));
        let capacity = producer.capacity();
        let mut consumer = vec![Resource(drops.clone())];
        drain_into(&mut producer, &mut consumer);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert!(producer.is_empty());
        assert_eq!(producer.capacity(), capacity);
        assert_eq!(consumer.len(), 2);
        drop(consumer);
        assert_eq!(drops.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn draining_retains_order_and_handles_empty_repeated_producers() {
        let mut consumer = Vec::with_capacity(16);
        let mut producer = vec![7, 3, 7, 11];
        drain_into(&mut producer, &mut consumer);
        assert_eq!(consumer, [7, 3, 7, 11]);
        let capacity = consumer.capacity();
        drain_into(&mut producer, &mut consumer);
        assert!(consumer.is_empty());
        assert_eq!(consumer.capacity(), capacity);
    }

    #[test]
    fn repeated_submissions_do_not_keep_previous_waits() {
        let mut groups = WaitGroups::default();
        groups.prepare(3, [(1, 10, 20), (1, 30, 40)]);
        groups.prepare(2, [(0, 50, 60)]);
        assert_eq!(groups.get(0), &[(50, 60)]);
        assert!(groups.get(1).is_empty());
        groups.prepare(0, []);
        assert!(groups.get(0).is_empty());
    }

    #[test]
    fn out_of_submission_waits_do_not_become_list_waits() {
        let mut groups = WaitGroups::default();
        groups.prepare(2, [(usize::MAX, 1, 2), (2, 3, 4), (1, 7, 9)]);
        assert!(groups.get(0).is_empty());
        assert_eq!(groups.get(1), &[(7, 9)]);
    }

    #[derive(Default)]
    struct Storage {
        resources: Vec<Resource>,
        indices: Vec<usize>,
    }

    struct Resource(Arc<AtomicUsize>);

    impl Drop for Resource {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl Recycle for Storage {
        fn recycle(&mut self) {
            self.resources.clear();
            self.indices.clear();
        }
    }

    thread_local! {
        static POOL: RefCell<Storage> = RefCell::new(Storage::default());
    }

    #[test]
    fn early_return_releases_resources_but_reuses_capacity() {
        let drops = Arc::new(AtomicUsize::new(0));
        fn submit(drops: Arc<AtomicUsize>) {
            let mut scratch = Lease::take(&POOL);
            scratch.resources.push(Resource(drops));
            scratch.indices.reserve(32);
        }
        submit(drops.clone());
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        let scratch = Lease::take(&POOL);
        assert!(scratch.resources.is_empty());
        assert!(scratch.indices.is_empty());
        assert!(scratch.indices.capacity() >= 32);
    }

    #[test]
    fn nested_lease_does_not_borrow_or_clear_outer_storage() {
        let mut outer = Lease::take(&POOL);
        outer.indices.extend([7, 11]);
        {
            let mut inner = Lease::take(&POOL);
            assert!(inner.indices.is_empty());
            inner.indices.push(99);
        }
        assert_eq!(outer.indices, [7, 11]);
        drop(outer);
        assert!(Lease::take(&POOL).indices.is_empty());
    }

    #[test]
    fn unwind_releases_resources_and_restores_empty_storage() {
        let drops = Arc::new(AtomicUsize::new(0));
        let result = std::panic::catch_unwind({
            let drops = drops.clone();
            move || {
                let mut scratch = Lease::take(&POOL);
                scratch.resources.push(Resource(drops));
                panic!("submission failed");
            }
        });
        assert!(result.is_err());
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert!(Lease::take(&POOL).resources.is_empty());
    }

    #[test]
    fn excessive_wait_capacity_is_released() {
        let mut groups = WaitGroups::default();
        groups.prepare(2, (0..20_000).map(|i| (1, i, i + 1)));
        groups.recycle();
        assert!(groups.get(1).is_empty());
        assert!(groups.retained_bytes() <= 256 << 10);
    }

    #[test]
    fn submission_without_waits_needs_no_new_storage() {
        let mut groups = WaitGroups::default();
        assert!(!groups.prepare(10_000, []));
        assert_eq!(groups.retained_bytes(), 0);
    }

    #[test]
    fn no_wait_submission_after_waits_does_not_process_old_groups() {
        let mut groups = WaitGroups::default();
        assert!(groups.prepare(64, [(63, 4, 8)]));
        assert!(!groups.prepare(64, []));
        assert!(groups.get(63).is_empty());
        assert!(!groups.prepare(64, [(usize::MAX, 4, 8)]));
        assert!(groups.prepare(1, [(0, 8, 12)]));
        assert!(groups.get(63).is_empty());
    }

    #[test]
    fn synchronous_groups_keep_repeated_offsets_and_empty_submissions() {
        let mut ends = Vec::new();
        sync_group_ends(&mut ends, 7, None, Some(&[0, 0, 4]));
        assert_eq!(ends, [0, 4, 7]);
        sync_group_ends(&mut ends, 0, None, Some(&[]));
        assert!(ends.is_empty());
        sync_group_ends(&mut ends, 0, None, None);
        assert_eq!(ends, [0]);
    }

    #[test]
    fn synchronous_compare_split_is_kept_except_for_per_run_timing() {
        let mut ends = Vec::new();
        sync_group_ends(&mut ends, 8, Some(6), None);
        assert_eq!(ends, [6, 8]);
        sync_group_ends(&mut ends, 8, Some(0), None);
        assert_eq!(ends, [8]);
        sync_group_ends(&mut ends, 8, Some(6), Some(&[0, 2, 4]));
        assert_eq!(ends, [2, 4, 8]);
    }
}
