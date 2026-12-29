//! Title patches placed before any title thread runs, for build 1.0.2.1
//! only: the three spin fixes (default on, `SENTINEL_TITLE_SPIN_FIXES`), the
//! optional fence wait (`SENTINEL_TITLE_FENCE_WAIT=1`, default off), the
//! optional 128 recording constant blocks (`SENTINEL_RECORDING_BLOCKS=1`,
//! default off) and the long recording tasks first
//! (`SENTINEL_LONG_TASKS_FIRST=1`, default off; ours, not PengVIn's), the
//! distant sun shadows without small casters (`SENTINEL_FAST_LIGHTING`, default
//! off) and the fog in fewer pixels (`SENTINEL_REDUCED_FOG=1`, default off).
//! Constants and pure logic are in `sentinel_game`. Ported from
//! PengVIn (`crates/pengvin-game/src/spin_fixes.rs`, `fence_polls.rs`,
//! `recording_threads/blocks.rs`), GPL-3.0-or-later.
//!
//! Each site compares every expected byte before writing; on a mismatch it is
//! left alone and a warning names it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use sentinel_game::fast_lighting;
use sentinel_game::fence_poll;
use sentinel_game::recording_blocks;
use sentinel_game::spin_fixes::{self, SpinFixes, frameheap};
use sentinel_game::task_order;

enum Outcome {
    Placed,
    Differs,
    Failed(String),
}

fn report(what: &str, outcome: Outcome) {
    match outcome {
        Outcome::Placed => tracing::info!("title patch: {what} placed"),
        Outcome::Differs => {
            tracing::warn!("title patch: {what} left as it is: bytes differ from 1.0.2.1")
        }
        Outcome::Failed(error) => {
            tracing::warn!("title patch: {what} left as it is: {error}")
        }
    }
}

/// # Safety
/// `base..base + size` is mapped.
unsafe fn holds(base: usize, size: usize, rva: usize, expected: &[u8]) -> bool {
    rva.checked_add(expected.len()).is_some_and(|end| end <= size)
        // SAFETY: inside the mapped image (checked first).
        && unsafe {
            std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) == expected
        }
}

/// Installs the enabled title patches in the mapped image at `base` (`size`
/// bytes). Call after `subrender::recording_threads` and before any title
/// thread runs.
pub fn install(blake3_hex: &str, base: usize, size: usize) {
    if !spin_fixes::supported(blake3_hex) {
        tracing::warn!("title patch: not build 1.0.2.1; all left as they are");
        return;
    }
    let spin_text = std::env::var("SENTINEL_TITLE_SPIN_FIXES").ok();
    let spin = SpinFixes::parse(spin_text.as_deref());
    if spin.lock {
        // SAFETY: mapped image, no title thread runs yet.
        report("critical section spin", unsafe {
            critical_lock(base, size)
        });
    }
    if spin.jobs {
        // SAFETY: mapped image, no title thread runs yet.
        report("MPMC job pop", unsafe { mpmc_pop(base, size) });
    }
    if spin.frameheap {
        // SAFETY: mapped image, no title thread runs yet.
        report("frame heap bump", unsafe { frame_heap(base, size) });
    }
    let fence_text = std::env::var("SENTINEL_TITLE_FENCE_WAIT").ok();
    if fence_poll::opted_in(fence_text.as_deref()) {
        // SAFETY: mapped image, no title thread runs yet.
        report("fence poll wait", unsafe { fence_wait(base, size) });
    }
    let blocks_text = std::env::var("SENTINEL_RECORDING_BLOCKS").ok();
    if recording_blocks::opted_in(blocks_text.as_deref()) {
        // SAFETY: mapped image, no title thread runs yet.
        report("recording constant blocks", unsafe {
            recording_blocks(base, size)
        });
    }
    let tasks_text = std::env::var("SENTINEL_LONG_TASKS_FIRST").ok();
    if sentinel_gpu::ab::long_tasks_first().is_some() || task_order::opted_in(tasks_text.as_deref())
    {
        // SAFETY: mapped image, no title thread runs yet.
        report("long recording tasks first", unsafe {
            long_tasks_first(base, size)
        });
    }
    if sentinel_gpu::fastlight::shadows_wanted() {
        // SAFETY: mapped image, no title thread runs yet.
        report("distant shadows without small casters", unsafe {
            fast_shadows(base, size)
        });
    }
    if std::env::var("SENTINEL_REDUCED_FOG").is_ok_and(|v| matches!(v.trim(), "1" | "on")) {
        // SAFETY: mapped image, no title thread runs yet.
        report("fog in fewer pixels", unsafe { reduced_fog(base, size) });
    }
}

static CASCADES_OFF: AtomicUsize = AtomicUsize::new(0);

/// In place of the builder's call of its mode test, whose frame holds the
/// record and the cascade count: those two go on as further arguments. (The
/// 8 more is the call's return address.)
#[unsafe(naked)]
unsafe extern "win64" fn before_publish(_mode: u32) -> u8 {
    core::arch::naked_asm!(
        "mov rdx, rsi",
        "lea r8, [rsp + 0xE8]",
        "jmp {}",
        sym publish
    );
}

unsafe extern "win64" fn publish(mode: u32, record: *mut u8, cascades: *const i32) -> u8 {
    static BUILT: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the function the call named, with its argument; set before the
    // call was aimed here.
    let off = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(u32) -> u8>(
            CASCADES_OFF.load(Ordering::Relaxed),
        )
    }(mode);
    // SAFETY: the builder's own record and count, which it still writes.
    unsafe {
        if off != 0 || !fast_lighting::has_outer(*cascades) {
            return off;
        }
        let at = fast_lighting::CUTOFFS.map(|offset| record.add(offset).cast::<f32>());
        let had = at.map(|cutoff| cutoff.read());
        let on = sentinel_gpu::fastlight::shadows_now();
        let given = if on { fast_lighting::scaled(had) } else { had };
        for (cutoff, value) in at.iter().zip(given) {
            cutoff.write(value);
        }
        // (A later one too: the builder must write them anew each time.)
        if matches!(BUILT.fetch_add(1, Ordering::Relaxed), 0 | 5_000 | 20_000) {
            tracing::info!(cascades = *cascades, on, ?had, ?given, "fast lighting: sun shadow cutoffs");
        }
    }
    off
}

/// # Safety
/// As [`install`].
unsafe fn fast_shadows(base: usize, size: usize) -> Outcome {
    let old = recording_blocks::call_bytes(
        fast_lighting::PUBLISH_CALL,
        fast_lighting::PUBLISH_FUNCTION,
    );
    // SAFETY: the caller's promise.
    if !unsafe { holds(base, size, fast_lighting::PUBLISH_CALL, &old) } {
        return Outcome::Differs;
    }
    CASCADES_OFF.store(base + fast_lighting::PUBLISH_FUNCTION, Ordering::Relaxed);
    // SAFETY: the compared call is whole instructions; the hook keeps the
    // callee's signature and calls it; nothing runs the title yet.
    match unsafe {
        sentinel_loader::call_site(
            base + fast_lighting::PUBLISH_CALL,
            &old,
            before_publish as *const () as usize,
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the call could not be replaced: {e}")),
    }
}

/// # Safety
/// As [`install`].
unsafe fn reduced_fog(base: usize, size: usize) -> Outcome {
    // SAFETY: the caller's promise.
    if !unsafe { holds(base, size, fast_lighting::FOG_SHARE_AT, &fast_lighting::FOG_SHARE) } {
        return Outcome::Differs;
    }
    // SAFETY: whole instructions, compared above; nothing runs the title yet.
    match unsafe {
        sentinel_loader::patch(
            base + fast_lighting::FOG_SHARE_AT,
            &fast_lighting::FOG_SHARE,
            &fast_lighting::fog_quarter(),
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the system would not make it writable: {e}")),
    }
}

/// # Safety
/// As [`install`].
unsafe fn critical_lock(base: usize, size: usize) -> Outcome {
    // SAFETY: the caller's promise.
    let ours = unsafe {
        holds(
            base,
            size,
            spin_fixes::CRITICAL_SPIN_AT,
            &spin_fixes::CRITICAL_SPIN,
        ) && holds(
            base,
            size,
            spin_fixes::CRITICAL_SLOW,
            &spin_fixes::CRITICAL_SLOW_HEAD,
        ) && holds(
            base,
            size,
            spin_fixes::CRITICAL_ACQUIRED,
            &spin_fixes::CRITICAL_ACQUIRED_CODE,
        )
    };
    if !ours {
        return Outcome::Differs;
    }
    let stub = spin_fixes::critical_spin_stub(base);
    // SAFETY: whole instructions no outside branch lands in (the loop's own
    // `jne` is in them); the stub keeps every register the slow phase and the
    // count store read and leaves through absolute jumps to both; nothing
    // runs the title yet. The stub has no unwind data, like a detour's copy.
    match unsafe {
        sentinel_loader::jump_stub(
            base + spin_fixes::CRITICAL_SPIN_AT,
            &spin_fixes::CRITICAL_SPIN,
            &stub,
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the stub could not be placed: {e}")),
    }
}

/// # Safety
/// As [`install`].
unsafe fn mpmc_pop(base: usize, size: usize) -> Outcome {
    // SAFETY: the caller's promise.
    if !unsafe { holds(base, size, spin_fixes::MPMC_POP_AT, &spin_fixes::MPMC_POP) } {
        return Outcome::Differs;
    }
    // SAFETY: the whole leaf and its padding, compared above; only its entry
    // is a branch target.
    match unsafe {
        sentinel_loader::patch(
            base + spin_fixes::MPMC_POP_AT,
            &spin_fixes::MPMC_POP,
            &spin_fixes::MPMC_POP_PAUSED,
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the system would not make it writable: {e}")),
    }
}

static FRAMEHEAP_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The tables `FRAMEHEAP_LEAS` names, absolute: alignments, bias, base,
/// buffers, states.
static FRAMEHEAP_TABLES: [AtomicUsize; 5] = [const { AtomicUsize::new(0) }; 5];

type Alloc = extern "win64" fn(u64, u64, u64, u64, u64) -> u64;

#[cold]
#[inline(never)]
fn frameheap_original(size: u64, reverse: u64, class: u64, align: u64, heap: u64) -> u64 {
    // SAFETY: `detour` published the relocated entry before the hook could be reached.
    let original =
        unsafe { std::mem::transmute::<usize, Alloc>(FRAMEHEAP_ORIGINAL.load(Ordering::Acquire)) };
    original(size, reverse, class, align, heap)
}

extern "win64" fn frameheap_alloc(
    size: u64,
    reverse: u64,
    class: u64,
    align: u64,
    heap: u64,
) -> u64 {
    let table = |i: usize| FRAMEHEAP_TABLES[i].load(Ordering::Relaxed);
    let (aligns, bias, bases, buffers, states) = (table(0), table(1), table(2), table(3), table(4));
    // SAFETY: the title's alignment table, indexed by the class it passes.
    let table = unsafe { *((aligns + (class as u32 as usize) * 8) as *const u64) };
    let Some(lcm) = frameheap::lcm(table, align) else {
        return frameheap_original(size, reverse, class, align, heap);
    };
    let heap_at = heap as u32 as usize;
    // SAFETY: the title's per-heap arrays, indexed by the heap it passes, as its body reads them.
    let (delta, heap_base, state) = unsafe {
        let bias = u64::from(*((bias + heap_at * 4) as *const u32));
        let heap_base = *((bases + heap_at * 8) as *const u64);
        let buffer = *((buffers + heap_at * spin_fixes::FRAMEHEAP_BUFFER_STRIDE) as *const u64);
        let state = std::sync::atomic::AtomicU64::from_ptr((states + heap_at * 8) as *mut u64);
        (
            bias.wrapping_add(heap_base).wrapping_sub(buffer),
            heap_base,
            state,
        )
    };
    let Some(size32) = u32::try_from(size).ok().filter(|&s| s <= i32::MAX as u32) else {
        return frameheap_original(size, reverse, class, align, heap);
    };
    let reverse_end = reverse as u8 != 0;
    match frameheap::bump(state, size32, reverse_end, delta, lcm) {
        Some(offset) => u64::from(offset).wrapping_add(heap_base),
        None => frameheap_original(size, reverse, class, align, heap),
    }
}

/// # Safety
/// As [`install`].
unsafe fn frame_heap(base: usize, size: usize) -> Outcome {
    // SAFETY: the caller's promise.
    let ours = unsafe {
        holds(
            base,
            size,
            spin_fixes::FRAMEHEAP_AT,
            &spin_fixes::FRAMEHEAP_ENTRY,
        ) && spin_fixes::FRAMEHEAP_LEAS
            .iter()
            .all(|(at, lea, _)| holds(base, size, *at, lea))
    };
    if !ours
        || spin_fixes::FRAMEHEAP_LEAS
            .iter()
            .any(|&(at, lea, to)| spin_fixes::lea_target(at, &lea) != to)
    {
        return Outcome::Differs;
    }
    for (table, &(_, _, rva)) in FRAMEHEAP_TABLES.iter().zip(&spin_fixes::FRAMEHEAP_LEAS) {
        table.store(base + rva, Ordering::Relaxed);
    }
    // SAFETY: the compared prologue, whole instructions without RIP-relative
    // operands; `frameheap_alloc` has the allocator's five-argument signature;
    // nothing runs the title yet.
    match unsafe {
        sentinel_loader::detour(
            base + spin_fixes::FRAMEHEAP_AT,
            &spin_fixes::FRAMEHEAP_ENTRY,
            &[],
            frameheap_alloc as *const () as usize,
            &FRAMEHEAP_ORIGINAL,
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the detour could not be placed: {e}")),
    }
}

/// Whether the image's fence poll loop is the retail one, counting the
/// console wait instructions and PengVIn's mapped stand-ins as the same.
fn recognized_poll(base: usize, size: usize) -> bool {
    if fence_poll::POLL + fence_poll::POLL_LEN > size {
        return false;
    }
    // SAFETY: inside the mapped image (checked first).
    let mut found = unsafe {
        std::slice::from_raw_parts((base + fence_poll::POLL) as *const u8, fence_poll::POLL_LEN)
    }
    .to_vec();
    for (at, console, stand_in) in fence_poll::CONSOLE_STAND_INS {
        let spot = &mut found[at - fence_poll::POLL..at - fence_poll::POLL + stand_in.len()];
        if *spot == stand_in {
            spot.copy_from_slice(&console);
        }
    }
    blake3::hash(&found).to_hex().as_str() == fence_poll::POLL_BLAKE3
}

/// # Safety
/// As [`install`].
unsafe fn fence_wait(base: usize, size: usize) -> Outcome {
    if !recognized_poll(base, size) {
        return Outcome::Differs;
    }
    // SAFETY: the caller's promise.
    let ours = unsafe {
        holds(base, size, fence_poll::REACHED_AT, &fence_poll::REACHED)
            && holds(base, size, fence_poll::SLEEP_0_AT, &fence_poll::SLEEP_0)
            && holds(base, size, fence_poll::YIELD_AT, &fence_poll::YIELD)
    };
    if !ours {
        return Outcome::Differs;
    }
    let stub = fence_poll::stub(base, sentinel_gpu::fence::title_fence_wait);
    // SAFETY: the compared `call Sleep(0)` is whole instructions that only
    // this loop's fall-through enters; the stub keeps every register the poll
    // loop needs (it touches RAX, RCX, RDX and flags) and returns or tail-jumps
    // to the title's Sleep(0); nothing runs the title yet.
    match unsafe {
        sentinel_loader::call_stub(base + fence_poll::YIELD_AT, &fence_poll::YIELD, &stub)
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the stub could not be placed: {e}")),
    }
}

static BLOCKS_BASE: OnceLock<usize> = OnceLock::new();

extern "win64" fn share_blocks(blocks: u32, workers: u32) {
    let Some(&base) = BLOCKS_BASE.get() else {
        return;
    };
    // SAFETY: the title's `share` at its known address, called with its
    // signature.
    let share = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(u32, u32)>(base + recording_blocks::SHARE)
    };
    share(
        blocks.saturating_sub(recording_blocks::MORE_BLOCKS),
        workers,
    );
    // SAFETY: the title's spare count word in its image.
    unsafe { &*((base + recording_blocks::SPARE) as *const AtomicU32) }
        .fetch_add(recording_blocks::MORE_BLOCKS, Ordering::Relaxed);
}

/// # Safety
/// As [`install`].
unsafe fn recording_blocks(base: usize, size: usize) -> Outcome {
    // SAFETY: the caller's promise.
    let ours = unsafe {
        holds(
            base,
            size,
            recording_blocks::BLOCKS_READ,
            &recording_blocks::BLOCKS_READER,
        ) && holds(
            base,
            size,
            recording_blocks::SHARE_CALL,
            &recording_blocks::call_bytes(recording_blocks::SHARE_CALL, recording_blocks::SHARE),
        )
    };
    if !ours || recording_blocks::BLOCKS + 4 > size {
        return Outcome::Differs;
    }
    // SAFETY: inside the mapped image (checked above).
    let blocks = unsafe { &*((base + recording_blocks::BLOCKS) as *const AtomicU32) };
    if blocks.load(Ordering::Relaxed) != 0 {
        return Outcome::Differs;
    }
    if BLOCKS_BASE.set(base).is_err() {
        return Outcome::Differs;
    }
    blocks.store(
        recording_blocks::BUILT_BLOCKS + recording_blocks::MORE_BLOCKS,
        Ordering::Relaxed,
    );
    let old = recording_blocks::call_bytes(recording_blocks::SHARE_CALL, recording_blocks::SHARE);
    // SAFETY: the compared call is whole instructions; the hook has the
    // callee's signature; nothing runs the title yet.
    match unsafe {
        sentinel_loader::call_site(
            base + recording_blocks::SHARE_CALL,
            &old,
            share_blocks as *const () as usize,
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => {
            blocks.store(0, Ordering::Relaxed);
            Outcome::Failed(format!("the share call could not be replaced: {e}"))
        }
    }
}

static TASKS_BASE: OnceLock<usize> = OnceLock::new();

/// What became of the two long tasks since the last report, in the turns in
/// which they keep their places and in those in which they go ahead.
static TASKS: [[LongTask; 2]; 2] = [const { [const { LongTask::NEW }; 2] }; 2];
/// The turn and the time each was queued last (`microseconds << 1 | turn`).
static TASK_QUEUED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

struct LongTask {
    runs: AtomicU64,
    ahead: AtomicU64,
    /// The phase it stood behind last (its entry in the image).
    behind: AtomicU64,
    waited_us: AtomicU64,
    ran_us: AtomicU64,
    /// Cycles its thread ran for it, and the clock's in that time.
    ran_cycles: AtomicU64,
    clock_cycles: AtomicU64,
}

impl LongTask {
    const NEW: Self = Self {
        runs: AtomicU64::new(0),
        ahead: AtomicU64::new(0),
        behind: AtomicU64::new(0),
        waited_us: AtomicU64::new(0),
        ran_us: AtomicU64::new(0),
        ran_cycles: AtomicU64::new(0),
        clock_cycles: AtomicU64::new(0),
    };

    /// The means since the last call, as a report's words.
    fn take(&self) -> String {
        let taken = |v: &AtomicU64| v.swap(0, Ordering::Relaxed);
        let runs = taken(&self.runs);
        let (ran, clock) = (taken(&self.ran_cycles), taken(&self.clock_cycles));
        let mean = |sum: u64, by: f64| sum as f64 / by / runs.max(1) as f64;
        format!(
            "runs={runs} ahead={:.1} behind=+{:#x} waited_ms={:.2} ran_ms={:.2} on_cpu={:.1}%",
            mean(taken(&self.ahead), 1.0),
            taken(&self.behind),
            mean(taken(&self.waited_us), 1000.0),
            mean(taken(&self.ran_us), 1000.0),
            ran as f64 * 100.0 / clock.max(1) as f64,
        )
    }
}

fn tasks_clock_us() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros() as u64
}

/// The cycles this thread has run, and the processor's clock: Windows
/// counts the first in the second's cycles, so that their ratio over a
/// stretch is the part of it the thread was not waiting (for the title's
/// constant blocks, a lock, a processor).
fn thread_cycles() -> (u64, u64) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: isize, cycles: *mut u64) -> i32;
    }
    let mut ran = 0;
    // SAFETY: -2 is the calling thread's own handle; the count is ours.
    unsafe {
        QueryThreadCycleTime(-2, &mut ran);
        (ran, std::arch::x86_64::_rdtsc())
    }
}

/// The entry in the image of the phase `task` runs.
///
/// # Safety
/// `task` is a task of the title's that is queued or was just taken: it
/// names a phase, whose function is its second word (`task_order::RUN`).
unsafe fn task_phase(base: usize, task: usize) -> usize {
    // SAFETY: the caller's promise.
    unsafe {
        let phase = (task as *const usize).read();
        ((phase + task_order::PHASE_FUNCTION) as *const usize)
            .read()
            .wrapping_sub(base)
    }
}

/// In place of the call that runs a task a recording thread took: the call,
/// timed if the task is a long one.
extern "win64" fn task_run(task: usize, context: usize, async_context: usize) {
    let Some(&base) = TASKS_BASE.get() else {
        // (Never: set before the call is aimed here.)
        std::process::abort();
    };
    // SAFETY: the function the call named, with its signature.
    let run = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize, usize, usize)>(
            base + task_order::RUN_TASK_FUNCTION,
        )
    };
    // SAFETY: the task the title is about to run.
    let phase = unsafe { task_phase(base, task) };
    let Some(which) = task_order::LONG.iter().position(|&rva| rva == phase) else {
        return run(task, context, async_context);
    };
    let (begun, before) = (tasks_clock_us(), thread_cycles());
    run(task, context, async_context);
    let (ended, after) = (tasks_clock_us(), thread_cycles());
    let queued = TASK_QUEUED[which].load(Ordering::Relaxed);
    let sums = &TASKS[(queued & 1) as usize][which];
    sums.waited_us
        .fetch_add(begun.saturating_sub(queued >> 1), Ordering::Relaxed);
    sums.ran_us.fetch_add(ended - begun, Ordering::Relaxed);
    sums.ran_cycles
        .fetch_add(after.0.saturating_sub(before.0), Ordering::Relaxed);
    sums.clock_cycles
        .fetch_add(after.1.saturating_sub(before.1), Ordering::Relaxed);
    sums.runs.fetch_add(1, Ordering::Relaxed);
    static RUNS: AtomicU64 = AtomicU64::new(0);
    if which == 0 && RUNS.fetch_add(1, Ordering::Relaxed) % 600 == 599 {
        for (turn, [first, second]) in ["off", "on"].iter().zip(&TASKS) {
            tracing::info!(
                "long tasks {turn}: +{:#x} {}; +{:#x} {}",
                task_order::LONG[0],
                first.take(),
                task_order::LONG[1],
                second.take()
            );
        }
    }
}

/// In place of the unlock of the title's ring of recording tasks where a
/// task was just queued: the move of a long one, then the unlock.
extern "win64" fn task_queued(lock: usize) {
    let Some(&base) = TASKS_BASE.get() else {
        // (Never: set before the call is aimed here.)
        std::process::abort();
    };
    let on = sentinel_gpu::ab::long_tasks_first().unwrap_or(true);
    // SAFETY: the title's ring and its two words, which it reads and writes
    // only in this lock, held by this thread until the unlock below; a task
    // in the ring lives until its batch has been waited for.
    unsafe {
        let ring = &mut *((base + task_order::RING) as *mut [usize; task_order::RING_LEN]);
        let tail = ((base + task_order::TAIL) as *const u32).read() as usize;
        let count = ((base + task_order::COUNT) as *const u32).read() as usize;
        let queued = ring
            .get(tail)
            .filter(|&&task| task != 0)
            .map(|&task| task_phase(base, task));
        if let Some(which) = task_order::LONG
            .iter()
            .position(|&rva| Some(rva) == queued)
        {
            // (Before the unlock: a thread may take it right after.)
            TASK_QUEUED[which].store(tasks_clock_us() << 1 | u64::from(on), Ordering::Relaxed);
            if on
                && let Some(moved) = task_order::advance(ring, tail, count, |task| {
                    task_order::kind(task_phase(base, task))
                })
            {
                let sums = &TASKS[1][which];
                sums.ahead.fetch_add(moved.ahead as u64, Ordering::Relaxed);
                if moved.behind != 0 {
                    let phase = task_phase(base, moved.behind);
                    sums.behind.store(phase as u64, Ordering::Relaxed);
                }
            }
        }
    }
    // SAFETY: the function the call named, with its argument.
    let unlock = unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize)>(base + task_order::UNLOCK)
    };
    unlock(lock);
}

/// # Safety
/// As [`install`].
unsafe fn long_tasks_first(base: usize, size: usize) -> Outcome {
    // SAFETY: the caller's promise.
    let ours = unsafe {
        holds(base, size, task_order::QUEUE_AT, &task_order::QUEUE)
            && holds(base, size, task_order::TAKE_AT, &task_order::TAKE)
            && holds(base, size, task_order::RUN_AT, &task_order::RUN)
            && holds(base, size, task_order::RUN_TASK_AT, &task_order::RUN_TASK)
    };
    if !ours || task_order::COUNT + 4 > size || TASKS_BASE.set(base).is_err() {
        return Outcome::Differs;
    }
    let old = recording_blocks::call_bytes(task_order::RUN_TASK_CALL, task_order::RUN_TASK_FUNCTION);
    // SAFETY: the compared call is whole instructions; the hook has the
    // callee's signature and the title uses no result; nothing runs the
    // title yet. Alone it only times.
    if let Err(e) = unsafe {
        sentinel_loader::call_site(
            base + task_order::RUN_TASK_CALL,
            &old,
            task_run as *const () as usize,
        )
    } {
        return Outcome::Failed(format!("the call that runs a task could not be replaced: {e}"));
    }
    let old = recording_blocks::call_bytes(task_order::UNLOCK_CALL, task_order::UNLOCK);
    // SAFETY: the compared call is whole instructions; the hook has the
    // callee's signature, and the title's code after the call reads no
    // volatile register before it sets it; nothing runs the title yet.
    match unsafe {
        sentinel_loader::call_site(
            base + task_order::UNLOCK_CALL,
            &old,
            task_queued as *const () as usize,
        )
    } {
        Ok(()) => Outcome::Placed,
        Err(e) => Outcome::Failed(format!("the unlock call could not be replaced: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part of `work`'s time this thread ran.
    fn on_cpu(work: impl FnOnce()) -> f64 {
        let before = thread_cycles();
        work();
        let after = thread_cycles();
        (after.0 - before.0) as f64 / (after.1 - before.1) as f64
    }

    #[test]
    fn a_wait_is_told_from_work() {
        let slept = on_cpu(|| std::thread::sleep(std::time::Duration::from_millis(30)));
        assert!(slept < 0.2, "{slept}");
        // (The best of a few: another process may take the processor.)
        let worked = (0..20)
            .map(|_| {
                on_cpu(|| {
                    let start = std::time::Instant::now();
                    while start.elapsed().as_millis() < 5 {
                        std::hint::spin_loop();
                    }
                })
            })
            .fold(0.0, f64::max);
        assert!((0.8..1.1).contains(&worked), "{worked}");
    }

    #[test]
    fn a_report_gives_means_and_starts_anew() {
        let task = LongTask::NEW;
        for (sum, by) in [
            (&task.runs, 4),
            (&task.ahead, 60),
            (&task.behind, 0xC4_CE50),
            (&task.waited_us, 10_000),
            (&task.ran_us, 48_000),
            (&task.ran_cycles, 90),
            (&task.clock_cycles, 100),
        ] {
            sum.store(by, Ordering::Relaxed);
        }
        assert_eq!(
            task.take(),
            "runs=4 ahead=15.0 behind=+0xc4ce50 waited_ms=2.50 ran_ms=12.00 on_cpu=90.0%"
        );
        assert_eq!(
            task.take(),
            "runs=0 ahead=0.0 behind=+0x0 waited_ms=0.00 ran_ms=0.00 on_cpu=0.0%"
        );
    }
}
