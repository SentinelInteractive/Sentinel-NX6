//! The title's fence poll loop (`1.0.2.1`): its `Sleep(0)` yield replaced by a
//! stub that calls the runtime's bounded wait `(address, target) -> bool` when
//! the poll is for a fence value (the title's own `REACHED` test is its
//! callback), and otherwise falls through to the title's `Sleep(0)`.
//! Ported from PengVIn (`crates/pengvin-game/src/fence_polls.rs`),
//! GPL-3.0-or-later. Installed only when `SENTINEL_TITLE_FENCE_WAIT=1`.

/// The poll loop function, its length and the BLAKE3 of its bytes in the
/// retail image (the console's `monitorx`/`mwaitx` bytes, which our loader
/// leaves as they are and emulates on fault).
pub const POLL: usize = 0x4FB0AD0;
pub const POLL_LEN: usize = 0x161;
pub const POLL_BLAKE3: &str = "c485c725dad27f105203124e85fa25ec9a3ab85031718859db1fa8090179ad72";
/// The console wait instructions in the poll loop, and what PengVIn's mapped
/// image had in their place. Our image keeps the console bytes, but accept
/// either when recognizing the loop.
pub const CONSOLE_STAND_INS: [(usize, [u8; 3], [u8; 3]); 2] = [
    (0x4FB0BD7, [0x0F, 0x01, 0xFA], [0x0F, 0x1F, 0x00]),
    (0x4FB0C00, [0x0F, 0x01, 0xFB], [0xF3, 0x90, 0x90]),
];

/// The title's test of a fence value: `sub rcx, rdx; bt rcx, 0x37; setae al; ret`.
pub const REACHED_AT: usize = 0x10A330;
pub const REACHED: [u8; 12] = [
    0x48, 0x29, 0xD1, 0x48, 0x0F, 0xBA, 0xE1, 0x37, 0x0F, 0x93, 0xC0, 0xC3,
];
/// The title's `Sleep(0)`: `xor ecx, ecx; jmp [rip+0x17e2cff]`.
pub const SLEEP_0_AT: usize = 0x4FB0E90;
pub const SLEEP_0: [u8; 9] = [0x31, 0xC9, 0x48, 0xFF, 0x25, 0xFF, 0x2C, 0x7E, 0x01];
/// The fence poll's call of `Sleep(0)`.
pub const YIELD_AT: usize = 0x4FB0C22;
pub const YIELD: [u8; 5] = [0xE8, 0x69, 0x02, 0x00, 0x00];

fn mov_rax(value: usize) -> [u8; 10] {
    let mut out = [0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0];
    out[2..].copy_from_slice(&(value as u64).to_le_bytes());
    out
}

/// The stub that replaces the call at [`YIELD_AT`]: at the call, RDI is the
/// fence address, RSI the value wanted, R12 the comparison test (`REACHED`)
/// and R14 the waiter pointer (`0` when the poll waits itself).
///
/// ```text
/// test r14, r14; jnz sleep
/// mov rax, REACHED; cmp r12, rax; jne sleep
/// sub rsp, 28h; mov rcx, rdi; mov rdx, rsi
/// mov rax, wait; call rax; add rsp, 28h
/// test al, al; jz +1; ret          ; wait reached it: back to the poll
/// sleep: mov rax, SLEEP_0; jmp rax ; the title's own Sleep(0)
/// ```
pub fn stub(base: usize, wait: extern "win64" fn(u64, u64) -> bool) -> Vec<u8> {
    let mut waited = vec![0x48, 0x83, 0xEC, 0x28, 0x48, 0x89, 0xF9, 0x48, 0x89, 0xF2];
    waited.extend(mov_rax(wait as usize));
    waited.extend([
        0xFF, 0xD0, 0x48, 0x83, 0xC4, 0x28, 0x84, 0xC0, 0x74, 0x01, 0xC3,
    ]);
    let mut compared = mov_rax(base + REACHED_AT).to_vec();
    compared.extend([0x49, 0x39, 0xC4, 0x75, waited.len() as u8]); // cmp r12, rax; jne sleep
    let skipped = (compared.len() + waited.len()) as u8;
    let mut code = vec![0x4D, 0x85, 0xF6, 0x75, skipped]; // test r14, r14; jnz sleep
    code.extend(compared);
    code.extend(waited);
    code.extend(mov_rax(base + SLEEP_0_AT));
    code.extend([0xFF, 0xE0]); // jmp rax
    code
}

/// Whether `SENTINEL_TITLE_FENCE_WAIT` is `1` (default off).
pub fn opted_in(text: Option<&str>) -> bool {
    text.is_some_and(|t| t.trim() == "1")
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, VirtualAlloc,
        VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    extern "win64" fn never_wait(_: u64, _: u64) -> bool {
        unreachable!()
    }

    fn decode(bytes: &[u8], ip: usize) -> Vec<Instruction> {
        let mut decoder = Decoder::new(64, bytes, DecoderOptions::NONE);
        decoder.set_ip(ip as u64);
        let mut out = Vec::new();
        while decoder.can_decode() {
            let ins = decoder.decode();
            assert!(
                !ins.is_invalid(),
                "bad instruction at +{:#x}",
                ins.ip() as usize - ip
            );
            out.push(ins);
        }
        out
    }

    #[test]
    fn the_switch_needs_a_one() {
        assert!(!opted_in(None));
        assert!(!opted_in(Some("0")));
        assert!(!opted_in(Some("true")));
        assert!(opted_in(Some("1")));
        assert!(opted_in(Some(" 1 ")));
    }

    #[test]
    fn the_fence_wait_stub_is_the_instructions_and_jumps_intended() {
        let base = 0x1_0000_0000usize;
        let code = stub(base, never_wait);
        assert_eq!(code.len(), 63, "fits a long stub");
        let ip = 0x2000_0000usize;
        let ins = decode(&code, ip);
        assert_eq!(
            ins.iter().map(Instruction::mnemonic).collect::<Vec<_>>(),
            [
                Mnemonic::Test,
                Mnemonic::Jne,
                Mnemonic::Mov,
                Mnemonic::Cmp,
                Mnemonic::Jne,
                Mnemonic::Sub,
                Mnemonic::Mov,
                Mnemonic::Mov,
                Mnemonic::Mov,
                Mnemonic::Call,
                Mnemonic::Add,
                Mnemonic::Test,
                Mnemonic::Je,
                Mnemonic::Ret,
                Mnemonic::Mov,
                Mnemonic::Jmp,
            ]
        );
        assert_eq!(ins[0].op0_register(), Register::R14);
        assert_eq!(ins[0].op1_register(), Register::R14);
        let sleep = ins[14].ip();
        assert_eq!(ins[1].near_branch_target(), sleep);
        assert_eq!(ins[2].op0_register(), Register::RAX);
        assert_eq!(ins[2].immediate(1), (base + REACHED_AT) as u64);
        assert_eq!(ins[3].op0_register(), Register::R12);
        assert_eq!(ins[3].op1_register(), Register::RAX);
        assert_eq!(ins[4].near_branch_target(), sleep);
        assert_eq!(ins[5].op0_register(), Register::RSP);
        assert_eq!(ins[5].immediate(1), 0x28);
        assert_eq!(ins[6].op0_register(), Register::RCX);
        assert_eq!(ins[6].op1_register(), Register::RDI);
        assert_eq!(ins[7].op0_register(), Register::RDX);
        assert_eq!(ins[7].op1_register(), Register::RSI);
        assert_eq!(ins[8].op0_register(), Register::RAX);
        assert_eq!(ins[8].immediate(1), never_wait as *const () as usize as u64);
        assert_eq!(ins[9].mnemonic(), Mnemonic::Call);
        assert_eq!(ins[9].op0_register(), Register::RAX);
        assert_eq!(ins[10].op0_register(), Register::RSP);
        assert_eq!(ins[10].immediate(1), 0x28);
        assert_eq!(ins[11].op0_register(), Register::AL);
        assert_eq!(ins[11].op1_register(), Register::AL);
        assert_eq!(ins[12].near_branch_target(), sleep);
        assert_eq!(ins[13].mnemonic(), Mnemonic::Ret);
        assert_eq!(ins[14].op0_register(), Register::RAX);
        assert_eq!(ins[14].immediate(1), (base + SLEEP_0_AT) as u64);
        assert_eq!(ins[15].op0_kind(), OpKind::Register);
        assert_eq!(ins[15].op0_register(), Register::RAX);
        assert_eq!(ins[15].ip() as usize + ins[15].len() - ip, code.len());
    }

    static WAIT_ARGS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    static WAIT_CALLS: AtomicU64 = AtomicU64::new(0);
    static WAIT_RESULT: AtomicBool = AtomicBool::new(false);

    extern "win64" fn test_wait(address: u64, target: u64) -> bool {
        WAIT_ARGS[0].store(address, Ordering::Relaxed);
        WAIT_ARGS[1].store(target, Ordering::Relaxed);
        WAIT_CALLS.fetch_add(1, Ordering::Relaxed);
        WAIT_RESULT.load(Ordering::Relaxed)
    }

    fn run(stub: usize, address: u64, target: u64, reach: u64, waiter: u64) -> u64 {
        let ret: u64;
        // SAFETY: `stub` is our code page; it touches only volatile registers
        // and preserves rdi, rsi, r12 and r14 as the title expects.
        unsafe {
            std::arch::asm!(
                "call {stub}",
                stub = in(reg) stub,
                in("rdi") address,
                in("rsi") target,
                in("r12") reach,
                in("r14") waiter,
                out("rax") ret,
                clobber_abi("win64"),
            );
        }
        ret
    }

    #[test]
    fn the_fence_wait_stub_calls_the_wait_and_falls_back_to_sleep_zero() {
        const STUB_AT: usize = 0x100;
        const SLEEP_AT: usize = 0x200;
        // Fake Sleep(0) at base + SLEEP_0_AT returns 0x1234.
        let sleep: &[u8] = &[0xB8, 0x34, 0x12, 0x00, 0x00, 0xC3];
        let size = 0x1000;
        // SAFETY: a fresh page of our own.
        let p = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        };
        assert!(!p.is_null());
        let page_addr = p as usize;
        let real_base = page_addr.wrapping_add(SLEEP_AT).wrapping_sub(SLEEP_0_AT);
        let real_stub = stub(real_base, test_wait);
        // SAFETY: the fresh page, before it runs.
        let bytes = unsafe { std::slice::from_raw_parts_mut(p.cast::<u8>(), size) };
        bytes.fill(0xCC);
        bytes[STUB_AT..STUB_AT + real_stub.len()].copy_from_slice(&real_stub);
        bytes[SLEEP_AT..SLEEP_AT + sleep.len()].copy_from_slice(sleep);
        let mut was = 0u32;
        // SAFETY: our page, made executable like a stub page.
        unsafe {
            assert!(VirtualProtect(p, size, PAGE_EXECUTE_READ, &mut was) != 0);
            FlushInstructionCache(GetCurrentProcess(), p, size);
        }
        let stub_at = page_addr + STUB_AT;
        let reach = (real_base.wrapping_add(REACHED_AT)) as u64;

        WAIT_RESULT.store(true, Ordering::Relaxed);
        WAIT_CALLS.store(0, Ordering::Relaxed);
        let ret = run(stub_at, 0x1234_5678, 0x99, reach, 0);
        assert_eq!(WAIT_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(WAIT_ARGS[0].load(Ordering::Relaxed), 0x1234_5678);
        assert_eq!(WAIT_ARGS[1].load(Ordering::Relaxed), 0x99);
        assert_eq!(ret & 0xFF, 1, "wait true returns to the poll");

        WAIT_RESULT.store(false, Ordering::Relaxed);
        WAIT_CALLS.store(0, Ordering::Relaxed);
        let ret = run(stub_at, 0x1234_5678, 0x99, reach, 0);
        assert_eq!(WAIT_CALLS.load(Ordering::Relaxed), 1);
        assert_eq!(ret, 0x1234, "wait false falls through to Sleep(0)");

        // A waiter pointer or another comparison test skips the wait.
        for (reach, waiter) in [(reach, 1), (reach.wrapping_add(1), 0)] {
            WAIT_CALLS.store(0, Ordering::Relaxed);
            let ret = run(stub_at, 0x1234_5678, 0x99, reach, waiter);
            assert_eq!(WAIT_CALLS.load(Ordering::Relaxed), 0);
            assert_eq!(ret, 0x1234);
        }
    }
}
