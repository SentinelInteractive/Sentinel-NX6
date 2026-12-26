//! Where the card's idle time and the title's `ExecuteCommandLists` time go.
//! `SENTINEL_IDLE_CAUSES=1` only (`crate::perf_flags::idle_causes`): off,
//! nothing here runs but one flag read at each hook.
//!
//! The card clock closes an idle window when a send ends it. The window is
//! split between the intervals recorded here in this priority (first match
//! wins, so no time is counted twice, and what is left is `Title`): held
//! value, held fence, pipeline wait, landing wait, preparing, releasing
//! lock, submission lock. Intervals still open at the window end count up
//! to it. The ring keeps the recent intervals, bounded.
//!
//! The same switch splits each call of the title's `ExecuteCommandLists`
//! by the phase it was in (`SubmitPhase`), from the queue call to its
//! return, with the time no phase took in `Other`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const CAUSES: usize = 8;

/// What a card-idle interval is attributed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Cause {
    SubmitLock = 0,
    Releasing,
    HeldFence,
    HeldValue,
    Landing,
    Pipeline,
    Preparing,
    Title,
}

/// Attribution order for the idle split; `Title` is the remainder.
const PRIORITY: [Cause; 7] = [
    Cause::HeldValue,
    Cause::HeldFence,
    Cause::Pipeline,
    Cause::Landing,
    Cause::Preparing,
    Cause::Releasing,
    Cause::SubmitLock,
];

/// A counted interval in nanoseconds on the module's clock; `to` is `None`
/// while the stretch is still open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interval {
    pub(crate) cause: Cause,
    pub(crate) from: u64,
    pub(crate) to: Option<u64>,
}

fn merge(list: &mut Vec<(u64, u64)>) {
    if list.is_empty() {
        return;
    }
    list.sort_unstable();
    let mut kept = 0;
    for i in 0..list.len() {
        let (from, to) = list[i];
        if kept > 0 && from <= list[kept - 1].1 {
            if to > list[kept - 1].1 {
                list[kept - 1].1 = to;
            }
        } else {
            list[kept] = (from, to);
            kept += 1;
        }
    }
    list.truncate(kept);
}

/// Splits `window` (`from`, `to`) between the causes, first in `PRIORITY`
/// taking each overlapping nanosecond; `Title` is what no interval covers.
/// Open intervals count to `to`. The parts sum exactly to `to - from`.
pub(crate) fn split((from, to): (u64, u64), intervals: &[Interval]) -> [u64; CAUSES] {
    let mut out = [0u64; CAUSES];
    if to <= from {
        return out;
    }
    let mut by: [Vec<(u64, u64)>; CAUSES] = std::array::from_fn(|_| Vec::new());
    for iv in intervals {
        if iv.cause == Cause::Title {
            continue;
        }
        let start = iv.from.max(from);
        let end = iv.to.unwrap_or(to).min(to);
        if start < end {
            by[iv.cause as usize].push((start, end));
        }
    }
    for list in &mut by {
        merge(list);
    }
    let mut taken: Vec<(u64, u64)> = Vec::new();
    let mut assigned = 0u64;
    for cause in PRIORITY {
        let list = &by[cause as usize];
        if list.is_empty() {
            continue;
        }
        let mut add = 0u64;
        for &(from, to) in list.iter() {
            let mut cur = from;
            for &(taken_from, taken_to) in taken.iter() {
                if taken_to <= cur {
                    continue;
                }
                if taken_from >= to {
                    break;
                }
                if taken_from > cur {
                    add += taken_from.min(to) - cur;
                }
                cur = cur.max(taken_to);
                if cur >= to {
                    break;
                }
            }
            if cur < to {
                add += to - cur;
            }
        }
        out[cause as usize] = add;
        assigned += add;
        taken.extend_from_slice(list);
        merge(&mut taken);
    }
    out[Cause::Title as usize] = (to - from) - assigned;
    out
}

const SPAN_BIT: u64 = 1 << 63;
const PREPARING_KEY: u64 = SPAN_BIT | 1;

#[derive(Clone, Copy)]
struct Slot {
    cause: Cause,
    from: u64,
    to: Option<u64>,
    key: u64,
}

const EMPTY: Slot = Slot {
    cause: Cause::Title,
    from: 0,
    to: Some(0),
    key: 0,
};

/// The bounded ring of recent intervals: the oldest is overwritten past
/// capacity, and closed intervals that end by a split's window end are
/// dropped.
struct Ring<const N: usize> {
    slots: [Slot; N],
    len: usize,
    next: usize,
    token: u64,
}

impl<const N: usize> Ring<N> {
    const fn new() -> Self {
        Self {
            slots: [EMPTY; N],
            len: 0,
            next: 0,
            token: 0,
        }
    }

    fn push_slot(&mut self, slot: Slot) {
        if self.len < N {
            self.slots[self.len] = slot;
            self.len += 1;
        } else {
            self.slots[self.next] = slot;
            self.next = (self.next + 1) % N;
        }
    }

    fn push(&mut self, cause: Cause, from: u64, to: Option<u64>, key: u64) {
        self.push_slot(Slot {
            cause,
            from,
            to,
            key,
        });
    }

    fn open_mut(&mut self, key: u64) -> Option<&mut Slot> {
        if key == 0 {
            return None;
        }
        self.slots[..self.len]
            .iter_mut()
            .find(|s| s.key == key && s.to.is_none())
    }

    fn open_guard(&mut self, cause: Cause, from: u64) -> u64 {
        self.token = self.token.wrapping_add(1);
        if self.token == 0 || self.token & SPAN_BIT != 0 {
            self.token = 1;
        }
        let key = self.token;
        self.push(cause, from, None, key);
        key
    }

    fn close_guard(&mut self, key: u64, cause: Cause, from: u64, to: u64) {
        if let Some(slot) = self.open_mut(key) {
            slot.to = Some(to);
        } else {
            // Its open slot was overwritten past capacity.
            self.push(cause, from, Some(to), key);
        }
    }

    fn close_key(&mut self, key: u64, to: u64) {
        if let Some(slot) = self.open_mut(key) {
            slot.to = Some(to);
        }
    }

    fn set_span(&mut self, key: u64, cause: Option<Cause>, now: u64) {
        let current = self.open_mut(key).map(|s| s.cause);
        match (current, cause) {
            (Some(cur), Some(next)) if cur == next => {}
            (Some(_), next) => {
                if let Some(slot) = self.open_mut(key) {
                    slot.to = Some(now);
                }
                if let Some(next) = next {
                    self.push(next, now, None, key);
                }
            }
            (None, Some(next)) => self.push(next, now, None, key),
            (None, None) => {}
        }
    }

    fn close_span_by(&mut self, key: u64, now: u64) {
        self.close_key(key, now);
    }

    fn intervals(&self) -> Vec<Interval> {
        self.slots[..self.len]
            .iter()
            .map(|s| Interval {
                cause: s.cause,
                from: s.from,
                to: s.to,
            })
            .collect()
    }

    fn take(&mut self, from: u64, to: u64) -> [u64; CAUSES] {
        let intervals = self.intervals();
        let parts = split((from, to), &intervals);
        let mut kept = 0;
        for i in 0..self.len {
            let slot = self.slots[i];
            if slot.to.is_none_or(|end| end > to) {
                self.slots[kept] = slot;
                kept += 1;
            }
        }
        self.len = kept;
        self.next = 0;
        parts
    }
}

const CAPACITY: usize = 1024;
static RECORDER: Mutex<Ring<CAPACITY>> = Mutex::new(Ring::new());
static SUMS: [AtomicU64; CAUSES] = [const { AtomicU64::new(0) }; CAUSES];
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn lock_recorder() -> MutexGuard<'static, Ring<CAPACITY>> {
    RECORDER.lock().unwrap_or_else(|e| e.into_inner())
}

#[inline]
fn enabled() -> bool {
    if !crate::perf_flags::idle_causes() {
        return false;
    }
    let _ = EPOCH.get_or_init(Instant::now);
    true
}

fn now_ns() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn stamp(at: Instant) -> u64 {
    at.saturating_duration_since(*EPOCH.get_or_init(Instant::now))
        .as_nanos() as u64
}

/// An interval on this thread, closed when the guard goes.
pub(crate) struct Guard {
    key: u64,
    from: u64,
    cause: Cause,
}

const GUARD_OFF: Guard = Guard {
    key: 0,
    from: 0,
    cause: Cause::Title,
};

#[inline]
pub(crate) fn guard(cause: Cause) -> Guard {
    if !enabled() {
        return GUARD_OFF;
    }
    let from = now_ns();
    let key = lock_recorder().open_guard(cause, from);
    Guard { key, from, cause }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.key == 0 {
            return;
        }
        let to = now_ns();
        lock_recorder().close_guard(self.key, self.cause, self.from, to);
    }
}

/// Locks `mutex`, its wait counted as `cause` (`SubmitLock` also as the
/// `Lock` phase of the title's submit call).
pub(crate) fn lock_wait<'a, T>(cause: Cause, mutex: &'a Mutex<T>) -> MutexGuard<'a, T> {
    if !enabled() {
        return mutex.lock().unwrap_or_else(|e| e.into_inner());
    }
    let from = now_ns();
    let key = lock_recorder().open_guard(cause, from);
    let phase = (cause == Cause::SubmitLock).then(|| start_phase(SubmitPhase::Lock));
    let one = mutex.lock().unwrap_or_else(|e| e.into_inner());
    drop(phase);
    let to = now_ns();
    lock_recorder().close_guard(key, cause, from, to);
    one
}

/// The submitting thread began (`on`) or stopped working on a submission
/// (`working` in `crate::host`): `Preparing` is open while it works.
pub(crate) fn working_changed(was: bool, on: bool) {
    if !enabled() {
        return;
    }
    if was == on {
        return;
    }
    let now = now_ns();
    let mut ring = lock_recorder();
    if on {
        if ring.open_mut(PREPARING_KEY).is_none() {
            ring.push(Cause::Preparing, now, None, PREPARING_KEY);
        }
    } else {
        ring.close_key(PREPARING_KEY, now);
    }
}

/// Queue `q` stands at `cause` (or at nothing): a held-queue interval
/// spans threads.
pub(crate) fn queue_stands(q: usize, cause: Option<Cause>) {
    if !enabled() {
        return;
    }
    let now = now_ns();
    lock_recorder().set_span(SPAN_BIT | q as u64, cause, now);
}

/// Queue `q` is gone: close an open stand it had.
pub(crate) fn queue_forget(q: usize) {
    if !enabled() {
        return;
    }
    let now = now_ns();
    lock_recorder().close_span_by(SPAN_BIT | q as u64, now);
}

/// The card clock closed an idle window that began at `since`.
pub(crate) fn idle_window(since: Instant) {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    let from = stamp(since);
    let to = stamp(now).max(from);
    let parts = lock_recorder().take(from, to);
    for (sum, ns) in SUMS.iter().zip(parts) {
        if ns != 0 {
            sum.fetch_add(ns, Relaxed);
        }
    }
}

/// How far one phase of a title submit call has been measured so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum SubmitPhase {
    Detach = 0,
    Lock,
    Before,
    Prepare,
    Order,
    Driver,
    After,
    Release,
}

const PHASES: usize = 8;
const OTHER: usize = PHASES;

#[derive(Clone, Copy)]
struct Entry {
    phase: SubmitPhase,
    since: Instant,
    discount: u64,
}

struct CallFrame {
    start: Instant,
    phases: [u64; PHASES],
    stack: [Entry; 8],
    depth: usize,
}

impl CallFrame {
    fn new() -> Self {
        let start = Instant::now();
        let dummy = Entry {
            phase: SubmitPhase::Detach,
            since: start,
            discount: 0,
        };
        Self {
            start,
            phases: [0; PHASES],
            stack: [dummy; 8],
            depth: 0,
        }
    }

    fn close_top(&mut self, now: Instant) {
        if self.depth == 0 {
            return;
        }
        let top = &mut self.stack[self.depth - 1];
        let elapsed = now.saturating_duration_since(top.since).as_nanos() as u64;
        self.phases[top.phase as usize] += elapsed;
    }

    fn push(&mut self, phase: SubmitPhase) -> bool {
        if self.depth >= self.stack.len() {
            return false;
        }
        let now = Instant::now();
        self.close_top(now);
        self.stack[self.depth] = Entry {
            phase,
            since: now,
            discount: 0,
        };
        self.depth += 1;
        true
    }

    fn pop(&mut self, phase: SubmitPhase) {
        if self.depth == 0 {
            return;
        }
        let now = Instant::now();
        let top = &mut self.stack[self.depth - 1];
        debug_assert_eq!(top.phase, phase);
        let elapsed = now.saturating_duration_since(top.since).as_nanos() as u64;
        let discount = top.discount.min(elapsed);
        self.phases[top.phase as usize] += elapsed - discount;
        self.depth -= 1;
        if self.depth > 0 {
            self.stack[self.depth - 1].since = now;
        }
    }

    fn discount(&mut self, phase: SubmitPhase, by: Duration) {
        if self.depth == 0 {
            return;
        }
        let top = &mut self.stack[self.depth - 1];
        if top.phase == phase {
            top.discount = top.discount.saturating_add(by.as_nanos() as u64);
        }
    }

    fn finish(mut self) {
        while self.depth > 0 {
            let phase = self.stack[self.depth - 1].phase;
            self.pop(phase);
        }
        let total = self
            .start
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        let sum: u64 = self.phases.iter().sum();
        let other = total.saturating_sub(sum);
        CALL_COUNT.fetch_add(1, Relaxed);
        CALL_TOTAL_NS.fetch_add(total, Relaxed);
        CALL_LONGEST_NS.fetch_max(total, Relaxed);
        for (global, ns) in CALL_PHASES_NS
            .iter()
            .zip(self.phases.iter().copied().chain(std::iter::once(other)))
        {
            if ns != 0 {
                global.fetch_add(ns, Relaxed);
            }
        }
    }
}

thread_local! {
    static CALL: RefCell<Option<CallFrame>> = const { RefCell::new(None) };
}

static CALL_COUNT: AtomicU64 = AtomicU64::new(0);
static CALL_TOTAL_NS: AtomicU64 = AtomicU64::new(0);
static CALL_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static CALL_PHASES_NS: [AtomicU64; PHASES + 1] = [const { AtomicU64::new(0) }; PHASES + 1];

/// The title's `ExecuteCommandLists` call until the guard goes.
pub(crate) struct CallGuard {
    active: bool,
}

#[inline]
pub(crate) fn submit_call() -> CallGuard {
    if !enabled() {
        return CallGuard { active: false };
    }
    let active = CALL.with(|cell| {
        let mut call = cell.borrow_mut();
        if call.is_some() {
            return false;
        }
        *call = Some(CallFrame::new());
        true
    });
    CallGuard { active }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let frame = CALL.with(|cell| cell.borrow_mut().take());
        if let Some(frame) = frame {
            frame.finish();
        }
    }
}

/// A phase of the title's submit call, until the guard goes.
pub(crate) struct PhaseGuard {
    active: bool,
    phase: SubmitPhase,
}

const PHASE_OFF: PhaseGuard = PhaseGuard {
    active: false,
    phase: SubmitPhase::Detach,
};

#[inline]
pub(crate) fn phase(phase: SubmitPhase) -> PhaseGuard {
    if !enabled() {
        return PHASE_OFF;
    }
    start_phase(phase)
}

fn start_phase(phase: SubmitPhase) -> PhaseGuard {
    let active = CALL.with(|cell| {
        let mut call = cell.borrow_mut();
        call.as_mut().is_some_and(|frame| frame.push(phase))
    });
    if active {
        PhaseGuard {
            active: true,
            phase,
        }
    } else {
        PHASE_OFF
    }
}

impl PhaseGuard {
    /// Takes `by` off this phase (a settle waited out inside it).
    pub(crate) fn discount(&mut self, by: Duration) {
        if !self.active {
            return;
        }
        let phase = self.phase;
        CALL.with(|cell| {
            if let Some(frame) = cell.borrow_mut().as_mut() {
                frame.discount(phase, by);
            }
        });
    }
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let phase = self.phase;
        CALL.with(|cell| {
            if let Some(frame) = cell.borrow_mut().as_mut() {
                frame.pop(phase);
            }
        });
    }
}

/// Both new lines, next to the `card clock:` line; nothing when off.
pub(crate) fn report(frames: f64) {
    if !enabled() || !frames.is_finite() || frames <= 0.0 {
        return;
    }
    let sums = SUMS.each_ref().map(|c| c.swap(0, Relaxed));
    let ms = |ns: u64| ns as f64 / 1e6 / frames;
    let idle: f64 = sums.iter().map(|&ns| ms(ns)).sum();
    tracing::info!(
        "card idle by cause: frames={frames:.0} idle_ms={idle:.3} submit_lock_ms={:.3} releasing_ms={:.3} \
         held_fence_ms={:.3} held_value_ms={:.3} landing_ms={:.3} pipeline_ms={:.3} preparing_ms={:.3} \
         title_ms={:.3}",
        ms(sums[Cause::SubmitLock as usize]),
        ms(sums[Cause::Releasing as usize]),
        ms(sums[Cause::HeldFence as usize]),
        ms(sums[Cause::HeldValue as usize]),
        ms(sums[Cause::Landing as usize]),
        ms(sums[Cause::Pipeline as usize]),
        ms(sums[Cause::Preparing as usize]),
        ms(sums[Cause::Title as usize]),
    );
    crate::submitzones::line(frames);
    let calls = CALL_COUNT.swap(0, Relaxed);
    let total = CALL_TOTAL_NS.swap(0, Relaxed);
    let longest = CALL_LONGEST_NS.swap(0, Relaxed);
    let phases = CALL_PHASES_NS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(
        "submit call by phase: frames={frames:.0} calls={:.1} total_ms={:.3} longest_ms={:.3} detach_ms={:.3} \
         lock_ms={:.3} before_ms={:.3} prepare_ms={:.3} order_ms={:.3} driver_ms={:.3} after_ms={:.3} \
         release_ms={:.3} other_ms={:.3}",
        calls as f64 / frames,
        ms(total),
        longest as f64 / 1e6,
        ms(phases[SubmitPhase::Detach as usize]),
        ms(phases[SubmitPhase::Lock as usize]),
        ms(phases[SubmitPhase::Before as usize]),
        ms(phases[SubmitPhase::Prepare as usize]),
        ms(phases[SubmitPhase::Order as usize]),
        ms(phases[SubmitPhase::Driver as usize]),
        ms(phases[SubmitPhase::After as usize]),
        ms(phases[SubmitPhase::Release as usize]),
        ms(phases[OTHER]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iv(cause: Cause, from: u64, to: Option<u64>) -> Interval {
        Interval { cause, from, to }
    }

    #[test]
    fn overlapping_intervals_do_not_double_count() {
        let intervals = [
            iv(Cause::Pipeline, 0, Some(10)),
            iv(Cause::Pipeline, 5, Some(15)),
        ];
        let out = split((0, 20), &intervals);
        assert_eq!(out[Cause::Pipeline as usize], 15);
        assert_eq!(out[Cause::Title as usize], 5);
        assert_eq!(out.iter().sum::<u64>(), 20);
    }

    #[test]
    fn nested_intervals_count_once_at_their_priorities() {
        let intervals = [
            iv(Cause::SubmitLock, 0, Some(50)),
            iv(Cause::Preparing, 10, Some(40)),
            iv(Cause::Pipeline, 20, Some(30)),
        ];
        let out = split((0, 100), &intervals);
        assert_eq!(out[Cause::Pipeline as usize], 10);
        assert_eq!(out[Cause::Preparing as usize], 20);
        assert_eq!(out[Cause::SubmitLock as usize], 20);
        assert_eq!(out[Cause::Title as usize], 50);
        assert_eq!(out.iter().sum::<u64>(), 100);
    }

    #[test]
    fn priority_order_is_fixed() {
        // Every cause covers [0, 100]; the first in PRIORITY wins the lot.
        let all = |except: Option<Cause>| {
            let causes = [
                Cause::SubmitLock,
                Cause::Releasing,
                Cause::HeldFence,
                Cause::HeldValue,
                Cause::Landing,
                Cause::Pipeline,
                Cause::Preparing,
            ];
            causes
                .into_iter()
                .filter(|&c| Some(c) != except)
                .map(|c| iv(c, 0, Some(100)))
                .collect::<Vec<_>>()
        };
        let mut remaining = all(None);
        for cause in PRIORITY {
            let out = split((0, 100), &remaining);
            assert_eq!(out[cause as usize], 100, "{cause:?} should win");
            assert_eq!(out.iter().sum::<u64>(), 100);
            remaining.retain(|i| i.cause != cause);
        }
        let out = split((0, 100), &remaining);
        assert_eq!(out[Cause::Title as usize], 100);
    }

    #[test]
    fn open_intervals_count_to_the_window_end() {
        let out = split((0, 50), &[iv(Cause::Landing, 10, None)]);
        assert_eq!(out[Cause::Landing as usize], 40);
        assert_eq!(out[Cause::Title as usize], 10);
        assert_eq!(out.iter().sum::<u64>(), 50);
    }

    #[test]
    fn intervals_clip_to_the_window() {
        let intervals = [
            iv(Cause::Preparing, 0, Some(30)),
            iv(Cause::Landing, 80, Some(100)),
        ];
        let out = split((20, 60), &intervals);
        assert_eq!(out[Cause::Preparing as usize], 10);
        assert_eq!(out[Cause::Landing as usize], 0);
        assert_eq!(out[Cause::Title as usize], 30);
        assert_eq!(out.iter().sum::<u64>(), 40);
    }

    #[test]
    fn empty_or_reversed_windows_have_no_time() {
        let intervals = [iv(Cause::Pipeline, 0, None)];
        assert_eq!(split((10, 10), &intervals), [0; CAUSES]);
        assert_eq!(split((20, 10), &intervals), [0; CAUSES]);
    }

    #[test]
    fn title_intervals_stay_in_the_remainder() {
        let out = split((0, 30), &[iv(Cause::Title, 5, Some(25))]);
        assert_eq!(out[Cause::Title as usize], 30);
    }

    #[test]
    fn ring_overflow_keeps_the_recent_intervals() {
        let mut ring = Ring::<4>::new();
        for i in 0..5u64 {
            ring.push(Cause::Pipeline, i * 10, Some(i * 10 + 8), 0);
        }
        assert!(ring.len <= 4);
        let out = ring.take(0, 100);
        // The oldest interval (0..8) was overwritten; four remain, 8 ns each.
        assert_eq!(out[Cause::Pipeline as usize], 32);
        assert_eq!(out[Cause::Title as usize], 68);
        assert_eq!(out.iter().sum::<u64>(), 100);
    }

    #[test]
    fn ring_drops_closed_past_intervals_and_keeps_open_ones() {
        let mut ring = Ring::<8>::new();
        ring.push(Cause::Pipeline, 0, Some(10), 0);
        ring.push(Cause::Landing, 10, Some(40), 0);
        let out = ring.take(0, 50);
        assert_eq!(out[Cause::Pipeline as usize], 10);
        assert_eq!(out[Cause::Landing as usize], 30);
        assert_eq!(ring.len, 0);
        let key = ring.open_guard(Cause::Preparing, 40);
        let out = ring.take(50, 70);
        assert_eq!(out[Cause::Preparing as usize], 20);
        assert_eq!(ring.len, 1);
        ring.close_guard(key, Cause::Preparing, 40, 60);
        let out = ring.take(50, 70);
        assert_eq!(out[Cause::Preparing as usize], 10);
        assert_eq!(out[Cause::Title as usize], 10);
    }

    #[test]
    fn held_queue_span_opens_once_and_closes_when_met() {
        let mut ring = Ring::<8>::new();
        let key = SPAN_BIT | 0x100usize as u64;
        ring.set_span(key, Some(Cause::HeldValue), 10);
        ring.set_span(key, Some(Cause::HeldValue), 20);
        ring.set_span(key, Some(Cause::HeldFence), 30);
        let out = ring.take(0, 50);
        assert_eq!(out[Cause::HeldValue as usize], 20);
        assert_eq!(out[Cause::HeldFence as usize], 20);
        assert_eq!(out[Cause::Title as usize], 10);
        ring.set_span(key, Some(Cause::HeldFence), 50);
        ring.set_span(key, None, 60);
        let out = ring.take(50, 80);
        assert_eq!(out[Cause::HeldFence as usize], 10);
        assert_eq!(out[Cause::Title as usize], 20);
    }

    #[test]
    fn parts_always_sum_to_the_window() {
        let intervals = [
            iv(Cause::SubmitLock, 0, Some(40)),
            iv(Cause::Preparing, 5, Some(60)),
            iv(Cause::Pipeline, 10, None),
            iv(Cause::HeldFence, 30, Some(90)),
            iv(Cause::HeldValue, 35, Some(45)),
            iv(Cause::Landing, 70, Some(120)),
            iv(Cause::Releasing, 80, Some(85)),
            iv(Cause::Pipeline, 100, Some(110)),
            iv(Cause::Pipeline, 50, Some(75)),
        ];
        for (from, to) in [(0, 130), (12, 99), (40, 40), (0, 1), (110, 130)] {
            let out = split((from, to), &intervals);
            assert_eq!(out.iter().sum::<u64>(), to - from, "window {from}..{to}");
        }
    }

    #[test]
    fn default_off_keeps_the_switch_and_the_ring_untouched() {
        // A fresh variable name with no value is off; only "1" is on.
        let var = "SENTINEL_WAITCAUSE_TEST_OPT_IN";
        // SAFETY: this test's own variable name, set and removed here.
        unsafe { std::env::remove_var(var) };
        let off: OnceLock<bool> = OnceLock::new();
        assert!(!crate::perf_flags::env_opt_in(
            &off,
            var,
            "waitcause test"
        ));
        // SAFETY: this test's own variable name, set and removed here.
        unsafe { std::env::set_var(var, "1") };
        let on: OnceLock<bool> = OnceLock::new();
        assert!(crate::perf_flags::env_opt_in(
            &on,
            var,
            "waitcause test"
        ));
        // SAFETY: this test's own variable name, set and removed here.
        unsafe { std::env::remove_var(var) };
        if std::env::var_os("SENTINEL_IDLE_CAUSES").is_some() {
            return;
        }
        assert!(!crate::perf_flags::idle_causes());
        let before = lock_recorder().len;
        let guard = guard(Cause::SubmitLock);
        drop(guard);
        let _call = submit_call();
        let _phase = phase(SubmitPhase::Detach);
        assert_eq!(lock_recorder().len, before);
        assert_eq!(
            SUMS.each_ref().map(|c| c.load(Relaxed)),
            [0; CAUSES]
        );
        assert_eq!(CALL_COUNT.load(Relaxed), 0);
    }
}
