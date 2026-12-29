//! The title's submissions, signals and presents, made by a thread of the
//! layer's in the order the title gave them.
//!
//! The title's submit thread prepared each submission itself: 3 to 5 ms a
//! frame, and 5 to 20 in frames that stream textures in. Its render thread
//! starts the next frame once that thread's present has returned, so each
//! millisecond of preparing was one of the frame (0.9 to 1.05 ms measured
//! over three runs), and the card, done with the frame before, stood
//! meanwhile. On the console `ExecuteCommandLists` and the present only put
//! work on the queue. Here they put it on [`Line`]; [`worker`] does it.
//!
//! What holds it to the order the title asked for:
//!
//! - There is one line for all queues, first in, first out. What cannot wait
//!   on it (a queue that waits, lists cut at waits, a fence the title blocks
//!   on, the release of a queue, ...) runs on the title's thread as before,
//!   in its place in the line ([`alone`]).
//! - A fence signal goes behind the submissions before it, so the title sees
//!   no value earlier than the work it stands for.
//! - The lists are taken from the title's before its call returns, as they
//!   were for a queue that waits (`crate::list::detach`).
//! - Title memory is read later than before, but before the lists run on the
//!   card and before the fence behind them, which is when the console's card
//!   reads it.
//! - What the layer lets go of "once every submission so far has finished"
//!   also waits for those on the line ([`due`]).
//! - At most one present is on the line: the title gets no further ahead
//!   than its next present.
//!
//! **Off unless asked for** (`SENTINEL_SUBMIT_LINE=1`, or by turns
//! `SENTINEL_AB=submit_line`). By turns of 6 s in the game, on an
//! RX 7700 XT, it changed the frame by -0.002 +/- 0.088 ms at equal draws and
//! left the card's idle time as it was (`20261228-100318-7c45dc`), though the
//! title never waited for it: the frame's length is not set by the title's
//! submitting thread. The relation above is one of busy frames, not of cause.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

struct State<J> {
    /// `None`: the place of a caller of [`Line::alone`].
    jobs: VecDeque<Option<J>>,
    /// Places given so far, and those whose work is done.
    given: u64,
    done: u64,
    /// The first place's work is being done.
    busy: bool,
}

/// Work in the order it was given, one piece at a time.
pub(crate) struct Line<J> {
    state: Mutex<State<J>>,
    /// Something was given, or the place at the front is free to begin.
    moved: Condvar,
    /// A piece of work is done.
    ended: Condvar,
}

/// Ends the work at the front, also when it unwinds.
struct Ends<'a, J>(&'a Line<J>);

impl<J> Drop for Ends<'_, J> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.busy = false;
        state.done += 1;
        drop(state);
        self.0.moved.notify_all();
        self.0.ended.notify_all();
    }
}

impl<J> Line<J> {
    pub(crate) const fn new() -> Self {
        Line {
            state: Mutex::new(State {
                jobs: VecDeque::new(),
                given: 0,
                done: 0,
                busy: false,
            }),
            moved: Condvar::new(),
            ended: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State<J>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Puts `job` behind everything given before: its place, for
    /// [`Line::wait`].
    pub(crate) fn push(&self, job: J) -> u64 {
        let mut state = self.state();
        state.jobs.push_back(Some(job));
        state.given += 1;
        let place = state.given;
        drop(state);
        self.moved.notify_all();
        place
    }

    /// Whether nothing is on the line or being done.
    pub(crate) fn idle(&self) -> bool {
        let state = self.state();
        state.done == state.given
    }

    /// Waits until the work at `place` is done.
    pub(crate) fn wait(&self, place: u64) {
        let mut state = self.state();
        while state.done < place {
            state = self.ended.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Does the next piece of work, once there is one: the worker's step.
    fn step(&self, work: impl FnOnce(J)) {
        let job = {
            let mut state = self.state();
            loop {
                if !state.busy && matches!(state.jobs.front(), Some(Some(_))) {
                    break;
                }
                let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
                state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.busy = true;
            state.jobs.pop_front().flatten()
        };
        let _ends = Ends(self);
        if let Some(job) = job {
            work(job);
        }
    }

    /// `work` on this thread, behind everything given before the call and
    /// ahead of everything given after it.
    pub(crate) fn alone<R>(&self, work: impl FnOnce() -> R) -> R {
        {
            let mut state = self.state();
            state.jobs.push_back(None);
            state.given += 1;
            let place = state.given;
            while state.busy || state.done + 1 < place {
                state = self.moved.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.busy = true;
            state.jobs.pop_front();
        }
        let _ends = Ends(self);
        work()
    }
}

thread_local! {
    /// This thread does a piece of the line's work: what it calls is part
    /// of it, and goes to no place of its own.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
    /// The piece of work this thread does has a submission to start that
    /// [`DUE`] counts.
    static STARTS: Cell<bool> = const { Cell::new(false) };
}

/// Marks this thread as doing the line's work until dropped.
struct Inside;

impl Inside {
    fn begin(starts: bool) -> Inside {
        INSIDE.set(true);
        STARTS.set(starts);
        Inside
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        // (Nothing was sent, as with no list left to run.)
        begun();
        INSIDE.set(false);
    }
}

static JOBS: Line<crate::queue::Job> = Line::new();

/// Submissions on the line that have not started ([`crate::host::started`]).
static DUE: AtomicU64 = AtomicU64::new(0);

/// Submissions that may start among those on the line without being on it:
/// the layer's own, made at once (the empty ray tracing structure, once).
const BESIDE: u64 = 2;

/// Since the last frame-rate line: pieces of work, microseconds the worker
/// did them, microseconds the title's threads waited for the line, and times
/// they did.
static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn add(count: usize, n: u64) {
    COUNTS[count].fetch_add(n, Ordering::Relaxed);
}

/// The submission this thread's piece of work was counted for has started
/// (`Host::submit`, behind the count of those started).
pub(crate) fn begun() {
    if STARTS.replace(false) {
        DUE.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The number of the last submission the title has made, on the line or
/// started: once it has finished, so has everything the title's lists of
/// before now can name. Never too low; higher by up to [`BESIDE`] while
/// submissions wait on the line.
pub(crate) fn due() -> u64 {
    // In this order: one that starts between the two is counted twice, not
    // missed.
    let waiting = DUE.load(Ordering::Acquire);
    let started = crate::host::started();
    if waiting == 0 { started } else { started + waiting + BESIDE }
}

/// Pieces of work done by the worker since the last report.
#[cfg(all(test, not(feature = "diagnostics")))]
pub(crate) fn jobs() -> u64 {
    COUNTS[0].load(Ordering::Relaxed)
}

/// Whether this thread does the line's work.
pub(crate) fn inside() -> bool {
    INSIDE.get()
}

/// Whether nothing waits on the line.
pub(crate) fn idle() -> bool {
    JOBS.idle()
}

/// `work` on this thread in its place in the line (see [`Line::alone`]);
/// at once from inside the line's work.
pub(crate) fn alone<R>(work: impl FnOnce() -> R) -> R {
    if inside() {
        return work();
    }
    let called = (!idle()).then(Instant::now);
    JOBS.alone(|| {
        if let Some(called) = called {
            add(2, called.elapsed().as_micros() as u64);
            add(3, 1);
        }
        let _inside = Inside::begin(false);
        work()
    })
}

/// Waits until everything the title has given so far is on the card's
/// queues, and its signals behind it.
pub(crate) fn drain() {
    if !inside() && !idle() {
        alone(|| ());
    }
}

/// Gives `job` to the worker; `starts`: it makes a submission.
pub(crate) fn push(job: crate::queue::Job, starts: bool) -> u64 {
    static WORKER: std::sync::Once = std::sync::Once::new();
    WORKER.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("sentinel-submit".into()).spawn(worker) {
            // Without it nothing would be submitted.
            crate::host::fail(format_args!("no thread to make the title's submissions: {e}"));
        }
        tracing::info!("submissions: prepared and sent by a thread of the layer's (SENTINEL_SUBMIT_LINE)");
    });
    if starts {
        DUE.fetch_add(1, Ordering::AcqRel);
    }
    JOBS.push(job)
}

/// Waits until the work at `place` ([`push`]) is done.
pub(crate) fn wait(place: u64) {
    let called = Instant::now();
    JOBS.wait(place);
    let us = called.elapsed().as_micros() as u64;
    if us > 0 {
        add(2, us);
        add(3, 1);
    }
}

fn worker() {
    crate::host::submit_thread();
    loop {
        JOBS.step(|job| {
            let began = Instant::now();
            let starts = job.starts();
            let _inside = Inside::begin(starts);
            // As on the title's thread, whose calls may not unwind: a line
            // that stops would leave the title waiting for good.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run())).is_err() {
                tracing::error!("submissions: the submitting thread panicked");
                std::process::abort();
            }
            add(0, 1);
            add(1, began.elapsed().as_micros() as u64);
        });
    }
}

/// The report's line, per frame.
pub(crate) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames);
    if !crate::frame_profile::utc_enabled() {
        return;
    }
    tracing::info!(
        "submit line: frames={frames:.0} jobs={:.1} worker_ms={:.3} title_waited_ms={:.3} title_waits={:.2}",
        c[0],
        c[1] / 1000.0,
        c[2] / 1000.0,
        c[3],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    /// A line whose worker adds what it is given to the list, `slow` each.
    fn listing(slow: Duration) -> (Arc<Line<u64>>, Arc<Mutex<Vec<u64>>>) {
        let line = Arc::new(Line::new());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (l, s) = (line.clone(), seen.clone());
        std::thread::spawn(move || {
            loop {
                l.step(|n| {
                    std::thread::sleep(slow);
                    s.lock().unwrap().push(n);
                });
            }
        });
        (line, seen)
    }

    #[test]
    fn giving_does_not_wait_and_work_is_done_in_order() {
        let (line, seen) = listing(Duration::from_millis(2));
        let began = Instant::now();
        let mut last = 0;
        for n in 0..50 {
            last = line.push(n);
        }
        assert!(began.elapsed() < Duration::from_millis(50), "giving waits for the work");
        assert!(!line.idle());
        line.wait(last);
        assert_eq!(*seen.lock().unwrap(), (0..50).collect::<Vec<_>>());
        assert!(line.idle());
    }

    #[test]
    fn what_runs_alone_keeps_its_place_between_the_rest() {
        let (line, seen) = listing(Duration::from_micros(200));
        for round in 0..100u64 {
            for n in 0..3 {
                line.push(round * 10 + n);
            }
            // By the caller, behind the three, with the worker standing.
            line.alone(|| seen.lock().unwrap().push(round * 10 + 3));
        }
        let wanted: Vec<u64> = (0..100).flat_map(|r| (0..4).map(move |n| r * 10 + n)).collect();
        assert_eq!(*seen.lock().unwrap(), wanted);
    }

    #[test]
    fn callers_on_several_threads_never_meet_and_none_is_lost() {
        let line: Arc<Line<u64>> = Arc::new(Line::new());
        let (working, sum) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let one = |working: &AtomicBool, sum: &AtomicU64, n: u64| {
            assert!(!working.swap(true, Ordering::AcqRel), "two at once");
            sum.fetch_add(n, Ordering::Relaxed);
            std::thread::yield_now();
            working.store(false, Ordering::Release);
        };
        {
            let (line, working, sum) = (line.clone(), working.clone(), sum.clone());
            std::thread::spawn(move || loop {
                line.step(|n| one(&working, &sum, n));
            });
        }
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let (line, working, sum) = (line.clone(), working.clone(), sum.clone());
                std::thread::spawn(move || {
                    for i in 0..500u64 {
                        if (i + t) % 3 == 0 {
                            line.alone(|| one(&working, &sum, 1));
                        } else {
                            line.push(1);
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        line.alone(|| ());
        assert_eq!(sum.load(Ordering::Relaxed), 2000);
        assert!(line.idle());
    }

    #[test]
    fn a_submission_on_the_line_counts_as_made_until_it_starts() {
        // (Other tests submit meanwhile: the count only rises.)
        let before = crate::host::started();
        DUE.fetch_add(1, Ordering::AcqRel);
        assert!(due() > before + BESIDE);
        {
            let _inside = Inside::begin(true);
            assert!(inside());
            begun();
            // Once, however many submissions the work makes.
            assert!(!STARTS.get());
            begun();
        }
        assert!(!inside());
        // Work that sent nothing gives its count back at its end.
        DUE.fetch_add(1, Ordering::AcqRel);
        let waiting = DUE.load(Ordering::Acquire);
        drop(Inside::begin(true));
        assert_eq!(DUE.load(Ordering::Acquire), waiting - 1);
    }
}
