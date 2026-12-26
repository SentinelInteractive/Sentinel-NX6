//! Title patches placed before any title thread runs, for build 1.0.2.1
//! only: the three spin fixes (default on, `SENTINEL_TITLE_SPIN_FIXES`), the
//! optional fence wait (`SENTINEL_TITLE_FENCE_WAIT=1`, default off) and the
//! optional 128 recording constant blocks (`SENTINEL_RECORDING_BLOCKS=1`,
//! default off). Constants and pure logic are in `sentinel_game`. Ported from
//! PengVIn (`crates/pengvin-game/src/spin_fixes.rs`, `fence_polls.rs`,
//! `recording_threads/blocks.rs`), GPL-3.0-or-later.
//!
//! Each site compares every expected byte before writing; on a mismatch it is
//! left alone and a warning names it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use sentinel_game::fence_poll;
use sentinel_game::recording_blocks;
use sentinel_game::spin_fixes::{self, SpinFixes, frameheap};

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
