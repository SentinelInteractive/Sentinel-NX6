use core::ffi::c_char;
use sentinel_plugin_abi::{logger_api_v1_prefix, read_host_api_v1, HostApiV1, LoggerApiV1};
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, RemoveVectoredExceptionHandler, GetThreadContext, SetThreadContext,
    CONTEXT, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Thread32First, Thread32Next,
    MODULEENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationThread(
        ThreadHandle: HANDLE,
        ThreadInformationClass: u32,
        ThreadInformation: *mut c_void,
        ThreadInformationLength: u32,
        ReturnLength: *mut u32,
    ) -> i32;
}

#[repr(C)]
struct ThreadBasicInformation {
    ExitStatus: i32,
    TebBaseAddress: *mut c_void,
    ClientIdUniqueProcess: usize,
    ClientIdUniqueThread: usize,
    AffinityMask: usize,
    Priority: i32,
    BasePriority: i32,
}

const THREAD_BASIC_INFORMATION_CLASS: u32 = 0;
const CONTEXT_AMD64: u32 = 0x0010_0000;
const CONTEXT_CONTROL: u32 = CONTEXT_AMD64 | 0x0000_0001;
const CONTEXT_INTEGER: u32 = CONTEXT_AMD64 | 0x0000_0002;
const CONTEXT_SEGMENTS: u32 = CONTEXT_AMD64 | 0x0000_0004;
const CONTEXT_DEBUG_REGISTERS: u32 = CONTEXT_AMD64 | 0x0000_0010;
const CONTEXT_FULL_FLAGS: u32 = CONTEXT_CONTROL | CONTEXT_INTEGER | CONTEXT_SEGMENTS;
const EXCEPTION_SINGLE_STEP: i32 = 0x8000_0004u32 as i32;
const NATIVE_CALL_RVA: usize = 0x3de750e; // 0x143de750e: callq *%r15 (0x8B native invoke)

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateThread(
        lpthreadattributes: *const c_void,
        dwstacksize: usize,
        lpstartaddress: Option<unsafe extern "system" fn(*mut c_void) -> u32>,
        lpparameter: *mut c_void,
        dwcreationflags: u32,
        lpthreadid: *mut u32,
    ) -> HANDLE;
}

static HOST: Mutex<Option<HostState>> = Mutex::new(None);
static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct HostState {
    log: Option<unsafe extern "C" fn(ctx: *mut c_void, msg_ptr: *const u8, msg_len: usize)>,
    ctx: *mut c_void,
}

unsafe impl Send for HostState {}

fn with_host<T>(f: impl FnOnce(&mut Option<HostState>) -> T, _default: T) -> T {
    match HOST.lock() {
        Ok(mut g) => f(&mut g),
        Err(poisoned) => {
            let mut g = poisoned.into_inner();
            f(&mut g)
        }
    }
}

fn with_log_file<T>(f: impl FnOnce(&mut Option<std::fs::File>) -> T, _default: T) -> T {
    match LOG_FILE.lock() {
        Ok(mut g) => f(&mut g),
        Err(poisoned) => {
            let mut g = poisoned.into_inner();
            f(&mut g)
        }
    }
}

fn log_line(msg: &str) {
    let host = with_host(|h| *h, None);
    if let Some(h) = host {
        if let Some(cb) = h.log {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                cb(h.ctx, msg.as_ptr(), msg.len())
            }));
        }
    }
    let _ = with_log_file(
        |g| {
            if let Some(f) = g.as_mut() {
                let _ = writeln!(f, "{msg}");
                let _ = f.flush();
            }
        },
        (),
    );
}

const NATIVE_BASE_RVA: usize = 0x98c1810;
const TLS_INDEX_RVA: usize = 0x6e08b2c;
const INTERP_START_RVA: usize = 0x3de2550;
const INTERP_END_RVA: usize = 0x3de9bab;
const WRAPPER_START_RVA: usize = 0x3de1f10;
const WRAPPER_END_RVA: usize = 0x3de20cd;
const IMAGE_SIZE: usize = 0xb06d000;
const HASH_PREFIX: &str = "b99f876b74d4a77f";
const DEFAULT_LOG: &str = r"D:\GTA6\runtime_probe_warm.log";

fn is_readable(addr: usize, len: usize) -> bool {
    if addr == 0 || len == 0 {
        return false;
    }
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        VirtualQuery(
            addr as *const c_void,
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if ok == 0 {
        return false;
    }
    if mbi.State != MEM_COMMIT {
        return false;
    }
    let prot = mbi.Protect;
    if prot == PAGE_NOACCESS || (prot & PAGE_GUARD) != 0 {
        return false;
    }
    let region_start = mbi.BaseAddress as usize;
    let region_end = region_start.saturating_add(mbi.RegionSize);
    let end = addr.saturating_add(len);
    end <= region_end
}

unsafe fn read_u64(addr: usize) -> Option<u64> {
    if !is_readable(addr, 8) {
        return None;
    }
    Some(unsafe { std::ptr::read_volatile(addr as *const u64) })
}

unsafe fn read_u32(addr: usize) -> Option<u32> {
    if !is_readable(addr, 4) {
        return None;
    }
    Some(unsafe { std::ptr::read_volatile(addr as *const u32) })
}

fn looks_like_title(base: usize) -> bool {
    if !is_readable(base, 0x200) {
        return false;
    }
    let mz = unsafe { std::ptr::read_volatile(base as *const u16) };
    if mz != 0x5A4D {
        return false;
    }
    let e_lfanew = unsafe { std::ptr::read_volatile((base + 0x3c) as *const u32) } as usize;
    if e_lfanew > 0x1000 {
        return false;
    }
    let pe_off = base + e_lfanew;
    if !is_readable(pe_off, 8) {
        return false;
    }
    let sig = unsafe { std::ptr::read_volatile(pe_off as *const u32) };
    if sig != 0x0000_4550 {
        return false;
    }
    let size_off = pe_off + 4 + 20 + 56;
    if !is_readable(size_off, 4) {
        return false;
    }
    let size_of_image = unsafe { std::ptr::read_volatile(size_off as *const u32) } as usize;
    size_of_image == IMAGE_SIZE
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn find_title_module_by_hash() -> Option<(usize, String)> {
    let pid = unsafe { GetCurrentProcessId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        log_line("recon:module_snapshot_failed");
        return None;
    }
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
    let mut ok = unsafe { Module32FirstW(snap, &mut entry) } != 0;
    let needle = HASH_PREFIX.to_ascii_lowercase();
    let mut found: Option<(usize, String)> = None;
    while ok {
        let name = wide_to_string(&entry.szModule);
        let exe_path = wide_to_string(&entry.szExePath);
        let hay = format!("{} {}", name.to_ascii_lowercase(), exe_path.to_ascii_lowercase());
        if hay.contains(&needle) {
            let base = entry.modBaseAddr as usize;
            let pe_ok = looks_like_title(base);
            log_line(&format!(
                "recon:module_match name='{}' path='{}' base={:#x} mod_size={:#x} pe_ok={}",
                name, exe_path, base, entry.modBaseSize, pe_ok
            ));
            if pe_ok {
                found = Some((base, exe_path));
                break;
            }
        }
        ok = unsafe { Module32NextW(snap, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snap) };
    found
}

fn find_actual_base(preferred: usize) -> Option<usize> {
    if preferred != 0 && looks_like_title(preferred) {
        return Some(preferred);
    }
    if let Some((base, _)) = find_title_module_by_hash() {
        return Some(base);
    }
    // Fallback scan.
    let mut addr: usize = 0x10000;
    let max_addr: usize = 0x7FFF_FFFF_F000;
    while addr < max_addr {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            VirtualQuery(
                addr as *const c_void,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if ok == 0 {
            break;
        }
        let base = mbi.BaseAddress as usize;
        let size = mbi.RegionSize;
        if mbi.State == MEM_COMMIT
            && (mbi.Protect & PAGE_GUARD) == 0
            && mbi.Protect != PAGE_NOACCESS
            && looks_like_title(base)
        {
            return Some(base);
        }
        let next = base.saturating_add(size);
        if next <= addr {
            addr = addr.saturating_add(0x1000);
        } else {
            addr = next;
        }
    }
    None
}

fn ensure_log_file() {
    let path = std::env::var("SENTINEL_PLUGIN_LOG_PATH").ok().filter(|p| !p.is_empty());
    let path = path.unwrap_or_else(|| DEFAULT_LOG.to_string());
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        with_log_file(|g| {
            if g.is_none() {
                *g = Some(f);
            }
        }, ());
    }
}

static BP_ADDR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static BP_HITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static BP_MAX_HITS: u32 = 1; // capture+call once, then clear immediately
static TITLE_BASE_G: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static NATIVE_BASE_G: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CAPTURE_READY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CAP_ARGS_PTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CAP_RET_PTR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CAP_ARG0: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CAP_RET0: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CAP_TARGET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CAP_RDX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[repr(C)]
struct NativeCtx {
    args: *mut u64,
    ret: *mut u64,
    arg_count: u32,
    ret_count: u32,
}

unsafe extern "system" fn veh_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    let Some(info) = (unsafe { info.as_ref() }) else { return EXCEPTION_CONTINUE_SEARCH; };
    let Some(rec) = (unsafe { info.ExceptionRecord.as_ref() }) else { return EXCEPTION_CONTINUE_SEARCH; };
    let Some(ctx) = (unsafe { info.ContextRecord.as_mut() }) else { return EXCEPTION_CONTINUE_SEARCH; };
    if rec.ExceptionCode != EXCEPTION_SINGLE_STEP {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let bp = BP_ADDR.load(Ordering::SeqCst);
    if bp == 0 { return EXCEPTION_CONTINUE_SEARCH; }
    let rip = ctx.Rip as u64;
    let dr6 = ctx.Dr6;
    if rip != bp && (dr6 & 1) == 0 {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    // Clear breakpoint immediately (this thread) to avoid re-trigger storms.
    ctx.Dr0 = 0;
    ctx.Dr7 &= !1u64;
    ctx.Dr6 = 0;
    let n = BP_HITS.fetch_add(1, Ordering::SeqCst) + 1;
    if n > BP_MAX_HITS {
        BP_ADDR.store(0, Ordering::SeqCst);
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    BP_ADDR.store(0, Ordering::SeqCst);

    let r15 = ctx.R15;
    let rcx = ctx.Rcx as usize;
    let rdx = ctx.Rdx;
    let args_ptr = unsafe { read_u64(rcx) }.unwrap_or(0);
    let ret_ptr = unsafe { read_u64(rcx + 8) }.unwrap_or(0);
    let arg_count = unsafe { read_u32(rcx + 0x10) }.unwrap_or(0xFFFF_FFFF);
    let ret_count = unsafe { read_u32(rcx + 0x14) }.unwrap_or(0xFFFF_FFFF);
    let arg0 = if args_ptr != 0 { unsafe { read_u64(args_ptr as usize) }.unwrap_or(0) } else { 0 };
    let ret0 = if ret_ptr != 0 { unsafe { read_u64(ret_ptr as usize) }.unwrap_or(0) } else { 0 };
    let teb = unsafe { read_teb_from_current_thread() };
    let tls1470 = teb.and_then(|t| unsafe { read_tls_slot0_field(t, 0x1470) }).unwrap_or(0);
    let tls1478 = teb.and_then(|t| unsafe { read_tls_slot0_field(t, 0x1478) }).unwrap_or(0);

    CAP_TARGET.store(r15, Ordering::SeqCst);
    CAP_RDX.store(rdx, Ordering::SeqCst);
    CAP_ARGS_PTR.store(args_ptr, Ordering::SeqCst);
    CAP_RET_PTR.store(ret_ptr, Ordering::SeqCst);
    CAP_ARG0.store(arg0, Ordering::SeqCst);
    CAP_RET0.store(ret0, Ordering::SeqCst);

    log_line(&format!(
        "recon:native_bp hit#{n} rip={rip:#x} r15_target={r15:#x} rcx_native_ctx={rcx:#x} rdx_script_ctx={rdx:#x} argCount={arg_count} retCount={ret_count}"
    ));
    log_line(&format!(
        "recon:native_bp hit#{n} args_ptr={args_ptr:#x} arg0={arg0:#x} ret_ptr={ret_ptr:#x} ret0_before={ret0:#x} tls_slot0_0x1470={tls1470:#x} tls_slot0_0x1478={tls1478:#x}"
    ));

    // Controlled call: invoke the same read-only getter once with a local ret buffer,
    // then write result to original ret and skip the original call instruction.
    let mut local_arg0: u64 = arg0;
    let mut local_ret: u64 = ret0;
    let mut local_ctx = NativeCtx {
        args: (&mut local_arg0) as *mut u64,
        ret: (&mut local_ret) as *mut u64,
        arg_count,
        ret_count,
    };
    type NativeFn = unsafe extern "C" fn(*mut NativeCtx, *mut c_void);
    let target_fn: NativeFn = unsafe { core::mem::transmute(r15 as usize) };
    let call_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        target_fn((&mut local_ctx) as *mut NativeCtx, rdx as *mut c_void);
    }));
    match call_result {
        Ok(()) => {
            log_line(&format!(
                "recon:native_call PASS target_rva={:#x} arg0={arg0:#x} script_ctx={rdx:#x} ret_before={ret0:#x} ret_after={local_ret:#x} (bool={})",
                r15.wrapping_sub(TITLE_BASE_G.load(Ordering::SeqCst)),
                local_ret & 1
            ));
            // Write result to original VM ret so original code sees it.
            if ret_ptr != 0 && is_readable(ret_ptr as usize, 8) {
                unsafe { std::ptr::write_volatile(ret_ptr as *mut u64, local_ret) };
            }
            // Skip original call instruction (41 ff d7 = 3 bytes).
            ctx.Rip = rip + 3;
        }
        Err(_) => {
            log_line(&format!(
                "recon:native_call FAIL target_rva={:#x} arg0={arg0:#x} script_ctx={rdx:#x} ret_before={ret0:#x} (panicked)",
                r15.wrapping_sub(TITLE_BASE_G.load(Ordering::SeqCst))
            ));
            // Do not skip original call; let game execute it.
        }
    }

    CAPTURE_READY.store(1, Ordering::SeqCst);
    EXCEPTION_CONTINUE_EXECUTION
}

unsafe fn read_teb_from_current_thread() -> Option<usize> {
    // NtCurrentTeb via gs:[0x30] on x64
    let teb: usize;
    unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) teb, options(nostack, preserves_flags, readonly)); }
    if teb == 0 { None } else { Some(teb) }
}

unsafe fn read_tls_slot0_field(teb: usize, off: usize) -> Option<u64> {
    let tls_array_ptr = unsafe { read_u64(teb + 0x58) }? as usize;
    let slot0 = unsafe { read_u64(tls_array_ptr) }? as usize;
    unsafe { read_u64(slot0 + off) }
}

fn install_bp_on_threads(bp_addr: u64) {
    let pid = unsafe { GetCurrentProcessId() };
    let my_tid = unsafe { GetCurrentThreadId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE { return; }
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut ok = unsafe { Thread32First(snap, &mut entry) } != 0;
    let mut set_count: u32 = 0;
    while ok {
        if entry.th32OwnerProcessID == pid && entry.th32ThreadID != my_tid {
            let tid = entry.th32ThreadID;
            let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_QUERY_INFORMATION;
            let handle: HANDLE = unsafe { OpenThread(access, 0, tid) };
            if !handle.is_null() {
                let susp = unsafe { SuspendThread(handle) };
                if susp != u32::MAX {
                    let mut ctx: CONTEXT = unsafe { std::mem::zeroed() };
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                    if unsafe { GetThreadContext(handle, &mut ctx) } != 0 {
                        ctx.Dr0 = bp_addr;
                        ctx.Dr6 = 0;
                        // L0=1 (bit 0), RW0=00 exec (bits 16-17), LEN0=00 1-byte (bits 18-19)
                        ctx.Dr7 = (ctx.Dr7 & !((0b11u64 << 16) | (0b11u64 << 18))) | 1u64;
                        let _ = unsafe { SetThreadContext(handle, &ctx) };
                        set_count += 1;
                    }
                    unsafe { ResumeThread(handle) };
                }
                unsafe { CloseHandle(handle) };
            }
        }
        ok = unsafe { Thread32Next(snap, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snap) };
    log_line(&format!("recon:bp installed on {set_count} threads addr={bp_addr:#x}"));
}

fn install_bp_clear_on_threads() {
    let pid = unsafe { GetCurrentProcessId() };
    let my_tid = unsafe { GetCurrentThreadId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE { return; }
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut ok = unsafe { Thread32First(snap, &mut entry) } != 0;
    let mut cleared: u32 = 0;
    while ok {
        if entry.th32OwnerProcessID == pid && entry.th32ThreadID != my_tid {
            let tid = entry.th32ThreadID;
            let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_QUERY_INFORMATION;
            let handle: HANDLE = unsafe { OpenThread(access, 0, tid) };
            if !handle.is_null() {
                let susp = unsafe { SuspendThread(handle) };
                if susp != u32::MAX {
                    let mut ctx: CONTEXT = unsafe { std::mem::zeroed() };
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS;
                    if unsafe { GetThreadContext(handle, &mut ctx) } != 0 {
                        ctx.Dr0 = 0;
                        ctx.Dr7 &= !1u64;
                        ctx.Dr6 = 0;
                        let _ = unsafe { SetThreadContext(handle, &ctx) };
                        cleared += 1;
                    }
                    unsafe { ResumeThread(handle) };
                }
                unsafe { CloseHandle(handle) };
            }
        }
        ok = unsafe { Thread32Next(snap, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snap) };
    log_line(&format!("recon:bp cleared on {cleared} threads"));
}

fn probe_thread(preferred_base: usize) {
    ensure_log_file();
    log_line(&format!(
        "recon:probe start pid={} tid={} preferred_base={:#x}",
        unsafe { GetCurrentProcessId() },
        unsafe { GetCurrentThreadId() },
        preferred_base
    ));

    // Wait for title module to appear (warm boot / loader may map later).
    let wait_deadline = Instant::now() + Duration::from_secs(300);
    let mut title_base: usize = 0;
    while Instant::now() < wait_deadline {
        if let Some((b, path)) = find_title_module_by_hash() {
            log_line(&format!("recon:actual_base={:#x} path='{}'", b, path));
            title_base = b;
            break;
        }
        if preferred_base != 0 && looks_like_title(preferred_base) {
            title_base = preferred_base;
            log_line(&format!("recon:actual_base={:#x} (preferred_match)", title_base));
            break;
        }
        thread::sleep(Duration::from_secs(2));
    }
    if title_base == 0 {
        // Fallback: slow scan once.
        if let Some(b) = find_actual_base(preferred_base) {
            title_base = b;
            log_line(&format!("recon:actual_base_fallback_scan={:#x}", b));
        } else {
            log_line("recon:actual_base=NOT_FOUND giving up");
            return;
        }
    }

    log_line(&format!(
        "recon:ranges interp={:#x}..{:#x} wrapper={:#x}..{:#x}",
        title_base + INTERP_START_RVA,
        title_base + INTERP_END_RVA,
        title_base + WRAPPER_START_RVA,
        title_base + WRAPPER_END_RVA
    ));

    let native_base_addr = title_base + NATIVE_BASE_RVA;
    let tls_index_addr = title_base + TLS_INDEX_RVA;
    let deadline = Instant::now() + Duration::from_secs(15 * 60);
    let mut native_base: u64 = 0;
    let mut last_tls: Option<u32> = None;
    let mut sample_n: u32 = 0;
    let mut total_hits: u32 = 0;
    let mut first_hit_logged = false;
    let mut hit_tids: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    let mut tls_scanned_tids: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut dump_count: u32 = 0;
    let mut bp_installed = false;
    let mut veh_handle: *mut c_void = core::ptr::null_mut();
    let start = Instant::now();

    while Instant::now() < deadline {
        let v = unsafe { read_u64(native_base_addr) };
        let tls = unsafe { read_u32(tls_index_addr) };
        if let Some(t) = tls {
            if last_tls != Some(t) {
                log_line(&format!("recon:tls_index_slot addr={:#x} value={:#x}", tls_index_addr, t));
                last_tls = Some(t);
            }
        }
        if let Some(v) = v {
            if v != 0 && native_base == 0 {
                native_base = v;
                NATIVE_BASE_G.store(v, Ordering::Relaxed);
                TITLE_BASE_G.store(title_base as u64, Ordering::Relaxed);
                log_line(&format!(
                    "recon:native_base_decoded addr={:#x} value={:#x} at_s={}",
                    native_base_addr,
                    v,
                    start.elapsed().as_secs()
                ));
            }
        }

        // Install HW breakpoint on 0x8B native-call site once native base is known.
        if !bp_installed && native_base != 0 {
            TITLE_BASE_G.store(title_base as u64, Ordering::SeqCst);
            NATIVE_BASE_G.store(native_base, Ordering::SeqCst);
            let bp = (title_base as u64).wrapping_add(NATIVE_CALL_RVA as u64);
            BP_ADDR.store(bp, Ordering::SeqCst);
            veh_handle = unsafe { AddVectoredExceptionHandler(1, Some(veh_handler)) };
            log_line(&format!("recon:veh installed handle={veh_handle:?} bp={bp:#x} (rva={NATIVE_CALL_RVA:#x}) title_base={title_base:#x} native_base={native_base:#x}"));
            install_bp_on_threads(bp);
            bp_installed = true;
        }
        // Re-arm periodically for new threads (cheap) while bp active.
        if bp_installed && BP_ADDR.load(Ordering::SeqCst) != 0 && (sample_n % 10 == 0) {
            install_bp_on_threads(BP_ADDR.load(Ordering::SeqCst));
        }
        // Once capture is ready, clear DR0 on all threads.
        if CAPTURE_READY.load(Ordering::SeqCst) == 1 {
            install_bp_clear_on_threads();
            CAPTURE_READY.store(2, Ordering::SeqCst);
            let t = CAP_TARGET.load(Ordering::SeqCst);
            let nb = NATIVE_BASE_G.load(Ordering::SeqCst);
            log_line(&format!("recon:capture finalized target={t:#x} target_rva={:#x} imm32={:#x} arg0={:#x} ret0_before={:#x}", t.wrapping_sub(nb), t.wrapping_sub(nb), CAP_ARG0.load(Ordering::SeqCst), CAP_RET0.load(Ordering::SeqCst)));
        }

        sample_n += 1;
        match sample_once(title_base, sample_n, &mut tls_scanned_tids, &mut hit_tids, &mut dump_count) {
            Ok((hits, _in_text)) => {
                if hits > 0 {
                    total_hits += hits;
                    if !first_hit_logged {
                        first_hit_logged = true;
                        log_line(&format!(
                            "recon:first_vm_hit sample={} total_hits={} native_base={:#x}",
                            sample_n, total_hits, native_base
                        ));
                    }
                }
            }
            Err(e) => log_line(&format!("recon:sample#{sample_n} error={e}")),
        }

        if total_hits > 0 && (sample_n % 10 == 0) {
            let mut summary = String::new();
            for (tid, count) in hit_tids.iter() {
                if !summary.is_empty() { summary.push_str(", "); }
                summary.push_str(&format!("tid={tid}:{count}"));
            }
            log_line(&format!("recon:hit_summary samples={sample_n} total_hits={total_hits} distinct_tids={} [{}]", hit_tids.len(), summary));
        }

        // No early stop: keep sampling to confirm VM thread over multiple hits.

        // Sleep 1s between samples, but poll native_base during wait.
        let sleep_until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < sleep_until {
            thread::sleep(Duration::from_millis(250));
            if native_base == 0 {
                if let Some(v) = unsafe { read_u64(native_base_addr) } {
                    if v != 0 {
                        native_base = v;
                        log_line(&format!(
                            "recon:native_base_decoded addr={:#x} value={:#x} at_s={}",
                            native_base_addr,
                            v,
                            start.elapsed().as_secs()
                        ));
                    }
                }
            }
        }
    }

    // Cleanup breakpoint/VEH
    let bp = BP_ADDR.swap(0, Ordering::Relaxed);
    if bp != 0 {
        // clear DR0 on threads
        install_bp_clear_on_threads();
        log_line("recon:bp cleared");
    }
    if !veh_handle.is_null() {
        unsafe { RemoveVectoredExceptionHandler(veh_handle) };
        log_line("recon:veh removed");
    }
    let tls_final = unsafe { read_u32(tls_index_addr) }.unwrap_or(0xDEAD_BEEF);
    let nb_final = unsafe { read_u64(native_base_addr) }.unwrap_or(0);
    let bp_hits = BP_HITS.load(Ordering::Relaxed);
    log_line(&format!(
        "recon:done samples={} total_vm_hits={} native_call_bp_hits={} native_base={:#x} tls_index_slot={:#x} elapsed_s={}",
        sample_n,
        total_hits,
        bp_hits,
        nb_final,
        tls_final,
        start.elapsed().as_secs()
    ));
}

fn log_thread_tls_by_tid(tid: u32, title_base: usize, sample: u32, dump_full: bool) {
    let access = THREAD_QUERY_INFORMATION;
    let handle: HANDLE = unsafe { OpenThread(access, 0, tid) };
    if handle.is_null() {
        log_line(&format!("recon:tls tid={tid} OpenThread failed"));
        return;
    }
    let mut tbi: ThreadBasicInformation = unsafe { std::mem::zeroed() };
    let mut ret_len: u32 = 0;
    let status = unsafe {
        NtQueryInformationThread(
            handle,
            THREAD_BASIC_INFORMATION_CLASS,
            &mut tbi as *mut _ as *mut c_void,
            std::mem::size_of::<ThreadBasicInformation>() as u32,
            &mut ret_len,
        )
    };
    unsafe { CloseHandle(handle) };
    if status < 0 {
        log_line(&format!("recon:tls tid={tid} NtQueryInformationThread failed status={status:#x}"));
        return;
    }
    log_thread_tls_from_teb(tid, tbi.TebBaseAddress as usize, title_base, sample, dump_full);
}

fn sample_once(
    title_base: usize,
    sample: u32,
    tls_scanned_tids: &mut std::collections::BTreeSet<u32>,
    hit_tids: &mut std::collections::BTreeMap<u32, u32>,
    dump_count: &mut u32,
) -> Result<(u32, u32), String> {
    let pid = unsafe { GetCurrentProcessId() };
    let my_tid = unsafe { GetCurrentThreadId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err("CreateToolhelp32Snapshot failed".into());
    }
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut ok = unsafe { Thread32First(snap, &mut entry) } != 0;
    let mut hits: u32 = 0;
    let mut near_hits: u32 = 0;
    let mut in_text: u32 = 0;
    let mut seen: u32 = 0;
    let interp_start = (title_base + INTERP_START_RVA) as u64;
    let interp_end = (title_base + INTERP_END_RVA) as u64;
    let wrapper_start = (title_base + WRAPPER_START_RVA) as u64;
    let wrapper_end = (title_base + WRAPPER_END_RVA) as u64;
    let near_start = (title_base + 0x3dd0000) as u64;
    let near_end = (title_base + 0x3df5000) as u64;
    let text_start = (title_base + 0x1000) as u64;
    let text_end = (title_base + 0x5f40000) as u64;

    while ok {
        if entry.th32OwnerProcessID == pid {
            seen += 1;
            let tid = entry.th32ThreadID;
            if tid != my_tid {
                if let Some((regs, teb_hint)) = unsafe { read_thread_regs_and_teb(tid) } {
                    let rip = regs.rip;
                    let in_interp = rip >= interp_start && rip <= interp_end;
                    let in_wrapper = rip >= wrapper_start && rip <= wrapper_end;
                    let in_near = rip >= near_start && rip <= near_end;
                    let in_title_text = rip >= text_start && rip <= text_end;
                    let rva = rip.saturating_sub(title_base as u64);
                    let in_wrapper_window = rva >= 0x3de2030 && rva <= 0x3de2060;
                    if in_title_text { in_text += 1; }
                    if in_interp || in_wrapper {
                        hits += 1;
                        *hit_tids.entry(tid).or_insert(0) += 1;
                        let which = if in_interp { "INTERP" } else { "WRAPPER" };
                        log_line(&format!(
                            "recon:hit sample={sample} tid={tid} rip={rip:#x} rva={rva:#x} region={which}{}",
                            if in_wrapper_window { " WINDOW" } else { "" }
                        ));
                        let dump_full = *dump_count < 12;
                        let first_for_tid = tls_scanned_tids.insert(tid);
                        let do_dump = dump_full || first_for_tid || in_wrapper_window || in_interp;
                        if do_dump {
                            if dump_full { *dump_count += 1; }
                            // For interpreter/wrapper hits: dump regs + stack window for context correlation.
                            log_regs(tid, sample, &regs);
                            dump_stack_window(tid, sample, regs.rsp, title_base);
                            if let Some(teb) = teb_hint {
                                log_thread_tls_from_teb(tid, teb, title_base, sample, true);
                                let tls_array_ptr = unsafe { read_u64(teb + 0x58) }.unwrap_or(0) as usize;
                                let slot0 = if tls_array_ptr != 0 { unsafe { read_u64(tls_array_ptr) }.unwrap_or(0) as usize } else { 0 };
                                if slot0 != 0 {
                                    scan_slot0_full_for_pointers(tid, sample, slot0, title_base);
                                }
                            } else {
                                log_thread_tls_by_tid(tid, title_base, sample, true);
                            }
                        }
                    } else if in_near {
                        near_hits += 1;
                        log_line(&format!(
                            "recon:near sample={sample} tid={tid} rip={rip:#x} rva={rva:#x} (vm-neighborhood)"
                        ));
                    }
                }
            }
        }
        ok = unsafe { Thread32Next(snap, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snap) };
    log_line(&format!(
        "recon:sample#{sample} threads_seen={seen} hits={hits} near_vm={near_hits} in_title_text={in_text}"
    ));
    Ok((hits, in_text))
}

#[derive(Clone, Copy, Default)]
struct Regs {
    rip: u64,
    rsp: u64,
    rbp: u64,
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
}

unsafe fn read_thread_regs_and_teb(tid: u32) -> Option<(Regs, Option<usize>)> {
    let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;
    let handle: HANDLE = unsafe { OpenThread(access, 0, tid) };
    if handle.is_null() {
        return None;
    }
    let susp = unsafe { SuspendThread(handle) };
    if susp == u32::MAX {
        unsafe { CloseHandle(handle) };
        return None;
    }
    let mut ctx: CONTEXT = unsafe { std::mem::zeroed() };
    ctx.ContextFlags = CONTEXT_FULL_FLAGS;
    let ok = unsafe { GetThreadContext(handle, &mut ctx) } != 0;
    let regs = if ok {
        Some(Regs {
            rip: ctx.Rip, rsp: ctx.Rsp, rbp: ctx.Rbp,
            rax: ctx.Rax, rbx: ctx.Rbx, rcx: ctx.Rcx, rdx: ctx.Rdx,
            rsi: ctx.Rsi, rdi: ctx.Rdi, r8: ctx.R8, r9: ctx.R9,
            r10: ctx.R10, r11: ctx.R11, r12: ctx.R12, r13: ctx.R13, r14: ctx.R14, r15: ctx.R15,
        })
    } else { None };
    let mut tbi: ThreadBasicInformation = unsafe { std::mem::zeroed() };
    let mut ret_len: u32 = 0;
    let status = unsafe {
        NtQueryInformationThread(
            handle,
            THREAD_BASIC_INFORMATION_CLASS,
            &mut tbi as *mut _ as *mut c_void,
            std::mem::size_of::<ThreadBasicInformation>() as u32,
            &mut ret_len,
        )
    };
    let teb = if status >= 0 { Some(tbi.TebBaseAddress as usize) } else { None };
    let _ = unsafe { ResumeThread(handle) };
    unsafe { CloseHandle(handle) };
    regs.map(|r| (r, teb))
}

fn classify_ptr(v: u64, title_base: usize) -> &'static str {
    if v == 0 { return "null"; }
    let u = v as usize;
    let title_end = title_base.saturating_add(IMAGE_SIZE);
    if u >= title_base && u < title_end { return "TITLE"; }
    // heap/canonical user pointer heuristic
    if v >= 0x0000_0001_0000_0000 && v <= 0x0000_7FFF_FFFF_FFFF { return "PTR"; }
    ""
}

fn log_regs(tid: u32, sample: u32, r: &Regs) {
    log_line(&format!("recon:regs tid={tid} sample={sample} rip={:#x} rsp={:#x} rbp={:#x}", r.rip, r.rsp, r.rbp));
    log_line(&format!("recon:regs tid={tid} sample={sample} rax={:#x} rbx={:#x} rcx={:#x} rdx={:#x}", r.rax, r.rbx, r.rcx, r.rdx));
    log_line(&format!("recon:regs tid={tid} sample={sample} rsi={:#x} rdi={:#x} r8={:#x} r9={:#x}", r.rsi, r.rdi, r.r8, r.r9));
    log_line(&format!("recon:regs tid={tid} sample={sample} r10={:#x} r11={:#x} r12={:#x} r13={:#x} r14={:#x} r15={:#x}", r.r10, r.r11, r.r12, r.r13, r.r14, r.r15));
}

fn dump_stack_window(tid: u32, sample: u32, rsp: u64, title_base: usize) {
    let start = rsp.saturating_sub(0x80);
    let end = rsp.saturating_add(0x180);
    let mut off = start;
    while off + 8 <= end {
        if let Some(v) = unsafe { read_u64(off as usize) } {
            let tag = classify_ptr(v, title_base);
            let rel = (off as i64) - (rsp as i64);
            // log non-zero or near-rsp slots; always log pointer-shaped
            if v != 0 || (rel >= -0x40 && rel <= 0x80) || !tag.is_empty() {
                if tag.is_empty() {
                    log_line(&format!("recon:stack tid={tid} sample={sample} rsp{rel:+#x} (@{off:#x}) = {v:#x}"));
                } else {
                    log_line(&format!("recon:stack tid={tid} sample={sample} rsp{rel:+#x} (@{off:#x}) = {v:#x} [{tag}]"));
                }
            }
        }
        off += 8;
    }
}

fn scan_slot0_full_for_pointers(tid: u32, sample: u32, slot0: usize, title_base: usize) {
    // scan full 0x0..0x1480 for pointer-shaped values and log them (non-zero pointers only)
    let mut off: usize = 0;
    while off + 8 <= 0x1480 {
        if let Some(v) = unsafe { read_u64(slot0 + off) } {
            let tag = classify_ptr(v, title_base);
            if tag == "TITLE" || tag == "PTR" {
                log_line(&format!("recon:slot0scan tid={tid} sample={sample} +{off:#x} = {v:#x} [{tag}]"));
            }
        }
        off += 8;
    }
}

fn dump_slot0_range(tid: u32, sample: u32, slot0: usize, start_off: usize, end_off: usize, title_base: usize) {
    let mut off = start_off;
    while off + 8 <= end_off {
        let addr = slot0 + off;
        if let Some(v) = unsafe { read_u64(addr) } {
            let tag = classify_ptr(v, title_base);
            if v != 0 || off < 0x40 || (off >= 0x1470 && off <= 0x1480) {
                if tag.is_empty() {
                    log_line(&format!("recon:slot0 tid={tid} sample={sample} +{off:#x} = {v:#x}"));
                } else {
                    log_line(&format!("recon:slot0 tid={tid} sample={sample} +{off:#x} = {v:#x} [{tag}]"));
                }
            }
        } else {
            log_line(&format!("recon:slot0 tid={tid} sample={sample} +{off:#x} = <unreadable>"));
        }
        off += 8;
    }
}

fn log_thread_tls_from_teb(tid: u32, teb: usize, title_base: usize, sample: u32, dump_full: bool) {
    log_line(&format!("recon:tls tid={tid} teb={teb:#x} (from NtQueryInformationThread)"));
    let tls_array_ptr_addr = teb + 0x58;
    let tls_array_ptr = match unsafe { read_u64(tls_array_ptr_addr) } {
        Some(v) => v as usize,
        None => {
            log_line(&format!("recon:tls tid={tid} tls_array_ptr unreadable at {tls_array_ptr_addr:#x}"));
            return;
        }
    };
    log_line(&format!("recon:tls tid={tid} tls_array_ptr={tls_array_ptr:#x} (teb+0x58)"));
    let slot0_ptr_addr = tls_array_ptr; // slot 0
    let slot0 = match unsafe { read_u64(slot0_ptr_addr) } {
        Some(v) => v as usize,
        None => {
            log_line(&format!("recon:tls tid={tid} slot0 unreadable"));
            return;
        }
    };
    log_line(&format!("recon:tls tid={tid} slot0_data={slot0:#x}"));
    // Always log the key static-recon offsets
    for off in [0x8usize, 0x1270, 0x1470, 0x1478].iter() {
        if let Some(v) = unsafe { read_u64(slot0 + *off) } {
            let tag = classify_ptr(v, title_base);
            log_line(&format!("recon:slot0key tid={tid} sample={sample} +{off:#x} = {v:#x} [{tag}]"));
        }
    }
    if dump_full {
        dump_slot0_range(tid, sample, slot0, 0x0, 0x200, title_base);
        dump_slot0_range(tid, sample, slot0, 0x1400, 0x1480, title_base);
    }
}

fn start_probe_once(preferred_base: usize) {
    if STARTED.swap(true, Ordering::SeqCst) {
        log_line("recon:start skipped (already started)");
        return;
    }
    ensure_log_file();
    log_line("recon:start spawning probe thread");
    thread::Builder::new()
        .name("sentinel-recon".into())
        .spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(move || {
                probe_thread(preferred_base);
            }));
        })
        .map(|_| ())
        .unwrap_or_else(|e| {
            log_line(&format!("recon:thread spawn failed: {e}"));
            STARTED.store(false, Ordering::SeqCst);
        });
}

unsafe extern "C" fn on_load(host: *const HostApiV1) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        let h = match read_host_api_v1(host) {
            Ok(h) => h,
            Err(_) => return -2,
        };
        with_host(
            |slot| {
                *slot = Some(HostState { log: h.log, ctx: h.ctx });
            },
            (),
        );
        ensure_log_file();
        let hash_hex = format!(
            "{:02x}{:02x}{:02x}{:02x}...",
            h.original_hash[0], h.original_hash[1], h.original_hash[2], h.original_hash[3]
        );
        log_line(&format!(
            "recon:load base={:#x} hash_prefix={} title_path_len={}",
            h.title_base, hash_hex, h.title_path_len
        ));
        start_probe_once(h.title_base);
        0i32
    }));
    match result {
        Ok(code) => code,
        Err(_) => -99,
    }
}

unsafe extern "C" fn on_tick(_frame: u64) -> i32 { 0 }
unsafe extern "C" fn on_present(_frame: u64, _host_present_returned: u8) -> i32 { 0 }
unsafe extern "C" fn on_unload(reason: u32) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        log_line(&format!("recon:unload reason={reason}"));
        with_host(|h| *h = None, ());
        with_log_file(|g| *g = None, ());
        0i32
    })) {
        Ok(code) => code,
        Err(_) => -99,
    }
}

static NAME: &[u8] = b"sentinel-plugin-recon\0";
struct SyncApi(LoggerApiV1);
unsafe impl Sync for SyncApi {}
unsafe impl Send for SyncApi {}
static API: SyncApi = SyncApi(LoggerApiV1 {
    version: 1,
    prefix_size: logger_api_v1_prefix(),
    name: NAME.as_ptr() as *const c_char,
    on_load: Some(on_load),
    on_tick: Some(on_tick),
    on_present: Some(on_present),
    on_unload: Some(on_unload),
});

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sentinel_logger_api_v1() -> *const LoggerApiV1 {
    match catch_unwind(AssertUnwindSafe(|| &API.0 as *const LoggerApiV1)) {
        Ok(p) => p,
        Err(_) => core::ptr::null(),
    }
}

unsafe extern "system" fn probe_thread_start(_param: *mut c_void) -> u32 {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        probe_thread(0);
    }));
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(_module: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        // Standalone mode for larp.exe mods loader (LoadLibrary). Spawn a raw thread
        // to avoid std/thread loader-lock edge cases during DllMain.
        if !STARTED.swap(true, Ordering::SeqCst) {
            ensure_log_file();
            log_line("recon:dllmain attach; spawning probe thread");
            let handle = unsafe {
                CreateThread(
                    core::ptr::null(),
                    0,
                    Some(probe_thread_start),
                    core::ptr::null_mut(),
                    0,
                    core::ptr::null_mut(),
                )
            };
            if handle.is_null() {
                STARTED.store(false, Ordering::SeqCst);
                log_line("recon:CreateThread failed");
            } else {
                unsafe { CloseHandle(handle) };
            }
        }
    }
    1
}
