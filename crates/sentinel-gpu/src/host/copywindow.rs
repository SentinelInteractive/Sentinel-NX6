//! The copy worker sends while a submission is being prepared.
//!
//! The worker (`crate::heapfeed`) sent under the submission lock. A submission
//! holds that lock for all of its preparing, some 5 ms a frame in the runs
//! `rph6-smoke-20261228-022718-f12b63` and `094817-dc20c4`, so what the title's
//! other threads staged meanwhile, and what the preparing itself adds, could
//! not leave before the submission's last drain. The submission then waits for
//! that drain: the copy fence had not been reached when its lists were sent in
//! 1.42 of the 1.50 ms a frame that submissions stood behind the copy queue.
//!
//! **The window** (`SENTINEL_COPIES_BESIDE`). A submission drains what waits
//! as it begins, opens the window, prepares, closes the window and drains the
//! rest. While it is open the worker may send, for that submission's number,
//! without the submission lock; and it is woken for a quarter of the usual
//! batch ([`open`]), so that little is left for the last drain.
//!
//! *Why the result is the same.* A send in the window is a drain the
//! submission could have made itself at that moment, between its first and its
//! last. *Order*: the worker takes and sends under the window's lock, and
//! closing the window takes that lock, so sends stay in the order their bytes
//! were taken, all of them ahead of the last drain and of the copy fence's
//! signal behind it. Nothing else of a submission uses the copy queue while its
//! window is open. *Lifetime*: what the worker uses is kept until the
//! submission has finished, whose queue waits for that signal. *Left out*:
//! pieces (the copy queue waits for their tile mappings) and readback objects'
//! bytes, which stay with the submission's own drains.
//!
//! **Fewer lists.** Smaller batches make more lists; two kinds that carry next
//! to nothing are saved ([`little`]): a submission's first drain, and a wake of
//! the worker for a batch that a submission has taken already. Those copies go
//! with the next batch, at the latest with the last drain.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64};

/// Where the submission under way is, as far as the worker is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Window {
    /// None is, or it has begun its last drain: the submission lock orders
    /// the worker's sends.
    Shut,
    /// It has the lock and its first drain is to come, which takes what
    /// waits. `woken`: the worker was, and left it to that.
    Before { woken: bool },
    /// The worker may send for submission `.0`.
    Open(u64),
}

/// Held by the worker from the taking of what it sends to the sending.
static WINDOW: Mutex<Window> = Mutex::new(Window::Shut);

/// Whether [`WINDOW`] is open, asked at every staged copy.
static OPEN: AtomicBool = AtomicBool::new(false);

fn window() -> std::sync::MutexGuard<'static, Window> {
    WINDOW.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the worker may send beside a submission now: it is woken for
/// smaller batches meanwhile.
pub(crate) fn open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// Copies and bytes under which a list of their own is not worth making.
const LITTLE_COPIES: usize = 32;
const LITTLE_BYTES: u64 = 64 << 10;

/// Whether copies of `lens` bytes are next to nothing. Looks at no more of
/// them than it takes to tell.
pub(crate) fn few(lens: impl ExactSizeIterator<Item = u64>) -> bool {
    lens.len() < LITTLE_COPIES && lens.fold(0u64, u64::saturating_add) < LITTLE_BYTES
}

/// Whether what waits for the copy queue, pieces aside, is next to nothing.
fn little() -> bool {
    (!crate::heapfeed::queued() || crate::heapfeed::few_queued())
        && (!crate::shadow::owned_sends_waiting() || crate::shadow::few_owned_sends())
}

/// Who sent copies: a submission's first drain, the worker beside a
/// submission, the worker between two, a submission's last drain.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(super) enum By {
    First = 0,
    Beside = 1,
    Between = 2,
    Last = 3,
}
const BY: usize = 4;

const LEFT_FIRST: usize = 3 * BY;
const LEFT_WAKES: usize = 3 * BY + 1;
const SHUT_US: usize = 3 * BY + 2;

/// Since the last frame line: per [`By`] sends, copies and bytes; first drains
/// and wakes of the worker left out for carrying next to nothing; microseconds
/// submissions waited for the worker as they closed the window.
static COUNTS: [AtomicU64; 3 * BY + 3] = [const { AtomicU64::new(0) }; 3 * BY + 3];

fn count(at: usize, n: u64) {
    COUNTS[at].fetch_add(n, Ordering::Relaxed);
}

/// Copies sent, whatever [`copy_runs`] leaves out of them.
pub(super) fn sent(by: By, copies: u64, bytes: u64) {
    if copies != 0 {
        for (i, n) in [1, copies, bytes].into_iter().enumerate() {
            count(3 * by as usize + i, n);
        }
    }
}

/// For the frame-rate line. With the switch on or off.
pub(super) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    if !crate::frame_profile::utc_enabled() {
        return;
    }
    let of = |by: By| {
        let at = 3 * by as usize;
        format!(
            "{:.1}/{:.1}/{:.3}",
            c[at] as f64 / frames,
            c[at + 1] as f64 / frames,
            c[at + 2] as f64 / 1e6 / frames
        )
    };
    tracing::info!(
        "copy drains (sends/copies/MB a frame): frames={frames:.0} first={} beside={} between={} last={} \
         first_left={:.1} wakes_left={:.1} shut_wait_ms={:.3}",
        of(By::First),
        of(By::Beside),
        of(By::Between),
        of(By::Last),
        c[LEFT_FIRST] as f64 / frames,
        c[LEFT_WAKES] as f64 / frames,
        c[SHUT_US] as f64 / 1e3 / frames,
    );
}

/// A submission's window, from the taking of the submission lock on. Shut
/// when dropped, if it was not before.
pub(super) struct Submission {
    on: bool,
}

impl Submission {
    /// The submission lock was just taken. `on`: whether the worker may send
    /// beside this one, which then drains first whatever waits.
    pub(super) fn begin(on: bool) -> Submission {
        if on {
            *window() = Window::Before { woken: false };
        }
        Submission { on }
    }

    /// Whether the first drain is worth its list.
    pub(super) fn drains_first(&self) -> bool {
        if self.on && !crate::pieces::copies_waiting() && little() {
            count(LEFT_FIRST, 1);
            return false;
        }
        true
    }

    /// Behind the first drain of submission `number`: the worker may send.
    pub(super) fn open(&self, number: u64) {
        if !self.on {
            return;
        }
        let before = std::mem::replace(&mut *window(), Window::Open(number));
        OPEN.store(true, Ordering::Relaxed);
        if before == (Window::Before { woken: true }) {
            // What it was woken for may have come behind the first drain.
            crate::heapfeed::wake_worker();
        }
    }

    /// Ahead of the last drain: what the worker has taken it has sent, and it
    /// takes no more before the submission lock is free.
    pub(super) fn shut(&mut self) {
        if !std::mem::take(&mut self.on) {
            return;
        }
        OPEN.store(false, Ordering::Relaxed);
        let since = std::time::Instant::now();
        *window() = Window::Shut;
        count(SHUT_US, since.elapsed().as_micros() as u64);
    }
}

impl Drop for Submission {
    fn drop(&mut self) {
        self.shut();
    }
}

impl Host {
    /// [`Host::send_announced`] beside a submission being prepared. True if
    /// that is all there is to do now: sent, or left to the submission's first
    /// drain or to a larger batch.
    fn send_beside(&self) -> bool {
        let mut window = window();
        match &mut *window {
            Window::Shut => false,
            Window::Before { woken } => {
                *woken = true;
                true
            }
            Window::Open(number) => {
                if little() {
                    count(LEFT_WAKES, 1);
                } else {
                    let (copies, bytes) = self.copies_announced(*number);
                    sent(By::Beside, copies, bytes);
                }
                true
            }
        }
    }

    /// The copy worker's drain (`crate::heapfeed`): the fed heap's staged
    /// copies and those of buffer objects and taken buffers go to the copy
    /// queue. Beside a submission whose window is open they go for that one.
    /// Otherwise they go ahead of the next submission: the submission lock
    /// orders them with every other copy send and fence signal, and holds the
    /// next submission's number still. Either way that submission waits for
    /// these copies before its lists, and what they use is kept until it has
    /// finished.
    ///
    /// Lists submitted already are not ordered against these copies, as they
    /// are not against a submission's own ([`Host::small_and_heap_send`]).
    pub(crate) fn send_announced(&self) {
        // A submission has the lock for a moment before its window says so.
        for _ in 0..8 {
            if self.send_beside() {
                return;
            }
            match self.submitted.try_lock() {
                Ok(submitted) => return self.send_between(submitted),
                Err(std::sync::TryLockError::Poisoned(e)) => {
                    return self.send_between(e.into_inner());
                }
                Err(std::sync::TryLockError::WouldBlock) => std::thread::yield_now(),
            }
        }
        self.send_between(self.submitted.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// [`Host::send_announced`] under the submission lock.
    fn send_between(&self, _submitted: std::sync::MutexGuard<'_, [u64; 2]>) {
        let number = started() + 1;
        let copies = if beside() && !idlefeed::feeds() && little() {
            count(LEFT_WAKES, 1);
            (0, 0)
        } else {
            self.copies_announced(number)
        };
        sent(By::Between, copies.0, copies.1);
        self.feed_dry(number, copies);
    }
}

/// Whether submissions open a window: the switch, and the drains it lies
/// between.
pub(super) fn beside() -> bool {
    crate::perf_flags::copies_beside()
        && crate::perf_flags::opt_copy_batch()
        && crate::perf_flags::first_send()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queues::GRAPHICS;
    use std::time::Duration;

    /// The switch as a test wants it, until dropped.
    struct Switched;

    impl Switched {
        fn to(on: bool) -> Switched {
            *crate::perf_flags::BESIDE_FOR_TEST.lock().unwrap() = Some(on);
            Switched
        }
    }

    impl Drop for Switched {
        fn drop(&mut self) {
            *crate::perf_flags::BESIDE_FOR_TEST.lock().unwrap() = None;
        }
    }

    fn sends(by: By) -> u64 {
        COUNTS[3 * by as usize].load(Ordering::Relaxed)
    }

    /// Title memory of an object of the test's and its copy; one upload of it
    /// is worth a list.
    struct Object {
        title: Vec<u8>,
        copy: std::sync::Arc<crate::shadow::Shadow>,
    }

    const LEN: usize = LITTLE_BYTES as usize + 5000;

    impl Object {
        fn new(value: u8) -> Object {
            let title = vec![value; LEN];
            let copy = crate::shadow::object_for_test(title.as_ptr() as usize, LEN);
            Object { title, copy }
        }

        fn write(&mut self, value: u8) {
            self.title.fill(value);
            crate::shadow::close_for_test(&self.copy, false);
        }
    }

    /// Empties what earlier tests left.
    fn drained() -> &'static Host {
        let host = host().expect("a device");
        settle_for_fence();
        host.send_between(host.submitted.lock().unwrap_or_else(|e| e.into_inner()));
        host
    }

    /// The submission that copies sent here were for: other tests feign the end
    /// of the next one, which must not free what no fence has covered.
    fn submit_empty(host: &Host) {
        let list = host.new_list().unwrap();
        list.close_title();
        host.execute(&[&list]);
        list.release();
        settle_for_fence();
    }

    #[test]
    fn no_window_unless_asked_for() {
        for var in ["SENTINEL_COPIES_BESIDE", "SENTINEL_AB"] {
            if std::env::var_os(var).is_some() {
                return;
            }
        }
        assert!(!beside());
        let mut s = Submission::begin(beside());
        assert!(s.drains_first());
        s.open(7);
        assert!(!open());
        assert_eq!(*window(), Window::Shut);
        s.shut();
        let _switched = Switched::to(true);
        assert!(beside());
    }

    #[test]
    fn next_to_nothing_is_few_copies_and_few_bytes() {
        assert!(few([].into_iter()));
        assert!(few([LITTLE_BYTES - 1].into_iter()));
        assert!(!few([LITTLE_BYTES - 1, 1].into_iter()));
        assert!(!few([u64::MAX, 2].into_iter()));
        assert!(few(vec![1; LITTLE_COPIES - 1].into_iter()));
        assert!(!few(vec![1; LITTLE_COPIES].into_iter()));
    }

    /// The submission lock is held throughout: the worker sends in the window
    /// and nowhere else, for the submission's own number.
    #[test]
    fn the_worker_sends_beside_a_submission_only_in_its_window() {
        let _switched = Switched::to(true);
        let host = drained();
        let mut object = Object::new(1);
        let submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
        let number = started() + 1;
        let mut s = Submission::begin(true);

        // Before the first drain it leaves everything to that.
        object.write(2);
        let before = sends(By::Beside);
        host.send_announced();
        assert_eq!(sends(By::Beside), before);
        assert!(crate::shadow::owned_sends_waiting());
        assert_eq!(*window(), Window::Before { woken: true });
        assert!(s.drains_first());

        s.open(number);
        assert!(open());
        host.send_announced();
        assert_eq!(sends(By::Beside), before + 1);
        assert!(!crate::shadow::owned_sends_waiting());
        assert!(
            COPY_LISTS
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.0 == number && l.1.is_some())
        );

        // Shut, it waits for the lock.
        s.shut();
        assert!(!open());
        object.write(3);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| host.send_announced());
            std::thread::sleep(Duration::from_millis(50));
            assert!(!worker.is_finished());
            assert!(crate::shadow::owned_sends_waiting());
            assert_eq!(sends(By::Beside), before + 1);
            drop(submitted);
            worker.join().unwrap();
        });
        assert!(!crate::shadow::owned_sends_waiting());
        assert_eq!(sends(By::Beside), before + 1);
        submit_empty(host);
    }

    /// Stopped between taking an upload and sending it, the worker still holds
    /// the window: the last drain, with later bytes, cannot overtake it.
    #[test]
    fn the_worker_holds_the_window_from_taking_to_sending() {
        let _switched = Switched::to(true);
        let host = drained();
        let mut object = Object::new(1);
        {
            let _submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            let mut s = Submission::begin(true);
            s.open(started() + 1);
            object.write(2);
            std::thread::scope(|scope| {
                // The worker asks for it for its list, behind the taking.
                let lists = COPY_LISTS.lock().unwrap();
                let worker = scope.spawn(|| host.send_announced());
                let until = std::time::Instant::now() + Duration::from_secs(10);
                while crate::shadow::owned_sends_waiting() {
                    assert!(std::time::Instant::now() < until, "nothing taken");
                    std::thread::yield_now();
                }
                // Time to let go of the window, if it did.
                std::thread::sleep(Duration::from_millis(50));
                let held = WINDOW.try_lock().is_err();
                drop(lists);
                worker.join().unwrap();
                assert!(held);
            });
            s.shut();
        }
        submit_empty(host);
    }

    /// Closing waits for a send under way: the last drain is behind it.
    #[test]
    fn the_window_shuts_behind_a_send_under_way() {
        let mut s = Submission::begin(true);
        s.open(1);
        let sending = window();
        std::thread::scope(|scope| {
            let shutting = scope.spawn(|| s.shut());
            std::thread::sleep(Duration::from_millis(50));
            assert!(!shutting.is_finished());
            drop(sending);
            shutting.join().unwrap();
        });
        assert_eq!(*window(), Window::Shut);
        // Dropped without closing it (a panic, a return): shut as well.
        let s = Submission::begin(true);
        s.open(2);
        drop(s);
        assert_eq!(*window(), Window::Shut);
        assert!(!open());
    }

    #[test]
    fn next_to_nothing_waits_for_a_larger_batch() {
        let _switched = Switched::to(true);
        let host = drained();
        let title = vec![5u8; 256];
        let copy = crate::shadow::object_for_test(title.as_ptr() as usize, title.len());
        crate::shadow::close_for_test(&copy, false);
        {
            let _submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            let mut s = Submission::begin(true);
            assert!(!s.drains_first());
            s.open(started() + 1);
            host.send_announced();
            assert!(crate::shadow::owned_sends_waiting());
            s.shut();
        }
        host.send_announced();
        assert!(crate::shadow::owned_sends_waiting());
        // Off, the worker sends whatever waits.
        let _off = Switched::to(false);
        host.send_announced();
        assert!(!crate::shadow::owned_sends_waiting());
        submit_empty(host);
    }

    /// Submissions sent ahead by the production path while a worker sends
    /// whenever it can and another thread closes objects of its own: each reads
    /// what was written before it, of its object written twice.
    #[test]
    #[ignore = "needs SENTINEL_TEST_WARP=1"]
    fn submissions_read_what_was_written_before_them_with_a_worker_beside() {
        assert!(warp_for_test(), "set SENTINEL_TEST_WARP=1");
        for on in [true, false] {
            let _switched = Switched::to(on);
            submissions_with_a_worker_beside(on);
        }
    }

    fn submissions_with_a_worker_beside(on: bool) {
        const ROUNDS: usize = 300;
        const READ: usize = 256;
        let host = drained();
        let (output, result) = host
            .shared_buffer(Pool::Bind, (ROUNDS * READ) as u64)
            .unwrap();
        let before = sends(By::Beside);
        let stop = AtomicBool::new(false);
        let mut objects = Vec::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    host.send_announced();
                    std::thread::yield_now();
                }
            });
            scope.spawn(|| {
                let mut object = Object::new(0);
                let mut value = 0u8;
                while !stop.load(Ordering::Relaxed) {
                    value = value.wrapping_add(1);
                    object.write(value);
                    std::thread::sleep(Duration::from_micros(200));
                }
                settle_for_fence();
            });
            for round in 0..ROUNDS {
                let value = round as u8;
                let mut object = Object::new(!value);
                object.write(!value);
                if round % 3 == 0 {
                    std::thread::yield_now();
                }
                object.write(value);
                let list = host.new_list().unwrap();
                // SAFETY: an open list and live buffers.
                unsafe {
                    list.list.CopyBufferRegion(
                        &output,
                        (round * READ) as u64,
                        &object.copy.buffer,
                        (LEN - READ) as u64 & !3,
                        READ as u64,
                    );
                }
                list.close_title();
                host.execute_late(
                    vec![crate::list::ownership_tests::detached(list)],
                    vec![0],
                    GRAPHICS,
                    [0; 2],
                );
                objects.push(object);
            }
            stop.store(true, Ordering::Relaxed);
        });
        // (The worker's and the other thread's last sends as well.)
        submit_empty(host);
        for round in 0..ROUNDS {
            // SAFETY: every submission has landed.
            let got = unsafe { std::slice::from_raw_parts(result.add(round * READ), READ) };
            assert!(got.iter().all(|&b| b == round as u8), "round {round}");
        }
        // SAFETY: a plain query.
        unsafe { host.device.GetDeviceRemovedReason().unwrap() };
        assert!(host.log_messages().is_none());
        assert_eq!(sends(By::Beside) > before, on, "sends in the window");
        assert_eq!(*window(), Window::Shut);
    }
}
