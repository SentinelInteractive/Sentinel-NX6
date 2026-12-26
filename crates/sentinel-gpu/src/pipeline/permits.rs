//! Heavy-compile permits: a counting semaphore around host
//! `Create*PipelineState` calls for heavy shaders, scaled by the PC's
//! physical RAM. The driver's compiler holds large numbers of shaders'
//! values live; many at once can exhaust a smaller PC's commit.
//!
//! A pipeline is heavy when any of its stages' translated DXIL is over
//! [`HEAVY_DXIL_BYTES`]. Light compiles never wait. A compile a title
//! thread waits for, or one a draw has asked for while a worker is waiting
//! for a permit ([`urge`]), bypasses the permits, so a wait at a draw never
//! queues behind one. The semaphore's mutex is only held while checking
//! and counting, never across a compile or any other lock, and the permit
//! is released by `Drop` on success, failure and panic.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// DXIL bytes above which a shader makes a pipeline heavy.
pub(crate) const HEAVY_DXIL_BYTES: usize = 64 * 1024;

const GIB: u64 = 1 << 30;

/// Permits by physical RAM, as PengVIn: 2 at 24 GiB or less, 4 at 40 GiB
/// or less, 8 above; 2 when the RAM cannot be read.
pub(crate) fn heavy_permits_for_ram(ram_bytes: Option<u64>) -> usize {
    match ram_bytes {
        None => 2,
        Some(bytes) if bytes <= 24 * GIB => 2,
        Some(bytes) if bytes <= 40 * GIB => 4,
        Some(_) => 8,
    }
}

/// `SENTINEL_HEAVY_COMPILES`: unset (or empty or not understood) uses the
/// RAM rule, `0`/`off`/`false`/`no` turns the limit off, a number sets the
/// permits (1 to 256).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setting {
    Ram,
    Off,
    Limit(usize),
}

fn parse_setting(value: Option<&str>) -> Setting {
    let Some(text) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Setting::Ram;
    };
    if matches!(
        text.to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no"
    ) {
        return Setting::Off;
    }
    match text.parse::<usize>() {
        Ok(n) => Setting::Limit(n.clamp(1, 256)),
        Err(_) => Setting::Ram,
    }
}

fn configured_limit(value: Option<&str>, ram_bytes: Option<u64>) -> usize {
    match parse_setting(value) {
        Setting::Ram => heavy_permits_for_ram(ram_bytes),
        Setting::Off => 0,
        Setting::Limit(n) => n,
    }
}

/// Physical RAM in bytes (`GlobalMemoryStatusEx`), if the system says.
fn total_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: a plain query writing our structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        None
    } else {
        Some(m.ullTotalPhys)
    }
}

fn is_heavy_dxil(bytes: usize) -> bool {
    bytes > HEAVY_DXIL_BYTES
}

/// A counting semaphore for heavy compiles.
pub(crate) struct Permits {
    limit: usize,
    held: Mutex<usize>,
    released: Condvar,
}

/// One heavy compile's permit; released when dropped.
pub(crate) struct Permit {
    sem: &'static Permits,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut held = self.sem.held.lock().unwrap_or_else(|e| e.into_inner());
        *held = held.saturating_sub(1);
        drop(held);
        self.sem.released.notify_all();
    }
}

impl Permits {
    fn new(limit: usize) -> Self {
        Permits {
            limit,
            held: Mutex::new(0),
            released: Condvar::new(),
        }
    }

    /// A permit for a heavy compile, or `None` when it must not wait (light,
    /// limit off, a waiter or draw needs it, or `bypass` says so). `bypass`
    /// and `urgent` are read again while waiting, and any release or
    /// [`urge`] wakes it.
    fn acquire(
        &'static self,
        heavy: bool,
        urgent: Option<&AtomicBool>,
        mut bypass: impl FnMut() -> bool,
    ) -> Option<Permit> {
        if !heavy
            || self.limit == 0
            || urgent.is_some_and(|u| u.load(Ordering::Relaxed))
            || bypass()
        {
            return None;
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if urgent.is_some_and(|u| u.load(Ordering::Relaxed)) || bypass() {
                return None;
            }
            if *held < self.limit {
                *held += 1;
                return Some(Permit { sem: self });
            }
            let (guard, _) = self
                .released
                .wait_timeout(held, Duration::from_millis(25))
                .unwrap_or_else(|e| e.into_inner());
            held = guard;
        }
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        *self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
}

static SEM: OnceLock<Permits> = OnceLock::new();

fn semaphore() -> &'static Permits {
    SEM.get_or_init(|| {
        let ram = total_ram();
        let raw = std::env::var("SENTINEL_HEAVY_COMPILES").ok();
        let limit = configured_limit(raw.as_deref(), ram);
        tracing::info!(
            limit,
            ram_gb = ram.map_or(0.0, |b| b as f64 / GIB as f64),
            "pipelines: heavy compile permits (SENTINEL_HEAVY_COMPILES)"
        );
        Permits::new(limit)
    })
}

/// Wakes waiters on the permits so one that became urgent bypasses now.
pub(crate) fn urge(urgent: &AtomicBool) {
    urgent.store(true, Ordering::Relaxed);
    if let Some(sem) = SEM.get() {
        let _guard = sem.held.lock().unwrap_or_else(|e| e.into_inner());
        sem.released.notify_all();
    }
}

thread_local! {
    static JOB: RefCell<Option<Job>> = const { RefCell::new(None) };
    static DEMANDED: Cell<bool> = const { Cell::new(false) };
}

/// What the pipeline this thread is making holds for the permit and
/// journal modules: its weight, whether a draw urged it, whether it was
/// queued for the background (not demanded by a draw), and its names.
#[derive(Clone)]
pub(crate) struct Job {
    pub(crate) heavy: bool,
    pub(crate) urgent: Arc<AtomicBool>,
    pub(crate) background: bool,
    pub(crate) key: String,
    pub(crate) shaders: String,
}

/// Runs `f` with this thread's pipeline job set.
pub(crate) fn with_job<R>(job: Job, f: impl FnOnce() -> R) -> R {
    let prev = JOB.with(|slot| slot.replace(Some(job)));
    struct Restore(Option<Job>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            JOB.with(|slot| *slot.borrow_mut() = prev);
        }
    }
    let _restore = Restore(prev);
    f()
}

/// Runs `f` as work a title thread is waiting for: its compiles bypass the
/// heavy permits and are not background work.
pub(crate) fn demanding<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEMANDED.with(|d| d.set(self.0));
        }
    }
    let _restore = Restore(DEMANDED.with(|d| d.replace(true)));
    f()
}

pub(crate) fn is_demanded() -> bool {
    DEMANDED.with(Cell::get)
}

/// This thread's pipeline job, if it is making one.
pub(crate) fn current_job() -> Option<Job> {
    JOB.with(|slot| slot.borrow().clone())
}

/// Whether the current compile is background work: queued for the workers,
/// not demanded by a title thread, and not asked for by a draw meanwhile.
pub(crate) fn current_background() -> bool {
    current_job().is_some_and(|job| {
        job.background && !job.urgent.load(Ordering::Relaxed) && !is_demanded()
    })
}

/// The permit for this thread's current compile, if it is heavy and may
/// wait. Called right before the host's `Create*PipelineState`.
pub(crate) fn heavy_permit() -> Option<Permit> {
    let job = current_job()?;
    if !job.heavy {
        return None;
    }
    semaphore().acquire(job.heavy, Some(&job.urgent), is_demanded)
}

/// Whether `bytes` of DXIL make a pipeline heavy.
pub(crate) fn heavy_dxil(bytes: usize) -> bool {
    is_heavy_dxil(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::catch_unwind;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn permit_counts_follow_physical_ram() {
        assert_eq!(heavy_permits_for_ram(None), 2);
        assert_eq!(heavy_permits_for_ram(Some(8 * GIB)), 2);
        assert_eq!(heavy_permits_for_ram(Some(24 * GIB)), 2);
        assert_eq!(heavy_permits_for_ram(Some(24 * GIB + 1)), 4);
        assert_eq!(heavy_permits_for_ram(Some(40 * GIB)), 4);
        assert_eq!(heavy_permits_for_ram(Some(40 * GIB + 1)), 8);
        assert_eq!(heavy_permits_for_ram(Some(128 * GIB)), 8);
    }

    #[test]
    fn switch_parses_limit_and_off() {
        assert_eq!(parse_setting(None), Setting::Ram);
        assert_eq!(parse_setting(Some("")), Setting::Ram);
        assert_eq!(parse_setting(Some("bad")), Setting::Ram);
        for off in ["0", "off", " OFF ", "false", "no"] {
            assert_eq!(parse_setting(Some(off)), Setting::Off);
        }
        assert_eq!(parse_setting(Some("3")), Setting::Limit(3));
        assert_eq!(parse_setting(Some(" 9999 ")), Setting::Limit(256));
        assert_eq!(parse_setting(Some("1")), Setting::Limit(1));
        assert_eq!(configured_limit(Some("off"), Some(64 * GIB)), 0);
        assert_eq!(configured_limit(Some("5"), Some(8 * GIB)), 5);
        assert_eq!(configured_limit(None, Some(64 * GIB)), 8);
    }

    #[test]
    fn heavy_threshold_is_over_the_bytes() {
        assert!(!is_heavy_dxil(HEAVY_DXIL_BYTES));
        assert!(is_heavy_dxil(HEAVY_DXIL_BYTES + 1));
    }

    #[test]
    fn light_compiles_never_wait() {
        let sem: &'static Permits = Box::leak(Box::new(Permits::new(1)));
        let held = sem.acquire(true, None, || false).unwrap();
        assert_eq!(sem.held(), 1);
        // All permits are held, but a light compile is not limited.
        assert!(sem.acquire(false, None, || false).is_none());
        // A heavy one does wait for the permit to be released.
        drop(held);
        let heavy = sem.acquire(true, None, || false).unwrap();
        assert_eq!(sem.held(), 1);
        drop(heavy);
        assert_eq!(sem.held(), 0);
    }

    #[test]
    fn a_title_wait_bypasses_and_a_queued_draw_wakes_to_bypass() {
        let sem: &'static Permits = Box::leak(Box::new(Permits::new(1)));
        let held = sem.acquire(true, None, || false).unwrap();
        // A compile a title thread waits for bypasses at once.
        assert!(sem.acquire(true, None, || true).is_none());
        // Already queued behind the permit, it wakes and bypasses when urged.
        let urgent = Arc::new(AtomicBool::new(false));
        let token = urgent.clone();
        let began = std::time::Instant::now();
        let joined = std::thread::spawn(move || {
            let _ = sem.acquire(true, Some(&token), || false);
            began.elapsed()
        });
        std::thread::sleep(Duration::from_millis(60));
        // Still held: the waiter has not taken a permit.
        assert_eq!(sem.held(), 1);
        urgent.store(true, Ordering::Relaxed);
        sem.released.notify_all();
        let waited = joined.join().unwrap();
        assert!(waited < Duration::from_millis(500));
        assert_eq!(sem.held(), 1);
        drop(held);
    }

    #[test]
    fn a_permit_is_released_on_panic() {
        let sem: &'static Permits = Box::leak(Box::new(Permits::new(1)));
        let failed = catch_unwind(|| {
            let _permit = sem.acquire(true, None, || false).unwrap();
            assert_eq!(sem.held(), 1);
            panic!("compile panicked");
        });
        assert!(failed.is_err());
        assert_eq!(sem.held(), 0);
        let again = sem.acquire(true, None, || false).unwrap();
        assert_eq!(sem.held(), 1);
        drop(again);
    }

    #[test]
    fn many_threads_never_exceed_the_limit_or_deadlock() {
        let sem: &'static Permits = Box::leak(Box::new(Permits::new(3)));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for i in 0..12 {
            let (active, peak) = (active.clone(), peak.clone());
            threads.push(std::thread::spawn(move || {
                for j in 0..20 {
                    let heavy = (i + j) % 2 == 0;
                    let permit = sem.acquire(heavy, None, || false);
                    if heavy {
                        assert!(permit.is_some());
                    } else {
                        assert!(permit.is_none());
                    }
                    let now = active.fetch_add(1, Ordering::Relaxed) + 1;
                    peak.fetch_max(now, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(1));
                    active.fetch_sub(1, Ordering::Relaxed);
                    drop(permit);
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(sem.held(), 0);
        assert!(peak.load(Ordering::Relaxed) <= 12);
        // Heavy compiles alone never pass the limit of 3.
        let heavy_active = Arc::new(AtomicUsize::new(0));
        let heavy_peak = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for _ in 0..12 {
            let (heavy_active, heavy_peak) = (heavy_active.clone(), heavy_peak.clone());
            threads.push(std::thread::spawn(move || {
                for _ in 0..10 {
                    let permit = sem.acquire(true, None, || false).unwrap();
                    let now = heavy_active.fetch_add(1, Ordering::Relaxed) + 1;
                    heavy_peak.fetch_max(now, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(1));
                    heavy_active.fetch_sub(1, Ordering::Relaxed);
                    drop(permit);
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(sem.held(), 0);
        assert!(heavy_peak.load(Ordering::Relaxed) <= 3);
    }
}
