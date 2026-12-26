pub mod commands;
pub use sentinel_plugin::facade;
pub mod invoker;
pub mod fibers;
pub mod managed;
pub mod world;
pub mod spawn;
pub mod native_call;
pub mod native_call_marshal;

#[cfg(test)]
mod command_lifecycle_tests;

use commands::validate_name_bytes;
use sentinel_pe::ImageInfo;
use sentinel_plugin::{
    Event, Owner, PluginApi, PluginContext, PluginRuntime, PresentDispatcher, RegistrationHandle,
    Status, StopReason, TitleDescriptor, POST_PRESENT, VERIFIED_TICK,
};
use sentinel_plugin_abi::{
    read_logger_api_v1, CommandFn, CommandHandle, HostApiV1, LoggerApiV1, ABI_VERSION_V1,
    GTA6_NATIVE_MAX_ARGS, GTA6_NATIVE_MAX_RET,
    HOST_STATUS_INVALID_ARG, HOST_STATUS_OK, HOST_STATUS_PANIC,

};
use sentinel_plugin_abi::managed_native::{readonly_native_candidate_v1, NativeReadonlyCandidateV1};
use std::ffi::{c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use commands::CommandRegistry;
pub use invoker::{InvokeStatus, NativeInvokeQueue};

pub struct HostState {
    pub log_lines: Arc<Mutex<Vec<String>>>,
    pub commands: CommandRegistry,
    pub invoker: NativeInvokeQueue,
    pub fibers: fibers::Scheduler,
}

impl HostState {
    pub fn new() -> Arc<Self> {
        Self::with_commands(CommandRegistry::new())
    }

    fn new_loading() -> Arc<Self> {
        Self::with_commands(CommandRegistry::new_loading())
    }

    fn with_commands(commands: CommandRegistry) -> Arc<Self> {
        Arc::new(Self {
            log_lines: Arc::new(Mutex::new(Vec::new())),
            commands,
            invoker: NativeInvokeQueue::new(),
            fibers: fibers::Scheduler::default(),
        })
    }
}

pub enum PluginHandle {
    InTree(PluginRuntime),
    Native(NativePlugin),
}

impl PluginHandle {
    pub fn execute_command(&self, name: &str, args: &[u8], out: &mut [u8]) -> i32 {
        match self {
            PluginHandle::Native(p) => p.host_state.commands.execute(
                name,
                if args.is_empty() { std::ptr::null() } else { args.as_ptr() },
                args.len(),
                if out.is_empty() { std::ptr::null_mut() } else { out.as_mut_ptr() },
                out.len(),
            ),
            PluginHandle::InTree(_) => sentinel_plugin_abi::HOST_STATUS_NOT_FOUND,
        }
    }

    pub fn command_registered(&self, name: &str) -> bool {
        match self {
            PluginHandle::Native(p) => p.host_state.commands.contains_name(name),
            PluginHandle::InTree(_) => false,
        }
    }

    pub fn logs(&self) -> Vec<String> {
        match self {
            PluginHandle::Native(p) => p.logs(),
            PluginHandle::InTree(_) => Vec::new(),
        }
    }

    pub fn take_logs(&self) -> Vec<String> {
        match self {
            PluginHandle::Native(p) => {
                match p.host_state.log_lines.lock() {
                    Ok(mut g) => std::mem::take(&mut *g),
                    Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
                }
            }
            PluginHandle::InTree(_) => Vec::new(),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            PluginHandle::Native(p) => p.name(),
            PluginHandle::InTree(_) => "sentinel in-tree logger",
        }
    }
}

pub struct NativePlugin {
    module: isize, // HMODULE
    name: String,
    on_tick: Option<unsafe extern "C" fn(frame: u64) -> i32>,
    on_present: Option<unsafe extern "C" fn(frame: u64, host_present_returned: u8) -> i32>,
    on_unload: Option<unsafe extern "C" fn(reason: u32) -> i32>,
    owner: Owner,
    dispatcher: Arc<PresentDispatcher>,
    present_handle: Option<RegistrationHandle>,
    unloaded: bool,
    freed: bool,
    _title_path_wide: Vec<u16>,
    host_state: Arc<HostState>,
}

pub struct NativeLoadError {
    pub message: String,
    retained_plugin: Option<Box<NativePlugin>>,
}

impl NativeLoadError {
    /// A failed load whose cleanup could not finish remains available for retry.
    pub fn retained_plugin(&mut self) -> Option<&mut NativePlugin> {
        self.retained_plugin.as_deref_mut()
    }

    pub fn take_retained_plugin(&mut self) -> Option<NativePlugin> {
        self.retained_plugin.take().map(|plugin| *plugin)
    }
}

impl std::fmt::Debug for NativeLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeLoadError")
            .field("message", &self.message)
            .field("retained_plugin", &self.retained_plugin.is_some())
            .finish()
    }
}

impl std::fmt::Display for NativeLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for NativeLoadError {}

fn err(msg: impl Into<String>) -> NativeLoadError {
    NativeLoadError { message: msg.into(), retained_plugin: None }
}

/// Compatibility view of the retired diagnostic allowlist. Candidate metadata
/// lives in the exact-build ABI catalog; no candidate authorizes execution.
pub const ALLOWED_READONLY_NATIVE_RVAS: &[(u32, u32, u32)] = &[];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeCallError {
    NullArgs,
    NullRet,
    NullScriptCtx,
    BadArgCount,
    BadRetCount,
    TargetNotAllowlisted,
    BadTitleBase,
    Panicked,
    BadSignature,
    WrongThread,
}

fn readonly_signature(
    target_rva: u32,
    arg_count: u32,
    ret_count: u32,
) -> Result<&'static NativeReadonlyCandidateV1, NativeCallError> {
    let Some(candidate) = readonly_native_candidate_v1(target_rva) else {
        return Err(NativeCallError::TargetNotAllowlisted);
    };
    if arg_count > GTA6_NATIVE_MAX_ARGS {
        return Err(NativeCallError::BadArgCount);
    }
    if ret_count > GTA6_NATIVE_MAX_RET {
        return Err(NativeCallError::BadRetCount);
    }
    if arg_count != candidate.argument_count || ret_count != candidate.return_count {
        return Err(NativeCallError::BadSignature);
    }
    Ok(candidate)
}

/// Validate the retired pointer-based request without resolving or calling a
/// title address. V1 carries no independently qualified SHA-256 or activation
/// lease; neither its software thread marker nor a context pointer supplies one.
pub fn call_readonly(
    title_base: usize,
    target_rva: u32,
    script_ctx: *mut c_void,
    args: *mut u64,
    ret: *mut u64,
    arg_count: u32,
    ret_count: u32,
) -> Result<(), NativeCallError> {
    let candidate = readonly_signature(target_rva, arg_count, ret_count)?;
    if title_base == 0 {
        return Err(NativeCallError::BadTitleBase);
    }
    if script_ctx.is_null() {
        return Err(NativeCallError::NullScriptCtx);
    }
    if arg_count > 0 && args.is_null() {
        return Err(NativeCallError::NullArgs);
    }
    if ret_count > 0 && ret.is_null() {
        return Err(NativeCallError::NullRet);
    }

    if !candidate.production_enabled() {
        return Err(NativeCallError::TargetNotAllowlisted);
    }
    // Even a changed catalog flag cannot turn this legacy transport into an
    // authenticated build/context source. There is no title-call branch here.
    Err(NativeCallError::TargetNotAllowlisted)
}

pub unsafe extern "C" fn host_native_call_readonly(
    host_ctx: *mut c_void,
    title_base: usize,
    target_rva: u32,
    script_ctx: *mut c_void,
    args: *mut u64,
    ret: *mut u64,
    arg_count: u32,
    ret_count: u32,
) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(state) = host_state_from_ctx(host_ctx) else {
            return HOST_STATUS_INVALID_ARG;
        };
        if !state.invoker.is_vm_thread() {
            return -13;
        }
        if !script_ctx.is_null() {
            return HOST_STATUS_INVALID_ARG;
        }
        match call_readonly(title_base, target_rva, script_ctx, args, ret, arg_count, ret_count) {
            Ok(()) => 0,
            Err(NativeCallError::TargetNotAllowlisted) => -1,
            Err(NativeCallError::BadTitleBase) => -2,
            Err(NativeCallError::NullScriptCtx) => -3,
            Err(NativeCallError::BadArgCount) => -4,
            Err(NativeCallError::BadRetCount) => -5,
            Err(NativeCallError::NullArgs) => -6,
            Err(NativeCallError::NullRet) => -7,
            Err(NativeCallError::Panicked) => -8,
            Err(NativeCallError::BadSignature) => sentinel_plugin_abi::HOST_STATUS_BAD_SIGNATURE,
            Err(NativeCallError::WrongThread) => sentinel_plugin_abi::HOST_STATUS_WRONG_THREAD,
        }
    }));
    match r {
        Ok(code) => code,
        Err(_) => -99,
    }
}

unsafe fn host_state_from_ctx<'a>(ctx: *mut c_void) -> Option<&'a HostState> {
    if ctx.is_null() {
        return None;
    }
    Some(unsafe { &*(ctx as *const HostState) })
}

pub unsafe extern "C" fn host_register_command(
    host_ctx: *mut c_void,
    name_ptr: *const u8,
    name_len: usize,
    cb: Option<CommandFn>,
    cmd_ctx: *mut c_void,
    out_handle: *mut CommandHandle,
) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(state) = host_state_from_ctx(host_ctx) else {
            return HOST_STATUS_INVALID_ARG;
        };
        if out_handle.is_null() {
            return HOST_STATUS_INVALID_ARG;
        }
        let Some(cb) = cb else {
            return HOST_STATUS_INVALID_ARG;
        };
        let name = match validate_name_bytes(name_ptr, name_len) {
            Ok(n) => n,
            Err(code) => return code,
        };
        match state.commands.register(&name, cb, cmd_ctx) {
            Ok(handle) => {
                *out_handle = handle;
                HOST_STATUS_OK
            }
            Err(code) => code,
        }
    }));
    match r {
        Ok(code) => code,
        Err(_) => HOST_STATUS_PANIC,
    }
}

pub unsafe extern "C" fn host_unregister_command(host_ctx: *mut c_void, handle: CommandHandle) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(state) = host_state_from_ctx(host_ctx) else {
            return HOST_STATUS_INVALID_ARG;
        };
        state.commands.unregister(handle)
    }));
    match r {
        Ok(code) => code,
        Err(_) => HOST_STATUS_PANIC,
    }
}

pub unsafe extern "C" fn host_execute_command(
    host_ctx: *mut c_void,
    name_ptr: *const u8,
    name_len: usize,
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(state) = host_state_from_ctx(host_ctx) else {
            return HOST_STATUS_INVALID_ARG;
        };
        let name = match validate_name_bytes(name_ptr, name_len) {
            Ok(n) => n,
            Err(code) => return code,
        };
        state
            .commands
            .execute(&name, args_ptr, args_len, out_ptr, out_len)
    }));
    match r {
        Ok(code) => code,
        Err(_) => HOST_STATUS_PANIC,
    }
}

pub unsafe extern "C" fn host_invoke_native(
    host_ctx: *mut c_void,
    target_rva: u32,
    script_ctx: *mut c_void,
    args_ptr: *const u64,
    arg_count: u32,
    out_ret: *mut u64,
    ret_count: u32,
    _timeout_ms: u32,
) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(state) = host_state_from_ctx(host_ctx) else {
            return HOST_STATUS_INVALID_ARG;
        };
        if !script_ctx.is_null() {
            return HOST_STATUS_INVALID_ARG;
        }
        if state.invoker.is_vm_thread() {
            return sentinel_plugin_abi::HOST_STATUS_WOULD_DEADLOCK;
        }
        if state.invoker.is_closed() {
            return sentinel_plugin_abi::HOST_STATUS_CANCELLED;
        }
        if arg_count > GTA6_NATIVE_MAX_ARGS || ret_count > GTA6_NATIVE_MAX_RET {
            return sentinel_plugin_abi::HOST_STATUS_BOUNDS;
        }
        if (arg_count > 0 && args_ptr.is_null()) || (ret_count > 0 && out_ret.is_null()) {
            return HOST_STATUS_INVALID_ARG;
        }
        let _candidate = match readonly_signature(target_rva, arg_count, ret_count) {
            Ok(candidate) => candidate,
            Err(error) => return invoker::map_native_err(error),
        };
        // No request is queued without an authenticated execution source. The
        // legacy ABI cannot provide one, including for historical candidates.
        invoker::map_native_err(NativeCallError::TargetNotAllowlisted)
    }));
    match r {
        Ok(code) => code,
        Err(_) => HOST_STATUS_PANIC,
    }
}

pub unsafe extern "C" fn host_drain_native_invokes(
    _host_ctx: *mut c_void,
    _live_script_ctx: *mut c_void,
    _title_base: usize,
) -> u32 {
    // A plugin-provided pointer cannot mint a host context or a VM-thread mark.
    // Retain the V1 callback shape, but retire its diagnostic drain capability.
    0
}

unsafe extern "C" fn host_log_cb(ctx: *mut c_void, msg_ptr: *const u8, msg_len: usize) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        let Some(state) = host_state_from_ctx(ctx) else {
            return;
        };
        if msg_ptr.is_null() {
            return;
        }
        let slice = std::slice::from_raw_parts(msg_ptr, msg_len);
        if let Ok(s) = std::str::from_utf8(slice) {
            match state.log_lines.lock() {
                Ok(mut g) => g.push(s.to_string()),
                Err(poisoned) => poisoned.into_inner().push(s.to_string()),
            }
        }
    }));
}

fn wide(s: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_os_str().encode_wide().collect()
}

pub fn validate_logger_api_ptr(ptr: *const LoggerApiV1) -> Result<LoggerApiV1, String> {
    // Safety: ptr comes from foreign DLL; read_logger_api_v1 bounds reads by version/prefix.
    let view = unsafe { read_logger_api_v1(ptr) }.map_err(|e| format!("{e:?}"))?;
    Ok(view.raw)
}

fn call_plugin_load(
    f: unsafe extern "C" fn(host: *const HostApiV1) -> i32,
    host: &HostApiV1,
) -> Result<(), String> {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe { f(host as *const HostApiV1) }));
    match r {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!("plugin on_load returned {code}")),
        Err(_) => Err("plugin on_load panicked".into()),
    }
}

fn call_plugin_unload(f: unsafe extern "C" fn(reason: u32) -> i32, reason: u32) -> Result<(), String> {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe { f(reason) }));
    match r {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!("plugin on_unload returned {code}")),
        Err(_) => Err("plugin on_unload panicked".into()),
    }
}

fn call_plugin_tick(f: unsafe extern "C" fn(frame: u64) -> i32, frame: u64) -> Status {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe { f(frame) }));
    match r {
        Ok(0) => Status::Ok,
        Ok(_) => Status::CallbackFault,
        Err(_) => Status::CallbackFault,
    }
}

fn call_plugin_present(
    f: unsafe extern "C" fn(frame: u64, host_present_returned: u8) -> i32,
    frame: u64,
    host_present_returned: u8,
) -> Status {
    let r = catch_unwind(AssertUnwindSafe(|| unsafe { f(frame, host_present_returned) }));
    match r {
        Ok(0) => Status::Ok,
        Ok(_) => Status::CallbackFault,
        Err(_) => Status::CallbackFault,
    }
}

impl NativePlugin {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn logs(&self) -> Vec<String> {
        match self.host_state.log_lines.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    pub fn host_state(&self) -> &Arc<HostState> {
        &self.host_state
    }

    /// Call native on_tick through owner admission guard.
    pub fn synthetic_tick(&self, frame: u64) -> Status {
        if self.unloaded || self.owner.is_closed() || sentinel_plugin::process_admission_closed() {
            return Status::Quiescing;
        }
        if !self.owner.enter() {
            return Status::Quiescing;
        }
        let st = match self.host_state.fibers.dispatch(frame, std::time::Instant::now()) {
            Err(status) => status,
            Ok(count) => match self.on_tick {
                Some(f) => call_plugin_tick(f, frame),
                None if count > 0 => Status::Ok,
                None => Status::NotReady,
            },
        };
        self.owner.leave();
        st
    }

    /// Safe unload: close admission, unregister, drain, then call on_unload.
    /// On drain timeout returns Err and retains state (no on_unload, no FreeLibrary).
    pub fn unload(&mut self, reason: u32, timeout: Duration) -> Result<(), String> {
        if self.unloaded {
            return Ok(());
        }
        if self.host_state.commands.in_callback() || self.host_state.invoker.is_vm_thread() {
            return Err("native plugin cannot synchronously unload from its command or VM drain thread".into());
        }
        self.host_state.commands.close_owner();
        // Prevent new native invocations and wake blocked invokers.
        self.host_state.invoker.cancel_all();
        self.host_state.fibers.close();
        self.owner.close();
        match self.host_state.commands.drain_owner(timeout) {
            commands::DrainStatus::Drained => {},
            commands::DrainStatus::TimedOut => {
                return Err("native plugin unload timed out draining command callbacks".into());
            },
            commands::DrainStatus::WouldDeadlock => {
                return Err("native plugin command drain would wait for itself".into());
            },
        }
        if let Some(h) = self.present_handle.take() {
            let st = self.dispatcher.unregister(&self.owner, h, timeout);
            if st == Status::Timeout {
                // keep handle lost (tombstoned) but runtime still in-flight; retain state.
                return Err("native plugin unload timed out waiting for present callback".into());
            }
            // SelfUnregister/NoSuchHandle/AccessDenied/Ok: continue to drain.
        }
        let drain_entries = self.dispatcher.drain_owner_entries(&self.owner, timeout);
        if drain_entries == Status::Timeout {
            return Err("native plugin unload timed out draining dispatcher entries".into());
        }
        let drain_owner = self.owner.drain(timeout);
        if drain_owner == Status::Timeout {
            return Err("native plugin unload timed out draining owner".into());
        }
        if !self.host_state.invoker.wait_idle(timeout) {
            return Err("native plugin unload timed out draining native invocations".into());
        }
        if let Some(f) = self.on_unload {
            call_plugin_unload(f, reason)?;
            self.on_unload = None;
        }
        self.host_state.commands.finish_owner_cleanup()
            .map_err(|error| error.diagnostic)?;
        self.unloaded = true;
        Ok(())
    }

    pub fn free_library(&mut self) {
        if self.freed || self.module == 0 {
            return;
        }
        // Never free while not unloaded; caller must have a successful unload.
        if !self.unloaded {
            return;
        }
        unsafe {
            let _ = windows_sys::Win32::Foundation::FreeLibrary(self.module as _);
        }
        self.module = 0;
        self.freed = true;
    }
}

impl Drop for NativePlugin {
    fn drop(&mut self) {
        if self.unloaded {
            self.free_library();
        } else {
            self.host_state.commands.close_owner();
            self.host_state.invoker.cancel_all();
            self.owner.close();
            // A retained DLL may still hold HostApiV1.ctx/title_path_ptr. Keeping
            // only the module mapped would leave those pointers dangling.
            std::mem::forget(self.host_state.clone());
            std::mem::forget(self.dispatcher.clone());
            std::mem::forget(self.owner.clone());
            std::mem::forget(std::mem::take(&mut self._title_path_wide));
        }
    }
}

fn rollback_failed_load(mut plugin: NativePlugin, cause: String, timeout: Duration) -> NativeLoadError {
    match plugin.unload(1, timeout) {
        Ok(()) => {
            plugin.free_library();
            err(cause)
        },
        Err(cleanup) => NativeLoadError {
            message: format!("{cause}; cleanup retained: {cleanup}"),
            retained_plugin: Some(Box::new(plugin)),
        },
    }
}

pub struct LoadNativeOptions<'a> {
    pub dll_path: &'a Path,
    pub descriptor: &'a TitleDescriptor,
    pub allowed_hashes: &'a [[u8; 32]],
    pub dispatcher: Arc<PresentDispatcher>,
    pub timeout: Duration,
}

pub fn load_native_plugin(opts: LoadNativeOptions<'_>) -> Result<NativePlugin, NativeLoadError> {
    let td_status = opts.descriptor.validate(opts.allowed_hashes);
    if td_status != Status::Ok {
        return Err(err(format!("descriptor/hash rejected: {:?}", td_status)));
    }
    let mut wide_path = wide(opts.dll_path);
    wide_path.push(0);
    let module =
        unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(wide_path.as_ptr()) };
    if module.is_null() {
        return Err(err(format!("LoadLibraryW failed for {}", opts.dll_path.display())));
    }

    let proc = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            module,
            c"sentinel_logger_api_v1".as_ptr() as *const u8,
        )
    };
    let Some(proc) = proc else {
        unsafe { let _ = windows_sys::Win32::Foundation::FreeLibrary(module); }
        return Err(err(format!("missing export sentinel_logger_api_v1 in {}", opts.dll_path.display())));
    };
    let api_fn: unsafe extern "system" fn() -> *const LoggerApiV1 = unsafe { std::mem::transmute(proc) };
    let api_ptr = unsafe { api_fn() };
    let api = match validate_logger_api_ptr(api_ptr) {
        Ok(v) => v,
        Err(e) => {
            unsafe { let _ = windows_sys::Win32::Foundation::FreeLibrary(module); }
            return Err(err(format!("invalid plugin ABI: {e}")));
        }
    };

    let name = unsafe { CStr::from_ptr(api.name) }
        .to_string_lossy()
        .into_owned();

    let host_state = HostState::new_loading();
    let owner = Owner::new();
    let ctx_ptr = Arc::as_ptr(&host_state) as *mut c_void;
    let title_path_wide = wide(&opts.descriptor.original_path);
    let host_api = HostApiV1 {
        version: ABI_VERSION_V1,
        prefix_size: sentinel_plugin_abi::host_api_v1_prefix(),
        log: Some(host_log_cb),
        ctx: ctx_ptr,
        title_base: opts.descriptor.metadata.image_base as usize,
        title_path_ptr: title_path_wide.as_ptr(),
        title_path_len: title_path_wide.len(),
        original_hash: opts.descriptor.original_hash,
        native_call_readonly: Some(host_native_call_readonly),
        register_command: Some(host_register_command),
        unregister_command: Some(host_unregister_command),
        execute_command: Some(host_execute_command),
        invoke_native: Some(host_invoke_native),
        drain_native_invokes: Some(host_drain_native_invokes),
    };

    // Own module, stable host context and command loading state before on_load.
    let mut plugin = NativePlugin {
        module: module as isize,
        name,
        on_tick: api.on_tick,
        on_present: api.on_present,
        on_unload: api.on_unload,
        owner,
        dispatcher: opts.dispatcher,
        present_handle: None,
        unloaded: false,
        freed: false,
        _title_path_wide: title_path_wide,
        host_state,
    };
    let load = api.on_load.expect("validated");
    if let Err(e) = call_plugin_load(load, &host_api) {
        return Err(rollback_failed_load(plugin, e, opts.timeout));
    }

    if let Some(on_present) = api.on_present {
        let cb: Arc<dyn Fn(&Event) -> Status + Send + Sync> = Arc::new(move |e: &Event| {
            let hpr = if e.host_present_returned { 1u8 } else { 0u8 };
            call_plugin_present(on_present, e.frame, hpr)
        });
        match plugin.dispatcher.register(&plugin.owner, cb) {
            Ok(h) => plugin.present_handle = Some(h),
            Err(s) => {
                return Err(rollback_failed_load(plugin,
                    format!("failed to register native present callback: {:?}", s), opts.timeout));
            }
        }
    }
    if let Err(error) = plugin.host_state.commands.publish() {
        return Err(rollback_failed_load(plugin, error.diagnostic, opts.timeout));
    }
    Ok(plugin)
}

fn logger_load(_c: &PluginContext) -> Status { Status::Ok }
fn logger_tick(_c: &PluginContext, _e: &Event) -> Status { Status::Ok }
fn logger_present(_c: &PluginContext, _e: &Event) -> Status { Status::Ok }
fn logger_unload(_c: &PluginContext, _reason: StopReason) -> Status { Status::Ok }

fn logger_api() -> PluginApi {
    PluginApi {
        version: 1,
        prefix_size: std::mem::size_of::<PluginApi>() as u32,
        name: "sentinel in-tree logger",
        required: POST_PRESENT,
        optional: VERIFIED_TICK,
        on_load: Some(logger_load),
        on_tick: Some(logger_tick),
        on_present: Some(logger_present),
        on_unload: Some(logger_unload),
    }
}

pub fn make_descriptor(original_path: PathBuf, original_hash: [u8; 32], metadata: ImageInfo) -> TitleDescriptor {
    TitleDescriptor::new(original_path, original_hash, metadata)
}

pub fn maybe_start_logger(
    enabled: bool,
    descriptor: TitleDescriptor,
    allowed_hashes: &[[u8; 32]],
    dispatcher: Arc<PresentDispatcher>,
) -> Option<PluginRuntime> {
    if !enabled {
        return None;
    }
    match PluginRuntime::start(logger_api(), descriptor, allowed_hashes, dispatcher, Arc::new(())) {
        Ok(runtime) => Some(runtime),
        Err(e) => {
            eprintln!("rph6 plugin logger not started: {e:?}");
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StartPolicy {
    pub enabled: bool,
    pub strict: bool,
}

pub fn start_selected(
    policy: StartPolicy,
    dll_path: Option<&Path>,
    descriptor: TitleDescriptor,
    allowed_hashes: &[[u8; 32]],
    dispatcher: Arc<PresentDispatcher>,
) -> Result<Option<PluginHandle>, NativeLoadError> {
    if !policy.enabled {
        return Ok(None);
    }
    if let Some(dll) = dll_path {
        match load_native_plugin(LoadNativeOptions {
            dll_path: dll,
            descriptor: &descriptor,
            allowed_hashes,
            dispatcher: dispatcher.clone(),
            timeout: Duration::from_secs(5),
        }) {
            Ok(plugin) => {
                eprintln!("rph6 native plugin loaded: {}", plugin.name());
                return Ok(Some(PluginHandle::Native(plugin)));
            }
            Err(e) => {
                if policy.strict {
                    return Err(e);
                }
                eprintln!("rph6 native plugin not started (continuing): {}", e.message);
                return Ok(None);
            }
        }
    }
    Ok(maybe_start_logger(true, descriptor, allowed_hashes, dispatcher).map(PluginHandle::InTree))
}

pub fn stop(handle: Option<PluginHandle>) -> Result<(), String> {
    match handle {
        None => Ok(()),
        Some(PluginHandle::InTree(rt)) => {
            let st = rt.unload(StopReason::TitleReturned, Duration::from_secs(5));
            if st == Status::Timeout {
                // retain state by leaking runtime handle; Drop not implemented for PluginRuntime
                std::mem::forget(rt);
                return Err("in-tree plugin unload timed out; runtime retained".into());
            }
            Ok(())
        }
        Some(PluginHandle::Native(mut p)) => {
            match p.unload(0, Duration::from_secs(5)) {
                Ok(()) => {
                    p.free_library();
                    Ok(())
                }
                Err(e) => {
                    // Do not free on timeout/in-flight.
                    std::mem::forget(p);
                    Err(e)
                }
            }
        }
    }
}




#[cfg(test)]
mod fiber_tests;

pub mod map;
