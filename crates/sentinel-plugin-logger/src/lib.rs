use core::ffi::c_char;
use sentinel_plugin_abi::{logger_api_v1_prefix, read_host_api_v1, HostApiV1, LoggerApiV1};
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

static HOST: Mutex<Option<HostState>> = Mutex::new(None);
static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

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

unsafe extern "C" fn on_load(host: *const HostApiV1) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        let h = match read_host_api_v1(host) {
            Ok(h) => h,
            Err(_) => return -2,
        };
        // h is fully validated (prefix covers full v1) before field reads.
        with_host(
            |slot| {
                *slot = Some(HostState { log: h.log, ctx: h.ctx });
            },
            (),
        );
        if let Ok(path) = std::env::var("SENTINEL_PLUGIN_LOG_PATH") {
            if !path.is_empty() {
                if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
                    with_log_file(|g| *g = Some(f), ());
                }
            }
        }
        let hash_hex = format!(
            "{:02x}{:02x}{:02x}{:02x}",
            h.original_hash[0], h.original_hash[1], h.original_hash[2], h.original_hash[3]
        );
        log_line(&format!("logger:load base={:#x} hash_prefix={hash_hex}", h.title_base));
        0i32
    }));
    match result {
        Ok(code) => code,
        Err(_) => -99,
    }
}

unsafe extern "C" fn on_tick(frame: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        log_line(&format!("logger:tick frame={frame}"));
        0i32
    })) {
        Ok(code) => code,
        Err(_) => -99,
    }
}

unsafe extern "C" fn on_present(frame: u64, host_present_returned: u8) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        if let Ok(ms) = std::env::var("SENTINEL_LOGGER_BLOCK_PRESENT_MS") {
            if let Ok(ms) = ms.parse::<u64>() {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
        }
        log_line(&format!(
            "logger:present frame={frame} host_present_returned={host_present_returned}"
        ));
        0i32
    })) {
        Ok(code) => code,
        Err(_) => -99,
    }
}

unsafe extern "C" fn on_unload(reason: u32) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        log_line(&format!("logger:unload reason={reason}"));
        with_host(|h| *h = None, ());
        with_log_file(|g| *g = None, ());
        0i32
    })) {
        Ok(code) => code,
        Err(_) => -99,
    }
}

static NAME: &[u8] = b"sentinel-plugin-logger\0";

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
