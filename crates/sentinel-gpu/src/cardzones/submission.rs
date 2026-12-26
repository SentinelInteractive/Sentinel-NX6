//! Partition gaps between graphics lists using the graphics queue's clock.
//! The fence readings bound when completion became visible to the host.

#[derive(Clone, Copy, Default)]
enum CopyState {
    #[default]
    Unknown,
    Before,
    After,
    Pending,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Sample {
    locked: u64,
    pub(crate) entry: u64,
    returned: u64,
    copy: CopyState,
}

impl Sample {
    pub(crate) fn measure(
        locked: u64,
        target: u64,
        mut clock: impl FnMut() -> u64,
        mut completed: impl FnMut() -> u64,
        execute: impl FnOnce(),
    ) -> Self {
        let before = (target != 0).then(&mut completed);
        let entry = clock();
        execute();
        // Sample before the second calibration so any observed completion
        // predates the entire remaining interval. The bracket includes this read.
        let copy = if let Some(first) = before {
            let second = completed();
            if second == u64::MAX || second < first {
                CopyState::Unknown
            } else if first >= target {
                CopyState::Before
            } else if second >= target {
                CopyState::After
            } else {
                CopyState::Pending
            }
        } else {
            CopyState::Unknown
        };
        Self { locked, entry, returned: clock(), copy }
    }
}

#[derive(Default)]
pub(crate) struct Breakdown {
    pub(crate) before_lock: u64,
    pub(crate) preparing: u64,
    pub(crate) unsent_unknown: u64,
    pub(crate) overlap: u64,
    pub(crate) after: u64,
    pub(crate) sent_unknown: u64,
    pub(crate) copy_overlap: u64,
    pub(crate) ready_before: u64,
    pub(crate) ready_after: u64,
    pub(crate) pending: u64,
    pub(crate) copy_unknown: u64,
}

impl Breakdown {
    pub(crate) fn add(&mut self, reach: u64, start: u64, sample: Sample, copy_only: bool) {
        let cut = sample.entry.clamp(reach, start);
        if sample.locked == 0 || sample.locked > sample.entry {
            self.unsent_unknown += cut - reach;
        } else {
            let locked = sample.locked.clamp(reach, cut);
            self.before_lock += locked - reach;
            self.preparing += cut - locked;
        }
        if sample.returned < sample.entry {
            self.sent_unknown += start - cut;
            if copy_only {
                self.copy_unknown += start - cut;
            }
            return;
        }
        let end = sample.returned.clamp(cut, start);
        self.overlap += end - cut;
        self.after += start - end;
        if copy_only {
            self.copy_overlap += end - cut;
            let bucket = match sample.copy {
                CopyState::Before => &mut self.ready_before,
                CopyState::After => &mut self.ready_after,
                CopyState::Pending => &mut self.pending,
                CopyState::Unknown => &mut self.copy_unknown,
            };
            *bucket += start - end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketing_reads_the_waited_value_and_executes_once() {
        use std::cell::Cell;
        let inside = Cell::new(false);
        let sample = Sample::measure(120, 42,
            || if inside.get() { 180 } else { 150 },
            || if inside.get() { 42 } else { 40 },
            || assert!(!inside.replace(true)));
        assert!(inside.get());
        let mut b = Breakdown::default();
        b.add(100, 230, sample, true);
        assert_eq!([b.before_lock, b.preparing, b.unsent_unknown], [20, 30, 0]);
        assert_eq!([b.overlap, b.after, b.sent_unknown], [30, 50, 0]);
        assert_eq!([b.copy_overlap, b.ready_before, b.ready_after, b.pending, b.copy_unknown], [30, 0, 50, 0, 0]);
    }

    #[test]
    fn previous_work_and_early_gpu_start_clip_the_call() {
        let mut b = Breakdown::default();
        let s = Sample::measure(60, 10, || 90, || 11, || {});
        b.add(110, 200, s, true);
        assert_eq!((b.overlap, b.ready_before), (0, 90));
        let mut t = [120, 290].into_iter();
        let s = Sample::measure(50, 10, || t.next().unwrap(), || 9, || {});
        b.add(110, 160, s, true);
        assert_eq!((b.before_lock, b.preparing), (0, 10));
        assert_eq!((b.copy_overlap, b.pending), (40, 0));
        b.add(110, 300, s, true);
        assert_eq!(b.pending, 10);
    }

    #[test]
    fn unavailable_or_regressing_samples_are_never_evidence_of_completion() {
        for (a, b) in [(u64::MAX, 12), (9, u64::MAX), (10, 8)] {
            let mut ticks = [130, 140].into_iter();
            let mut fence = [a, b].into_iter();
            let s = Sample::measure(0, 10, || ticks.next().unwrap(), || fence.next().unwrap(), || {});
            let mut totals = Breakdown::default();
            totals.add(100, 170, s, true);
            assert_eq!((totals.unsent_unknown, totals.copy_overlap, totals.copy_unknown), (30, 10, 30));
            assert_eq!((totals.ready_before, totals.ready_after, totals.pending), (0, 0, 0));
        }
        for end in [0, 110] {
            let mut ticks = [130, end].into_iter();
            let s = Sample::measure(140, 1, || ticks.next().unwrap(), || 1, || {});
            let mut totals = Breakdown::default();
            totals.add(100, 170, s, true);
            assert_eq!((totals.unsent_unknown, totals.sent_unknown, totals.copy_unknown), (30, 40, 40));
        }
    }

    #[test]
    fn untagged_sends_never_query_copies_and_all_partitions_balance() {
        for entry in [60, 100, 120, 200, 260] {
            for end in [0, 80, 110, 165, 250] {
                for copy in [false, true] {
                    let mut ticks = [entry, end].into_iter();
                    let s = Sample::measure(90, if copy { 20 } else { 0 }, || ticks.next().unwrap(),
                        || { assert!(copy); 18 }, || {});
                    let mut b = Breakdown::default();
                    b.add(100, 200, s, copy);
                    let sent = b.overlap + b.after + b.sent_unknown;
                    assert_eq!(b.before_lock + b.preparing + b.unsent_unknown + sent, 100);
                    assert_eq!(b.copy_overlap + b.ready_before + b.ready_after + b.pending + b.copy_unknown,
                        if copy { sent } else { 0 });
                }
            }
        }
    }
}
