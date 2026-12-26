use super::frameheap::{align_down, align_up, bump, lcm};
use super::*;

use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualAlloc,
    VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Code of our own, readable and executable, at a fixed spot of one mapping.
fn code(pieces: &[(usize, &[u8])]) -> usize {
    let len = pieces.iter().map(|(at, c)| at + c.len()).max().unwrap();
    let page = len.max(0x1000).next_multiple_of(0x1000);
    // SAFETY: a fresh allocation of our own.
    let p = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            page,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
    };
    assert!(!p.is_null());
    // SAFETY: the fresh page, before it runs.
    let bytes = unsafe { std::slice::from_raw_parts_mut(p.cast::<u8>(), page) };
    bytes.fill(0xCC);
    for (at, c) in pieces {
        bytes[*at..*at + c.len()].copy_from_slice(c);
    }
    let mut was = 0u32;
    // SAFETY: our page, made executable like a stub page.
    unsafe {
        assert!(VirtualProtect(p, page, PAGE_EXECUTE_READ, &mut was) != 0);
        FlushInstructionCache(GetCurrentProcess(), p, page);
    }
    p as usize
}

fn decode(bytes: &[u8], ip: usize) -> Vec<Instruction> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        let mut decoder =
            Decoder::with_ip(64, &bytes[pos..], (ip + pos) as u64, DecoderOptions::NONE);
        let ins = decoder.decode();
        assert!(
            !ins.is_invalid(),
            "bad instruction at +{:#x}",
            ins.ip() as usize - ip
        );
        pos += ins.len();
        // An absolute jump carries its target in the eight bytes after it.
        if ins.mnemonic() == Mnemonic::Jmp
            && ins.op0_kind() == OpKind::Memory
            && ins.is_ip_rel_memory_operand()
        {
            pos += 8;
        }
        out.push(ins);
    }
    out
}

fn absolute_jump_target(bytes: &[u8], ins: &Instruction, start: usize, ip: usize) -> u64 {
    assert_eq!(ins.mnemonic(), Mnemonic::Jmp);
    assert_eq!(ins.op0_kind(), OpKind::Memory);
    assert!(ins.is_ip_rel_memory_operand());
    let slot = (ins.ip() as usize - ip) + ins.len();
    assert_eq!(
        (ins.ip_rel_memory_address() as usize) - start,
        slot,
        "jmp [rip+0] reads the field after it"
    );
    u64::from_le_bytes(bytes[slot..slot + 8].try_into().unwrap())
}

#[test]
fn switch_parses_all_forms() {
    assert_eq!(SpinFixes::parse(None), SpinFixes::ALL);
    assert_eq!(SpinFixes::parse(Some("")), SpinFixes::ALL);
    for text in ["1", "on", "true", "YES", " all "] {
        assert_eq!(SpinFixes::parse(Some(text)), SpinFixes::ALL, "{text}");
    }
    for text in ["0", "off", "false", "no", "NONE"] {
        assert_eq!(SpinFixes::parse(Some(text)), SpinFixes::NONE, "{text}");
    }
    assert_eq!(
        SpinFixes::parse(Some("lock")),
        SpinFixes {
            lock: true,
            jobs: false,
            frameheap: false
        }
    );
    assert_eq!(
        SpinFixes::parse(Some(" jobs , frameheap ")),
        SpinFixes {
            lock: false,
            jobs: true,
            frameheap: true
        }
    );
    assert_eq!(SpinFixes::parse(Some("bogus")), SpinFixes::NONE);
    assert_eq!(
        SpinFixes::parse(Some("lock,bogus")),
        SpinFixes {
            lock: true,
            jobs: false,
            frameheap: false
        }
    );
}

#[test]
fn the_critical_spin_stub_is_the_instructions_and_jumps_intended() {
    let base = 0x1_0000_0000usize;
    let stub = critical_spin_stub(base);
    let ip = 0x2000_0000usize;
    let ins = decode(&stub, ip);
    assert_eq!(ins.len(), 16, "stub length {}", stub.len());
    assert_eq!(ins[0].mnemonic(), Mnemonic::Test);
    assert_eq!(ins[0].op0_register(), Register::EBP);
    assert_eq!(ins[0].op1_register(), Register::EBP);
    assert_eq!(ins[1].mnemonic(), Mnemonic::Je);
    let exhausted = ins[1].near_branch_target() as usize;
    assert_eq!(ins[2].mnemonic(), Mnemonic::Mov);
    assert_eq!(ins[2].op0_register(), Register::EAX);
    assert_eq!(ins[2].immediate(1), u64::from(CRITICAL_SPIN_CAP));
    assert_eq!(ins[3].mnemonic(), Mnemonic::Cmp);
    assert_eq!(ins[4].mnemonic(), Mnemonic::Cmova);
    assert_eq!(ins[4].op0_register(), Register::EBP);
    assert_eq!(ins[5].mnemonic(), Mnemonic::Mov);
    assert_eq!(ins[5].op0_register(), Register::R14);
    assert_eq!(ins[5].immediate(1), CS_FREE);

    let spin = ins[6].ip() as usize;
    assert_eq!(ins[6].mnemonic(), Mnemonic::Mov);
    assert_eq!(ins[6].op0_register(), Register::RAX);
    assert_eq!(ins[6].op1_kind(), OpKind::Memory);
    assert_eq!(ins[6].memory_base(), Register::RSI);
    assert_eq!(ins[7].mnemonic(), Mnemonic::Cmp);
    assert_eq!(ins[7].op0_register(), Register::RAX);
    assert_eq!(ins[7].op1_register(), Register::R14);
    assert_eq!(ins[8].mnemonic(), Mnemonic::Jne);
    let pause = ins[11].ip() as usize;
    assert_eq!(ins[8].near_branch_target() as usize, pause);
    assert_eq!(ins[9].mnemonic(), Mnemonic::Cmpxchg);
    assert_eq!(ins[9].op0_kind(), OpKind::Memory);
    assert_eq!(ins[9].memory_base(), Register::RSI);
    assert_eq!(ins[9].op1_register(), Register::R15);
    assert_eq!(ins[10].mnemonic(), Mnemonic::Je);
    let acquired = ins[15].ip() as usize;
    assert_eq!(ins[10].near_branch_target() as usize, acquired);
    assert_eq!(ins[11].mnemonic(), Mnemonic::Pause);
    assert_eq!(ins[12].mnemonic(), Mnemonic::Dec);
    assert_eq!(ins[12].op0_register(), Register::EBP);
    assert_eq!(ins[13].mnemonic(), Mnemonic::Jne);
    assert_eq!(ins[13].near_branch_target() as usize, spin);
    assert_eq!(ins[14].ip() as usize, exhausted);
    assert_eq!(
        absolute_jump_target(&stub, &ins[14], ip, ip),
        (base + CRITICAL_SLOW) as u64
    );
    assert_eq!(
        absolute_jump_target(&stub, &ins[15], ip, ip),
        (base + CRITICAL_ACQUIRED) as u64
    );
    assert_eq!(ins[15].ip() as usize, acquired);
    assert_eq!(stub.len(), acquired - ip + 14, "jmp [rip+0] and its target");
}

#[test]
fn the_paused_pop_is_the_instructions_and_branches_intended() {
    let ip = 0x1000_0000usize;
    let ins = decode(&MPMC_POP_PAUSED, ip);
    let real: Vec<Instruction> = ins
        .into_iter()
        .filter(|i| i.mnemonic() != Mnemonic::Int3)
        .collect();
    assert_eq!(
        real.iter().map(Instruction::mnemonic).collect::<Vec<_>>(),
        [
            Mnemonic::Mov,
            Mnemonic::Mov,
            Mnemonic::Mov,
            Mnemonic::And,
            Mnemonic::Lea,
            Mnemonic::Mov,
            Mnemonic::Cmp,
            Mnemonic::Jne,
            Mnemonic::Mov,
            Mnemonic::Cmpxchg,
            Mnemonic::Cmp,
            Mnemonic::Jne,
            Mnemonic::Mov,
            Mnemonic::Add,
            Mnemonic::Mov,
            Mnemonic::Ret,
            Mnemonic::Js,
            Mnemonic::Pause,
            Mnemonic::Jmp,
            Mnemonic::Pause,
            Mnemonic::Jmp,
            Mnemonic::Xor,
            Mnemonic::Ret,
        ]
    );
    assert_eq!(real[0].ip() as usize - ip, 0x00);
    assert_eq!(real[1].ip() as usize - ip, 0x03);
    assert_eq!(real[15].ip() as usize - ip, 0x3b);
    assert_eq!(real[16].ip() as usize - ip, 0x3c);
    assert_eq!(real[17].ip() as usize - ip, 0x3e);
    assert_eq!(real[18].ip() as usize - ip, 0x40);
    assert_eq!(real[19].ip() as usize - ip, 0x42);
    assert_eq!(real[20].ip() as usize - ip, 0x44);
    assert_eq!(real[21].ip() as usize - ip, 0x46);
    assert_eq!(real[22].ip() as usize - ip, 0x48);
    assert_eq!(real[7].near_branch_target(), real[16].ip(), "unready");
    assert_eq!(real[11].near_branch_target(), real[19].ip(), "lost");
    assert_eq!(real[16].near_branch_target(), real[21].ip(), "empty");
    assert_eq!(real[18].near_branch_target(), real[0].ip(), "reload");
    assert_eq!(real[20].near_branch_target(), real[1].ip(), "retry");
    assert_eq!(real[0].len(), 3);
    assert_eq!(real[9].op0_kind(), OpKind::Memory);
    assert_eq!(real[9].memory_base(), Register::RCX);
    assert_eq!(real[9].op1_register(), Register::R9D);
}

const SLOW_AT: usize = 0x100;
const STUB_AT: usize = 0x200;

/// The stub over a mapping whose `base + 0x4BAB` answers 1 and `base + 0x4BDF` answers 2.
fn critical_stub() -> (usize, usize) {
    let slow: &[u8] = &[0xB8, 1, 0, 0, 0, 0xC3];
    let acquired: &[u8] = &[0xB8, 2, 0, 0, 0, 0xC3];
    let stub_len = critical_spin_stub(0).len();
    let len = STUB_AT + stub_len;
    let page = len.max(0x1000).next_multiple_of(0x1000);
    // SAFETY: a fresh allocation of our own.
    let p = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            page,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
    };
    assert!(!p.is_null());
    let addr = p as usize;
    let base = addr.wrapping_add(SLOW_AT).wrapping_sub(CRITICAL_SLOW);
    let stub = critical_spin_stub(base);
    // SAFETY: the fresh page, before it runs.
    let bytes = unsafe { std::slice::from_raw_parts_mut(p.cast::<u8>(), page) };
    bytes.fill(0xCC);
    bytes[SLOW_AT..SLOW_AT + slow.len()].copy_from_slice(slow);
    let acquired_at = SLOW_AT + CRITICAL_ACQUIRED - CRITICAL_SLOW;
    bytes[acquired_at..acquired_at + acquired.len()].copy_from_slice(acquired);
    bytes[STUB_AT..STUB_AT + stub.len()].copy_from_slice(&stub);
    let mut was = 0u32;
    // SAFETY: our page, made executable like a stub page.
    unsafe {
        assert!(VirtualProtect(p, page, PAGE_EXECUTE_READ, &mut was) != 0);
        FlushInstructionCache(GetCurrentProcess(), p, page);
    }
    (addr, addr + STUB_AT)
}

/// Runs the stub as the lock's spin phase: RSI the lock, R15 the owner word
/// wanted, EBP the count. Answers which way it left (1 slow, 2 acquired) and
/// what EBP was then.
fn spin(stub: usize, lock: &AtomicU64, want: u64, count: u32) -> (u64, u32) {
    let way: u64;
    let left: u64;
    // SAFETY: the stub touches RAX, R14, EBP and the flags, and leaves by a
    // jump to code that returns to the call; RBP is saved and put back around
    // it.
    unsafe {
        std::arch::asm!(
            "push rbp",
            "mov ebp, {count:e}",
            "call {stub}",
            "mov {left}, rbp",
            "pop rbp",
            stub = in(reg) stub,
            count = in(reg) count,
            left = out(reg) left,
            in("rsi") lock.as_ptr(),
            in("r15") want,
            out("rax") way,
            out("r14") _,
        );
    }
    (way, left as u32)
}

#[test]
fn a_free_lock_is_taken_at_once() {
    let (_addr, stub) = critical_stub();
    let lock = AtomicU64::new(CS_FREE);
    let want = (7u64 << 32) | 1;
    let (way, left) = spin(stub, &lock, want, 1000);
    assert_eq!((way, left), (2, 1000));
    assert_eq!(lock.load(Ordering::Relaxed), want);
}

#[test]
fn a_held_lock_spins_out_to_the_slow_wait_unwritten() {
    let (_addr, stub) = critical_stub();
    let held = (9u64 << 32) | 1;
    let lock = AtomicU64::new(held);
    for count in [0, 1, 1000, CRITICAL_SPIN_CAP, 100_000] {
        assert_eq!(
            spin(stub, &lock, (7 << 32) | 1, count),
            (1, 0),
            "count {count}"
        );
        assert_eq!(lock.load(Ordering::Relaxed), held);
    }
}

#[test]
fn a_contended_lock_stub_keeps_mutual_exclusion() {
    let (_addr, stub) = critical_stub();
    let lock = AtomicU64::new(CS_FREE);
    let inside = AtomicU32::new(0);
    let counter = AtomicU32::new(0);
    const THREADS: u32 = 4;
    const EACH: u32 = 2000;
    std::thread::scope(|scope| {
        for n in 0..THREADS {
            let (lock, inside, counter) = (&lock, &inside, &counter);
            scope.spawn(move || {
                let want = (u64::from(n) << 32) | 1;
                for _ in 0..EACH {
                    loop {
                        let (way, left) = spin(stub, lock, want, 1000);
                        if way == 2 {
                            assert_eq!(inside.fetch_add(1, Ordering::AcqRel), 0);
                            counter.fetch_add(1, Ordering::Relaxed);
                            inside.fetch_sub(1, Ordering::AcqRel);
                            lock.store(CS_FREE, Ordering::Release);
                            break;
                        }
                        assert_eq!((way, left), (1, 0));
                        std::hint::spin_loop();
                    }
                }
            });
        }
    });
    assert_eq!(counter.load(Ordering::Relaxed), THREADS * EACH);
    assert_eq!(lock.load(Ordering::Relaxed), CS_FREE);
}

/// A 2048-slot queue as the title lays it out: dequeue position at +4, sequences from +8,
/// items from +0x2008.
struct Queue(Box<[u64]>);

impl Queue {
    fn new() -> Self {
        let q = Self(vec![0u64; 0x2008 / 8 + 2048].into_boxed_slice());
        for i in 0..2048 {
            q.seq(i).store(i as u32, Ordering::Relaxed);
        }
        q
    }

    fn word(&self, at: usize) -> &AtomicU32 {
        // SAFETY: inside the queue, four-byte aligned.
        unsafe { AtomicU32::from_ptr((self.0.as_ptr() as *mut u8).add(at).cast()) }
    }

    fn seq(&self, i: usize) -> &AtomicU32 {
        self.word(8 + i * 4)
    }

    fn push(&self, pos: u32, item: u64) {
        let i = (pos & 0x7FF) as usize;
        // SAFETY: inside the queue; only this producer writes the slot until it is published.
        unsafe {
            (self.0.as_ptr() as *mut u8)
                .add(0x2008 + i * 8)
                .cast::<u64>()
                .write(item)
        };
        self.seq(i).store(pos + 1, Ordering::Release);
    }

    fn addr(&self) -> usize {
        self.0.as_ptr() as usize
    }
}

#[test]
fn the_paused_pop_returns_what_the_original_does() {
    let pops = code(&[(0, &MPMC_POP), (0x100, &MPMC_POP_PAUSED)]);
    // SAFETY: the pop's Win64 signature, over queues laid out as the title's.
    let [old, new] = [0, 0x100].map(|at| unsafe {
        std::mem::transmute::<usize, extern "win64" fn(usize) -> u64>(pops + at)
    });
    let (a, b) = (Queue::new(), Queue::new());
    assert_eq!((old(a.addr()), new(b.addr())), (0, 0), "empty");
    let mut pos = 0;
    for round in 0..3000u64 {
        for _ in 0..(round % 5) {
            a.push(pos, round * 31 + 1);
            b.push(pos, round * 31 + 1);
            pos += 1;
        }
        for _ in 0..(round % 3 + 1) {
            assert_eq!(old(a.addr()), new(b.addr()), "round {round}");
        }
    }
    assert_eq!(
        a.word(4).load(Ordering::Relaxed),
        b.word(4).load(Ordering::Relaxed)
    );
}

#[test]
fn concurrent_paused_pops_take_every_item_once() {
    let pops = code(&[(0, &MPMC_POP_PAUSED)]);
    let pop = pops;
    let queue = Arc::new(Queue::new());
    for pos in 0..2000 {
        queue.push(pos, u64::from(pos) + 1);
    }
    let takers: Vec<_> = (0..4)
        .map(|_| {
            let queue = queue.clone();
            std::thread::spawn(move || {
                // SAFETY: as above.
                let pop =
                    unsafe { std::mem::transmute::<usize, extern "win64" fn(usize) -> u64>(pop) };
                std::iter::from_fn(|| Some(pop(queue.addr())).filter(|&i| i != 0))
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut all: Vec<u64> = takers.into_iter().flat_map(|t| t.join().unwrap()).collect();
    all.sort_unstable();
    assert_eq!(all, (1..=2000).collect::<Vec<_>>());
}

fn lcm_exact(table: u64, caller: u64) -> u64 {
    fn gcd(a: u64, b: u64) -> u64 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    table.wrapping_mul(caller) / gcd(table, caller)
}

#[test]
fn the_lcm_is_the_titles_without_a_div() {
    let aligns = [
        1u64,
        2,
        4,
        8,
        16,
        0x20,
        0x30,
        0x40,
        0x60,
        0x80,
        0xC0,
        0x100,
        0x1000,
        3,
        5,
        7,
        12,
        1 << 40,
        1 << 57,
    ];
    for &t in &aligns {
        for &c in &aligns {
            // An LCM that wraps to zero goes to the original, which divides by it as it always did.
            assert_eq!(
                lcm(t, c),
                Some(lcm_exact(t, c)).filter(|&l| l != 0),
                "lcm({t:#x}, {c:#x})"
            );
        }
        assert_eq!(lcm(t, 0), None);
        assert_eq!(lcm(0, t), None);
    }
}

#[test]
fn alignment_matches_the_titles_leaves() {
    let up = |off: u64, delta: u64, a: u64| {
        let r9 = delta.wrapping_add(off);
        if r9.is_multiple_of(a) {
            off
        } else {
            a.wrapping_add(off)
                .wrapping_sub(1)
                .wrapping_sub(a.wrapping_add(r9).wrapping_sub(1) % a)
        }
    };
    for a in [0x10u64, 0x30, 0x60, 0x100, 7] {
        for off in (0..5000u64).step_by(37) {
            for delta in [0u64, 0x10, 0x18, 0x7FFF_0040, u64::MAX - 0x20] {
                assert_eq!(align_up(off, delta, a), up(off, delta, a));
                assert_eq!(
                    align_down(off, delta, a),
                    off.wrapping_sub(delta.wrapping_add(off) % a)
                );
                assert_eq!(delta.wrapping_add(align_up(off, delta, a)) % a, 0);
            }
        }
    }
}

#[test]
fn the_bump_places_both_ways_until_they_meet() {
    let state = AtomicU64::new(0x1000u64 << 32);
    assert_eq!(bump(&state, 0x10, false, 0, 0x10), Some(0));
    assert_eq!(bump(&state, 0x10, false, 0, 0x100), Some(0x100));
    assert_eq!(state.load(Ordering::Relaxed), (0x1000 << 32) | 0x110);
    assert_eq!(bump(&state, 0x40, true, 0, 0x10), Some(0xF80));
    assert_eq!(state.load(Ordering::Relaxed), (0xF80 << 32) | 0x110);
    assert_eq!(bump(&state, 0x2000, false, 0, 0x10), None);
    assert_eq!(bump(&state, 0x2000, true, 0, 0x10), None);
    assert_eq!(
        state.load(Ordering::Relaxed),
        (0xF80 << 32) | 0x110,
        "a refusal writes nothing"
    );

    // Signed-32-bit boundary and overflow cases must fall back without touching either half.
    let fresh = AtomicU64::new(0x1000u64 << 32);
    for size in [0x7FFF_FFFFu32, 0x8000_0000, 0xFFFF_FFF0, u32::MAX] {
        assert_eq!(
            bump(&fresh, size, false, 0, 0x10),
            None,
            "forward size {size:#x}"
        );
        assert_eq!(
            bump(&fresh, size, true, 0, 0x10),
            None,
            "reverse size {size:#x}"
        );
        assert_eq!(
            fresh.load(Ordering::Relaxed),
            0x1000u64 << 32,
            "both halves unchanged for {size:#x}"
        );
    }
    // Near i32::MAX where `placed + size` would cross into negative i32.
    let near_max = AtomicU64::new((0x7FFF_FF00u64 << 32) | 0x7FFF_FE00);
    assert_eq!(bump(&near_max, 0x200, false, 0, 0x10), None);
    assert_eq!(bump(&near_max, 0x200, true, 0, 0x10), None);
    assert_eq!(
        near_max.load(Ordering::Relaxed),
        (0x7FFF_FF00u64 << 32) | 0x7FFF_FE00
    );
}

#[test]
fn concurrent_bumps_never_overlap() {
    let state = Arc::new(AtomicU64::new(0x10_0000u64 << 32));
    let threads: Vec<_> = (0..4)
        .map(|n| {
            let state = state.clone();
            std::thread::spawn(move || {
                (0..2000)
                    .filter_map(|_| {
                        bump(&state, 0x30, n % 2 == 1, 0, 0x10).map(|at| (at, n % 2 == 1))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut all: Vec<_> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    all.sort_unstable();
    for pair in all.windows(2) {
        assert!(pair[0].0 + 0x30 <= pair[1].0, "{pair:x?} overlap");
    }
    assert_eq!(all.len(), 8000);
}
