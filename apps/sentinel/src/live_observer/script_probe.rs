use sentinel_title_tick::native_observer::{ObserverGate, script_probe};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static LIVE_PED: AtomicBool = AtomicBool::new(false);

// Replace only the eight-byte LEA preceding VZEROUPPER. The three-byte native
// call, its return address, the VM's bookkeeping and the main observer stay intact.
const LEA: [u8; 8] = [0x48, 0x8d, 0x8c, 0x24, 0xa8, 0, 0, 0];

core::arch::global_asm!(r#"
    .globl sentinel_before_dispatch
    .seh_proc sentinel_before_dispatch
sentinel_before_dispatch:
    lea rsp, [rsp - 200]
    .seh_stackalloc 200
    .seh_endprologue
    mov [rsp+32], rax
    mov [rsp+40], rdx
    mov [rsp+48], r8
    mov [rsp+56], r9
    mov [rsp+64], r10
    mov [rsp+72], r11
    pushfq
    pop rax
    mov [rsp+80], rax
    stmxcsr [rsp+88]
    movdqu [rsp+96], xmm0
    movdqu [rsp+112], xmm1
    movdqu [rsp+128], xmm2
    movdqu [rsp+144], xmm3
    movdqu [rsp+160], xmm4
    movdqu [rsp+176], xmm5
    vzeroupper
    mov rcx, rbp
    mov r8, r15
    mov r9, [rsp+200]
    call {record}
    ldmxcsr [rsp+88]
    movdqu xmm0, [rsp+96]
    movdqu xmm1, [rsp+112]
    movdqu xmm2, [rsp+128]
    movdqu xmm3, [rsp+144]
    movdqu xmm4, [rsp+160]
    movdqu xmm5, [rsp+176]
    mov rdx, [rsp+40]
    mov r8, [rsp+48]
    mov r9, [rsp+56]
    mov r10, [rsp+64]
    mov r11, [rsp+72]
    push qword ptr [rsp+80]
    popfq
    mov rax, [rsp+32]
    lea rsp, [rsp + 200]
    lea rcx, [rsp + 0xb0]
    ret
    .seh_endproc
"#, record = sym record);

unsafe extern "system" { fn sentinel_before_dispatch(); }

extern "system" fn record(receiver: usize, payload: usize, target: usize, return_pc: usize) {
    let frame = sentinel_gpu::frame::current();
    if LIVE_PED.load(Ordering::Acquire) {
        // SAFETY: only the pinned pre-call relay enters here, before the VM's own call.
        unsafe { script_probe::service_ped(frame, receiver, payload, target, return_pc) };
    } else {
        script_probe::observe(frame, receiver, payload, target, return_pc);
    }
}

pub(super) unsafe fn install(gate: &ObserverGate, live_ped: bool) -> anyhow::Result<()> {
    let site = gate.site() - 11;
    // SAFETY: the validated image has not started; LEA, VZEROUPPER and CALL
    // are in the same mapped page. There is no branch into the displaced LEA.
    anyhow::ensure!(unsafe { std::slice::from_raw_parts((site+8) as *const u8, 3) } == [0xc5,0xf8,0x77], "Unexpected dispatch preamble");
    let mut relay = vec![0xff,0x25,0,0,0,0];
    relay.extend_from_slice(&(sentinel_before_dispatch as *const () as usize).to_le_bytes());
    unsafe { sentinel_loader::call_stub(site, &LEA, &relay) }.map_err(|e| anyhow::anyhow!("Script probe refused: {e}"))?;
    LIVE_PED.store(live_ped, Ordering::Release);
    Ok(())
}

pub(super) fn export(log: &mut impl Write, live_ped: bool) -> io::Result<()> {
    let (rows, calls, getters, drops) = script_probe::drain();
    let ms = super::unix_ms();
    for r in rows {
        writeln!(log, "{{\"kind\":\"script_sample\",\"timestamp_unix_ms\":{ms},\"frame\":{},\"tid\":{},\"main\":{},\"script\":{},\"state\":{},\"arena\":{},\"getter\":{},\"stage\":\"{}\"}}",r.frame,r.tid,r.main,r.script,r.state,r.arena,r.getter,r.status)?;
    }
    if live_ped {
        writeln!(log, "{{\"kind\":\"script_ped_totals\",\"timestamp_unix_ms\":{ms},\"calls\":{calls},\"getters\":{getters},\"drops\":{drops}}}")
    } else {
        writeln!(log, "{{\"kind\":\"script_totals\",\"timestamp_unix_ms\":{ms},\"calls\":{calls},\"getters\":{getters},\"drops\":{drops}}}")
    }
}
