//! One close per process. Only the suspension thread owns the pending wait.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::System::Threading::{GetCurrentThreadId, GetThreadId};

static START: OnceLock<Instant> = OnceLock::new();
static WORKER: AtomicU32 = AtomicU32::new(0);
// A signal or watchdog must see the wait ID and its object together, even
// while a nested alertable wait is being installed or restored.
static PENDING: AtomicU64 = AtomicU64::new(0);
static EVENTS: AtomicU32 = AtomicU32::new(0);
static WAITS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn enabled() -> bool {
    std::env::var_os("SENTINEL_SUSPEND_TRACE").is_some_and(|v| v == "1")
}

fn tid() -> u32 {
    // SAFETY: returns the calling thread's identifier.
    unsafe { GetCurrentThreadId() }
}

// The layer stops feeding input on close. A quiet window alone cannot
// distinguish an idle thread from one stuck inside a suspension callback.
static CLOSING: AtomicU32 = AtomicU32::new(0);
static CLOSING_WINDOW: AtomicUsize = AtomicUsize::new(0);
static MESSAGES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn window_close_accepted(window: usize) {
    if window == 0 || !enabled() {
        return;
    }
    // One close per process: the first accepted one owns the count.
    if CLOSING
        .compare_exchange(0, tid(), Ordering::AcqRel, Ordering::Relaxed)
        .is_ok()
    {
        CLOSING_WINDOW.store(window, Ordering::Release);
    }
}

/// Avoid a thread lookup on the ordinary, unarmed path.
#[inline]
pub(crate) fn window_message(window: usize) {
    let closing = CLOSING.load(Ordering::Relaxed);
    if closing == 0 || closing != tid() {
        return;
    }
    if window == 0 || window != CLOSING_WINDOW.load(Ordering::Relaxed) {
        return;
    }
    MESSAGES.fetch_add(1, Ordering::Relaxed);
}

fn progress_line(point: &str, us: u128, thread: u32, messages: u64, pulls: Option<u64>) -> String {
    let pulls = match pulls {
        Some(pulls) => pulls.to_string(),
        None => "-".to_owned(),
    };
    format!(
        "window-progress us={us} point={point} thread={thread} wndproc={messages} pulls={pulls}"
    )
}

/// Keep both samples on the clock used for suspension waits.
fn progress(point: &str) {
    let Some(start) = START.get() else {
        return;
    };
    let closing = CLOSING.load(Ordering::Relaxed);
    if closing == 0 {
        return;
    }
    let line = progress_line(
        point,
        start.elapsed().as_micros(),
        closing,
        MESSAGES.load(Ordering::Relaxed),
        crate::modules::gameinput::title_read_handoffs(),
    );
    emit(format_args!("{line}"));
}

fn wait_key(id: u32, object: usize) -> u64 {
    // Keep an unrepresentable or pseudo handle unmatchable instead of truncating it.
    u64::from(id) << 32 | u64::from(u32::try_from(object).unwrap_or(0))
}

fn pending() -> (u32, usize) {
    let key = PENDING.load(Ordering::Acquire);
    ((key >> 32) as u32, key as u32 as usize)
}

/// Best-effort trace: a closed or full stderr must not unwind inside a callback.
fn emit(args: core::fmt::Arguments<'_>) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{args}");
}

enum ThreadSuffix {
    Absent,
    Unknown,
    Named(u32),
    QueryFailed(u32),
}

impl core::fmt::Display for ThreadSuffix {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::Absent => Ok(()),
            Self::Unknown => f.write_str(" thread=unknown"),
            Self::Named(thread) => write!(f, " thread={thread}"),
            Self::QueryFailed(error) => write!(f, " thread=unknown thread_error={error}"),
        }
    }
}

/// The thread a handle names; `Err` carries the query's error, `None` means nothing was queried.
fn thread_query(object: usize) -> Option<Result<u32, u32>> {
    if object == 0 {
        return None;
    }
    // SAFETY: a query on a handle the title owns.
    let thread = unsafe { GetThreadId(object as *mut core::ffi::c_void) };
    if thread != 0 {
        return Some(Ok(thread));
    }
    // SAFETY: the error this failed query left, read before any other call replaces it.
    Some(Err(unsafe { GetLastError() }))
}

pub(crate) fn start(started: Instant) {
    if enabled() {
        let _ = START.set(started);
        event("close", 0, 0);
    }
}

pub(crate) fn registered(id: usize) {
    if id <= 32 && enabled() {
        emit(format_args!("suspend registered={id} tid={}", tid()));
    }
}

pub(crate) fn watchdog(armed: Duration) {
    if let Some(start) = START.get() {
        emit(format_args!(
            "suspend us={} tid={} armed_us={}",
            start.elapsed().as_micros(),
            tid(),
            armed.as_micros()
        ));
    }
}

pub(crate) fn routine(index: usize, registration: usize, entering: bool) {
    if let Some(start) = START.get() {
        WORKER.store(if entering { tid() } else { 0 }, Ordering::Release);
        emit(format_args!(
            "suspend us={} tid={} routine={index} registration={registration} entering={entering}",
            start.elapsed().as_micros(),
            tid()
        ));
    }
    if entering && index == 0 {
        progress("routine0");
    }
}

pub(crate) fn finish(worker: bool) {
    if let Some(start) = START.get() {
        let (id, object) = pending();
        emit(format_args!(
            "suspend us={} tid={} finish_worker={worker} pending={id} waits={} events={} object={object}",
            start.elapsed().as_micros(),
            tid(),
            WAITS.load(Ordering::Relaxed),
            EVENTS.load(Ordering::Relaxed)
        ));
    }
    // The routines returned before the deadline, or the deadline came first.
    progress(if worker { "worker" } else { "watchdog" });
}

pub(crate) fn event(kind: &str, id: usize, detail: usize) {
    if let Some(start) = START.get()
        && EVENTS.fetch_add(1, Ordering::Relaxed) < 64
    {
        emit(format_args!(
            "suspend us={} tid={} event={kind} id={id} detail={detail}",
            start.elapsed().as_micros(),
            tid()
        ));
    }
}

pub(crate) fn wait<T>(name: &str, object: usize, ms: u32, call: impl FnOnce() -> T) -> T {
    let worker = WORKER.load(Ordering::Acquire);
    if worker == 0 || worker != tid() {
        return call();
    }
    let start = START.get().unwrap();
    // SAFETY: the entry log must not change the error seen by the callee.
    let incoming = unsafe { GetLastError() };
    let id = WAITS.fetch_add(1, Ordering::Relaxed) + 1;
    // Alertable waits can re-enter the title and nest another wait.
    let single = matches!(name, "WaitForSingleObject" | "WaitForSingleObjectEx");
    let previous = PENDING.swap(wait_key(id, if single { object } else { 0 }), Ordering::AcqRel);
    if id <= 32 {
        let thread = if single {
            match thread_query(object) {
                Some(Ok(thread)) => ThreadSuffix::Named(thread),
                Some(Err(error)) => ThreadSuffix::QueryFailed(error),
                None => ThreadSuffix::Unknown,
            }
        } else {
            ThreadSuffix::Absent
        };
        emit(format_args!(
            "suspend us={} tid={worker} begin={id} op={name} object={object} ms={ms}{thread}",
            start.elapsed().as_micros()
        ));
    }
    unsafe { SetLastError(incoming) };
    let result = call();
    // SAFETY: preserve the underlying Windows call's thread-local error across logging.
    let error = unsafe { GetLastError() };
    PENDING.store(previous, Ordering::Release);
    if id <= 32 {
        emit(format_args!(
            "suspend us={} tid={worker} returned={id}",
            start.elapsed().as_micros()
        ));
    }
    unsafe { SetLastError(error) };
    result
}

/// Snapshot before the OS call: the woken thread can already be in its next wait on return.
pub(crate) fn signal(name: &str, object: usize, call: impl FnOnce() -> i32) -> i32 {
    let (id, waiting) = pending();
    if waiting == 0 || object != waiting {
        return call();
    }
    let result = call();
    // SAFETY: preserve the underlying Windows call's thread-local error across logging.
    let error = unsafe { GetLastError() };
    event(name, id as usize, usize::from(result != 0));
    unsafe { SetLastError(error) };
    result
}

#[test]
fn pending_wait_belongs_to_worker_and_restores_outer_wait() {
    if !enabled() {
        // Keep the one-shot trace isolated from the rest of the test process.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "modules::lifecycle::suspend_trace::pending_wait_belongs_to_worker_and_restores_outer_wait", "--nocapture"])
            .env("SENTINEL_SUSPEND_TRACE", "1")
            .output().unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let trace = String::from_utf8(child.stderr).unwrap();
        assert!(trace.contains("begin=1 op=XTaskQueueDispatch"));
        assert!(trace.contains("begin=2 op=WaitForSingleObject"));
        assert!(trace.contains("finish_worker=true pending=0 waits=2"));
        return;
    }
    use crate::modules::waits::WaitForSingleObject;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
    start(Instant::now());
    routine(0, 1, true);
    // SAFETY: the manual-reset event stays open through both the wait and the join.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) } as usize;
    assert_ne!(event, 0);
    wait("XTaskQueueDispatch", 0, 0, || {
        let sender = std::thread::spawn(move || {
            let limit = Instant::now() + Duration::from_secs(2);
            while pending().0 != 2 && Instant::now() < limit {
                std::thread::yield_now();
            }
            wait("foreign", 0, 0, || {
                assert_eq!(pending(), (2, event))
            });
            unsafe { SetEvent(event as _) };
        });
        assert_eq!(WaitForSingleObject(event as _, 3000), WAIT_OBJECT_0);
        sender.join().unwrap();
        assert_eq!(pending(), (1, 0));
    });
    unsafe { CloseHandle(event as _) };
    routine(0, 1, false);
    assert_eq!(pending(), (0, 0));
    finish(true);
}

#[test]
fn single_wait_names_its_thread_recovers_nesting_and_records_signals() {
    if !enabled() {
        // Keep the one-shot trace isolated from the rest of the test process.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "modules::lifecycle::suspend_trace::single_wait_names_its_thread_recovers_nesting_and_records_signals", "--nocapture"])
            .env("SENTINEL_SUSPEND_TRACE", "1")
            .output().unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let trace = String::from_utf8(child.stderr).unwrap();
        let begin = |id: usize| {
            trace
                .lines()
                .find(|line| line.contains(&format!("begin={id} ")))
                .unwrap_or_else(|| panic!("no begin line {id}:\n{trace}"))
                .to_owned()
        };
        // A wait on a thread handle names its thread; an event's stays unknown.
        assert!(begin(1).contains("op=WaitForSingleObject"), "{}", begin(1));
        assert!(
            begin(1).contains(" thread=") && !begin(1).contains("thread=unknown"),
            "{}",
            begin(1)
        );
        assert!(begin(2).contains("op=WaitForSingleObject"), "{}", begin(2));
        // A failed query keeps unknown and appends the error it actually left.
        let line = begin(2);
        assert!(line.contains("thread=unknown thread_error="), "{line}");
        let (_, error) = line
            .split_once(" thread_error=")
            .unwrap_or_else(|| panic!("no query error on begin 2: {line}"));
        assert_ne!(
            error.trim().parse::<u32>().expect("decimal thread_error"),
            0,
            "{line}"
        );
        let multi = begin(3);
        assert!(multi.contains("op=WaitForMultipleObjects"), "{multi}");
        assert!(!multi.contains(" thread="), "{multi}");
        // A busy unrelated producer must not consume the trace budget.
        assert!(trace.contains("event=SetEvent id=2 detail=1"), "{trace}");
        assert!(trace.contains("event=ResetEvent id=2 detail=1"), "{trace}");
        assert_eq!(trace.matches("event=SetEvent ").count(), 1);
        assert_eq!(trace.matches("event=ResetEvent ").count(), 1);
        assert!(
            trace.contains("finish_worker=true pending=0 waits=4"),
            "{trace}"
        );
        return;
    }
    use crate::modules::waits::{ResetEvent, SetEvent};
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    // The caller's own error, distinct from any the waits and signals leave.
    const SENTINEL_ERROR: u32 = 4321;
    start(Instant::now());
    routine(0, 1, true);
    let child = std::thread::spawn(tid);
    let thread = child.as_raw_handle() as usize;
    // SAFETY: both events remain owned until the signal thread joins.
    let (event, other) = unsafe {
        (
            CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) as usize,
            CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) as usize,
        )
    };
    assert_ne!(thread, 0);
    assert_ne!(event, 0);
    assert_ne!(other, 0);
    // Only a thread handle names a thread; an event names none but keeps its error.
    let target = thread_query(thread);
    // The same probe the trace makes, so the logged error is the one Win32 leaves.
    assert_eq!(unsafe { GetThreadId(event as _) }, 0);
    let query_error = unsafe { GetLastError() };
    assert_ne!(query_error, 0, "no error left for an event handle");
    assert_eq!(thread_query(event), Some(Err(query_error)));
    // A handle we never query leaves no error to report.
    assert_eq!(thread_query(0), None);

    // The worker's wait on a thread handle: logged with the thread it names.
    assert_eq!(
        crate::modules::waits::WaitForSingleObject(thread as _, 2000),
        WAIT_OBJECT_0
    );
    assert_eq!(target, Some(Ok(child.join().unwrap())));
    assert_eq!(pending(), (0, 0));
    assert_eq!(wait_key(7, usize::MAX), wait_key(7, 0));

    unsafe { SetLastError(SENTINEL_ERROR) };
    wait("WaitForSingleObject", event, 2000, || {
        assert_eq!(unsafe { GetLastError() }, SENTINEL_ERROR);
        assert_eq!(pending(), (2, event));
        // A wait on something else leaves no object to compare a signal with.
        wait("WaitForMultipleObjects", 0, 0, || {
            assert_eq!(pending(), (3, 0));
        });
        assert_eq!(pending(), (2, event));
        // A nested single wait, with the outer object back after it.
        wait("WaitForSingleObject", other, 0, || {
            assert_eq!(pending(), (4, other));
            assert_ne!(unsafe { windows_sys::Win32::System::Threading::SetEvent(other as _) }, 0);
        });
        assert_eq!(pending(), (2, event));
        // The title's signals, through its exports, while this wait is out.
        let signal = std::thread::spawn(move || {
            assert_eq!(SetEvent(std::ptr::null_mut()), 0);
            assert_eq!(unsafe { GetLastError() }, 6);
            for _ in 0..80 {
                assert_ne!(ResetEvent(other as _), 0);
            }
            assert_ne!(ResetEvent(event as _), 0);
            unsafe { SetLastError(SENTINEL_ERROR) };
            assert_ne!(SetEvent(event as _), 0);
            assert_eq!(unsafe { GetLastError() }, SENTINEL_ERROR);
        });
        assert_eq!(unsafe { WaitForSingleObject(event as _, 2000) }, WAIT_OBJECT_0);
        signal.join().unwrap();
        assert_eq!(pending(), (2, event));
    });
    assert_eq!(pending(), (0, 0));
    unsafe {
        CloseHandle(event as _);
        CloseHandle(other as _);
    }
    routine(0, 1, false);
    finish(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This module's test path, for the child processes these tests spawn.
    const PATH: &str = "modules::lifecycle::suspend_trace::tests";

    /// The window these tests accept the close of; `+ 8` is another one.
    const WINDOW: usize = 0x1234;

    /// One field of a sample line: `thread=`'s value, say.
    fn field<'a>(line: &'a str, name: &str) -> &'a str {
        line.split_once(name)
            .unwrap_or_else(|| panic!("no {name} in {line}"))
            .1
            .split_whitespace()
            .next()
            .unwrap()
    }

    /// The one sample written at `point`.
    fn sample(trace: &str, point: &str) -> String {
        let wanted = format!(" point={point} ");
        let mut lines = trace
            .lines()
            .filter(|line| line.starts_with("window-progress ") && line.contains(&wanted));
        let line = lines
            .next()
            .unwrap_or_else(|| panic!("no {point} sample:\n{trace}"))
            .to_owned();
        assert!(
            lines.next().is_none(),
            "more than one {point} sample:\n{trace}"
        );
        line
    }

    /// Isolate the process-wide trace, even if the parent enabled it.
    fn in_child(test: &str, env: &[(&str, &str)]) -> Option<String> {
        const CHILD: &str = "SENTINEL_WINDOW_TRACE_TEST_CHILD";
        if std::env::var(CHILD).as_deref() == Ok(test) {
            return None;
        }
        let name = format!("{PATH}::{test}");
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name.as_str(), "--nocapture"])
            .env(CHILD, test)
            .env_remove("SENTINEL_SUSPEND_TRACE")
            .env_remove("SENTINEL_TRAINER_CONSOLE")
            .env_remove("SENTINEL_FRAME_UTC");
        for (key, value) in env {
            command.env(key, value);
        }
        let child = command.output().unwrap();
        assert!(String::from_utf8_lossy(&child.stdout).contains("running 1 test"));
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        Some(String::from_utf8(child.stderr).unwrap())
    }

    #[test]
    fn a_progress_sample_is_no_other_trace_line() {
        assert_eq!(
            progress_line("routine0", 1500, 7, 3, Some(9)),
            "window-progress us=1500 point=routine0 thread=7 wndproc=3 pulls=9"
        );
        // Absent handoffs read as absent, never as zero.
        assert_eq!(
            progress_line("watchdog", 0, 7, 0, None),
            "window-progress us=0 point=watchdog thread=7 wndproc=0 pulls=-"
        );
        let line = progress_line("worker", 1, 2, 3, None);
        for other in ["suspend ", "title-pad ", "title input:", "rph6 ", "story-key "] {
            assert!(!line.starts_with(other), "{line} shares {other}'s shape");
        }
    }

    #[test]
    fn only_the_accepted_windows_messages_on_its_own_thread_count() {
        let test = "only_the_accepted_windows_messages_on_its_own_thread_count";
        let Some(trace) = in_child(test, &[("SENTINEL_SUSPEND_TRACE", "1")]) else {
            // The child: the accepted window, counted on this thread only.
            window_close_accepted(WINDOW);
            // That window on another thread, and another window: neither counts.
            std::thread::spawn(|| {
                window_message(WINDOW);
                window_message(WINDOW + 8);
            })
            .join()
            .unwrap();
            window_message(WINDOW + 8);
            window_message(0);
            for _ in 0..3 {
                window_message(WINDOW);
            }
            start(Instant::now());
            routine(0, 1, true);
            window_message(WINDOW);
            window_message(WINDOW);
            finish(true);
            return;
        };
        assert_eq!(trace.matches("window-progress ").count(), 2, "{trace}");
        let routine0 = sample(&trace, "routine0");
        let worker = sample(&trace, "worker");
        assert!(routine0.ends_with("wndproc=3 pulls=-"), "{trace}");
        assert!(worker.ends_with("wndproc=5 pulls=-"), "{trace}");
        // One counted thread in both samples, and its clock never runs back.
        let thread = field(&routine0, "thread=");
        assert_ne!(thread, "0", "{trace}");
        assert_eq!(thread, field(&worker, "thread="), "{trace}");
        let us = |line: &str| field(line, "us=").parse::<u128>().unwrap();
        assert!(us(&worker) >= us(&routine0), "{trace}");
    }

    #[test]
    fn an_unarmed_or_windowless_close_writes_no_sample() {
        let test = "an_unarmed_or_windowless_close_writes_no_sample";
        let Some(trace) = in_child(test, &[("SENTINEL_SUSPEND_TRACE", "1")]) else {
            // Started but never armed: the messages count nothing.
            start(Instant::now());
            window_message(WINDOW);
            routine(0, 1, true);
            window_message(WINDOW);
            // A close with no window arms nothing either.
            window_close_accepted(0);
            window_message(WINDOW);
            finish(true);
            return;
        };
        // The trace itself ran; only the samples are absent.
        assert!(trace.contains("suspend "), "{trace}");
        assert!(!trace.contains("window-progress "), "{trace}");
    }

    #[test]
    fn a_trace_that_is_not_exactly_one_writes_nothing() {
        let test = "a_trace_that_is_not_exactly_one_writes_nothing";
        let Some(trace) = in_child(test, &[("SENTINEL_SUSPEND_TRACE", "0")]) else {
            // Off: the close is not armed and the clock does not start.
            window_close_accepted(WINDOW);
            window_message(WINDOW);
            start(Instant::now());
            routine(0, 1, true);
            window_message(WINDOW);
            finish(true);
            return;
        };
        assert!(!trace.contains("suspend "), "{trace}");
        assert!(!trace.contains("window-progress "), "{trace}");
    }

    #[test]
    fn the_deadline_sample_is_the_watchdogs_not_a_worker() {
        let test = "the_deadline_sample_is_the_watchdogs_not_a_worker";
        let Some(trace) = in_child(test, &[("SENTINEL_SUSPEND_TRACE", "1")]) else {
            window_close_accepted(WINDOW);
            start(Instant::now());
            routine(0, 1, true);
            // The routines did not return before the deadline.
            finish(false);
            return;
        };
        assert_eq!(trace.matches("window-progress ").count(), 2, "{trace}");
        assert!(trace.contains("point=routine0 "), "{trace}");
        assert!(trace.contains("point=watchdog "), "{trace}");
        assert!(!trace.contains("point=worker "), "{trace}");
    }

    #[test]
    fn the_handoff_count_is_the_existing_pad_witness() {
        let test = "the_handoff_count_is_the_existing_pad_witness";
        let env = [
            ("SENTINEL_SUSPEND_TRACE", "1"),
            ("SENTINEL_TRAINER_CONSOLE", "1"),
            ("SENTINEL_FRAME_UTC", "1"),
        ];
        let Some(trace) = in_child(test, &env) else {
            // The child: the witness' own two switches are on here.
            assert_eq!(crate::modules::gameinput::title_read_handoffs(), Some(0));
            window_close_accepted(WINDOW);
            start(Instant::now());
            routine(0, 1, true);
            finish(true);
            return;
        };
        // No handoff yet: a reported zero, not an absent field.
        assert_eq!(trace.matches("window-progress ").count(), 2, "{trace}");
        assert_eq!(trace.matches("pulls=0").count(), 2, "{trace}");
    }
}
