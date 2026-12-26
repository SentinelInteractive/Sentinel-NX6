//! Asset-free HostApiV1 sink. Its boxed context and table outlive the CLR.
//!
//! The table storage is a full [`HostApiV3`], but `MockHost::new` still
//! advertises only the original 128-byte V1 prefix and `with_native` only
//! the 168-byte V2 prefix. The console tail is published solely by the
//! explicit synthetic injection (`with_console` /
//! `with_native_and_console`), never by default: this standalone runner
//! has no in-game menu, so an absent console service (Unsupported) is the
//! honest default state. The synthetic console bridge below is a bounded
//! in-memory fixture queue with its own serviced open state; it does not
//! claim to be a live menu.
#[path = "native.rs"]
pub mod native;

use native::{
    NativeBridge, SyntheticCallbackFault, SyntheticEntity, SyntheticNativeConfig, call_native_v1,
    cancel_native_v1, poll_native_v1,
};
use sentinel_plugin_abi::managed_native::NativeCallStatus;
use sentinel_plugin_abi::{
    CONSOLE_HOST_EXTENSION_VERSION_V1, HostApiV1, HostApiV2, HostApiV3,
    NATIVE_HOST_EXTENSION_VERSION_V1, host_api_v1_prefix, host_api_v2_prefix, host_api_v3_prefix,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
};

/// Log sink context retained by the CLR for the process lifetime. The
/// optional one-shot failed-load trigger owns an `Arc` clone of the native
/// bridge, so firing it from the log callback never borrows `MockHost`.
#[derive(Default)]
struct LogState {
    messages: Mutex<Vec<String>>,
    failed_load_trigger: Mutex<Option<Arc<NativeBridge>>>,
    failed_load_trigger_fires: AtomicU64,
}

const FAILED_LOAD_THROW_LOG: &str = "fixture failed_load throw";

/// Bounds for the synthetic console fixture queue. These mirror the
/// production `console_io` bounds (128 entries, 64 KiB retained, one
/// 4096-byte line) without depending on the plugin-host crate.
const SYNTHETIC_CONSOLE_MAX_LINE_BYTES: usize = 4096;
const SYNTHETIC_CONSOLE_MAX_ENTRIES: usize = 128;
const SYNTHETIC_CONSOLE_MAX_BYTES: usize = 64 * 1024;

/// One queued synthetic console request, in arrival order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntheticConsoleRequest {
    Print(String),
    Open(bool),
}

impl SyntheticConsoleRequest {
    fn bytes(&self) -> usize {
        match self {
            SyntheticConsoleRequest::Print(text) => text.len(),
            SyntheticConsoleRequest::Open(_) => 0,
        }
    }
}

#[derive(Default)]
struct SyntheticConsoleState {
    requests: VecDeque<SyntheticConsoleRequest>,
    bytes: usize,
    open: bool,
    prints: u64,
    open_requests: u64,
    rejected_prints: u64,
}

/// Synthetic-only console service for the optional HostApiV3 tail.
///
/// `print` truncates at a UTF-8 char boundary to one bounded line and
/// queues it, evicting the first Print only beyond the entry/byte bounds
/// (producers outrunning the consumer keep the newest output, matching
/// the production queue). `request_open` only queues, coalescing away
/// any earlier queued Open so the latest survives a Print flood; the
/// published open state changes exclusively in
/// [`SyntheticConsoleBridge::service`],
/// which stands in for the menu thread applying drained requests in
/// order. `is_open` therefore reports a real state of this fixture:
/// the last serviced request, initially closed.
pub struct SyntheticConsoleBridge {
    state: Mutex<SyntheticConsoleState>,
}

impl Default for SyntheticConsoleBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticConsoleBridge {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SyntheticConsoleState::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SyntheticConsoleState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push(state: &mut SyntheticConsoleState, request: SyntheticConsoleRequest) {
        // Mirror production console_io: a new Open coalesces away any
        // earlier queued Open, and capacity/byte eviction removes the
        // first Print only, preserving the latest Open under flood.
        if matches!(request, SyntheticConsoleRequest::Open(_)) {
            state
                .requests
                .retain(|entry| !matches!(entry, SyntheticConsoleRequest::Open(_)));
        }
        let cost = request.bytes();
        while state.requests.len() >= SYNTHETIC_CONSOLE_MAX_ENTRIES
            || state.bytes.saturating_add(cost) > SYNTHETIC_CONSOLE_MAX_BYTES
        {
            let Some(index) = state
                .requests
                .iter()
                .position(|entry| matches!(entry, SyntheticConsoleRequest::Print(_)))
            else {
                break;
            };
            let old = state.requests.remove(index).expect("located print");
            state.bytes -= old.bytes();
        }
        state.bytes += cost;
        state.requests.push_back(request);
    }

    pub fn print(&self, text: &str) {
        let mut end = text.len().min(SYNTHETIC_CONSOLE_MAX_LINE_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut state = self.lock();
        state.prints = state.prints.saturating_add(1);
        Self::push(
            &mut state,
            SyntheticConsoleRequest::Print(text[..end].to_owned()),
        );
    }

    pub fn request_open(&self, open: bool) -> bool {
        let mut state = self.lock();
        state.open_requests = state.open_requests.saturating_add(1);
        Self::push(&mut state, SyntheticConsoleRequest::Open(open));
        true
    }

    pub fn is_open(&self) -> bool {
        self.lock().open
    }

    /// Snapshot of queued requests without applying or draining them.
    pub fn pending(&self) -> Vec<SyntheticConsoleRequest> {
        self.lock().requests.iter().cloned().collect()
    }

    /// Drain the queue, applying Open requests in order (the synthetic
    /// stand-in for the host UI thread), and return what was drained.
    pub fn service(&self) -> Vec<SyntheticConsoleRequest> {
        let mut state = self.lock();
        let drained: Vec<SyntheticConsoleRequest> = state.requests.drain(..).collect();
        state.bytes = 0;
        for request in &drained {
            if let SyntheticConsoleRequest::Open(open) = request {
                state.open = *open;
            }
        }
        drained
    }

    pub fn prints(&self) -> u64 {
        self.lock().prints
    }

    pub fn open_requests(&self) -> u64 {
        self.lock().open_requests
    }

    pub fn rejected_prints(&self) -> u64 {
        self.lock().rejected_prints
    }
}

fn synthetic_console_reject(bridge: &SyntheticConsoleBridge) {
    let mut state = bridge.lock();
    state.rejected_prints = state.rejected_prints.saturating_add(1);
}

/// # Safety
/// Context must be a live `SyntheticConsoleBridge`; the message buffer
/// must be readable for `length` bytes (or null only when length is zero)
/// and is borrowed only for the call.
pub unsafe extern "system" fn synthetic_console_print(
    ctx: *mut c_void,
    ptr: *const u8,
    len: usize,
) -> i32 {
    if ctx.is_null() {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let bridge = unsafe { &*ctx.cast::<SyntheticConsoleBridge>() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        if len > SYNTHETIC_CONSOLE_MAX_LINE_BYTES {
            synthetic_console_reject(bridge);
            return NativeCallStatus::InvalidArgument as i32;
        }
        if len == 0 {
            bridge.print("");
            return NativeCallStatus::Ok as i32;
        }
        if ptr.is_null() {
            synthetic_console_reject(bridge);
            return NativeCallStatus::InvalidArgument as i32;
        }
        let bytes = std::slice::from_raw_parts(ptr, len);
        let Ok(text) = std::str::from_utf8(bytes) else {
            synthetic_console_reject(bridge);
            return NativeCallStatus::InvalidArgument as i32;
        };
        // Multiline output is accepted; rendering owns line splitting.
        bridge.print(text);
        NativeCallStatus::Ok as i32
    }));
    result.unwrap_or(NativeCallStatus::Fault as i32)
}

/// # Safety
/// Context must be a live `SyntheticConsoleBridge`; `out_is_open` must be
/// writable for one byte when non-null.
pub unsafe extern "system" fn synthetic_console_is_open(
    ctx: *mut c_void,
    out_is_open: *mut u8,
) -> i32 {
    if ctx.is_null() || out_is_open.is_null() {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let bridge = unsafe { &*ctx.cast::<SyntheticConsoleBridge>() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bridge.is_open()));
    match result {
        Ok(open) => unsafe {
            *out_is_open = open as u8;
            NativeCallStatus::Ok as i32
        },
        Err(_) => NativeCallStatus::Fault as i32,
    }
}

/// # Safety
/// Context must be a live `SyntheticConsoleBridge`. No pointers are
/// dereferenced beyond the context.
pub unsafe extern "system" fn synthetic_console_request_open(ctx: *mut c_void, open: u8) -> i32 {
    if ctx.is_null() || open > 1 {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let bridge = unsafe { &*ctx.cast::<SyntheticConsoleBridge>() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bridge.request_open(open == 1)
    }));
    match result {
        Ok(true) => NativeCallStatus::Ok as i32,
        Ok(false) => NativeCallStatus::BadState as i32,
        Err(_) => NativeCallStatus::Fault as i32,
    }
}

pub struct MockHost {
    api: Box<HostApiV3>,
    state: Box<LogState>,
    native: Arc<NativeBridge>,
    console: Arc<SyntheticConsoleBridge>,
}
impl Default for MockHost {
    fn default() -> Self {
        Self::new()
    }
}
impl MockHost {
    pub fn new() -> Self {
        let mut state = Box::new(LogState::default());
        let api = Box::new(HostApiV3 {
            v2: HostApiV2 {
                v1: HostApiV1 {
                    version: 1,
                    prefix_size: host_api_v1_prefix(),
                    log: Some(log),
                    ctx: (&mut *state as *mut LogState).cast(),
                    title_base: 0,
                    title_path_ptr: std::ptr::null(),
                    title_path_len: 0,
                    original_hash: [0x53; 32],
                    native_call_readonly: None,
                    register_command: None,
                    unregister_command: None,
                    execute_command: None,
                    invoke_native: None,
                    drain_native_invokes: None,
                },
                native_version: NATIVE_HOST_EXTENSION_VERSION_V1,
                native_size: host_api_v2_prefix(),
                native_ctx: std::ptr::null_mut(),
                call_native: None,
                poll_native: None,
                cancel_native: None,
            },
            console_version: CONSOLE_HOST_EXTENSION_VERSION_V1,
            console_size: host_api_v3_prefix(),
            console_ctx: std::ptr::null_mut(),
            console_print: None,
            console_is_open: None,
            console_request_open: None,
        });
        Self {
            api,
            state,
            native: Arc::new(NativeBridge::disabled([0x53; 32], 0)),
            console: Arc::new(SyntheticConsoleBridge::new()),
        }
    }
    /// Explicit fixture injection; the default D1/D2 table still publishes only
    /// its original 128-byte prefix and no native callback capability.
    pub fn with_native(config: SyntheticNativeConfig) -> Result<Self, NativeCallStatus> {
        let mut host = Self::new();
        host.native = Arc::new(NativeBridge::synthetic(config)?);
        host.api.v2.v1.prefix_size = host_api_v2_prefix();
        host.api.v2.native_ctx = Arc::as_ptr(&host.native).cast_mut().cast();
        host.api.v2.call_native = Some(call_native_v1);
        host.api.v2.poll_native = Some(poll_native_v1);
        host.api.v2.cancel_native = Some(cancel_native_v1);
        Ok(host)
    }
    /// Explicit synthetic console injection. Publishes the full 208-byte
    /// HostApiV3 prefix with the synthetic console callbacks; the native
    /// tail stays unpublished (prefix gating is independent per tail).
    pub fn with_console() -> Self {
        let mut host = Self::new();
        host.publish_console();
        host
    }
    /// Explicit synthetic injection of both the native fixture tail and
    /// the synthetic console tail.
    pub fn with_native_and_console(
        config: SyntheticNativeConfig,
    ) -> Result<Self, NativeCallStatus> {
        let mut host = Self::with_native(config)?;
        host.publish_console();
        Ok(host)
    }
    fn publish_console(&mut self) {
        self.api.v2.v1.prefix_size = host_api_v3_prefix();
        self.api.console_ctx = Arc::as_ptr(&self.console).cast_mut().cast();
        self.api.console_print = Some(synthetic_console_print);
        self.api.console_is_open = Some(synthetic_console_is_open);
        self.api.console_request_open = Some(synthetic_console_request_open);
    }
    pub fn api(&self) -> *const HostApiV1 {
        &self.api.v2.v1
    }
    pub fn native_api(&self) -> *const HostApiV2 {
        &self.api.v2
    }
    pub fn console_api(&self) -> *const HostApiV3 {
        &*self.api
    }
    pub fn native_bridge(&self) -> &NativeBridge {
        &*self.native
    }
    pub fn console_bridge(&self) -> &SyntheticConsoleBridge {
        &*self.console
    }
    /// The synthetic fixture's serviced open state (not a live menu).
    pub fn console_open(&self) -> bool {
        self.console.is_open()
    }
    /// Drain queued synthetic console requests, applying Open requests in
    /// order, and return them for evidence.
    pub fn service_console_requests(&self) -> Vec<SyntheticConsoleRequest> {
        self.console.service()
    }
    pub fn advance_native(&self, elapsed: Duration) -> NativeCallStatus {
        self.native.advance(elapsed)
    }
    /// Arm one synthetic callback corruption (callback path only). The CLR
    /// runner sets this once per process before starting the backend.
    pub fn set_callback_fault(&self, fault: SyntheticCallbackFault) -> NativeCallStatus {
        self.native.set_callback_fault(fault)
    }
    pub fn clear_callback_fault(&self) -> NativeCallStatus {
        self.native.clear_callback_fault()
    }
    pub fn callback_fault(&self) -> Option<SyntheticCallbackFault> {
        self.native.callback_fault()
    }
    pub fn callback_fault_injections(&self) -> u64 {
        self.native.callback_fault_injections()
    }
    /// Arm the one-shot failed-load log trigger. The next log line
    /// containing `fixture failed_load throw` synchronously advances the
    /// owned native bridge by zero duration (starting any queued creator)
    /// on the logging thread, outside the log mutex; the hook is consumed
    /// by that first matching line. Returns false if already armed.
    /// Arm after `with_native` so the hook owns the synthetic bridge.
    pub fn arm_failed_load_throw_trigger(&self) -> bool {
        let mut slot = self.state.failed_load_trigger.lock().unwrap();
        if slot.is_some() {
            return false;
        }
        *slot = Some(Arc::clone(&self.native));
        true
    }
    pub fn failed_load_trigger_fires(&self) -> u64 {
        self.state.failed_load_trigger_fires.load(Ordering::Relaxed)
    }
    pub fn entities(&self) -> Option<Vec<SyntheticEntity>> {
        self.native.entities()
    }
    pub fn set_prefix(&mut self, prefix: u32) {
        self.api.v2.v1.prefix_size = prefix;
    }
    pub fn set_hash(&mut self, hash: [u8; 32]) {
        self.api.v2.v1.original_hash = hash;
    }
    pub fn messages(&self) -> Vec<String> {
        self.state.messages.lock().unwrap().clone()
    }
}
unsafe extern "C" fn log(ctx: *mut c_void, ptr: *const u8, len: usize) {
    let _ = std::panic::catch_unwind(|| {
        if ctx.is_null() || ptr.is_null() || len > 4096 {
            return;
        }
        let copied = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
        let Ok(text) = String::from_utf8(copied) else {
            return;
        };
        if text.chars().any(char::is_control) {
            return;
        }
        let state = unsafe { &*ctx.cast::<LogState>() };
        let is_failed_load_throw = text.contains(FAILED_LOAD_THROW_LOG);
        if let Ok(mut lines) = state.messages.lock() {
            if lines.len() < 256
                && lines.iter().map(String::len).sum::<usize>() + text.len() <= 65536
            {
                println!("native-log {text}");
                lines.push(text);
            }
        }
        // One-shot trigger, fired synchronously on the logging thread but
        // outside the log mutex: take the owned bridge out of its slot
        // (dropping the slot guard) before advancing it by zero duration.
        let trigger = if is_failed_load_throw {
            match state.failed_load_trigger.lock() {
                Ok(mut slot) => slot.take(),
                Err(_) => None,
            }
        } else {
            None
        };
        if let Some(native) = trigger {
            state
                .failed_load_trigger_fires
                .fetch_add(1, Ordering::Relaxed);
            let _ = native.advance(Duration::ZERO);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_plugin_abi::{AbiError, HOST_API_V3_SIZE, read_host_api_v3};
    #[test]
    fn copies_valid_utf8_and_rejects_malformed() {
        let host = MockHost::new();
        unsafe {
            log(host.api.v2.v1.ctx, b"hello".as_ptr(), 5);
            log(host.api.v2.v1.ctx, [0xff].as_ptr(), 1);
        }
        assert_eq!(host.messages(), vec!["hello"]);
    }
    #[test]
    fn bounds_before_dereference() {
        let host = MockHost::new();
        unsafe {
            log(host.api.v2.v1.ctx, 1usize as *const u8, 4097);
        }
        assert!(host.messages().is_empty());
    }
    #[test]
    fn rejects_trace_forgery() {
        let host = MockHost::new();
        unsafe {
            log(host.api.v2.v1.ctx, b"fake\npass".as_ptr(), 9);
        }
        assert!(host.messages().is_empty());
    }
    #[test]
    fn callback_fault_passthrough_arms_clears_and_reports() {
        let host = MockHost::with_native(SyntheticNativeConfig::default()).unwrap();
        assert_eq!(host.callback_fault(), None);
        assert_eq!(
            host.set_callback_fault(SyntheticCallbackFault::CompletionWrongSize),
            NativeCallStatus::Ok
        );
        assert_eq!(
            host.callback_fault(),
            Some(SyntheticCallbackFault::CompletionWrongSize)
        );
        assert!(host.native_bridge().stats().unwrap().callback_fault_armed);
        assert_eq!(host.callback_fault_injections(), 0);
        assert_eq!(host.clear_callback_fault(), NativeCallStatus::Ok);
        assert_eq!(host.callback_fault(), None);
        assert!(host.entities().unwrap().is_empty());
    }
    #[test]
    fn failed_load_trigger_is_one_shot_and_only_on_matching_log() {
        let host = MockHost::with_native(SyntheticNativeConfig::default()).unwrap();
        assert!(host.arm_failed_load_throw_trigger());
        assert!(!host.arm_failed_load_throw_trigger());
        unsafe {
            log(host.api.v2.v1.ctx, b"fixture other".as_ptr(), 13);
        }
        assert_eq!(host.failed_load_trigger_fires(), 0);
        unsafe {
            log(
                host.api.v2.v1.ctx,
                b"fixture failed_load throw state=Pending status=0".as_ptr(),
                48,
            );
        }
        assert_eq!(host.failed_load_trigger_fires(), 1);
        unsafe {
            log(
                host.api.v2.v1.ctx,
                b"fixture failed_load throw state=Pending status=0".as_ptr(),
                48,
            );
        }
        assert_eq!(host.failed_load_trigger_fires(), 1);
    }
    #[test]
    fn default_and_native_hosts_do_not_publish_console_tail() {
        // Default publishes the 128-byte V1 prefix; with_native the 168-byte
        // V2 prefix. Both must fail the V3 reader before tail access and
        // neither may expose console callbacks.
        assert_eq!(
            unsafe { read_host_api_v3(MockHost::new().api()) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: host_api_v1_prefix(),
                need: HOST_API_V3_SIZE as u32
            })
        );
        assert_eq!(
            unsafe {
                read_host_api_v3(
                    MockHost::with_native(SyntheticNativeConfig::default())
                        .unwrap()
                        .api(),
                )
            }
            .err(),
            Some(AbiError::PrefixTooSmall {
                got: host_api_v2_prefix(),
                need: HOST_API_V3_SIZE as u32
            })
        );
    }
    #[test]
    fn synthetic_console_tail_roundtrips_through_callbacks() {
        use sentinel_plugin_abi::HostApiV3;
        let host = MockHost::with_console();
        let api: HostApiV3 = unsafe { read_host_api_v3(host.api()) }.expect("console tail");
        assert_eq!(api.v2.v1.prefix_size, HOST_API_V3_SIZE as u32);
        assert!(
            api.v2.call_native.is_none(),
            "console injection must not enable native"
        );
        let ctx = api.console_ctx;
        let print = api.console_print.expect("print callback");
        assert_eq!(
            unsafe { print(ctx, b"hello".as_ptr(), 5) },
            NativeCallStatus::Ok as i32
        );
        assert_eq!(
            unsafe { print(ctx, b"line1\nline2".as_ptr(), 11) },
            NativeCallStatus::Ok as i32
        );
        assert_eq!(
            unsafe { print(ctx, [0xff].as_ptr(), 1) },
            NativeCallStatus::InvalidArgument as i32
        );
        assert_eq!(
            unsafe { print(ctx, b"x".as_ptr(), SYNTHETIC_CONSOLE_MAX_LINE_BYTES + 1) },
            NativeCallStatus::InvalidArgument as i32
        );
        assert_eq!(host.console_bridge().rejected_prints(), 2);
        // Queued open does not change serviced state until service().
        let request_open = api.console_request_open.expect("request_open callback");
        assert_eq!(
            unsafe { request_open(ctx, 2) },
            NativeCallStatus::InvalidArgument as i32
        );
        assert_eq!(unsafe { request_open(ctx, 1) }, NativeCallStatus::Ok as i32);
        let is_open = api.console_is_open.expect("is_open callback");
        let mut out = 0xAA_u8;
        assert_eq!(
            unsafe { is_open(ctx, &mut out) },
            NativeCallStatus::Ok as i32
        );
        assert_eq!(out, 0, "queued request must not publish open state");
        assert!(!host.console_open());
        let drained = host.service_console_requests();
        assert_eq!(
            drained,
            vec![
                SyntheticConsoleRequest::Print("hello".to_owned()),
                SyntheticConsoleRequest::Print("line1\nline2".to_owned()),
                SyntheticConsoleRequest::Open(true),
            ]
        );
        assert!(host.console_open());
        assert_eq!(
            unsafe { is_open(ctx, &mut out) },
            NativeCallStatus::Ok as i32
        );
        assert_eq!(out, 1);
        assert_eq!(unsafe { request_open(ctx, 0) }, NativeCallStatus::Ok as i32);
        let _ = host.service_console_requests();
        assert!(!host.console_open());
    }
    #[test]
    fn synthetic_console_queue_is_bounded_and_keeps_newest() {
        let host = MockHost::with_console();
        let bridge = host.console_bridge();
        let big = "x".repeat(SYNTHETIC_CONSOLE_MAX_LINE_BYTES);
        for _ in 0..(SYNTHETIC_CONSOLE_MAX_ENTRIES * 2) {
            bridge.print(&big);
        }
        let pending = bridge.pending();
        assert!(pending.len() <= SYNTHETIC_CONSOLE_MAX_ENTRIES);
        let total: usize = pending.iter().map(SyntheticConsoleRequest::bytes).sum();
        assert!(total <= SYNTHETIC_CONSOLE_MAX_BYTES);
        // A later Open coalesces away the earlier queued Open.
        bridge.request_open(true);
        bridge.request_open(false);
        let pending = bridge.pending();
        assert_eq!(
            pending
                .iter()
                .filter(|r| matches!(r, SyntheticConsoleRequest::Open(_)))
                .count(),
            1
        );
        assert_eq!(pending.last(), Some(&SyntheticConsoleRequest::Open(false)));
        // A Print flood evicts Prints only; the latest Open survives.
        for _ in 0..(SYNTHETIC_CONSOLE_MAX_ENTRIES * 2) {
            bridge.print(&big);
        }
        assert!(
            bridge
                .pending()
                .contains(&SyntheticConsoleRequest::Open(false))
        );
        let drained = bridge.service();
        assert!(drained.contains(&SyntheticConsoleRequest::Open(false)));
        assert!(!bridge.is_open());
    }
    #[test]
    fn native_and_console_tails_are_independently_readable() {
        let host = MockHost::with_native_and_console(SyntheticNativeConfig::default()).unwrap();
        let api = unsafe { read_host_api_v3(host.api()) }.expect("console tail");
        assert!(api.console_print.is_some());
        assert!(
            api.v2.call_native.is_some(),
            "native tail must survive console injection"
        );
        assert!(unsafe { sentinel_plugin_abi::read_host_api_v2(host.api()) }.is_ok());
    }
}
