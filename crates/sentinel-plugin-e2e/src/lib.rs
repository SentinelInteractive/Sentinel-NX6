use core::ffi::c_char;
use sentinel_plugin_abi::{
    logger_api_v1_prefix, read_host_api_v1, CommandHandle, DrainNativeInvokesFn, HostApiV1,
    InvokeNativeFn, LoggerApiV1, NativeCallReadonlyFn, GTA6_NATIVE_GETTER_RVA,
};
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, GetThreadContext, RemoveVectoredExceptionHandler, SetThreadContext,
    CONTEXT, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

const CONTEXT_AMD64: u32 = 0x0010_0000;
const CONTEXT_DEBUG_REGISTERS: u32 = CONTEXT_AMD64 | 0x0000_0010;
const EXCEPTION_SINGLE_STEP: i32 = 0x8000_0004u32 as i32;
const NATIVE_CALL_RVA: u64 = 0x3de750e; // 0x143de750e: callq *%r15 (0x8B native invoke)
const NATIVE_BASE_RVA: usize = 0x98c1810;
const DEFAULT_LOG: &str = r"D:\GTA6\e2e_nativecall.log";
const RF_FLAG: u32 = 0x10000;

static STARTED: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static BP_ADDR: AtomicU64 = AtomicU64::new(0);
static BP_HITS: AtomicU32 = AtomicU32::new(0);
static VEH_HANDLE: AtomicU64 = AtomicU64::new(0);
static IN_VEH: AtomicBool = AtomicBool::new(false);

static TITLE_BASE: AtomicU64 = AtomicU64::new(0);
static HOST_CTX: AtomicU64 = AtomicU64::new(0);
static HOST_NATIVE_CALL: AtomicU64 = AtomicU64::new(0); // fn ptr as u64
static HOST_INVOKE_NATIVE: AtomicU64 = AtomicU64::new(0);
static HOST_DRAIN_NATIVE_INVOKES: AtomicU64 = AtomicU64::new(0);
static CAPTURED_SCRIPT_CTX: AtomicU64 = AtomicU64::new(0);
static CAPTURED_ARG0: AtomicU64 = AtomicU64::new(0);
static CAPTURED_READY: AtomicBool = AtomicBool::new(false);

static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);
static HOST_LOG: Mutex<Option<HostState>> = Mutex::new(None);
static PROBE_JOIN: Mutex<Option<thread::JoinHandle<()>>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct HostState {
    log: Option<unsafe extern "C" fn(ctx: *mut c_void, msg_ptr: *const u8, msg_len: usize)>,
    ctx: *mut c_void,
}
unsafe impl Send for HostState {}

fn with_log_file<T>(f: impl FnOnce(&mut Option<std::fs::File>) -> T) -> T {
    match LOG_FILE.lock() {
        Ok(mut g) => f(&mut g),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}
fn with_host_log<T>(f: impl FnOnce(&mut Option<HostState>) -> T) -> T {
    match HOST_LOG.lock() {
        Ok(mut g) => f(&mut g),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}

fn log_line(msg: &str) {
    let host = with_host_log(|h| *h);
    if let Some(h) = host {
        if let Some(cb) = h.log {
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                cb(h.ctx, msg.as_ptr(), msg.len())
            }));
        }
    }
    let _ = with_log_file(|g| {
        if let Some(f) = g.as_mut() {
            let _ = writeln!(f, "{msg}");
            let _ = f.flush();
        }
    });
}

fn ensure_log_file() {
    let path = std::env::var("SENTINEL_PLUGIN_LOG_PATH").ok().filter(|p| !p.is_empty());
    let path = path.unwrap_or_else(|| DEFAULT_LOG.to_string());
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        with_log_file(|g| {
            if g.is_none() {
                *g = Some(f);
            }
        });
    }
}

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

fn install_bp_on_threads(bp_addr: u64) {
    let pid = unsafe { GetCurrentProcessId() };
    let my_tid = unsafe { GetCurrentThreadId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return;
    }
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
    log_line(&format!("e2e:bp installed on {set_count} threads addr={bp_addr:#x}"));
}

fn clear_bp_on_threads() {
    let pid = unsafe { GetCurrentProcessId() };
    let my_tid = unsafe { GetCurrentThreadId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return;
    }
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
    log_line(&format!("e2e:bp cleared on {cleared} threads"));
}

unsafe extern "system" fn veh_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    let Some(info) = (unsafe { info.as_ref() }) else { return EXCEPTION_CONTINUE_SEARCH; };
    let Some(rec) = (unsafe { info.ExceptionRecord.as_ref() }) else { return EXCEPTION_CONTINUE_SEARCH; };
    let Some(ctx) = (unsafe { info.ContextRecord.as_mut() }) else { return EXCEPTION_CONTINUE_SEARCH; };
    if rec.ExceptionCode != EXCEPTION_SINGLE_STEP {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let bp = BP_ADDR.load(Ordering::SeqCst);
    let rip = ctx.Rip as u64;
    let dr6 = ctx.Dr6;
    let is_dr0 = (dr6 & 1) != 0;

    if bp == 0 {
        if is_dr0 {
            // stale DR0: clear it
            ctx.Dr0 = 0;
            ctx.Dr7 &= !1u64;
            ctx.Dr6 = 0;
            ctx.EFlags |= RF_FLAG;
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if rip != bp && !is_dr0 {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    // Reentrancy guard: if we are already inside handler logic on this thread,
    // do not do any work; just continue.
    if IN_VEH.swap(true, Ordering::SeqCst) {
        ctx.Dr6 = 0;
        ctx.EFlags |= RF_FLAG;
        return EXCEPTION_CONTINUE_EXECUTION;
    }

    // Keep DR0 armed; use RF to avoid same-instruction trap loop.
    ctx.Dr6 = 0;
    ctx.EFlags |= RF_FLAG;

    let _ = catch_unwind(AssertUnwindSafe(|| {
        let r15_target = ctx.R15;
        let native_ctx_ptr = ctx.Rcx as usize;
        let script_ctx = ctx.Rdx as *mut c_void;
        let title_base = TITLE_BASE.load(Ordering::SeqCst) as usize;
        let target_rva = (r15_target as usize).wrapping_sub(title_base);

        // VM-thread safe point: drain queued native invokes. No heavy logging before drain.
        let drain_ptr = HOST_DRAIN_NATIVE_INVOKES.load(Ordering::SeqCst);
        let host_ctx_u64 = HOST_CTX.load(Ordering::SeqCst);
        let mut drained: u32 = 0;
        if drain_ptr != 0 && host_ctx_u64 != 0 && !script_ctx.is_null() && title_base != 0 {
            let drain_fn: DrainNativeInvokesFn = unsafe { std::mem::transmute(drain_ptr as usize) };
            drained = unsafe { drain_fn(host_ctx_u64 as *mut c_void, script_ctx, title_base) };
        }

    let expected = (title_base as u64).wrapping_add(GTA6_NATIVE_GETTER_RVA as u64);
    let is_target = r15_target == expected;

    // One-time capture of live script context/arg0 for evidence only. No direct
    // native call here (invoker queue is the execution path).
    let mut did_capture = false;
    if is_target && BP_HITS.fetch_add(1, Ordering::SeqCst) == 0 {
        let args_ptr = unsafe { read_u64(native_ctx_ptr) }.unwrap_or(0) as *mut u64;
        let arg0 = if !args_ptr.is_null() && is_readable(args_ptr as usize, 8) { unsafe { std::ptr::read_volatile(args_ptr) } } else { 0 };
        CAPTURED_SCRIPT_CTX.store(script_ctx as u64, Ordering::SeqCst);
        CAPTURED_ARG0.store(arg0, Ordering::SeqCst);
        CAPTURED_READY.store(true, Ordering::SeqCst);
        did_capture = true;
        let _ = arg0;
    }

        // Logging after work (minimal). No file logging on non-target hits except rare drains.
        if drained > 0 || did_capture {
            let msg = if did_capture {
                format!("e2e:veh target_hit drained={drained} rip={rip:#x} rva={target_rva:#x} script_ctx={:?}", script_ctx)
            } else {
                format!("e2e:veh drained={drained} rip={rip:#x} rva={target_rva:#x}")
            };
            // Best-effort logging; never let logging break VEH return path.
            let _ = catch_unwind(AssertUnwindSafe(|| log_line(&msg)));
        }
    }));

    IN_VEH.store(false, Ordering::SeqCst);
    EXCEPTION_CONTINUE_EXECUTION
}

unsafe extern "C-unwind" fn cmd_ping(
    _cmd_ctx: *mut c_void,
    _args_ptr: *const u8,
    _args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        log_line("rph:ping pong");
        if out_len >= 4 && !out_ptr.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(b"pong".as_ptr(), out_ptr, 4);
            }
        }
    }));
    0
}

unsafe extern "C-unwind" fn cmd_getter(
    _cmd_ctx: *mut c_void,
    _args_ptr: *const u8,
    _args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let invoke_ptr = HOST_INVOKE_NATIVE.load(Ordering::SeqCst);
        let host_ctx = HOST_CTX.load(Ordering::SeqCst) as *mut c_void;
        if invoke_ptr == 0 || host_ctx.is_null() {
            log_line("rph:getter not-ready (no invoke_native host api)");
            return 2i32;
        }
        let mut arg0: u64 = CAPTURED_ARG0.load(Ordering::SeqCst);
        let mut ret: u64 = 0;
        let f: InvokeNativeFn = unsafe { std::mem::transmute(invoke_ptr as usize) };
        // script_ctx null => VM-thread drain uses live captured context.
        let code = unsafe {
            f(
                host_ctx,
                GTA6_NATIVE_GETTER_RVA,
                core::ptr::null_mut(),
                (&mut arg0) as *mut u64,
                1,
                (&mut ret) as *mut u64,
                1,
                15000,
            )
        };
        if code == 0 && ret == 1 {
            log_line("sentinel_getter ret=1");
        } else {
            log_line(&format!("rph:getter invoke_failed code={code} ret={ret}"));
        }
        if out_len >= 8 && !out_ptr.is_null() {
            unsafe { std::ptr::copy_nonoverlapping(ret.to_le_bytes().as_ptr(), out_ptr, 8); }
        }
        if code == 0 && ret == 1 { 0 } else { code }
    }));
    match result {
        Ok(code) => code,
        Err(_) => {
            log_line("rph:getter panicked");
            -99
        }
    }
}

unsafe extern "C-unwind" fn cmd_getters(
    _cmd_ctx: *mut c_void,
    _args_ptr: *const u8,
    _args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let invoke_ptr = HOST_INVOKE_NATIVE.load(Ordering::SeqCst);
        let host_ctx = HOST_CTX.load(Ordering::SeqCst) as *mut c_void;
        if invoke_ptr == 0 || host_ctx.is_null() {
            log_line("rph:getters not-ready (no invoke_native host api)");
            return 2i32;
        }
        let f: InvokeNativeFn = unsafe { std::mem::transmute(invoke_ptr as usize) };
        let targets: [(u32, &str); 4] = [
            (0x03E85810, "dword"),
            (0x03E857D0, "dword"),
            (0x03E85700, "dword"),
            (0x03E85740, "f32bits"),
        ];
        let mut all_ok = true;
        for (rva, kind) in targets {
            let mut ret: u64 = 0;
            let code = unsafe {
                f(
                    host_ctx,
                    rva,
                    core::ptr::null_mut(),
                    core::ptr::null(),
                    0,
                    (&mut ret) as *mut u64,
                    1,
                    15000,
                )
            };
            log_line(&format!("sentinel_getter rva=0x{rva:08x} kind={kind} code={code} ret_qword=0x{ret:016x} ret_lo32=0x{:08x}", (ret as u32)));
            if code != 0 {
                all_ok = false;
                log_line(&format!("sentinel_getters STOP rva=0x{rva:08x} code={code} (no blind retry)"));
                break;
            }
        }
        if all_ok {
            log_line("sentinel_getters ok=1 count=4");
        }
        if out_len >= 1 && !out_ptr.is_null() {
            unsafe { *out_ptr = if all_ok { b'1' } else { b'0' }; }
        }
        if all_ok { 0 } else { 1 }
    }));
    match result {
        Ok(code) => code,
        Err(_) => {
            log_line("rph:getters panicked");
            -99
        }
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn looks_like_title(base: usize) -> bool {
    if !is_readable(base, 0x200) { return false; }
    let mz = unsafe { std::ptr::read_volatile(base as *const u16) };
    if mz != 0x5A4D { return false; }
    let e_lfanew = unsafe { std::ptr::read_volatile((base + 0x3c) as *const u32) } as usize;
    if e_lfanew > 0x1000 { return false; }
    let pe_off = base + e_lfanew;
    if !is_readable(pe_off, 8) { return false; }
    let sig = unsafe { std::ptr::read_volatile(pe_off as *const u32) };
    if sig != 0x0000_4550 { return false; }
    let size_off = pe_off + 4 + 20 + 56;
    if !is_readable(size_off, 4) { return false; }
    let size_of_image = unsafe { std::ptr::read_volatile(size_off as *const u32) } as usize;
    size_of_image == 0xb06d000
}

fn find_title_module_by_hash() -> Option<(usize, String)> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32};
    let pid = unsafe { GetCurrentProcessId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE { return None; }
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
    let mut ok = unsafe { Module32FirstW(snap, &mut entry) } != 0;
    let needle = "b99f876b74d4a77f".to_ascii_lowercase();
    let mut found: Option<(usize, String)> = None;
    while ok {
        let name = wide_to_string(&entry.szModule);
        let exe_path = wide_to_string(&entry.szExePath);
        let hay = format!("{} {}", name.to_ascii_lowercase(), exe_path.to_ascii_lowercase());
        if hay.contains(&needle) {
            let base = entry.modBaseAddr as usize;
            let pe_ok = looks_like_title(base);
            log_line(&format!("e2e:module_match name='{}' path='{}' base={base:#x} mod_size={:#x} pe_ok={pe_ok}", name, exe_path, entry.modBaseSize));
            if pe_ok { found = Some((base, exe_path)); break; }
        }
        ok = unsafe { Module32NextW(snap, &mut entry) } != 0;
    }
    unsafe { CloseHandle(snap) };
    found
}

fn resolve_actual_base(preferred: usize) -> usize {
    if preferred != 0 && looks_like_title(preferred) { return preferred; }
    if let Some((b, p)) = find_title_module_by_hash() {
        log_line(&format!("e2e:actual_base_from_module_scan={b:#x} path='{p}' (preferred={preferred:#x})"));
        return b;
    }
    let mut addr: usize = 0x10000;
    let max_addr: usize = 0x7FFF_FFFF_F000;
    while addr < max_addr {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { VirtualQuery(addr as *const c_void, &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
        if ok == 0 { break; }
        let base = mbi.BaseAddress as usize;
        let size = mbi.RegionSize;
        if mbi.State == MEM_COMMIT && (mbi.Protect & PAGE_GUARD) == 0 && mbi.Protect != PAGE_NOACCESS && looks_like_title(base) {
            log_line(&format!("e2e:actual_base_from_scan={base:#x} (preferred={preferred:#x})"));
            return base;
        }
        let next = base.saturating_add(size);
        if next <= addr { addr = addr.saturating_add(0x1000); } else { addr = next; }
    }
    preferred
}

fn remove_veh_if_present() {
    let h = VEH_HANDLE.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe { RemoveVectoredExceptionHandler(h as *mut c_void) };
        log_line("e2e:veh_removed");
    }
}

fn probe_thread() {
    ensure_log_file();
    let preferred_base = TITLE_BASE.load(Ordering::SeqCst) as usize;
    log_line(&format!(
        "e2e:probe_start pid={} tid={} preferred_title_base={preferred_base:#x} native_call_rva={NATIVE_CALL_RVA:#x} target_getter_rva={GTA6_NATIVE_GETTER_RVA:#x}",
        unsafe { GetCurrentProcessId() },
        unsafe { GetCurrentThreadId() }
    ));

    let title_base = resolve_actual_base(preferred_base);
    TITLE_BASE.store(title_base as u64, Ordering::SeqCst);
    log_line(&format!("e2e:using_title_base={title_base:#x} (preferred={preferred_base:#x})"));

    if title_base == 0 {
        log_line("e2e:error title_base is zero");
        return;
    }

    let native_base_addr = title_base + NATIVE_BASE_RVA;
    let deadline = Instant::now() + Duration::from_secs(15 * 60);
    let mut native_base: u64 = 0;
    while Instant::now() < deadline && !STOP.load(Ordering::SeqCst) {
        if let Some(v) = unsafe { read_u64(native_base_addr) } {
            if v != 0 {
                native_base = v;
                log_line(&format!("e2e:native_base_decoded addr={native_base_addr:#x} value={native_base:#x}"));
                break;
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
    if native_base == 0 {
        log_line("e2e:error native_base never decoded (timeout/stop)");
        return;
    }

    let delay_secs: u64 = 75;
    log_line(&format!("e2e:waiting {delay_secs}s before BP install (post-native-base decode)"));
    let delay_deadline = Instant::now() + Duration::from_secs(delay_secs);
    while Instant::now() < delay_deadline {
        if STOP.load(Ordering::SeqCst) {
            log_line("e2e:stop requested during delay");
            return;
        }
        thread::sleep(Duration::from_millis(250));
    }
    if STOP.load(Ordering::SeqCst) { return; }

    let bp = (title_base as u64).wrapping_add(NATIVE_CALL_RVA);
    BP_ADDR.store(bp, Ordering::SeqCst);
    let veh = unsafe { AddVectoredExceptionHandler(1, Some(veh_handler)) };
    VEH_HANDLE.store(veh as u64, Ordering::SeqCst);
    log_line(&format!("e2e:veh_installed handle={:?} bp={bp:#x}", veh));
    install_bp_on_threads(bp);

    while !STOP.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(250));
    }

    // Teardown: clear BP first, then remove VEH.
    BP_ADDR.store(0, Ordering::SeqCst);
    clear_bp_on_threads();
    remove_veh_if_present();
    let hits = BP_HITS.load(Ordering::SeqCst);
    log_line(&format!("e2e:probe_stopped hits={hits} native_base={native_base:#x} title_base={title_base:#x}"));
}

unsafe extern "C" fn on_load(host: *const HostApiV1) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        ensure_log_file();
        let h = match read_host_api_v1(host) {
            Ok(h) => h,
            Err(_) => {
                log_line("e2e:on_load ERROR invalid host api");
                return -2;
            }
        };
        with_host_log(|slot| {
            *slot = Some(HostState { log: h.log, ctx: h.ctx });
        });
        TITLE_BASE.store(h.title_base as u64, Ordering::SeqCst);
        HOST_CTX.store(h.ctx as u64, Ordering::SeqCst);
        let nc = h.native_call_readonly.map(|f| f as usize as u64).unwrap_or(0);
        HOST_NATIVE_CALL.store(nc, Ordering::SeqCst);
        let inv = h.invoke_native.map(|f| f as usize as u64).unwrap_or(0);
        HOST_INVOKE_NATIVE.store(inv, Ordering::SeqCst);
        let drain = h.drain_native_invokes.map(|f| f as usize as u64).unwrap_or(0);
        HOST_DRAIN_NATIVE_INVOKES.store(drain, Ordering::SeqCst);

        let hash_hex = format!(
            "{:02x}{:02x}{:02x}{:02x}...",
            h.original_hash[0], h.original_hash[1], h.original_hash[2], h.original_hash[3]
        );
        log_line(&format!(
            "e2e:on_load title_base={:#x} title_path_len={} hash_prefix={} native_call_readonly_present={} native_call_readonly_ptr={:#x} host_ctx={:?}",
            h.title_base,
            h.title_path_len,
            hash_hex,
            h.native_call_readonly.is_some(),
            nc,
            h.ctx
        ));

        if let Some(reg) = h.register_command {
            let mut ping_h: CommandHandle = 0;
            let name = b"sentinel_ping";
            let rc = reg(h.ctx, name.as_ptr(), name.len(), Some(cmd_ping), core::ptr::null_mut(), &mut ping_h);
            log_line(&format!("e2e:register_command sentinel_ping rc={rc} handle={ping_h}"));

            let mut get_h: CommandHandle = 0;
            let name2 = b"sentinel_getter";
            let rc2 = reg(h.ctx, name2.as_ptr(), name2.len(), Some(cmd_getter), core::ptr::null_mut(), &mut get_h);
            log_line(&format!("e2e:register_command sentinel_getter rc={rc2} handle={get_h}"));

            let mut gets_h: CommandHandle = 0;
            let name3 = b"sentinel_getters";
            let rc3 = reg(h.ctx, name3.as_ptr(), name3.len(), Some(cmd_getters), core::ptr::null_mut(), &mut gets_h);
            log_line(&format!("e2e:register_command sentinel_getters rc={rc3} handle={gets_h}"));
        } else {
            log_line("e2e:register_command unavailable (host has no register_command)");
        }

        if STARTED.swap(true, Ordering::SeqCst) {
            log_line("e2e:on_load already started");
            return 0;
        }
        STOP.store(false, Ordering::SeqCst);
        match thread::Builder::new().name("sentinel-e2e".into()).spawn(|| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                probe_thread();
            }));
        }) {
            Ok(jh) => {
                match PROBE_JOIN.lock() {
                    Ok(mut g) => *g = Some(jh),
                    Err(p) => *p.into_inner() = Some(jh),
                }
                log_line("e2e:probe_thread spawned");
            }
            Err(e) => {
                log_line(&format!("e2e:probe_thread spawn failed: {e}"));
                STARTED.store(false, Ordering::SeqCst);
            }
        }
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
        log_line(&format!("e2e:unload reason={reason} hits={}", BP_HITS.load(Ordering::SeqCst)));
        // Stop probe thread and wait for it (VEH/BP teardown happens there).
        STOP.store(true, Ordering::SeqCst);
        BP_ADDR.store(0, Ordering::SeqCst);
        let jh = match PROBE_JOIN.lock() {
            Ok(mut g) => g.take(),
            Err(p) => p.into_inner().take(),
        };
        if let Some(jh) = jh {
            let _ = jh.join();
        }
        // Ensure VEH removed if probe never installed/removed it.
        remove_veh_if_present();
        clear_bp_on_threads();

        // Clear host pointers so no stale callback can use them.
        HOST_CTX.store(0, Ordering::SeqCst);
        HOST_NATIVE_CALL.store(0, Ordering::SeqCst);
        HOST_INVOKE_NATIVE.store(0, Ordering::SeqCst);
        HOST_DRAIN_NATIVE_INVOKES.store(0, Ordering::SeqCst);
        CAPTURED_SCRIPT_CTX.store(0, Ordering::SeqCst);
        CAPTURED_ARG0.store(0, Ordering::SeqCst);
        CAPTURED_READY.store(false, Ordering::SeqCst);

        with_host_log(|h| *h = None);
        with_log_file(|g| *g = None);
        0i32
    })) {
        Ok(code) => code,
        Err(_) => -99,
    }
}

static NAME: &[u8] = b"sentinel-plugin-e2e\0";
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


