//! Folder discovery and post-present ticks for managed plugin generations.
//!
//! The bridge supplies no command callbacks. It publishes the HostApiV3
//! console tail and, only under the exact `SENTINEL_FACADE_SERVICES=1`
//! opt-in, the append-only HostApiV5 facade-services tail (focus/key/
//! control/tick observations, control disabling, bounded draw enqueue,
//! and resolution) over an inert-or-live V4 prefix:
//! print/is-open/request-open forward to the shared `commands::console_io`
//! queue and published state that the in-game menu services, while the
//! pre-existing log sink keeps its exact behavior. An optional copied native
//! service is separate from the optional copied World snapshot service and,
//! when configured, populates the V2 native tail of the same table. The title hash is bound
//! to the current executable so the existing managed request validator can
//! reject a request for another title.

use crate::native_call::ExecutionMode;
use sentinel_plugin::{
    Event, EventPhase, EventSource, Notify, Owner, PresentDispatcher, RegistrationHandle, Status,
    TitleDescriptor,
};
use sentinel_plugin_abi::managed_native::{NativeCallStatus, NativeRequestStateV1};
use sentinel_plugin_abi::{
    FACADE_HOST_EXTENSION_VERSION_V1, FACADE_MAX_PAYLOAD_BYTES_V1, FACADE_WORD_COUNT_V1,
    FacadeDrawKindV1, FacadeFocusV1, FacadeOperationV1, HostApiV1, HostApiV2, HostApiV3, HostApiV4,
    HostApiV5, WorldStatusV1, host_api_v2_prefix, host_api_v3_prefix, host_api_v4_prefix,
    host_api_v5_prefix,
};
use sentinel_plugin_dotnet_host::{
    CONTRACT_ASSEMBLY_NAME, NetFxBackend, PLUGIN_API_ASSEMBLY_NAME, STATUS_CLEANUP_FAULT,
    STATUS_OK, STATUS_RETAINED_CLOSED, STATUS_UNLOADED, StepResultV1, TickV1,
    sha256::{hex_lower, sha256_file_hex},
};
use sentinel_title_tick::vise_spawn::{
    SpawnEntity, SpawnFailure, SpawnKind, SpawnObservation, SpawnReceipt, SpawnTicket,
};
use sentinel_title_tick::world_source;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, TryLockError};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};

const MODE_HAPPY: &str = "happy";
const RELOAD_PEER: &str = "Sentinel.Managed.ReloadPeer.Peer";
const CONTROLS_ENTRY: &str = "Sentinel.Managed.Controls.Controls";
/// The only entry the on-demand trainer profile accepts.
const TRAINER_ENTRY: &str = "Sentinel.Managed.TrainerDemo.TrainerDemoPlugin";
/// Exact opt-in for the console-loaded trainer profile. Only the literal `1`
/// stages it; unset or any other value preserves ordinary startup.
pub const TRAINER_CONSOLE_ENV: &str = "SENTINEL_TRAINER_CONSOLE";
/// The trainer profile's own gates, exactly as `scripts/rph6-profile.ps1`
/// stages them. No new producer switch is introduced here: the ped-only
/// trainer mode, the world-spawn producer and strict startup are existing
/// switches, and the service `Arc`s prove how they were wired.
const TRAINER_PED_ONLY_ENV: &str = "SENTINEL_TRAINER_PED_ONLY";
const WORLD_SPAWN_ENV: &str = "SENTINEL_WORLD_SPAWN";
const PLUGIN_STRICT_ENV: &str = "SENTINEL_PLUGIN_STRICT";

fn env_is_one(name: &str) -> bool {
    matches!(std::env::var(name).ok().as_deref(), Some("1"))
}

fn trainer_ped_only_enabled() -> bool {
    env_is_one(TRAINER_PED_ONLY_ENV)
}

fn world_spawn_enabled() -> bool {
    env_is_one(WORLD_SPAWN_ENV)
}

fn trainer_strict() -> bool {
    env_is_one(PLUGIN_STRICT_ENV)
}

/// The host-side wiring the trainer's staged request depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrainerGates {
    ped_only: bool,
    world_spawn: bool,
    facade_services: bool,
    world_service: bool,
    spawn_service: bool,
}

impl TrainerGates {
    fn from_environment(facade_services: bool, world_service: bool, spawn_service: bool) -> Self {
        Self {
            ped_only: trainer_ped_only_enabled(),
            world_spawn: world_spawn_enabled(),
            facade_services,
            world_service,
            spawn_service,
        }
    }
}

fn controls_profile<'a>(entries: impl IntoIterator<Item = &'a str>) -> bool {
    let mut entries = entries.into_iter();
    matches!(
        (entries.next(), entries.next(), entries.next()),
        (Some(CONTROLS_ENTRY), None | Some(RELOAD_PEER), None)
            | (Some(RELOAD_PEER), Some(CONTROLS_ENTRY), None)
    )
}

fn trainer_console_enabled_from(value: Option<&str>) -> bool {
    matches!(value, Some("1"))
}

fn trainer_console_enabled() -> bool {
    trainer_console_enabled_from(std::env::var(TRAINER_CONSOLE_ENV).ok().as_deref())
}

/// One validated managed load request (managed/ABI.md request lines): absolute
/// plugin path, exact entry type, plugin and contract SHA-256, title identity
/// and mode.
fn managed_request(
    candidate: &ManagedPluginCandidate,
    contract_hash: &str,
    title_identity: &str,
) -> String {
    let plugin_path = candidate.assembly_path.to_string_lossy().into_owned();
    [
        plugin_path.as_str(),
        candidate.entry_type.as_str(),
        candidate.sha256_hex.as_str(),
        contract_hash,
        title_identity,
        MODE_HAPPY,
    ]
    .join("\n")
}

/// Validate the trainer profile's discovery and required wiring before any
/// load: exactly one staged TrainerDemo, ped-only trainer mode, the world-spawn
/// producer, and the facade, world and spawn services its requests depend on.
/// A refusal leaves the trainer inactive; no caller falls back to an automatic
/// load, and a strict startup turns the refusal into a startup error.
fn trainer_candidate<'a>(
    entries: &[&'a str],
    gates: TrainerGates,
) -> Result<&'a str, String> {
    let mut trainers = entries.iter().copied().filter(|entry| *entry == TRAINER_ENTRY);
    let trainer = trainers
        .next()
        .ok_or_else(|| format!("no {TRAINER_ENTRY} entry was discovered"))?;
    if trainers.next().is_some() {
        return Err(format!("more than one {TRAINER_ENTRY} entry was discovered"));
    }
    if entries.len() != 1 {
        return Err(format!(
            "the trainer profile loads only {TRAINER_ENTRY}, but {} entries were discovered",
            entries.len()
        ));
    }
    if !gates.ped_only {
        return Err(format!("{TRAINER_PED_ONLY_ENV}=1 ped-only trainer mode is required"));
    }
    if !gates.world_spawn {
        return Err(format!("{WORLD_SPAWN_ENV}=1 world spawn is required"));
    }
    if !gates.facade_services {
        return Err(format!("{FACADE_SERVICES_ENV}=1 facade services are required"));
    }
    if !gates.world_service {
        return Err("the world service is required".into());
    }
    if !gates.spawn_service {
        return Err("the spawn service is required".into());
    }
    Ok(trainer)
}
const RELOAD_FIBER: &str = "Sentinel.Managed.TickFiberFixture.TickFiberFixturePlugin";

fn reload_pair<'a>(entries: impl IntoIterator<Item = &'a str>) -> bool {
    let mut entries = entries.into_iter();
    matches!((entries.next(), entries.next(), entries.next()),
        (Some(RELOAD_PEER), Some(RELOAD_FIBER), None) |
        (Some(RELOAD_FIBER), Some(RELOAD_PEER), None))
}
const MAX_ENTRY_BYTES: u64 = 4096;
const MAX_ENTRY_CHARS: usize = 1024;
const MAX_REQUEST_PATH_UNITS: usize = 4096;
const MAX_LOG_LINE_BYTES: usize = 4096;
const MAX_LOG_LINES: usize = 256;
const MAX_LOG_BYTES: usize = 65536;
const UNLOAD_TIMEOUT_MS: u32 = 5000;
const TICK_WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(5);
const MANAGED_FRAME_TICKS_ENV: &str = "SENTINEL_MANAGED_FRAME_TICKS";
const MANAGED_TICK_STATS_INTERVAL: u64 = 120;
const MANAGED_TICK_LANE_TIMEOUT: Duration = Duration::from_secs(5);
/// Exact opt-in for the HostApiV5 facade-services tail: only the value
/// `1` publishes the append-only facade tail (the sentinel app parses
/// this variable and passes the resulting boolean into the loader).
pub const FACADE_SERVICES_ENV: &str = "SENTINEL_FACADE_SERVICES";
/// Input transport bounds, matching the managed `IInputServiceV1`
/// limits: virtual keys 1..254, input groups 0..255, controls 0..1023.
const FACADE_MIN_VIRTUAL_KEY: u64 = 1;
const FACADE_MAX_VIRTUAL_KEY: u64 = 254;
const FACADE_MAX_INPUT_GROUP: u64 = 255;
const FACADE_MAX_CONTROL: u64 = 1023;
/// Graphics transport bounds, matching the managed graphics contract
/// (`GraphicsContractV1`): text and font-name lengths are UTF-16 code
/// units (the managed `string.Length` measure the runtime also uses).
const FACADE_MAX_TEXT_UNITS: usize = 4096;
const FACADE_MAX_FONT_NAME_UNITS: usize = 128;
const FACADE_MAX_FONT_SIZE: f32 = 512.0;
const FACADE_MAX_LINE_THICKNESS: f32 = 64.0;
const FACADE_MAX_MARKER_DIAMETER: f32 = 512.0;
/// Checkpoint radius ceiling from the managed checkpoint contract
/// (`CheckpointContractV1.MaximumRadius`); the registry itself is
/// bounded to 128 records by the runtime.
const FACADE_MAX_CHECKPOINT_RADIUS: f32 = 10000.0;

static MANAGED_BACKEND_STARTED: AtomicBool = AtomicBool::new(false);
#[path = "managed_commands.rs"]
mod managed_commands;
#[cfg(test)]
#[path = "managed_clr_fixture.rs"]
pub(crate) mod clr_fixture;

/// A DLL explicitly opted into discovery by a matching `.entry` sidecar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedPluginCandidate {
    pub assembly_path: PathBuf,
    pub entry_type: String,
    pub sha256_hex: String,
}

/// Valid candidates and non-fatal sidecar/file warnings from one scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManagedPluginScan {
    pub plugins: Vec<ManagedPluginCandidate>,
    pub warnings: Vec<String>,
}

/// Resolve the managed plugin directory relative to the host executable.
/// An unset override uses `plugins\` beside the executable.
pub fn resolve_managed_plugin_directory(
    executable: &Path,
    override_directory: Option<&Path>,
) -> Result<PathBuf, String> {
    let executable = if executable.is_absolute() {
        executable.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("resolving current directory: {e}"))?
            .join(executable)
    };
    let base = executable.parent().ok_or_else(|| {
        format!(
            "host executable has no parent directory: {}",
            executable.display()
        )
    })?;
    let configured = override_directory.unwrap_or_else(|| Path::new("plugins"));
    let directory = if configured.is_absolute() {
        configured.to_path_buf()
    } else {
        base.join(configured)
    };
    let directory = if directory.exists() {
        fs::canonicalize(&directory)
            .map_err(|e| format!("resolving plugin directory {}: {e}", directory.display()))?
    } else if directory.is_absolute() {
        directory
    } else {
        std::env::current_dir()
            .map_err(|e| format!("resolving current directory: {e}"))?
            .join(directory)
    };
    Ok(plain_absolute(directory))
}

/// Scan one directory level for `<assembly>.dll` plus `<assembly>.entry`.
/// A sidecar contains one exact managed entry type full name. Shared Sentinel
/// assemblies are excluded even if a sidecar was accidentally placed beside one.
pub fn scan_managed_plugins(directory: &Path) -> Result<ManagedPluginScan, String> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ManagedPluginScan::default());
        }
        Err(error) => {
            return Err(format!(
                "reading plugin directory {}: {error}",
                directory.display()
            ));
        }
    };

    let mut dlls = Vec::new();
    let mut warnings = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warnings.push(format!(
                    "reading an entry in {}: {error}",
                    directory.display()
                ));
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                warnings.push(format!(
                    "reading file type for {}: {error}",
                    entry.path().display()
                ));
                continue;
            }
        };
        if !file_type.is_file() || !is_dll(&entry.path()) || is_shared_assembly(&entry.path()) {
            continue;
        }
        dlls.push(entry.path());
    }
    dlls.sort_by(|left, right| {
        left.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase()
            .cmp(
                &right
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase(),
            )
    });

    let mut plugins = Vec::new();
    for assembly in dlls {
        let sidecar = assembly.with_extension("entry");
        if !sidecar.is_file() {
            continue;
        }
        let metadata = match fs::metadata(&sidecar) {
            Ok(metadata) => metadata,
            Err(error) => {
                warnings.push(format!("reading {} metadata: {error}", sidecar.display()));
                continue;
            }
        };
        if metadata.len() > MAX_ENTRY_BYTES {
            warnings.push(format!(
                "{} exceeds the entry sidecar size limit",
                sidecar.display()
            ));
            continue;
        }
        let contents = match fs::read_to_string(&sidecar) {
            Ok(contents) => contents,
            Err(error) => {
                warnings.push(format!("reading {}: {error}", sidecar.display()));
                continue;
            }
        };
        let contents = contents.trim_start_matches('\u{feff}');
        let nonempty: Vec<_> = contents
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if nonempty.len() != 1 || nonempty[0].encode_utf16().count() > MAX_ENTRY_CHARS {
            warnings.push(format!(
                "{} must contain exactly one entry type of at most {MAX_ENTRY_CHARS} characters",
                sidecar.display()
            ));
            continue;
        }
        let entry_type = nonempty[0].to_owned();
        let assembly = match fs::canonicalize(&assembly) {
            Ok(path) => plain_absolute(path),
            Err(error) => {
                warnings.push(format!("resolving {}: {error}", assembly.display()));
                continue;
            }
        };
        if assembly
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .count()
            > MAX_REQUEST_PATH_UNITS
        {
            warnings.push(format!(
                "plugin path exceeds the managed request limit: {}",
                assembly.display()
            ));
            continue;
        }
        let sha256_hex = match sha256_file_hex(&assembly) {
            Ok(hash) => hash,
            Err(error) => {
                warnings.push(format!("hashing {}: {error}", assembly.display()));
                continue;
            }
        };
        plugins.push(ManagedPluginCandidate {
            assembly_path: assembly,
            entry_type,
            sha256_hex,
        });
    }
    Ok(ManagedPluginScan { plugins, warnings })
}

/// Process-resident managed plugin host. Active tokens are driven only by the
/// shared production PresentDispatcher; failed-load cleanup tokens are retained
/// here and never receive a tick callback.
pub struct ManagedPluginHost {
    backend: Arc<NetFxBackend>,
    dispatcher: Arc<PresentDispatcher>,
    generations: Vec<ManagedGeneration>,
    log_state: &'static ManagedHostState,
    tick_lane: Option<ManagedTickLane>,
    native_service: Option<Arc<crate::native_call::NativeCallService>>,
    world_service: Option<Arc<crate::world::WorldService>>,
    spawn_service: Option<Arc<crate::spawn::SpawnService>>,
    facade_services: bool,
}

struct ManagedGeneration {
    token: Option<u64>,
    worker_token: Option<Arc<AtomicU64>>,
    assembly_path: PathBuf,
    owner: Owner,
    present_handle: Option<RegistrationHandle>,
    closing: Arc<AtomicBool>,
    tickable: bool,
    tick_worker: Option<ManagedTickWorker>,
    tick_core: Option<Arc<ManagedTickCore>>,
}

#[derive(Default)]
struct ManagedTickState {
    last_frame: Option<u64>,
    last_at: Option<Instant>,
    finished: bool,
}

#[derive(Default)]
pub(crate) struct ManagedHostState {
    pub(crate) spawn_service: Option<Arc<crate::spawn::SpawnService>>,
    log_lines: Mutex<Vec<String>>,
}

/// The opt-in gate is deliberately exact: only `SENTINEL_MANAGED_FRAME_TICKS=1`
/// selects the dedicated lane. Unset and every other value preserve the
/// historical synchronous callback behaviour.
fn managed_frame_ticks_enabled() -> bool {
    managed_frame_ticks_enabled_from(std::env::var(MANAGED_FRAME_TICKS_ENV).ok().as_deref())
}

fn managed_frame_ticks_enabled_from(value: Option<&str>) -> bool {
    matches!(value, Some("1"))
}

/// One managed `Advance` callable. Production binds this to
/// `NetFxBackend::advance`; tests bind fakes. The returned pair is the
/// backend boundary status plus the validated step record.
type ManagedAdvanceFn = Arc<dyn Fn(TickV1) -> (i32, StepResultV1) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq)]
struct ManagedTickStats {
    delivered: u64,
    dropped: u64,
    max_delta_s: f64,
    /// Mean over delivered ticks that had a predecessor (the first tick's
    /// synthetic zero delta is not sampled).
    mean_delta_s: f64,
}

impl ManagedTickStats {
    fn counters(&self) -> String {
        format!(
            "delivered={} dropped={} max_delta_s={:.6} mean_delta_s={:.6}",
            self.delivered, self.dropped, self.max_delta_s, self.mean_delta_s
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManagedTickPublishOutcome {
    /// Stored as the one pending tick, replacing any previous pending tick.
    Accepted,
    /// Not a real frame tick (wrong phase/source, or host present had not
    /// returned). Never counted as dropped.
    NotTick,
    AccessDenied,
    /// Admission was sealed by close, under the same state lock that starts
    /// a tick.
    Closing,
    /// A real frame tick that was not stored: duplicate/non-increasing
    /// frame, finished generation, or `try_lock` contention.
    Dropped,
}

impl ManagedTickPublishOutcome {
    fn status(self) -> Status {
        match self {
            Self::Accepted | Self::NotTick | Self::Dropped => Status::Ok,
            Self::Closing => Status::Quiescing,
            Self::AccessDenied => Status::AccessDenied,
        }
    }
}

#[derive(Clone, Copy)]
struct ManagedPendingTick {
    frame: u64,
    published_at: Instant,
}

#[derive(Default)]
struct ManagedTickCoreState {
    pending: Option<ManagedPendingTick>,
    /// Highest frame accepted into the pending slot. Frames at or below
    /// this are rejected so an older frame can never replace a newer one.
    last_accepted_frame: Option<u64>,
    /// High-water clock of the last *delivered* tick. It never moves
    /// backward; a backward clock sample clamps its delta to zero and
    /// leaves this value unchanged.
    last_delivered_at: Option<Instant>,
    inflight: bool,
    closed: bool,
    finished: bool,
    delivered: u64,
    max_delta_s: f64,
    delta_sum_s: f64,
    delta_count: u64,
    delivered_since_log: u64,
    shutdown_stats_logged: bool,
}

fn managed_tick_stats_from_state(state: &ManagedTickCoreState, dropped: u64) -> ManagedTickStats {
    ManagedTickStats {
        delivered: state.delivered,
        dropped,
        max_delta_s: state.max_delta_s,
        mean_delta_s: if state.delta_count > 0 {
            state.delta_sum_s / state.delta_count as f64
        } else {
            0.0
        },
    }
}

/// Per-generation scheduler core for the dedicated tick lane. This is the
/// exact code production runs; tests drive it with a fake clock and fake
/// `Advance` callables.
///
/// Invariants:
/// - At most one pending tick per generation. A newer accepted frame
///   replaces the pending one (coalescing); dropped frames never replay,
///   so there are no catch-up bursts.
/// - The delivered `TickV1` delta spans the time since the last
///   *delivered* tick, accumulating gaps left by coalesced/dropped
///   frames. It is never merely the last presented-frame interval.
/// - Publication is nonblocking (`try_lock`). No lock in this core is
///   held across `Advance`.
/// - Close (`closed = true`, pending discarded) and tick start
///   (pending taken, `inflight = true`) are serialized by the same state
///   lock, so a tick either starts wholly before close or never starts.
struct ManagedTickCore {
    label: String,
    owner_id: u64,
    advance: ManagedAdvanceFn,
    state: Mutex<ManagedTickCoreState>,
    state_changed: Condvar,
    dropped: AtomicU64,
}

impl ManagedTickCore {
    fn new(label: impl Into<String>, owner_id: u64, advance: ManagedAdvanceFn) -> Self {
        Self {
            label: label.into(),
            owner_id,
            advance,
            state: Mutex::new(ManagedTickCoreState::default()),
            state_changed: Condvar::new(),
            dropped: AtomicU64::new(0),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ManagedTickCoreState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn count_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }

    /// Publish one present event. `now` is the injected clock sample:
    /// production passes `Instant::now()`; tests pass a fake clock. The
    /// same gating mirrors the synchronous dispatcher: only a real
    /// `Production` / `PostPresentNotification` event whose host present
    /// has returned is a tick.
    fn publish(&self, owner_id: u64, event: &Event, now: Instant) -> ManagedTickPublishOutcome {
        if owner_id != self.owner_id || event.owner_id != self.owner_id {
            return ManagedTickPublishOutcome::AccessDenied;
        }
        if event.phase != EventPhase::PostPresentNotification
            || event.source != EventSource::Production
            || !event.host_present_returned
        {
            return ManagedTickPublishOutcome::NotTick;
        }
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => {
                // Never block the present callback behind lane work.
                self.count_dropped();
                return ManagedTickPublishOutcome::Dropped;
            }
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };
        if state.closed {
            drop(state);
            self.count_dropped();
            return ManagedTickPublishOutcome::Closing;
        }
        if state.finished {
            drop(state);
            self.count_dropped();
            return ManagedTickPublishOutcome::Dropped;
        }
        if state
            .last_accepted_frame
            .is_some_and(|last| event.frame <= last)
        {
            drop(state);
            self.count_dropped();
            return ManagedTickPublishOutcome::Dropped;
        }
        if state
            .pending
            .replace(ManagedPendingTick {
                frame: event.frame,
                published_at: now,
            })
            .is_some()
        {
            self.count_dropped();
        }
        state.last_accepted_frame = Some(event.frame);
        ManagedTickPublishOutcome::Accepted
    }

    fn has_pending(&self) -> bool {
        self.lock_state().pending.is_some()
    }

    /// Seal admission and discard any pending tick. Idempotent. A tick
    /// already taken under this lock is inflight and is awaited via
    /// `wait_idle`; a tick still pending here will never start.
    fn begin_close(&self) {
        {
            let mut state = self.lock_state();
            state.closed = true;
            if state.pending.take().is_some() {
                self.count_dropped();
            }
        }
        self.state_changed.notify_all();
    }

    /// Wait (bounded, real clock) until no tick is inflight or pending.
    fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock_state();
        loop {
            if !state.inflight && state.pending.is_none() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (guard, _) = self
                .state_changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
        }
    }

    fn snapshot(&self) -> ManagedTickStats {
        let dropped = self.dropped.load(Ordering::SeqCst);
        let state = self.lock_state();
        managed_tick_stats_from_state(&state, dropped)
    }

    fn stats_log_line(&self) -> String {
        format!(
            "managed tick stats: {} {}",
            self.label,
            self.snapshot().counters()
        )
    }

    fn shutdown_log_line(&self) -> String {
        format!(
            "managed tick shutdown: {} {}",
            self.label,
            self.snapshot().counters()
        )
    }

    fn retained_log_line(&self) -> String {
        format!(
            "managed tick shutdown: {} {} retained=true",
            self.label,
            self.snapshot().counters()
        )
    }

    fn log_shutdown_stats_once(&self) {
        let should_log = {
            let mut state = self.lock_state();
            if state.shutdown_stats_logged {
                false
            } else {
                state.shutdown_stats_logged = true;
                true
            }
        };
        if should_log {
            eprintln!("{}", self.shutdown_log_line());
        }
    }

    /// Atomically (under the state lock, the same lock `begin_close`
    /// seals) take the pending tick for dispatch and account its delta
    /// against the last delivered tick.
    fn take_pending(&self) -> Option<(TickV1, u64)> {
        let mut state = self.lock_state();
        if state.inflight {
            // A tick is already executing for this generation. Leave
            // any pending tick untouched for a later start; never
            // overlap Advance calls, even if a caller invokes the
            // scheduler concurrently with the lane thread.
            return None;
        }
        if state.closed || state.finished {
            if state.pending.take().is_some() {
                self.count_dropped();
            }
            return None;
        }
        let pending = state.pending.take()?;
        let mut delta_seconds = 0.0;
        if let Some(previous) = state.last_delivered_at {
            delta_seconds = pending
                .published_at
                .saturating_duration_since(previous)
                .as_secs_f64();
            state.delta_sum_s += delta_seconds;
            state.delta_count += 1;
            if delta_seconds > state.max_delta_s {
                state.max_delta_s = delta_seconds;
            }
        }
        // Never move the high-water delivered clock backward.
        if state
            .last_delivered_at
            .is_none_or(|previous| pending.published_at > previous)
        {
            state.last_delivered_at = Some(pending.published_at);
        }
        state.inflight = true;
        state.delivered += 1;
        state.delivered_since_log += 1;
        Some((
            TickV1::new(pending.frame, delta_seconds, 0),
            state.delivered,
        ))
    }

    /// Execute one previously taken tick. No core lock is held across
    /// `Advance`. An ordinary Rust panic from the callable is caught and
    /// finalizes this generation as closed/faulted; other generations
    /// on the lane are unaffected. (The production FFI backend does not
    /// unwind managed exceptions across the boundary: its own
    /// `catch_unwind` already maps them to `STATUS_FAULT`, which the
    /// classification below treats as a per-generation fault.)
    fn execute_taken_tick(&self, tick: TickV1, delivered_number: u64) {
        let outcome =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.advance)(tick))) {
                Ok((boundary_status, result)) => classify_managed_advance(boundary_status, result),
                Err(_) => ManagedAdvanceOutcome::Fault,
            };
        let periodic_stats = {
            let mut state = self.lock_state();
            state.inflight = false;
            if outcome != ManagedAdvanceOutcome::Continue {
                state.finished = true;
                if outcome == ManagedAdvanceOutcome::Fault {
                    state.closed = true;
                }
                if state.pending.take().is_some() {
                    self.count_dropped();
                }
            }
            if state.delivered_since_log >= MANAGED_TICK_STATS_INTERVAL {
                state.delivered_since_log = 0;
                Some(managed_tick_stats_from_state(
                    &state,
                    self.dropped.load(Ordering::SeqCst),
                ))
            } else {
                None
            }
        };
        self.state_changed.notify_all();
        if outcome == ManagedAdvanceOutcome::Fault {
            eprintln!(
                "managed tick lane: generation faulted and closed: {}",
                self.label
            );
        }
        if delivered_number == 1 {
            eprintln!("{}", self.stats_log_line());
        }
        if let Some(stats) = periodic_stats {
            eprintln!("managed tick stats: {} {}", self.label, stats.counters());
        }
    }

    /// Take and execute the pending tick, if any. Returns whether an
    /// `Advance` ran. The dedicated lane thread calls this; tests call
    /// it directly on the same core.
    fn run_one_pending(&self) -> bool {
        let Some((tick, delivered_number)) = self.take_pending() else {
            return false;
        };
        self.execute_taken_tick(tick, delivered_number);
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManagedAdvanceOutcome {
    Continue,
    Completed,
    Fault,
}

fn classify_managed_advance(boundary_status: i32, result: StepResultV1) -> ManagedAdvanceOutcome {
    if boundary_status != STATUS_OK {
        return ManagedAdvanceOutcome::Fault;
    }
    match result.status {
        0 => ManagedAdvanceOutcome::Continue,
        7 => ManagedAdvanceOutcome::Completed,
        _ => ManagedAdvanceOutcome::Fault,
    }
}

#[derive(Default)]
struct ManagedTickLaneState {
    cores: Vec<Arc<ManagedTickCore>>,
    closing: bool,
    /// Round-robin cursor: the next grant search starts here so a
    /// generation with a continuous pending backlog cannot starve the
    /// generations registered after it.
    next_core: usize,
}

struct ManagedTickLaneRuntime {
    state: Mutex<ManagedTickLaneState>,
}

impl ManagedTickLaneRuntime {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, ManagedTickLaneState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The single dedicated ordinary OS thread that executes every managed
/// `Advance` in lane mode. One thread means advances never overlap —
/// within a generation or across generations (preserving the
/// serialization the synchronous present callback provided) — while a
/// fault is finalized against only its own generation's core.
struct ManagedTickLane {
    runtime: Arc<ManagedTickLaneRuntime>,
    handle: Option<JoinHandle<()>>,
}

impl ManagedTickLane {
    fn spawn() -> Result<Self, String> {
        let runtime = Arc::new(ManagedTickLaneRuntime {
            state: Mutex::new(ManagedTickLaneState::default()),
        });
        let lane_runtime = Arc::clone(&runtime);
        let handle = std::thread::Builder::new()
            .name("sentinel-managed-tick-lane".to_string())
            .spawn(move || managed_tick_lane_loop(lane_runtime))
            .map_err(|error| format!("spawning dedicated managed tick lane: {error}"))?;
        Ok(Self {
            runtime,
            handle: Some(handle),
        })
    }

    /// Handle for nonblocking `unpark` wakeups. The present callback
    /// captures this directly: after a successful `try_lock`
    /// publication it calls `unpark` without taking any lock. `unpark`
    /// carries a durable token, so a wakeup racing ahead of `park` is
    /// not lost.
    fn thread_handle(&self) -> Thread {
        self.handle
            .as_ref()
            .expect("managed tick lane handle present before stop")
            .thread()
            .clone()
    }

    fn wake(&self) {
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }

    fn register(&self, core: Arc<ManagedTickCore>) {
        self.runtime.lock_state().cores.push(core);
    }

    fn unregister(&self, core: &Arc<ManagedTickCore>) {
        let mut state = self.runtime.lock_state();
        state
            .cores
            .retain(|candidate| !Arc::ptr_eq(candidate, core));
    }

    /// Signal closing and join only after the thread reports finished.
    /// A deadline leaves the handle owned for retry or detached by Drop.
    fn stop(&mut self) {
        let _ = self.stop_until(Instant::now() + MANAGED_TICK_LANE_TIMEOUT);
    }

    fn request_stop(&self) {
        {
            let mut state = self.runtime.lock_state();
            state.closing = true;
        }
        self.wake();
    }

    fn stop_until(&mut self, deadline: Instant) -> bool {
        self.request_stop();
        while self
            .handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        true
    }
}

fn managed_tick_lane_loop(runtime: Arc<ManagedTickLaneRuntime>) {
    loop {
        let core = {
            let mut state = runtime.lock_state();
            loop {
                if state.closing {
                    return;
                }
                // Round-robin grant search starting at the cursor
                // left by the previous grant.
                let mut picked = None;
                for offset in 0..state.cores.len() {
                    let index = (state.next_core + offset) % state.cores.len();
                    if state.cores[index].has_pending() {
                        picked = Some(index);
                        break;
                    }
                }
                if let Some(index) = picked {
                    state.next_core = (index + 1) % state.cores.len();
                    break state.cores[index].clone();
                }
                // Park without holding the lane lock. A publication's
                // `unpark` token is durable, so waking before this
                // park cannot be missed; spurious parks just re-scan.
                drop(state);
                std::thread::park();
                state = runtime.lock_state();
            }
        };
        // No lane or core lock is held while `Advance` runs.
        core.run_one_pending();
    }
}

/// Build and leak the process-lifetime managed host table published to
/// `Entry.Init`: the complete `HostApiV1` prefix, the `HostApiV2` native
/// tail (populated only when a copied native service is configured), and
/// the append-only `HostApiV3` console tail.
///
/// `service.host_api` forcibly sets `v1.prefix_size` to the V2 prefix
/// (168); the published table advertises the full V3 prefix (208) instead.
/// Tail readers gate independently on the advertised prefix
/// (`read_host_api_v2` / `read_host_api_v3` and their managed capture
/// counterparts), so the reset keeps the service's native tail fields
/// exactly as published while also exposing the console tail.
///
/// # Safety
/// `v1.ctx` and the `v1` title-path pointee must remain valid and unmoved
/// for the rest of the process, as must the native service when one is
/// configured: the exact service `Arc` is retained independently of any
/// host, mirroring the previous inline publication.
unsafe fn leak_host_api_v3(
    v1: HostApiV1,
    console_ctx: *mut c_void,
    native_service: &Option<Arc<crate::native_call::NativeCallService>>,
) -> &'static HostApiV3 {
    let v2 = if let Some(service) = native_service {
        // Entry.Init roots callback pointers for process life, including on
        // startup failure. Retain this exact Arc independently of this host.
        std::mem::forget(Arc::clone(service));
        // SAFETY: the exact service Arc is retained above; V1 state/path,
        // the callback code and this table remain valid for process life.
        let mut table = unsafe { service.host_api(v1) };
        table.v1.prefix_size = host_api_v3_prefix();
        table
    } else {
        HostApiV2 {
            v1,
            native_version: sentinel_plugin_abi::NATIVE_HOST_EXTENSION_VERSION_V1,
            native_size: host_api_v2_prefix(),
            native_ctx: std::ptr::null_mut(),
            call_native: None,
            poll_native: None,
            cancel_native: None,
        }
    };
    Box::leak(Box::new(HostApiV3 {
        v2,
        console_version: sentinel_plugin_abi::CONSOLE_HOST_EXTENSION_VERSION_V1,
        console_size: host_api_v3_prefix(),
        console_ctx,
        console_print: Some(managed_console_print),
        console_is_open: Some(managed_console_is_open),
        console_request_open: Some(managed_console_request_open),
    }))
}

/// Build an inert V4 block over a complete V3 table: a valid world
/// version and size with a null context and no world callbacks, mirroring
/// the inert native tail `leak_host_api_v3` publishes when no native
/// service is configured. The block exists so a facade-enabled table
/// keeps the facade tail at its fixed 264 offset when the world service
/// is absent; `read_host_api_v4` reports it as missing, never as a live
/// world extension.
fn inert_host_api_v4(mut v3: HostApiV3) -> HostApiV4 {
    v3.v2.v1.prefix_size = host_api_v4_prefix();
    HostApiV4 {
        v3,
        world_version: sentinel_plugin_abi::WORLD_VERSION_V1,
        world_size: host_api_v4_prefix(),
        world_ctx: std::ptr::null_mut(),
        world_open: None,
        world_snapshot: None,
        world_entities: None,
        world_mutate: None,
        world_close: None,
    }
}

#[cfg(test)]
unsafe fn leak_managed_host_api(
    v1: HostApiV1,
    console_ctx: *mut c_void,
    native_service: &Option<Arc<crate::native_call::NativeCallService>>,
    world_service: &Option<Arc<crate::world::WorldService>>,
    facade_services: bool,
) -> &'static HostApiV1 {
    unsafe {
        leak_managed_host_api_with_spawn(
            v1, console_ctx, native_service, world_service, facade_services, false,
        )
    }
}

/// Publish the optional V4 world, V5 facade, and V6 spawn extensions.
/// Absent tails inside the advertised prefix carry null callbacks.
///
/// # Safety
/// V1 state and paths meet `leak_host_api_v3`'s process-lifetime contract.
/// For V6, V1 context must also retain the configured `SpawnService`.
unsafe fn leak_managed_host_api_with_spawn(
    v1: HostApiV1,
    console_ctx: *mut c_void,
    native_service: &Option<Arc<crate::native_call::NativeCallService>>,
    world_service: &Option<Arc<crate::world::WorldService>>,
    facade_services: bool,
    spawn_service: bool,
) -> &'static HostApiV1 {
    let v3 = unsafe { leak_host_api_v3(v1, console_ctx, native_service) };
    if !facade_services && !spawn_service {
        if let Some(service) = world_service {
            std::mem::forget(Arc::clone(service));
            let v4 = unsafe { service.host_api(*v3) };
            return &Box::leak(Box::new(v4)).v3.v2.v1;
        }
        return &v3.v2.v1;
    }
    let v4 = if let Some(service) = world_service {
        std::mem::forget(Arc::clone(service));
        // SAFETY: same retention contract as the non-facade branch above.
        unsafe { service.host_api(*v3) }
    } else {
        inert_host_api_v4(*v3)
    };
    let mut v5 = HostApiV5 {
        v4,
        facade_version: FACADE_HOST_EXTENSION_VERSION_V1,
        facade_size: host_api_v5_prefix(),
        facade_ctx: if facade_services {
            console_ctx
        } else {
            std::ptr::null_mut()
        },
        facade_call: facade_services.then_some(managed_facade_call),
    };
    if spawn_service {
        return &Box::leak(Box::new(crate::spawn::extend_host_api(v5))).v5.v4.v3.v2.v1;
    }
    v5.v4.v3.v2.v1.prefix_size = host_api_v5_prefix();
    &Box::leak(Box::new(v5)).v4.v3.v2.v1
}

impl ManagedPluginHost {
    /// Start the existing resident .NET Framework backend and load each
    /// discovered plugin as its own managed generation.
    pub fn load_directory(
        plugin_directory: &Path,
        bootstrap_assembly: &Path,
        contract_assembly: &Path,
        descriptor: &TitleDescriptor,
        title_base: usize,
        dispatcher: Arc<PresentDispatcher>,
    ) -> Result<Option<Self>, String> {
        Self::load_directory_with_native_service(
            plugin_directory,
            bootstrap_assembly,
            contract_assembly,
            descriptor,
            title_base,
            dispatcher,
            None,
        )
    }

    pub fn load_directory_with_native_service(
        plugin_directory: &Path,
        bootstrap_assembly: &Path,
        contract_assembly: &Path,
        descriptor: &TitleDescriptor,
        title_base: usize,
        dispatcher: Arc<PresentDispatcher>,
        native_service: Option<Arc<crate::native_call::NativeCallService>>,
    ) -> Result<Option<Self>, String> {
        Self::load_directory_with_services(
            plugin_directory,
            bootstrap_assembly,
            contract_assembly,
            descriptor,
            title_base,
            dispatcher,
            native_service,
            None,
        )
    }

    pub fn load_directory_with_services(
        plugin_directory: &Path,
        bootstrap_assembly: &Path,
        contract_assembly: &Path,
        descriptor: &TitleDescriptor,
        title_base: usize,
        dispatcher: Arc<PresentDispatcher>,
        native_service: Option<Arc<crate::native_call::NativeCallService>>,
        world_service: Option<Arc<crate::world::WorldService>>,
    ) -> Result<Option<Self>, String> {
        Self::load_directory_with_facade_services(
            plugin_directory,
            bootstrap_assembly,
            contract_assembly,
            descriptor,
            title_base,
            dispatcher,
            native_service,
            world_service,
            false,
        )
    }

    /// Load with the HostApiV5 facade-services tail gated by the exact
    /// `facade_services` opt-in (the app layer derives it from
    /// `SENTINEL_FACADE_SERVICES=1` only). The facade tail is captured
    /// independently of the native, console, and world tails.
    pub fn load_directory_with_facade_services(
        plugin_directory: &Path,
        bootstrap_assembly: &Path,
        contract_assembly: &Path,
        descriptor: &TitleDescriptor,
        title_base: usize,
        dispatcher: Arc<PresentDispatcher>,
        native_service: Option<Arc<crate::native_call::NativeCallService>>,
        world_service: Option<Arc<crate::world::WorldService>>,
        facade_services: bool,
    ) -> Result<Option<Self>, String> {
        Self::load_directory_with_spawn_service(
            plugin_directory,
            bootstrap_assembly,
            contract_assembly,
            descriptor,
            title_base,
            dispatcher,
            native_service,
            world_service,
            facade_services,
            None,
        )
    }

    pub fn load_directory_with_spawn_service(
        plugin_directory: &Path,
        bootstrap_assembly: &Path,
        contract_assembly: &Path,
        descriptor: &TitleDescriptor,
        title_base: usize,
        dispatcher: Arc<PresentDispatcher>,
        native_service: Option<Arc<crate::native_call::NativeCallService>>,
        world_service: Option<Arc<crate::world::WorldService>>,
        facade_services: bool,
        spawn_service: Option<Arc<crate::spawn::SpawnService>>,
    ) -> Result<Option<Self>, String> {
        let scan = scan_managed_plugins(plugin_directory)?;
        for warning in scan.warnings {
            eprintln!("managed plugin scan: {warning}");
        }
        let trainer_requested = trainer_console_enabled();
        if scan.plugins.is_empty() {
            if trainer_requested {
                let message = "rph6 trainer profile not activated: no managed plugin with an entry sidecar was discovered; the trainer stays inactive".to_owned();
                eprintln!("{message}");
                if trainer_strict() {
                    return Err(message);
                }
            }
            return Ok(None);
        }
        if !bootstrap_assembly.is_absolute() || !bootstrap_assembly.is_file() {
            return Err(format!(
                "managed bootstrap assembly is missing or not absolute: {}",
                bootstrap_assembly.display()
            ));
        }
        if !contract_assembly.is_absolute() || !contract_assembly.is_file() {
            return Err(format!(
                "managed contract assembly is missing or not absolute: {}",
                contract_assembly.display()
            ));
        }
        let bootstrap_directory = bootstrap_assembly.parent().ok_or_else(|| {
            format!(
                "managed bootstrap has no parent directory: {}",
                bootstrap_assembly.display()
            )
        })?;
        let expected_contract = fs::canonicalize(bootstrap_directory.join(CONTRACT_ASSEMBLY_NAME))
            .map_err(|e| format!("resolving the bootstrap-side managed contract: {e}"))?;
        let contract_path = fs::canonicalize(contract_assembly).map_err(|e| {
            format!(
                "resolving managed contract {}: {e}",
                contract_assembly.display()
            )
        })?;
        if expected_contract != contract_path {
            return Err(format!(
                "managed contract must be the bootstrap-side assembly {}",
                expected_contract.display()
            ));
        }
        let plugin_api = bootstrap_directory.join(PLUGIN_API_ASSEMBLY_NAME);
        if !plugin_api.is_file() {
            return Err(format!(
                "managed plugin API assembly is missing: {}",
                plugin_api.display()
            ));
        }
        let contract_hash = sha256_file_hex(contract_assembly).map_err(|e| {
            format!(
                "hashing managed contract {}: {e}",
                contract_assembly.display()
            )
        })?;
        let title_identity = hex_lower(&descriptor.original_hash);
        // Opt-in trainer profile: validate discovery and every required service
        // before the backend or any generation exists, then keep the validated
        // request on a dormant worker until `rphload trainer`. A refusal leaves
        // the trainer inactive and never falls back to an automatic load.
        let mut trainer: Option<(ManagedPluginCandidate, String)> = None;
        if trainer_requested {
            let entries: Vec<&str> = scan
                .plugins
                .iter()
                .map(|plugin| plugin.entry_type.as_str())
                .collect();
            let validated = trainer_candidate(
                &entries,
                TrainerGates::from_environment(
                    facade_services,
                    world_service.is_some(),
                    spawn_service.is_some(),
                ),
            );
            match validated {
                Ok(_) => {
                    let candidate = scan
                        .plugins
                        .iter()
                        .find(|plugin| plugin.entry_type == TRAINER_ENTRY)
                        .cloned()
                        .expect("validated trainer candidate");
                    let request = managed_request(&candidate, &contract_hash, &title_identity);
                    eprintln!(
                        "rph6 trainer profile: discovery validated {TRAINER_ENTRY}; request retained on a dormant worker"
                    );
                    trainer = Some((candidate, request));
                }
                Err(error) => {
                    let message = format!(
                        "rph6 trainer profile not activated: {error}; the trainer stays inactive and nothing is loaded automatically"
                    );
                    eprintln!("{message}");
                    if trainer_strict() {
                        return Err(message);
                    }
                    return Ok(None);
                }
            }
        }
        if MANAGED_BACKEND_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err("the process-resident managed backend was already started".into());
        }
        // Spawn the dedicated lane before the backend or any plugin
        // generation exists. If the explicit opt-in cannot provide its
        // dedicated thread, fail closed here with no managed resources
        // loaded rather than silently falling back to synchronous ticks
        // on the present thread.
        // VEH mode takes precedence over the dedicated lane: VEH-owned
        // native calls execute on the title/HIT thread, so a synchronous
        // or shared-lane Advance there is unsafe; per-generation workers
        // are mandatory in that mode. Decide before the lane spawn so
        // the lane exists only when explicitly enabled *and* VEH mode
        // is off.
        let veh_tick_worker = spawn_service.is_some()
            || native_service.as_ref().is_some_and(|service| {
                service.execution_mode() == ExecutionMode::VehOwnedHit
            });
        if veh_tick_worker {
            eprintln!(
                "managed plugins: VEH-owned native service; post-present ticks run on per-generation workers"
            );
        }
        let lane_enabled = managed_frame_ticks_enabled() && !veh_tick_worker;
        let mut tick_lane: Option<ManagedTickLane> = None;
        if lane_enabled {
            tick_lane = match ManagedTickLane::spawn() {
                Ok(lane) => {
                    eprintln!(
                        "managed tick lane: dedicated mode enabled {}=1 stats_interval={} pending=latest-only coalesced dispatch_thread=dedicated-os-thread",
                        MANAGED_FRAME_TICKS_ENV, MANAGED_TICK_STATS_INTERVAL
                    );
                    Some(lane)
                }
                Err(error) => {
                    MANAGED_BACKEND_STARTED.store(false, Ordering::SeqCst);
                    return Err(format!(
                        "managed tick lane: dedicated thread unavailable ({error}); refusing synchronous fallback"
                    ));
                }
            };
        }
        let title_path: &'static [u16] =
            Box::leak(wide_path(&descriptor.original_path).into_boxed_slice());
        let state: &'static ManagedHostState = Box::leak(Box::new(ManagedHostState {
            spawn_service: spawn_service.clone(),
            ..ManagedHostState::default()
        }));
        let state_ptr = (state as *const ManagedHostState)
            .cast_mut()
            .cast::<c_void>();
        // Optional tails preserve the complete V1 prefix and negotiate
        // independently. World transport never confers a title read phase.
        let v1 = HostApiV1 {
            version: sentinel_plugin_abi::ABI_VERSION_V1,
            prefix_size: host_api_v3_prefix(),
            log: Some(managed_log),
            ctx: state_ptr,
            title_base,
            title_path_ptr: if title_path.is_empty() {
                std::ptr::null()
            } else {
                title_path.as_ptr()
            },
            title_path_len: title_path.len(),
            original_hash: descriptor.original_hash,
            native_call_readonly: None,
            register_command: None,
            unregister_command: None,
            execute_command: None,
            invoke_native: None,
            drain_native_invokes: None,
        };
        if facade_services {
            eprintln!(
                "managed facade services: {}=1; publishing HostApiV5 facade tail (prefix={})",
                FACADE_SERVICES_ENV,
                host_api_v5_prefix()
            );
        }
        if spawn_service.is_some() {
            eprintln!(
                "managed spawn service: publishing HostApiV6 (prefix={})",
                sentinel_plugin_abi::host_api_v6_prefix()
            );
        }
        // SAFETY: state/path/table and each published service Arc are
        // retained for process life. Callbacks borrow ABI buffers only
        // during their calls and provide no command registration.
        let reload_dir = std::env::var_os("SENTINEL_FIBER_RELOAD_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute() && veh_tick_worker &&
                reload_pair(scan.plugins.iter().map(|p| p.entry_type.as_str())));
        // The native callback context has one permanent owner. The scheduling
        // fixtures need no world access, so keep these services host-side.
        let controls_demo = facade_services && veh_tick_worker
            && std::env::var("SENTINEL_CONTROLS_DEMO").as_deref() == Ok("1")
            && controls_profile(scan.plugins.iter().map(|p| p.entry_type.as_str()));
        let api = if controls_demo {
            eprintln!("controls demo: facade only, F5 load F6 unload F9 reload");
            unsafe { leak_managed_host_api_with_spawn(v1, state_ptr, &None, &None, true, false) }
        } else if reload_dir.is_some() {
            eprintln!("managed reload pair: console only, no native or world callbacks");
            unsafe { &leak_host_api_v3(v1, state_ptr, &None).v2.v1 }
        } else { unsafe {
            leak_managed_host_api_with_spawn(
                v1,
                state_ptr,
                &native_service,
                &world_service,
                facade_services,
                spawn_service.is_some(),
            )
        }};
        let backend = match unsafe {
            NetFxBackend::start_with_host(bootstrap_assembly, api as *const HostApiV1)
        } {
            Ok(backend) => backend,
            Err(error) => {
                if let Some(service) = &world_service {
                    service.close_all();
                }
                if let Some(service) = &spawn_service {
                    service.close_all();
                }
                if let Some(lane) = &mut tick_lane {
                    lane.stop();
                }
                return Err(error);
            }
        };

        let mut generations = Vec::new();
        let mut tickable = Vec::new();
        for candidate in scan.plugins {
            if trainer.is_some() && candidate.entry_type == TRAINER_ENTRY {
                // Staged for the dormant worker: startup never loads it.
                continue;
            }
            let request = managed_request(&candidate, &contract_hash, &title_identity);
            match backend.load(&request) {
                Ok(token) => {
                    eprintln!(
                        "managed plugin loaded: {} entry={} token={token}",
                        candidate.assembly_path.display(),
                        candidate.entry_type
                    );
                    tickable.push((token, candidate, request, None));
                }
                Err(error) => {
                    let cleanup_token = error.cleanup_token;
                    eprintln!(
                        "managed plugin rejected {} ({}) status={}",
                        candidate.assembly_path.display(),
                        candidate.entry_type,
                        error.status
                    );
                    if controls_demo && candidate.entry_type == CONTROLS_ENTRY {
                        // Keep the registered recovery worker even when the first
                        // generation fails. A retained token is cleanup-only.
                        tickable.push((cleanup_token.unwrap_or(0), candidate, request, Some(error.status)));
                        continue;
                    }
                    if let Some(token) = cleanup_token {
                        let status = backend.unload(token, UNLOAD_TIMEOUT_MS);
                        if status == STATUS_UNLOADED || status == STATUS_CLEANUP_FAULT {
                            if status == STATUS_CLEANUP_FAULT {
                                eprintln!(
                                    "managed plugin cleanup fault after failed load: {}",
                                    candidate.assembly_path.display()
                                );
                            }
                        } else {
                            eprintln!(
                                "managed plugin cleanup retained token={token} status={status}: {}",
                                candidate.assembly_path.display()
                            );
                            generations.push(ManagedGeneration::cleanup_only(token, candidate));
                        }
                    }
                }
            }
        }

        let backend = Arc::new(backend);
        // `tick_lane` was spawned before the backend started; when the
        // opt-in is set (and VEH mode is off, per the decision above) it
        // is always `Some` here (spawn failure already returned an
        // error above). In VEH mode it is `None` and each generation
        // gets its own `ManagedTickWorker` instead.
        for (token, candidate, request, initial_failure) in tickable {
            let mut worker_token = None;
            let owner = Owner::new();
            let tick_state = Arc::new(Mutex::new(ManagedTickState::default()));
            let closing = Arc::new(AtomicBool::new(false));
            let owner_id = owner.id();
            // Precedence: VEH per-generation worker > optional lane > sync.
            let mut tick_worker: Option<ManagedTickWorker> = None;
            let mut tick_core: Option<Arc<ManagedTickCore>> = None;
            let mut callback: Option<Notify> = None;
            if veh_tick_worker {
                let worker_backend = Arc::clone(&backend);
                let peer = candidate.entry_type == RELOAD_PEER;
                let control = reload_dir.clone();
                let lifecycle = (controls_demo && candidate.entry_type == CONTROLS_ENTRY)
                    .then(sentinel_plugin::facade::bind_lifecycle)
                    .flatten();
                let slot = Arc::new(AtomicU64::new(token));
                if let Some(binding) = &lifecycle {
                    binding.observe(token, sentinel_plugin::facade::PluginState::Running, None);
                }
                let mut controls_worker = managed_commands::ControlsWorker::new(slot.clone(), request.clone());
                if let (Some(binding), Some(code)) = (&lifecycle, initial_failure) {
                    controls_worker.initial_failure(binding, code);
                }
                worker_token = Some(slot.clone());
                let mut seen = vec![token];
                let mut cutoff = None;
                let stopping = closing.clone();
                match ManagedTickWorker::spawn(
                    Arc::clone(&tick_state),
                    Arc::clone(&closing),
                    owner_id,
                    move |tick, published| {
                        if let Some(binding) = &lifecycle {
                            return controls_worker.run(binding, &stopping, tick, published, &worker_backend);
                        }
                        if cutoff.is_some_and(|at| published <= at) {
                            return (STATUS_OK, StepResultV1::new(STATUS_OK, 0));
                        }
                        let current = slot.load(Ordering::SeqCst);
                        let started = sentinel_plugin::frame_profile::start();
                        let result = worker_backend.advance(current, tick);
                        if let Some(started) = started {
                            sentinel_plugin::frame_profile::advanced(started);
                        }
                        let Some(dir) = &control else { return result };
                        if dir.join("finish").is_file() && !stopping.load(Ordering::SeqCst) {
                            let status = worker_backend.unload(current, UNLOAD_TIMEOUT_MS);
                            eprintln!("fiber finish token={current} frame={} status={status}", tick.index);
                            if status == STATUS_UNLOADED || status == STATUS_CLEANUP_FAULT {
                                slot.store(0, Ordering::SeqCst);
                            }
                            let code = if status == STATUS_UNLOADED { 7 } else { sentinel_plugin_dotnet_host::STATUS_FAULT };
                            return (STATUS_OK, StepResultV1::new(code, 0));
                        }
                        let round = seen.len();
                        if peer || round > 2
                            || result.0 != STATUS_OK
                            || result.1.status != STATUS_OK
                            || stopping.load(Ordering::SeqCst)
                            || !dir.join(format!("reload-{round}")).is_file()
                        {
                            return result;
                        }
                        let next = replace_token(
                            &slot,
                            &seen,
                            |old| worker_backend.unload(old, UNLOAD_TIMEOUT_MS),
                            || worker_backend.load(&request),
                        );
                        if let Ok(fresh) = next {
                            let stale = worker_backend.advance(current, tick).0;
                            eprintln!(
                                "fiber reload round={round} old={current} new={fresh} frame={} stale={stale}",
                                tick.index
                            );
                            if stale == sentinel_plugin_dotnet_host::STATUS_STALE_TOKEN {
                                seen.push(fresh);
                                cutoff = Some(Instant::now());
                                return result;
                            }
                        }
                        eprintln!("fiber reload failed round={round} result={next:?}");
                        let fault = sentinel_plugin_dotnet_host::STATUS_FAULT;
                        (fault, StepResultV1::new(fault, 0))
                    },
                ) {
                    Ok(worker) => {
                        let sender = worker.sender_clone();
                        let admission_closed = Arc::clone(&worker.admission_closed);
                        let notify_closing = Arc::clone(&closing);
                        tick_worker = Some(worker);
                        callback = Some(Arc::new(move |event| {
                            enqueue_managed_tick(
                                &sender,
                                &admission_closed,
                                &notify_closing,
                                owner_id,
                                event,
                                Instant::now(),
                            )
                        }));
                    }
                    Err(error) => {
                        eprintln!(
                            "managed plugin tick worker spawn failed ({error}) for {}; unloading",
                            candidate.assembly_path.display()
                        );
                    }
                }
            } else if let Some(lane) = &tick_lane {
                let advance_backend = Arc::clone(&backend);
                let advance: ManagedAdvanceFn =
                    Arc::new(move |tick| advance_backend.advance(token, tick));
                let core = Arc::new(ManagedTickCore::new(
                    candidate.assembly_path.display().to_string(),
                    owner_id,
                    advance,
                ));
                lane.register(Arc::clone(&core));
                let worker_thread = lane.thread_handle();
                tick_core = Some(Arc::clone(&core));
                callback = Some(Arc::new(move |event| {
                    let outcome = core.publish(owner_id, event, Instant::now());
                    if outcome == ManagedTickPublishOutcome::Accepted {
                        // Nonblocking: no lock is taken on the present
                        // callback path after publication.
                        worker_thread.unpark();
                    }
                    outcome.status()
                }));
            } else {
                let callback_backend = Arc::clone(&backend);
                let callback_state = Arc::clone(&tick_state);
                let callback_closing = Arc::clone(&closing);
                callback = Some(Arc::new(move |event| {
                    dispatch_managed_tick(
                        &callback_state,
                        &callback_closing,
                        owner_id,
                        event,
                        Instant::now(),
                        |tick| callback_backend.advance(token, tick),
                    )
                }));
            }
            let Some(callback) = callback else {
                // Worker dispatch is mandatory in VEH mode: never fall back
                // to a synchronous Advance on the dispatching thread.
                owner.close();
                closing.store(true, Ordering::SeqCst);
                let unload = backend.unload(token, UNLOAD_TIMEOUT_MS);
                eprintln!(
                    "managed plugin tick worker unavailable, unload={unload}: {}",
                    candidate.assembly_path.display()
                );
                if unload != STATUS_UNLOADED && unload != STATUS_CLEANUP_FAULT {
                    generations.push(ManagedGeneration::cleanup_only(token, candidate));
                }
                continue;
            };
            match dispatcher.register(&owner, callback) {
                Ok(handle) => generations.push(ManagedGeneration {
                    worker_token,
                    token: Some(token),
                    assembly_path: candidate.assembly_path,
                    owner,
                    present_handle: Some(handle),
                    closing,
                    tickable: true,
                    tick_worker,
                    tick_core,
                }),
                Err(status) => {
                    owner.close();
                    closing.store(true, Ordering::SeqCst);
                    if let Some(core) = &tick_core {
                        core.begin_close();
                    }
                    if let Some(lane) = &tick_lane {
                        if let Some(core) = &tick_core {
                            lane.unregister(core);
                        }
                    }
                    let worker_retained = tick_worker
                        .as_mut()
                        .is_some_and(|worker| worker.stop(TICK_WORKER_STOP_TIMEOUT).is_err());
                    if worker_retained {
                        eprintln!(
                            "managed plugin present registration failed status={status:?}; tick worker retained after bounded stop: {}",
                            candidate.assembly_path.display()
                        );
                        generations.push(ManagedGeneration {
                            worker_token,
                            token: Some(token),
                            assembly_path: candidate.assembly_path,
                            owner,
                            present_handle: None,
                            closing,
                            tickable: false,
                            tick_worker,
                            tick_core,
                        });
                    } else {
                        let unload = backend.unload(token, UNLOAD_TIMEOUT_MS);
                        eprintln!(
                            "managed plugin present registration failed status={status:?}, unload={unload}: {}",
                            candidate.assembly_path.display()
                        );
                        if unload != STATUS_UNLOADED && unload != STATUS_CLEANUP_FAULT {
                            let mut generation = ManagedGeneration::cleanup_only(token, candidate);
                            generation.tick_core = tick_core;
                            generations.push(generation);
                        }
                    }
                }
            }
        }

        if let Some((candidate, request)) = trainer {
            // One dormant trainer generation: generation zero, no load and no
            // tick until a bounded console request, and never unload token
            // zero. The worker slot is the cleanup owner; shutdown reads it.
            let slot = Arc::new(AtomicU64::new(0));
            let owner = Owner::new();
            let owner_id = owner.id();
            let closing = Arc::new(AtomicBool::new(false));
            let tick_state = Arc::new(Mutex::new(ManagedTickState::default()));
            let binding = sentinel_plugin::facade::bind_lifecycle_for(
                sentinel_plugin::facade::LifecycleTarget::Trainer,
            );
            match binding {
                Some(binding) => {
                    let worker_backend = Arc::clone(&backend);
                    let mut trainer_worker =
                        managed_commands::TrainerWorker::new(slot.clone(), request);
                    let stopping = closing.clone();
                    match ManagedTickWorker::spawn(
                        Arc::clone(&tick_state),
                        Arc::clone(&closing),
                        owner_id,
                        move |tick, published| {
                            trainer_worker.run(&binding, &stopping, tick, published, &worker_backend)
                        },
                    ) {
                        Ok(worker) => {
                            let sender = worker.sender_clone();
                            let admission_closed = Arc::clone(&worker.admission_closed);
                            let notify_closing = Arc::clone(&closing);
                            let callback: Notify = Arc::new(move |event| {
                                enqueue_managed_tick(
                                    &sender,
                                    &admission_closed,
                                    &notify_closing,
                                    owner_id,
                                    event,
                                    Instant::now(),
                                )
                            });
                            match dispatcher.register(&owner, callback) {
                                Ok(handle) => {
                                    eprintln!("rph6 trainer registered generation=0 state=Unloaded");
                                    generations.push(ManagedGeneration {
                                        worker_token: Some(slot),
                                        token: Some(0),
                                        assembly_path: candidate.assembly_path,
                                        owner,
                                        present_handle: Some(handle),
                                        closing,
                                        tickable: true,
                                        tick_worker: Some(worker),
                                        tick_core: None,
                                    });
                                }
                                Err(status) => {
                                    // Nothing was loaded, so there is no token to
                                    // clean up; stop admission and report.
                                    owner.close();
                                    closing.store(true, Ordering::SeqCst);
                                    let mut retained = worker;
                                    retained.admission_closed.store(true, Ordering::SeqCst);
                                    match retained.stop(TICK_WORKER_STOP_TIMEOUT) {
                                        Ok(()) => eprintln!(
                                            "rph6 trainer registration failed status={status:?}; the trainer stays inactive: {}",
                                            candidate.assembly_path.display()
                                        ),
                                        Err(error) => eprintln!(
                                            "rph6 trainer registration failed status={status:?}; tick worker retained ({error}): {}",
                                            candidate.assembly_path.display()
                                        ),
                                    }
                                }
                            }
                        }
                        Err(error) => eprintln!(
                            "rph6 trainer registration failed: tick worker unavailable ({error}); the trainer stays inactive: {}",
                            candidate.assembly_path.display()
                        ),
                    }
                }
                None => eprintln!(
                    "rph6 trainer registration failed: the facade trainer binding is unavailable; the trainer stays inactive: {}",
                    candidate.assembly_path.display()
                ),
            }
        }

        Ok(Some(Self {
            backend,
            dispatcher,
            generations,
            log_state: state,
            tick_lane,
            native_service,
            world_service,
            spawn_service,
            facade_services,
        }))
    }

    /// Whether the HostApiV5 facade-services tail was published for
    /// this host (exact `SENTINEL_FACADE_SERVICES=1` opt-in).
    pub fn facade_services_enabled(&self) -> bool {
        self.facade_services
    }

    /// A snapshot of bounded managed plugin log messages.
    pub fn logs(&self) -> Vec<String> {
        match self.log_state.log_lines.lock() {
            Ok(lines) => lines.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Close callback admission, drain dispatcher entries, and unload every
    /// generation. A non-terminal managed result remains owned for retry.
    ///
    /// One total deadline bounds the whole shutdown: every present
    /// unregister, owner/entry drain, VEH tick-worker stop,
    /// dedicated-lane close/idle wait, and `backend.unload` consumes
    /// the same remaining budget instead of stacking fresh per-stage
    /// or per-generation timeouts. On expiry the affected generation
    /// token (and its tick worker/core, if any) is retained for a
    /// later retry and `backend.unload` is not called for a generation
    /// whose worker/lane has not quiesced.
    pub fn shutdown(&mut self) -> Result<(), String> {
        let mut failures = Vec::new();
        let deadline = Instant::now() + MANAGED_TICK_LANE_TIMEOUT;
        let remaining = || deadline.saturating_duration_since(Instant::now());

        if let Some(service) = &self.world_service {
            service.close_all();
        }
        if let Some(service) = &self.spawn_service {
            service.close_all();
        }

        // Seal admission for *every* generation before draining any
        // of them. On the shared lane, closing generation A while B
        // still admits (and can occupy the lane) would starve A's
        // cleanup behind B's ticks.
        for generation in &mut self.generations {
            if generation.token.is_none() || !generation.tickable {
                continue;
            }
            generation.closing.store(true, Ordering::SeqCst);
            generation.owner.close();
            if let Some(worker) = &generation.tick_worker {
                worker.admission_closed.store(true, Ordering::SeqCst);
            }
            if let Some(core) = &generation.tick_core {
                // Seals lane admission under the core lock (the same
                // lock that starts a tick) before any drain waits.
                core.begin_close();
            }
        }

        if let Some(service) = &self.native_service {
            service.close();
            if !service.wait_idle(Duration::from_secs(5)) {
                return Err(
                    "managed native service retained: active work or unknown fault outcome".into(),
                );
            }
        }
        for generation in &mut self.generations {
            if generation.token.is_none() {
                continue;
            }
            if generation.tickable {
                if let Some(handle) = generation.present_handle {
                    let budget = remaining();
                    if budget.is_zero() {
                        failures.push(format!(
                            "managed shutdown deadline expired before present drain for {}",
                            generation.assembly_path.display()
                        ));
                        continue;
                    }
                    let status = self
                        .dispatcher
                        .unregister(&generation.owner, handle, budget);
                    if status != Status::Ok && status != Status::NoSuchHandle {
                        failures.push(format!(
                            "present callback drain {status:?} for {}",
                            generation.assembly_path.display()
                        ));
                        continue;
                    }
                }
                let owner_drain = if remaining().is_zero() {
                    Status::Timeout
                } else {
                    self.dispatcher.drain_owner(&generation.owner, remaining())
                };
                let entries_drain = if remaining().is_zero() {
                    Status::Timeout
                } else {
                    self.dispatcher
                        .drain_owner_entries(&generation.owner, remaining())
                };
                if owner_drain != Status::Ok || entries_drain != Status::Ok {
                    failures.push(format!(
                        "present owner drain failed ({owner_drain:?}/{entries_drain:?}) for {}",
                        generation.assembly_path.display()
                    ));
                    continue;
                }
                generation.present_handle = None;
                generation.tickable = false;
            }

            if generation.tick_worker.is_some() {
                // Admission is already closed above (closing + owner close +
                // dispatcher drain). Join the worker before unload so no
                // Advance can race it; a worker stuck in managed/native code
                // is retained with its token for a shutdown retry instead of
                // being joined unboundedly. The stop consumes only the
                // remaining total shutdown budget (never a fresh timeout).
                generation.closing.store(true, Ordering::SeqCst);
                let mut worker = generation
                    .tick_worker
                    .take()
                    .expect("tick worker presence checked above");
                if let Err(error) = worker.stop(remaining()) {
                    failures.push(format!(
                        "managed tick worker retained ({error}) for {}",
                        generation.assembly_path.display()
                    ));
                    generation.tick_worker = Some(worker);
                    continue;
                }
            }

            // The joined worker can no longer replace the cleanup token.
            if let Some(slot) = generation.worker_token.take() {
                generation.token =
                    std::num::NonZeroU64::new(slot.load(Ordering::SeqCst)).map(|v| v.get());
            }
            let Some(token) = generation.token else {
                continue;
            };
            if let Some(core) = &generation.tick_core {
                let budget = remaining();
                if budget.is_zero() || !core.wait_idle(budget) {
                    eprintln!("{}", core.retained_log_line());
                    failures.push(format!(
                        "managed tick lane did not quiesce before unload token={token}: {} (generation retained)",
                        generation.assembly_path.display()
                    ));
                    continue;
                }
                core.log_shutdown_stats_once();
            }

            let budget = remaining();
            if budget.is_zero() {
                failures.push(format!(
                    "managed shutdown deadline expired before unload token={token}: {}",
                    generation.assembly_path.display()
                ));
                continue;
            }
            // A nonzero sub-millisecond budget must not truncate to
            // the backend's zero-timeout meaning.
            let timeout_ms = u32::try_from(budget.as_millis().max(1)).unwrap_or(u32::MAX);
            let status = self.backend.unload(token, timeout_ms);
            eprintln!("managed shutdown unload token={token} status={status}");
            match status {
                STATUS_UNLOADED => generation.token = None,
                STATUS_CLEANUP_FAULT => {
                    generation.token = None;
                    failures.push(format!(
                        "managed OnUnload/cleanup fault for {}",
                        generation.assembly_path.display()
                    ));
                }
                STATUS_RETAINED_CLOSED => failures.push(format!(
                    "managed generation retained for cleanup token={token}: {}",
                    generation.assembly_path.display()
                )),
                other => failures.push(format!(
                    "managed unload status={other} token={token}: {}",
                    generation.assembly_path.display()
                )),
            }
            if generation.token.is_none() {
                if let Some(core) = generation.tick_core.take() {
                    if let Some(lane) = &self.tick_lane {
                        lane.unregister(&core);
                    }
                }
            }
        }
        self.generations
            .retain(|generation| generation.token.is_some());
        if self.generations.is_empty() {
            // Every generation reached terminal unload. Lane logging may
            // still be finishing, so joining consumes the remaining budget.
            if let Some(lane) = &mut self.tick_lane {
                if !lane.stop_until(deadline) {
                    failures
                        .push("managed tick lane join deadline expired; thread retained".into());
                }
            }
            self.tick_lane = None;
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

fn replace_token(
    slot: &AtomicU64,
    seen: &[u64],
    unload: impl FnOnce(u64) -> i32,
    load: impl FnOnce() -> Result<u64, sentinel_plugin_dotnet_host::LoadError>,
) -> Result<u64, i32> {
    let status = retire_token(slot, unload);
    if status != STATUS_UNLOADED {
        return Err(status);
    }
    install_token(slot, seen, load)
}

fn retire_token(slot: &AtomicU64, unload: impl FnOnce(u64) -> i32) -> i32 {
    let status = unload(slot.load(Ordering::SeqCst));
    if status == STATUS_UNLOADED || status == STATUS_CLEANUP_FAULT {
        slot.store(0, Ordering::SeqCst);
    }
    status
}

fn install_token(
    slot: &AtomicU64,
    seen: &[u64],
    load: impl FnOnce() -> Result<u64, sentinel_plugin_dotnet_host::LoadError>,
) -> Result<u64, i32> {
    let token = load().map_err(|error| {
        slot.store(error.cleanup_token.unwrap_or(0), Ordering::SeqCst);
        error.status
    })?;
    slot.store(token, Ordering::SeqCst);
    if token == 0 || seen.contains(&token) {
        return Err(sentinel_plugin_dotnet_host::STATUS_FAULT);
    }
    Ok(token)
}

/// The managed generation this record still owns. A dormant trainer generation
/// carries the `Some(0)` sentinel because no token exists at registration, and
/// a later load moves the real token into its worker slot without touching the
/// sentinel. The slot is therefore authoritative: a generated token can never
/// be mistaken for "nothing to clean up" by a timeout or a racing unload. It is
/// authoritative only once its worker can no longer store into it, which is why
/// `retained_managed_ownership` confirms the worker stopped before reading here.
fn managed_token(generation: &ManagedGeneration) -> Option<u64> {
    let slot = generation
        .worker_token
        .as_ref()
        .map_or(0, |slot| slot.load(Ordering::SeqCst));
    if slot != 0 {
        return Some(slot);
    }
    generation.token.filter(|token| *token != 0)
}

impl ManagedGeneration {
    fn cleanup_only(token: u64, candidate: ManagedPluginCandidate) -> Self {
        Self {
            token: Some(token),
            worker_token: None,
            assembly_path: candidate.assembly_path,
            owner: Owner::new(),
            present_handle: None,
            closing: Arc::new(AtomicBool::new(true)),
            tickable: false,
            tick_worker: None,
            tick_core: None,
        }
    }
}

/// Seal admission for every generation. No tick can start after this, so a
/// sealed worker can only finish work it already began, and an in-flight load
/// may still publish a real token into its slot.
fn seal_admission(generations: &[ManagedGeneration]) {
    for generation in generations {
        generation.closing.store(true, Ordering::SeqCst);
        generation.owner.close();
        if let Some(worker) = &generation.tick_worker {
            worker.admission_closed.store(true, Ordering::SeqCst);
        }
        if let Some(core) = &generation.tick_core {
            core.begin_close();
        }
    }
}

/// Whether any generation still owns managed cleanup that a drop must preserve.
///
/// Admission is sealed before this runs, so the only worker that can still
/// publish a token is one that is already inside a load. Such a worker's zero
/// slot is not yet final: a `stop` that finds the worker finished consults the
/// authoritative slot, while a worker that has not signalled completion keeps
/// its records instead of being released under a race. `stop` joins only a
/// confirmed finished thread, so this never blocks on managed code.
fn retained_managed_ownership(generations: &mut [ManagedGeneration]) -> bool {
    let mut owned = false;
    for generation in generations.iter_mut() {
        if let Some(worker) = &mut generation.tick_worker {
            if worker.stop(Duration::ZERO).is_err() {
                owned = true;
                continue;
            }
        }
        owned |= managed_token(generation).is_some();
    }
    owned
}

impl Drop for ManagedPluginHost {
    fn drop(&mut self) {
        if let Some(service) = &self.world_service {
            service.close_all();
        }
        if let Some(service) = &self.spawn_service {
            service.close_all();
        }
        // Seal every admission before deciding what is still owned. No tick can
        // start after this, so only a worker that is already running can still
        // publish a token into its slot.
        seal_admission(&self.generations);
        if retained_managed_ownership(&mut self.generations) {
            // Losing the Rust token would make managed cleanup impossible. Leak
            // the token records and backend if a caller drops without finishing
            // shutdown; the CLR and its BridgeV1 are process-resident already.
            // A detached lane/worker keeps its active closure alive until
            // return; sealed admission prevents any new tick from starting.
            let generations = std::mem::take(&mut self.generations);
            std::mem::forget(generations);
            std::mem::forget(Arc::clone(&self.backend));
            std::mem::forget(Arc::clone(&self.dispatcher));
            if let Some(lane) = self.tick_lane.take() {
                lane.request_stop();
                // Detach: the active closure owns its backend/core until return.
                // Closing prevents the detached lane from starting another tick.
                drop(lane);
            }
        } else if let Some(lane) = &mut self.tick_lane {
            // Every worker is confirmed stopped and no record owns a token, so
            // the sealed records can be released and the lane told to stop.
            lane.request_stop();
        }
    }
}

/// One copied post-present tick for a VEH-mode worker. The capture instant
/// travels with the event so the worker computes the same frame delta the
/// synchronous path would have computed on the dispatching thread.
struct ManagedTickJob {
    event: Event,
    at: Instant,
}

/// Single persistent tick worker for one managed generation (VEH mode only).
/// The notify side is a bounded, non-blocking `try_send` on a capacity-1
/// channel: at most one tick is executing and one is pending, so an Advance
/// blocked in a native call never blocks Present dispatch, and overlapping
/// ticks are skipped exactly as the synchronous in-flight gate skipped them.
struct ManagedTickWorker {
    sender: Option<SyncSender<ManagedTickJob>>,
    join: Option<JoinHandle<()>>,
    done: Arc<AtomicBool>,
    admission_closed: Arc<AtomicBool>,
}

impl ManagedTickWorker {
    fn spawn<F>(
        tick_state: Arc<Mutex<ManagedTickState>>,
        closing: Arc<AtomicBool>,
        owner_id: u64,
        mut advance: F,
    ) -> std::io::Result<Self>
    where
        F: FnMut(TickV1, Instant) -> (i32, StepResultV1) + Send + 'static,
    {
        let (sender, receiver) = sync_channel::<ManagedTickJob>(1);
        let admission_closed = Arc::new(AtomicBool::new(false));
        let admission_thread = Arc::clone(&admission_closed);
        let done = Arc::new(AtomicBool::new(false));
        let done_thread = Arc::clone(&done);
        let join = std::thread::Builder::new()
            .name("sentinel-managed-tick".to_owned())
            .spawn(move || {
                struct DoneGuard(Arc<AtomicBool>);
                impl Drop for DoneGuard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = DoneGuard(done_thread);
                // recv_timeout (not recv) so stop() terminates the worker
                // by closing admission even if a notify sender clone is
                // still retained by a draining dispatcher entry.
                while !admission_thread.load(Ordering::SeqCst) {
                    let job = match receiver.recv_timeout(Duration::from_millis(10)) {
                        Ok(job) => job,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    if admission_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    // The synchronous path relied on PresentDispatcher to
                    // catch a panicking Advance; the worker catches it here
                    // and closes the tick source instead of dying silently.
                    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        dispatch_managed_tick(
                            &tick_state,
                            &closing,
                            owner_id,
                            &job.event,
                            job.at,
                            |tick| advance(tick, job.at),
                        )
                    }))
                    .is_err();
                    if panicked {
                        tick_state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .finished = true;
                    }
                }
            })?;
        Ok(Self {
            sender: Some(sender),
            join: Some(join),
            done,
            admission_closed,
        })
    }

    fn sender_clone(&self) -> SyncSender<ManagedTickJob> {
        self.sender
            .as_ref()
            .expect("tick worker sender is present until stop")
            .clone()
    }

    /// Close admission, drop the host sender, and wait bounded for the
    /// worker to finish (it observes closed admission after completing any
    /// in-flight Advance, or on channel disconnect). On timeout the join
    /// handle and state are retained untouched so shutdown can retry; the
    /// thread is never killed or detached by dropping the handle here.
    fn stop(&mut self, timeout: Duration) -> Result<(), String> {
        self.admission_closed.store(true, Ordering::SeqCst);
        self.sender.take();
        let Some(join) = self.join.as_ref() else {
            return Ok(());
        };
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| "tick worker stop deadline overflow".to_owned())?;
        loop {
            if self.done.load(Ordering::SeqCst) || join.is_finished() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "tick worker did not finish within {timeout:?}"
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let join = self.join.take().expect("join checked above");
        // The worker signalled completion; joining now cannot block on a
        // stuck callback. A panicked-then-exited worker is still finished.
        let _ = join.join();
        Ok(())
    }
}

/// Non-blocking VEH-mode notify: reject closed/inadmissible events without
/// touching tick state, then enqueue at most one pending tick. A full
/// channel means the single pending/in-flight slot is taken, so the tick is
/// skipped (Status::Ok) rather than queued unboundedly behind a blocked
/// Advance. Frame/monotonic-delta/finished rules run on the worker through
/// `dispatch_managed_tick`, preserving one-in-flight execution.
fn enqueue_managed_tick(
    sender: &SyncSender<ManagedTickJob>,
    admission_closed: &AtomicBool,
    closing: &AtomicBool,
    owner_id: u64,
    event: &Event,
    now: Instant,
) -> Status {
    if event.owner_id != owner_id {
        return Status::AccessDenied;
    }
    if event.phase != EventPhase::PostPresentNotification
        || event.source != EventSource::Production
        || !event.host_present_returned
    {
        return Status::Ok;
    }
    if admission_closed.load(Ordering::SeqCst) || closing.load(Ordering::SeqCst) {
        return Status::Quiescing;
    }
    match sender.try_send(ManagedTickJob {
        event: event.clone(),
        at: now,
    }) {
        Ok(()) => Status::Ok,
        Err(TrySendError::Full(_)) => Status::Ok,
        Err(TrySendError::Disconnected(_)) => Status::Quiescing,
    }
}

fn dispatch_managed_tick(
    state: &Mutex<ManagedTickState>,
    closing: &AtomicBool,
    owner_id: u64,
    event: &Event,
    now: Instant,
    advance: impl FnOnce(TickV1) -> (i32, StepResultV1),
) -> Status {
    if event.owner_id != owner_id {
        return Status::AccessDenied;
    }
    if event.phase != EventPhase::PostPresentNotification
        || event.source != EventSource::Production
        || !event.host_present_returned
    {
        return Status::Ok;
    }
    if closing.load(Ordering::SeqCst) {
        return Status::Quiescing;
    }

    // Do not wait behind a concurrent or recursively dispatched post-present
    // callback. A nested Present can be synchronous; blocking here would
    // deadlock the outer callback while it is inside managed code.
    let mut state = match state.try_lock() {
        Ok(state) => state,
        Err(TryLockError::WouldBlock) => return Status::Ok,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
    };
    if closing.load(Ordering::SeqCst) {
        return Status::Quiescing;
    }
    if state.finished {
        return Status::Ok;
    }
    if state.last_frame.is_some_and(|last| event.frame <= last) {
        return Status::Ok;
    }
    let delta_seconds = state.last_at.map_or(0.0, |last| {
        now.saturating_duration_since(last).as_secs_f64()
    });
    state.last_frame = Some(event.frame);
    state.last_at = Some(now);

    let (boundary_status, result) = advance(TickV1::new(event.frame, delta_seconds, 0));
    if boundary_status != STATUS_OK {
        state.finished = true;
        return Status::CallbackFault;
    }
    match result.status {
        0 => Status::Ok,
        7 => {
            state.finished = true;
            Status::Ok
        }
        _ => {
            state.finished = true;
            Status::CallbackFault
        }
    }
}

unsafe extern "C" fn managed_log(ctx: *mut c_void, message: *const u8, length: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        if ctx.is_null() || message.is_null() || length == 0 || length > MAX_LOG_LINE_BYTES {
            return;
        }
        let bytes = std::slice::from_raw_parts(message, length);
        let Ok(text) = std::str::from_utf8(bytes) else {
            return;
        };
        if text.chars().any(char::is_control) {
            return;
        }
        let state = &*ctx.cast::<ManagedHostState>();
        let accepted = {
            let mut lines = state
                .log_lines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let total_bytes: usize = lines.iter().map(String::len).sum();
            if lines.len() < MAX_LOG_LINES
                && total_bytes.saturating_add(text.len()) <= MAX_LOG_BYTES
            {
                lines.push(text.to_owned());
                true
            } else {
                false
            }
        };
        if accepted {
            eprintln!("managed plugin: {text}");
        }
    }));
}

/// Console print callback (HostApiV3 tail). The borrowed buffer must be
/// valid UTF-8 of at most `MAX_LOG_LINE_BYTES` (the same 4096-byte bound
/// the shared console queue enforces). Multiline output is accepted as-is:
/// the bounded console rendering owns line splitting, and plugin output
/// is trusted input here, so no log-style control spoofing filter applies
/// on this leg. Accepted text is copied into the bounded `console_io`
/// queue for the menu thread; this callback never touches menu/capture
/// state directly.
///
/// # Safety
/// `msg` must be readable for `length` bytes (or null only when `length`
/// is zero) and must not be mutated during the call. The context pointer
/// is the leaked `ManagedHostState` and is not dereferenced here.
unsafe extern "system" fn managed_console_print(
    _ctx: *mut c_void,
    msg: *const u8,
    length: usize,
) -> i32 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        if length > MAX_LOG_LINE_BYTES {
            return NativeCallStatus::InvalidArgument as i32;
        }
        if length == 0 {
            crate::commands::console_io::print("");
            return NativeCallStatus::Ok as i32;
        }
        if msg.is_null() {
            return NativeCallStatus::InvalidArgument as i32;
        }
        let bytes = std::slice::from_raw_parts(msg, length);
        let Ok(text) = std::str::from_utf8(bytes) else {
            return NativeCallStatus::InvalidArgument as i32;
        };
        crate::commands::console_io::print(text);
        NativeCallStatus::Ok as i32
    }));
    result.unwrap_or(NativeCallStatus::Fault as i32)
}

/// Console is-open callback (HostApiV3 tail). Publishes the real state
/// owned by `console_io` (set only by the menu thread through
/// `publish_open`); on success writes exactly 0 or 1.
///
/// # Safety
/// `out_is_open` must be writable for one byte when non-null.
unsafe extern "system" fn managed_console_is_open(_ctx: *mut c_void, out_is_open: *mut u8) -> i32 {
    if out_is_open.is_null() {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::commands::console_io::is_open() as u8
    }));
    match result {
        Ok(open) => unsafe {
            *out_is_open = open;
            NativeCallStatus::Ok as i32
        },
        Err(_) => NativeCallStatus::Fault as i32,
    }
}

/// Console open/close request callback (HostApiV3 tail). Queues the
/// request for the menu thread through `console_io::request_open`; it
/// never changes the published open state itself. A `false` return from
/// the queue (unavailable/refusing) is BadState and proves nothing was
/// queued; a panic is Fault, conservatively possibly queued.
///
/// # Safety
/// No pointers are dereferenced; the context pointer is ignored.
unsafe extern "system" fn managed_console_request_open(_ctx: *mut c_void, open: u8) -> i32 {
    if open > 1 {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::commands::console_io::request_open(open == 1)
    }));
    match result {
        Ok(true) => NativeCallStatus::Ok as i32,
        Ok(false) => NativeCallStatus::BadState as i32,
        Err(_) => NativeCallStatus::Fault as i32,
    }
}

// ---------------------------------------------------------------------------
// Facade-services callback (HostApiV5 tail).
//
// One generic callback transports every facade operation over a fixed
// 16-word buffer plus an optional payload; see
// `sentinel_plugin_abi::facade` for the wire layout. `FacadeOps` connects
// dispatch to the shared facade runtime and the title's owned-hit spawn
// queue. A process-wide registry scopes spawn tickets to generations.
// Read-only player observations use the retained ManagedHostState context.
// Other operations ignore it. The caller buffer stays intact on non-Ok
// status or panic.
// ---------------------------------------------------------------------------

type FacadeDrawCommand = sentinel_plugin::facade::DrawCommand;
type FacadeWords = [u64; FACADE_WORD_COUNT_V1 as usize];

#[derive(Clone, Copy)]
struct LiveSpawnSubmission {
    kind: SpawnKind,
    model: u64,
    position: [f32; 3],
    heading_radians: f32,
    timeout_ms: u32,
}

enum LiveSpawnOperation {
    Open,
    Submit(LiveSpawnSubmission),
    Poll(u64),
    Cancel(u64),
    Delete(u64),
    Close,
}

/// The runtime operations behind the facade transport.
trait FacadeOps {
    fn focus(&self) -> u64;
    fn tick(&self) -> u64;
    fn key(&self, vk: u32) -> (bool, u64);
    /// Owner-scoped control sample: raw sampled value plus the owner's
    /// disabled flag; the runtime does not suppress the sample while
    /// disabled (the managed layer does). Disabled state never persists
    /// across owners or unload and is removed on owner close.
    fn control_owned(&self, owner: u64, group: u32, id: u32) -> Option<(f32, bool, u64)>;
    fn disable_owned(&self, owner: u64, group: u32, id: u32, disabled: bool) -> bool;
    /// Enqueue for an opened owner token. Unknown or closed owners
    /// refuse with `NotReady`.
    fn enqueue_owned(&self, owner: u64, command: FacadeDrawCommand) -> Result<(), i32>;
    fn resolution(&self) -> Option<(u32, u32)>;
    /// Project a world position to screen coordinates. `None` means no
    /// proven camera source is available.
    fn project(&self, position: [f32; 3]) -> Option<[f32; 2]>;
    /// Register (bounded, 128 owners) or purge one candidate generation
    /// owner. Closing purges the owner's queued draws and checkpoint
    /// records and permanently invalidates the token.
    fn open_owner(&self, owner: u64) -> Result<(), i32>;
    /// Infallible purge (see `FacadeOperationV1::CloseOwner`).
    fn close_owner(&self, owner: u64);
    fn checkpoint_upsert_owned(
        &self,
        owner: u64,
        id: u64,
        position: [f32; 3],
        radius: f32,
        argb: u32,
    ) -> Result<(), i32>;
    fn checkpoint_delete_owned(&self, owner: u64, id: u64) -> Result<(), i32>;
    fn spawn_registry(&self) -> &Mutex<LiveSpawnRegistry>;
    fn spawn_available(&self) -> bool;
    fn spawn_submit(&self, submission: LiveSpawnSubmission) -> Result<SpawnTicket, WorldStatusV1>;
    fn spawn_poll(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1>;
    fn spawn_request_refresh(&self, ticket: SpawnTicket) -> WorldStatusV1;
    fn spawn_poll_refresh(&self, ticket: SpawnTicket) -> Result<SpawnObservation, WorldStatusV1>;
    fn spawn_observation_now(&self) -> Instant {
        Instant::now()
    }
    fn spawn_cancel(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1>;
    fn spawn_delete(&self, ticket: SpawnTicket) -> WorldStatusV1;
    fn spawn_release(&self, ticket: SpawnTicket) -> WorldStatusV1;
}

struct RuntimeFacadeOps;

impl FacadeOps for RuntimeFacadeOps {
    fn focus(&self) -> u64 {
        sentinel_plugin::facade::focus()
    }

    fn tick(&self) -> u64 {
        sentinel_plugin::facade::tick()
    }

    fn key(&self, vk: u32) -> (bool, u64) {
        sentinel_plugin::facade::key(vk)
    }

    fn control_owned(&self, owner: u64, group: u32, id: u32) -> Option<(f32, bool, u64)> {
        sentinel_plugin::facade::control_owned(owner, group, id)
    }

    fn disable_owned(&self, owner: u64, group: u32, id: u32, disabled: bool) -> bool {
        sentinel_plugin::facade::disable_owned(owner, group, id, disabled)
    }

    fn enqueue_owned(&self, owner: u64, command: FacadeDrawCommand) -> Result<(), i32> {
        sentinel_plugin::facade::enqueue_owned(owner, command)
    }

    fn resolution(&self) -> Option<(u32, u32)> {
        sentinel_plugin::facade::resolution()
    }

    fn project(&self, position: [f32; 3]) -> Option<[f32; 2]> {
        sentinel_plugin::facade::project(position)
    }

    fn open_owner(&self, owner: u64) -> Result<(), i32> {
        sentinel_plugin::facade::open_owner(owner)
    }

    fn close_owner(&self, owner: u64) {
        sentinel_plugin::facade::close_owner(owner);
    }

    fn checkpoint_upsert_owned(
        &self,
        owner: u64,
        id: u64,
        position: [f32; 3],
        radius: f32,
        argb: u32,
    ) -> Result<(), i32> {
        sentinel_plugin::facade::checkpoint_upsert_owned(owner, id, position, radius, argb)
    }

    fn checkpoint_delete_owned(&self, owner: u64, id: u64) -> Result<(), i32> {
        sentinel_plugin::facade::checkpoint_delete_owned(owner, id)
    }

    fn spawn_registry(&self) -> &Mutex<LiveSpawnRegistry> {
        &LIVE_SPAWN_REGISTRY
    }

    fn spawn_available(&self) -> bool {
        world_source::spawn_available()
    }

    fn spawn_submit(&self, submission: LiveSpawnSubmission) -> Result<SpawnTicket, WorldStatusV1> {
        world_source::submit_spawn_at(
            submission.kind,
            submission.model,
            submission.position,
            submission.heading_radians,
            submission.timeout_ms,
        )
    }

    fn spawn_poll(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
        world_source::poll_spawn(ticket)
    }

    fn spawn_request_refresh(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        world_source::request_spawn_refresh(ticket)
    }

    fn spawn_poll_refresh(&self, ticket: SpawnTicket) -> Result<SpawnObservation, WorldStatusV1> {
        world_source::poll_spawn_refresh(ticket)
    }

    fn spawn_cancel(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
        world_source::cancel_spawn(ticket)
    }

    fn spawn_delete(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        world_source::request_spawn_delete(ticket)
    }

    fn spawn_release(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        world_source::release_spawn(ticket)
    }
}

const LIVE_SPAWN_MAX_OWNERS: usize = 128;
const LIVE_SPAWN_MAX_REQUESTS_PER_OWNER: usize = 128;
const LIVE_SPAWN_MAX_TIMEOUT_MS: u64 = 60_000;
const LIVE_SPAWN_ISSUANCE_BIT: u64 = 1 << 63;
const LIVE_SPAWN_RETAINED_FLAG: u64 = 1 << 1;
const LIVE_SPAWN_PLACEMENT_TOLERANCE_METRES: f32 = 10.0;
// A refresh can finish on the second call of a five-call getter pass. Use
// the same observation for the rest of that pass and one full retry while
// the next owned hit is pending, subject to the wall-clock limit.
const LIVE_SPAWN_OBSERVATION_MAX_USES: u8 = 9;
const LIVE_SPAWN_OBSERVATION_MAX_AGE: Duration = Duration::from_millis(250);

struct LiveSpawnTicket {
    id: u64,
    submission: LiveSpawnSubmission,
    state: LiveSpawnTicketState,
}

enum LiveSpawnTicketState {
    Active(SpawnTicket),
    Ready(SpawnTicket, LiveSpawnReadback),
    Deleting(SpawnTicket),
    Releasing(SpawnTicket, ReleasedSpawn),
    Released(ReleasedSpawn),
}

struct LiveSpawnReadback {
    handle: [u64; 2],
    last_epoch: u64,
    cached: Option<CachedSpawnObservation>,
}

struct CachedSpawnObservation {
    entity: SpawnEntity,
    polled_at: Instant,
    remaining_uses: u8,
}

#[derive(Clone, Copy)]
enum ReleasedSpawn {
    Terminal(LiveSpawnCompletion),
    Deleted,
}

#[derive(Clone, Copy)]
struct LiveSpawnCompletion {
    state: NativeRequestStateV1,
    status: i32,
    flags: u64,
}

struct LiveSpawnOwner {
    closing: bool,
    tickets: Vec<LiveSpawnTicket>,
}

struct LiveSpawnRegistry {
    owners: BTreeMap<u64, LiveSpawnOwner>,
    closed_owners: BTreeSet<u64>,
    next_ticket: u64,
}

// Record each accepted core ticket before publishing its facade ticket. Even
// a lost callback reply leaves the ticket available for generation cleanup.
static LIVE_SPAWN_REGISTRY: Mutex<LiveSpawnRegistry> = Mutex::new(LiveSpawnRegistry::new());

impl LiveSpawnRegistry {
    const fn new() -> Self {
        Self {
            owners: BTreeMap::new(),
            closed_owners: BTreeSet::new(),
            next_ticket: 1,
        }
    }

    fn open(&mut self, ops: &dyn FacadeOps, owner: u64) -> Result<(), WorldStatusV1> {
        if let Some(generation) = self.owners.get(&owner) {
            return if generation.closing {
                Err(WorldStatusV1::BadState)
            } else {
                Ok(())
            };
        }
        if self.closed_owners.contains(&owner) {
            return Err(WorldStatusV1::StaleReference);
        }
        if !ops.spawn_available() {
            return Err(WorldStatusV1::Unsupported);
        }
        if self.owners.len() >= LIVE_SPAWN_MAX_OWNERS {
            return Err(WorldStatusV1::LimitExceeded);
        }
        self.owners.insert(
            owner,
            LiveSpawnOwner {
                closing: false,
                tickets: Vec::with_capacity(LIVE_SPAWN_MAX_REQUESTS_PER_OWNER),
            },
        );
        Ok(())
    }

    fn close(&mut self, ops: &dyn FacadeOps, owner: u64) -> Result<(), WorldStatusV1> {
        if let Some(generation) = self.owners.get_mut(&owner) {
            generation.closing = true;
            let mut complete = true;
            for request in &mut generation.tickets {
                complete &= request.cancel(ops).is_ok();
            }
            if !complete {
                return Err(WorldStatusV1::NotReady);
            }
            self.owners.remove(&owner);
        }
        self.closed_owners.insert(owner);
        Ok(())
    }

    fn dispatch(
        &mut self,
        ops: &dyn FacadeOps,
        owner: u64,
        operation: LiveSpawnOperation,
        output: &mut FacadeWords,
    ) -> Result<(), WorldStatusV1> {
        match operation {
            LiveSpawnOperation::Open => {
                self.open(ops, owner)?;
                output[0] = 1;
                return Ok(());
            }
            LiveSpawnOperation::Close => return self.close(ops, owner),
            _ => {}
        }
        let generation = self
            .owners
            .get_mut(&owner)
            .ok_or(WorldStatusV1::StaleReference)?;
        if generation.closing {
            return Err(WorldStatusV1::BadState);
        }
        match operation {
            LiveSpawnOperation::Submit(submission) => {
                if self.next_ticket >= LIVE_SPAWN_ISSUANCE_BIT
                    || generation.tickets.len() >= LIVE_SPAWN_MAX_REQUESTS_PER_OWNER
                {
                    return Err(WorldStatusV1::LimitExceeded);
                }
                let core = ops.spawn_submit(submission)?;
                generation.tickets.push(LiveSpawnTicket {
                    id: self.next_ticket,
                    submission,
                    state: LiveSpawnTicketState::Active(core),
                });
                output[0] = self.next_ticket;
                self.next_ticket += 1;
                Ok(())
            }
            LiveSpawnOperation::Poll(id) => generation.ticket(id)?.poll(ops, output),
            LiveSpawnOperation::Cancel(id) => generation.ticket(id)?.cancel(ops),
            LiveSpawnOperation::Delete(id) => generation.ticket(id)?.delete(ops),
            LiveSpawnOperation::Open | LiveSpawnOperation::Close => unreachable!(),
        }
    }
}

impl LiveSpawnOwner {
    fn ticket(&mut self, id: u64) -> Result<&mut LiveSpawnTicket, WorldStatusV1> {
        let index = self
            .tickets
            .binary_search_by_key(&id, |ticket| ticket.id)
            .map_err(|_| WorldStatusV1::StaleReference)?;
        Ok(&mut self.tickets[index])
    }
}

fn live_spawn_kind(kind: SpawnKind) -> u64 {
    match kind {
        SpawnKind::Ped => 1,
        SpawnKind::Vehicle => 2,
    }
}

fn valid_live_spawn_entity(entity: &SpawnEntity, model: u64) -> bool {
    entity.model == model
        && entity.handle != [0, 0]
        && entity.health >= 0
        && entity.position.into_iter().all(f32::is_finite)
        && entity.heading_radians.to_degrees().is_finite()
}

impl LiveSpawnReadback {
    fn poll(
        &mut self,
        ops: &dyn FacadeOps,
        ticket: SpawnTicket,
        model: u64,
    ) -> Result<SpawnEntity, WorldStatusV1> {
        // A request checks for a completed observation or arms an owned hit.
        // Poll consumes the completion once the core reports it is ready.
        let result = match ops.spawn_request_refresh(ticket) {
            WorldStatusV1::Ok => ops.spawn_poll_refresh(ticket),
            status => Err(status),
        };
        let now = ops.spawn_observation_now();
        match result {
            Ok(observation) => {
                self.cached = None;
                if observation.epoch <= self.last_epoch {
                    return Err(WorldStatusV1::Fault);
                }
                self.last_epoch = observation.epoch;
                let entity = observation.entity;
                if entity.handle != self.handle || !valid_live_spawn_entity(&entity, model) {
                    return Err(WorldStatusV1::Fault);
                }
                self.cached = Some(CachedSpawnObservation {
                    entity,
                    polled_at: now,
                    remaining_uses: LIVE_SPAWN_OBSERVATION_MAX_USES - 1,
                });
                Ok(entity)
            }
            Err(WorldStatusV1::NotReady) => {
                if let Some(cached) = self.cached.as_mut()
                    && cached.remaining_uses > 0
                    && now.saturating_duration_since(cached.polled_at)
                        < LIVE_SPAWN_OBSERVATION_MAX_AGE
                {
                    cached.remaining_uses -= 1;
                    return Ok(cached.entity);
                }
                self.cached = None;
                Err(WorldStatusV1::NotReady)
            }
            Err(status) => {
                self.cached = None;
                Err(status)
            }
        }
    }
}

impl LiveSpawnTicket {
    fn check_receipt(
        &self,
        ticket: SpawnTicket,
        receipt: &SpawnReceipt,
    ) -> Result<(), WorldStatusV1> {
        if receipt.ticket != ticket
            || receipt.kind != self.submission.kind
            || receipt.requested_model != self.submission.model
            || receipt.requested_position != self.submission.position
            || receipt.requested_heading_radians != self.submission.heading_radians
        {
            return Err(WorldStatusV1::Fault);
        }
        Ok(())
    }

    fn poll(&mut self, ops: &dyn FacadeOps, output: &mut FacadeWords) -> Result<(), WorldStatusV1> {
        match self.state {
            LiveSpawnTicketState::Active(ticket) => {
                let receipt = ops.spawn_poll(ticket)?;
                self.check_receipt(ticket, &receipt)?;
                self.write_spawn_receipt(ops, ticket, receipt, output)
            }
            LiveSpawnTicketState::Ready(ticket, ref mut readback) => {
                let entity = readback.poll(ops, ticket, self.submission.model)?;
                self.write_ready_entity(entity, output);
                Ok(())
            }
            LiveSpawnTicketState::Releasing(
                ticket,
                outcome @ ReleasedSpawn::Terminal(completion),
            ) => {
                self.finish_release(ops, ticket, outcome)?;
                self.write_completion(completion, output);
                Ok(())
            }
            LiveSpawnTicketState::Released(ReleasedSpawn::Terminal(completion)) => {
                self.write_completion(completion, output);
                Ok(())
            }
            LiveSpawnTicketState::Deleting(_)
            | LiveSpawnTicketState::Releasing(_, ReleasedSpawn::Deleted) => {
                Err(WorldStatusV1::NotReady)
            }
            LiveSpawnTicketState::Released(ReleasedSpawn::Deleted) => {
                Err(WorldStatusV1::StaleReference)
            }
        }
    }

    fn cancel(&mut self, ops: &dyn FacadeOps) -> Result<(), WorldStatusV1> {
        let ticket = match self.state {
            LiveSpawnTicketState::Active(ticket) => ticket,
            LiveSpawnTicketState::Ready(ticket, _) | LiveSpawnTicketState::Deleting(ticket) => {
                return self.start_delete(ops, ticket);
            }
            LiveSpawnTicketState::Releasing(ticket, outcome) => {
                return self.finish_release(ops, ticket, outcome);
            }
            LiveSpawnTicketState::Released(_) => return Ok(()),
        };
        let receipt = ops.spawn_cancel(ticket)?;
        self.check_receipt(ticket, &receipt)?;
        if receipt.status == WorldStatusV1::Ok {
            return self.start_delete(ops, ticket);
        }
        if receipt.status == WorldStatusV1::NotReady {
            return Err(WorldStatusV1::NotReady);
        }
        let mut completion = LiveSpawnCompletion::from_receipt(&receipt);
        if completion.flags & LIVE_SPAWN_RETAINED_FLAG != 0 {
            if receipt.entity.is_none() && receipt.delete.is_none() {
                return Err(WorldStatusV1::NotReady);
            }
            Self::require_ok(ops.spawn_delete(ticket))?;
            completion.flags &= !LIVE_SPAWN_RETAINED_FLAG;
        }
        self.begin_release(ops, ticket, ReleasedSpawn::Terminal(completion))
    }

    fn delete(&mut self, ops: &dyn FacadeOps) -> Result<(), WorldStatusV1> {
        match self.state {
            LiveSpawnTicketState::Released(ReleasedSpawn::Deleted) => Ok(()),
            LiveSpawnTicketState::Releasing(ticket, outcome @ ReleasedSpawn::Deleted) => {
                self.finish_release(ops, ticket, outcome)
            }
            LiveSpawnTicketState::Ready(ticket, _) | LiveSpawnTicketState::Deleting(ticket) => {
                self.start_delete(ops, ticket)
            }
            LiveSpawnTicketState::Active(ticket) => self.delete_and_release(ops, ticket),
            _ => Err(WorldStatusV1::BadState),
        }
    }

    fn start_delete(
        &mut self,
        ops: &dyn FacadeOps,
        ticket: SpawnTicket,
    ) -> Result<(), WorldStatusV1> {
        self.state = LiveSpawnTicketState::Deleting(ticket);
        self.delete_and_release(ops, ticket)
    }

    fn delete_and_release(
        &mut self,
        ops: &dyn FacadeOps,
        ticket: SpawnTicket,
    ) -> Result<(), WorldStatusV1> {
        Self::require_ok(ops.spawn_delete(ticket))?;
        self.begin_release(ops, ticket, ReleasedSpawn::Deleted)
    }

    fn begin_release(
        &mut self,
        ops: &dyn FacadeOps,
        ticket: SpawnTicket,
        outcome: ReleasedSpawn,
    ) -> Result<(), WorldStatusV1> {
        self.state = LiveSpawnTicketState::Releasing(ticket, outcome);
        self.finish_release(ops, ticket, outcome)
    }

    fn finish_release(
        &mut self,
        ops: &dyn FacadeOps,
        ticket: SpawnTicket,
        outcome: ReleasedSpawn,
    ) -> Result<(), WorldStatusV1> {
        Self::require_ok(ops.spawn_release(ticket))?;
        self.state = LiveSpawnTicketState::Released(outcome);
        Ok(())
    }

    fn require_ok(status: WorldStatusV1) -> Result<(), WorldStatusV1> {
        if status == WorldStatusV1::Ok {
            Ok(())
        } else {
            Err(status)
        }
    }

    fn write_spawn_receipt(
        &mut self,
        ops: &dyn FacadeOps,
        ticket: SpawnTicket,
        receipt: SpawnReceipt,
        output: &mut FacadeWords,
    ) -> Result<(), WorldStatusV1> {
        if receipt.status == WorldStatusV1::Ok {
            if receipt.retained || receipt.delete.is_some() {
                return Err(WorldStatusV1::NotReady);
            }
            let entity = receipt.entity.ok_or(WorldStatusV1::Fault)?;
            let player = receipt.player.ok_or(WorldStatusV1::Fault)?;
            if receipt.failure.is_some()
                || !receipt.may_have_started
                || entity.handle == player.handle
                || !valid_live_spawn_entity(&entity, self.submission.model)
            {
                return Err(WorldStatusV1::Fault);
            }
            self.check_initial_placement(entity.position)?;
            self.state = LiveSpawnTicketState::Ready(
                ticket,
                LiveSpawnReadback {
                    handle: entity.handle,
                    last_epoch: 0,
                    cached: None,
                },
            );
            self.write_ready_entity(entity, output);
            return Ok(());
        }
        let completion = LiveSpawnCompletion::from_receipt(&receipt);
        if receipt.status != WorldStatusV1::NotReady
            && completion.flags & LIVE_SPAWN_RETAINED_FLAG == 0
        {
            self.begin_release(ops, ticket, ReleasedSpawn::Terminal(completion))?;
        }
        self.write_completion(completion, output);
        Ok(())
    }

    fn check_initial_placement(&self, entity: [f32; 3]) -> Result<(), WorldStatusV1> {
        let distance_squared: f32 = entity
            .into_iter()
            .zip(self.submission.position)
            .map(|(observed, target)| {
                let delta = observed - target;
                delta * delta
            })
            .sum();
        if distance_squared <= LIVE_SPAWN_PLACEMENT_TOLERANCE_METRES.powi(2) {
            Ok(())
        } else {
            Err(WorldStatusV1::Fault)
        }
    }

    fn write_ready_entity(&self, entity: SpawnEntity, output: &mut FacadeWords) {
        self.write_completion(LiveSpawnCompletion::READY, output);
        for (slot, coordinate) in output[6..9].iter_mut().zip(entity.position) {
            *slot = u64::from(coordinate.to_bits());
        }
        output[9] = entity.health as u64;
        output[10..12].copy_from_slice(&entity.handle);
        output[12] = u64::from(entity.heading_radians.to_degrees().to_bits());
    }

    fn write_completion(&self, completion: LiveSpawnCompletion, output: &mut FacadeWords) {
        output[0] = self.id;
        output[1] = completion.state as u64;
        output[2] = completion.status as i64 as u64;
        output[3] = completion.flags;
        output[4] = live_spawn_kind(self.submission.kind);
        output[5] = self.submission.model;
    }
}

impl LiveSpawnCompletion {
    const READY: Self = Self {
        state: NativeRequestStateV1::Ready,
        status: NativeCallStatus::Ok as i32,
        flags: 1,
    };

    fn from_receipt(receipt: &SpawnReceipt) -> Self {
        let (state, status) = match (receipt.status, receipt.failure) {
            (WorldStatusV1::Ok, _) => return Self::READY,
            (WorldStatusV1::NotReady, _) => {
                (NativeRequestStateV1::Pending, NativeCallStatus::Ok as i32)
            }
            (_, Some(SpawnFailure::DeadlineExpired)) => (
                NativeRequestStateV1::TimedOut,
                NativeCallStatus::TimedOut as i32,
            ),
            (_, Some(SpawnFailure::Cancelled)) => (
                NativeRequestStateV1::Cancelled,
                NativeCallStatus::Cancelled as i32,
            ),
            (status, _) => (NativeRequestStateV1::Failed, status as i32),
        };
        let retained = receipt.retained || receipt.delete.is_some_and(|delete| delete.retained);
        Self {
            state,
            status,
            flags: u64::from(receipt.may_have_started)
                | (u64::from(retained) * LIVE_SPAWN_RETAINED_FLAG),
        }
    }
}

fn parse_live_spawn_operation(
    operation: FacadeOperationV1,
    words: &[u64],
) -> Result<LiveSpawnOperation, WorldStatusV1> {
    let invalid = WorldStatusV1::InvalidArgument;
    match operation {
        FacadeOperationV1::SpawnOpen | FacadeOperationV1::SpawnClose
            if facade_words_zero(&words[..15]) =>
        {
            Ok(if operation == FacadeOperationV1::SpawnOpen {
                LiveSpawnOperation::Open
            } else {
                LiveSpawnOperation::Close
            })
        }
        FacadeOperationV1::SpawnSubmit => {
            let kind = match words[0] {
                1 => SpawnKind::Ped,
                2 => SpawnKind::Vehicle,
                _ => return Err(invalid),
            };
            if words[1] == 0
                || words[2..6].iter().any(|&word| word > u64::from(u32::MAX))
                || !(1..=LIVE_SPAWN_MAX_TIMEOUT_MS).contains(&words[6])
                || !facade_words_zero(&words[7..15])
            {
                return Err(invalid);
            }
            let [x, y, z, degrees] = std::array::from_fn(|i| facade_word_f32(words[2 + i]));
            if ![x, y, z, degrees].into_iter().all(f32::is_finite) {
                return Err(invalid);
            }
            Ok(LiveSpawnOperation::Submit(LiveSpawnSubmission {
                kind,
                model: words[1],
                position: [x, y, z],
                heading_radians: (degrees % 360.0).to_radians(),
                timeout_ms: words[6] as u32,
            }))
        }
        FacadeOperationV1::SpawnPoll
        | FacadeOperationV1::SpawnCancel
        | FacadeOperationV1::SpawnDelete
            if (1..LIVE_SPAWN_ISSUANCE_BIT).contains(&words[0])
                && facade_words_zero(&words[1..15]) =>
        {
            Ok(match operation {
                FacadeOperationV1::SpawnPoll => LiveSpawnOperation::Poll(words[0]),
                FacadeOperationV1::SpawnCancel => LiveSpawnOperation::Cancel(words[0]),
                _ => LiveSpawnOperation::Delete(words[0]),
            })
        }
        _ => Err(invalid),
    }
}

fn managed_live_spawn_inner(
    ops: &dyn FacadeOps,
    operation: FacadeOperationV1,
    words: &mut [u64],
    payload: &[u8],
) -> i32 {
    let owner = words[15];
    if owner == 0 || !payload.is_empty() {
        return WorldStatusV1::InvalidArgument as i32;
    }
    let operation = match parse_live_spawn_operation(operation, words) {
        Ok(operation) => operation,
        Err(status) => return status as i32,
    };
    let mut output = [0; FACADE_WORD_COUNT_V1 as usize];
    output[15] = owner;
    // Finish sealing under the same lock that guards ticket admission.
    // The core callbacks perform bounded queue operations off the owned hit.
    let Ok(mut registry) = ops.spawn_registry().lock() else {
        return WorldStatusV1::Fault as i32;
    };
    match registry.dispatch(ops, owner, operation, &mut output) {
        Ok(()) => {
            words.copy_from_slice(&output);
            WorldStatusV1::Ok as i32
        }
        Err(status) => status as i32,
    }
}

/// Map a runtime `Result` error (owned enqueue, checkpoint
/// upsert/delete, owner open) to the transport status. Runtime
/// errors are managed `NativeCallStatus`
/// values and pass through directly; an unknown code is a runtime fault,
/// contained here as `Fault`.
fn facade_runtime_status(code: i32) -> i32 {
    let status = match code {
        0 => NativeCallStatus::Ok,
        -1 => NativeCallStatus::InvalidArgument,
        -2 => NativeCallStatus::NotFound,
        -3 => NativeCallStatus::Duplicate,
        -4 => NativeCallStatus::Bounds,
        -5 => NativeCallStatus::Fault,
        -6 => NativeCallStatus::Unsupported,
        -7 => NativeCallStatus::BadState,
        -10 => NativeCallStatus::TimedOut,
        -11 => NativeCallStatus::Cancelled,
        -12 => NativeCallStatus::WouldDeadlock,
        -13 => NativeCallStatus::WrongThread,
        -14 => NativeCallStatus::BadSignature,
        -15 => NativeCallStatus::BadVersion,
        -16 => NativeCallStatus::BuildMismatch,
        -17 => NativeCallStatus::StaleRequest,
        -18 => NativeCallStatus::NotReady,
        -19 => NativeCallStatus::LimitExceeded,
        -20 => NativeCallStatus::SpawnBudgetExceeded,
        -21 => NativeCallStatus::StalledHit,
        _ => return NativeCallStatus::Fault as i32,
    };
    status as i32
}

fn facade_word_f32(word: u64) -> f32 {
    f32::from_bits(word as u32)
}

fn facade_words_zero(words: &[u64]) -> bool {
    words.iter().all(|word| *word == 0)
}

/// Validate one graphics enqueue against the managed graphics contract
/// and build the runtime command. Per-kind argument layout (the eight
/// `f32` slots decoded from `words[1..9]`): text `[x, y, ..]`, rectangle
/// `[x, y, width, height, ..]`, line `[x1, y1, x2, y2, thickness, ..]`,
/// marker `[x, y, diameter, ..]`; unlisted trailing slots must be zero
/// bits, as must the font-size word for non-text kinds. Text slots are
/// `[x, y, clipX, clipY, clipWidth, clipHeight, hasClip, 0]` with
/// `hasClip` exactly 0.0 or 1.0, finite clip fields, and non-negative
/// clip dimensions when `hasClip` is 1.0. Text requires a finite
/// position, a non-empty font name of at most 128 UTF-16 units,
/// text of at most 4096 UTF-16 units, and a finite font size in
/// `(0, 512]`. Rectangle dimensions must be finite and non-negative;
/// line thickness must be finite and in `(0, 64]`; marker diameter must
/// be finite and in `(0, 512]`. All ordinary rejections are
/// `InvalidArgument`, mirroring the managed proxy; a payload above the
/// transport ceiling is `Bounds`.
fn build_facade_draw_command(
    words: &[u64],
    payload: &[u8],
) -> Result<FacadeDrawCommand, i32> {
    let invalid = NativeCallStatus::InvalidArgument as i32;
    if words.len() != FACADE_WORD_COUNT_V1 as usize {
        return Err(invalid);
    }
    if payload.len() > FACADE_MAX_PAYLOAD_BYTES_V1 as usize {
        return Err(NativeCallStatus::Bounds as i32);
    }
    let Some(kind) = FacadeDrawKindV1::from_raw(words[0]) else {
        return Err(invalid);
    };
    let mut args = [0.0f32; 8];
    for (index, slot) in args.iter_mut().enumerate() {
        *slot = facade_word_f32(words[1 + index]);
    }
    let argb = words[9] as u32;
    let font_size = facade_word_f32(words[10]);
    let (font_name, text) = match kind {
        FacadeDrawKindV1::Text => {
            // args[6] is the clip flag: exactly 0.0 or 1.0 bits. Clip
            // fields must be finite either way; dimensions are bounded
            // only when the clip is active (managed proxy precedence).
            let has_clip = match words[7] {
                0 => false,
                bits if bits == u64::from(1.0f32.to_bits()) => true,
                _ => return Err(invalid),
            };
            if !args[0].is_finite()
                || !args[1].is_finite()
                || words[8] != 0
                || !args[2..6].iter().all(|value| value.is_finite())
                || (has_clip && (args[4] < 0.0 || args[5] < 0.0))
                || !font_size.is_finite()
                || font_size <= 0.0
                || font_size > FACADE_MAX_FONT_SIZE
            {
                return Err(invalid);
            }
            let Ok(payload_text) = std::str::from_utf8(payload) else {
                return Err(invalid);
            };
            let Some((font_name, text)) = payload_text.split_once('\n') else {
                return Err(invalid);
            };
            if font_name.is_empty()
                || font_name.encode_utf16().count() > FACADE_MAX_FONT_NAME_UNITS
                || text.encode_utf16().count() > FACADE_MAX_TEXT_UNITS
            {
                return Err(invalid);
            }
            (font_name.to_owned(), text.to_owned())
        }
        FacadeDrawKindV1::Rectangle => {
            if !payload.is_empty()
                || words[10] != 0
                || !facade_words_zero(&words[5..9])
                || !args[..4].iter().all(|value| value.is_finite())
                || args[2] < 0.0
                || args[3] < 0.0
            {
                return Err(invalid);
            }
            (String::new(), String::new())
        }
        FacadeDrawKindV1::Line => {
            if !payload.is_empty()
                || words[10] != 0
                || !facade_words_zero(&words[6..9])
                || !args[..5].iter().all(|value| value.is_finite())
                || args[4] <= 0.0
                || args[4] > FACADE_MAX_LINE_THICKNESS
            {
                return Err(invalid);
            }
            (String::new(), String::new())
        }
        FacadeDrawKindV1::Marker => {
            if !payload.is_empty()
                || words[10] != 0
                || !facade_words_zero(&words[4..9])
                || !args[..3].iter().all(|value| value.is_finite())
                || args[2] <= 0.0
                || args[2] > FACADE_MAX_MARKER_DIAMETER
            {
                return Err(invalid);
            }
            (String::new(), String::new())
        }
    };
    // The draw consumer is binary-only: a non-opaque colour word is
    // Unsupported. This guard runs after all normal per-kind input
    // validation above (the managed layer rejects non-opaque colours
    // earlier; the native guard matches it).
    if argb >> 24 != 0xFF {
        return Err(NativeCallStatus::Unsupported as i32);
    }
    Ok(FacadeDrawCommand {
        kind: kind as u32,
        args,
        argb,
        font_size,
        font_name,
        text,
    })
}

/// Pure dispatch over an already-validated word copy and payload slice.
/// Output words are written only on the success paths below.
fn managed_facade_inner(
    ops: &dyn FacadeOps,
    operation: u32,
    words: &mut [u64],
    payload: &[u8],
) -> i32 {
    let ok = NativeCallStatus::Ok as i32;
    let invalid = NativeCallStatus::InvalidArgument as i32;
    if words.len() != FACADE_WORD_COUNT_V1 as usize {
        return invalid;
    }
    let Some(operation) = FacadeOperationV1::from_raw(operation) else {
        return invalid;
    };
    match operation {
        FacadeOperationV1::PlayerObservation => NativeCallStatus::Unsupported as i32,
        FacadeOperationV1::RegisterControls | FacadeOperationV1::PollControls => {
            if !payload.is_empty() || words[..15].iter().any(|&v| v != 0) {
                return invalid;
            }
            let owner = words[15];
            if operation == FacadeOperationV1::RegisterControls {
                return sentinel_plugin::facade::register_controls(owner).map_or_else(|e| e, |_| ok);
            }
            match sentinel_plugin::facade::poll_controls(owner) {
                Ok((events, tick, focus)) => {
                    words[..3].copy_from_slice(&[u64::from(events), tick, focus]);
                    ok
                }
                Err(status) => status,
            }
        }
        FacadeOperationV1::Focus => {
            let state = ops.focus();
            if FacadeFocusV1::from_raw(state).is_none() {
                return NativeCallStatus::Fault as i32;
            }
            words[0] = state;
            ok
        }
        FacadeOperationV1::Tick => {
            words[0] = ops.tick();
            ok
        }
        FacadeOperationV1::Key => {
            let vk = words[0];
            if !(FACADE_MIN_VIRTUAL_KEY..=FACADE_MAX_VIRTUAL_KEY).contains(&vk) {
                return invalid;
            }
            let (down, tick) = ops.key(vk as u32);
            words[1] = u64::from(down);
            words[2] = tick;
            ok
        }
        FacadeOperationV1::Control => {
            let group = words[0];
            let id = words[1];
            if group > FACADE_MAX_INPUT_GROUP || id > FACADE_MAX_CONTROL {
                return invalid;
            }
            let owner = words[15];
            if owner == 0 {
                return NativeCallStatus::NotReady as i32;
            }
            match ops.control_owned(owner, group as u32, id as u32) {
                Some((value, disabled, tick)) => {
                    words[2] = u64::from(value.to_bits());
                    words[3] = u64::from(disabled);
                    words[4] = tick;
                    ok
                }
                None => NativeCallStatus::Unsupported as i32,
            }
        }
        FacadeOperationV1::Disable => {
            let group = words[0];
            let id = words[1];
            if group > FACADE_MAX_INPUT_GROUP || id > FACADE_MAX_CONTROL {
                return invalid;
            }
            let disabled = match words[2] {
                0 => false,
                1 => true,
                _ => return invalid,
            };
            let owner = words[15];
            if owner == 0 {
                return NativeCallStatus::NotReady as i32;
            }
            if ops.disable_owned(owner, group as u32, id as u32, disabled) {
                ok
            } else {
                NativeCallStatus::Unsupported as i32
            }
        }
        FacadeOperationV1::Enqueue => match build_facade_draw_command(words, payload) {
            Ok(command) => {
                let owner = words[15];
                if owner == 0 {
                    return NativeCallStatus::NotReady as i32;
                }
                match ops.enqueue_owned(owner, command) {
                    Ok(()) => ok,
                    Err(code) => facade_runtime_status(code),
                }
            }
            Err(status) => status,
        },
        FacadeOperationV1::Resolution => match ops.resolution() {
            Some((width, height)) if width > 0 && height > 0 => {
                words[0] = u64::from(width);
                words[1] = u64::from(height);
                ok
            }
            _ => NativeCallStatus::NotReady as i32,
        },
        FacadeOperationV1::WorldToScreen => {
            let position = [
                facade_word_f32(words[0]),
                facade_word_f32(words[1]),
                facade_word_f32(words[2]),
            ];
            if !position.iter().all(|value| value.is_finite()) {
                return invalid;
            }
            match ops.project(position) {
                Some([screen_x, screen_y]) if screen_x.is_finite() && screen_y.is_finite() => {
                    words[3] = u64::from(screen_x.to_bits());
                    words[4] = u64::from(screen_y.to_bits());
                    ok
                }
                // No proven camera source: unavailable is Unsupported,
                // never a fabricated projection. A non-finite runtime
                // projection is a runtime fault.
                Some(_) => NativeCallStatus::Fault as i32,
                None => NativeCallStatus::Unsupported as i32,
            }
        }
        FacadeOperationV1::CheckpointUpsert => {
            if !payload.is_empty() {
                return invalid;
            }
            let id = words[0];
            let position = [
                facade_word_f32(words[1]),
                facade_word_f32(words[2]),
                facade_word_f32(words[3]),
            ];
            let radius = facade_word_f32(words[4]);
            let argb = words[5] as u32;
            let direction = [
                facade_word_f32(words[6]),
                facade_word_f32(words[7]),
                facade_word_f32(words[8]),
            ];
            // Transport validation mirrors the managed checkpoint
            // proxy: finite position, finite radius in (0, 10000], and a
            // finite, non-zero direction. The runtime registry signature
            // carries no direction, so the validated direction is not
            // forwarded; extending it is a parent decision.
            if !position.iter().all(|value| value.is_finite())
                || !radius.is_finite()
                || radius <= 0.0
                || radius > FACADE_MAX_CHECKPOINT_RADIUS
                || !direction.iter().all(|value| value.is_finite())
                || direction.iter().all(|value| *value == 0.0)
            {
                return invalid;
            }
            // Binary-only marker consumer: non-opaque colours refuse
            // with Unsupported after normal input validation.
            if argb >> 24 != 0xFF {
                return NativeCallStatus::Unsupported as i32;
            }
            let owner = words[15];
            if owner == 0 {
                return NativeCallStatus::NotReady as i32;
            }
            match ops.checkpoint_upsert_owned(owner, id, position, radius, argb) {
                Ok(()) => ok,
                Err(code) => facade_runtime_status(code),
            }
        }
        FacadeOperationV1::CheckpointDelete => {
            if !payload.is_empty() {
                return invalid;
            }
            let owner = words[15];
            if owner == 0 {
                return NativeCallStatus::NotReady as i32;
            }
            match ops.checkpoint_delete_owned(owner, words[0]) {
                Ok(()) => ok,
                Err(code) => facade_runtime_status(code),
            }
        }
        FacadeOperationV1::OpenOwner => {
            if !payload.is_empty() {
                return invalid;
            }
            match ops.open_owner(words[15]) {
                Ok(()) => ok,
                Err(code) => facade_runtime_status(code),
            }
        }
        FacadeOperationV1::CloseOwner => {
            if !payload.is_empty() {
                return invalid;
            }
            ops.close_owner(words[15]);
            ok
        }
        FacadeOperationV1::SpawnOpen
        | FacadeOperationV1::SpawnSubmit
        | FacadeOperationV1::SpawnPoll
        | FacadeOperationV1::SpawnCancel
        | FacadeOperationV1::SpawnDelete
        | FacadeOperationV1::SpawnClose => managed_live_spawn_inner(ops, operation, words, payload),
    }
}

#[cfg(test)]
mod player_observation_regression {
    use super::*;

    #[test]
    fn player_observation_missing_source_refuses_without_output() {
        let mut context = ManagedHostState::default();
        let mut words = [0u64; 16];
        words[15] = 987654;
        let original = words;
        let status = unsafe { managed_facade_call(
            (&mut context as *mut ManagedHostState).cast(), 40,
            words.as_mut_ptr(), 16, std::ptr::null(), 0,
        ) };
        assert_eq!(status, NativeCallStatus::Unsupported as i32);
        assert_eq!(words, original);
    }
}

/// Production facade callback for the `HostApiV5` tail.
///
/// # Safety
/// `words` must be null or address exactly `FACADE_WORD_COUNT_V1`
/// initialized words that are exclusively owned for the call; `payload`
/// must be readable for `payload_len` bytes (null only when
/// `payload_len` is zero), must not alias `words`, and must not be
/// mutated during the call. For PlayerObservation, context must be null
/// or point to the retained ManagedHostState and its storage must not
/// overlap the output. Other operations never dereference context.
pub(crate) unsafe extern "system" fn managed_facade_call(
    ctx: *mut c_void,
    operation: u32,
    words: *mut u64,
    word_count: u32,
    payload: *const u8,
    payload_len: u32,
) -> i32 {
    if operation == FacadeOperationV1::PlayerObservation as u32 {
        return unsafe { managed_player_observation(ctx, words, word_count, payload_len) };
    }
    unsafe {
        managed_facade_call_with(
            &RuntimeFacadeOps,
            ctx,
            operation,
            words,
            word_count,
            payload,
            payload_len,
        )
    }
}

unsafe fn managed_player_observation(ctx: *mut c_void, words: *mut u64,
    word_count: u32, payload_len: u32) -> i32 {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if words.is_null() || word_count != 16 || payload_len != 0 {
            return Err(NativeCallStatus::InvalidArgument);
        }
        let input = unsafe { std::slice::from_raw_parts(words, 16) };
        if input[..15].iter().any(|&word| word != 0) || input[15] == 0 {
            return Err(NativeCallStatus::InvalidArgument);
        }
        let state = unsafe { ctx.cast::<ManagedHostState>().as_ref() }
            .ok_or(NativeCallStatus::Unsupported)?;
        let service = state.spawn_service.as_ref().ok_or(NativeCallStatus::Unsupported)?;
        // This read checks the existing facade owner's admission without
        // creating a spawn owner or invoking a title native.
        if !sentinel_plugin::facade::owner_is_open(input[15]) {
            return Err(NativeCallStatus::StaleRequest);
        }
        let observation = service.player_observation(Instant::now())?;
        unsafe { std::ptr::copy_nonoverlapping(observation.as_ptr(), words, 15); }
        Ok(())
    }));
    match result {
        Ok(Ok(())) => 0,
        Ok(Err(status)) => status as i32,
        Err(_) => NativeCallStatus::Fault as i32,
    }
}

/// # Safety
/// Same contract as [`managed_facade_call`].
unsafe fn managed_facade_call_with(
    ops: &dyn FacadeOps,
    _ctx: *mut c_void,
    operation: u32,
    words: *mut u64,
    word_count: u32,
    payload: *const u8,
    payload_len: u32,
) -> i32 {
    if words.is_null() || word_count != FACADE_WORD_COUNT_V1 {
        return NativeCallStatus::InvalidArgument as i32;
    }
    if payload_len > FACADE_MAX_PAYLOAD_BYTES_V1 {
        return NativeCallStatus::Bounds as i32;
    }
    if payload_len > 0 && payload.is_null() {
        return NativeCallStatus::InvalidArgument as i32;
    }
    let word_count = FACADE_WORD_COUNT_V1 as usize;
    if payload_len > 0 {
        let words_start = words as usize;
        let words_end = words_start.saturating_add(word_count * size_of::<u64>());
        let payload_start = payload as usize;
        let payload_end = payload_start.saturating_add(payload_len as usize);
        if words_start < payload_end && payload_start < words_end {
            return NativeCallStatus::InvalidArgument as i32;
        }
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let mut local = [0u64; FACADE_WORD_COUNT_V1 as usize];
        std::ptr::copy_nonoverlapping(words, local.as_mut_ptr(), word_count);
        let payload_slice: &[u8] = if payload_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(payload, payload_len as usize)
        };
        let status = managed_facade_inner(ops, operation, &mut local, payload_slice);
        if status == NativeCallStatus::Ok as i32 {
            std::ptr::copy_nonoverlapping(local.as_ptr(), words, word_count);
        }
        status
    }));
    result.unwrap_or(NativeCallStatus::Fault as i32)
}

fn is_dll(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("dll"))
}

fn is_shared_assembly(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    [
        "Sentinel.Managed.Bootstrap.dll",
        CONTRACT_ASSEMBLY_NAME,
        "Sentinel.PluginApi.dll",
        "Sentinel.Rage.dll",
    ]
    .iter()
    .any(|shared| name.to_string_lossy().eq_ignore_ascii_case(shared))
}

fn plain_absolute(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let value = path.as_os_str().to_string_lossy();
        if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = value.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

fn wide_path(path: &Path) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        return path.as_os_str().encode_wide().collect();
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().encode_utf16().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(owner_id: u64, frame: u64, source: EventSource, host_returned: bool) -> Event {
        Event {
            handle: RegistrationHandle(1),
            owner_id,
            sequence: frame,
            phase: EventPhase::PostPresentNotification,
            source,
            occurrence_thread: std::thread::current().id(),
            dispatch_thread: std::thread::current().id(),
            frame,
            host_present_returned: host_returned,
        }
    }

    #[test]
    fn present_tick_uses_production_post_present_frames_once_with_monotonic_delta() {
        let state = Mutex::new(ManagedTickState::default());
        let closing = AtomicBool::new(false);
        let owner_id = 17;
        let start = Instant::now();
        let mut ticks = Vec::new();
        let mut send = |event: Event, at| {
            dispatch_managed_tick(&state, &closing, owner_id, &event, at, |tick| {
                ticks.push(tick);
                (STATUS_OK, StepResultV1::new(0, 1))
            })
        };

        assert_eq!(
            send(event(owner_id, 1, EventSource::Production, false), start),
            Status::Ok
        );
        assert_eq!(
            send(event(owner_id, 1, EventSource::Synthetic, true), start),
            Status::Ok
        );
        assert_eq!(
            send(
                event(owner_id, 1, EventSource::Production, true),
                start + Duration::from_millis(8)
            ),
            Status::Ok
        );
        assert_eq!(
            send(
                event(owner_id, 1, EventSource::Production, true),
                start + Duration::from_millis(12)
            ),
            Status::Ok
        );
        assert_eq!(
            send(
                event(owner_id, 2, EventSource::Production, true),
                start + Duration::from_millis(24)
            ),
            Status::Ok
        );

        assert_eq!(ticks.len(), 2);
        assert_eq!(ticks[0], TickV1::new(1, 0.0, 0));
        assert_eq!(ticks[1], TickV1::new(2, 0.016, 0));
    }

    #[test]
    fn wrong_owner_and_completion_close_the_tick_source() {
        let state = Mutex::new(ManagedTickState::default());
        let closing = AtomicBool::new(false);
        let start = Instant::now();
        let mut calls = 0;
        assert_eq!(
            dispatch_managed_tick(
                &state,
                &closing,
                3,
                &event(4, 1, EventSource::Production, true),
                start,
                |_| {
                    calls += 1;
                    (STATUS_OK, StepResultV1::new(0, 1))
                }
            ),
            Status::AccessDenied
        );
        assert_eq!(calls, 0);
        assert_eq!(
            dispatch_managed_tick(
                &state,
                &closing,
                3,
                &event(3, 1, EventSource::Production, true),
                start,
                |_| {
                    calls += 1;
                    (STATUS_OK, StepResultV1::new(7, 1))
                }
            ),
            Status::Ok
        );
        assert_eq!(
            dispatch_managed_tick(
                &state,
                &closing,
                3,
                &event(3, 2, EventSource::Production, true),
                start + Duration::from_millis(16),
                |_| {
                    calls += 1;
                    (STATUS_OK, StepResultV1::new(0, 1))
                }
            ),
            Status::Ok
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn nested_post_present_does_not_reenter_or_wait_for_managed_tick() {
        let state = Mutex::new(ManagedTickState::default());
        let closing = AtomicBool::new(false);
        let start = Instant::now();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let nested = event(17, 2, EventSource::Production, true);
        let status = dispatch_managed_tick(
            &state,
            &closing,
            17,
            &event(17, 1, EventSource::Production, true),
            start,
            |_| {
                calls.fetch_add(1, Ordering::Relaxed);
                assert_eq!(
                    dispatch_managed_tick(&state, &closing, 17, &nested, start, |_| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        (STATUS_OK, StepResultV1::new(0, 2))
                    }),
                    Status::Ok
                );
                (STATUS_OK, StepResultV1::new(0, 1))
            },
        );

        assert_eq!(status, Status::Ok);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn closing_gate_rejects_ticks_without_acquiring_the_inflight_tick_lock() {
        let state = Arc::new(Mutex::new(ManagedTickState::default()));
        let closing = AtomicBool::new(true);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let held = state.lock().unwrap();
        let state_for_tick = Arc::clone(&state);
        let calls_for_tick = Arc::clone(&calls);
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let status = dispatch_managed_tick(
                &state_for_tick,
                &closing,
                5,
                &event(5, 1, EventSource::Production, true),
                Instant::now(),
                |_| {
                    calls_for_tick.fetch_add(1, Ordering::Relaxed);
                    (STATUS_OK, StepResultV1::new(0, 1))
                },
            );
            send.send(status).unwrap();
        });
        assert_eq!(
            receive.recv_timeout(Duration::from_millis(250)).unwrap(),
            Status::Quiescing
        );
        drop(held);
        worker.join().unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    struct MockAdvance {
        ticks: Arc<Mutex<Vec<(TickV1, std::thread::ThreadId)>>>,
        entered: Mutex<std::sync::mpsc::Sender<u64>>,
        release: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
        block_index: u64,
    }

    impl MockAdvance {
        fn advance(&self, tick: TickV1) -> (i32, StepResultV1) {
            self.ticks
                .lock()
                .unwrap()
                .push((tick, std::thread::current().id()));
            if tick.index == self.block_index {
                let _ = self.entered.lock().unwrap().send(tick.index);
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3));
            }
            (STATUS_OK, StepResultV1::new(0, 1))
        }

        fn recorded(&self) -> Vec<TickV1> {
            self.ticks
                .lock()
                .unwrap()
                .iter()
                .map(|(tick, _)| *tick)
                .collect()
        }
    }

    fn mock_advance(block_index: u64) -> (
        Arc<MockAdvance>,
        std::sync::mpsc::Receiver<u64>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        (
            Arc::new(MockAdvance {
                ticks: Arc::new(Mutex::new(Vec::new())),
                entered: Mutex::new(entered_tx),
                release: Arc::new(Mutex::new(release_rx)),
                block_index,
            }),
            entered_rx,
            release_tx,
        )
    }

    fn spawn_mock_worker(
        mock: Arc<MockAdvance>,
        closing: Arc<AtomicBool>,
    ) -> ManagedTickWorker {
        ManagedTickWorker::spawn(
            Arc::new(Mutex::new(ManagedTickState::default())),
            closing,
            17,
            move |tick, _| mock.advance(tick),
        )
        .unwrap()
    }

    fn wait_recorded(mock: &MockAdvance, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while mock.ticks.lock().unwrap().len() < count {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {count} ticks"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn veh_worker_notify_returns_while_advance_blocked_and_skips_overlap() {
        let (mock, entered_rx, release_tx) = mock_advance(1);
        let closing = Arc::new(AtomicBool::new(false));
        let mut worker = spawn_mock_worker(Arc::clone(&mock), Arc::clone(&closing));
        let sender = worker.sender_clone();
        let admission_closed = Arc::clone(&worker.admission_closed);
        let start = Instant::now();

        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 1, EventSource::Production, true),
                start,
            ),
            Status::Ok
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            1
        );

        // The single worker is blocked inside Advance(frame 1); notify must
        // return immediately, queue at most one pending tick, and skip the
        // next overlapping tick instead of queueing unboundedly.
        let notify_started = Instant::now();
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 2, EventSource::Production, true),
                start + Duration::from_millis(16),
            ),
            Status::Ok
        );
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 3, EventSource::Production, true),
                start + Duration::from_millis(32),
            ),
            Status::Ok
        );
        assert!(
            notify_started.elapsed() < Duration::from_secs(1),
            "notify blocked behind the worker Advance"
        );
        assert_eq!(mock.recorded().len(), 1);

        release_tx.send(()).unwrap();
        wait_recorded(&mock, 2);
        assert_eq!(
            mock.recorded(),
            vec![TickV1::new(1, 0.0, 0), TickV1::new(2, 0.016, 0)]
        );
        let threads: Vec<std::thread::ThreadId> = mock
            .ticks
            .lock()
            .unwrap()
            .iter()
            .map(|(_, id)| *id)
            .collect();
        assert!(threads.iter().all(|id| *id == threads[0]));
        assert_ne!(threads[0], std::thread::current().id());

        assert!(worker.stop(Duration::from_secs(3)).is_ok());
        assert!(worker.join.is_none());
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 4, EventSource::Production, true),
                start + Duration::from_millis(48),
            ),
            Status::Quiescing
        );
    }

    #[test]
    fn veh_worker_cleanup_retains_blocked_worker_and_retries_after_release() {
        let (mock, entered_rx, release_tx) = mock_advance(1);
        let closing = Arc::new(AtomicBool::new(false));
        let mut worker = spawn_mock_worker(Arc::clone(&mock), Arc::clone(&closing));
        let sender = worker.sender_clone();
        let admission_closed = Arc::clone(&worker.admission_closed);

        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 1, EventSource::Production, true),
                Instant::now(),
            ),
            Status::Ok
        );
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            1
        );

        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let stopper = std::thread::spawn(move || {
            let mut worker = worker;
            let result = worker.stop(Duration::from_millis(150));
            result_tx.send((result, worker)).unwrap();
        });
        let (result, mut worker) = result_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        stopper.join().unwrap();
        assert!(result.is_err());
        assert!(
            worker.join.is_some(),
            "stuck worker must be retained, not detached"
        );
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 2, EventSource::Production, true),
                Instant::now(),
            ),
            Status::Quiescing
        );

        release_tx.send(()).unwrap();
        assert!(worker.stop(Duration::from_secs(3)).is_ok());
        assert!(worker.join.is_none());
        assert_eq!(mock.recorded(), vec![TickV1::new(1, 0.0, 0)]);
    }

    #[test]
    fn veh_worker_enqueue_filters_without_queueing_and_worker_stops_clean() {
        let (mock, _entered_rx, _release_tx) = mock_advance(u64::MAX);
        let closing = Arc::new(AtomicBool::new(false));
        let mut worker = spawn_mock_worker(Arc::clone(&mock), Arc::clone(&closing));
        let sender = worker.sender_clone();
        let admission_closed = Arc::clone(&worker.admission_closed);
        let start = Instant::now();

        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(18, 1, EventSource::Production, true),
                start,
            ),
            Status::AccessDenied
        );
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 1, EventSource::Synthetic, true),
                start,
            ),
            Status::Ok
        );
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 1, EventSource::Production, false),
                start,
            ),
            Status::Ok
        );
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 5, EventSource::Production, true),
                start,
            ),
            Status::Ok
        );
        wait_recorded(&mock, 1);

        closing.store(true, Ordering::SeqCst);
        assert_eq!(
            enqueue_managed_tick(
                &sender,
                &admission_closed,
                &closing,
                17,
                &event(17, 6, EventSource::Production, true),
                start + Duration::from_millis(16),
            ),
            Status::Quiescing
        );
        assert!(worker.stop(Duration::from_secs(3)).is_ok());
        assert_eq!(mock.recorded(), vec![TickV1::new(5, 0.0, 0)]);
    }

    #[test]
    fn console_callbacks_reject_before_touching_shared_queue() {
        // Rejection paths only: these never enqueue, publish, or mutate
        // the process-global console_io state other tests may observe.
        let invalid = NativeCallStatus::InvalidArgument as i32;
        assert_eq!(
            unsafe {
                managed_console_print(std::ptr::null_mut(), b"x".as_ptr(), MAX_LOG_LINE_BYTES + 1)
            },
            invalid
        );
        assert_eq!(
            unsafe { managed_console_print(std::ptr::null_mut(), std::ptr::null(), 1) },
            invalid
        );
        assert_eq!(
            unsafe { managed_console_print(std::ptr::null_mut(), [0xff_u8].as_ptr(), 1) },
            invalid
        );
        assert_eq!(
            unsafe { managed_console_request_open(std::ptr::null_mut(), 2) },
            invalid
        );
        assert_eq!(
            unsafe { managed_console_is_open(std::ptr::null_mut(), std::ptr::null_mut()) },
            invalid
        );
    }

    #[test]
    fn console_is_open_callback_publishes_zero_or_one() {
        let mut out = 0xAA_u8;
        assert_eq!(
            unsafe { managed_console_is_open(std::ptr::null_mut(), &mut out) },
            NativeCallStatus::Ok as i32
        );
        assert!(out <= 1);
    }

    #[test]
    fn host_api_v3_tail_combines_native_service_and_console_callbacks() {
        use sentinel_plugin_abi::managed_console::read_host_api_v3;
        use sentinel_plugin_abi::managed_native::{GTA6_1_0_2_1_ORIGINAL_SHA256, read_host_api_v2};
        use sentinel_title_tick::native_service::{ServiceImage, TitleNativeSource};

        fn v1() -> HostApiV1 {
            HostApiV1 {
                version: sentinel_plugin_abi::ABI_VERSION_V1,
                prefix_size: host_api_v3_prefix(),
                log: None,
                ctx: std::ptr::null_mut(),
                title_base: 0,
                title_path_ptr: std::ptr::null(),
                title_path_len: 0,
                original_hash: [0xAB; 32],
                native_call_readonly: None,
                register_command: None,
                unregister_command: None,
                execute_command: None,
                invoke_native: None,
                drain_native_invokes: None,
            }
        }

        // No service: the console tail is usable and the native
        // extension is absent, exactly as published before.
        let console_only = unsafe { leak_host_api_v3(v1(), std::ptr::null_mut(), &None) };
        assert_eq!(console_only.v2.v1.prefix_size, host_api_v3_prefix());
        assert!(unsafe { read_host_api_v3(&console_only.v2.v1) }.is_ok());
        assert!(unsafe { read_host_api_v2(&console_only.v2.v1) }.is_err());

        // With a service: `host_api` resets the advertised prefix to the
        // V2 size (168); the leaked V3 table must restore the V3 prefix
        // (208) while keeping the service's native tail fields intact,
        // so both prefix-gated readers accept the same table.
        let source = Arc::new(TitleNativeSource::new(
            true,
            ServiceImage {
                original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                mapped_original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
                loaded_base: 0x140000000,
                image_size: 0xb06d000,
                saved_tls_index: Some(0),
            },
        ));
        let service = crate::native_call::NativeCallService::new(source);
        let combined =
            unsafe { leak_host_api_v3(v1(), std::ptr::null_mut(), &Some(Arc::clone(&service))) };
        assert_eq!(combined.v2.v1.prefix_size, host_api_v3_prefix());
        assert_eq!(combined.v2.native_size, host_api_v2_prefix());
        assert_eq!(
            combined.v2.native_ctx,
            Arc::as_ptr(&service).cast_mut().cast::<c_void>()
        );
        let native = unsafe { read_host_api_v2(&combined.v2.v1) }.unwrap();
        assert!(native.call_native.is_some());
        assert!(native.poll_native.is_some());
        assert!(native.cancel_native.is_some());
        assert!(unsafe { read_host_api_v3(&combined.v2.v1) }.is_ok());

        let no_world =
            unsafe { leak_managed_host_api(v1(), std::ptr::null_mut(), &None, &None, false) };
        assert_eq!(no_world.prefix_size, host_api_v3_prefix());
        assert!(unsafe { sentinel_plugin_abi::read_host_api_v4(no_world) }.is_err());

        let world = Arc::new(crate::world::WorldService::pending_host());
        let all_tails = unsafe {
            leak_managed_host_api(
                v1(),
                std::ptr::null_mut(),
                &Some(Arc::clone(&service)),
                &Some(Arc::clone(&world)),
                false,
            )
        };
        assert_eq!(
            all_tails.prefix_size,
            sentinel_plugin_abi::host_api_v4_prefix()
        );
        assert!(unsafe { sentinel_plugin_abi::read_host_api_v4(all_tails) }.is_ok());
        assert!(unsafe { read_host_api_v3(all_tails) }.is_ok());
        assert!(unsafe { read_host_api_v2(all_tails) }.is_ok());
    }

    #[test]
    fn facade_tail_gating_preserves_v3_and_v4_prefixes_when_disabled() {
        use sentinel_plugin_abi::AbiError;

        fn v1() -> HostApiV1 {
            HostApiV1 {
                version: sentinel_plugin_abi::ABI_VERSION_V1,
                prefix_size: host_api_v3_prefix(),
                log: None,
                ctx: std::ptr::null_mut(),
                title_base: 0,
                title_path_ptr: std::ptr::null(),
                title_path_len: 0,
                original_hash: [0xAB; 32],
                native_call_readonly: None,
                register_command: None,
                unregister_command: None,
                execute_command: None,
                invoke_native: None,
                drain_native_invokes: None,
            }
        }

        // Disabled + no world: the historical V3 publication exactly.
        let plain =
            unsafe { leak_managed_host_api(v1(), std::ptr::null_mut(), &None, &None, false) };
        assert_eq!(plain.prefix_size, host_api_v3_prefix());
        assert_eq!(
            unsafe { sentinel_plugin_abi::read_host_api_v5(plain) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: host_api_v3_prefix(),
                need: host_api_v5_prefix(),
            })
        );

        // Disabled + world: the historical V4 publication exactly.
        let world = Arc::new(crate::world::WorldService::pending_host());
        let with_world = unsafe {
            leak_managed_host_api(
                v1(),
                std::ptr::null_mut(),
                &None,
                &Some(Arc::clone(&world)),
                false,
            )
        };
        assert_eq!(with_world.prefix_size, host_api_v4_prefix());
        assert!(unsafe { sentinel_plugin_abi::read_host_api_v4(with_world) }.is_ok());
        assert_eq!(
            unsafe { sentinel_plugin_abi::read_host_api_v5(with_world) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: host_api_v4_prefix(),
                need: host_api_v5_prefix(),
            })
        );
    }

    #[test]
    fn facade_tail_published_over_inert_v4_when_world_absent() {
        use sentinel_plugin_abi::{AbiError, read_host_api_v3};

        fn v1() -> HostApiV1 {
            HostApiV1 {
                version: sentinel_plugin_abi::ABI_VERSION_V1,
                prefix_size: host_api_v3_prefix(),
                log: None,
                ctx: std::ptr::null_mut(),
                title_base: 0,
                title_path_ptr: std::ptr::null(),
                title_path_len: 0,
                original_hash: [0xAB; 32],
                native_call_readonly: None,
                register_command: None,
                unregister_command: None,
                execute_command: None,
                invoke_native: None,
                drain_native_invokes: None,
            }
        }

        let api = unsafe {
            leak_managed_host_api(v1(), std::ptr::null_mut(), &None, &None, true)
        };
        assert_eq!(api.prefix_size, host_api_v5_prefix());
        let v5 = unsafe { sentinel_plugin_abi::read_host_api_v5(api) }.unwrap();
        assert_eq!(v5.facade_version, FACADE_HOST_EXTENSION_VERSION_V1);
        assert_eq!(v5.facade_size, host_api_v5_prefix());
        assert!(v5.facade_call.is_some());
        // The V4 block is inert: correct version/size, no callbacks, and
        // the world reader reports it missing rather than live.
        assert_eq!(v5.v4.world_version, sentinel_plugin_abi::WORLD_VERSION_V1);
        assert_eq!(v5.v4.world_size, host_api_v4_prefix());
        assert!(v5.v4.world_ctx.is_null());
        assert!(v5.v4.world_open.is_none());
        assert!(v5.v4.world_close.is_none());
        assert_eq!(
            unsafe { sentinel_plugin_abi::read_host_api_v4(api) }.err(),
            Some(AbiError::MissingRequired)
        );
        // Earlier tails still read through the V5 prefix.
        assert!(unsafe { read_host_api_v3(api) }.is_ok());
    }

    #[test]
    fn facade_tail_composes_with_live_world_tail() {
        fn v1() -> HostApiV1 {
            HostApiV1 {
                version: sentinel_plugin_abi::ABI_VERSION_V1,
                prefix_size: host_api_v3_prefix(),
                log: None,
                ctx: std::ptr::null_mut(),
                title_base: 0,
                title_path_ptr: std::ptr::null(),
                title_path_len: 0,
                original_hash: [0xAB; 32],
                native_call_readonly: None,
                register_command: None,
                unregister_command: None,
                execute_command: None,
                invoke_native: None,
                drain_native_invokes: None,
            }
        }

        let world = Arc::new(crate::world::WorldService::pending_host());
        let api = unsafe {
            leak_managed_host_api(
                v1(),
                std::ptr::null_mut(),
                &None,
                &Some(Arc::clone(&world)),
                true,
            )
        };
        assert_eq!(api.prefix_size, host_api_v5_prefix());
        let v5 = unsafe { sentinel_plugin_abi::read_host_api_v5(api) }.unwrap();
        assert!(v5.facade_call.is_some());
        assert!(v5.v4.world_open.is_some());
        assert_eq!(v5.v4.world_size, host_api_v4_prefix());
        assert!(unsafe { sentinel_plugin_abi::read_host_api_v4(api) }.is_ok());
        assert!(unsafe { sentinel_plugin_abi::managed_console::read_host_api_v3(api) }.is_ok());
    }

    struct FakeFacadeOps {
        focus: u64,
        tick: u64,
        key_down: bool,
        key_tick: u64,
        control: Option<(f32, bool, u64)>,
        disable_result: bool,
        enqueue_result: Result<(), i32>,
        resolution: Option<(u32, u32)>,
        project_result: Option<[f32; 2]>,
        checkpoint_upsert_result: Result<(), i32>,
        checkpoint_delete_result: Result<(), i32>,
        open_owner_result: Result<(), i32>,
        panic_focus: bool,
        enqueued: Arc<Mutex<Vec<(u64, FacadeDrawCommand)>>>,
        checkpoints: Arc<Mutex<Vec<(u64, u64, [f32; 3], f32, u32)>>>,
        deleted: Arc<Mutex<Vec<(u64, u64)>>>,
        opened: Arc<Mutex<Vec<u64>>>,
        closed: Arc<Mutex<Vec<u64>>>,
        projected: Arc<Mutex<Vec<[f32; 3]>>>,
        control_calls: Arc<Mutex<Vec<(u64, u32, u32)>>>,
        disable_calls: Arc<Mutex<Vec<(u64, u32, u32, bool)>>>,
        spawn_registry: Mutex<LiveSpawnRegistry>,
        spawn: std::cell::RefCell<FakeSpawnCore>,
    }

    struct FakeSpawnCore {
        submissions: Vec<LiveSpawnSubmission>,
        receipt: Result<SpawnReceipt, WorldStatusV1>,
        refresh: Option<Result<SpawnObservation, WorldStatusV1>>,
        refresh_request_status: Option<WorldStatusV1>,
        now: Instant,
        delete_status: WorldStatusV1,
        release_status: WorldStatusV1,
        calls: Vec<(&'static str, SpawnTicket)>,
    }

    impl FakeFacadeOps {
        fn new() -> Self {
            Self {
                focus: 2,
                tick: 7,
                key_down: true,
                key_tick: 7,
                control: Some((0.5, true, 7)),
                disable_result: true,
                enqueue_result: Ok(()),
                resolution: Some((1920, 1080)),
                project_result: Some([3.0, 4.0]),
                checkpoint_upsert_result: Ok(()),
                checkpoint_delete_result: Ok(()),
                open_owner_result: Ok(()),
                panic_focus: false,
                enqueued: Arc::new(Mutex::new(Vec::new())),
                checkpoints: Arc::new(Mutex::new(Vec::new())),
                deleted: Arc::new(Mutex::new(Vec::new())),
                opened: Arc::new(Mutex::new(Vec::new())),
                closed: Arc::new(Mutex::new(Vec::new())),
                projected: Arc::new(Mutex::new(Vec::new())),
                control_calls: Arc::new(Mutex::new(Vec::new())),
                disable_calls: Arc::new(Mutex::new(Vec::new())),
                spawn_registry: Mutex::new(LiveSpawnRegistry::new()),
                spawn: std::cell::RefCell::new(FakeSpawnCore {
                    submissions: Vec::new(),
                    receipt: Err(WorldStatusV1::NotReady),
                    refresh: None,
                    refresh_request_status: None,
                    now: Instant::now(),
                    delete_status: WorldStatusV1::NotReady,
                    release_status: WorldStatusV1::NotReady,
                    calls: Vec::new(),
                }),
            }
        }
    }

    impl FacadeOps for FakeFacadeOps {
        fn focus(&self) -> u64 {
            if self.panic_focus {
                panic!("fake focus panic");
            }
            self.focus
        }

        fn tick(&self) -> u64 {
            self.tick
        }

        fn key(&self, _vk: u32) -> (bool, u64) {
            (self.key_down, self.key_tick)
        }

        fn control_owned(&self, owner: u64, group: u32, id: u32) -> Option<(f32, bool, u64)> {
            self.control_calls.lock().unwrap().push((owner, group, id));
            self.control
        }

        fn disable_owned(&self, owner: u64, group: u32, id: u32, disabled: bool) -> bool {
            self.disable_calls
                .lock()
                .unwrap()
                .push((owner, group, id, disabled));
            self.disable_result
        }

        fn enqueue_owned(&self, owner: u64, command: FacadeDrawCommand) -> Result<(), i32> {
            self.enqueued.lock().unwrap().push((owner, command));
            self.enqueue_result
        }

        fn resolution(&self) -> Option<(u32, u32)> {
            self.resolution
        }

        fn project(&self, position: [f32; 3]) -> Option<[f32; 2]> {
            self.projected.lock().unwrap().push(position);
            self.project_result
        }

        fn open_owner(&self, owner: u64) -> Result<(), i32> {
            self.opened.lock().unwrap().push(owner);
            self.open_owner_result
        }

        fn close_owner(&self, owner: u64) {
            self.closed.lock().unwrap().push(owner);
        }

        fn checkpoint_upsert_owned(
            &self,
            owner: u64,
            id: u64,
            position: [f32; 3],
            radius: f32,
            argb: u32,
        ) -> Result<(), i32> {
            self.checkpoints
                .lock()
                .unwrap()
                .push((owner, id, position, radius, argb));
            self.checkpoint_upsert_result
        }

        fn checkpoint_delete_owned(&self, owner: u64, id: u64) -> Result<(), i32> {
            self.deleted.lock().unwrap().push((owner, id));
            self.checkpoint_delete_result
        }

        fn spawn_registry(&self) -> &Mutex<LiveSpawnRegistry> {
            &self.spawn_registry
        }

        fn spawn_available(&self) -> bool {
            true
        }

        fn spawn_submit(
            &self,
            submission: LiveSpawnSubmission,
        ) -> Result<SpawnTicket, WorldStatusV1> {
            let mut spawn = self.spawn.borrow_mut();
            spawn.submissions.push(submission);
            Ok(SpawnTicket::from_raw(100 + spawn.submissions.len() as u64))
        }

        fn spawn_poll(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
            let mut spawn = self.spawn.borrow_mut();
            spawn.calls.push(("poll", ticket));
            spawn.receipt
        }

        fn spawn_request_refresh(&self, ticket: SpawnTicket) -> WorldStatusV1 {
            let mut spawn = self.spawn.borrow_mut();
            spawn.calls.push(("request_refresh", ticket));
            let default = if spawn.refresh.is_some() {
                WorldStatusV1::Ok
            } else {
                WorldStatusV1::NotReady
            };
            spawn.refresh_request_status.unwrap_or(default)
        }

        fn spawn_poll_refresh(
            &self,
            ticket: SpawnTicket,
        ) -> Result<SpawnObservation, WorldStatusV1> {
            let mut spawn = self.spawn.borrow_mut();
            spawn.calls.push(("poll_refresh", ticket));
            spawn.refresh.take().unwrap_or(Err(WorldStatusV1::NotReady))
        }

        fn spawn_observation_now(&self) -> Instant {
            self.spawn.borrow().now
        }

        fn spawn_cancel(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
            let mut spawn = self.spawn.borrow_mut();
            spawn.calls.push(("cancel", ticket));
            spawn.receipt
        }

        fn spawn_delete(&self, ticket: SpawnTicket) -> WorldStatusV1 {
            let mut spawn = self.spawn.borrow_mut();
            spawn.calls.push(("delete", ticket));
            spawn.delete_status
        }

        fn spawn_release(&self, ticket: SpawnTicket) -> WorldStatusV1 {
            let mut spawn = self.spawn.borrow_mut();
            spawn.calls.push(("release", ticket));
            spawn.release_status
        }
    }

    fn facade_test_words(inputs: &[(usize, u64)]) -> [u64; 16] {
        let mut words = [0xCA11_0000_0000_0000u64; 16];
        for &(index, value) in inputs {
            words[index] = value;
        }
        words
    }

    fn facade_f32_word(value: f32) -> u64 {
        u64::from(value.to_bits())
    }

    fn call_spawn_facade(
        ops: &dyn FacadeOps,
        operation: u32,
        words: &mut FacadeWords,
        payload: &[u8],
    ) -> i32 {
        unsafe {
            managed_facade_call_with(
                ops,
                std::ptr::null_mut(),
                operation,
                words.as_mut_ptr(),
                FACADE_WORD_COUNT_V1,
                payload.as_ptr(),
                payload.len() as u32,
            )
        }
    }

    const SPAWN_TEST_MODEL: u64 = 0xFEDC_BA98_7654_3210;
    const SPAWN_TEST_HANDLE: [u64; 2] = [0xFEDC_0000_0123_4567, 0x89AB_CDEF_7654_3210];

    fn spawn_words(first: u64, owner: u64) -> FacadeWords {
        let mut words = [0; FACADE_WORD_COUNT_V1 as usize];
        words[0] = first;
        words[15] = owner;
        words
    }

    fn spawn_submit_words(owner: u64) -> FacadeWords {
        let mut words = spawn_words(0, owner);
        words[..7].copy_from_slice(&[
            1,
            SPAWN_TEST_MODEL,
            facade_f32_word(10.0),
            facade_f32_word(-20.0),
            facade_f32_word(30.0),
            facade_f32_word(90.0),
            60_000,
        ]);
        words
    }

    fn open_and_submit_spawn(ops: &FakeFacadeOps, owner: u64, kind: u64) -> u64 {
        let mut open = spawn_words(0, owner);
        assert_eq!(call_spawn_facade(ops, 30, &mut open, &[]), 0);
        assert_eq!(open, spawn_words(1, owner));
        let mut submit = spawn_submit_words(owner);
        submit[0] = kind;
        assert_eq!(call_spawn_facade(ops, 31, &mut submit, &[]), 0);
        let ticket = submit[0];
        assert!((1..(1u64 << 63)).contains(&ticket));
        assert_eq!(submit, spawn_words(ticket, owner));
        ticket
    }

    fn spawn_receipt(kind: SpawnKind) -> SpawnReceipt {
        SpawnReceipt {
            ticket: SpawnTicket::from_raw(101),
            kind,
            requested_model: SPAWN_TEST_MODEL,
            requested_position: [10.0, -20.0, 30.0],
            requested_heading_radians: std::f32::consts::FRAC_PI_2,
            status: WorldStatusV1::NotReady,
            failure: None,
            may_have_started: false,
            retained: false,
            player: None,
            entity: None,
            delete: None,
        }
    }

    fn ready_spawn_receipt(kind: SpawnKind, player: [f32; 3], handle: [u64; 2]) -> SpawnReceipt {
        use sentinel_title_tick::vise_spawn::SpawnPlayer;

        SpawnReceipt {
            status: WorldStatusV1::Ok,
            may_have_started: true,
            player: Some(SpawnPlayer {
                handle: [0, 77],
                position: player,
                heading_radians: 0.0,
            }),
            entity: Some(SpawnEntity {
                handle,
                position: [10.0, -20.0, 30.0],
                heading_radians: std::f32::consts::PI,
                health: 125,
                model: SPAWN_TEST_MODEL,
            }),
            ..spawn_receipt(kind)
        }
    }

    fn poll_spawn_facade(ops: &FakeFacadeOps, owner: u64, ticket: u64) -> Result<FacadeWords, i32> {
        let before = spawn_words(ticket, owner);
        let mut words = before;
        let status = call_spawn_facade(ops, 32, &mut words, &[]);
        if status == 0 {
            Ok(words)
        } else {
            assert_eq!(words, before);
            Err(status)
        }
    }

    fn create_ready_spawn(ops: &FakeFacadeOps, owner: u64) -> u64 {
        let ticket = open_and_submit_spawn(ops, owner, 1);
        ops.spawn.borrow_mut().receipt = Ok(ready_spawn_receipt(
            SpawnKind::Ped,
            [8.0, -20.0, 30.0],
            SPAWN_TEST_HANDLE,
        ));
        assert_eq!(poll_spawn_facade(ops, owner, ticket).unwrap()[1], 2);
        ticket
    }

    fn moved_spawn_observation(epoch: u64) -> SpawnObservation {
        SpawnObservation {
            epoch,
            entity: SpawnEntity {
                handle: SPAWN_TEST_HANDLE,
                position: [41.0, -52.0, 63.0],
                heading_radians: std::f32::consts::FRAC_PI_2,
                health: 73,
                model: SPAWN_TEST_MODEL,
            },
        }
    }

    #[test]
    fn facade_live_spawn_rejects_malformed_submission_words() {
        let fake = FakeFacadeOps::new();
        let valid = spawn_submit_words(23);

        for (index, value) in [
            (0, 0),
            (0, 3),
            (0, (1 << 32) | 1),
            (1, 0),
            (2, (1 << 32) | valid[2]),
            (3, facade_f32_word(f32::NAN)),
            (4, facade_f32_word(f32::INFINITY)),
            (5, facade_f32_word(f32::NEG_INFINITY)),
            (6, 0),
            (6, 60_001),
            (7, 1),
            (14, 1),
            (15, 0),
        ] {
            let mut words = valid;
            words[index] = value;
            let before = words;
            assert_eq!(
                call_spawn_facade(&fake, 31, &mut words, &[]),
                NativeCallStatus::InvalidArgument as i32,
                "word {index} = {value:#x}"
            );
            assert_eq!(words, before);
        }
        assert!(fake.spawn.borrow().submissions.is_empty());
    }

    #[test]
    fn facade_live_spawn_rejects_invalid_ticket_reserved_words_and_unknown_ops() {
        let fake = FakeFacadeOps::new();
        for (operation, first, reserved, payload) in [
            (29, 0, 0, &b""[..]),
            (30, 1, 0, &b""[..]),
            (30, 0, 0, &b"unexpected"[..]),
            (32, 0, 0, &b""[..]),
            (33, 1 << 63, 0, &b""[..]),
            (34, 9, 1, &b""[..]),
            (35, 0, 1, &b""[..]),
            (36, 0, 0, &b""[..]),
        ] {
            let mut words = [0; 16];
            (words[0], words[14], words[15]) = (first, reserved, 23);
            let before = words;
            assert_eq!(
                call_spawn_facade(&fake, operation, &mut words, payload),
                NativeCallStatus::InvalidArgument as i32,
                "operation {operation}, first {first:#x}, reserved {reserved}"
            );
            assert_eq!(words, before);
        }
    }

    #[test]
    fn facade_live_spawn_tickets_bind_to_the_full_owner_word() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let other_owner = (1u64 << 48) | owner;
        let ticket = open_and_submit_spawn(&fake, owner, 1);
        let other_ticket = open_and_submit_spawn(&fake, other_owner, 1);
        assert_ne!(ticket, other_ticket);

        for operation in [32, 33, 34] {
            let before = spawn_words(ticket, other_owner);
            let mut words = before;
            assert_eq!(call_spawn_facade(&fake, operation, &mut words, &[]), -17);
            assert_eq!(words, before);
        }
        let core = fake.spawn.borrow();
        assert!(core.calls.is_empty());
        let first = core.submissions[0];
        assert_eq!(first.kind, SpawnKind::Ped);
        assert_eq!(first.model, SPAWN_TEST_MODEL);
        assert_eq!(first.position, [10.0, -20.0, 30.0]);
        assert_eq!(first.heading_radians, std::f32::consts::FRAC_PI_2);
        assert_eq!(first.timeout_ms, 60_000);
    }

    #[test]
    fn facade_live_spawn_ready_preserves_full_readback_for_both_kinds() {
        for (kind, wire_kind, player, handle) in [
            (
                SpawnKind::Ped,
                1,
                [7.0, -20.03, 30.0],
                [0, 0x90AB_CDEF_FEDC_BA09],
            ),
            (
                SpawnKind::Vehicle,
                2,
                [10.0, -23.0, 30.0],
                SPAWN_TEST_HANDLE,
            ),
        ] {
            let fake = FakeFacadeOps::new();
            let ticket = open_and_submit_spawn(&fake, 23, wire_kind);
            let mut words = spawn_words(ticket, 23);
            for invalid_handle in [[0, 0], [0, 77]] {
                fake.spawn.borrow_mut().receipt =
                    Ok(ready_spawn_receipt(kind, player, invalid_handle));
                assert_eq!(call_spawn_facade(&fake, 32, &mut words, &[]), -5);
                assert_eq!(words, spawn_words(ticket, 23));
            }

            fake.spawn.borrow_mut().receipt = Ok(ready_spawn_receipt(kind, player, handle));
            assert_eq!(call_spawn_facade(&fake, 32, &mut words, &[]), 0);
            assert_eq!(&words[..6], &[ticket, 2, 0, 1, wire_kind, SPAWN_TEST_MODEL]);
            assert_eq!(
                &words[6..13],
                &[
                    facade_f32_word(10.0),
                    facade_f32_word(-20.0),
                    facade_f32_word(30.0),
                    125,
                    handle[0],
                    handle[1],
                    facade_f32_word(180.0),
                ]
            );
            assert_eq!(&words[13..], &[0, 0, 23]);
        }
    }

    #[test]
    fn facade_live_spawn_bad_absolute_placement_keeps_cleanup_owed() {
        for (kind, wire_kind, player) in [
            (SpawnKind::Ped, 1, [16.0, -12.0, 30.0]),
            (SpawnKind::Vehicle, 2, [18.0, -14.0, 30.0]),
        ] {
            let fake = FakeFacadeOps::new();
            let ticket = open_and_submit_spawn(&fake, 23, wire_kind);
            let mut receipt = ready_spawn_receipt(kind, player, [11, 22]);
            receipt.entity.as_mut().unwrap().position = [18.0, -12.0, 30.0];
            fake.spawn.borrow_mut().receipt = Ok(receipt);
            let before = spawn_words(ticket, 23);
            let mut poll = before;
            assert_eq!(call_spawn_facade(&fake, 32, &mut poll, &[]), -5);
            assert_eq!(poll, before);
            let mut delete = before;
            assert_eq!(call_spawn_facade(&fake, 34, &mut delete, &[]), -18);
            assert_eq!(delete, before);

            let mut close = spawn_words(0, 23);
            assert_eq!(call_spawn_facade(&fake, 35, &mut close, &[]), -18);
            assert_eq!(close, spawn_words(0, 23));
            let core_ticket = SpawnTicket::from_raw(101);
            assert_eq!(
                fake.spawn.borrow().calls,
                [
                    ("poll", core_ticket),
                    ("delete", core_ticket),
                    ("cancel", core_ticket),
                    ("delete", core_ticket),
                ]
            );
        }
    }

    #[test]
    fn facade_live_spawn_refreshes_after_creation_and_serves_sequential_getters() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = create_ready_spawn(&fake, owner);
        let core_ticket = SpawnTicket::from_raw(101);

        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));
        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(1)));
        let expected = [
            ticket,
            2,
            0,
            1,
            1,
            SPAWN_TEST_MODEL,
            facade_f32_word(41.0),
            facade_f32_word(-52.0),
            facade_f32_word(63.0),
            73,
            SPAWN_TEST_HANDLE[0],
            SPAWN_TEST_HANDLE[1],
            facade_f32_word(90.0),
            0,
            0,
            owner,
        ];
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));
        assert_eq!(
            fake.spawn.borrow().calls,
            [
                ("poll", core_ticket),
                ("request_refresh", core_ticket),
                ("request_refresh", core_ticket),
                ("poll_refresh", core_ticket),
            ]
        );

        // The result arrives on the second getter. It must cover the three
        // remaining getters and all five calls in the next TrainerDemo pass.
        fake.spawn.borrow_mut().calls.clear();
        for _ in 0..8 {
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));
        }
        assert_eq!(
            fake.spawn.borrow().calls,
            [("request_refresh", core_ticket); 8]
        );
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));

        let mut newer = moved_spawn_observation(2);
        newer.entity.position[0] = 66.0;
        newer.entity.health = 51;
        fake.spawn.borrow_mut().refresh = Some(Ok(newer));
        let mut expected_newer = expected;
        expected_newer[6] = facade_f32_word(66.0);
        expected_newer[9] = 51;
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected_newer));

        let mut latest = newer;
        latest.epoch = 3;
        latest.entity.health = 42;
        fake.spawn.borrow_mut().refresh = Some(Ok(latest));
        expected_newer[9] = 42;
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected_newer));
    }

    #[test]
    fn facade_live_spawn_refresh_cache_expires_without_another_hit() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = create_ready_spawn(&fake, owner);
        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(1)));
        let first = poll_spawn_facade(&fake, owner, ticket).unwrap();
        let half_window = LIVE_SPAWN_OBSERVATION_MAX_AGE / 2;
        fake.spawn.borrow_mut().now += half_window;
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(first));

        fake.spawn.borrow_mut().now += LIVE_SPAWN_OBSERVATION_MAX_AGE - half_window;
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));
    }

    #[test]
    fn facade_live_spawn_refresh_rejects_zero_duplicate_and_older_epochs() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = create_ready_spawn(&fake, owner);
        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(0)));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-5));

        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(7)));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket).unwrap()[9], 73);
        for epoch in [7, 6] {
            fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(epoch)));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-5));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));
        }

        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(8)));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket).unwrap()[9], 73);
    }

    #[test]
    fn facade_live_spawn_refresh_validates_both_handle_words_and_readback() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = create_ready_spawn(&fake, owner);
        let mut observation = moved_spawn_observation(1);
        fake.spawn.borrow_mut().refresh = Some(Ok(observation));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket).unwrap()[9], 73);

        let entity = observation.entity;
        for invalid in [
            SpawnEntity {
                handle: [entity.handle[0] ^ (1 << 48), entity.handle[1]],
                ..entity
            },
            SpawnEntity {
                handle: [entity.handle[0], entity.handle[1] ^ (1 << 48)],
                ..entity
            },
            SpawnEntity {
                model: entity.model ^ (1 << 48),
                ..entity
            },
            SpawnEntity {
                health: -1,
                ..entity
            },
            SpawnEntity {
                position: [f32::NAN, 0.0, 0.0],
                ..entity
            },
            SpawnEntity {
                heading_radians: f32::MAX,
                ..entity
            },
        ] {
            observation.epoch += 1;
            observation.entity = invalid;
            fake.spawn.borrow_mut().refresh = Some(Ok(observation));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-5));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));
        }
    }

    #[test]
    fn facade_live_spawn_refresh_propagates_errors_and_discards_the_cache() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = create_ready_spawn(&fake, owner);

        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(1)));
        let first = poll_spawn_facade(&fake, owner, ticket).unwrap();
        fake.spawn.borrow_mut().refresh_request_status = Some(WorldStatusV1::Ok);
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(first));

        fake.spawn.borrow_mut().refresh_request_status = Some(WorldStatusV1::NotFound);
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-2));
        fake.spawn.borrow_mut().refresh_request_status = None;
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));

        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(2)));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(first));
        fake.spawn.borrow_mut().refresh = Some(Err(WorldStatusV1::LimitExceeded));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-19));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));
    }

    #[test]
    fn facade_live_spawn_cleanup_blocks_cached_readback_through_release() {
        for operation in [33, 34] {
            let fake = FakeFacadeOps::new();
            let owner = 23;
            let ticket = create_ready_spawn(&fake, owner);
            fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(1)));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket).unwrap()[9], 73);

            let before = spawn_words(ticket, owner);
            let mut words = before;
            assert_eq!(call_spawn_facade(&fake, operation, &mut words, &[]), -18);
            assert_eq!(words, before);
            fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(2)));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));

            fake.spawn.borrow_mut().delete_status = WorldStatusV1::Ok;
            assert_eq!(call_spawn_facade(&fake, operation, &mut words, &[]), -18);
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));

            fake.spawn.borrow_mut().release_status = WorldStatusV1::Ok;
            assert_eq!(call_spawn_facade(&fake, operation, &mut words, &[]), 0);
            assert_eq!(words, spawn_words(0, owner));
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-17));
            assert_eq!(
                fake.spawn.borrow().refresh,
                Some(Ok(moved_spawn_observation(2)))
            );
        }
    }

    #[test]
    fn facade_live_spawn_close_seals_and_waits_for_verified_ready_delete_and_release() {
        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = create_ready_spawn(&fake, owner);
        fake.spawn.borrow_mut().refresh = Some(Ok(moved_spawn_observation(1)));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket).unwrap()[9], 73);

        let mut close = spawn_words(0, owner);
        assert_eq!(call_spawn_facade(&fake, 35, &mut close, &[]), -18);
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-7));
        let mut submit = spawn_submit_words(owner);
        assert_eq!(call_spawn_facade(&fake, 31, &mut submit, &[]), -7);
        assert_eq!(submit, spawn_submit_words(owner));
        assert_eq!(fake.spawn.borrow().submissions.len(), 1);

        fake.spawn.borrow_mut().delete_status = WorldStatusV1::Ok;
        assert_eq!(call_spawn_facade(&fake, 35, &mut close, &[]), -18);
        assert_eq!(close, spawn_words(0, owner));
        fake.spawn.borrow_mut().release_status = WorldStatusV1::Ok;
        assert_eq!(call_spawn_facade(&fake, 35, &mut close, &[]), 0);
        assert_eq!(call_spawn_facade(&fake, 35, &mut close, &[]), 0);
        assert_eq!(call_spawn_facade(&fake, 30, &mut close, &[]), -17);
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-17));

        let core_ticket = SpawnTicket::from_raw(101);
        assert_eq!(
            fake.spawn.borrow().calls,
            [
                ("poll", core_ticket),
                ("request_refresh", core_ticket),
                ("poll_refresh", core_ticket),
                ("delete", core_ticket),
                ("delete", core_ticket),
                ("release", core_ticket),
                ("release", core_ticket),
            ]
        );
    }

    #[test]
    fn facade_live_spawn_delete_waits_for_proof_and_replays_success() {
        let fake = FakeFacadeOps::new();
        let ticket = open_and_submit_spawn(&fake, 23, 1);
        let before = spawn_words(ticket, 23);
        let mut words = before;
        assert_eq!(call_spawn_facade(&fake, 34, &mut words, &[]), -18);
        assert_eq!(words, before);

        let mut core = fake.spawn.borrow_mut();
        core.delete_status = WorldStatusV1::Ok;
        core.release_status = WorldStatusV1::Ok;
        drop(core);
        for _ in 0..2 {
            let mut words = before;
            assert_eq!(call_spawn_facade(&fake, 34, &mut words, &[]), 0);
            assert_eq!(words, spawn_words(0, 23));
        }
        let core_ticket = SpawnTicket::from_raw(101);
        assert_eq!(
            fake.spawn.borrow().calls,
            [
                ("delete", core_ticket),
                ("delete", core_ticket),
                ("release", core_ticket),
            ]
        );
    }

    #[test]
    fn facade_live_spawn_replays_sign_extended_terminal_receipts() {
        let fake = FakeFacadeOps::new();
        let ticket = open_and_submit_spawn(&fake, 23, 1);
        let before = spawn_words(ticket, 23);
        let mut words = before;
        assert_eq!(call_spawn_facade(&fake, 32, &mut words, &[]), -18);
        assert_eq!(words, before);

        let mut core = fake.spawn.borrow_mut();
        core.receipt = Ok(SpawnReceipt {
            status: WorldStatusV1::Fault,
            failure: Some(SpawnFailure::DeadlineExpired),
            ..spawn_receipt(SpawnKind::Ped)
        });
        core.release_status = WorldStatusV1::Ok;
        drop(core);
        let mut expected = spawn_words(ticket, 23);
        expected[1..6].copy_from_slice(&[4, 0xffff_ffff_ffff_fff6, 0, 1, SPAWN_TEST_MODEL]);
        for _ in 0..2 {
            let mut words = before;
            assert_eq!(call_spawn_facade(&fake, 32, &mut words, &[]), 0);
            assert_eq!(words, expected);
        }
        let core_ticket = SpawnTicket::from_raw(101);
        assert_eq!(
            fake.spawn.borrow().calls,
            [
                ("poll", core_ticket),
                ("poll", core_ticket),
                ("release", core_ticket),
            ]
        );
    }

    #[test]
    fn facade_live_spawn_first_poll_replays_timeout_after_verified_cleanup() {
        use sentinel_title_tick::vise_spawn::SpawnDeleteReceipt;

        for delete in [
            SpawnDeleteReceipt {
                status: WorldStatusV1::Ok,
                failure: None,
                may_have_started: true,
                retained: false,
            },
            SpawnDeleteReceipt {
                status: WorldStatusV1::NotFound,
                failure: Some(SpawnFailure::EntityMissing),
                may_have_started: false,
                retained: false,
            },
        ] {
            let fake = FakeFacadeOps::new();
            let owner = 23;
            let ticket = open_and_submit_spawn(&fake, owner, 1);
            {
                let mut core = fake.spawn.borrow_mut();
                core.receipt = Ok(SpawnReceipt {
                    status: WorldStatusV1::LimitExceeded,
                    failure: Some(SpawnFailure::DeadlineExpired),
                    delete: Some(delete),
                    ..ready_spawn_receipt(SpawnKind::Ped, [8.0, -20.0, 30.0], SPAWN_TEST_HANDLE)
                });
                core.release_status = WorldStatusV1::Ok;
            }

            let mut expected = spawn_words(ticket, owner);
            expected[1..6].copy_from_slice(&[4, 0xffff_ffff_ffff_fff6, 1, 1, SPAWN_TEST_MODEL]);
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));
            fake.spawn.borrow_mut().receipt = Err(WorldStatusV1::NotFound);
            assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));

            let core_ticket = SpawnTicket::from_raw(101);
            assert_eq!(
                fake.spawn.borrow().calls,
                [("poll", core_ticket), ("release", core_ticket)]
            );
        }
    }

    #[test]
    fn facade_live_spawn_cancel_preserves_failure_through_cleanup_and_release() {
        use sentinel_title_tick::vise_spawn::SpawnDeleteReceipt;

        let fake = FakeFacadeOps::new();
        let owner = 23;
        let ticket = open_and_submit_spawn(&fake, owner, 1);
        let core_ticket = SpawnTicket::from_raw(101);
        let draining = SpawnReceipt {
            status: WorldStatusV1::SpawnBudgetExceeded,
            failure: Some(SpawnFailure::HitBudgetExceeded { elapsed_us: 16_001 }),
            may_have_started: true,
            retained: true,
            ..spawn_receipt(SpawnKind::Ped)
        };
        fake.spawn.borrow_mut().receipt = Ok(draining);

        let mut expected = spawn_words(ticket, owner);
        expected[1..6].copy_from_slice(&[3, 0xffff_ffff_ffff_ffec, 3, 1, SPAWN_TEST_MODEL]);
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));
        let mut cancel = spawn_words(ticket, owner);
        assert_eq!(call_spawn_facade(&fake, 33, &mut cancel, &[]), -18);
        assert_eq!(cancel, spawn_words(ticket, owner));

        fake.spawn.borrow_mut().receipt = Ok(SpawnReceipt {
            entity: ready_spawn_receipt(SpawnKind::Ped, [8.0, -20.0, 30.0], SPAWN_TEST_HANDLE)
                .entity,
            delete: Some(SpawnDeleteReceipt {
                status: WorldStatusV1::NotReady,
                failure: None,
                may_have_started: true,
                retained: false,
            }),
            ..draining
        });
        assert_eq!(call_spawn_facade(&fake, 33, &mut cancel, &[]), -18);
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));

        fake.spawn.borrow_mut().delete_status = WorldStatusV1::Ok;
        assert_eq!(call_spawn_facade(&fake, 33, &mut cancel, &[]), -18);
        assert_eq!(cancel, spawn_words(ticket, owner));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Err(-18));

        {
            let mut core = fake.spawn.borrow_mut();
            core.release_status = WorldStatusV1::Ok;
            core.receipt = Err(WorldStatusV1::NotFound);
        }
        expected[3] = 1;
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));
        assert_eq!(call_spawn_facade(&fake, 33, &mut cancel, &[]), 0);
        assert_eq!(cancel, spawn_words(0, owner));
        assert_eq!(poll_spawn_facade(&fake, owner, ticket), Ok(expected));
        assert_eq!(
            fake.spawn.borrow().calls,
            [
                ("poll", core_ticket),
                ("cancel", core_ticket),
                ("cancel", core_ticket),
                ("delete", core_ticket),
                ("poll", core_ticket),
                ("cancel", core_ticket),
                ("delete", core_ticket),
                ("release", core_ticket),
                ("release", core_ticket),
                ("release", core_ticket),
            ]
        );
    }

    #[test]
    fn facade_live_spawn_cancel_retries_release_after_terminal_receipt() {
        let fake = FakeFacadeOps::new();
        let ticket = open_and_submit_spawn(&fake, 23, 1);
        fake.spawn.borrow_mut().receipt = Ok(SpawnReceipt {
            status: WorldStatusV1::BadState,
            failure: Some(SpawnFailure::Cancelled),
            ..spawn_receipt(SpawnKind::Ped)
        });
        let mut words = spawn_words(ticket, 23);
        assert_eq!(call_spawn_facade(&fake, 33, &mut words, &[]), -18);
        assert_eq!(words, spawn_words(ticket, 23));

        let mut core = fake.spawn.borrow_mut();
        core.receipt = Err(WorldStatusV1::NotFound);
        core.release_status = WorldStatusV1::Ok;
        drop(core);
        assert_eq!(call_spawn_facade(&fake, 33, &mut words, &[]), 0);
        assert_eq!(words, spawn_words(0, 23));
        let core_ticket = SpawnTicket::from_raw(101);
        assert_eq!(
            fake.spawn.borrow().calls,
            [
                ("cancel", core_ticket),
                ("release", core_ticket),
                ("release", core_ticket),
            ]
        );
    }

    #[test]
    fn facade_live_spawn_close_seals_even_before_open() {
        let fake = FakeFacadeOps::new();
        let mut words = spawn_words(0, 23);
        assert_eq!(call_spawn_facade(&fake, 35, &mut words, &[]), 0);
        assert_eq!(call_spawn_facade(&fake, 30, &mut words, &[]), -17);
        assert_eq!(words, spawn_words(0, 23));
    }

    #[test]
    fn facade_focus_tick_key_control_and_disable_dispatch() {
        let ok = NativeCallStatus::Ok as i32;
        let invalid = NativeCallStatus::InvalidArgument as i32;
        let unsupported = NativeCallStatus::Unsupported as i32;
        let fault = NativeCallStatus::Fault as i32;
        let mut fake = FakeFacadeOps::new();

        for state in [0u64, 1, 2] {
            fake.focus = state;
            let mut words = facade_test_words(&[]);
            assert_eq!(managed_facade_inner(&fake, 1, &mut words, &[]), ok);
            assert_eq!(words[0], state);
        }
        // An out-of-contract runtime focus state is a fault and
        // publishes nothing.
        fake.focus = 7;
        let mut words = facade_test_words(&[]);
        let before = words;
        assert_eq!(managed_facade_inner(&fake, 1, &mut words, &[]), fault);
        assert_eq!(words, before);

        let mut words = facade_test_words(&[]);
        assert_eq!(managed_facade_inner(&fake, 5, &mut words, &[]), ok);
        assert_eq!(words[0], 7);

        // Key: VK bounds are transport validation; outputs are
        // words[1] (down) and words[2] (tick), input word preserved.
        for vk in [0u64, 255, u64::MAX] {
            let mut words = facade_test_words(&[(0, vk)]);
            let before = words;
            assert_eq!(managed_facade_inner(&fake, 2, &mut words, &[]), invalid);
            assert_eq!(words, before);
        }
        let mut words = facade_test_words(&[(0, 0x41)]);
        assert_eq!(managed_facade_inner(&fake, 2, &mut words, &[]), ok);
        assert_eq!((words[0], words[1], words[2]), (0x41, 1, 7));

        // Control: raw value bits, disabled flag, tick. Group/id bounds
        // reject before the runtime; a missing mapping is Unsupported
        // with no published outputs.
        let mut words = facade_test_words(&[(0, 0), (1, 38), (15, 3)]);
        assert_eq!(managed_facade_inner(&fake, 3, &mut words, &[]), ok);
        assert_eq!(words[2], facade_f32_word(0.5));
        assert_eq!((words[3], words[4]), (1, 7));
        assert_eq!(*fake.control_calls.lock().unwrap(), vec![(3, 0, 38)]);
        for (group, id) in [(256u64, 38u64), (0, 1024)] {
            let mut words = facade_test_words(&[(0, group), (1, id)]);
            let before = words;
            assert_eq!(managed_facade_inner(&fake, 3, &mut words, &[]), invalid);
            assert_eq!(words, before);
        }
        fake.control = None;
        let mut words = facade_test_words(&[(0, 0), (1, 38)]);
        let before = words;
        assert_eq!(
            managed_facade_inner(&fake, 3, &mut words, &[]),
            unsupported
        );
        assert_eq!(words, before);
        fake.control = Some((0.5, true, 7));

        // Disable: strict 0/1 bool; runtime refusal is Unsupported.
        let mut words = facade_test_words(&[(0, 0), (1, 38), (2, 2)]);
        assert_eq!(managed_facade_inner(&fake, 4, &mut words, &[]), invalid);
        let mut words = facade_test_words(&[(0, 0), (1, 38), (2, 1), (15, 3)]);
        assert_eq!(managed_facade_inner(&fake, 4, &mut words, &[]), ok);
        assert_eq!(
            *fake.disable_calls.lock().unwrap(),
            vec![(3, 0, 38, true)]
        );
        fake.disable_result = false;
        let mut words = facade_test_words(&[(0, 0), (1, 38), (2, 0), (15, 3)]);
        assert_eq!(
            managed_facade_inner(&fake, 4, &mut words, &[]),
            unsupported
        );

        // A zero owner token on ops 3/4 is NotReady and never reaches
        // the runtime: disabled state is owner-scoped.
        let control_calls_before = fake.control_calls.lock().unwrap().len();
        let mut words = facade_test_words(&[(0, 0), (1, 38), (15, 0)]);
        assert_eq!(
            managed_facade_inner(&fake, 3, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        assert_eq!(
            fake.control_calls.lock().unwrap().len(),
            control_calls_before
        );
        let disable_calls_before = fake.disable_calls.lock().unwrap().len();
        let mut words = facade_test_words(&[(0, 0), (1, 38), (2, 1), (15, 0)]);
        assert_eq!(
            managed_facade_inner(&fake, 4, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        assert_eq!(
            fake.disable_calls.lock().unwrap().len(),
            disable_calls_before
        );

        // Unknown operations and wrong word counts reject.
        let mut words = facade_test_words(&[]);
        assert_eq!(managed_facade_inner(&fake, 99, &mut words, &[]), invalid);
        assert_eq!(
            managed_facade_inner(&fake, 1, &mut words[..15], &[]),
            invalid
        );
    }

    #[test]
    fn facade_enqueue_validates_per_kind_dimensions_and_font() {
        let ok = NativeCallStatus::Ok as i32;
        let invalid = NativeCallStatus::InvalidArgument as i32;
        let mut fake = FakeFacadeOps::new();

        // Text: font name and text split at the first newline.
        let mut inputs = vec![
            (0usize, 1u64),
            (1, facade_f32_word(10.0)),
            (2, facade_f32_word(20.0)),
            (9, 0xFFFF_0000),
            (10, facade_f32_word(12.0)),
            (15, 7),
        ];
        for index in 3..9 {
            inputs.push((index, 0));
        }
        let mut words = facade_test_words(&inputs);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, b"Arial\nHi"),
            ok
        );
        let recorded = fake.enqueued.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        let (owner, command) = &recorded[0];
        assert_eq!(*owner, 7);
        assert_eq!(command.kind, 1);
        assert_eq!(command.args[0], 10.0);
        assert_eq!(command.args[1], 20.0);
        assert_eq!(command.argb, 0xFFFF_0000);
        assert_eq!(command.font_size, 12.0);
        assert_eq!(command.font_name, "Arial");
        assert_eq!(command.text, "Hi");
        drop(recorded);

        // Text rejections: missing separator, empty font, non-finite
        // position, out-of-range font size, overlong font/text.
        let rejections: Vec<(&[u8], Vec<(usize, u64)>)> = vec![
            (b"ArialHi", vec![]),
            (b"\nHi", vec![]),
            (
                b"Arial\nHi",
                vec![(1, facade_f32_word(f32::NAN))],
            ),
            (
                b"Arial\nHi",
                vec![(10, facade_f32_word(0.0))],
            ),
            (
                b"Arial\nHi",
                vec![(10, facade_f32_word(513.0))],
            ),
            (
                // hasClip must be exactly 0.0 or 1.0 bits.
                b"Arial\nHi",
                vec![(7, facade_f32_word(0.5))],
            ),
            (
                // Active clip with a negative width rejects.
                b"Arial\nHi",
                vec![(7, facade_f32_word(1.0)), (5, facade_f32_word(-1.0))],
            ),
            (
                // Trailing text slot args[7] must be zero bits.
                b"Arial\nHi",
                vec![(8, facade_f32_word(1.0))],
            ),
        ];
        for (payload, mutations) in rejections {
            let mut inputs = inputs.clone();
            for mutation in &mutations {
                if let Some(slot) = inputs.iter_mut().find(|slot| slot.0 == mutation.0) {
                    slot.1 = mutation.1;
                } else {
                    inputs.push(*mutation);
                }
            }
            let mut words = facade_test_words(&inputs);
            let before = words;
            assert_eq!(
                managed_facade_inner(&fake, 10, &mut words, payload),
                invalid,
                "payload={payload:?} mutations={mutations:?}"
            );
            assert_eq!(words, before);
        }
        let long_font = format!("{}\nHi", "F".repeat(129));
        let mut words = facade_test_words(&inputs);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, long_font.as_bytes()),
            invalid
        );
        let long_text = format!("Arial\n{}", "T".repeat(4097));
        let mut words = facade_test_words(&inputs);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, long_text.as_bytes()),
            invalid
        );
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, b"Arial\xff\nHi"),
            invalid
        );

        // A clipped text command forwards its clip slots in args[2..7].
        let mut clipped = facade_test_words(&inputs);
        clipped[3] = facade_f32_word(1.0);
        clipped[4] = facade_f32_word(2.0);
        clipped[5] = facade_f32_word(9.0);
        clipped[6] = facade_f32_word(9.0);
        clipped[7] = facade_f32_word(1.0);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut clipped, b"Arial\nHi"),
            ok
        );
        let recorded = fake.enqueued.lock().unwrap();
        let (_, command) = recorded.last().expect("clipped text recorded");
        assert_eq!(command.args[2], 1.0);
        assert_eq!(command.args[3], 2.0);
        assert_eq!(command.args[4], 9.0);
        assert_eq!(command.args[5], 9.0);
        assert_eq!(command.args[6], 1.0);
        assert_eq!(command.args[7], 0.0);
        drop(recorded);

        // Rectangle: finite, non-negative dimensions; no payload, no
        // font-size word, zeroed trailing slots.
        let rect_inputs = [
            (0usize, 2u64),
            (1, facade_f32_word(5.0)),
            (2, facade_f32_word(6.0)),
            (3, facade_f32_word(70.0)),
            (4, facade_f32_word(80.0)),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 0),
            (9, 0xFF00_FF00),
            (10, 0),
            (15, 7),
        ];
        let mut words = facade_test_words(&rect_inputs);
        assert_eq!(managed_facade_inner(&fake, 10, &mut words, &[]), ok);
        let mut bad = words;
        bad[3] = facade_f32_word(-1.0);
        assert_eq!(managed_facade_inner(&fake, 10, &mut bad, &[]), invalid);
        let mut bad = words;
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut bad, b"unexpected"),
            invalid
        );
        let mut bad = words;
        bad[10] = facade_f32_word(12.0);
        assert_eq!(managed_facade_inner(&fake, 10, &mut bad, &[]), invalid);

        // Line thickness in (0, 64]; marker diameter in (0, 512].
        let mut line = facade_test_words(&[
            (0, 3),
            (1, facade_f32_word(0.0)),
            (2, facade_f32_word(1.0)),
            (3, facade_f32_word(2.0)),
            (4, facade_f32_word(3.0)),
            (5, facade_f32_word(1.0)),
            (6, 0),
            (7, 0),
            (8, 0),
            (9, 0xFFFF_FFFF),
            (10, 0),
        ]);
        assert_eq!(managed_facade_inner(&fake, 10, &mut line, &[]), ok);
        let mut bad = line;
        bad[5] = facade_f32_word(0.0);
        assert_eq!(managed_facade_inner(&fake, 10, &mut bad, &[]), invalid);
        let mut bad = line;
        bad[5] = facade_f32_word(65.0);
        assert_eq!(managed_facade_inner(&fake, 10, &mut bad, &[]), invalid);

        let mut marker = facade_test_words(&[
            (0, 4),
            (1, facade_f32_word(7.0)),
            (2, facade_f32_word(8.0)),
            (3, facade_f32_word(20.0)),
            (4, 0),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 0),
            (9, 0xFFFF_FFFF),
            (10, 0),
        ]);
        assert_eq!(managed_facade_inner(&fake, 10, &mut marker, &[]), ok);
        let mut bad = marker;
        bad[3] = facade_f32_word(513.0);
        assert_eq!(managed_facade_inner(&fake, 10, &mut bad, &[]), invalid);
        let mut bad = marker;
        bad[0] = 99;
        assert_eq!(managed_facade_inner(&fake, 10, &mut bad, &[]), invalid);

        // Runtime enqueue errors pass through as managed statuses;
        // unknown codes are contained as Fault.
        fake.enqueue_result = Err(NativeCallStatus::LimitExceeded as i32);
        let mut words = facade_test_words(&rect_inputs);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, &[]),
            NativeCallStatus::LimitExceeded as i32
        );
        fake.enqueue_result = Err(-999);
        let mut words = facade_test_words(&rect_inputs);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, &[]),
            NativeCallStatus::Fault as i32
        );
        fake.enqueue_result = Ok(());

        // Owner token: zero never reaches the runtime (NotReady), and a
        // runtime unknown/closed-owner refusal passes through directly.
        let enqueued_before = fake.enqueued.lock().unwrap().len();
        let mut words = facade_test_words(&rect_inputs);
        words[15] = 0;
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        assert_eq!(fake.enqueued.lock().unwrap().len(), enqueued_before);
        fake.enqueue_result = Err(NativeCallStatus::NotReady as i32);
        let mut words = facade_test_words(&rect_inputs);
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        fake.enqueue_result = Ok(());

        // Alpha guard: an otherwise-valid command with a non-opaque
        // colour word is Unsupported and never reaches the runtime.
        let enqueued_before = fake.enqueued.lock().unwrap().len();
        let mut words = facade_test_words(&rect_inputs);
        words[9] = 0x7F00_FF00;
        assert_eq!(
            managed_facade_inner(&fake, 10, &mut words, &[]),
            NativeCallStatus::Unsupported as i32
        );
        assert_eq!(fake.enqueued.lock().unwrap().len(), enqueued_before);
    }

    #[test]
    fn facade_projection_and_checkpoints_dispatch() {
        let ok = NativeCallStatus::Ok as i32;
        let invalid = NativeCallStatus::InvalidArgument as i32;
        let mut fake = FakeFacadeOps::new();

        // Projection: finite input required, outputs are bit patterns,
        // and no camera source is Unsupported, never fabricated.
        let mut words = facade_test_words(&[
            (0, facade_f32_word(1.0)),
            (1, facade_f32_word(2.0)),
            (2, facade_f32_word(3.0)),
        ]);
        assert_eq!(managed_facade_inner(&fake, 12, &mut words, &[]), ok);
        assert_eq!(words[3], facade_f32_word(3.0));
        assert_eq!(words[4], facade_f32_word(4.0));
        assert_eq!(
            *fake.projected.lock().unwrap(),
            vec![[1.0, 2.0, 3.0]]
        );
        let mut bad = facade_test_words(&[
            (0, facade_f32_word(f32::NAN)),
            (1, facade_f32_word(2.0)),
            (2, facade_f32_word(3.0)),
        ]);
        assert_eq!(managed_facade_inner(&fake, 12, &mut bad, &[]), invalid);
        fake.project_result = None;
        let mut words = facade_test_words(&[
            (0, facade_f32_word(1.0)),
            (1, facade_f32_word(2.0)),
            (2, facade_f32_word(3.0)),
        ]);
        let before = words;
        assert_eq!(
            managed_facade_inner(&fake, 12, &mut words, &[]),
            NativeCallStatus::Unsupported as i32
        );
        assert_eq!(words, before);
        fake.project_result = Some([f32::NAN, 4.0]);
        let mut words = facade_test_words(&[
            (0, facade_f32_word(1.0)),
            (1, facade_f32_word(2.0)),
            (2, facade_f32_word(3.0)),
        ]);
        assert_eq!(
            managed_facade_inner(&fake, 12, &mut words, &[]),
            NativeCallStatus::Fault as i32
        );
        fake.project_result = Some([3.0, 4.0]);

        // Checkpoint upsert: id, position, radius, ARGB reach the
        // runtime; direction is validated finite and non-zero.
        let checkpoint_words = |radius: f32, direction: [f32; 3]| {
            facade_test_words(&[
                (0, 42),
                (1, facade_f32_word(1.0)),
                (2, facade_f32_word(2.0)),
                (3, facade_f32_word(3.0)),
                (4, facade_f32_word(radius)),
                (5, 0xFF12_3456),
                (6, facade_f32_word(direction[0])),
                (7, facade_f32_word(direction[1])),
                (8, facade_f32_word(direction[2])),
                (15, 9),
            ])
        };
        let mut words = checkpoint_words(25.0, [0.0, 1.0, 0.0]);
        assert_eq!(managed_facade_inner(&fake, 20, &mut words, &[]), ok);
        assert_eq!(
            *fake.checkpoints.lock().unwrap(),
            vec![(9, 42, [1.0, 2.0, 3.0], 25.0, 0xFF12_3456)]
        );
        for words in [
            checkpoint_words(0.0, [0.0, 1.0, 0.0]),
            checkpoint_words(10001.0, [0.0, 1.0, 0.0]),
            checkpoint_words(25.0, [0.0, 0.0, 0.0]),
            checkpoint_words(25.0, [0.0, f32::NAN, 0.0]),
        ] {
            let mut words = words;
            let before = words;
            assert_eq!(managed_facade_inner(&fake, 20, &mut words, &[]), invalid);
            assert_eq!(words, before);
        }
        let mut words = checkpoint_words(25.0, [0.0, 1.0, 0.0]);
        assert_eq!(
            managed_facade_inner(&fake, 20, &mut words, b"name"),
            invalid
        );
        fake.checkpoint_upsert_result =
            Err(NativeCallStatus::LimitExceeded as i32);
        let mut words = checkpoint_words(25.0, [0.0, 1.0, 0.0]);
        assert_eq!(
            managed_facade_inner(&fake, 20, &mut words, &[]),
            NativeCallStatus::LimitExceeded as i32
        );
        fake.checkpoint_upsert_result = Ok(());

        // Delete passes owner and id through; runtime statuses pass
        // through. A zero owner token never reaches the runtime.
        let mut words = facade_test_words(&[(0, 42), (15, 9)]);
        assert_eq!(managed_facade_inner(&fake, 21, &mut words, &[]), ok);
        assert_eq!(*fake.deleted.lock().unwrap(), vec![(9, 42)]);
        fake.checkpoint_delete_result = Err(NativeCallStatus::NotFound as i32);
        let mut words = facade_test_words(&[(0, 42), (15, 9)]);
        assert_eq!(
            managed_facade_inner(&fake, 21, &mut words, &[]),
            NativeCallStatus::NotFound as i32
        );
        fake.checkpoint_delete_result = Ok(());
        let mut words = checkpoint_words(25.0, [0.0, 1.0, 0.0]);
        words[15] = 0;
        let checkpoints_before = fake.checkpoints.lock().unwrap().len();
        assert_eq!(
            managed_facade_inner(&fake, 20, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        assert_eq!(fake.checkpoints.lock().unwrap().len(), checkpoints_before);
        let mut words = facade_test_words(&[(0, 42), (15, 0)]);
        assert_eq!(
            managed_facade_inner(&fake, 21, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        // Alpha guard: an otherwise-valid upsert with a non-opaque
        // colour word is Unsupported and never reaches the runtime.
        let mut words = checkpoint_words(25.0, [0.0, 1.0, 0.0]);
        words[5] = 0x0012_3456;
        let checkpoints_before = fake.checkpoints.lock().unwrap().len();
        assert_eq!(
            managed_facade_inner(&fake, 20, &mut words, &[]),
            NativeCallStatus::Unsupported as i32
        );
        assert_eq!(fake.checkpoints.lock().unwrap().len(), checkpoints_before);

        // Open/close owner dispatch passes the token and runtime
        // statuses through; a payload on either operation rejects.
        let mut words = facade_test_words(&[(15, 9)]);
        assert_eq!(managed_facade_inner(&fake, 23, &mut words, &[]), ok);
        assert_eq!(*fake.opened.lock().unwrap(), vec![9]);
        assert_eq!(
            managed_facade_inner(&fake, 23, &mut words, b"unexpected"),
            invalid
        );
        fake.open_owner_result = Err(NativeCallStatus::LimitExceeded as i32);
        let mut words = facade_test_words(&[(15, 9)]);
        assert_eq!(
            managed_facade_inner(&fake, 23, &mut words, &[]),
            NativeCallStatus::LimitExceeded as i32
        );
        fake.open_owner_result = Ok(());
        let mut words = facade_test_words(&[(15, 9)]);
        assert_eq!(managed_facade_inner(&fake, 22, &mut words, &[]), ok);
        assert_eq!(*fake.closed.lock().unwrap(), vec![9]);
        // Close is infallible and idempotent at transport level.
        let mut words = facade_test_words(&[(15, 9)]);
        assert_eq!(managed_facade_inner(&fake, 22, &mut words, &[]), ok);
        assert_eq!(*fake.closed.lock().unwrap(), vec![9, 9]);
    }

    #[test]
    fn facade_resolution_and_callback_boundary() {
        let ok = NativeCallStatus::Ok as i32;
        let fault = NativeCallStatus::Fault as i32;
        let mut fake = FakeFacadeOps::new();

        let mut words = facade_test_words(&[]);
        assert_eq!(managed_facade_inner(&fake, 11, &mut words, &[]), ok);
        assert_eq!((words[0], words[1]), (1920, 1080));
        fake.resolution = None;
        let mut words = facade_test_words(&[]);
        let before = words;
        assert_eq!(
            managed_facade_inner(&fake, 11, &mut words, &[]),
            NativeCallStatus::NotReady as i32
        );
        assert_eq!(words, before);

        // Callback boundary: null words, wrong word count, and a null
        // payload with a nonzero length reject before any dispatch.
        let mut words = facade_test_words(&[]);
        assert_eq!(
            unsafe {
                managed_facade_call_with(
                    &fake,
                    std::ptr::null_mut(),
                    1,
                    std::ptr::null_mut(),
                    FACADE_WORD_COUNT_V1,
                    std::ptr::null(),
                    0,
                )
            },
            NativeCallStatus::InvalidArgument as i32
        );
        assert_eq!(
            unsafe {
                managed_facade_call_with(
                    &fake,
                    std::ptr::null_mut(),
                    1,
                    words.as_mut_ptr(),
                    15,
                    std::ptr::null(),
                    0,
                )
            },
            NativeCallStatus::InvalidArgument as i32
        );
        assert_eq!(
            unsafe {
                managed_facade_call_with(
                    &fake,
                    std::ptr::null_mut(),
                    1,
                    words.as_mut_ptr(),
                    FACADE_WORD_COUNT_V1,
                    std::ptr::null(),
                    1,
                )
            },
            NativeCallStatus::InvalidArgument as i32
        );

        // A panicking runtime operation is Fault and publishes nothing.
        fake.panic_focus = true;
        let mut words = facade_test_words(&[]);
        let before = words;
        assert_eq!(
            unsafe {
                managed_facade_call_with(
                    &fake,
                    std::ptr::null_mut(),
                    1,
                    words.as_mut_ptr(),
                    FACADE_WORD_COUNT_V1,
                    std::ptr::null(),
                    0,
                )
            },
            fault
        );
        assert_eq!(words, before);
        fake.panic_focus = false;

        // A successful callback publishes outputs through the caller
        // buffer.
        let mut words = facade_test_words(&[]);
        assert_eq!(
            unsafe {
                managed_facade_call_with(
                    &fake,
                    std::ptr::null_mut(),
                    1,
                    words.as_mut_ptr(),
                    FACADE_WORD_COUNT_V1,
                    std::ptr::null(),
                    0,
                )
            },
            ok
        );
        assert_eq!(words[0], 2);
    }

    struct FakeClock {
        now: Mutex<Instant>,
    }

    impl FakeClock {
        fn new(start: Instant) -> Self {
            Self {
                now: Mutex::new(start),
            }
        }

        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }

        fn set(&self, now: Instant) {
            *self.now.lock().unwrap() = now;
        }
    }

    fn recording_advance(recorded: Arc<Mutex<Vec<TickV1>>>) -> ManagedAdvanceFn {
        Arc::new(move |tick| {
            let mut ticks = recorded.lock().unwrap();
            ticks.push(tick);
            (STATUS_OK, StepResultV1::new(0, ticks.len() as u64))
        })
    }

    fn blocking_first_advance(
        recorded: Arc<Mutex<Vec<TickV1>>>,
        entered: std::sync::mpsc::Sender<()>,
        release: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
        step_status: i32,
    ) -> ManagedAdvanceFn {
        let first = Arc::new(AtomicBool::new(true));
        Arc::new(move |tick| {
            if first.swap(false, Ordering::SeqCst) {
                let _ = entered.send(());
                let _ = release.lock().unwrap().recv();
            }
            let mut ticks = recorded.lock().unwrap();
            ticks.push(tick);
            (
                STATUS_OK,
                StepResultV1::new(step_status, ticks.len() as u64),
            )
        })
    }

    fn recorded_ticks(recorded: &Arc<Mutex<Vec<TickV1>>>) -> Vec<TickV1> {
        recorded.lock().unwrap().clone()
    }

    fn test_core(owner_id: u64, advance: ManagedAdvanceFn) -> Arc<ManagedTickCore> {
        Arc::new(ManagedTickCore::new("test-gen", owner_id, advance))
    }

    #[test]
    fn controls_profile_allows_only_one_optional_peer() {
        assert!(controls_profile([CONTROLS_ENTRY]));
        assert!(controls_profile([CONTROLS_ENTRY, RELOAD_PEER]));
        assert!(controls_profile([RELOAD_PEER, CONTROLS_ENTRY]));
        assert!(!controls_profile([RELOAD_PEER]));
        assert!(!controls_profile([CONTROLS_ENTRY, CONTROLS_ENTRY]));
        assert!(!controls_profile([CONTROLS_ENTRY, RELOAD_FIBER]));
        assert!(!controls_profile([RELOAD_PEER, CONTROLS_ENTRY, RELOAD_PEER]));
    }

    #[test]
    fn reload_profile_requires_exact_pair() {
        assert!(reload_pair([RELOAD_PEER, RELOAD_FIBER]));
        assert!(!reload_pair([RELOAD_PEER, RELOAD_PEER]));
        assert!(!reload_pair([RELOAD_FIBER, RELOAD_PEER, "Other"]));
    }

    #[test]
    fn reload_retains_cleanup_and_rejects_reused_tokens() {
        let slot = AtomicU64::new(7);
        assert!(
            replace_token(
                &slot,
                &[7],
                |_| STATUS_RETAINED_CLOSED,
                || panic!("loaded before drain")
            )
            .is_err()
        );
        assert_eq!(slot.load(Ordering::SeqCst), 7);
        assert!(
            replace_token(
                &slot,
                &[7],
                |_| STATUS_UNLOADED,
                || Err(sentinel_plugin_dotnet_host::LoadError {
                    status: STATUS_RETAINED_CLOSED,
                    cleanup_token: Some(8)
                })
            )
            .is_err()
        );
        assert_eq!(slot.load(Ordering::SeqCst), 8);
        assert!(replace_token(&slot, &[7, 8], |_| STATUS_UNLOADED, || Ok(7)).is_err());
        assert_eq!(slot.load(Ordering::SeqCst), 7);
        assert_eq!(
            replace_token(&slot, &[7, 8], |_| STATUS_UNLOADED, || Ok(9)),
            Ok(9)
        );
        assert_eq!(slot.load(Ordering::SeqCst), 9);
    }

    #[test]
    fn managed_frame_ticks_gate_requires_exact_one() {
        assert!(!managed_frame_ticks_enabled_from(None));
        assert!(managed_frame_ticks_enabled_from(Some("1")));
        for value in ["0", "true", "", "10", " 1", "1 "] {
            assert!(
                !managed_frame_ticks_enabled_from(Some(value)),
                "value {value:?} must not enable the lane"
            );
        }
    }

    #[test]
    fn lane_publishes_only_real_post_present_events() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let core = test_core(9, recording_advance(Arc::clone(&recorded)));
        let start = Instant::now();

        assert_eq!(
            core.publish(9, &event(9, 1, EventSource::Production, false), start),
            ManagedTickPublishOutcome::NotTick
        );
        assert_eq!(
            core.publish(9, &event(9, 1, EventSource::Synthetic, true), start),
            ManagedTickPublishOutcome::NotTick
        );
        let mut synthetic_phase = event(9, 1, EventSource::Production, true);
        synthetic_phase.phase = EventPhase::SyntheticTick;
        assert_eq!(
            core.publish(9, &synthetic_phase, start),
            ManagedTickPublishOutcome::NotTick
        );
        assert_eq!(
            core.publish(8, &event(9, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::AccessDenied
        );
        assert_eq!(
            core.publish(8, &event(8, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::AccessDenied
        );
        assert_eq!(
            core.snapshot(),
            ManagedTickStats {
                delivered: 0,
                dropped: 0,
                max_delta_s: 0.0,
                mean_delta_s: 0.0,
            }
        );

        assert_eq!(
            core.publish(9, &event(9, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());
        assert_eq!(recorded_ticks(&recorded), vec![TickV1::new(1, 0.0, 0)]);
    }

    #[test]
    fn lane_coalesces_to_latest_pending_with_gap_accumulated_delta() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let core = test_core(
            17,
            blocking_first_advance(
                Arc::clone(&recorded),
                entered_tx,
                Arc::new(Mutex::new(release_rx)),
                0,
            ),
        );
        let start = Instant::now();
        let clock = FakeClock::new(start);

        assert_eq!(
            core.publish(
                17,
                &event(17, 1, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        let worker_core = Arc::clone(&core);
        let worker = std::thread::spawn(move || worker_core.run_one_pending());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // First Advance is inflight (no lock held across it, so these
        // publications proceed). Frames 2 and 3 are coalesced away.
        for (frame, millis) in [(2, 16), (3, 32), (4, 48)] {
            clock.set(start + Duration::from_millis(millis));
            assert_eq!(
                core.publish(
                    17,
                    &event(17, frame, EventSource::Production, true),
                    clock.now()
                ),
                ManagedTickPublishOutcome::Accepted
            );
        }
        assert_eq!(core.snapshot().dropped, 2);

        release_tx.send(()).unwrap();
        assert!(worker.join().unwrap());
        assert!(core.run_one_pending());
        assert!(!core.run_one_pending());

        assert_eq!(
            recorded_ticks(&recorded),
            vec![TickV1::new(1, 0.0, 0), TickV1::new(4, 0.048, 0)]
        );
        assert_eq!(
            core.snapshot(),
            ManagedTickStats {
                delivered: 2,
                dropped: 2,
                max_delta_s: 0.048,
                mean_delta_s: 0.048,
            }
        );
    }

    #[test]
    fn lane_posts_2_through_1000_while_held_deliver_delta_of_one_second_no_burst() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let core = test_core(
            21,
            blocking_first_advance(
                Arc::clone(&recorded),
                entered_tx,
                Arc::new(Mutex::new(release_rx)),
                0,
            ),
        );
        let start = Instant::now();
        let clock = FakeClock::new(start);

        assert_eq!(
            core.publish(
                21,
                &event(21, 1, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        let worker_core = Arc::clone(&core);
        let worker = std::thread::spawn(move || worker_core.run_one_pending());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        for frame in 2..=1000u64 {
            clock.set(start + Duration::from_millis(frame));
            assert_eq!(
                core.publish(
                    21,
                    &event(21, frame, EventSource::Production, true),
                    clock.now()
                ),
                ManagedTickPublishOutcome::Accepted
            );
        }

        release_tx.send(()).unwrap();
        assert!(worker.join().unwrap());
        assert!(core.run_one_pending());
        assert!(!core.run_one_pending());

        assert_eq!(
            recorded_ticks(&recorded),
            vec![TickV1::new(1, 0.0, 0), TickV1::new(1000, 1.0, 0)]
        );
        assert_eq!(
            core.snapshot(),
            ManagedTickStats {
                delivered: 2,
                dropped: 998,
                max_delta_s: 1.0,
                mean_delta_s: 1.0,
            }
        );
    }

    #[test]
    fn lane_clamps_zero_and_backward_frames_without_moving_high_water_clock() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let core = test_core(23, recording_advance(Arc::clone(&recorded)));
        let start = Instant::now();
        let clock = FakeClock::new(start + Duration::from_millis(100));

        assert_eq!(
            core.publish(
                23,
                &event(23, 10, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());

        clock.set(start + Duration::from_millis(116));
        assert_eq!(
            core.publish(
                23,
                &event(23, 10, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Dropped
        );
        clock.set(start + Duration::from_millis(132));
        assert_eq!(
            core.publish(
                23,
                &event(23, 9, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Dropped
        );

        // Backward clock: delta clamps to zero and the high-water
        // delivered clock stays at 100ms.
        clock.set(start + Duration::from_millis(50));
        assert_eq!(
            core.publish(
                23,
                &event(23, 11, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());

        clock.set(start + Duration::from_millis(116));
        assert_eq!(
            core.publish(
                23,
                &event(23, 12, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());
        assert!(!core.run_one_pending());

        assert_eq!(
            recorded_ticks(&recorded),
            vec![
                TickV1::new(10, 0.0, 0),
                TickV1::new(11, 0.0, 0),
                TickV1::new(12, 0.016, 0),
            ]
        );
        assert_eq!(
            core.snapshot(),
            ManagedTickStats {
                delivered: 3,
                dropped: 2,
                max_delta_s: 0.016,
                mean_delta_s: 0.008,
            }
        );
    }

    #[test]
    fn lane_long_frame_delta_and_stats() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let core = test_core(29, recording_advance(Arc::clone(&recorded)));
        let start = Instant::now();
        let clock = FakeClock::new(start);

        assert_eq!(
            core.publish(
                29,
                &event(29, 1, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());
        clock.set(start + Duration::from_millis(2500));
        assert_eq!(
            core.publish(
                29,
                &event(29, 2, EventSource::Production, true),
                clock.now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());

        assert_eq!(
            recorded_ticks(&recorded),
            vec![TickV1::new(1, 0.0, 0), TickV1::new(2, 2.5, 0)]
        );
        assert_eq!(
            core.snapshot(),
            ManagedTickStats {
                delivered: 2,
                dropped: 0,
                max_delta_s: 2.5,
                mean_delta_s: 2.5,
            }
        );
    }

    #[test]
    fn lane_close_discards_pending_and_seals_admission() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let core = test_core(37, recording_advance(Arc::clone(&recorded)));
        let start = Instant::now();

        assert_eq!(
            core.publish(37, &event(37, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        core.begin_close();
        assert_eq!(core.snapshot().dropped, 1);
        assert!(!core.run_one_pending());
        assert!(recorded_ticks(&recorded).is_empty());
        assert!(core.wait_idle(Duration::ZERO));

        let outcome = core.publish(
            37,
            &event(37, 2, EventSource::Production, true),
            start + Duration::from_millis(16),
        );
        assert_eq!(outcome, ManagedTickPublishOutcome::Closing);
        assert_eq!(outcome.status(), Status::Quiescing);
        assert_eq!(core.snapshot().dropped, 2);
    }

    #[test]
    fn lane_close_waits_for_inflight_and_pending_never_starts() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let core = test_core(
            43,
            blocking_first_advance(
                Arc::clone(&recorded),
                entered_tx,
                Arc::new(Mutex::new(release_rx)),
                0,
            ),
        );
        let start = Instant::now();

        assert_eq!(
            core.publish(43, &event(43, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        let worker_core = Arc::clone(&core);
        let worker = std::thread::spawn(move || worker_core.run_one_pending());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        assert_eq!(
            core.publish(
                43,
                &event(43, 2, EventSource::Production, true),
                start + Duration::from_millis(16)
            ),
            ManagedTickPublishOutcome::Accepted
        );

        let (closed_tx, closed_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let closer_core = Arc::clone(&core);
        let closer = std::thread::spawn(move || {
            closer_core.begin_close();
            let _ = closed_tx.send(());
            let idle = closer_core.wait_idle(Duration::from_secs(5));
            let _ = result_tx.send(idle);
        });
        closed_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Bounded wait expires while Advance is held: the caller must
        // not unload (retain instead). Pending frame 2 was discarded
        // by close under the start lock.
        assert!(!core.wait_idle(Duration::from_millis(50)));
        assert_eq!(core.snapshot().dropped, 1);

        release_tx.send(()).unwrap();
        assert!(result_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(worker.join().unwrap());
        closer.join().unwrap();

        assert!(!core.run_one_pending());
        assert_eq!(recorded_ticks(&recorded), vec![TickV1::new(1, 0.0, 0)]);
        assert_eq!(core.snapshot().delivered, 1);
    }

    #[test]
    fn lane_fault_is_isolated_per_generation() {
        let faulting: ManagedAdvanceFn = Arc::new(|_| panic!("synthetic advance panic"));
        let core_a = test_core(31, faulting);
        let start = Instant::now();

        assert_eq!(
            core_a.publish(31, &event(31, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        // Ordinary panic is caught by the lane core and finalizes only
        // this generation as closed/faulted.
        assert!(core_a.run_one_pending());
        assert!(!core_a.run_one_pending());
        assert_eq!(
            core_a.publish(
                31,
                &event(31, 2, EventSource::Production, true),
                start + Duration::from_millis(16)
            ),
            ManagedTickPublishOutcome::Closing
        );
        assert_eq!(
            core_a.snapshot(),
            ManagedTickStats {
                delivered: 1,
                dropped: 1,
                max_delta_s: 0.0,
                mean_delta_s: 0.0,
            }
        );

        let recorded_b = Arc::new(Mutex::new(Vec::new()));
        let core_b = test_core(32, recording_advance(Arc::clone(&recorded_b)));
        assert_eq!(
            core_b.publish(32, &event(32, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core_b.run_one_pending());
        assert_eq!(recorded_ticks(&recorded_b), vec![TickV1::new(1, 0.0, 0)]);
    }

    #[test]
    fn lane_completed_status_finishes_generation_and_clears_pending() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let core = test_core(
            47,
            blocking_first_advance(
                Arc::clone(&recorded),
                entered_tx,
                Arc::new(Mutex::new(release_rx)),
                7,
            ),
        );
        let start = Instant::now();

        assert_eq!(
            core.publish(47, &event(47, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        let worker_core = Arc::clone(&core);
        let worker = std::thread::spawn(move || worker_core.run_one_pending());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            core.publish(
                47,
                &event(47, 2, EventSource::Production, true),
                start + Duration::from_millis(16)
            ),
            ManagedTickPublishOutcome::Accepted
        );

        release_tx.send(()).unwrap();
        assert!(worker.join().unwrap());
        assert!(!core.run_one_pending());
        assert_eq!(recorded_ticks(&recorded), vec![TickV1::new(1, 0.0, 0)]);
        assert_eq!(core.snapshot().delivered, 1);
        assert_eq!(core.snapshot().dropped, 1);

        assert_eq!(
            core.publish(
                47,
                &event(47, 3, EventSource::Production, true),
                start + Duration::from_millis(32)
            ),
            ManagedTickPublishOutcome::Dropped
        );
        assert_eq!(core.snapshot().dropped, 2);
    }

    #[test]
    fn lane_try_lock_contention_drops_without_blocking() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let core = test_core(53, recording_advance(Arc::clone(&recorded)));
        let start = Instant::now();

        let held = core.lock_state();
        assert_eq!(
            core.publish(53, &event(53, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Dropped
        );
        assert_eq!(core.dropped.load(Ordering::SeqCst), 1);
        drop(held);

        assert_eq!(
            core.publish(53, &event(53, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        assert!(core.run_one_pending());
        assert_eq!(recorded_ticks(&recorded), vec![TickV1::new(1, 0.0, 0)]);
    }

    #[test]
    fn lane_periodic_stats_interval_and_exact_log_lines() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let core = test_core(41, recording_advance(Arc::clone(&recorded)));
        let start = Instant::now();
        let clock = FakeClock::new(start);

        for frame in 1..=120u64 {
            clock.set(start + Duration::from_millis(frame * 16));
            assert_eq!(
                core.publish(
                    41,
                    &event(41, frame, EventSource::Production, true),
                    clock.now()
                ),
                ManagedTickPublishOutcome::Accepted
            );
            assert!(core.run_one_pending());
            if frame == 119 {
                assert_eq!(core.lock_state().delivered_since_log, 119);
            }
        }

        assert_eq!(core.lock_state().delivered_since_log, 0);
        let stats = core.snapshot();
        assert_eq!(stats.delivered, 120);
        assert_eq!(stats.dropped, 0);
        assert_eq!(stats.max_delta_s, 0.016);
        assert_eq!(
            core.stats_log_line(),
            "managed tick stats: test-gen delivered=120 dropped=0 max_delta_s=0.016000 mean_delta_s=0.016000"
        );
        assert_eq!(
            core.shutdown_log_line(),
            "managed tick shutdown: test-gen delivered=120 dropped=0 max_delta_s=0.016000 mean_delta_s=0.016000"
        );
        assert_eq!(
            recorded_ticks(&recorded).last(),
            Some(&TickV1::new(120, 0.016, 0))
        );

        core.log_shutdown_stats_once();
        assert!(core.lock_state().shutdown_stats_logged);
        core.log_shutdown_stats_once();
    }

    #[test]
    fn dedicated_lane_thread_serializes_advances_and_delivers_latest() {
        let mut lane = ManagedTickLane::spawn().unwrap();
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let overlap = Arc::new(AtomicBool::new(false));
        let make_advance = |recorded: Arc<Mutex<Vec<TickV1>>>| -> ManagedAdvanceFn {
            let active = Arc::clone(&active);
            let overlap = Arc::clone(&overlap);
            Arc::new(move |tick| {
                if active.fetch_add(1, Ordering::SeqCst) != 0 {
                    overlap.store(true, Ordering::SeqCst);
                }
                recorded.lock().unwrap().push(tick);
                active.fetch_sub(1, Ordering::SeqCst);
                (STATUS_OK, StepResultV1::new(0, 1))
            })
        };

        let recorded_a = Arc::new(Mutex::new(Vec::new()));
        let recorded_b = Arc::new(Mutex::new(Vec::new()));
        let core_a = Arc::new(ManagedTickCore::new("test-gen-a", 61, {
            let advance = make_advance(Arc::clone(&recorded_a));
            let caller = std::thread::current().id();
            Arc::new(move |tick| {
                assert_ne!(std::thread::current().id(), caller);
                advance(tick)
            })
        }));
        let core_b = Arc::new(ManagedTickCore::new(
            "test-gen-b",
            62,
            make_advance(Arc::clone(&recorded_b)),
        ));
        lane.register(Arc::clone(&core_a));
        lane.register(Arc::clone(&core_b));

        let start = Instant::now();
        let clock = FakeClock::new(start);
        for (core, owner, frame) in [
            (&core_a, 61, 1),
            (&core_b, 62, 1),
            (&core_a, 61, 2),
            (&core_a, 61, 3),
        ] {
            clock.set(start + Duration::from_millis(frame * 16));
            assert_eq!(
                core.publish(
                    owner,
                    &event(owner, frame, EventSource::Production, true),
                    clock.now()
                ),
                ManagedTickPublishOutcome::Accepted
            );
            lane.wake();
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let a = recorded_ticks(&recorded_a);
            let b = recorded_ticks(&recorded_b);
            let a_done = a.last().is_some_and(|tick| tick.index == 3);
            let b_done = b.len() == 1 && b[0].index == 1;
            if a_done && b_done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "lane did not deliver latest ticks: a={a:?} b={b:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let a = recorded_ticks(&recorded_a);
        assert_eq!(a.last().map(|tick| tick.index), Some(3));
        assert!(
            a.windows(2).all(|pair| pair[0].index < pair[1].index),
            "delivered frames must strictly increase: {a:?}"
        );
        assert_eq!(recorded_ticks(&recorded_b), vec![TickV1::new(1, 0.0, 0)]);
        assert!(!overlap.load(Ordering::SeqCst));

        core_a.begin_close();
        core_b.begin_close();
        assert!(core_a.wait_idle(Duration::from_secs(2)));
        assert!(core_b.wait_idle(Duration::from_secs(2)));
        lane.unregister(&core_a);
        lane.unregister(&core_b);
        lane.stop();
        assert!(!overlap.load(Ordering::SeqCst));
    }

    #[test]
    fn lane_take_pending_refuses_second_start_while_inflight() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let core = test_core(
            67,
            blocking_first_advance(
                Arc::clone(&recorded),
                entered_tx,
                Arc::new(Mutex::new(release_rx)),
                0,
            ),
        );
        let start = Instant::now();

        assert_eq!(
            core.publish(67, &event(67, 1, EventSource::Production, true), start),
            ManagedTickPublishOutcome::Accepted
        );
        let worker_core = Arc::clone(&core);
        let worker = std::thread::spawn(move || worker_core.run_one_pending());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        assert_eq!(
            core.publish(
                67,
                &event(67, 2, EventSource::Production, true),
                start + Duration::from_millis(16)
            ),
            ManagedTickPublishOutcome::Accepted
        );
        // Direct concurrent start attempts refuse while inflight and
        // leave the pending tick intact.
        assert!(!core.run_one_pending());
        assert_eq!(core.snapshot().delivered, 1);
        assert_eq!(core.snapshot().dropped, 0);

        release_tx.send(()).unwrap();
        assert!(worker.join().unwrap());
        assert!(core.run_one_pending());
        assert_eq!(
            recorded_ticks(&recorded),
            vec![TickV1::new(1, 0.0, 0), TickV1::new(2, 0.016, 0)]
        );
    }

    #[test]
    fn dedicated_lane_grants_rotate_between_generations() {
        let mut lane = ManagedTickLane::spawn().unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let first = Arc::new(AtomicBool::new(true));

        let order_a = Arc::clone(&order);
        let first_a = Arc::clone(&first);
        let advance_a: ManagedAdvanceFn = Arc::new(move |tick| {
            if first_a.swap(false, Ordering::SeqCst) {
                let _ = entered_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
            }
            order_a.lock().unwrap().push(format!("A{}", tick.index));
            (STATUS_OK, StepResultV1::new(0, 1))
        });
        let order_b = Arc::clone(&order);
        let advance_b: ManagedAdvanceFn = Arc::new(move |tick| {
            order_b.lock().unwrap().push(format!("B{}", tick.index));
            (STATUS_OK, StepResultV1::new(0, 1))
        });

        let core_a = Arc::new(ManagedTickCore::new("rot-a", 71, advance_a));
        let core_b = Arc::new(ManagedTickCore::new("rot-b", 72, advance_b));
        lane.register(Arc::clone(&core_a));
        lane.register(Arc::clone(&core_b));

        let start = Instant::now();
        let clock = FakeClock::new(start);
        for (core, owner, frame) in [(&core_a, 71, 1)] {
            assert_eq!(
                core.publish(
                    owner,
                    &event(owner, frame, EventSource::Production, true),
                    clock.now()
                ),
                ManagedTickPublishOutcome::Accepted
            );
            lane.wake();
        }
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Both A (again) and B have pending work while A1 is held.
        // The cursor sits after A, so B must be granted before A2.
        for (core, owner, frame, millis) in [(&core_a, 71, 2, 16), (&core_b, 72, 1, 32)] {
            clock.set(start + Duration::from_millis(millis));
            assert_eq!(
                core.publish(
                    owner,
                    &event(owner, frame, EventSource::Production, true),
                    clock.now()
                ),
                ManagedTickPublishOutcome::Accepted
            );
            lane.wake();
        }

        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let seen = order.lock().unwrap().clone();
            if seen == ["A1", "B1", "A2"] {
                break;
            }
            assert!(Instant::now() < deadline, "grants did not rotate: {seen:?}");
            std::thread::sleep(Duration::from_millis(2));
        }

        core_a.begin_close();
        core_b.begin_close();
        assert!(core_a.wait_idle(Duration::from_secs(2)));
        assert!(core_b.wait_idle(Duration::from_secs(2)));
        lane.stop();
    }

    #[test]
    fn lane_join_deadline_retains_active_thread_until_return() {
        let mut lane = ManagedTickLane::spawn().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let core = test_core(
            99,
            blocking_first_advance(recorded, entered_tx, Arc::new(Mutex::new(release_rx)), 0),
        );
        lane.register(Arc::clone(&core));
        assert_eq!(
            core.publish(
                99,
                &event(99, 1, EventSource::Production, true),
                Instant::now()
            ),
            ManagedTickPublishOutcome::Accepted
        );
        lane.wake();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        core.begin_close();
        assert!(!lane.stop_until(Instant::now()));
        assert!(lane.handle.is_some());
        release_tx.send(()).unwrap();
        assert!(lane.stop_until(Instant::now() + Duration::from_secs(2)));
        assert!(lane.handle.is_none());
    }
}
