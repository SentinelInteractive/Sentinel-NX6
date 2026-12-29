//! What the process's threads do on the processors, sampled, with whether the
//! card had anything to run: `SENTINEL_IDLE_CAUSES=cpu`.
//!
//! The card stands about 3 ms a frame although nothing of the title's waits
//! for it, for the thread that submits or for the layer: the title's own
//! frame takes that long. Its counters say how long the calls into the layer
//! take, not which thread the frame waits for, nor whether that thread is in
//! the title's code, in the layer's or in the driver's.
//!
//! Every [`PERIOD`] each busy thread is stopped, its registers and the top of
//! its stack are copied, and it goes on; the copy is unwound after that.
//! Nothing between the stop and the going on allocates or takes a lock.
//! Threads are picked anew every [`PICK`] by the processor time they took.
//! It costs the title time: a run with it says where time goes, not how fast
//! the build is.
//!
//! The samples go to a text file, a record a line (`scripts/rph6-cpu.rs`
//! reads it):
//!
//! - `H,<version>,<unix us>`: when the clock of the other records began.
//! - `F,<id>,<module+rva>,<function's rva>,<in a system call: 0 or 1>`
//! - `K,<id>,<F id> <F id> ...`: callers, innermost first.
//! - `T,<thread>,<start>,<name>`
//! - `C,<us>,<thread>:<cycles> ...`: since the last such line.
//! - `S,<us>,<frames presented>,<card dry: 0 or 1>,<thread>:<F id>:<K id> ...`

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext, ReadProcessMemory, RtlLookupFunctionEntry,
};
use windows_sys::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThread, INFINITE,
    ResumeThread, SetThreadPriority, SetWaitableTimer, SuspendThread, THREAD_PRIORITY_HIGHEST, TIMER_ALL_ACCESS,
    WaitForSingleObject,
};
use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

use crate::crash::{MAX_FRAMES, locate, unwind_copy};
use crate::stacks::{name_of, open_threads, start_of};

const PERIOD: Duration = Duration::from_millis(2);
const PICK: Duration = Duration::from_secs(1);
/// Threads sampled at a time: the busiest.
const MOST: usize = 28;
/// Cycles in a [`PICK`] below which a thread is left out: some 0.5% of a
/// processor.
const LEAST: u64 = 20_000_000;
/// The top of a stack copied, and the zeros behind it for the unwinding.
const COPY: usize = 32 << 10;
const SLACK: usize = 64 << 10;

/// Frames presented, and whether the card has run everything it was sent.
pub type State = fn() -> (u64, bool);

/// Starts the sampling into `file`, which must not be there yet.
pub fn sample_cpu(file: PathBuf, state: State) {
    let made = std::fs::File::create_new(&file).and_then(|f| {
        std::thread::Builder::new().name("sentinel-cpu-profile".into()).spawn(move || run(f, state, || true))
    });
    match made {
        Ok(_) => tracing::info!(file = %file.display(), "cpu profile: sampling (SENTINEL_IDLE_CAUSES=cpu)"),
        Err(e) => tracing::warn!(file = %file.display(), error = %e, "cpu profile: not made"),
    }
}

/// A thread being sampled.
struct Watched {
    id: u32,
    handle: HANDLE,
    cycles: u64,
    /// The cycles it took before the last pick.
    took: u64,
}

impl Drop for Watched {
    fn drop(&mut self) {
        // SAFETY: opened by `open_threads` and ours alone.
        unsafe { CloseHandle(self.handle) };
    }
}

fn cycles(thread: HANDLE) -> Option<u64> {
    let mut n = 0;
    // SAFETY: an open thread, and room for the count.
    (unsafe { QueryThreadCycleTime(thread, &mut n) } != 0).then_some(n)
}

/// `GetThreadContext` wants a 16-byte aligned context.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// Numbers given to what was written once.
struct Names {
    places: HashMap<u64, u32>,
    stacks: HashMap<Box<[u32]>, u32>,
    threads: HashMap<u32, ()>,
}

/// The function `pc` lies in, by the unwind data of its image, as an offset
/// in it; and whether `pc` is behind a system call.
fn function(pc: u64) -> (u32, bool) {
    let mut image = 0;
    // SAFETY: looks the address up.
    let mut entry = unsafe { RtlLookupFunctionEntry(pc, &mut image, std::ptr::null_mut()) };
    if entry.is_null() {
        // (A system call's stub has none; its image is known by the module.)
        return (0, behind_syscall(pc));
    }
    // A function's later parts name the part before in their unwind data.
    // SAFETY: the entry and its unwind data lie in the loaded image.
    unsafe {
        for _ in 0..32 {
            let info = (image as usize + (*entry).Anonymous.UnwindInfoAddress as usize) as *const u8;
            const CHAINED: u8 = 4;
            if info.read() >> 3 & CHAINED == 0 {
                break;
            }
            let codes = usize::from(info.add(2).read()).next_multiple_of(2);
            entry = info.add(4 + 2 * codes).cast_mut().cast();
        }
        ((*entry).BeginAddress, behind_syscall(pc))
    }
}

fn behind_syscall(pc: u64) -> bool {
    let mut code = [0u8; 2];
    let mut read = 0;
    // SAFETY: the kernel reads, and fails where nothing is mapped.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            pc.wrapping_sub(2) as *const c_void,
            code.as_mut_ptr().cast(),
            2,
            &mut read,
        )
    };
    ok != 0 && code == [0x0f, 0x05]
}

impl Names {
    fn place(&mut self, out: &mut impl Write, pc: u64) -> std::io::Result<u32> {
        if let Some(&id) = self.places.get(&pc) {
            return Ok(id);
        }
        let id = self.places.len() as u32;
        self.places.insert(pc, id);
        let (begins, called) = function(pc);
        writeln!(out, "F,{id},{},{begins:#x},{}", locate(pc as usize), u8::from(called))?;
        Ok(id)
    }

    fn stack(&mut self, out: &mut impl Write, frames: &[u64]) -> std::io::Result<u32> {
        let ids = frames.iter().map(|&pc| self.place(out, pc)).collect::<Result<Box<[u32]>, _>>()?;
        if let Some(&id) = self.stacks.get(&ids) {
            return Ok(id);
        }
        let id = self.stacks.len() as u32;
        let listed: Vec<String> = ids.iter().map(u32::to_string).collect();
        writeln!(out, "K,{id},{}", listed.join(" "))?;
        self.stacks.insert(ids, id);
        Ok(id)
    }
}

/// Stops `thread`, copies its registers and the top of its stack, lets it go
/// on, and unwinds the copy into `frames`.
fn sample(thread: HANDLE, copy: &mut [u8], frames: &mut Vec<u64>) {
    frames.clear();
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    let mut read = 0;
    // SAFETY: stops, reads and resumes a thread that is not this one; nothing
    // between allocates or takes a lock it could hold. The kernel reads the
    // stack, and stops where nothing is mapped.
    let got = unsafe {
        if SuspendThread(thread) == u32::MAX {
            return;
        }
        let got = GetThreadContext(thread, &mut context.0) != 0;
        if got {
            // Page by page from the stack pointer: the stack may end early.
            let (from, end) = (context.0.Rsp as usize, context.0.Rsp as usize + COPY);
            let mut at = from;
            while at < end {
                let to = ((at | 0xfff) + 1).min(end);
                let mut n = 0;
                if ReadProcessMemory(
                    GetCurrentProcess(),
                    at as *const c_void,
                    copy.as_mut_ptr().add(at - from).cast(),
                    to - at,
                    &mut n,
                ) == 0
                {
                    break;
                }
                read += n;
                at = to;
            }
        }
        ResumeThread(thread);
        got
    };
    if got {
        copy[read..].fill(0);
        unwind_copy(context.0, copy, read, frames);
    }
}

/// The busiest threads of the process but this one, those still sampled
/// keeping their handles; what each took since the last pick.
fn pick(watched: &mut Vec<Watched>) {
    let mut now: Vec<Watched> = Vec::new();
    open_threads(|id, handle| {
        let Some(cycles) = cycles(handle) else { return false };
        let before = watched.iter().find(|w| w.id == id).map(|w| w.cycles);
        // (A thread seen first may have taken them long ago.)
        let took = before.map_or(0, |before| cycles.saturating_sub(before));
        now.push(Watched { id, handle, cycles, took });
        true
    });
    now.sort_by_key(|w| std::cmp::Reverse(w.took));
    *watched = now;
}

fn run(file: std::fs::File, state: State, on: impl Fn() -> bool) {
    // SAFETY: this thread; and a timer of its own, kept while it runs.
    let timer = unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        CreateWaitableTimerExW(
            std::ptr::null(),
            std::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        )
    };
    let mut out = BufWriter::with_capacity(1 << 20, file);
    if let Err(e) = samples(&mut out, timer, state, on).and_then(|()| out.flush()) {
        tracing::warn!(error = %e, "cpu profile: ended");
    }
    if !timer.is_null() {
        // SAFETY: made above.
        unsafe { CloseHandle(timer) };
    }
}

fn samples(out: &mut impl Write, timer: HANDLE, state: State, on: impl Fn() -> bool) -> std::io::Result<()> {
    let began = Instant::now();
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros();
    writeln!(out, "H,1,{unix}")?;
    let mut names = Names { places: HashMap::new(), stacks: HashMap::new(), threads: HashMap::new() };
    let mut copy = vec![0u8; COPY + SLACK];
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    let mut watched: Vec<Watched> = Vec::new();
    let mut picked: Option<Instant> = None;
    let mut line = String::new();
    while on() {
        let due = -(PERIOD.as_nanos() as i64 / 100);
        // SAFETY: a timer of ours, or none on a system without such timers.
        let set = !timer.is_null() && unsafe { SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) } != 0;
        if set {
            // SAFETY: as above; it is set.
            unsafe { WaitForSingleObject(timer, INFINITE) };
        } else {
            std::thread::sleep(PERIOD);
        }
        let (frame, dry) = state();
        if frame == 0 {
            continue;
        }
        if picked.is_none_or(|at| at.elapsed() >= PICK) {
            pick(&mut watched);
            picked = Some(Instant::now());
            line.clear();
            for w in watched.iter().filter(|w| w.took > 0) {
                use std::fmt::Write;
                let _ = write!(line, " {}:{}", w.id, w.took);
            }
            writeln!(out, "C,{},{}", began.elapsed().as_micros(), line.trim_start())?;
            // What is read soon after a kill is at most this old.
            out.flush()?;
        }
        use std::fmt::Write;
        let us = began.elapsed().as_micros();
        line.clear();
        for w in watched.iter().take(MOST).take_while(|w| w.took >= LEAST) {
            sample(w.handle, &mut copy, &mut frames);
            let Some((&at, callers)) = frames.split_first() else { continue };
            if names.threads.insert(w.id, ()).is_none() {
                let name = name_of(w.handle).replace([',', '\n', '\r'], " ");
                writeln!(out, "T,{},{},{name}", w.id, locate(start_of(w.handle)))?;
            }
            let (at, callers) = (names.place(out, at)?, names.stack(out, callers)?);
            let _ = write!(line, " {}:{at}:{callers}", w.id);
        }
        writeln!(out, "S,{us},{frame},{},{}", u8::from(dry), line.trim_start())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    static ON: AtomicBool = AtomicBool::new(true);

    #[inline(never)]
    fn spins() -> u64 {
        let mut n = 1u64;
        while ON.load(Relaxed) {
            for _ in 0..1000 {
                n = std::hint::black_box(n.wrapping_mul(31).wrapping_add(7));
            }
        }
        n
    }

    /// A thread that works is sampled in its function with its callers, and
    /// one that sleeps is left out; every number named was explained before.
    #[test]
    fn a_busy_thread_is_sampled_where_it_works() {
        let path = std::env::temp_dir().join(format!("sentinel-cpu-profile-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let file = std::fs::File::create_new(&path).unwrap();
        let busy = std::thread::Builder::new().name("busy, here".into()).spawn(spins).unwrap();
        let idle = std::thread::Builder::new()
            .name("asleep".into())
            .spawn(|| while ON.load(Relaxed) { std::thread::sleep(Duration::from_millis(50)) })
            .unwrap();
        let sampler = std::thread::spawn(move || run(file, || (7, true), || ON.load(Relaxed)));
        std::thread::sleep(Duration::from_millis(3500));
        ON.store(false, Relaxed);
        for t in [idle, sampler] {
            t.join().unwrap();
        }
        busy.join().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        let (own, wanted) = {
            let (begins, _) = function(spins as *const () as u64 + 1);
            (locate(spins as *const () as usize), begins)
        };
        let module = own.split('+').next().unwrap();
        let (mut places, mut stacks) = (HashMap::new(), HashMap::new());
        let (mut thread, mut here, mut all, mut deep) = (None, 0, 0, 0);
        assert!(text.starts_with("H,1,"));
        for l in text.lines() {
            let f: Vec<&str> = l.split(',').collect();
            match f[0] {
                "F" => {
                    let begins = u32::from_str_radix(&f[3][2..], 16).unwrap();
                    places.insert(f[1], (f[2].starts_with(module), begins));
                }
                "K" => {
                    let ids: Vec<&str> = f[2].split_whitespace().collect();
                    assert!(ids.iter().all(|id| places.contains_key(id)));
                    let within = ids.iter().any(|id| places[id] == (true, wanted));
                    stacks.insert(f[1], (ids.len(), within));
                }
                "T" => {
                    assert_ne!(f[3], "asleep");
                    if f[3] == "busy  here" {
                        thread = Some(f[1]);
                    }
                }
                "S" => {
                    assert_eq!(&f[2..4], ["7", "1"]);
                    for s in f[4].split_whitespace() {
                        let s: Vec<&str> = s.split(':').collect();
                        let (at, (depth, within)) = (places[s[1]], stacks[s[2]]);
                        if Some(s[0]) == thread {
                            all += 1;
                            // (An unoptimized build calls what the loop is made of.)
                            here += usize::from(within || at == (true, wanted));
                            deep += usize::from(depth >= 3);
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(all > 200, "{all} samples");
        assert!(here * 10 > all * 9, "{here} of {all} in the function");
        assert!(deep * 10 > all * 9, "{deep} of {all} with callers");
    }

    #[test]
    fn a_waiting_thread_is_in_a_system_call() {
        let (tell, wait) = std::sync::mpsc::channel::<()>();
        let (id, own) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            // SAFETY: a plain query.
            id.send(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }).unwrap();
            wait.recv().unwrap();
        });
        let own = own.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let (mut copy, mut frames) = (vec![0u8; COPY + SLACK], Vec::with_capacity(MAX_FRAMES));
        open_threads(|id, handle| {
            if id == own {
                sample(handle, &mut copy, &mut frames);
            }
            false
        });
        tell.send(()).unwrap();
        t.join().unwrap();
        assert!(frames.len() > 3);
        assert!(function(frames[0]).1, "{}", locate(frames[0] as usize));
    }
}
