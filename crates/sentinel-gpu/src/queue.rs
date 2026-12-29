//! Command queues. Submitted lists run on the host GPU and are waited for,
//! so fence signals complete at once.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::object::{self, E_INVALIDARG, HRESULT, Iid, Object, QUEUE, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

const QUEUE_IIDS: [Iid; 4] = [
    guid(
        0x0ec870a6,
        0x5d7e,
        0x4c22,
        [0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueDesc {
    kind: u32,
    priority: i32,
    flags: u32,
    nodes: u32,
}

/// The title reads the list type right after the header.
#[repr(C)]
struct Queue {
    object: Object,
    kind: u32,
    desc: QueueDesc,
    /// What the queue was given after a wait for a fence that had not been
    /// reached, in order; it runs when the fence gets there.
    held: std::sync::Mutex<Vec<Held>>,
    /// Held while a submission's lists go to the host, which may be in
    /// parts (`crate::host::Host::execute_in_parts`): no other thread's
    /// lists for this queue come between them.
    sending: std::sync::Mutex<()>,
}
const _: () = assert!(std::mem::offset_of!(Queue, kind) == 0x10);

/// One thing a waiting queue holds back.
enum Held {
    /// The queue waits for the fence (its address) to reach the value.
    Wait(usize, u64),
    /// A list of the next submission waits for a memory value.
    Value(crate::list::ValueWait),
    /// A submission: the lists' host sides, taken from the title's lists
    /// (which it may reset meanwhile), and the order they run in; and per
    /// host queue (`crate::queues`) the fence value from which the card has
    /// run what came before the bottom-of-pipe write that met a wait before
    /// it ([`value_met`]; 0: none).
    Run(Vec<crate::list::Detached>, Vec<usize>, [u64; 2]),
    /// A signal of the queue's, due after what it holds before it.
    Signal(usize, u64),
}

/// The queues that hold something (their addresses). A queue is taken off
/// it and freed with this lock and [`RELEASING`] held ([`release`]): who
/// reads a queue through it holds one of the two.
static WAITING: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// One pass of [`release_held`] at a time. A queue's own submissions keep
/// their order without it: a pass holds the queue's `held` lock from
/// taking a submission off its front until the submission is sent, so a
/// second pass cannot send the one behind it first. What it orders is the
/// pass's last word, [`STANDS_AT_VALUE`]: each pass says whether a queue
/// is left standing at an unmet memory value, and with two passes at once
/// an older pass's "no" could land after a newer pass's "yes", and the
/// watcher ([`watch_values`]) would sleep while a queue stands at the gate.
/// It is held for the whole pass, waits for the card included, and is not
/// narrowed: every wait for the card inside a pass is also under the host's
/// submission lock (a submission sent or waited for, a settle for a value
/// wait), which any caller that could send work needs as well, so a
/// narrower lock would free no one to send. It also keeps a queue from
/// being freed while a pass reads it from its copy of [`WAITING`]
/// ([`release`]).
static RELEASING: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Set when a speculative `release_held(false, _)` sees `RELEASING` busy and
/// returns without blocking; the current holder re-checks after its pass.
static RECHECK: AtomicBool = AtomicBool::new(false);

/// Who waits to take [`RELEASING`] ([`RELEASE_WAITED`]'s places).
#[derive(Clone, Copy)]
pub(crate) enum Releaser {
    /// The title's queue calls: a submission, a wait, the release of a
    /// queue.
    Queue = 0,
    /// The title's present.
    Present = 1,
    /// A fence set at once by a signal (`crate::fence`): the title's
    /// signal on the fence, or a queue's that nothing holds back.
    Fence = 2,
    /// The thread that looks at the queues after a landing
    /// (`crate::host`).
    Helper = 3,
    /// The thread that watches the memory value a queue stands at
    /// ([`watch_values`]).
    Watcher = 4,
}

/// Since the last frame-rate line: microseconds spent waiting to take
/// [`RELEASING`], by [`Releaser`].
static RELEASE_WAITED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// [`RELEASING`], taken for `by`, its wait counted.
fn releasing(by: Releaser) -> std::sync::MutexGuard<'static, ()> {
    let waiting = std::time::Instant::now();
    let one = crate::waitcause::lock_wait(crate::waitcause::Cause::Releasing, &RELEASING);
    RELEASE_WAITED[by as usize].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
    one
}

/// For the frame-rate line: [`RELEASE_WAITED`] since the last one, and
/// zeroed.
pub(crate) fn release_waited() -> [u64; 5] {
    RELEASE_WAITED
        .each_ref()
        .map(|w| w.swap(0, Ordering::Relaxed))
}

/// Whether a queue stands at a wait for a memory value that is not met
/// ([`release_held`] says so each time it has looked), and the word for the
/// thread that watches such memory ([`watch_values`]).
static STANDS_AT_VALUE: (std::sync::Mutex<bool>, std::sync::Condvar) =
    (std::sync::Mutex::new(false), std::sync::Condvar::new());

/// The sleep between two reads of the memory a queue stands at, once
/// [`CLOSE_WATCH`] is over. Windows makes about 500 us of it.
const VALUE_WATCH: std::time::Duration = std::time::Duration::from_micros(100);

/// How long from the start of a stand the memory is read without sleeping:
/// a sleep's 500 us is time the card may stand idle. Past it the wait is a
/// long one, and is not worth a processor.
const CLOSE_WATCH: std::time::Duration = std::time::Duration::from_millis(2);

/// The least time between two reads in [`CLOSE_WATCH`]: a read takes the
/// locks of the waiting queues for a moment.
const CLOSE_GAP: std::time::Duration = std::time::Duration::from_micros(5);

/// What the watcher does before its next read, `stood` after the stand
/// began: true to sleep, false to only give way ([`CLOSE_WATCH`]).
fn watch_sleeps(close: bool, stood: std::time::Duration) -> bool {
    !close || stood >= CLOSE_WATCH
}

/// Counts the stands at memory values: up each time a queue may stand at a
/// new one ([`submit_cut`], [`drain_held`]). The watcher is not told when a
/// queue goes from one value to the next without it, and must not go on with
/// the old stand's time.
static STANDS: AtomicU64 = AtomicU64::new(0);

/// When the stand being watched began, and its number in [`STANDS`].
#[derive(Default)]
struct Stand(Option<(u64, std::time::Instant)>);

impl Stand {
    /// The time stand `number` began: now, if it is not the one watched.
    fn began(&mut self, number: u64) -> std::time::Instant {
        match self.0 {
            Some((n, at)) if n == number => at,
            _ => self.0.insert((number, std::time::Instant::now())).1,
        }
    }
}

/// Since the last frame-rate line: values the watcher saw met, those of
/// them seen without a sleep before, and microseconds from the start of
/// each such stand to its value being seen.
static VALUE_SEEN: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// For the frame-rate line: [`VALUE_SEEN`] since the last one, and zeroed.
pub(crate) fn value_seen() -> [u64; 3] {
    VALUE_SEEN.each_ref().map(|n| n.swap(0, Ordering::Relaxed))
}

/// Whether a queue stands at a memory value that is there now. Without a
/// wait for a lock a looker holds: it looks itself.
fn stood_value_met() -> bool {
    WAITING.try_lock().is_ok_and(|waiting| {
        waiting.iter().any(|&q| {
            // SAFETY: a live queue: one is freed and taken off the list with the list locked ([`release`]).
            let held = unsafe { &(*(q as *const Queue)).held };
            held.try_lock()
                .is_ok_and(|held| matches!(held.first(), Some(Held::Value(wait)) if wait.met()))
        })
    })
}

/// The thread that reads the memory value a queue stands at, while one
/// does, and has the queues looked at once it is met.
///
/// A queue's wait for a memory value is the card's on the console: the
/// card goes on when the value is there, whoever stored it. The title
/// stores one such value with its CPU, with no call of ours behind the
/// store: its CPU gate word, by a job that nothing on its CPU waits for.
/// Everything else that
/// looks at the queues is a call of the title's or a landing of ours
/// ([`release_held`]'s callers), and the title need not make one: its
/// render thread, in a synchronous texture read-back, submits and then
/// spins on its fence's memory, the signal of which the queue holds behind
/// the gate's wait. With the store after the last look, no frame followed
/// (five runs, the first frame of the world at a cap of
/// 60).
fn watch_values() {
    crate::host::frame_thread();
    let close = crate::perf_flags::close_value_watch();
    let mut stand = Stand::default();
    loop {
        {
            let mut stands = lock(&STANDS_AT_VALUE.0);
            while !*stands {
                stand = Stand::default();
                let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
                stands = STANDS_AT_VALUE
                    .1
                    .wait(stands)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
        let began = stand.began(STANDS.load(Ordering::Relaxed));
        let sleeps = watch_sleeps(close, began.elapsed());
        if sleeps {
            std::thread::sleep(VALUE_WATCH);
        } else {
            let read = std::time::Instant::now();
            // A thread ready to run here goes first: it may be the one that
            // stores the value.
            std::thread::yield_now();
            while read.elapsed() < CLOSE_GAP {
                std::hint::spin_loop();
            }
        }
        if stood_value_met() {
            // What the queues stand at after this is a new stand.
            stand = Stand::default();
            let stood = began.elapsed().as_micros() as u64;
            for (sum, n) in VALUE_SEEN.iter().zip([1, u64::from(!sleeps), stood]) {
                sum.fetch_add(n, Ordering::Relaxed);
            }
            static SEEN: AtomicU64 = AtomicU64::new(0);
            let seen = SEEN.fetch_add(1, Ordering::Relaxed) + 1;
            if seen <= 4 || seen.is_power_of_two() {
                tracing::debug!(
                    times = seen,
                    "queues: a memory value a queue stood at was stored with no call behind it; the queues are looked at"
                );
            }
            release_held(false, Releaser::Watcher);
        }
    }
}

/// Says whether a queue stands at an unmet wait for a memory value
/// ([`STANDS_AT_VALUE`]), and starts the thread that watches for it.
fn stands_at_value(stands: bool) {
    let mut now = lock(&STANDS_AT_VALUE.0);
    if *now == stands {
        return;
    }
    *now = stands;
    drop(now);
    if stands {
        static WATCHER: std::sync::Once = std::sync::Once::new();
        WATCHER.call_once(|| {
            if let Err(e) = std::thread::Builder::new().name("sentinel-value-wait".into()).spawn(watch_values) {
                tracing::warn!(error = %e, "queues: no thread to watch the memory values they wait for");
            }
        });
        STANDS_AT_VALUE.1.notify_one();
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// Queues wait for fences, and a list is cut into host lists at its waits
// for memory values (`crate::list::cut`): a queue runs a submission part by
// part ([`submit_cut`]), standing at each wait until the value is in
// memory, with everything recorded before the wait run and its
// bottom-of-pipe writes done, as on the console.
//
// Holding a submission whole made the title's queues wait for each other:
// a graphics submission was held for a value a compute list writes, and
// that compute list for a value an earlier list of the same graphics
// submission writes. Nothing moved until the present forced it, and the
// title reached its present only after waiting about 2.5 s, every frame
// (four runs: 2.4-2.9 s from the last submission to the present call,
// 13-32 ms before waits were honoured; the frame's main graphics
// submissions, 88 lists, ran forced, the compute lists before them).
// Held list by list a wait still held its whole list: the title's lists
// are chains of jobs, each behind a wait for a value another queue's list
// writes in the middle of its own chain (one frame: a compute
// list of 433 commands with 13 waits; graphics lists of the form "341
// dispatches, wait, draws"), so two lists each waited for a write behind
// the other's wait and only the present moved them, in the wrong order.
//
// A present runs what queues still hold: a wait is not kept across frames.

/// A call of the title's on a queue, waiting its turn on the line of
/// submissions (`crate::submitline`).
pub(crate) enum Job {
    /// Lists without waits: the queue, what was taken from them and the order
    /// they run in.
    Run(usize, Vec<crate::list::Detached>, Vec<usize>, crate::dlssfg::Taken),
    /// A signal: the queue, the fence and the value.
    Signal(usize, usize, u64),
    Present(Shown),
}

// SAFETY: host lists and D3D12 objects (free-threaded), used by one thread
// at a time: the title's gave them up with its call. The queue and the fence
// are addresses of the title's objects: a queue is released in its place in
// the line ([`release`]), and a fence is kept by the title until its value is
// reached, as for a signal behind the flights ([`crate::host::late_signal`]).
unsafe impl Send for Job {}

impl Job {
    /// Whether it makes a submission.
    pub(crate) fn starts(&self) -> bool {
        !matches!(self, Job::Signal(..))
    }

    pub(crate) fn run(self) {
        match self {
            Job::Run(q, taken, order, noted) => {
                let _call = crate::waitcause::submit_call();
                let _zones = crate::submitzones::enter(crate::submitzones::Place::Queue);
                run_taken(q as This, taken, order);
                crate::dlssfg::submitted(noted);
                let _release = crate::waitcause::phase(crate::waitcause::SubmitPhase::Release);
                release_held(false, Releaser::Queue);
            }
            Job::Signal(q, fence, value) => {
                signal_now(q as This, fence as This, value);
            }
            Job::Present(shown) => present_now(shown),
        }
    }
}

/// Whether the title's submissions may be made by the layer's thread now:
/// nothing on it is counted or paced by the title's own calls, no queue holds
/// anything back (what follows a wait is given to the queue by the title's
/// thread, which looks at what is free to run), and a submission is one
/// flight (`crate::submitline::due` counts it as one).
fn lines_up() -> bool {
    !cfg!(feature = "diagnostics")
        && crate::perf_flags::submit_line()
        && crate::host::late()
        && !crate::submitline::inside()
        && !crate::perf_flags::early_start()
        && !crate::dlssfg::generates()
        && !crate::reflex::told()
        && lock(&WAITING).is_empty()
}

/// Lists without waits go to the card, or behind what their queue holds by
/// now.
fn run_taken(this: This, taken: Vec<crate::list::Detached>, order: Vec<usize>) {
    let Some(host) = crate::host::host() else {
        return;
    };
    {
        let mut held = lock(&queue(this).held);
        if !held.is_empty() {
            held.push(Held::Run(taken, order, [0; 2]));
            return;
        }
    }
    let _sending = lock(&queue(this).sending);
    host.execute_in_parts(taken, order, crate::queues::for_kind(queue(this).kind), [0; 2]);
}

/// A submission to a queue whose lists are cut at their waits.
/// The lists before the first one that waits run at once if the queue
/// holds nothing; the rest goes behind what the queue holds, part by part
/// (`crate::list::detach_parts`): the waits of a part, then its host
/// lists. [`release_held`] runs the queue's line as far as the values are
/// there, now and whenever a submission has run.
fn submit_cut(this: This, lists: &[This]) {
    let Some(host) = crate::host::host() else {
        return;
    };
    let first = {
        let _detach = crate::waitcause::phase(crate::waitcause::SubmitPhase::Detach);
        if lock(&queue(this).held).is_empty() {
            lists
                .iter()
                .position(|&l| crate::list::cut_list(l))
                .unwrap_or(lists.len())
        } else {
            0
        }
    };
    #[cfg(feature = "diagnostics")]
    crate::capture::op(this as usize, || {
        let named: Vec<String> = lists
            .iter()
            .map(|&l| match crate::list::host_list(l) {
                Some(h) => format!("{:#x}", std::ptr::from_ref(&*h) as usize),
                None => format!("title {l:?}"),
            })
            .collect();
        format!(
            "SUBMIT queue kind {:?} held {} lists {named:?} (the first {first} run at once, the rest part by part)",
            Some(queue(this).kind),
            first < lists.len()
        )
    });
    if first > 0 && crate::host::late() {
        // Sent to the card and not waited for: their host sides are taken
        // from the title's lists (which it may reset before they have run)
        // and come back, with their tables' slots, when they are settled.
        let _sending = lock(&queue(this).sending);
        let (taken, order) = {
            let _detach = crate::waitcause::phase(crate::waitcause::SubmitPhase::Detach);
            crate::list::detach(&lists[..first])
        };
        host.execute_in_parts(
            taken,
            order,
            crate::queues::for_kind(queue(this).kind),
            [0; 2],
        );
    } else if first > 0 {
        let pins: Vec<_> = lists[..first]
            .iter()
            .copied().collect::<std::collections::BTreeSet<_>>().into_iter()
            .filter_map(|l| crate::list::host_lists_of(l).map(|pin| (l, pin)))
            .collect();
        let now: Vec<_> = lists[..first].iter().flat_map(|l| {
            pins.iter().find(|p| p.0 == *l).into_iter().flat_map(|p| p.1.hosts())
        }).collect();
        host.execute(&now);
        drop(now);
        drop(pins);
        // They have run: their descriptor tables' slots are free again, as
        // on the path without cuts ([`execute`]). This path replaced that
        // one without the call, so the lists that run at once kept their
        // slots until the title's reset and the ring ran out as before
        // (one run: 3,143 of 15,942 tables refused in one frame).
        crate::list::tables_done(&lists[..first]);
    }
    // An upscaler dispatch among them is the one the next present's frame
    // generation goes by, whether its list runs now or is held at a wait:
    // the present runs what the queues still hold before it shows anything.
    crate::dlssfg::submitted(crate::dlssfg::take(lists));
    if first < lists.len() {
        let parts = {
            let _detach = crate::waitcause::phase(crate::waitcause::SubmitPhase::Detach);
            crate::list::detach_parts(&lists[first..])
        };
        static SEEN: AtomicU64 = AtomicU64::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::debug!(
                kind = queue(this).kind,
                lists = lists.len(),
                run_at_once = first,
                parts = parts.len(),
                waits = parts.iter().map(|p| p.0.len()).sum::<usize>(),
                "queues: a submission is given to its queue part by part (its lists wait for memory values)"
            );
        }
        {
            let mut held = lock(&queue(this).held);
            for (waits, taken, order) in parts {
                held.extend(waits.into_iter().map(Held::Value));
                held.push(Held::Run(taken, order, [0; 2]));
            }
        }
        let mut waiting = lock(&WAITING);
        if !waiting.contains(&(this as usize)) {
            waiting.push(this as usize);
        }
        drop(waiting);
        STANDS.fetch_add(1, Ordering::Relaxed);
    }
    // What ran may be what another queue waits for, and what was just
    // given to the queue may be free to run already.
    {
        let _release = crate::waitcause::phase(crate::waitcause::SubmitPhase::Release);
        release_held(false, Releaser::Queue);
    }
}

/// Adds `what()` to what the queue holds, if it holds anything (it waits
/// for a fence): whether it was added.
fn hold(this: This, what: impl FnOnce() -> Held) -> bool {
    if this.is_null() {
        return false;
    }
    let mut held = lock(&queue(this).held);
    if held.is_empty() {
        return false;
    }
    held.push(what());
    true
}

fn drain_held(all: bool) {
    // Whether a queue is left standing at a memory value: the last pass
    // over the queues says (it moves nothing).
    let mut at_value;
    loop {
        at_value = false;
        let queues = lock(&WAITING).clone();
        let mut moved = false;
        for q in queues {
            // SAFETY: a live queue: one is freed and taken off the list
            // only with `RELEASING` held, which this pass holds
            // ([`release`]).
            let held = unsafe { &(*(q as *const Queue)).held };
            let mut held = lock(held);
            loop {
                let met = match held.first() {
                    None => {
                        crate::waitcause::queue_stands(q, None);
                        break;
                    }
                    Some(&Held::Wait(fence, value))
                        if !all && crate::fence::value(fence as This) < value =>
                    {
                        crate::waitcause::queue_stands(
                            q,
                            Some(crate::waitcause::Cause::HeldFence),
                        );
                        break;
                    }
                    Some(Held::Value(wait)) => match value_met(wait) {
                        None if !all => {
                            at_value = true;
                            crate::waitcause::queue_stands(
                                q,
                                Some(crate::waitcause::Cause::HeldValue),
                            );
                            break;
                        }
                        met => met,
                    },
                    Some(_) => None,
                };
                match held.remove(0) {
                    Held::Wait(..) => crate::waitcause::queue_stands(q, None),
                    Held::Value(wait) => {
                        crate::waitcause::queue_stands(q, None);
                        // The part behind the wait goes behind the write
                        // that meets it, on whichever host queue.
                        if let Some(after) = met
                            && let Some(Held::Run(_, _, behind)) =
                                held.iter_mut().find(|h| matches!(h, Held::Run(..)))
                        {
                            for (b, a) in behind.iter_mut().zip(after) {
                                *b = (*b).max(a);
                            }
                        }
                        // Passed at a present without being met: what the
                        // queue stood at.
                        if all && met.is_none() {
                            static SEEN: AtomicU64 = AtomicU64::new(0);
                            if SEEN.fetch_add(1, Ordering::Relaxed) < 16 {
                                tracing::warn!(
                                    queue = format_args!("{q:#x}"),
                                    ?wait,
                                    "queues: a wait for a memory value was not met at a present; the queue runs on"
                                );
                            }
                        }
                    }
                    Held::Run(lists, order, after) => {
                        // Diagnostics: the fed heap's check names the
                        // lists a released part (`crate::heapfeed::Released`).
                        #[cfg(feature = "diagnostics")]
                        let _released = crate::heapfeed::Released::part();
                        #[cfg(feature = "diagnostics")]
                        crate::capture::op(q, || {
                            format!(
                                "RUN held submission of {} lists (forced {all})",
                                order.len()
                            )
                        });
                        // Diagnostics: the part behind this one stands at
                        // waits that are met already, so the two could have
                        // been one host submission (one wait for the card,
                        // each range shaders write compared once).
                        #[cfg(feature = "diagnostics")]
                        {
                            let waits = held
                                .iter()
                                .take_while(|h| matches!(h, Held::Value(_)))
                                .count();
                            if waits > 0
                                && matches!(held.get(waits), Some(Held::Run(..)))
                                && held[..waits]
                                    .iter()
                                    .all(|h| matches!(h, Held::Value(w) if w.met()))
                            {
                                crate::copystat::add(crate::copystat::C::PartsTogether, 1);
                            }
                        }
                        if crate::host::late()
                            && let Some(host) = crate::host::host()
                        {
                            // Not waited for: the host keeps the lists
                            // until they are settled.
                            // SAFETY: a live queue, as above.
                            let kind = unsafe { (*(q as *const Queue)).kind };
                            host.execute_in_parts(lists, order, crate::queues::for_kind(kind), after);
                        } else {
                            let _ = after;
                            let ran = {
                                let runs: Vec<&crate::host::HostList> =
                                    order.iter().map(|&i| lists[i].host()).collect();
                                match crate::host::host() {
                                    Some(host) => {
                                        host.execute(&runs);
                                        true
                                    }
                                    None => false,
                                }
                            };
                            // They have run: their host lists are used again.
                            if ran {
                                crate::list::recycle(lists, &order);
                            }
                        }
                        if all {
                            #[cfg(feature = "diagnostics")]
                            crate::copystat::add(crate::copystat::C::Forced, 1);
                            static ONCE: AtomicBool = AtomicBool::new(false);
                            if !ONCE.swap(true, Ordering::Relaxed) {
                                tracing::warn!(
                                    "queues: a queue still held a submission at a present; its fence was not reached"
                                );
                            }
                        }
                    }
                    // Behind what was sent to the card and not waited
                    // for, if anything was.
                    Held::Signal(fence, value) => {
                        if !crate::host::late_signal(fence, value) {
                            crate::fence::set(fence as This, value);
                        }
                    }
                }
                moved = true;
            }
            if held.is_empty() {
                lock(&WAITING).retain(|&w| w != q);
            }
        }
        if !moved {
            break;
        }
        STANDS.fetch_add(1, Ordering::Relaxed);
    }
    stands_at_value(at_value);
}

/// Runs what waiting queues hold as far as their fences have been reached
/// (`all`: all of it), each queue's in the order it was given. Called
/// where a fence may have moved: after a signal and after a submission (a
/// list's bottom-of-pipe write may be into a fence), never from inside
/// one. `by` says who calls, for the count of waits to take
/// [`RELEASING`].
pub(crate) fn release_held(all: bool, by: Releaser) {
    if lock(&WAITING).is_empty() {
        return;
    }
    let opt = crate::perf_flags::opt_release_held();
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Release);
    // Only speculative queue/helper/watcher passes may return on contention;
    // fence signals stay synchronous so a rapid fence rewind cannot hide an
    // intermediate signal value, and present drains synchronously.
    let mut guard = if opt && !all && !matches!(by, Releaser::Fence | Releaser::Present) {
        RECHECK.store(true, Ordering::SeqCst);
        match RELEASING.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        }
    } else {
        releasing(by)
    };
    loop {
        RECHECK.store(false, Ordering::SeqCst);
        drain_held(all);
        drop(guard);
        if !crate::perf_flags::opt_release_held() || !RECHECK.load(Ordering::SeqCst) {
            break;
        }
        guard = match RELEASING.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => break,
        };
    }
}

/// At a present: runs the normal pass (when `late`) and then the forced pass
/// under a single `RELEASING` guard so a ready producer is always submitted
/// before any consumer is forced past an unmet wait.
fn release_held_at_present(late: bool) {
    if lock(&WAITING).is_empty() {
        return;
    }
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Release);
    let guard = releasing(Releaser::Present);
    RECHECK.store(false, Ordering::SeqCst);
    if late {
        drain_held(false);
    }
    drain_held(true);
    drop(guard);
    if crate::perf_flags::opt_release_held() && RECHECK.load(Ordering::SeqCst) {
        release_held(false, Releaser::Present);
    }
}

/// What each waiting queue holds, for the stall report (`crate::stall`):
/// its kind, what it stands at with the value there now, and what is
/// behind that. A title thread that waits for a fence a queue holds a
/// signal of, before the present that would run the queue on, waits for
/// good (the title's synchronous texture read-back does, in three runs).
/// Looks without waiting: a lock found held is said.
pub(crate) fn held_report() -> Vec<String> {
    let Ok(waiting) = WAITING.try_lock() else {
        return vec!["queues: the list of waiting queues is locked".into()];
    };
    let mut lines = Vec::new();
    for &q in waiting.iter() {
        // SAFETY: a live queue: one is freed and taken off the list with the list locked ([`release`]).
        let queue = unsafe { &*(q as *const Queue) };
        let Ok(held) = queue.held.try_lock() else {
            lines.push(format!(
                "queue {q:#x} kind {}: what it holds is locked",
                queue.kind
            ));
            continue;
        };
        let stands = match held.first() {
            None => "nothing".to_string(),
            Some(&Held::Wait(fence, value)) => {
                format!(
                    "a wait for the fence {fence:#x} to reach {value} (now {})",
                    crate::fence::value(fence as This)
                )
            }
            Some(Held::Value(wait)) => format!("{wait:?} (in memory now: {:?})", wait.now()),
            Some(Held::Run(_, order, _)) => format!("a submission of {} lists", order.len()),
            Some(&Held::Signal(fence, value)) => {
                format!("a signal of the fence {fence:#x} to {value}")
            }
        };
        let count = |f: fn(&Held) -> bool| held.iter().filter(|h| f(h)).count();
        let signals: Vec<String> = held
            .iter()
            .filter_map(|h| match h {
                &Held::Signal(fence, value) => Some(format!(
                    "{fence:#x} to {value} (now {})",
                    crate::fence::value(fence as This)
                )),
                _ => None,
            })
            .take(4)
            .collect();
        lines.push(format!(
            "queue {q:#x} kind {} stands at {stands}; behind it {} fence waits, {} value waits, {} submissions, {} signals {signals:?}",
            queue.kind,
            count(|h| matches!(h, Held::Wait(..))),
            count(|h| matches!(h, Held::Value(_))),
            count(|h| matches!(h, Held::Run(..))),
            count(|h| matches!(h, Held::Signal(..))),
        ));
    }
    lines
}

/// Whether a queue may pass `wait`: memory holds the value, or, with
/// submissions sent to the card without a wait (`crate::host::late`), it
/// will once those in the air have run. If it may, per host queue the
/// fence value from which the card has run what came before the
/// bottom-of-pipe write that meets it (0: none), which the part behind the
/// wait goes behind.
fn value_met(wait: &crate::list::ValueWait) -> Option<[u64; 2]> {
    if wait.met() {
        return Some([0; 2]);
    }
    if crate::host::late() {
        crate::host::late_met(wait)
    } else {
        None
    }
}

fn queue<'a>(this: This) -> &'a Queue {
    // SAFETY: called from queue methods only.
    unsafe { &*this.cast::<Queue>() }
}

pub(crate) extern "system" fn create(
    _: This,
    desc: *const QueueDesc,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "queues: command queue made");
    let queue = Box::new(Queue {
        object: if crate::device::newer() {
            Object::new(&NEWER_FUNCTIONS)
        } else {
            Object::new(&FUNCTIONS)
        },
        kind: desc.kind,
        desc,
        held: Default::default(),
        sending: Default::default(),
    });
    object::hand_out(QUEUE, queue, iid, &QUEUE_IIDS, out)
}

/// The console's queue description: an engine or pipe and a queue on it
/// in place of PC's priority and node mask.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueueDescX {
    kind: u32,
    flags: u32,
    engine_or_pipe: u32,
    queue: u32,
}

/// Device method `CreateCommandQueueX`. The host picks engines itself, so
/// the queue is created as on PC.
pub(crate) extern "system" fn create_x(
    this: This,
    desc: *const QueueDescX,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(&x) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(desc = ?x, "queues: console command queue made");
    let desc = QueueDesc {
        kind: x.kind,
        priority: 0,
        flags: x.flags,
        nodes: 1,
    };
    create(this, &desc, iid, out)
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        QUEUE,
        iid,
        object::is(iid, &QUEUE_IIDS).then_some(this),
        out,
    )
}
/// The title's release of a queue reference. The last one frees the queue,
/// which may still be in [`WAITING`]; whoever reads a queue through that
/// list holds [`RELEASING`] (a pass of [`release_held`], from its copy of
/// the list to its end) or the list's own lock (the memory value watcher,
/// the stall report). So the last release takes both, in a pass's order,
/// takes the queue off the list and frees it before either is let go: no
/// one finds it there freed. A release that leaves a reference takes
/// neither.
extern "system" fn release(this: This) -> u32 {
    // (What it was given before is made first.)
    crate::submitline::alone(|| release_now(this))
}
fn release_now(this: This) -> u32 {
    let mut held_releasing = false;
    let count = object::release_boxed_held::<Queue, _>(this, || {
        let one = releasing(Releaser::Queue);
        held_releasing = true;
        let mut waiting = lock(&WAITING);
        waiting.retain(|&q| q != this as usize);
        crate::waitcause::queue_forget(this as usize);
        (one, waiting)
    });
    // Hand off any speculative rescan that saw `RELEASING` busy while this
    // queue was being destroyed.
    if held_releasing && RECHECK.load(Ordering::SeqCst) {
        release_held(false, Releaser::Queue);
    }
    count
}

/// Runs the lists' host lists and waits for them (decision 0007). A queue
/// that waits for a fence keeps them until the fence is reached.
extern "system" fn execute(this: This, count: u32, lists: *const This) {
    if lists.is_null() {
        return;
    }
    let _timed = crate::framewaits::call(crate::framewaits::Call::Execute);
    if let Some(host) = crate::host::host() {
        // SAFETY: the title passes `count` lists.
        let lists = unsafe { std::slice::from_raw_parts(lists, count as usize) };
        sentinel_tracy::title_thread_name("title: submits");
        let _zones = crate::submitzones::enter(crate::submitzones::Place::Queue);
        #[cfg(feature = "diagnostics")]
        crate::passes::submitted(
            this as usize,
            if this.is_null() {
                u32::MAX
            } else {
                queue(this).kind
            },
            lists.iter().flat_map(|&l| crate::list::host_parts(l)),
        );
        if !this.is_null() {
            if lines_up() && !lists.iter().any(|&l| crate::list::cut_list(l)) {
                let (taken, order) = {
                    let _detach =
                        crate::waitcause::phase(crate::waitcause::SubmitPhase::Detach);
                    crate::list::detach(lists)
                };
                let noted = crate::dlssfg::take(lists);
                crate::submitline::push(Job::Run(this as usize, taken, order, noted), true);
                return;
            }
            crate::submitline::alone(|| {
                let _call = crate::waitcause::submit_call();
                submit_cut(this, lists);
            });
            return;
        }
        let kept = hold(this, || {
            let (taken, order) = crate::list::detach(lists);
            Held::Run(taken, order, [0; 2])
        });
        // Diagnostics: the order submissions are made in, next to the
        // commands of the frame's `ops` file (which are in recording order).
        #[cfg(feature = "diagnostics")]
        crate::capture::op(this as usize, || {
            let kind = (!this.is_null()).then(|| queue(this).kind);
            // The lists as the frame's other lines name them (their host sides).
            let named: Vec<String> = lists
                .iter()
                .map(|&l| match crate::list::host_list(l) {
                    Some(h) => format!("{:#x}", std::ptr::from_ref(&*h) as usize),
                    None => format!("title {l:?}"),
                })
                .collect();
            format!("SUBMIT queue kind {kind:?} held {kept} lists {named:?}")
        });
        if kept {
            return;
        }
        let pins: Vec<_> = lists
            .iter()
            .copied().collect::<std::collections::BTreeSet<_>>().into_iter()
            .filter_map(|l| crate::list::host_lists_of(l).map(|pin| (l, pin)))
            .collect();
        let host_lists: Vec<_> = lists.iter().flat_map(|l| {
            pins.iter().find(|p| p.0 == *l).into_iter().flat_map(|p| p.1.hosts())
        }).collect();
        host.execute(&host_lists);
        drop(host_lists);
        drop(pins);
        crate::list::tables_done(lists);
        // What the lists wrote at the bottom of the pipe may be a fence
        // another queue waits for.
        {
            let _release = crate::waitcause::phase(crate::waitcause::SubmitPhase::Release);
            release_held(false, Releaser::Queue);
        }
        return;
    }
    let _ = this;
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            count,
            "queues: command lists submitted with no host device to run them"
        );
    }
}

/// A present's plane as the title fills it (`frame_submit_thread_main`,
/// 72 bytes each): frame token, the plane's resources, then the part of
/// each that is shown and where on the screen (the title gives the whole
/// of one resource over the whole screen, `crate::planes`) and its colour
/// space.
#[repr(C)]
pub(crate) struct Plane {
    token: u64,
    count: u32,
    resources: *const This,
    _source: *const u8,
    _placement: *const u8,
    _colour_space: u32,
    _rest: [u32; 7],
}
const _: () = assert!(std::mem::size_of::<Plane>() == 72);
/// Submission tagged with the frame it belongs to `(count, lists, frame
/// token, flags)`; frames are paced elsewhere, so it runs as a plain one.
extern "system" fn execute_x(this: This, count: u32, lists: *const This, _token: u64, _flags: u32) {
    execute(this, count, lists);
}
/// Signal with sync settings for the top and bottom of the pipe; our
/// submissions are complete when they return, so it signals at once.
extern "system" fn signal2_x(
    this: This,
    fence: This,
    value: u64,
    _bottom: *const u8,
    _top: *const u8,
) -> HRESULT {
    signal(this, fence, value)
}
/// Markers and events only matter to profilers.
extern "system" fn marker(_: This) {}
extern "system" fn signal(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Signal);
    let _timed = crate::framewaits::call(crate::framewaits::Call::Signal);
    crate::framewaits::signalled(fence as usize, value);
    // Behind the submissions that wait their turn; with none, now.
    if lines_up() && !this.is_null() && !crate::submitline::idle() {
        crate::submitline::push(Job::Signal(this as usize, fence as usize, value), false);
        return S_OK;
    }
    crate::submitline::alone(|| signal_now(this, fence, value))
}
fn signal_now(this: This, fence: This, value: u64) -> HRESULT {
    // A queue that waits signals after what it holds.
    if hold(this, || Held::Signal(fence as usize, value)) {
        return S_OK;
    }
    // Behind the submissions sent to the card and not waited for: the
    // fence is set when they are settled.
    if crate::host::late_signal(fence as usize, value) {
        return S_OK;
    }
    let _ = this;
    crate::fence::signal(fence, value)
}
/// From here on the queue runs nothing it is given until `fence` reaches
/// `value`: how the console orders work between queues (the title's
/// compute queue waits for the depth the graphics queue draws). Our
/// submissions run when they are made, so a wait for a value already
/// reached is nothing; otherwise what the queue is given next is held
/// ([`Held`]) until a signal or a list's bottom-of-pipe write gets the
/// fence there.
extern "system" fn wait(this: This, fence: This, value: u64) -> HRESULT {
    if fence.is_null() {
        return E_INVALIDARG;
    }
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Wait);
    let _timed = crate::framewaits::call(crate::framewaits::Call::Wait);
    crate::submitline::alone(|| wait_now(this, fence, value))
}
fn wait_now(this: This, fence: This, value: u64) -> HRESULT {
    if !this.is_null() {
        let now = crate::fence::value(fence);
        // Whether the title uses this at all (the first calls).
        {
            static CALLS: AtomicU64 = AtomicU64::new(0);
            if CALLS.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::debug!(
                    kind = queue(this).kind,
                    now,
                    value,
                    "queues: a queue is told to wait for a fence"
                );
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::capture::op(this as usize, || {
            format!(
                "WAIT queue kind {} for fence {fence:?} value {value} (now {now})",
                queue(this).kind
            )
        });
        let behind = {
            let mut held = lock(&queue(this).held);
            let behind = !held.is_empty() || now < value;
            if behind {
                held.push(Held::Wait(fence as usize, value));
            }
            behind
        };
        if behind {
            static SEEN: AtomicU64 = AtomicU64::new(0);
            if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::debug!(
                    kind = queue(this).kind,
                    now,
                    value,
                    "queues: a queue waits for a fence not reached yet"
                );
            }
        }
        if behind {
            {
                let mut waiting = lock(&WAITING);
                if !waiting.contains(&(this as usize)) {
                    waiting.push(this as usize);
                }
            }
            // The fence may have got there meanwhile.
            release_held(false, Releaser::Queue);
        }
    }
    let _ = (this, value);
    S_OK
}
/// Ticks per second of GPU timestamps (see [`Written::GpuTimestamp`]).
extern "system" fn timestamp_frequency(_: This, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(TIMESTAMP_FREQUENCY) };
    S_OK
}
const TIMESTAMP_FREQUENCY: u64 = 100_000_000;

/// What a list's bottom-of-pipe write stores when the list has run.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Written {
    Value(u64),
    /// The GPU clock: [`TIMESTAMP_FREQUENCY`] ticks per second since the
    /// process started (our GPU work is done on the CPU's timeline).
    GpuTimestamp,
    /// The CPU's performance counter.
    SystemTimestamp,
    /// The qword at this address of a mapped host buffer the list keeps,
    /// as the list's work left it (a host structure's compacted size).
    Mapped(usize),
    /// The answer of a title query at this address (`crate::query`), as
    /// the lists that counted it left it.
    Answer(usize),
    /// Into the layer's own memory, not the title's (`crate::query`'s
    /// answers): this value.
    Own(u64),
    /// Into the layer's own memory: the qword there plus the one at this
    /// address of a mapped host buffer the list keeps (a host query's
    /// count).
    Add(usize),
}

impl Written {
    /// Stores the low `bytes` (4 or 8) of the value at `at`.
    pub(crate) fn write(self, at: *mut u8, bytes: usize) {
        // The layer's own words: an aligned qword held while the list that
        // writes it is.
        let own = || {
            // SAFETY: as above.
            unsafe { &*at.cast::<std::sync::atomic::AtomicU64>() }
        };
        match self {
            Written::Own(v) => {
                own().store(v, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            Written::Add(from) => {
                // SAFETY: a qword of a mapping the list keeps.
                let n = unsafe { std::ptr::read_volatile(from as *const u64) };
                own().fetch_add(n, std::sync::atomic::Ordering::Relaxed);
                return;
            }
            _ => {}
        }
        let value = match self {
            Written::Value(v) => v,
            Written::GpuTimestamp => {
                static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
                let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
                (elapsed.as_nanos() / (1_000_000_000 / u128::from(TIMESTAMP_FREQUENCY))) as u64
            }
            Written::SystemTimestamp => system_timestamp(),
            // SAFETY: a mapped buffer the list keeps until its reset.
            Written::Mapped(from) => unsafe { std::ptr::read_volatile(from as *const u64) },
            Written::Answer(from) => crate::query::landed(from),
            Written::Own(_) | Written::Add(_) => return,
        };
        // SAFETY: the title names writable GPU memory (unified with ours).
        unsafe {
            if bytes == 4 {
                at.cast::<u32>().write_unaligned(value as u32);
            } else {
                at.cast::<u64>().write_unaligned(value);
            }
        }
        // Into a live piece's system copy: the piece does not see it
        // (counted).
        #[cfg(feature = "diagnostics")]
        crate::pieces::ours(at as usize, bytes, crate::pieces::Ours::BottomOfPipe);
        // Into the heap fed in the card's memory: likewise.
        crate::heapfeed::layer_wrote(at as usize, bytes);
    }
}

fn system_timestamp() -> u64 {
    let mut count = 0;
    // SAFETY: a valid out pointer.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut count) };
    count as u64
}

/// Frames presented so far.
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// What runs after each present, on the presenting thread, once the host's
/// Present has returned (`sentinel-hle` gameinput: the time from a change of
/// pad state to the presents after it).
static ON_PRESENT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
static PRESENT_DISPATCHER: std::sync::OnceLock<std::sync::Arc<sentinel_plugin::PresentDispatcher>> =
    std::sync::OnceLock::new();

/// Shared present dispatcher used by the RPH6 seam.
pub fn present_dispatcher() -> std::sync::Arc<sentinel_plugin::PresentDispatcher> {
    PRESENT_DISPATCHER
        .get_or_init(|| std::sync::Arc::new(sentinel_plugin::PresentDispatcher::default()))
        .clone()
}

/// Idempotent stats initializer for present callbacks. Safe to call before Hub.
pub fn initialize_present_stats(stats: fn()) {
    present_dispatcher().initialize_stats(stats);
}

/// Sets what runs after each present.
pub fn on_present(hook: fn()) {
    let _ = ON_PRESENT.set(hook);
    // Initialize dispatcher stats idempotently so plugin callbacks can use the same path.
    initialize_present_stats(hook);
}

/// Frames presented so far ([`FRAMES`]).
pub(crate) fn presented() -> u64 {
    FRAMES.load(Ordering::Relaxed)
}

/// Shows the planes' first resources in our window, the later planes laid
/// over the first (`crate::planes`).
///
/// shortcut: every plane whole over the whole window, whatever part and
/// placement its parameters give; the sources expected in the common
/// state.
extern "system" fn present(
    _: This,
    planes: u32,
    plane_parameters: *const Plane,
    _parameters: *const u8,
) -> HRESULT {
    sentinel_tracy::title_thread_name("title: presents");
    let _timed = crate::framewaits::call(crate::framewaits::Call::Present);
    /// The place of the last present given to the line.
    static LAST: AtomicU64 = AtomicU64::new(0);
    // The one before is shown first: the title is held to one present ahead.
    crate::submitline::wait(LAST.load(Ordering::Acquire));
    let shown = Shown::of(planes, plane_parameters);
    if lines_up()
        && let Some(host) = crate::host::host()
        && let Some((texture, _)) = &shown.first
        && host.presents_as_is(texture, FRAMES.load(Ordering::Relaxed) + 1)
    {
        LAST.store(crate::submitline::push(Job::Present(shown), true), Ordering::Release);
        return S_OK;
    }
    crate::submitline::alone(|| present_now(shown));
    S_OK
}

/// What a present shows, taken from the title's parameters: they are its own
/// again once its call returns.
pub(crate) struct Shown {
    /// The first plane's first resource, and its host copy.
    first: Option<(std::sync::Arc<crate::resource::HostTexture>, usize)>,
    /// The planes after the first, each by its first resource.
    over: Vec<std::sync::Arc<crate::resource::HostTexture>>,
}

impl Shown {
    fn of(planes: u32, plane_parameters: *const Plane) -> Shown {
        let mut shown = Shown { first: None, over: Vec::new() };
        if planes > 0
            // SAFETY: the title passes `planes` plane descriptions.
            && let Some(plane) = unsafe { plane_parameters.as_ref() }
            && plane.count > 0
            && !plane.resources.is_null()
            // SAFETY: the plane lists `count` resources.
            && let resource = unsafe { *plane.resources }
            && let Some((texture, _)) = crate::resource::host_side(resource)
        {
            shown.first = Some((texture, resource as usize));
            shown.over = (1..planes as usize)
                // SAFETY: the title passes `planes` plane descriptions; each
                // lists `count` resources.
                .filter_map(|i| unsafe {
                    let plane = &*plane_parameters.add(i);
                    (plane.count > 0 && !plane.resources.is_null())
                        .then(|| crate::resource::host_copy(*plane.resources))
                        .flatten()
                })
                .collect();
        }
        shown
    }
}

fn present_now(shown: Shown) {
    let profile = crate::frame_profile::start();
    let _zones = crate::submitzones::enter(crate::submitzones::Place::Present);
    #[cfg(feature = "diagnostics")]
    crate::copystat::present_begins();
    #[cfg(feature = "diagnostics")]
    crate::passrec::present_begins();
    // The present is sent ahead too: what waits for a value a flight will
    // write runs behind that flight, and nothing is settled here; what a
    // queue holds runs in its own order before anything is forced. Both the
    // normal pass and the forced pass execute under one `RELEASING` guard.
    //
    // shortcut: what a queue still holds at a present runs now, whatever
    // its fence or memory value: a wait is not kept across frames.
    //
    // On the console the queue that stands at a wait stays there, and the
    // present, posted behind it on the same queue, waits with it. The one
    // wait the title leaves to time is its CPU gate:
    // the frame's
    // graphics lists wait on the GPU for the gate word, which a write-back
    // job stores, and nothing on the title's CPU waits for that job before
    // the present of the same frame is posted. So only time orders the
    // gate's store before the present; on the console the present simply
    // runs once the queue has passed the gate. Serving that faithfully
    // means a present held in the queue behind the wait and made by another
    // thread once the queue reaches it. The layer instead runs, at the
    // present, everything a queue still holds, the wait passed unmet. A
    // run's log shows when it happens: "a wait for a memory value was not
    // met at a present" (each wait passed so, the first 16) and "a queue
    // still held a submission at a present" (once).
    release_held_at_present(crate::host::late());
    let frame = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    crate::ab::presented();
    if cfg!(feature = "diagnostics") && frame.is_power_of_two() {
        let (draws, dispatches) = crate::list::take_counts();
        let (drawn, dispatched) = {
            static DRAWN: AtomicU64 = AtomicU64::new(0);
            static DISPATCHED: AtomicU64 = AtomicU64::new(0);
            let since = |last: &AtomicU64, now: u64| now - last.swap(now, Ordering::Relaxed);
            (
                since(&DRAWN, crate::draw::drawn()),
                since(&DISPATCHED, crate::draw::dispatched()),
            )
        };
        tracing::debug!(
            frame,
            draws,
            drawn,
            dispatches,
            dispatched,
            "present: draws and dispatches since the last line, and those run on the host"
        );
        if frame >= 256 {
            let (hits, misses) = crate::shader_cache::counts();
            tracing::debug!(
                hits,
                misses,
                "shaders: from the cache and translated so far"
            );
        }
    }
    crate::capture::frame_drew(frame, crate::draw::drawn());
    #[cfg(feature = "diagnostics")]
    if crate::capture::listed(frame) {
        crate::capture::dump_targets(frame);
    }
    let mut host_present_returned = false;
    if let Some((texture, resource)) = &shown.first
        && let Some(host) = crate::host::host()
    {
        #[cfg(feature = "diagnostics")]
        if crate::capture::listed(frame) {
            tracing::debug!(frame, resource = format_args!("{resource:#x}"), layouts = ?texture.layouts(), "present: a captured frame's picture");
        }
        let over = &shown.over;
        let reflex = crate::reflex::present_begin();
        let shown = host.present(texture, over, frame);
        host_present_returned = true;
        crate::reflex::present_end(reflex);
        #[cfg(feature = "diagnostics")]
        blinks(frame, *resource as This, shown);
        #[cfg(not(feature = "diagnostics"))]
        let _ = (shown, resource);
    }
    // Diagnostics: the pass recorder's frame, triggers and saves.
    #[cfg(feature = "diagnostics")]
    crate::passrec::presented(frame);
    let dispatch = crate::frame_profile::start();
    if let Some(dispatcher) = PRESENT_DISPATCHER.get() {
        let _ = dispatcher.dispatch(
            frame,
            host_present_returned,
            sentinel_plugin::EventSource::Production,
        );
    } else if let Some(hook) = ON_PRESENT.get() {
        hook();
    }
    // The profiler's frame: from present to present.
    if let (Some(begin), Some(dispatch)) = (profile, dispatch) {
        crate::frame_profile::finish(frame, begin, dispatch, host_present_returned);
    }
    sentinel_tracy::frame_mark();
}
/// Diagnostics: logs a presented frame that is black after one that was
/// not, with what was presented and how many draws ran since.
#[cfg(feature = "diagnostics")]
fn blinks(frame: u64, resource: This, shown: Option<bool>) {
    static LAST: std::sync::Mutex<(bool, u64, u64)> = std::sync::Mutex::new((false, 0, 0));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let drawn = crate::draw::drawn();
    let black = shown.unwrap_or(false);
    let draws = crate::draw::take_frame();
    if black && !last.0 {
        last.2 += 1;
        tracing::debug!(
            frame,
            resource = ?resource,
            draws = drawn - last.1,
            copied = shown.is_some(),
            black_frames = last.2,
            levels = ?crate::capture::recent_levels(),
            "present: a black frame after a frame that was not"
        );
        for d in draws {
            tracing::trace!("present: black frame {frame}, draw: {d}");
        }
        AFTER.store(frame + 6, Ordering::Relaxed);
    }
    // Six frames on: the levels around it (a fade or a single drop).
    static AFTER: AtomicU64 = AtomicU64::new(0);
    if AFTER.load(Ordering::Relaxed) == frame {
        tracing::debug!(frame, levels = ?crate::capture::recent_levels(), "present: levels six frames after the black frame");
    }
    *last = (black, drawn, last.2);
}

extern "system" fn desc(this: This, out: *mut QueueDesc) {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a description.
        unsafe { out.write(queue(this).desc) };
    }
}

/// The queue methods by their slot in older titles' queues (the 2020-era
/// layout): IUnknown 3, object 4, device child 1, queue 26 (12 as on PC,
/// then console ones).
const METHODS: [(usize, *const ()); 14] = [
    (0, query as *const ()),
    (2, release as *const ()),
    (7, object::parent_device as *const ()), // 0x38
    (10, execute as *const ()),              // 0x50
    (11, marker as *const ()),               // 0x58 set marker
    (12, marker as *const ()),               // 0x60 begin event
    (13, marker as *const ()),               // 0x68 end event
    (14, signal as *const ()),               // 0x70
    (15, wait as *const ()),                 // 0x78
    (16, timestamp_frequency as *const ()),  // 0x80
    (26, desc as *const ()),                 // 0xd0
    // 29 (0xe8) `CopyPageMappingsBatchX`: the title's streaming pager calls
    // it, and it does not run (`crate::pager`); a call is said by the
    // slot's report.
    (30, present as *const ()),   // 0xf0
    (33, execute_x as *const ()), // 0x108
    (32, signal2_x as *const ()), // 0x100
];

/// Newer titles' queues have two more methods before Signal, which moved
/// from 0x70 to 0x80: every slot from 0x70 on is two later (taken here as
/// starting exactly at 0x70, the methods before it kept in place).
/// Inferred from the title's calls: Signal 0x80 `(fence,
/// value)`, timestamp frequency 0x90 (title+0x24841a6), suspend and resume
/// 0xb8/0xc0, PresentX 0x100, the frame-token submission 0x118 `(count,
/// lists, token, flags)` (title+0x24821dd).
const fn newer_slot(slot: usize) -> usize {
    if slot >= 14 { slot + 2 } else { slot }
}

/// The table has the newer queues' length, 38 methods (to 0x128): a call of
/// one we do not have is answered and said, not a jump past the table.
const fn queue_table(newer: bool) -> [*const (); 38] {
    let mut f = object::d3d12_object(object::missing_table::<QUEUE, 38>());
    let mut i = 0;
    while i < METHODS.len() {
        let (slot, method) = METHODS[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    f
}

static FUNCTIONS: Table<38> = Table(queue_table(false));
static NEWER_FUNCTIONS: Table<38> = Table(queue_table(true));

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_short_stand_is_watched_without_sleeping_and_a_long_one_is_not() {
        assert!(!watch_sleeps(true, Duration::ZERO));
        assert!(!watch_sleeps(true, CLOSE_WATCH - Duration::from_nanos(1)));
        assert!(watch_sleeps(true, CLOSE_WATCH));
        assert!(watch_sleeps(true, Duration::from_secs(1)));
    }

    #[test]
    fn a_new_stand_does_not_go_on_with_the_time_of_the_old_one() {
        let mut stand = Stand::default();
        let first = stand.began(1);
        std::thread::sleep(Duration::from_millis(1));
        assert_eq!(stand.began(1), first);
        assert!(stand.began(2) > first);
    }

    #[test]
    fn turned_off_the_watch_always_sleeps() {
        assert!(watch_sleeps(false, Duration::ZERO));
        assert!(watch_sleeps(false, CLOSE_WATCH));
    }
}

/// The title's calls on a queue, with its submissions made by the layer's
/// thread (`crate::submitline`).
#[cfg(all(test, not(feature = "diagnostics")))]
mod line_tests {
    use super::*;
    use crate::hostmem::Pool;
    use crate::list::ownership_tests::TitleList;
    use std::sync::Arc;
    use windows::Win32::Graphics::Direct3D12::*;

    /// The line is on while a test holds this.
    struct On;

    impl On {
        fn new() -> On {
            crate::perf_flags::LINE_FOR_TEST.store(true, Ordering::Relaxed);
            On
        }
    }

    impl Drop for On {
        fn drop(&mut self) {
            crate::perf_flags::LINE_FOR_TEST.store(false, Ordering::Relaxed);
        }
    }

    struct Title {
        queue: This,
        fence: This,
    }

    impl Title {
        fn new() -> Title {
            assert!(crate::host::host().is_some(), "a device");
            let desc = QueueDesc { kind: 0, priority: 0, flags: 0, nodes: 0 };
            let (mut queue, mut fence) = (std::ptr::null(), std::ptr::null());
            assert_eq!(create(std::ptr::null(), &desc, &QUEUE_IIDS[0], &mut queue), S_OK);
            let iid = &crate::fence::FENCE_IIDS[0];
            assert_eq!(crate::fence::create(std::ptr::null(), 0, 0, iid, &mut fence), S_OK);
            Title { queue, fence }
        }

        fn submit(&self, lists: &[This]) {
            execute(self.queue, lists.len() as u32, lists.as_ptr());
        }

        /// The title's wait without the layer's help: it reads the value.
        fn poll(&self, value: u64) {
            let began = std::time::Instant::now();
            while crate::fence::value(self.fence) < value {
                assert!(began.elapsed().as_secs() < 60, "the fence stands below {value}");
                std::thread::yield_now();
            }
        }
    }

    fn moved(
        list: &ID3D12GraphicsCommandList,
        buffer: &ID3D12Resource,
        from: D3D12_RESOURCE_STATES,
        to: D3D12_RESOURCE_STATES,
    ) {
        // SAFETY: an open list and a live buffer.
        unsafe { list.ResourceBarrier(&[crate::host::transition(buffer, from, to)]) };
    }

    /// Each list copies on the word the list before it wrote: one out of
    /// order, left out, or run after its title list was recorded again,
    /// leaves a wrong word behind it. No fence value may come before the
    /// words of the lists ahead of its signal.
    #[test]
    fn the_titles_submissions_run_in_order_and_signal_behind_their_work() {
        let _on = On::new();
        const LISTS: usize = 400;
        let host = crate::host::host().expect("a device");
        crate::submitline::drain();
        crate::host::settle_for_fence();
        assert!(lines_up());
        let title = Title::new();
        let other = Title::new();
        let (seed, data) = host.shared_buffer(Pool::Bind, 256).unwrap();
        // SAFETY: inside the mapping.
        unsafe { data.cast::<u32>().write(0x5a17) };
        let card = [(); 2].map(|_| host.uav_buffer(Pool::Bind, 4096).unwrap());
        let (output, result) = host.shared_buffer(Pool::Bind, 4096).unwrap();
        // SAFETY: the whole mapping, before any list writes it.
        unsafe { result.write_bytes(0, 4096) };
        let words = |n: usize| {
            // SAFETY: the card has written these.
            unsafe { std::slice::from_raw_parts(result.cast::<u32>(), n) }.to_vec()
        };
        // Few lists, so that each is reset with its last recording waiting
        // or on the card.
        let lists: Vec<TitleList> = (0..12).map(|_| TitleList::new()).collect();
        let record = |title: &TitleList, i: usize| {
            crate::list::with_recording(title.list, |recorded, _| {
                let list = &recorded.list;
                let (from, to) = (&card[i % 2], &card[(i + 1) % 2]);
                const COMMON: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COMMON;
                // SAFETY: an open list and live buffers.
                unsafe {
                    if i == 0 {
                        list.CopyBufferRegion(to, 0, &seed, 0, 4);
                    } else {
                        list.CopyBufferRegion(to, 4 * i as u64, from, 4 * (i as u64 - 1), 4);
                        moved(list, from, D3D12_RESOURCE_STATE_COPY_SOURCE, COMMON);
                    }
                    moved(list, to, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
                    list.CopyBufferRegion(&output, 4 * i as u64, to, 4 * i as u64, 4);
                }
                moved(list, to, D3D12_RESOURCE_STATE_COPY_SOURCE, COMMON);
                moved(list, &output, D3D12_RESOURCE_STATE_COPY_DEST, COMMON);
            })
            .expect("an open list");
        };
        let jobs = crate::submitline::jobs();
        let (mut at, mut value, mut gate, mut random) = (0, 0, 0, 0x9e37_79b9u32);
        let mut ends = Vec::new();
        while at < LISTS {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let count = (random >> 28).clamp(1, 11).min((LISTS - at) as u32) as usize;
            let named: Vec<This> = (0..count)
                .map(|k| {
                    let list = &lists[k];
                    if at > 0 {
                        list.reset();
                    }
                    record(list, at + k);
                    list.close();
                    list.list
                })
                .collect();
            // Lists not used by the first submission are open as made.
            if at == 0 {
                for list in &lists[count..] {
                    list.close();
                }
            }
            title.submit(&named);
            at += count;
            value += 1;
            ends.push(at);
            assert_eq!(signal(title.queue, title.fence, value), S_OK);
            match random >> 25 & 7 {
                // The queue is held at a fence the title reaches later, once
                // it has seen what came before the wait: the wait holds back
                // only what follows it. Then the line goes on.
                0 => {
                    gate += 1;
                    assert_eq!(wait(title.queue, other.fence, gate), S_OK);
                    title.poll(value);
                    assert_eq!(crate::fence::signal(other.fence, gate), S_OK);
                }
                1 => title.poll(value),
                // The title blocks on a value that may still be on the line.
                2 => assert_eq!(crate::fence::block(title.fence, value), S_OK),
                _ => {}
            }
            let reached = crate::fence::value(title.fence) as usize;
            if reached > 0 {
                let done = ends[reached - 1];
                assert_eq!(words(done), vec![0x5a17; done], "a value came before its work");
            }
        }
        title.poll(value);
        assert_eq!(words(LISTS), vec![0x5a17; LISTS]);
        // (All but those behind a wait that was not over.)
        assert!(crate::submitline::jobs() - jobs > value / 2, "the line is to carry them");
        for t in [title, other] {
            assert_eq!(release(t.queue), 0);
        }
        // SAFETY: a plain query.
        unsafe { host.device.GetDeviceRemovedReason().unwrap() };
        assert!(host.log_messages().is_none());
    }

    /// An object let go while a submission waits its turn outlives it, though
    /// everything started has finished; so does nothing for good.
    #[test]
    fn what_is_let_go_waits_for_the_submissions_on_the_line() {
        let _on = On::new();
        crate::submitline::drain();
        crate::host::settle_for_fence();
        let title = Title::new();
        let list = TitleList::new();
        list.close();
        // The line stands: something of its work does not end.
        let (go, stand) = std::sync::mpsc::channel::<()>();
        let (stands, standing) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            crate::submitline::alone(|| {
                stands.send(()).unwrap();
                stand.recv().unwrap();
            })
        });
        standing.recv().unwrap();
        let before = crate::host::started();
        title.submit(&[list.list]);
        assert_eq!(signal(title.queue, title.fence, 1), S_OK);
        assert_eq!(crate::host::started(), before, "the call returned with its work to come");
        assert_eq!(crate::host::finished(), before);
        let object = Arc::new(());
        let kept = [Arc::downgrade(&object), {
            let release = Arc::new(());
            let weak = Arc::downgrade(&release);
            crate::host::retire_release(0, release);
            weak
        }];
        crate::host::retire(object);
        assert!(kept.iter().all(|k| k.upgrade().is_some()), "gone before the list ran");
        assert_eq!(crate::fence::value(title.fence), 0);
        go.send(()).unwrap();
        holder.join().unwrap();
        title.poll(1);
        for value in 2..8 {
            list.reset();
            list.close();
            title.submit(&[list.list]);
            assert_eq!(signal(title.queue, title.fence, value), S_OK);
            title.poll(value);
        }
        // (The release-only ones go on a thread of their own.)
        let began = std::time::Instant::now();
        while kept.iter().any(|k| k.upgrade().is_some()) {
            assert!(began.elapsed().as_secs() < 10, "kept for good");
            std::thread::yield_now();
        }
        assert_eq!(crate::submitline::due(), crate::host::started());
        assert_eq!(release(title.queue), 0);
    }
}
