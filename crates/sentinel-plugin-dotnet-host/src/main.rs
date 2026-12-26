//! Standalone runner for the synthetic managed bridge v1
//! (`managed/ABI.md`).
//!
//! Usage: `sentinel-plugin-dotnet-host <managed output directory> [case]`
//! The case defaults to `happy`.
//!
//! Exit codes: 0 = all assertions passed, 1 = assertion/backend failure,
//! 2 = usage or I/O (preflight) error, 3 = case not executable (the
//! negative fixture assembly is absent; reported, never faked).
//!
//! Backend contract used here (provided by the crate's library):
//! `NetFxBackend::start_with_host(&Path, *const HostApiV1) -> Result<Self, String>`
//! (the path is the bootstrap assembly file), with a caller-owned
//! `MockHost` kept alive for the process lifetime so its native-log
//! messages can be printed as evidence,
//! `load(&mut self, &str) -> Result<u64, LoadError>`,
//! `advance(&self, u64, TickV1) -> (i32, StepResultV1)`,
//! `unload(&self, u64, u32) -> i32`, `inspect(&self, u64, u32) -> i32`.
//! Statuses (ABI.md): Ok=0, Fault=1, Rejected=2, StaleToken=3,
//! RetainedClosed=4, Unloaded=5, CleanupFault=6. Contract version 1.

mod sha256;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use sentinel_plugin_dotnet_host::{MockHost, NetFxBackend, StepResultV1, TickV1};
use sentinel_plugin_dotnet_host::native::{
    NativeBridgeStats, SyntheticCallbackFault, SyntheticEntityKind, SyntheticNativeConfig,
    SyntheticOutcomes, SyntheticPlacement,
};
use sentinel_plugin_abi::managed_native::NativeCallStatus;

const STATUS_OK: i32 = 0;
const STATUS_FAULT: i32 = 1;
const STATUS_REJECTED: i32 = 2;
const STATUS_STALE_TOKEN: i32 = 3;
const STATUS_RETAINED_CLOSED: i32 = 4;
const STATUS_UNLOADED: i32 = 5;
const STATUS_CLEANUP_FAULT: i32 = 6;

const ENTRY_TYPE: &str = "Sentinel.Managed.Fixture.FixturePlugin";
const WRONG_ENTRY_TYPE: &str = "Sentinel.Managed.Fixture.NoSuchPlugin";
const TITLE_IDENTITY: &str = "sentinel-synthetic-v1";
const WRONG_TITLE_IDENTITY: &str = "sentinel-synthetic-v2";

const PLUGIN_ASSEMBLY: &str = "Sentinel.Managed.Fixture.dll";
const CONTRACT_ASSEMBLY: &str = "Sentinel.Managed.Contract.dll";
/// `NetFxBackend::start*` takes the bootstrap assembly file path.
const BOOTSTRAP_ASSEMBLY: &str = sentinel_plugin_dotnet_host::BOOTSTRAP_ASSEMBLY_NAME;
const UNDECLARED_ASSEMBLY: &str = "Sentinel.Managed.Undeclared.dll";
const UNDECLARED_ENTRY_TYPE: &str = "Sentinel.Managed.Undeclared.UndeclaredPlugin";
const UNWRITTEN_STEP_ENTRY_TYPE: &str = "Sentinel.Managed.Fixture.UnwrittenStepPlugin";
const FAILED_LOAD_ENTRY_TYPE: &str = "Sentinel.Managed.Fixture.FailedLoadPlugin";
const FOREIGN_ENTITY_ENTRY_TYPE: &str = "Sentinel.Managed.Fixture.ForeignEntityPlugin";

const FLAG_THROW_TICK: u32 = 1;
const FLAG_BLOCK_TICK: u32 = 2;
const FLAG_CLEANUP_THROW: u32 = 4;
const FLAG_MALFORMED_LOG: u32 = 8;
// World scenario flags; mirror FixturePlugin.cs (Sentinel.Managed.Fixture).
const FLAG_WORLD_MODEL: u32 = 16;
const FLAG_WORLD_SPAWN_PED: u32 = 32;
const FLAG_WORLD_SPAWN_VEHICLE: u32 = 64;
const FLAG_WORLD_SPAWN_TIMEOUT: u32 = 128;
const FLAG_WORLD_SPAWN_CANCEL: u32 = 256;
const FLAG_WORLD_SPAWN_FAILURE: u32 = 512;
const FLAG_WORLD_INVALID_ARGS: u32 = 1024;
const FLAG_WORLD_NO_SERVICE: u32 = 2048;
const FLAG_WORLD_DELETE_ENTITY: u32 = 4096;
const FLAG_WORLD_FAKE_LIFECYCLE: u32 = 8192;
const FLAG_WORLD_FAKE_CANCEL: u32 = 16384;
const FLAG_WORLD_FAKE_MALFORMED: u32 = 32768;
const FLAG_WORLD_NATIVE_FAKE: u32 = 65536;
const FLAG_WORLD_LOG_ONLY_READY: u32 = 131072;
const FLAG_WORLD_CANCEL_AFTER_RECEIPT: u32 = 262144;
const FLAG_WORLD_TIMEOUT_AFTER_RECEIPT: u32 = 524288;
const FLAG_WORLD_DELETE_FAILED: u32 = 1048576;
const FLAG_WORLD_DELETE_CLOSING: u32 = 2097152;
const FLAG_WORLD_NATIVE_HOSTILE: u32 = 4194304;
const FLAG_WORLD_CANCEL_ACTION: u32 = 8388608;
const FLAG_WORLD_DELETE_ACTION: u32 = 16777216;

const MODEL_KEY_SPAWN_PED: u64 = 0x2222_2222_2222_2222;
const MODEL_KEY_SPAWN_VEHICLE: u64 = 0x3333_3333_3333_3333;
const COPIED_SPAWN_PLACEMENT: SyntheticPlacement = SyntheticPlacement {
    x: 1.5, y: 2.5, z: 3.5, heading_degrees: 90.0,
};

const TICK_DELTA_SECONDS: f64 = 0.016;
const UNLOAD_TIMEOUT_MS: u32 = 5000;
const ACTIVE_UNLOAD_TIMEOUT_MS: u32 = 250;

const INSPECT_ACTIVE_COUNT: u32 = 0;
const INSPECT_WEAK_ALIVE: u32 = 1;
const INSPECT_RELEASE_BLOCKED: u32 = 2;
const INSPECT_FIXTURE_TICK_COUNT: u32 = 3;
const INSPECT_CLEANUP_ATTEMPTS: u32 = 4;
const INSPECT_NATIVE_OWNER_CLOSED: u32 = 5;

// ---------------------------------------------------------------------------
// Evidence / assertions
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Evidence {
    passed: u32,
    failed: u32,
    cleanup_tokens: Vec<u64>,
}

impl Evidence {
    fn check_i64(&mut self, name: &str, observed: i64, expected: i64) {
        let ok = observed == expected;
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
        }
        println!("assert {name}: observed={observed} expected={expected} ok={ok}");
    }

    fn check_u64(&mut self, name: &str, observed: u64, expected: u64) {
        let ok = observed == expected;
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
        }
        println!("assert {name}: observed={observed} expected={expected} ok={ok}");
    }

    fn check_bool(&mut self, name: &str, observed: bool, expected: bool) {
        let ok = observed == expected;
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
        }
        println!("assert {name}: observed={observed} expected={expected} ok={ok}");
    }
}

fn finish(case_name: &str, ev: &Evidence) -> ExitCode {
    let (verdict, code) = if ev.failed > 0 {
        ("FAIL", ExitCode::from(1))
    } else {
        ("PASS", ExitCode::SUCCESS)
    };
    println!(
        "RESULT case={case_name} verdict={verdict} assertions_passed={} assertions_failed={}",
        ev.passed, ev.failed
    );
    code
}

// ---------------------------------------------------------------------------
// Case selection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Happy,
    Exception,
    ActiveUnload,
    StaleToken,
    WrongContract,
    WrongHash,
    WrongTitle,
    WrongNativeTitle,
    ShortPrefix,
    UndeclaredDependency,
    BadEntry,
    MalformedLog,
    CleanupThrow,
    UnwrittenStep,
    FailedLoadCleanup,
    WorldForeignEntity,
    WorldModelReady,
    WorldSpawnPedComplete,
    WorldSpawnVehicleComplete,
    WorldSpawnTimeout,
    WorldSpawnCancel,
    WorldSpawnFailure,
    WorldInvalidArgs,
    WorldNoService,
    WorldDeleteEntity,
    WorldFakeLifecycle,
    WorldFakeCancel,
    WorldFakeMalformed,
    WorldNativeFake,
    WorldLogOnlyReady,
    WorldCancelAfterReceipt,
    WorldTimeoutAfterReceipt,
    WorldDeleteFailed,
    WorldDeleteClosing,
    WorldNativeHostile(SyntheticCallbackFault),
}

impl Case {
    fn parse(s: &str) -> Option<Case> {
        Some(match s {
            "happy" => Case::Happy,
            "exception" => Case::Exception,
            "active-unload" => Case::ActiveUnload,
            "stale-token" => Case::StaleToken,
            "wrong-contract" => Case::WrongContract,
            "wrong-hash" => Case::WrongHash,
            "wrong-title" => Case::WrongTitle,
            "wrong-native-title" => Case::WrongNativeTitle,
            "short-prefix" => Case::ShortPrefix,
            "undeclared-dependency" => Case::UndeclaredDependency,
            "bad-entry" => Case::BadEntry,
            "malformed-log" => Case::MalformedLog,
            "cleanup-throw" => Case::CleanupThrow,
            "unwritten-step" => Case::UnwrittenStep,
            "failed-load-cleanup" => Case::FailedLoadCleanup,
            "world-foreign-entity" => Case::WorldForeignEntity,
            "world-model-ready" => Case::WorldModelReady,
            "world-spawn-ped-complete" => Case::WorldSpawnPedComplete,
            "world-spawn-vehicle-complete" => Case::WorldSpawnVehicleComplete,
            "world-spawn-timeout" => Case::WorldSpawnTimeout,
            "world-spawn-cancel" => Case::WorldSpawnCancel,
            "world-spawn-failure" => Case::WorldSpawnFailure,
            "world-invalid-args" => Case::WorldInvalidArgs,
            "world-no-service" => Case::WorldNoService,
            "world-delete-entity" => Case::WorldDeleteEntity,
            "world-fake-lifecycle" => Case::WorldFakeLifecycle,
            "world-fake-cancel" => Case::WorldFakeCancel,
            "world-fake-malformed" => Case::WorldFakeMalformed,
            "world-native-fake" => Case::WorldNativeFake,
            "world-log-only-ready" => Case::WorldLogOnlyReady,
            "world-cancel-after-receipt" => Case::WorldCancelAfterReceipt,
            "world-timeout-after-receipt" => Case::WorldTimeoutAfterReceipt,
            "world-delete-failed" => Case::WorldDeleteFailed,
            "world-delete-closing" => Case::WorldDeleteClosing,
            "world-native-receipt-owner" => Case::WorldNativeHostile(SyntheticCallbackFault::ReceiptWrongOwner),
            "world-native-receipt-status" => Case::WorldNativeHostile(SyntheticCallbackFault::AcceptedReceiptWrongStatus),
            "world-native-receipt-started" => Case::WorldNativeHostile(SyntheticCallbackFault::AcceptedReceiptStartedFlag),
            "world-native-receipt-returns" => Case::WorldNativeHostile(SyntheticCallbackFault::AcceptedReceiptChangedReturns),
            "world-native-completion-size" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionWrongSize),
            "world-native-completion-version" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionWrongVersion),
            "world-native-completion-owner" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionWrongOwner),
            "world-native-completion-request" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionWrongRequest),
            "world-native-completion-status" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionStatusMismatch),
            "world-native-completion-regression" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionPendingRegression),
            "world-native-completion-started" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionClearStarted),
            "world-native-completion-no-entity" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionReadyNoEntity),
            "world-native-completion-half-entity" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionHalfZeroEntity),
            "world-native-completion-returns" => Case::WorldNativeHostile(SyntheticCallbackFault::CompletionReturnShape),
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Case::Happy => "happy",
            Case::Exception => "exception",
            Case::ActiveUnload => "active-unload",
            Case::StaleToken => "stale-token",
            Case::WrongContract => "wrong-contract",
            Case::WrongHash => "wrong-hash",
            Case::WrongTitle => "wrong-title",
            Case::WrongNativeTitle => "wrong-native-title",
            Case::ShortPrefix => "short-prefix",
            Case::UndeclaredDependency => "undeclared-dependency",
            Case::BadEntry => "bad-entry",
            Case::MalformedLog => "malformed-log",
            Case::CleanupThrow => "cleanup-throw",
            Case::UnwrittenStep => "unwritten-step",
            Case::FailedLoadCleanup => "failed-load-cleanup",
            Case::WorldForeignEntity => "world-foreign-entity",
            Case::WorldModelReady => "world-model-ready",
            Case::WorldSpawnPedComplete => "world-spawn-ped-complete",
            Case::WorldSpawnVehicleComplete => "world-spawn-vehicle-complete",
            Case::WorldSpawnTimeout => "world-spawn-timeout",
            Case::WorldSpawnCancel => "world-spawn-cancel",
            Case::WorldSpawnFailure => "world-spawn-failure",
            Case::WorldInvalidArgs => "world-invalid-args",
            Case::WorldNoService => "world-no-service",
            Case::WorldDeleteEntity => "world-delete-entity",
            Case::WorldFakeLifecycle => "world-fake-lifecycle",
            Case::WorldFakeCancel => "world-fake-cancel",
            Case::WorldFakeMalformed => "world-fake-malformed",
            Case::WorldNativeFake => "world-native-fake",
            Case::WorldLogOnlyReady => "world-log-only-ready",
            Case::WorldCancelAfterReceipt => "world-cancel-after-receipt",
            Case::WorldTimeoutAfterReceipt => "world-timeout-after-receipt",
            Case::WorldDeleteFailed => "world-delete-failed",
            Case::WorldDeleteClosing => "world-delete-closing",
            Case::WorldNativeHostile(fault) => match fault {
                SyntheticCallbackFault::ReceiptWrongOwner => "world-native-receipt-owner",
                SyntheticCallbackFault::AcceptedReceiptWrongStatus => "world-native-receipt-status",
                SyntheticCallbackFault::AcceptedReceiptStartedFlag => "world-native-receipt-started",
                SyntheticCallbackFault::AcceptedReceiptChangedReturns => "world-native-receipt-returns",
                SyntheticCallbackFault::CompletionWrongSize => "world-native-completion-size",
                SyntheticCallbackFault::CompletionWrongVersion => "world-native-completion-version",
                SyntheticCallbackFault::CompletionWrongOwner => "world-native-completion-owner",
                SyntheticCallbackFault::CompletionWrongRequest => "world-native-completion-request",
                SyntheticCallbackFault::CompletionStatusMismatch => "world-native-completion-status",
                SyntheticCallbackFault::CompletionPendingRegression => "world-native-completion-regression",
                SyntheticCallbackFault::CompletionClearStarted => "world-native-completion-started",
                SyntheticCallbackFault::CompletionReadyNoEntity => "world-native-completion-no-entity",
                SyntheticCallbackFault::CompletionHalfZeroEntity => "world-native-completion-half-entity",
                SyntheticCallbackFault::CompletionReturnShape => "world-native-completion-returns",
            },
        }
    }

    const ALL: &'static [&'static str] = &[
        "happy",
        "exception",
        "active-unload",
        "stale-token",
        "wrong-contract",
        "wrong-hash",
        "wrong-title",
        "wrong-native-title",
        "short-prefix",
        "undeclared-dependency",
        "bad-entry",
        "malformed-log",
        "cleanup-throw",
        "unwritten-step",
        "failed-load-cleanup",
        "world-foreign-entity",
        "world-model-ready",
        "world-spawn-ped-complete",
        "world-spawn-vehicle-complete",
        "world-spawn-timeout",
        "world-spawn-cancel",
        "world-spawn-failure",
        "world-invalid-args",
        "world-no-service",
        "world-delete-entity",
        "world-fake-lifecycle",
        "world-fake-cancel",
        "world-fake-malformed",
        "world-native-fake",
        "world-log-only-ready",
        "world-cancel-after-receipt",
        "world-timeout-after-receipt",
        "world-delete-failed",
        "world-delete-closing",
        "world-native-receipt-owner",
        "world-native-receipt-status",
        "world-native-receipt-started",
        "world-native-receipt-returns",
        "world-native-completion-size",
        "world-native-completion-version",
        "world-native-completion-owner",
        "world-native-completion-request",
        "world-native-completion-status",
        "world-native-completion-regression",
        "world-native-completion-started",
        "world-native-completion-no-entity",
        "world-native-completion-half-entity",
        "world-native-completion-returns",
    ];

    /// `short-prefix` and `wrong-native-title` are executed against
    /// `NetFxBackend::start_with_host` with a mutated `MockHost` (handled
    /// in `main` before the normal backend start). `undeclared-dependency`
    /// is executable when the negative fixture assembly is present in the
    /// managed output directory and is reported UNSUPPORTED (exit 3) at
    /// preflight when it is absent. Nothing is faked.
    fn is_start_rejection(self) -> bool {
        matches!(self, Case::ShortPrefix | Case::WrongNativeTitle)
    }

    fn uses_native_fixture(self) -> bool {
        matches!(
            self,
            Case::WorldModelReady
                | Case::FailedLoadCleanup
                | Case::WorldForeignEntity
                | Case::WorldSpawnPedComplete
                | Case::WorldSpawnVehicleComplete
                | Case::WorldSpawnTimeout
                | Case::WorldSpawnCancel
                | Case::WorldSpawnFailure
                | Case::WorldLogOnlyReady
                | Case::WorldCancelAfterReceipt
                | Case::WorldTimeoutAfterReceipt
                | Case::WorldDeleteFailed
                | Case::WorldDeleteClosing
                | Case::WorldNativeHostile(_)
                | Case::WorldInvalidArgs
                | Case::WorldNoService
                | Case::WorldDeleteEntity
                | Case::WorldFakeLifecycle
                | Case::WorldFakeCancel
                | Case::WorldFakeMalformed
                | Case::WorldNativeFake
        )
    }
}

// ---------------------------------------------------------------------------
// Request context
// ---------------------------------------------------------------------------

struct Ctx {
    plugin_path: String,
    plugin_sha256: String,
    contract_sha256: String,
    /// Directory holding the discovered fixture/contract assemblies.
    assemblies_dir: PathBuf,
}

impl Ctx {
    /// Six request lines per ABI.md: absolute plugin path, exact entry
    /// type, SHA256(plugin) hex, SHA256(contract) hex, title identity, mode.
    fn request(
        &self,
        plugin_path: &str,
        entry: &str,
        plugin_sha256: &str,
        contract_sha256: &str,
        title: &str,
        mode: &str,
    ) -> String {
        [
            plugin_path,
            entry,
            plugin_sha256,
            contract_sha256,
            title,
            mode,
        ]
        .join("\n")
    }
}

/// Flip the first hex digit so a mutated hash is certainly different.
fn flip_first_hex_digit(hex: &str) -> String {
    let mut chars = hex.chars();
    match chars.next() {
        Some(first) => {
            let flipped = if first == '0' { '1' } else { '0' };
            let mut out = String::with_capacity(hex.len());
            out.push(flipped);
            out.push_str(chars.as_str());
            out
        }
        None => "0".repeat(64),
    }
}

fn tick(index: u64, flags: u32) -> TickV1 {
    TickV1 {
        index,
        delta_seconds: TICK_DELTA_SECONDS,
        flags,
        reserved: 0,
    }
}

// ---------------------------------------------------------------------------
// Backend helpers (all print exact observed statuses as evidence)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadExpect {
    Ok,
    Rejected,
}

fn load_token(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    ev: &mut Evidence,
    label: &str,
    plugin_path: &str,
    entry: &str,
    plugin_sha256: &str,
    contract_sha256: &str,
    title: &str,
    mode: &str,
    expect: LoadExpect,
) -> Option<u64> {
    println!("evidence load.{label}.plugin_path={plugin_path}");
    println!("evidence load.{label}.entry={entry}");
    println!("evidence load.{label}.plugin_sha256={plugin_sha256}");
    println!("evidence load.{label}.contract_sha256={contract_sha256}");
    println!("evidence load.{label}.title={title}");
    println!("evidence load.{label}.mode={mode}");
    let request = ctx.request(
        plugin_path,
        entry,
        plugin_sha256,
        contract_sha256,
        title,
        mode,
    );
    match backend.load(&request) {
        Ok(token) => {
            println!("evidence load.{label}.token={token}");
            ev.check_bool(&format!("load.{label}.token_nonzero"), token != 0, true);
            if expect == LoadExpect::Rejected {
                ev.check_bool(&format!("load.{label}.rejected_as_expected"), false, true);
                let cleanup = backend.unload(token, UNLOAD_TIMEOUT_MS);
                println!(
                    "evidence load.{label}.cleanup_unload_status={cleanup} timeout_ms={UNLOAD_TIMEOUT_MS}"
                );
            }
            Some(token)
        }
        Err(error) => {
            let status = error.status;
            println!("evidence load.{label}.status={status}");
            if let Some(token) = error.cleanup_token {
                println!("evidence load.{label}.cleanup_token={token}");
                ev.check_bool(&format!("load.{label}.cleanup_token_nonzero"), token != 0, true);
                ev.cleanup_tokens.push(token);
            }
            match expect {
                LoadExpect::Ok => {
                    ev.check_bool(&format!("load.{label}.ok_as_expected"), false, true);
                    ev.check_i64(
                        &format!("load.{label}.status"),
                        i64::from(status),
                        i64::from(STATUS_OK),
                    );
                }
                LoadExpect::Rejected => {
                    ev.check_i64(
                        &format!("load.{label}.status"),
                        i64::from(status),
                        i64::from(STATUS_REJECTED),
                    );
                }
            }
            None
        }
    }
}

fn load_ok(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    ev: &mut Evidence,
    label: &str,
    mode: &str,
) -> Option<u64> {
    load_token(
        backend,
        ctx,
        ev,
        label,
        &ctx.plugin_path,
        ENTRY_TYPE,
        &ctx.plugin_sha256,
        &ctx.contract_sha256,
        TITLE_IDENTITY,
        mode,
        LoadExpect::Ok,
    )
}

fn advance_expect(
    backend: &NetFxBackend,
    token: u64,
    index: u64,
    flags: u32,
    ev: &mut Evidence,
    label: &str,
    expected_status: i32,
) -> (i32, StepResultV1) {
    let (returned, result) = backend.advance(token, tick(index, flags));
    println!(
        "evidence advance.{label}.index={index} flags={flags} returned={returned} \
         result_size={} result_status={} result_tick_count={}",
        result.size, result.status, result.tick_count
    );
    ev.check_i64(
        &format!("advance.{label}.returned"),
        i64::from(returned),
        i64::from(expected_status),
    );
    ev.check_i64(
        &format!("advance.{label}.result_status"),
        i64::from(result.status),
        i64::from(expected_status),
    );
    ev.check_u64(
        &format!("advance.{label}.result_size"),
        u64::from(result.size),
        16,
    );
    (returned, result)
}

fn inspect_raw(backend: &NetFxBackend, token: u64, operation: u32) -> i32 {
    backend.inspect(token, operation)
}

fn inspect_expect(
    backend: &NetFxBackend,
    token: u64,
    operation: u32,
    ev: &mut Evidence,
    label: &str,
    expected: i64,
) -> i32 {
    let value = inspect_raw(backend, token, operation);
    println!("evidence inspect.{label}.operation={operation} value={value}");
    ev.check_i64(
        &format!("inspect.{label}.value"),
        i64::from(value),
        expected,
    );
    value
}

/// Poll inspect op1 (weak alive: 0 = dead) until the generation is observed
/// dead or the bounded window expires.
fn poll_weak_dead(backend: &NetFxBackend, token: u64, ev: &mut Evidence, label: &str) {
    let mut last = -1i32;
    let mut tries = 0u32;
    for _ in 0..50 {
        tries += 1;
        last = inspect_raw(backend, token, INSPECT_WEAK_ALIVE);
        if last == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    println!("evidence inspect.{label}.operation={INSPECT_WEAK_ALIVE} final={last} tries={tries}");
    ev.check_i64(&format!("inspect.{label}.weak_dead"), i64::from(last), 0);
}

fn unload_expect(
    backend: &NetFxBackend,
    token: u64,
    timeout_ms: u32,
    ev: &mut Evidence,
    label: &str,
    expected_status: i32,
) -> i32 {
    let status = backend.unload(token, timeout_ms);
    println!("evidence unload.{label}.timeout_ms={timeout_ms} status={status}");
    ev.check_i64(
        &format!("unload.{label}.status"),
        i64::from(status),
        i64::from(expected_status),
    );
    status
}

// ---------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------

fn run_happy(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "happy", "happy") else {
        return;
    };
    inspect_expect(
        backend,
        token,
        INSPECT_ACTIVE_COUNT,
        ev,
        "happy.active_before_ticks",
        0,
    );
    let (_, first) = advance_expect(backend, token, 0, 0, ev, "happy.tick0", STATUS_OK);
    let (_, second) = advance_expect(backend, token, 1, 0, ev, "happy.tick1", STATUS_OK);
    ev.check_u64(
        "advance.happy.tick_count_increment",
        second.tick_count,
        first.tick_count + 1,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_FIXTURE_TICK_COUNT,
        ev,
        "happy.fixture_tick_count",
        2,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_ACTIVE_COUNT,
        ev,
        "happy.active_after_ticks",
        0,
    );
    unload_expect(
        backend,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "happy",
        STATUS_UNLOADED,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        "happy.cleanup_attempts",
        1,
    );
    poll_weak_dead(backend, token, ev, "happy.weak");
}

fn run_exception(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "exception", "throw-tick") else {
        return;
    };
    // One clean tick first, then a flags=1 tick: the fixture throws and the
    // bootstrap must contain it as Fault=1, never cross the boundary.
    advance_expect(backend, token, 0, 0, ev, "exception.tick0", STATUS_OK);
    advance_expect(
        backend,
        token,
        1,
        FLAG_THROW_TICK,
        ev,
        "exception.tick1_throws",
        STATUS_FAULT,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_ACTIVE_COUNT,
        ev,
        "exception.active_after_fault",
        0,
    );
    unload_expect(
        backend,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "exception",
        STATUS_UNLOADED,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        "exception.cleanup_attempts",
        1,
    );
    poll_weak_dead(backend, token, ev, "exception.weak");
}

fn run_malformed_log(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "malformed_log", "malformed-log") else {
        return;
    };
    // flags=8 makes the fixture write a malformed log message (unpaired
    // surrogate, oversized). The bootstrap log sink strictly UTF-8 encodes
    // every write: the malformed text is contained locally, never crosses
    // to native code, and never throws back into the plugin, so the tick
    // completes as a normal yield (Ok=0). Native-log evidence must show the
    // valid tick line and must not contain the malformed message.
    advance_expect(
        backend,
        token,
        0,
        FLAG_MALFORMED_LOG,
        ev,
        "malformed_log.tick0",
        STATUS_OK,
    );
    let messages = mock.messages();
    println!("evidence malformed_log.native_log_count={}", messages.len());
    ev.check_bool(
        "malformed_log.native_log_has_valid_tick_line",
        messages.iter().any(|m| m.contains("fixture tick index=0")),
        true,
    );
    ev.check_bool(
        "malformed_log.native_log_absent_malformed_message",
        messages.iter().any(|m| m.contains("fixture malformed")),
        false,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_ACTIVE_COUNT,
        ev,
        "malformed_log.active_after_tick",
        0,
    );
    unload_expect(
        backend,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "malformed_log",
        STATUS_UNLOADED,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        "malformed_log.cleanup_attempts",
        1,
    );
    poll_weak_dead(backend, token, ev, "malformed_log.weak");
}

fn run_cleanup_throw(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "cleanup_throw", "cleanup-throw") else {
        return;
    };
    // flags=4 arms the fixture's cleanup-throw state; the tick itself is a
    // normal yield and only OnUnload throws.
    advance_expect(
        backend,
        token,
        0,
        FLAG_CLEANUP_THROW,
        ev,
        "cleanup_throw.tick0",
        STATUS_OK,
    );
    unload_expect(
        backend,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "cleanup_throw",
        STATUS_CLEANUP_FAULT,
    );
    inspect_expect(
        backend,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        "cleanup_throw.cleanup_attempts",
        1,
    );
    poll_weak_dead(backend, token, ev, "cleanup_throw.weak");
}

fn run_stale_token(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "stale_token", "happy") else {
        return;
    };
    advance_expect(backend, token, 0, 0, ev, "stale_token.tick0", STATUS_OK);
    unload_expect(
        backend,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "stale_token.first",
        STATUS_UNLOADED,
    );
    // The token is now closed: advance on the finished token reports
    // StaleToken=3, while a repeat unload of the known tombstone is
    // idempotent and returns its terminal result (Unloaded=5 here).
    // StaleToken=3 is reserved for unknown tokens. The rejected advance
    // result record is only recorded (it may be zero-filled).
    let (returned, result) = backend.advance(token, tick(1, 0));
    println!(
        "evidence advance.stale_token.after_unload returned={returned} \
         result_size={} result_status={} result_tick_count={}",
        result.size, result.status, result.tick_count
    );
    ev.check_i64(
        "advance.stale_token.after_unload.returned",
        i64::from(returned),
        i64::from(STATUS_STALE_TOKEN),
    );
    unload_expect(
        backend,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "stale_token.second",
        STATUS_UNLOADED,
    );
    let active = inspect_raw(backend, token, INSPECT_ACTIVE_COUNT);
    println!(
        "evidence inspect.stale_token.active_after_unload.operation={INSPECT_ACTIVE_COUNT} value={active}"
    );
    poll_weak_dead(backend, token, ev, "stale_token.weak");
}

fn run_active_unload(backend: NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let mut backend = backend;
    let Some(token) = load_ok(&mut backend, ctx, ev, "active_unload", "block-tick") else {
        return;
    };
    // Ownership moves into an Arc so the blocked advance runs on its own
    // thread while this thread unloads and releases the latch.
    let host = Arc::new(backend);

    let (tx, rx) = mpsc::channel::<(i32, StepResultV1)>();
    let advance_host = Arc::clone(&host);
    let advance_thread = thread::spawn(move || {
        let out = advance_host.advance(token, tick(0, FLAG_BLOCK_TICK));
        let _ = tx.send(out);
    });
    println!("evidence active_unload.advance_thread=spawned flags={FLAG_BLOCK_TICK}");

    // Wait until the bootstrap reports the blocked tick active.
    let mut active_max = -1i32;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let active = inspect_raw(&host, token, INSPECT_ACTIVE_COUNT);
        active_max = active_max.max(active);
        if active >= 1 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    println!("evidence inspect.active_unload.active_while_blocked value={active_max}");
    ev.check_bool("active_unload.active_observed", active_max >= 1, true);

    // Unload while the tick is still blocked must retain the closed
    // generation, never report a false Unloaded.
    unload_expect(
        &host,
        token,
        ACTIVE_UNLOAD_TIMEOUT_MS,
        ev,
        "active_unload.while_blocked",
        STATUS_RETAINED_CLOSED,
    );
    inspect_expect(
        &host,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        "active_unload.cleanup_attempts_before_release",
        0,
    );

    // Release the latch from a separate thread (inspect op2). The release
    // thread's completion is awaited separately with a finite deadline. A
    // broken Inspect implementation must not wedge the runner indefinitely.
    let release_host = Arc::clone(&host);
    let (release_tx, release_rx) = mpsc::channel::<i32>();
    let release_thread = thread::spawn(move || {
        let value = release_host.inspect(token, INSPECT_RELEASE_BLOCKED);
        let _ = release_tx.send(value);
    });
    println!("evidence active_unload.release_thread=spawned operation={INSPECT_RELEASE_BLOCKED}");

    // The blocked advance must now complete as a normal yield.
    let mut advance_completed = false;
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok((returned, result)) => {
            advance_completed = true;
            println!(
                "evidence advance.active_unload.blocked_tick returned={returned} \
                 result_size={} result_status={} result_tick_count={}",
                result.size, result.status, result.tick_count
            );
            ev.check_i64(
                "advance.active_unload.blocked_tick.returned",
                i64::from(returned),
                i64::from(STATUS_OK),
            );
            ev.check_i64(
                "advance.active_unload.blocked_tick.result_status",
                i64::from(result.status),
                i64::from(STATUS_OK),
            );
            ev.check_u64(
                "advance.active_unload.blocked_tick.result_size",
                u64::from(result.size),
                16,
            );
        }
        Err(err) => {
            println!(
                "evidence advance.active_unload.blocked_tick=timeout_or_disconnected err={err}"
            );
            ev.check_bool("advance.active_unload.blocked_tick_completed", false, true);
        }
    }
    match release_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(value) => {
            println!(
                "evidence inspect.active_unload.release.operation={INSPECT_RELEASE_BLOCKED} value={value}"
            );
            match release_thread.join() {
                Ok(()) => ev.check_bool("active_unload.release_thread_joined", true, true),
                Err(_) => {
                    println!("evidence active_unload.release_thread=panicked_after_result");
                    ev.check_bool("active_unload.release_thread_joined", false, true);
                }
            }
        }
        Err(err) => {
            println!("evidence active_unload.release=timeout_or_disconnected err={err}");
            ev.check_bool("active_unload.release_completed", false, true);
            // Do not join a worker that may be stuck inside the native/managed
            // inspect call. The external case driver owns this process and
            // will terminate this isolated child tree at its deadline.
            return;
        }
    }
    // Join only after the worker has sent its completion result. The advance
    // worker likewise remains detached if its bounded receive timed out.
    if advance_completed {
        let _ = advance_thread.join();
    } else {
        return;
    }

    inspect_expect(
        &host,
        token,
        INSPECT_ACTIVE_COUNT,
        ev,
        "active_unload.active_after_release",
        0,
    );
    unload_expect(
        &host,
        token,
        UNLOAD_TIMEOUT_MS,
        ev,
        "active_unload.after_release",
        STATUS_UNLOADED,
    );
    inspect_expect(
        &host,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        "active_unload.cleanup_attempts",
        1,
    );
    poll_weak_dead(&host, token, ev, "active_unload.weak");
}

fn run_wrong_contract(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let wrong_contract_sha = flip_first_hex_digit(&ctx.contract_sha256);
    let _ = load_token(
        backend,
        ctx,
        ev,
        "wrong_contract",
        &ctx.plugin_path,
        ENTRY_TYPE,
        &ctx.plugin_sha256,
        &wrong_contract_sha,
        TITLE_IDENTITY,
        "happy",
        LoadExpect::Rejected,
    );
}

fn run_wrong_hash(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let wrong_plugin_sha = flip_first_hex_digit(&ctx.plugin_sha256);
    let _ = load_token(
        backend,
        ctx,
        ev,
        "wrong_hash",
        &ctx.plugin_path,
        ENTRY_TYPE,
        &wrong_plugin_sha,
        &ctx.contract_sha256,
        TITLE_IDENTITY,
        "happy",
        LoadExpect::Rejected,
    );
}

fn run_wrong_title(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let _ = load_token(
        backend,
        ctx,
        ev,
        "wrong_title",
        &ctx.plugin_path,
        ENTRY_TYPE,
        &ctx.plugin_sha256,
        &ctx.contract_sha256,
        WRONG_TITLE_IDENTITY,
        "happy",
        LoadExpect::Rejected,
    );
}

fn run_bad_entry(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let _ = load_token(
        backend,
        ctx,
        ev,
        "bad_entry",
        &ctx.plugin_path,
        WRONG_ENTRY_TYPE,
        &ctx.plugin_sha256,
        &ctx.contract_sha256,
        TITLE_IDENTITY,
        "happy",
        LoadExpect::Rejected,
    );
}

/// Negative fixture from `managed/Sentinel.Managed.Undeclared/`: a real
/// plugin assembly (`Sentinel.Managed.Undeclared.dll`, entry
/// `Sentinel.Managed.Undeclared.UndeclaredPlugin`) whose manifest references
/// the undeclared `UndeclaredDependency` assembly and is submitted with its
/// correct plugin SHA-256 and the correct contract SHA-256. The fixture
/// contract expects rejection before the entry type is instantiated or
/// ticked. This is deliberately not faked with an unknown mode string.
fn run_undeclared_dependency(backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence) {
    let undeclared_path = ctx.assemblies_dir.join(UNDECLARED_ASSEMBLY);
    let undeclared_sha = match sha256::sha256_file_hex(&undeclared_path) {
        Ok(s) => s,
        Err(err) => {
            println!("evidence undeclared_dependency.hash_error={err}");
            ev.check_bool("undeclared_dependency.hash_ok", false, true);
            return;
        }
    };
    let _ = load_token(
        backend,
        ctx,
        ev,
        "undeclared_dependency",
        &plain_absolute(&undeclared_path),
        UNDECLARED_ENTRY_TYPE,
        &undeclared_sha,
        &ctx.contract_sha256,
        TITLE_IDENTITY,
        "happy",
        LoadExpect::Rejected,
    );
}

// ---------------------------------------------------------------------------
// World cases (Phase D)
//
// Tick.Flags drive the public World facade through the managed bootstrap
// and the MockHost's explicit synthetic native callbacks. Between ticks,
// the runner advances the synthetic execution phase; polling never does.
// Local null-service and fake-service scenarios still create their own
// PluginContext, even while the host advertises the native callbacks.
// State/status expectations below are the Phase A facade contract
// (managed/ABI.md): Ready/Ok=0 for completed work, TimedOut/-10,
// Cancelled/-11, Failed with a negative status for a backend-chosen
// failure, and Failed/-6 Unsupported for a missing service.
// ---------------------------------------------------------------------------

fn check_log_contains(ev: &mut Evidence, mock: &MockHost, name: &str, needle: &str) {
    let found = mock.messages().iter().any(|m| m.contains(needle));
    println!("evidence log.{name}.found={found} needle={needle}");
    ev.check_bool(name, found, true);
}

fn native_stats(mock: &MockHost, ev: &mut Evidence, label: &str) -> Option<NativeBridgeStats> {
    let stats = mock.native_bridge().stats();
    println!("evidence native.{label}.stats={stats:?}");
    ev.check_bool(&format!("native.{label}.stats_available"), stats.is_some(), true);
    stats
}

fn assert_single_native_spawn(
    mock: &MockHost,
    ev: &mut Evidence,
    label: &str,
    kind: SyntheticEntityKind,
    model_key: u64,
) {
    if let Some(stats) = native_stats(mock, ev, label) {
        ev.check_u64(&format!("native.{label}.creator_starts"), stats.creator_starts, 1);
        ev.check_u64(&format!("native.{label}.task_completions"), stats.task_completions, 1);
        ev.check_u64(&format!("native.{label}.created_entities"), stats.created_entities, 1);
        ev.check_u64(&format!("native.{label}.placement_calls"), stats.placement_calls, 1);
        ev.check_u64(&format!("native.{label}.retained_requests"), stats.retained_requests as u64, 1);
        ev.check_u64(&format!("native.{label}.live_registry_entries"), stats.entities as u64, 1);
    }
    let entities = mock.native_bridge().entities();
    println!("evidence native.{label}.registry={entities:?}");
    ev.check_bool(&format!("native.{label}.registry_available"), entities.is_some(), true);
    if let Some(entities) = entities {
        ev.check_u64(&format!("native.{label}.registry_count"), entities.len() as u64, 1);
        let matching = entities.len() == 1 && entities.iter().all(|entity| {
            entity.owner_generation == mock.native_bridge().owner_generation()
                && entity.owner_generation != 0 && entity.issuance != 0
                && entity.kind == kind && entity.model_key == model_key
                && entity.placement == COPIED_SPAWN_PLACEMENT
        });
        ev.check_bool(&format!("native.{label}.kind_model_placement_issuance"), matching, true);
    }
}

fn assert_native_cleanup(mock: &MockHost, ev: &mut Evidence, label: &str) {
    if let Some(stats) = native_stats(mock, ev, &format!("{label}.after_cleanup")) {
        ev.check_u64(&format!("native.{label}.cleanup.live_entities"), stats.entities as u64, 0);
        ev.check_u64(&format!("native.{label}.cleanup.model_holds"), stats.model_holds, 0);
        ev.check_u64(&format!("native.{label}.cleanup.task_holds"), stats.task_holds, 0);
        ev.check_u64(&format!("native.{label}.cleanup.all_entities_deleted"), stats.deleted_entities, stats.created_entities);
        ev.check_bool(&format!("native.{label}.cleanup.quiescent"), stats.quiescent, true);
    }
}

fn run_world_ticks(
    backend: &NetFxBackend,
    token: u64,
    mock: &MockHost,
    flags: u32,
    ticks: u64,
    ev: &mut Evidence,
    label_prefix: &str,
) {
    for index in 0..ticks {
        if index > 0 {
            // The managed request tracker also has a wall-clock deadline.
            if flags == FLAG_WORLD_SPAWN_TIMEOUT {
                thread::sleep(Duration::from_millis(2));
            }
            let native_status = mock.advance_native(Duration::from_millis(16));
            println!(
                "evidence native.{label_prefix}.tick{index} elapsed_ms=16 status={}",
                native_status as i32
            );
            ev.check_i64(
                &format!("native.{label_prefix}.tick{index}.status"),
                i64::from(native_status as i32),
                i64::from(STATUS_OK),
            );
        }
        advance_expect(
            backend,
            token,
            index,
            flags,
            ev,
            &format!("{label_prefix}.tick{index}"),
            STATUS_OK,
        );
    }
}

fn finish_world_case(
    backend: &NetFxBackend,
    token: u64,
    mock: &MockHost,
    ev: &mut Evidence,
    label: &str,
) {
    inspect_expect(
        backend,
        token,
        INSPECT_ACTIVE_COUNT,
        ev,
        &format!("{label}.active_after_ticks"),
        0,
    );
    let native_receipts = mock.native_bridge().stats().map(|stats| stats.retained_requests);
    println!("evidence native.{label}.retained_requests={native_receipts:?}");
    ev.check_bool(&format!("native.{label}.stats_available"), native_receipts.is_some(), true);
    if native_receipts.is_some_and(|count| count > 0) {
        // The managed backend cannot infer native quiescence from a Ready
        // or Failed completion. Close admission before proving host cleanup.
        unload_expect(
            backend,
            token,
            UNLOAD_TIMEOUT_MS,
            ev,
            &format!("{label}.before_native_close"),
            STATUS_RETAINED_CLOSED,
        );
        advance_expect(backend, token, 100, FLAG_WORLD_SPAWN_PED, ev,
            &format!("{label}.closing_admission"), STATUS_REJECTED);
        let close_status = mock.native_bridge().close_owner();
        println!("evidence native.{label}.close_owner_status={}", close_status as i32);
        ev.check_bool(
            &format!("native.{label}.close_owner_accepted"),
            matches!(close_status, NativeCallStatus::Ok | NativeCallStatus::NotReady),
            true,
        );
        for phase in 0..64 {
            if mock.native_bridge().cleanup_complete() {
                break;
            }
            let status = mock.advance_native(Duration::from_millis(16));
            println!("evidence native.{label}.cleanup_phase={phase} status={}", status as i32);
            ev.check_i64(
                &format!("native.{label}.cleanup_phase{phase}.status"),
                i64::from(status as i32),
                i64::from(STATUS_OK),
            );
        }
        let cleanup_complete = mock.native_bridge().cleanup_complete();
        ev.check_bool(&format!("native.{label}.cleanup_complete"), cleanup_complete, true);
        if cleanup_complete {
            advance_expect(backend, token, 101, FLAG_WORLD_SPAWN_PED, ev,
                &format!("{label}.awaiting_owner_ack_admission"), STATUS_REJECTED);
            inspect_expect(
                backend,
                token,
                INSPECT_NATIVE_OWNER_CLOSED,
                ev,
                &format!("{label}.native_owner_closed"),
                i64::from(STATUS_OK),
            );
            advance_expect(backend, token, 102, FLAG_WORLD_SPAWN_PED, ev,
                &format!("{label}.acknowledged_closed_admission"), STATUS_REJECTED);
        }
    }
    unload_expect(backend, token, UNLOAD_TIMEOUT_MS, ev, label, STATUS_UNLOADED);
    assert_native_cleanup(mock, ev, label);
    inspect_expect(
        backend,
        token,
        INSPECT_CLEANUP_ATTEMPTS,
        ev,
        &format!("{label}.cleanup_attempts"),
        1,
    );
    poll_weak_dead(backend, token, ev, &format!("{label}.weak"));
}

fn run_world_model_ready(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_model_ready", "happy") else {
        return;
    };
    // Tick 0 submits; later ticks poll the retained request once each.
    run_world_ticks(backend, token, mock, FLAG_WORLD_MODEL, 8, ev, "world_model_ready");
    check_log_contains(ev, mock, "world_model_ready.log_submit", "fixture world model submit state=");
    check_log_contains(
        ev,
        mock,
        "world_model_ready.log_readiness_before_not_ready",
        "fixture world model readiness_before ready=False",
    );
    check_log_contains(ev, mock, "world_model_ready.log_poll", "fixture world model poll state=");
    check_log_contains(
        ev,
        mock,
        "world_model_ready.log_readiness_after_ready",
        "fixture world model readiness_after ready=True status=0",
    );
    check_log_contains(
        ev,
        mock,
        "world_model_ready.log_done_ready",
        "fixture world model done state=Ready status=0",
    );
    finish_world_case(backend, token, mock, ev, "world_model_ready");
}

fn run_world_spawn_complete(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    mock: &MockHost,
    ev: &mut Evidence,
    label: &str,
    flags: u32,
    log_tag: &str,
) {
    let Some(token) = load_ok(backend, ctx, ev, label, "happy") else {
        return;
    };
    run_world_ticks(backend, token, mock, flags, 8, ev, label);
    check_log_contains(
        ev,
        mock,
        &format!("{label}.log_submit"),
        &format!("fixture world {log_tag} submit state="),
    );
    check_log_contains(
        ev,
        mock,
        &format!("{label}.log_done_ready"),
        &format!("fixture world {log_tag} done state=Ready status=0"),
    );
    check_log_contains(ev, mock, &format!("{label}.log_entity_valid"), "entityValid=True");
    let (kind, model_key) = if flags == FLAG_WORLD_SPAWN_VEHICLE {
        (SyntheticEntityKind::Vehicle, MODEL_KEY_SPAWN_VEHICLE)
    } else {
        (SyntheticEntityKind::Ped, MODEL_KEY_SPAWN_PED)
    };
    assert_single_native_spawn(mock, ev, label, kind, model_key);
    finish_world_case(backend, token, mock, ev, label);
    if let Some(stats) = mock.native_bridge().stats() {
        ev.check_u64(&format!("native.{label}.cleanup.exactly_one_deletion"), stats.deleted_entities, 1);
    }
}

fn run_world_spawn_timeout(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_spawn_timeout", "happy") else {
        return;
    };
    // The fixture submits with a 1 ms deadline; polling on later ticks
    // must observe the terminal TimedOut/-10 snapshot.
    run_world_ticks(backend, token, mock, FLAG_WORLD_SPAWN_TIMEOUT, 6, ev, "world_spawn_timeout");
    check_log_contains(
        ev,
        mock,
        "world_spawn_timeout.log_submit",
        "fixture world spawn_timeout submit state=",
    );
    check_log_contains(
        ev,
        mock,
        "world_spawn_timeout.log_done_timed_out",
        "fixture world spawn_timeout done state=TimedOut status=-10 mayHaveStarted=",
    );
    finish_world_case(backend, token, mock, ev, "world_spawn_timeout");
}

fn run_world_spawn_failure(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_spawn_failure", "happy") else {
        return;
    };
    run_world_ticks(backend, token, mock, FLAG_WORLD_SPAWN_FAILURE, 6, ev, "world_spawn_failure");
    check_log_contains(
        ev,
        mock,
        "world_spawn_failure.log_submit",
        "fixture world spawn_failure submit state=",
    );
    // The host injects a creator Fault (-5). Unsupported cannot satisfy
    // this case while the bootstrap/native path is unavailable.
    check_log_contains(
        ev,
        mock,
        "world_spawn_failure.log_done_failed",
        "fixture world spawn_failure done state=Failed status=-5 mayHaveStarted=True entityValid=False",
    );
    finish_world_case(backend, token, mock, ev, "world_spawn_failure");
}

fn run_world_spawn_cancel(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_spawn_cancel", "happy") else {
        return;
    };
    run_world_ticks(backend, token, mock, FLAG_WORLD_SPAWN_CANCEL, 1, ev, "world_spawn_cancel");
    check_log_contains(
        ev,
        mock,
        "world_spawn_cancel.log_submit",
        "fixture world spawn_cancel submit state=",
    );
    check_log_contains(
        ev,
        mock,
        "world_spawn_cancel.log_cancelled",
        "fixture world spawn_cancel cancel state=Cancelled status=-11",
    );
    check_log_contains(ev, mock, "world_spawn_cancel.log_no_entity", "entityValid=False");
    check_log_contains(
        ev,
        mock,
        "world_spawn_cancel.log_poll_after_terminal",
        "fixture world spawn_cancel poll_after state=Cancelled status=-11",
    );
    finish_world_case(backend, token, mock, ev, "world_spawn_cancel");
}

fn run_world_post_receipt(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    mock: &MockHost,
    ev: &mut Evidence,
    timeout: bool,
) {
    let (label, tag, flags, state, status) = if timeout {
        ("world_timeout_after_receipt", "spawn_timeout_after_receipt",
            FLAG_WORLD_TIMEOUT_AFTER_RECEIPT, "TimedOut", -10)
    } else {
        ("world_cancel_after_receipt", "spawn_cancel_after_receipt",
            FLAG_WORLD_CANCEL_AFTER_RECEIPT, "Cancelled", -11)
    };
    let Some(token) = load_ok(backend, ctx, ev, label, "happy") else { return; };
    // Model acquisition is allowed to set Started, so admission is proved
    // against the native registry and actual creator transition before acting.
    run_world_ticks(backend, token, mock, flags, 5, ev, label);
    if let Some(stats) = native_stats(mock, ev, &format!("{label}.before_stop")) {
        ev.check_u64(&format!("native.{label}.receipt_issued"), stats.retained_requests as u64, 1);
        ev.check_u64(&format!("native.{label}.creator_started_before_stop"), stats.creator_starts, 1);
        ev.check_u64(&format!("native.{label}.not_completed_before_stop"), stats.task_completions, 0);
        ev.check_u64(&format!("native.{label}.no_entity_before_stop"), stats.created_entities, 0);
        ev.check_u64(&format!("native.{label}.task_hold_before_stop"), stats.task_holds, 1);
    }
    if timeout {
        // Expire the managed Stopwatch deadline without completing synthetic work.
        thread::sleep(Duration::from_millis(2050));
    }
    let action = if timeout { flags } else { flags | FLAG_WORLD_CANCEL_ACTION };
    advance_expect(backend, token, 5, action, ev, &format!("{label}.stop"), STATUS_OK);
    if timeout {
        if let Some(stats) = native_stats(mock, ev, &format!("{label}.immediately_after_stop")) {
            ev.check_u64(&format!("native.{label}.timeout_invoked_exactly_one_cancel"), stats.cancel_calls, 1);
            ev.check_u64(&format!("native.{label}.timeout_no_completion_yet"), stats.task_completions, 0);
            ev.check_u64(&format!("native.{label}.timeout_cleanup_retained"), stats.retained_requests as u64, 1);
        }
    }
    check_log_contains(ev, mock, &format!("{label}.terminal"),
        &format!("fixture world {tag} done state={state} status={status} mayHaveStarted=True entityValid=False"));
    if !timeout {
        check_log_contains(ev, mock, &format!("{label}.cancel_after_receipt"),
            "fixture world spawn_cancel_after_receipt after_receipt polls=");
    }
    let late_status = mock.advance_native(Duration::from_millis(2500));
    ev.check_i64(&format!("native.{label}.late_advance_status"), late_status as i64, 0);
    for index in 6..9 {
        advance_expect(backend, token, index, flags, ev, &format!("{label}.late_tick{index}"), STATUS_OK);
    }
    let lines = mock.messages();
    let prefix = format!("fixture world {tag} ");
    let mut seen_started = false;
    let mut monotonic = true;
    let mut published = false;
    let mut repeats = 0;
    let mut stable = true;
    for line in lines.iter().filter(|line| line.starts_with(&prefix)) {
        if line.contains("mayHaveStarted=True") { seen_started = true; }
        if seen_started && line.contains("mayHaveStarted=False") { monotonic = false; }
        published |= line.contains("entityValid=True") || line.contains("state=Ready");
        if line.contains("repeat_terminal ") {
            repeats += 1;
            stable &= line.contains(&format!("state={state} status={status} mayHaveStarted=True entityValid=False stable=True"));
        }
    }
    ev.check_bool(&format!("{label}.started_observed"), seen_started, true);
    ev.check_bool(&format!("{label}.started_monotonic"), monotonic, true);
    ev.check_bool(&format!("{label}.no_entity_publication"), published, false);
    ev.check_bool(&format!("{label}.late_terminal_polled"), repeats >= 2, true);
    ev.check_bool(&format!("{label}.late_terminal_stable"), stable, true);
    if let Some(stats) = native_stats(mock, ev, &format!("{label}.after_late_completion")) {
        ev.check_u64(&format!("native.{label}.exactly_one_creator"), stats.creator_starts, 1);
        ev.check_u64(&format!("native.{label}.late_task_completed"), stats.task_completions, 1);
        ev.check_u64(&format!("native.{label}.late_entity_created"), stats.created_entities, 1);
        ev.check_u64(&format!("native.{label}.late_entity_deleted"), stats.deleted_entities, 1);
        ev.check_u64(&format!("native.{label}.late_registry_empty"), stats.entities as u64, 0);
        ev.check_u64(&format!("native.{label}.no_placement"), stats.placement_calls, 0);
    }
    finish_world_case(backend, token, mock, ev, label);
    check_log_contains(ev, mock, &format!("{label}.closing_submit_rejected"),
        &format!("fixture world {tag} closing_submit state=Failed status=-7 mayHaveStarted=False entityValid=False"));
    if let Some(stats) = mock.native_bridge().stats() {
        ev.check_u64(&format!("native.{label}.no_creator_after_close"), stats.creator_starts, 1);
        ev.check_u64(&format!("native.{label}.no_receipt_after_close"), stats.retained_requests as u64, 1);
    }
}

fn run_world_native_hostile(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    mock: &MockHost,
    ev: &mut Evidence,
    fault: SyntheticCallbackFault,
) {
    let label = Case::WorldNativeHostile(fault).name();
    let Some(token) = load_ok(backend, ctx, ev, label, "happy") else { return; };
    run_world_ticks(backend, token, mock, FLAG_WORLD_NATIVE_HOSTILE, 12, ev, label);
    check_log_contains(ev, mock, &format!("{label}.conservative_failure"),
        "fixture world native_hostile done state=Failed status=-7 mayHaveStarted=True entityValid=False");
    let messages = mock.messages();
    ev.check_bool(&format!("{label}.no_publication"), messages.iter().any(|line|
        line.starts_with("fixture world native_hostile ") &&
        (line.contains("entityValid=True") || line.contains("state=Ready"))), false);
    let repeated = mock.messages().iter().any(|line| line.starts_with("fixture world native_hostile repeat_terminal ")
        && line.contains("state=Failed status=-7 mayHaveStarted=True entityValid=False stable=True"));
    ev.check_bool(&format!("{label}.terminal_repeated_stable"), repeated, true);
    if let Some(stats) = native_stats(mock, ev, label) {
        ev.check_u64(&format!("native.{label}.fault_injected_once"), stats.callback_fault_injections, 1);
        ev.check_bool(&format!("native.{label}.fault_consumed"), stats.callback_fault_armed, false);
        ev.check_u64(&format!("native.{label}.cleanup_obligation_retained"), stats.retained_requests as u64, 1);
        ev.check_u64(&format!("native.{label}.no_placement"), stats.placement_calls, 0);
        ev.check_bool(&format!("native.{label}.at_most_one_creator"), stats.creator_starts <= 1, true);
    }
    finish_world_case(backend, token, mock, ev, label);
}

fn run_world_invalid_args(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_invalid_args", "happy") else {
        return;
    };
    run_world_ticks(backend, token, mock, FLAG_WORLD_INVALID_ARGS, 1, ev, "world_invalid_args");
    // Facade validation rejects these before any service call:
    // Failed/InvalidArgument (-1); readiness must also be ready=False.
    for (tag, needle) in [
        ("zero_model", "fixture world invalid zero_model state=Failed status=-1"),
        ("zero_readiness", "fixture world invalid zero_readiness ready=False status=-1"),
        ("nan_position", "fixture world invalid nan_position state=Failed status=-1"),
        ("nan_heading", "fixture world invalid nan_heading state=Failed status=-1"),
        ("timeout_zero", "fixture world invalid timeout_zero state=Failed status=-1"),
        ("timeout_over", "fixture world invalid timeout_over state=Failed status=-1"),
    ] {
        check_log_contains(ev, mock, &format!("world_invalid_args.log_{tag}"), needle);
    }
    finish_world_case(backend, token, mock, ev, "world_invalid_args");
}

fn run_world_no_service(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_no_service", "happy") else {
        return;
    };
    // The fixture builds a PluginContext with no world service locally;
    // valid operations must return Failed/Unsupported (-6) and
    // readiness ready=False/-6 without any backend contact.
    run_world_ticks(backend, token, mock, FLAG_WORLD_NO_SERVICE, 1, ev, "world_no_service");
    for (tag, needle) in [
        ("model", "fixture world no_service model state=Failed status=-6"),
        ("readiness", "fixture world no_service readiness ready=False status=-6"),
        ("spawn_ped", "fixture world no_service spawn_ped state=Failed status=-6"),
        (
            "spawn_vehicle",
            "fixture world no_service spawn_vehicle state=Failed status=-6",
        ),
        ("model_poll", "fixture world no_service model_poll state=Failed status=-6"),
    ] {
        check_log_contains(ev, mock, &format!("world_no_service.log_{tag}"), needle);
    }
    finish_world_case(backend, token, mock, ev, "world_no_service");
}

fn run_world_delete_entity(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    mock: &MockHost,
    ev: &mut Evidence,
) {
    let Some(token) = load_ok(backend, ctx, ev, "world_delete_entity", "happy") else {
        return;
    };
    run_world_ticks(backend, token, mock, FLAG_WORLD_DELETE_ENTITY, 8, ev, "world_delete_entity");
    assert_single_native_spawn(mock, ev, "world_delete_entity.before_delete",
        SyntheticEntityKind::Ped, 0x7777_7777_7777_7777);
    check_log_contains(ev, mock, "world_delete_entity.ready", "fixture world delete ready state=Ready status=0 mayHaveStarted=True entityValid=True");
    advance_expect(backend, token, 8, FLAG_WORLD_DELETE_ENTITY | FLAG_WORLD_DELETE_ACTION,
        ev, "world_delete_entity.public_delete", STATUS_OK);
    for (tag, needle) in [
        ("empty", "fixture world delete empty status=-1"),
        ("empty_timeout", "fixture world delete empty_timeout status=-1"),
        ("no_service", "fixture world delete no_service status=-6"),
        ("live_ok", "fixture world delete live_ok status=0 entityValid=True"),
        ("live_replay", "fixture world delete live_replay status=-17 entityValid=True"),
        ("live_invalid_timeout", "fixture world delete live_invalid_timeout status=-1 entityValid=True"),
        ("live_foreign", "fixture world delete live_foreign status=-17 entityValid=True"),
        (
            "ok",
            "fixture world delete ok status=0 hasEntity=True pairMatchesIssued=True deleteCalls=1",
        ),
        ("replay", "fixture world delete replay status=-17 deleteCalls=1"),
        (
            "invalid_timeout",
            "fixture world delete invalid_timeout status=-1 deleteCalls=1",
        ),
    ] {
        check_log_contains(ev, mock, &format!("world_delete_entity.log_{tag}"), needle);
    }
    if let Some(stats) = native_stats(mock, ev, "world_delete_entity.after_public_delete") {
        ev.check_u64("native.world_delete_entity.public_delete_count", stats.delete_calls, 1);
        ev.check_u64("native.world_delete_entity.removed_entity", stats.deleted_entities, 1);
        ev.check_u64("native.world_delete_entity.empty_registry", stats.entities as u64, 0);
        ev.check_u64("native.world_delete_entity.one_creator", stats.creator_starts, 1);
    }
    finish_world_case(backend, token, mock, ev, "world_delete_entity");
}

fn run_world_delete_retained(
    backend: &mut NetFxBackend,
    ctx: &Ctx,
    mock: &MockHost,
    ev: &mut Evidence,
    failed_delete: bool,
) {
    let (label, flags, model_key) = if failed_delete {
        ("world_delete_failed", FLAG_WORLD_DELETE_FAILED, 0xAAAA_AAAA_AAAA_AAAA)
    } else {
        ("world_delete_closing", FLAG_WORLD_DELETE_CLOSING, 0xBBBB_BBBB_BBBB_BBBB)
    };
    let Some(token) = load_ok(backend, ctx, ev, label, "happy") else { return; };
    run_world_ticks(backend, token, mock, flags, 8, ev, label);
    assert_single_native_spawn(mock, ev, label, SyntheticEntityKind::Ped, model_key);
    if failed_delete {
        advance_expect(backend, token, 8, flags | FLAG_WORLD_DELETE_ACTION,
            ev, &format!("{label}.failed_public_delete"), STATUS_OK);
        check_log_contains(ev, mock, &format!("{label}.failed_public_delete"),
            "fixture world delete live_failed status=-5 entityValid=True retained=True");
        if let Some(stats) = native_stats(mock, ev, &format!("{label}.after_public_delete")) {
            ev.check_u64(&format!("native.{label}.public_delete_failure_recorded"), stats.cleanup_failures, 1);
            ev.check_u64(&format!("native.{label}.public_delete_retains_entity"), stats.entities as u64, 1);
            ev.check_u64(&format!("native.{label}.public_delete_no_removal"), stats.deleted_entities, 0);
            ev.check_u64(&format!("native.{label}.public_delete_no_success"), stats.delete_calls, 0);
        }
    }
    unload_expect(backend, token, UNLOAD_TIMEOUT_MS, ev, &format!("{label}.retained"), STATUS_RETAINED_CLOSED);
    let closing_needle = if failed_delete { "fixture world delete closing status=-7 entityValid=True" }
        else { "fixture world spawn_closing_delete closing_delete status=-7 entityValid=True" };
    check_log_contains(ev, mock, &format!("{label}.closing_delete_rejected"), closing_needle);
    advance_expect(backend, token, 9, FLAG_WORLD_SPAWN_PED, ev,
        &format!("{label}.closing_admission"), STATUS_REJECTED);
    if failed_delete {
        let close_status = mock.native_bridge().close_owner();
        ev.check_i64(&format!("native.{label}.failed_close"), close_status as i64, NativeCallStatus::NotReady as i64);
        ev.check_bool(&format!("native.{label}.failed_cleanup_retained"), mock.native_bridge().cleanup_complete(), false);
        if let Some(stats) = native_stats(mock, ev, &format!("{label}.failed_cleanup")) {
            ev.check_u64(&format!("native.{label}.entity_retained"), stats.entities as u64, 1);
            ev.check_u64(&format!("native.{label}.nothing_deleted"), stats.deleted_entities, 0);
            ev.check_bool(&format!("native.{label}.cleanup_failure_recorded"), stats.cleanup_failures > 0, true);
        }
        unload_expect(backend, token, UNLOAD_TIMEOUT_MS, ev, &format!("{label}.still_retained"), STATUS_RETAINED_CLOSED);
        let reset = mock.native_bridge().set_outcomes(SyntheticOutcomes::default());
        ev.check_i64(&format!("native.{label}.clear_delete_failure"), reset as i64, 0);
    }
    finish_world_case(backend, token, mock, ev, label);
    if let Some(stats) = mock.native_bridge().stats() {
        ev.check_u64(&format!("native.{label}.eventual_deletion"), stats.deleted_entities, 1);
    }
}

fn load_fixture_entry(
    backend: &mut NetFxBackend, ctx: &Ctx, ev: &mut Evidence, label: &str, entry: &str,
) -> Option<u64> {
    load_token(backend, ctx, ev, label, &ctx.plugin_path, entry,
        &ctx.plugin_sha256, &ctx.contract_sha256, TITLE_IDENTITY, "happy", LoadExpect::Ok)
}

fn run_unwritten_step(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let label = "unwritten_step";
    let Some(token) = load_fixture_entry(backend, ctx, ev, label, UNWRITTEN_STEP_ENTRY_TYPE) else { return; };
    advance_expect(backend, token, 0, 0, ev, label, STATUS_FAULT);
    check_log_contains(ev, mock, "unwritten_step.raw_default_returned",
        "fixture unwritten_step tick returning_default=True");
    inspect_expect(backend, token, INSPECT_ACTIVE_COUNT, ev, "unwritten_step.active", 0);
    unload_expect(backend, token, UNLOAD_TIMEOUT_MS, ev, label, STATUS_UNLOADED);
    check_log_contains(ev, mock, "unwritten_step.cleaned", "fixture unwritten_step unload");
    poll_weak_dead(backend, token, ev, "unwritten_step.weak");
}

fn run_failed_load_cleanup(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let label = "failed_load_cleanup";
    // Arm the MockHost one-shot log trigger before OnLoad runs: when the
    // fixture logs "fixture failed_load throw" (creator receipt already
    // issued by its polls, deliberate throw not yet executed) the log
    // callback synchronously advances the synthetic native clock by zero.
    // That transitions the creator Requested -> Pending while this case's
    // 60_000ms create delay keeps task_completions=0, so the failed-load
    // cleanup meets an already-running creator whose task hold is
    // retained, not a not-yet-started task it could simply cancel away.
    let armed = mock.arm_failed_load_throw_trigger();
    ev.check_bool("failed_load_cleanup.failed_load_trigger_armed", armed, true);
    let request = ctx.request(&ctx.plugin_path, FAILED_LOAD_ENTRY_TYPE, &ctx.plugin_sha256,
        &ctx.contract_sha256, TITLE_IDENTITY, "happy");
    let error = match backend.load(&request) {
        Ok(token) => {
            ev.check_bool("failed_load_cleanup.expected_retained_error", false, true);
            // Preserve an unexpected successful token for the normal cleanup
            // path instead of making one unchecked unload attempt and dropping it.
            ev.cleanup_tokens.push(token);
            return;
        }
        Err(error) => error,
    };
    let status = error.status;
    let token = error.cleanup_token.unwrap_or_default();
    println!("evidence load.{label}.status={status} token={token}");
    ev.check_i64("failed_load_cleanup.retained_status", status as i64, STATUS_RETAINED_CLOSED as i64);
    ev.check_bool("failed_load_cleanup.cleanup_token_nonzero", token != 0, true);
    check_log_contains(ev, mock, "failed_load_cleanup.submitted", "fixture failed_load submit state=Requested status=0");
    check_log_contains(ev, mock, "failed_load_cleanup.threw_after_submission", "fixture failed_load throw state=Pending status=0");
    ev.check_u64("failed_load_cleanup.failed_load_trigger_fires", mock.failed_load_trigger_fires(), 1);
    if let Some(stats) = native_stats(mock, ev, label) {
        ev.check_u64("native.failed_load_cleanup.receipt_retained", stats.retained_requests as u64, 1);
        ev.check_u64("native.failed_load_cleanup.already_running_creator", stats.creator_starts, 1);
        ev.check_u64("native.failed_load_cleanup.task_hold_retained", stats.task_holds, 1);
        ev.check_u64("native.failed_load_cleanup.no_completion_yet", stats.task_completions, 0);
        ev.check_u64("native.failed_load_cleanup.no_entity_yet", stats.created_entities, 0);
    }
    if token == 0 { return; }
    advance_expect(backend, token, 0, FLAG_WORLD_SPAWN_PED, ev, "failed_load_cleanup.tick_rejected", STATUS_REJECTED);
    // Late completion: this case's synthetic create_delay is 60_000ms,
    // far beyond finish_world_case's 64 x 16ms advance loop, so advance
    // the existing synthetic clock past it here (synthetic time only, no
    // wall-clock wait). The already-started creator then completes; its
    // work is terminal (cancelled at failed-load cleanup), so the late
    // entity is created and deleted inside the bridge and the task hold
    // is released. finish_world_case then closes the owner and re-proves
    // cleanup through its own advance/close path.
    let late_status = mock.advance_native(Duration::from_millis(61_000));
    ev.check_i64("native.failed_load_cleanup.late_advance_status", late_status as i64, 0);
    if let Some(stats) = native_stats(mock, ev, &format!("{label}.after_late_advance")) {
        ev.check_u64("native.failed_load_cleanup.late_task_completed", stats.task_completions, 1);
        ev.check_u64("native.failed_load_cleanup.late_entity_created", stats.created_entities, 1);
        ev.check_u64("native.failed_load_cleanup.late_entity_deleted", stats.deleted_entities, 1);
        ev.check_u64("native.failed_load_cleanup.late_task_hold_released", stats.task_holds, 0);
        ev.check_u64("native.failed_load_cleanup.creator_still_once", stats.creator_starts, 1);
    }
    finish_world_case(backend, token, mock, ev, label);
    if let Some(stats) = mock.native_bridge().stats() {
        ev.check_u64("native.failed_load_cleanup.final_exactly_one_deletion", stats.deleted_entities, 1);
        ev.check_u64("native.failed_load_cleanup.final_creator_once", stats.creator_starts, 1);
    }
    let reload_request = ctx.request(&ctx.plugin_path, ENTRY_TYPE, &ctx.plugin_sha256,
        &ctx.contract_sha256, TITLE_IDENTITY, "happy");
    let reload = backend.load(&reload_request);
    let reload_status = match reload {
        Ok(token) => { ev.cleanup_tokens.push(token); STATUS_OK },
        Err(error) => {
            if let Some(token) = error.cleanup_token { ev.cleanup_tokens.push(token); }
            error.status
        }
    };
    ev.check_i64("failed_load_cleanup.new_native_generation_rejected",
        reload_status as i64, STATUS_REJECTED as i64);
}

fn run_world_foreign_entity(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let label = "world_foreign_entity";
    let Some(token) = load_fixture_entry(backend, ctx, ev, label, FOREIGN_ENTITY_ENTRY_TYPE) else { return; };
    run_world_ticks(backend, token, mock, 0, 8, ev, label);
    assert_single_native_spawn(mock, ev, label, SyntheticEntityKind::Ped, 0xEEEE_EEEE_EEEE_EEEE);
    check_log_contains(ev, mock, "world_foreign_entity.ready",
        "fixture foreign_entity ready state=Ready status=0 issued=True");
    advance_expect(backend, token, 8, FLAG_WORLD_DELETE_ACTION, ev, "world_foreign_entity.action", STATUS_OK);
    for (name, needle) in [
        ("foreign_generation", "fixture foreign_entity foreign_generation status=-17"),
        ("foreign_issuance", "fixture foreign_entity foreign_issuance status=-17"),
        ("delete", "fixture foreign_entity delete status=0"),
        ("replay", "fixture foreign_entity replay status=-17"),
    ] {
        check_log_contains(ev, mock, &format!("world_foreign_entity.{name}"), needle);
    }
    if let Some(stats) = native_stats(mock, ev, "world_foreign_entity.after_action") {
        ev.check_u64("native.world_foreign_entity.one_delete", stats.delete_calls, 1);
        ev.check_u64("native.world_foreign_entity.entity_removed", stats.deleted_entities, 1);
        ev.check_u64("native.world_foreign_entity.registry_empty", stats.entities as u64, 0);
    }
    finish_world_case(backend, token, mock, ev, label);
}

fn run_world_native_fake(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_native_fake", "happy") else {
        return;
    };
    // Copied-native facade against the fixture's local fake service:
    // inline arguments preserved bit-for-bit (exact hex pinned below),
    // declared return published with unused returns zero on Ok, caller
    // return canaries preserved on Fault and on malformed-response
    // BadState, unknown id forwarded to the service, facade-defined
    // validation rejects before any service call, and a null service is
    // Unsupported with returns preserved. All values are copied scalars.
    run_world_ticks(backend, token, mock, FLAG_WORLD_NATIVE_FAKE, 1, ev, "world_native_fake");
    for (tag, needle) in [
        (
            "valid_preserved",
            "fixture world native_fake valid status=0 nativeId=3 arg0=FFFFFFFFFFFFFFFF arg1=8000000000000000 arg12=0123456789ABCDEF preserved=True return0=1234567890ABCDEF unusedReturnsZero=True",
        ),
        (
            "fault_canaries",
            "fixture world native_fake fault status=-5 startedFlag=1 canariesPreserved=True",
        ),
        (
            "unknown_forwarded",
            "fixture world native_fake unknown status=-2 callsDelta=1",
        ),
        (
            "malformed_size",
            "fixture world native_fake malformed_size status=-7 startedFlag=1 returnsPreserved=True",
        ),
        (
            "malformed_unused",
            "fixture world native_fake malformed_unused status=-7 startedFlag=1 returnsPreserved=True",
        ),
        (
            "malformed_args",
            "fixture world native_fake malformed_args status=-7 startedFlag=1 returnsPreserved=True",
        ),
        (
            "invalid_zero_id",
            "fixture world native_fake invalid zero_id status=-1 callsDelta=0",
        ),
        (
            "invalid_bad_version",
            "fixture world native_fake invalid bad_version status=-15 callsDelta=0",
        ),
        (
            "invalid_bad_size_req",
            "fixture world native_fake invalid bad_size_req status=-1 callsDelta=0",
        ),
        (
            "invalid_arg_bounds",
            "fixture world native_fake invalid arg_bounds status=-4 callsDelta=0",
        ),
        (
            "invalid_return_bounds",
            "fixture world native_fake invalid return_bounds status=-4 callsDelta=0",
        ),
        (
            "invalid_flags_nonzero",
            "fixture world native_fake invalid flags_nonzero status=-1 callsDelta=0",
        ),
        (
            "invalid_status_nonzero",
            "fixture world native_fake invalid status_nonzero status=-1 callsDelta=0",
        ),
        (
            "invalid_reserved_nonzero",
            "fixture world native_fake invalid reserved_nonzero status=-1 callsDelta=0",
        ),
        (
            "invalid_timeout_zero",
            "fixture world native_fake invalid timeout_zero status=-1 callsDelta=0",
        ),
        (
            "invalid_timeout_over",
            "fixture world native_fake invalid timeout_over status=-1 callsDelta=0",
        ),
        (
            "invalid_unused_slot",
            "fixture world native_fake invalid unused_slot status=-1 callsDelta=0",
        ),
        (
            "no_service",
            "fixture world native_fake no_service status=-6 returnsPreserved=True",
        ),
        (
            "real_context_not_found",
            "fixture world native_fake real_context status=-2 startedFlag=0 returnsPreserved=True",
        ),
        (
            "throwing_service",
            "fixture world native_fake throwing_service threw=True callsDelta=1",
        ),
    ] {
        check_log_contains(ev, mock, &format!("world_native_fake.log_{tag}"), needle);
    }
    finish_world_case(backend, token, mock, ev, "world_native_fake");
}

fn run_world_fake_lifecycle(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_fake_lifecycle", "happy") else {
        return;
    };
    // One tick runs the whole fixture-local scenario against its in-process
    // fake IWorldServiceV1: invalid inputs rejected before any service call
    // (serviceCalls stays 0), u64::MAX model key and position/heading bits
    // preserved into the fake, model and spawn lifecycles walk
    // Requested -> Pending -> Ready, and terminal Poll/Cancel add zero
    // further service calls (no retries).
    run_world_ticks(backend, token, mock, FLAG_WORLD_FAKE_LIFECYCLE, 1, ev, "world_fake_lifecycle");
    for (tag, needle) in [
        ("invalid_zero_model", "fixture world fake_invalid zero_model state=Failed status=-1"),
        ("invalid_timeout_over", "fixture world fake_invalid timeout_over state=Failed status=-1"),
        ("invalid_nan_position", "fixture world fake_invalid nan_position state=Failed status=-1"),
        ("invalid_no_service_calls", "fixture world fake_invalid serviceCalls=0"),
        (
            "model_submit_max_key",
            "fixture world fake_model submit state=Requested status=0 mayHaveStarted=False model=FFFFFFFFFFFFFFFF",
        ),
        ("model_poll_pending", "fixture world fake_model poll state=Pending status=0"),
        ("model_poll_ready", "fixture world fake_model poll state=Ready status=0"),
        (
            "model_readiness_ready",
            "fixture world fake_model readiness ready=True status=0 model=FFFFFFFFFFFFFFFF",
        ),
        ("model_done_ready", "fixture world fake_model done state=Ready status=0 isReady=True"),
        ("model_terminal_no_retry", "fixture world fake_model terminal serviceDelta=0 noRetry=True"),
        (
            "bits_preserved",
            "fixture world fake_preserved model=FFFFFFFFFFFFFFFF positionBitsMatch=True headingBitsMatch=True",
        ),
        ("spawn_ped_submit", "fixture world fake_spawn_ped submit state=Requested status=0"),
        ("spawn_ped_poll_pending", "fixture world fake_spawn_ped poll state=Pending status=0"),
        ("spawn_ped_poll_ready", "fixture world fake_spawn_ped poll state=Ready status=0"),
        (
            "spawn_ped_done_entity",
            "fixture world fake_spawn_ped done state=Ready status=0 entityValid=True",
        ),
        (
            "spawn_ped_terminal_no_retry",
            "fixture world fake_spawn_ped terminal serviceDelta=0 noRetry=True",
        ),
        (
            "spawn_vehicle_submit",
            "fixture world fake_spawn_vehicle submit state=Requested status=0",
        ),
        (
            "spawn_vehicle_poll_pending",
            "fixture world fake_spawn_vehicle poll state=Pending status=0",
        ),
        (
            "spawn_vehicle_poll_ready",
            "fixture world fake_spawn_vehicle poll state=Ready status=0",
        ),
        (
            "spawn_vehicle_done_entity",
            "fixture world fake_spawn_vehicle done state=Ready status=0 entityValid=True",
        ),
    ] {
        check_log_contains(ev, mock, &format!("world_fake_lifecycle.log_{tag}"), needle);
    }
    finish_world_case(backend, token, mock, ev, "world_fake_lifecycle");
}

fn run_world_fake_cancel(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_fake_cancel", "happy") else {
        return;
    };
    // Fake-service cancel: submit Requested, Cancel -> Cancelled/-11 with
    // no entity, terminal Poll served from cache (fake PollCalls stays 0).
    run_world_ticks(backend, token, mock, FLAG_WORLD_FAKE_CANCEL, 1, ev, "world_fake_cancel");
    check_log_contains(
        ev,
        mock,
        "world_fake_cancel.log_submit",
        "fixture world fake_cancel submit state=Requested status=0",
    );
    check_log_contains(
        ev,
        mock,
        "world_fake_cancel.log_cancelled_no_entity",
        "fixture world fake_cancel cancel state=Cancelled status=-11 entityValid=False",
    );
    check_log_contains(
        ev,
        mock,
        "world_fake_cancel.log_poll_after_terminal",
        "fixture world fake_cancel poll_after state=Cancelled status=-11",
    );
    check_log_contains(
        ev,
        mock,
        "world_fake_cancel.log_service_counts",
        "fixture world fake_cancel counts poll=0 cancel=1 submitPed=1",
    );
    finish_world_case(backend, token, mock, ev, "world_fake_cancel");
}

fn run_world_fake_malformed(backend: &mut NetFxBackend, ctx: &Ctx, mock: &MockHost, ev: &mut Evidence) {
    let Some(token) = load_ok(backend, ctx, ev, "world_fake_malformed", "happy") else {
        return;
    };
    // Malformed fake responses (bad size, wrong model echo, request
    // identity switch, Ready spawn without entity words, inconsistent or
    // bad-size readiness) must surface as Failed/BadState (-7), readiness
    // ready=False/-7, through the Phase A facade validation.
    run_world_ticks(backend, token, mock, FLAG_WORLD_FAKE_MALFORMED, 1, ev, "world_fake_malformed");
    for (tag, needle) in [
        ("bad_size", "fixture world fake_malformed bad_size state=Failed status=-7"),
        ("wrong_key", "fixture world fake_malformed wrong_key state=Failed status=-7"),
        (
            "identity_switch_submit",
            "fixture world fake_malformed identity_switch submit state=Requested status=0",
        ),
        (
            "identity_switch_poll",
            "fixture world fake_malformed identity_switch poll state=Failed status=-7",
        ),
        (
            "ready_no_entity_submit",
            "fixture world fake_malformed ready_no_entity submit state=Requested status=0",
        ),
        (
            "ready_no_entity_pending",
            "fixture world fake_malformed ready_no_entity poll state=Pending status=0 mayHaveStarted=True",
        ),
        (
            "ready_no_entity_poll",
            "fixture world fake_malformed ready_no_entity poll state=Failed status=-7 mayHaveStarted=True",
        ),
        (
            "ready_no_entity_raw",
            "fixture world fake_malformed raw_ready_no_entity state=Ready status=0 entityGeneration=0 entityIssuance=0 pollCalls=2",
        ),
        (
            "ready_no_entity_rejected",
            "fixture world fake_malformed ready_no_entity rejected state=Failed status=-7 mayHaveStarted=True isTerminal=True hasEntity=False entityValid=False pollCalls=2",
        ),
        (
            "readiness_inconsistent",
            "fixture world fake_malformed readiness_inconsistent ready=False status=-7",
        ),
        (
            "readiness_bad_size",
            "fixture world fake_malformed readiness_bad_size ready=False status=-7",
        ),
    ] {
        check_log_contains(ev, mock, &format!("world_fake_malformed.log_{tag}"), needle);
    }
    ev.check_bool(
        "world_fake_malformed.log_ready_no_entity_no_ready",
        mock.messages().iter().any(|message| {
            message.starts_with("fixture world fake_malformed ready_no_entity ")
                && message.contains("state=Ready")
        }),
        false,
    );
    finish_world_case(backend, token, mock, ev, "world_fake_malformed");
}

// ---------------------------------------------------------------------------
// Preflight helpers
// ---------------------------------------------------------------------------

fn print_usage() {
    eprintln!(
        "usage: sentinel-plugin-dotnet-host <managed output directory> [case]\n\
         cases (default happy): {}",
        Case::ALL.join(", ")
    );
}

/// Windows canonicalize yields a `\\?\` verbatim prefix; the managed loader
/// should see a plain absolute path.
fn plain_absolute(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    s.into_owned()
}

fn candidate_dirs(dir: &Path) -> [PathBuf; 4] {
    [
        dir.to_path_buf(),
        dir.join("net48"),
        dir.join("bin").join("Debug").join("net48"),
        dir.join("bin").join("Release").join("net48"),
    ]
}

/// Find the plugin, contract, and bootstrap assemblies. The managed output
/// directory is expected to hold them flat; a `net48` (or MSBuild-style)
/// subdirectory is also accepted.
/// Returns (assemblies_dir, plugin, contract, bootstrap).
fn discover_assemblies(dir: &Path) -> Option<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    for base in candidate_dirs(dir) {
        let plugin = base.join(PLUGIN_ASSEMBLY);
        let contract = base.join(CONTRACT_ASSEMBLY);
        let bootstrap = PathBuf::from(plain_absolute(&base.join(BOOTSTRAP_ASSEMBLY)));
        if plugin.is_file() && contract.is_file() && bootstrap.is_file() {
            return Some((base, plugin, contract, bootstrap));
        }
    }
    None
}

/// Find only the bootstrap assembly (needed by the start-rejection cases,
/// which run before full assembly discovery).
fn find_bootstrap(dir: &Path) -> Option<PathBuf> {
    candidate_dirs(dir)
        .into_iter()
        .map(|base| PathBuf::from(plain_absolute(&base.join(BOOTSTRAP_ASSEMBLY))))
        .find(|p| p.is_file())
}

/// Explicit native-log evidence: every message the managed side sent to the
/// native HostApiV1 log sink, one per line.
fn print_native_log(mock: &MockHost) {
    let messages = mock.messages();
    println!("evidence native_log.count={}", messages.len());
    for (i, message) in messages.iter().enumerate() {
        let one_line = message.replace('\n', "\\n").replace('\r', "\\r");
        let shown: String = one_line.chars().take(200).collect();
        println!("evidence native_log[{i}]={shown}");
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() -> ExitCode {
    let mut args = env::args_os();
    let _program = args.next();
    let Some(dir_arg) = args.next() else {
        print_usage();
        println!("RESULT case= verdict=USAGE_ERROR assertions_passed=0 assertions_failed=0");
        return ExitCode::from(2);
    };
    let case_arg = args.next().map(|s| s.to_string_lossy().into_owned());
    if args.next().is_some() {
        print_usage();
        println!("RESULT case= verdict=USAGE_ERROR assertions_passed=0 assertions_failed=0");
        return ExitCode::from(2);
    }
    let case_name = case_arg.as_deref().unwrap_or("happy");
    let Some(case) = Case::parse(case_name) else {
        eprintln!("error: unknown case '{case_name}'");
        print_usage();
        println!(
            "RESULT case={case_name} verdict=USAGE_ERROR assertions_passed=0 assertions_failed=0"
        );
        return ExitCode::from(2);
    };

    let dir = PathBuf::from(&dir_arg);
    let canonical_dir = match fs::canonicalize(&dir) {
        Ok(p) => p,
        Err(err) => {
            eprintln!(
                "error: cannot resolve managed output directory '{}': {err}",
                dir.display()
            );
            println!(
                "RESULT case={} verdict=IO_ERROR assertions_passed=0 assertions_failed=0",
                case.name()
            );
            return ExitCode::from(2);
        }
    };

    // Start-rejection cases mutate the MockHost HostApiV1 table and must
    // fail inside Entry.Init. They need only the bootstrap assembly path.
    if case.is_start_rejection() {
        return run_start_rejection(case, &canonical_dir);
    }

    let Some((assemblies_dir, plugin_path, contract_path, bootstrap_path)) =
        discover_assemblies(&canonical_dir)
    else {
        eprintln!(
            "error: '{0}' does not contain {PLUGIN_ASSEMBLY}, {CONTRACT_ASSEMBLY} and {BOOTSTRAP_ASSEMBLY} \
             (flat, net48/, or bin/<config>/net48/)",
            canonical_dir.display()
        );
        println!(
            "RESULT case={} verdict=IO_ERROR assertions_passed=0 assertions_failed=0",
            case.name()
        );
        return ExitCode::from(2);
    };

    let plugin_sha256 = match sha256::sha256_file_hex(&plugin_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "error: cannot hash plugin '{}': {err}",
                plugin_path.display()
            );
            println!(
                "RESULT case={} verdict=IO_ERROR assertions_passed=0 assertions_failed=0",
                case.name()
            );
            return ExitCode::from(2);
        }
    };
    let contract_sha256 = match sha256::sha256_file_hex(&contract_path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!(
                "error: cannot hash contract '{}': {err}",
                contract_path.display()
            );
            println!(
                "RESULT case={} verdict=IO_ERROR assertions_passed=0 assertions_failed=0",
                case.name()
            );
            return ExitCode::from(2);
        }
    };

    let ctx = Ctx {
        plugin_path: plain_absolute(&plugin_path),
        plugin_sha256: plugin_sha256.clone(),
        contract_sha256: contract_sha256.clone(),
        assemblies_dir,
    };

    // The undeclared-dependency case needs the real negative fixture
    // assembly compiled into the managed output directory. Without it the
    // case is not executable and is reported honestly, never faked.
    if case == Case::UndeclaredDependency && !ctx.assemblies_dir.join(UNDECLARED_ASSEMBLY).is_file()
    {
        println!(
            "case={} executable=false reason=negative fixture assembly {UNDECLARED_ASSEMBLY} \
             not present in managed output directory '{}'",
            case.name(),
            plain_absolute(&ctx.assemblies_dir)
        );
        println!(
            "RESULT case={} verdict=UNSUPPORTED assertions_passed=0 assertions_failed=0",
            case.name()
        );
        return ExitCode::from(3);
    }

    println!("case={} executable=true", case.name());
    println!("evidence managed_dir={}", plain_absolute(&canonical_dir));
    println!("evidence plugin_path={}", ctx.plugin_path);
    println!("evidence contract_path={}", plain_absolute(&contract_path));
    println!(
        "evidence bootstrap_path={}",
        plain_absolute(&bootstrap_path)
    );
    if let Ok(meta) = fs::metadata(&plugin_path) {
        println!("evidence plugin_size={}", meta.len());
    }
    if let Ok(meta) = fs::metadata(&contract_path) {
        println!("evidence contract_size={}", meta.len());
    }
    println!("evidence plugin_sha256={plugin_sha256}");
    println!("evidence contract_sha256={contract_sha256}");
    println!("evidence entry={ENTRY_TYPE} title={TITLE_IDENTITY}");

    let mut ev = Evidence::default();
    // Keep the MockHost alive for the whole run: the managed bootstrap
    // retains its HostApiV1 pointer and calls the native log sink through
    // it on later ticks. Its messages are printed as native-log evidence.
    // The CLR retains HostApiV1 and callback context pointers for its process
    // lifetime, including when Init rejects a mutated table.
    let mock_host = if case.uses_native_fixture() {
        let mut config = SyntheticNativeConfig::default();
        if case == Case::WorldSpawnTimeout {
            config.model_delay_milliseconds = 60_000;
        }
        if case == Case::WorldSpawnFailure {
            config.outcomes.fail_create = true;
        }
        if matches!(case, Case::WorldCancelAfterReceipt | Case::WorldTimeoutAfterReceipt) {
            config.model_delay_milliseconds = 0;
            config.create_delay_milliseconds = 2000;
        }
        if matches!(case, Case::FailedLoadCleanup) {
            config.model_delay_milliseconds = 0;
            config.create_delay_milliseconds = 60_000;
        }
        if matches!(case, Case::WorldNativeHostile(_)) {
            config.model_delay_milliseconds = 0;
            config.create_delay_milliseconds = 64;
        }
        if case == Case::WorldDeleteFailed {
            config.outcomes.fail_delete = true;
        }
        println!(
            "evidence native_fixture.enabled=true model_delay_ms={} create_delay_ms={} fail_create={} fail_delete={}",
            config.model_delay_milliseconds,
            config.create_delay_milliseconds,
            config.outcomes.fail_create,
            config.outcomes.fail_delete
        );
        match MockHost::with_native(config) {
            Ok(host) => host,
            Err(status) => {
                println!("evidence native_fixture.start_error={}", status as i32);
                ev.check_bool("native_fixture.start_ok", false, true);
                return finish(case.name(), &ev);
            }
        }
    } else {
        MockHost::new()
    };
    if let Case::WorldNativeHostile(fault) = case {
        let status = mock_host.native_bridge().set_callback_fault(fault);
        println!("evidence native_fixture.callback_fault={fault:?} arm_status={}", status as i32);
        ev.check_i64("native_fixture.callback_fault_armed", status as i64, 0);
    }
    let mock: &'static mut MockHost = Box::leak(Box::new(mock_host));
    println!("evidence host_api_ptr=0x{:x}", mock.api() as usize);
    let bootstrap_path = PathBuf::from(plain_absolute(&bootstrap_path));
    let backend = match unsafe { NetFxBackend::start_with_host(&bootstrap_path, mock.api()) } {
        Ok(b) => b,
        Err(err) => {
            println!("evidence backend.start_error={err}");
            ev.check_bool("backend.start_ok", false, true);
            print_native_log(&mock);
            return finish(case.name(), &ev);
        }
    };
    ev.check_bool("backend.start_ok", true, true);
    let mut backend = backend;

    match case {
        Case::Happy => run_happy(&mut backend, &ctx, &mut ev),
        Case::Exception => run_exception(&mut backend, &ctx, &mut ev),
        Case::ActiveUnload => {
            run_active_unload(backend, &ctx, &mut ev);
            return finish(case.name(), &ev);
        }
        Case::StaleToken => run_stale_token(&mut backend, &ctx, &mut ev),
        Case::WrongContract => run_wrong_contract(&mut backend, &ctx, &mut ev),
        Case::WrongHash => run_wrong_hash(&mut backend, &ctx, &mut ev),
        Case::WrongTitle => run_wrong_title(&mut backend, &ctx, &mut ev),
        Case::BadEntry => run_bad_entry(&mut backend, &ctx, &mut ev),
        Case::MalformedLog => run_malformed_log(&mut backend, &ctx, &mock, &mut ev),
        Case::CleanupThrow => run_cleanup_throw(&mut backend, &ctx, &mut ev),
        Case::UnwrittenStep => run_unwritten_step(&mut backend, &ctx, &mock, &mut ev),
        Case::FailedLoadCleanup => run_failed_load_cleanup(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldForeignEntity => run_world_foreign_entity(&mut backend, &ctx, &mock, &mut ev),
        Case::UndeclaredDependency => run_undeclared_dependency(&mut backend, &ctx, &mut ev),
        Case::WorldModelReady => run_world_model_ready(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldSpawnPedComplete => run_world_spawn_complete(
            &mut backend,
            &ctx,
            &mock,
            &mut ev,
            "world_spawn_ped_complete",
            FLAG_WORLD_SPAWN_PED,
            "spawn_ped",
        ),
        Case::WorldSpawnVehicleComplete => run_world_spawn_complete(
            &mut backend,
            &ctx,
            &mock,
            &mut ev,
            "world_spawn_vehicle_complete",
            FLAG_WORLD_SPAWN_VEHICLE,
            "spawn_vehicle",
        ),
        Case::WorldSpawnTimeout => run_world_spawn_timeout(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldSpawnCancel => run_world_spawn_cancel(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldSpawnFailure => run_world_spawn_failure(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldInvalidArgs => run_world_invalid_args(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldNoService => run_world_no_service(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldDeleteEntity => run_world_delete_entity(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldFakeLifecycle => run_world_fake_lifecycle(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldFakeCancel => run_world_fake_cancel(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldFakeMalformed => run_world_fake_malformed(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldNativeFake => run_world_native_fake(&mut backend, &ctx, &mock, &mut ev),
        Case::WorldLogOnlyReady => run_world_spawn_complete(
            &mut backend, &ctx, &mock, &mut ev, "world_log_only_ready",
            FLAG_WORLD_LOG_ONLY_READY, "spawn_ped"),
        Case::WorldCancelAfterReceipt => run_world_post_receipt(&mut backend, &ctx, &mock, &mut ev, false),
        Case::WorldTimeoutAfterReceipt => run_world_post_receipt(&mut backend, &ctx, &mock, &mut ev, true),
        Case::WorldDeleteFailed => run_world_delete_retained(&mut backend, &ctx, &mock, &mut ev, true),
        Case::WorldDeleteClosing => run_world_delete_retained(&mut backend, &ctx, &mock, &mut ev, false),
        Case::WorldNativeHostile(fault) => run_world_native_hostile(&mut backend, &ctx, &mock, &mut ev, fault),
        Case::ShortPrefix | Case::WrongNativeTitle => {
            unreachable!("start-rejection cases return earlier")
        }
    }

    for token in std::mem::take(&mut ev.cleanup_tokens) {
        finish_world_case(&mut backend, token, &mock, &mut ev, "unexpected_failed_load_cleanup");
    }
    print_native_log(&mock);
    finish(case.name(), &ev)
}

/// `short-prefix` (MockHost prefix_size = 8, below the 128-byte HostApiV1
/// table) and `wrong-native-title` (MockHost original_hash zeroed instead
/// of the synthetic 0x53 title hash) must both be rejected by the managed
/// bootstrap during `Entry.Init`, so `start_with_host` returns `Err`.
fn run_start_rejection(case: Case, canonical_dir: &Path) -> ExitCode {
    let mut ev = Evidence::default();
    println!("case={} executable=true", case.name());
    let bootstrap_path = match find_bootstrap(canonical_dir) {
        Some(p) => p,
        None => {
            eprintln!(
                "error: '{0}' does not contain {BOOTSTRAP_ASSEMBLY} \
                 (flat, net48/, or bin/<config>/net48/)",
                canonical_dir.display()
            );
            println!(
                "RESULT case={} verdict=IO_ERROR assertions_passed=0 assertions_failed=0",
                case.name()
            );
            return ExitCode::from(2);
        }
    };
    // Entry.Init may retain the table even when it rejects the mutated prefix
    // or title hash; preserve the table and callback context for process life.
    let mock: &'static mut MockHost = Box::leak(Box::new(MockHost::new()));
    match case {
        Case::ShortPrefix => {
            mock.set_prefix(8);
            println!("evidence short_prefix.mock_prefix_size=8");
        }
        Case::WrongNativeTitle => {
            mock.set_hash([0u8; 32]);
            println!("evidence wrong_native_title.mock_hash={}", "00".repeat(32));
        }
        _ => unreachable!("only start-rejection cases reach here"),
    }
    println!(
        "evidence bootstrap_path={}",
        plain_absolute(&bootstrap_path)
    );
    println!("evidence host_api_ptr=0x{:x}", mock.api() as usize);
    let bootstrap_path = PathBuf::from(plain_absolute(&bootstrap_path));
    match unsafe { NetFxBackend::start_with_host(&bootstrap_path, mock.api()) } {
        Err(err) => {
            println!("evidence start_with_host_error={err}");
            ev.check_bool(
                "start_with_host.rejected_as_expected",
                err.contains("returned status 2"),
                true,
            );
        }
        Ok(backend) => {
            println!(
                "evidence start_with_host=unexpected_ok bootstrap_path={}",
                backend.bootstrap_path().display()
            );
            ev.check_bool("start_with_host.rejected_as_expected", false, true);
        }
    }
    print_native_log(&mock);
    finish(case.name(), &ev)
}
