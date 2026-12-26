//! The default trace samples after dispatch. SENTINEL_FRAME_UTC=1 measures
//! swap chain returns and appends their anchored Unix time in microseconds.
use std::cell::Cell;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(crate) use sentinel_plugin::frame_profile::start;

static PACING: AtomicU64 = AtomicU64::new(0);
static OVERLAY: AtomicU64 = AtomicU64::new(0);
static DXGI: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static PRESENT: Cell<Option<(Instant, u64)>> = const { Cell::new(None) };
}
static COUNTERS: Mutex<[u64; 10]> = Mutex::new([0; 10]);

pub(crate) fn utc_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("SENTINEL_FRAME_UTC").as_deref() == Ok("1"))
}

pub(crate) fn paced(t: Instant) {
    PACING.fetch_add(t.elapsed().as_micros() as u64, Relaxed);
}

pub(crate) fn overlay(t: Instant) {
    OVERLAY.store(t.elapsed().as_micros() as u64, Relaxed);
}

pub(crate) fn present(t: Instant, code: i32) {
    let returned = Instant::now();
    DXGI.store(returned.duration_since(t).as_micros() as u64, Relaxed);
    PRESENT.set(Some((returned, u64::from(code as u32))));
}

fn take_present(fallback: Instant) -> (Instant, u64) {
    // The host can return early without ever calling Present. All HRESULT
    // values fit in 32 bits, including the successful zero.
    PRESENT.take().unwrap_or((fallback, u64::MAX))
}

struct FrameClock {
    anchor: Instant,
    unix_us: u128,
    last_us: u128,
}

impl FrameClock {
    fn new(anchor: Instant, unix_us: u128) -> Self {
        Self { anchor, unix_us, last_us: 0 }
    }

    fn record(&mut self, now: Instant) -> (u128, u128) {
        let us = now.duration_since(self.anchor).as_micros();
        let delta = us.saturating_sub(self.last_us);
        self.last_us = us;
        (delta, self.unix_us + us)
    }
}

pub(crate) fn counters(values: &[f64]) {
    let mut c = COUNTERS.lock().unwrap_or_else(|e| e.into_inner());
    for (out, value) in c.iter_mut().zip(values) {
        *out = *value as u64;
    }
}

struct Trace {
    out: BufWriter<std::fs::File>,
    last: Instant,
    clock: Option<FrameClock>,
    write_us: u128,
}

pub(crate) fn finish(frame: u64, begin: Instant, dispatch: Instant, returned: bool) {
    static TRACE: OnceLock<Mutex<Option<Trace>>> = OnceLock::new();
    let now = Instant::now();
    let (present_at, status) = take_present(now);
    let mut trace = TRACE
        .get_or_init(|| {
            let clock = utc_enabled().then(|| {
                let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                FrameClock::new(present_at, wall.saturating_sub(present_at.elapsed()).as_micros())
            });
            let file = std::env::var_os("SENTINEL_FRAME_CSV")
                .and_then(|p| std::fs::File::create_new(p).ok());
            Mutex::new(file.map(|f| Trace {
                out: BufWriter::new(f),
                last: now,
                clock,
                write_us: 0,
            }))
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(t) = trace.as_mut() else { return };
    let (interval, utc_us) = match &mut t.clock {
        Some(clock) => clock.record(present_at),
        None => (now.duration_since(t.last).as_micros(), 0),
    };
    t.last = now;
    let [
        draws,
        compute,
        dropped,
        submits,
        prepare,
        wait,
        copy,
        bytes,
        back,
        _,
    ] = *COUNTERS.lock().unwrap_or_else(|e| e.into_inner());
    let (advance, calls) = sentinel_plugin::frame_profile::take();
    let pacing = PACING.swap(0, Relaxed);
    let overlay = OVERLAY.swap(0, Relaxed);
    let dxgi = DXGI.swap(0, Relaxed);
    let host = dispatch.duration_since(begin).as_micros();
    let plugins = now.duration_since(dispatch).as_micros();
    let write = t.write_us;
    let ok = write!(t.out, "{frame},{interval},{draws},{compute},{dropped},{submits},{prepare},{wait},{copy},{bytes},{back},{pacing},{host},{overlay},{dxgi},{plugins},{advance},{calls},{status},{write},{}", u8::from(returned))
        .and_then(|_| if t.clock.is_some() { writeln!(t.out, ",{utc_us}") } else { writeln!(t.out) })
        .and_then(|_| if frame % 16 == 0 { t.out.flush() } else { Ok(()) });
    if ok.is_err() {
        *trace = None;
        return;
    }
    t.write_us = now.elapsed().as_micros();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn profiling_distinguishes_missing_present_from_success_and_consumes_each_once() {
        let fallback = Instant::now();
        assert_eq!(take_present(fallback), (fallback, u64::MAX));
        present(fallback, 0);
        let after = Instant::now();
        let (stamp, status) = take_present(after);
        assert!(stamp >= fallback && stamp <= after);
        assert_eq!(status, 0);
        assert_eq!(take_present(after), (after, u64::MAX));
        present(fallback, -1);
        assert_eq!(take_present(after).1, u64::from(u32::MAX));
    }

    #[test]
    fn anchored_intervals_do_not_accumulate_fractional_rounding_errors() {
        let start = Instant::now();
        let mut clock = FrameClock::new(start, 5_000_000);
        assert_eq!(clock.record(start), (0, 5_000_000));
        assert_eq!(clock.record(start + Duration::from_nanos(29_750)), (29, 5_000_029));
        assert_eq!(clock.record(start + Duration::from_nanos(59_500)), (30, 5_000_059));
    }
}
