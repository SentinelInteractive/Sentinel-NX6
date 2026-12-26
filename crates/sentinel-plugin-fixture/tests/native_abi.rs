//! G0 native-ABI evidence for the `sentinel-plugin-abi` readers
//! (`read_host_api_v1` / `read_logger_api_v1`), exercised directly.
//!
//! Boundary contract for every pointer passed in this file:
//!
//! - Every non-null pointer is readable for at least `ABI_HEADER_BYTES`
//!   (8) bytes. In fact, every allocation here is at least
//!   `size_of::<T>()` bytes (rejected-prefix cases included), so the
//!   readers' header read is always in-bounds. Shorter-than-header
//!   allocations are never passed.
//! - `null` is the only sub-header input used, and both readers check
//!   for null before touching any memory.
//! - No OS guard-page or page-edge probe is claimed: nothing here
//!   places an allocation at a page boundary, and nothing evidences
//!   behaviour for pointers with fewer than `ABI_HEADER_BYTES`
//!   readable bytes. That boundary is a precondition, not a result.
//! - Poison bytes (`0xAA` / `0xBB`) appear only beyond the table or
//!   past the header on rejected prefixes. Test code never
//!   materializes poison as typed values or function pointers, and on
//!   reject paths the readers return before copying the table body.
//!   Unchanged poison proves absence of writes, not absence of reads.
//! - No invalid function-pointer values are constructed anywhere:
//!   every callback slot holds either `None` or a real local stub fn
//!   item defined below.
//! - Name pointers are NUL-terminated Rust C-string literals. The
//!   only null name pointer is the explicit `MissingRequired` case.
//!
//! Scope: the two `sentinel-plugin-abi` reader functions only. No
//! host loader, invoker, command registry, PE mapping, or external
//! DLL is involved; the callbacks are local counting stubs that the
//! readers must never call. Each test checks its own callback counts;
//! the snapshot test also calls every stub to check that the counters work.

use sentinel_plugin_abi::{
    ABI_HEADER_BYTES, ABI_VERSION_V1, AbiError, HOST_API_V1_SIZE, HostApiV1, LOGGER_API_V1_SIZE,
    LoggerApiV1, host_api_v1_prefix, logger_api_v1_prefix, read_host_api_v1, read_logger_api_v1,
};
use std::cell::Cell;
use std::ffi::c_void;

/// Synthetic-only title base value. Deliberately not any real target
/// base; it exists so snapshot equality is observable.
const SYNTHETIC_TITLE_BASE: usize = 0x1800_0000;
const POISON_A: u8 = 0xAA;
const POISON_B: u8 = 0xBB;

// ---------------------------------------------------------------------
// Counting stubs. These are real fn items with valid signatures. The
// readers under test must never call them; one dedicated test calls
// them directly (with arguments the stubs ignore) to prove the
// counters are live.
// ---------------------------------------------------------------------

thread_local! {
    static CALLBACK_CALLS: Cell<[usize; 6]> = const { Cell::new([0; 6]) };
}

enum Callback {
    HostLog,
    InvokeNative,
    Load,
    Tick,
    Present,
    Unload,
}

fn record_callback(callback: Callback) {
    CALLBACK_CALLS.with(|counts| {
        let mut next = counts.get();
        next[callback as usize] += 1;
        counts.set(next);
    });
}

fn callback_counts() -> [usize; 6] {
    CALLBACK_CALLS.with(Cell::get)
}

struct NoCallbackCalls([usize; 6]);

impl NoCallbackCalls {
    fn new() -> Self {
        Self(callback_counts())
    }
}

impl Drop for NoCallbackCalls {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_eq!(callback_counts(), self.0, "ABI reader invoked a callback");
        }
    }
}

unsafe extern "C" fn stub_host_log(_ctx: *mut c_void, _msg_ptr: *const u8, _msg_len: usize) {
    record_callback(Callback::HostLog);
}

unsafe extern "C" fn stub_invoke_native(
    _host_ctx: *mut c_void,
    _target_rva: u32,
    _script_ctx: *mut c_void,
    _args_ptr: *const u64,
    _arg_count: u32,
    _out_ret: *mut u64,
    _ret_count: u32,
    _timeout_ms: u32,
) -> i32 {
    record_callback(Callback::InvokeNative);
    0
}

unsafe extern "C" fn stub_on_load(_host: *const HostApiV1) -> i32 {
    record_callback(Callback::Load);
    0
}

unsafe extern "C" fn stub_on_tick(_frame: u64) -> i32 {
    record_callback(Callback::Tick);
    0
}

unsafe extern "C" fn stub_on_present(_frame: u64, _host_present_returned: u8) -> i32 {
    record_callback(Callback::Present);
    0
}

unsafe extern "C" fn stub_on_unload(_reason: u32) -> i32 {
    record_callback(Callback::Unload);
    0
}

fn synthetic_hash() -> [u8; 32] {
    let mut hash = [0u8; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = 0xA0 + index as u8;
    }
    hash
}

/// A fully valid host table except for the caller-chosen `version`
/// and `prefix_size`. `ctx` / `title_path_ptr` are caller-owned
/// sentinels; the readers copy pointer values without dereferencing
/// them, and the caller keeps the sentinels alive for the read.
fn host_table(
    ctx: *mut c_void,
    title_path_ptr: *const u16,
    version: u32,
    prefix_size: u32,
) -> HostApiV1 {
    HostApiV1 {
        version,
        prefix_size,
        log: Some(stub_host_log),
        ctx,
        title_base: SYNTHETIC_TITLE_BASE,
        title_path_ptr,
        title_path_len: 3,
        original_hash: synthetic_hash(),
        native_call_readonly: None,
        register_command: None,
        unregister_command: None,
        execute_command: None,
        invoke_native: Some(stub_invoke_native),
        drain_native_invokes: None,
    }
}

/// A fully valid logger table except for the caller-chosen `version`
/// and `prefix_size`. All four callbacks are present; the name is a
/// NUL-terminated C-string literal.
fn logger_table(version: u32, prefix_size: u32) -> LoggerApiV1 {
    LoggerApiV1 {
        version,
        prefix_size,
        name: c"sentinel-plugin-fixture-synthetic".as_ptr(),
        on_load: Some(stub_on_load),
        on_tick: Some(stub_on_tick),
        on_present: Some(stub_on_present),
        on_unload: Some(stub_on_unload),
    }
}

fn assert_host_snapshot(got: &HostApiV1, want: &HostApiV1) {
    assert_eq!(got.version, want.version);
    assert_eq!(got.prefix_size, want.prefix_size);
    assert_eq!(
        got.log.map(|callback| callback as usize),
        want.log.map(|callback| callback as usize)
    );
    assert_eq!(got.ctx as usize, want.ctx as usize);
    assert_eq!(got.title_base, want.title_base);
    assert_eq!(got.title_path_ptr as usize, want.title_path_ptr as usize);
    assert_eq!(got.title_path_len, want.title_path_len);
    assert_eq!(got.original_hash, want.original_hash);
    assert_eq!(
        got.native_call_readonly.map(|callback| callback as usize),
        want.native_call_readonly.map(|callback| callback as usize)
    );
    assert_eq!(
        got.register_command.map(|callback| callback as usize),
        want.register_command.map(|callback| callback as usize)
    );
    assert_eq!(
        got.unregister_command.map(|callback| callback as usize),
        want.unregister_command.map(|callback| callback as usize)
    );
    assert_eq!(
        got.execute_command.map(|callback| callback as usize),
        want.execute_command.map(|callback| callback as usize)
    );
    assert_eq!(
        got.invoke_native.map(|callback| callback as usize),
        want.invoke_native.map(|callback| callback as usize)
    );
    assert_eq!(
        got.drain_native_invokes.map(|callback| callback as usize),
        want.drain_native_invokes.map(|callback| callback as usize)
    );
}

fn assert_logger_snapshot(got: &LoggerApiV1, want: &LoggerApiV1) {
    assert_eq!(got.version, want.version);
    assert_eq!(got.prefix_size, want.prefix_size);
    assert_eq!(got.name as usize, want.name as usize);
    assert_eq!(
        got.on_load.map(|callback| callback as usize),
        want.on_load.map(|callback| callback as usize)
    );
    assert_eq!(
        got.on_tick.map(|callback| callback as usize),
        want.on_tick.map(|callback| callback as usize)
    );
    assert_eq!(
        got.on_present.map(|callback| callback as usize),
        want.on_present.map(|callback| callback as usize)
    );
    assert_eq!(
        got.on_unload.map(|callback| callback as usize),
        want.on_unload.map(|callback| callback as usize)
    );
}

/// Byte storage of `size_of::<T>() + tail_len` bytes holding a copy of
/// `value` at offset 0 and `tail_byte` everywhere else. The returned
/// `Vec` owns the allocation; callers keep it alive while passing
/// `storage.as_ptr()` to a reader.
fn full_storage<T>(value: &T, tail_len: usize, tail_byte: u8) -> Vec<u8> {
    debug_assert!(std::mem::size_of::<T>() >= ABI_HEADER_BYTES);
    let mut storage = vec![tail_byte; std::mem::size_of::<T>() + tail_len];
    unsafe {
        std::ptr::copy_nonoverlapping(
            value as *const T as *const u8,
            storage.as_mut_ptr(),
            std::mem::size_of::<T>(),
        );
    }
    storage
}

/// Byte storage of exactly `size_of::<T>()` bytes holding only the
/// 8-byte header (`version` + `prefix_size`) copied from `value`;
/// every byte after the header is poison. Used only on reject paths,
/// where the reader must stop at the header. The allocation is still
/// a full table size, so the header read is in-bounds.
fn header_only_storage<T>(value: &T) -> Vec<u8> {
    let mut storage = vec![POISON_A; std::mem::size_of::<T>()];
    unsafe {
        std::ptr::copy_nonoverlapping(
            value as *const T as *const u8,
            storage.as_mut_ptr(),
            ABI_HEADER_BYTES,
        );
    }
    storage
}

/// Byte storage holding a copy of the (correctly aligned) `value` at
/// a deliberately misaligned offset, with poison before and after
/// the copied bytes. Returns the storage and a pointer to the
/// misaligned table inside it; the caller keeps the storage alive
/// while using the pointer. Moving the `Vec` does not move its heap
/// allocation, so the pointer stays valid while the `Vec` lives.
fn misaligned_storage<T>(value: &T, tail_len: usize) -> (Vec<u8>, *const T) {
    let align = std::mem::align_of::<T>();
    assert!(align > 1, "test tables need a nontrivial alignment");
    let size = std::mem::size_of::<T>();
    let mut storage = vec![POISON_B; align + size + tail_len];
    let base = storage.as_mut_ptr() as usize;
    let aligned_offset = (align - (base % align)) % align;
    let offset = aligned_offset + 1;
    assert!(offset + size + tail_len <= storage.len());
    unsafe {
        std::ptr::copy_nonoverlapping(
            value as *const T as *const u8,
            storage.as_mut_ptr().add(offset),
            size,
        );
    }
    let ptr = unsafe { storage.as_ptr().add(offset) } as *const T;
    assert_eq!(
        (ptr as usize) % align,
        1 % align,
        "pointer must be misaligned"
    );
    (storage, ptr)
}

#[test]
fn null_tables_reject_as_null() {
    let _audit = NoCallbackCalls::new();
    assert!(matches!(
        unsafe { read_host_api_v1(core::ptr::null()) },
        Err(AbiError::Null)
    ));
    assert!(matches!(
        unsafe { read_logger_api_v1(core::ptr::null()) },
        Err(AbiError::Null)
    ));
}

#[test]
fn version_errors_reject_before_prefix_and_copy() {
    let _audit = NoCallbackCalls::new();
    let mut ctx_sentinel = 0xA5u8;
    let ctx = &mut ctx_sentinel as *mut u8 as *mut c_void;
    let title_path_units: [u16; 4] = [0x73, 0x79, 0x6E, 0];
    let title_path_ptr = title_path_units.as_ptr();

    for version in [0, ABI_VERSION_V1 + 1, u32::MAX] {
        // Full-size typed tables: the header is readable, and the
        // version check must fire regardless of the valid prefix.
        let host = host_table(ctx, title_path_ptr, version, host_api_v1_prefix());
        assert!(
            matches!(unsafe { read_host_api_v1(&host as *const HostApiV1) },
                     Err(AbiError::BadVersion(got)) if got == version),
            "host version {version}"
        );
        let logger = logger_table(version, logger_api_v1_prefix());
        assert!(
            matches!(unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) },
                     Err(AbiError::BadVersion(got)) if got == version),
            "logger version {version}"
        );
    }

    // Version is judged before prefix size: a bad version with a
    // zero claimed prefix still reports the version.
    let host = host_table(ctx, title_path_ptr, 2, 0);
    assert!(matches!(
        unsafe { read_host_api_v1(&host as *const HostApiV1) },
        Err(AbiError::BadVersion(2))
    ));
    let logger = logger_table(2, 0);
    assert!(matches!(
        unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) },
        Err(AbiError::BadVersion(2))
    ));
}

#[test]
fn undersized_claimed_prefixes_reject_on_full_allocations() {
    let _audit = NoCallbackCalls::new();
    let mut ctx_sentinel = 0x5Au8;
    let ctx = &mut ctx_sentinel as *mut u8 as *mut c_void;
    let title_path_units: [u16; 4] = [0x73, 0x79, 0x6E, 0];
    let title_path_ptr = title_path_units.as_ptr();

    // Aligned typed tables, fully allocated, claiming less than the
    // full v1 size. Version is valid, so prefix size is the cause.
    for prefix in [0, 4, 7, 8, HOST_API_V1_SIZE as u32 - 1] {
        let host = host_table(ctx, title_path_ptr, ABI_VERSION_V1, prefix);
        assert!(
            matches!(unsafe { read_host_api_v1(&host as *const HostApiV1) },
                     Err(AbiError::PrefixTooSmall { got, need })
                     if got == prefix && need == HOST_API_V1_SIZE as u32),
            "host prefix {prefix}"
        );
    }
    for prefix in [0, 4, 7, 8, LOGGER_API_V1_SIZE as u32 - 1] {
        let logger = logger_table(ABI_VERSION_V1, prefix);
        assert!(
            matches!(unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) },
                     Err(AbiError::PrefixTooSmall { got, need })
                     if got == prefix && need == LOGGER_API_V1_SIZE as u32),
            "logger prefix {prefix}"
        );
    }

    // Same rejection when only the header was copied into a
    // full-size allocation and every later byte is poison: the
    // reader decides from the header alone and never needs the body.
    let host = host_table(ctx, title_path_ptr, ABI_VERSION_V1, 8);
    let storage = header_only_storage(&host);
    assert_eq!(storage.len(), HOST_API_V1_SIZE);
    assert!(
        matches!(unsafe { read_host_api_v1(storage.as_ptr() as *const HostApiV1) },
                 Err(AbiError::PrefixTooSmall { got: 8, need }) if need == HOST_API_V1_SIZE as u32)
    );
    let logger = logger_table(ABI_VERSION_V1, 8);
    let storage = header_only_storage(&logger);
    assert_eq!(storage.len(), LOGGER_API_V1_SIZE);
    assert!(
        matches!(unsafe { read_logger_api_v1(storage.as_ptr() as *const LoggerApiV1) },
                 Err(AbiError::PrefixTooSmall { got: 8, need }) if need == LOGGER_API_V1_SIZE as u32)
    );
}

#[test]
fn full_and_larger_prefixes_accept_and_snapshot_the_copy() {
    let _audit = NoCallbackCalls::new();
    let mut ctx_sentinel = 0x3Cu8;
    let ctx = &mut ctx_sentinel as *mut u8 as *mut c_void;
    let title_path_units: [u16; 4] = [0x73, 0x79, 0x6E, 0];
    let title_path_ptr = title_path_units.as_ptr();

    // Exactly-full prefix, aligned typed table.
    let host = host_table(ctx, title_path_ptr, ABI_VERSION_V1, HOST_API_V1_SIZE as u32);
    let got = unsafe { read_host_api_v1(&host as *const HostApiV1) }.unwrap();
    assert_host_snapshot(&got, &host);
    let logger = logger_table(ABI_VERSION_V1, LOGGER_API_V1_SIZE as u32);
    let got = unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) }.unwrap();
    assert_logger_snapshot(&got.raw, &logger);

    // Larger-than-struct prefixes: the allocation covers every
    // claimed byte, the tail beyond the struct is poison, and the
    // returned snapshot still equals the source table field for
    // field. The poison tail is never interpreted.
    for extra in [1usize, 64] {
        let claimed = HOST_API_V1_SIZE as u32 + extra as u32;
        let host = host_table(ctx, title_path_ptr, ABI_VERSION_V1, claimed);
        let storage = full_storage(&host, extra, POISON_A);
        assert_eq!(storage.len(), claimed as usize);
        let got = unsafe { read_host_api_v1(storage.as_ptr() as *const HostApiV1) }.unwrap();
        assert_host_snapshot(&got, &host);
        assert!(
            storage[HOST_API_V1_SIZE..]
                .iter()
                .all(|byte| *byte == POISON_A),
            "host tail must remain unmodified, extra={extra}"
        );

        let claimed = LOGGER_API_V1_SIZE as u32 + extra as u32;
        let logger = logger_table(ABI_VERSION_V1, claimed);
        let storage = full_storage(&logger, extra, POISON_B);
        assert_eq!(storage.len(), claimed as usize);
        let got = unsafe { read_logger_api_v1(storage.as_ptr() as *const LoggerApiV1) }.unwrap();
        assert_logger_snapshot(&got.raw, &logger);
        assert!(
            storage[LOGGER_API_V1_SIZE..]
                .iter()
                .all(|byte| *byte == POISON_B),
            "logger tail must remain unmodified, extra={extra}"
        );
    }
}

#[test]
fn misaligned_valid_tables_read_through_byte_copy_storage() {
    let _audit = NoCallbackCalls::new();
    let mut ctx_sentinel = 0xC3u8;
    let ctx = &mut ctx_sentinel as *mut u8 as *mut c_void;
    let title_path_units: [u16; 4] = [0x73, 0x79, 0x6E, 0];
    let title_path_ptr = title_path_units.as_ptr();

    // Host: the initial source is a correctly aligned typed value;
    // only its bytes are copied into misaligned storage.
    let host = host_table(ctx, title_path_ptr, ABI_VERSION_V1, host_api_v1_prefix());
    assert_eq!(
        (&host as *const HostApiV1 as usize) % std::mem::align_of::<HostApiV1>(),
        0,
        "initial source must be correctly aligned"
    );
    let (_storage, ptr) = misaligned_storage(&host, 16);
    let got = unsafe { read_host_api_v1(ptr) }.unwrap();
    assert_host_snapshot(&got, &host);

    // Logger: same byte-copy path through misaligned storage.
    let logger = logger_table(ABI_VERSION_V1, logger_api_v1_prefix());
    assert_eq!(
        (&logger as *const LoggerApiV1 as usize) % std::mem::align_of::<LoggerApiV1>(),
        0,
        "initial source must be correctly aligned"
    );
    let (_storage, ptr) = misaligned_storage(&logger, 16);
    let got = unsafe { read_logger_api_v1(ptr) }.unwrap();
    assert_logger_snapshot(&got.raw, &logger);
}

#[test]
fn missing_logger_required_fields_reject_but_optional_may_be_absent() {
    let _audit = NoCallbackCalls::new();
    // Each required field removed in turn, with version and prefix
    // valid, must reject as MissingRequired.
    let mut logger = logger_table(ABI_VERSION_V1, logger_api_v1_prefix());
    logger.name = core::ptr::null();
    assert!(matches!(
        unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) },
        Err(AbiError::MissingRequired)
    ));

    let mut logger = logger_table(ABI_VERSION_V1, logger_api_v1_prefix());
    logger.on_load = None;
    assert!(matches!(
        unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) },
        Err(AbiError::MissingRequired)
    ));

    let mut logger = logger_table(ABI_VERSION_V1, logger_api_v1_prefix());
    logger.on_unload = None;
    assert!(matches!(
        unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) },
        Err(AbiError::MissingRequired)
    ));

    // on_tick / on_present are optional: absent is accepted and the
    // snapshot records exactly that.
    let mut logger = logger_table(ABI_VERSION_V1, logger_api_v1_prefix());
    logger.on_tick = None;
    logger.on_present = None;
    let got = unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) }.unwrap();
    assert_logger_snapshot(&got.raw, &logger);
    assert!(got.raw.on_tick.is_none());
    assert!(got.raw.on_present.is_none());
}

#[test]
fn readers_do_not_invoke_callbacks_and_return_owned_copies() {
    let audit = NoCallbackCalls::new();
    let before = callback_counts();

    let mut ctx_sentinel = 0x96u8;
    let ctx = &mut ctx_sentinel as *mut u8 as *mut c_void;
    let title_path_units: [u16; 4] = [0x73, 0x79, 0x6E, 0];
    let title_path_ptr = title_path_units.as_ptr();

    let mut host = host_table(ctx, title_path_ptr, ABI_VERSION_V1, host_api_v1_prefix());
    let host_got = unsafe { read_host_api_v1(&host as *const HostApiV1) }.unwrap();
    let mut logger = logger_table(ABI_VERSION_V1, logger_api_v1_prefix());
    let logger_got = unsafe { read_logger_api_v1(&logger as *const LoggerApiV1) }.unwrap();

    assert_eq!(callback_counts(), before);

    // Owned-copy semantics: mutating the sources after the read
    // must not disturb the returned snapshots.
    host.title_base = 0xDEAD;
    host.invoke_native = None;
    assert_eq!(host.title_base, 0xDEAD);
    assert!(host.invoke_native.is_none());
    assert_eq!(host_got.title_base, SYNTHETIC_TITLE_BASE);
    assert_eq!(
        host_got.invoke_native.map(|callback| callback as usize),
        Some(stub_invoke_native as *const () as usize)
    );
    logger.on_load = None;
    logger.name = core::ptr::null();
    assert!(logger.on_load.is_none());
    assert!(logger.name.is_null());
    assert_eq!(
        logger_got.raw.on_load.map(|callback| callback as usize),
        Some(stub_on_load as *const () as usize)
    );
    assert!(!logger_got.raw.name.is_null());
    drop(audit);

    // Counter sanity: direct calls to the stubs (which ignore every
    // argument, so nulls are safe for these stubs specifically)
    // increment each counter once on this test's thread.
    let log_fn = host_got.log.unwrap();
    unsafe { log_fn(core::ptr::null_mut(), core::ptr::null(), 0) };
    let invoke_fn = host_got.invoke_native.unwrap();
    unsafe {
        invoke_fn(
            core::ptr::null_mut(),
            0,
            core::ptr::null_mut(),
            core::ptr::null(),
            0,
            core::ptr::null_mut(),
            0,
            0,
        )
    };
    let on_load_fn = logger_got.raw.on_load.unwrap();
    unsafe { on_load_fn(core::ptr::null()) };
    let on_tick_fn = logger_got.raw.on_tick.unwrap();
    unsafe { on_tick_fn(0) };
    let on_present_fn = logger_got.raw.on_present.unwrap();
    unsafe { on_present_fn(0, 0) };
    let on_unload_fn = logger_got.raw.on_unload.unwrap();
    unsafe { on_unload_fn(0) };
    assert_eq!(callback_counts(), before.map(|count| count + 1));
}
