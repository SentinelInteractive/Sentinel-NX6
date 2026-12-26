//! App-owned, read-only 0x8B observation on title-main only.

use anyhow::{Context, Result, ensure};
use sentinel_title_tick::native_observer::LiveCallMode;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod script_probe;

fn parse_live_mode(value: Option<OsString>) -> Result<LiveCallMode> {
    match value.as_deref() {
        None => Ok(LiveCallMode::HostInitiated),
        Some(v) if v == OsStr::new("host_initiated") => Ok(LiveCallMode::HostInitiated),
        Some(v) if v == OsStr::new("dispatched") => Ok(LiveCallMode::Dispatched),
        _ => anyhow::bail!("SENTINEL_T3_LIVE_MODE must be host_initiated or dispatched"),
    }
}

pub(crate) struct Options {
    pub log_path: PathBuf,
    /// `SENTINEL_T3_LIVE_GETTER=1`: default-off one-shot native getter call.
    pub live_getter: bool,
    pub context_probe: Option<PathBuf>,
}

pub(crate) fn validate_probe_env(observer_enabled: bool, cli_budget: bool) -> Result<()> {
    let probe = std::env::var_os("SENTINEL_CONTEXT_PROBE");
    let path = std::env::var_os("SENTINEL_CONTEXT_PROBE_PATH");
    if probe.is_none() && path.is_none() { return Ok(()); }
    let names: Vec<OsString> = std::env::vars_os()
        .filter(|(name, value)| !guard_default(name, value))
        .map(|(name, _)| name).collect();
    validate_context_probe(
        probe.as_deref(),
        path.as_deref(),
        observer_enabled,
        cli_budget,
        &names,
    )?;
    Ok(())
}

/// Case-insensitive refusal list for an isolated context-probe run: enabling
/// any world/spawn/VISE/plugin/native-call/managed/T2/T3 or budget switch
/// alongside the probe would let another diagnostic own the title, the
/// owned-hit dispatch, or the probe's memory budget.
fn probe_conflicting_env(name: &OsStr) -> bool {
    let upper = name.to_string_lossy().to_ascii_uppercase();
    if upper == "SENTINEL_CONTEXT_PROBE" || upper == "SENTINEL_CONTEXT_PROBE_PATH" {
        return false;
    }
    upper.starts_with("SENTINEL_WORLD_")
        || upper.starts_with("SENTINEL_SPAWN")
        || upper.starts_with("SENTINEL_VISE_")
        || upper.starts_with("VISE_")
        || upper.starts_with("SENTINEL_PLUGIN_")
        || upper.starts_with("SENTINEL_NATIVE_CALL")
        || upper.starts_with("SENTINEL_MANAGED_")
        || upper.starts_with("SENTINEL_TITLE_TICK_T2")
        || upper.starts_with("SENTINEL_T2_")
        || upper.starts_with("SENTINEL_TITLE_TICK_T3")
        || upper.starts_with("SENTINEL_T3_")
        || upper.contains("SPAWN") && upper.starts_with("SENTINEL_")
        || upper.contains("BUDGET") && (upper.starts_with("SENTINEL_") || upper.starts_with("PERCYSTAR_"))
}

fn guard_default(name: &OsStr, value: &OsStr) -> bool {
    matches!((name.to_string_lossy().to_ascii_uppercase().as_str(), value.to_str()),
        ("PERCYSTAR_TEX_BUDGET_MB", Some("2500")) | ("PERCYSTAR_GEO_BUDGET_MB", Some("1200")))
}

#[test]
fn guard_preserves_only_stock_budgets() {
    for (name, value) in [("PERCYSTAR_TEX_BUDGET_MB", "2500"), ("PERCYSTAR_GEO_BUDGET_MB", "1200")] {
        assert!(guard_default(OsStr::new(name), OsStr::new(value)));
        assert!(!guard_default(OsStr::new(name), OsStr::new("100")));
    }
}

fn parse_context_probe(probe: Option<OsString>, path: Option<OsString>) -> Result<Option<PathBuf>> {
    match probe.as_deref() {
        None => {
            ensure!(
                path.is_none(),
                "SENTINEL_CONTEXT_PROBE_PATH requires SENTINEL_CONTEXT_PROBE=1"
            );
            Ok(None)
        }
        Some(value) if value == OsStr::new("1") => {
            let path =
                PathBuf::from(path.context("SENTINEL_CONTEXT_PROBE_PATH is required")?);
            ensure!(
                path.is_absolute() && path.file_name().is_some(),
                "SENTINEL_CONTEXT_PROBE_PATH must be an absolute file path"
            );
            sentinel_core::ensure_outside_repo(&path)
                .context("context probe output must be outside every Sentinel source tree")?;
            ensure!(!path.exists(), "context probe output must be fresh");
            Ok(Some(path))
        }
        Some(_) => anyhow::bail!("SENTINEL_CONTEXT_PROBE must be exactly \"1\" when present"),
    }
}

fn validate_context_probe(
    probe: Option<&OsStr>,
    path: Option<&OsStr>,
    observer_enabled: bool,
    cli_budget: bool,
    env_names: &[OsString],
) -> Result<Option<PathBuf>> {
    match probe {
        None => {
            ensure!(
                path.is_none(),
                "SENTINEL_CONTEXT_PROBE_PATH requires SENTINEL_CONTEXT_PROBE=1"
            );
            Ok(None)
        }
        Some(value) if value == OsStr::new("1") => {
            ensure!(
                observer_enabled,
                "SENTINEL_CONTEXT_PROBE=1 requires SENTINEL_OBSERVE_0X8B=1 and --execute"
            );
            ensure!(
                !cli_budget,
                "SENTINEL_CONTEXT_PROBE refuses stream/card budget overrides"
            );
            for name in env_names {
                ensure!(
                    !probe_conflicting_env(name),
                    "SENTINEL_CONTEXT_PROBE refuses {}",
                    name.to_string_lossy()
                );
            }
            parse_context_probe(
                Some(OsStr::new("1").to_owned()),
                path.map(|value| value.to_owned()),
            )
        }
        Some(_) => anyhow::bail!("SENTINEL_CONTEXT_PROBE must be exactly \"1\" when present"),
    }
}

impl Options {
    pub fn from_env() -> Result<Option<Self>> {
        // Validate an explicit mode even when the observer is disabled, so a
        // misspelled dispatch requirement can never silently select defaults.
        parse_live_mode(std::env::var_os("SENTINEL_T3_LIVE_MODE"))?;
        let mut options = Self::parse(
            std::env::var_os("SENTINEL_OBSERVE_0X8B"),
            std::env::var_os("SENTINEL_OBSERVE_0X8B_PATH"),
            std::env::var_os("SENTINEL_T3_LIVE_GETTER"),
            std::env::var_os("SENTINEL_T3_DRY_RUN"),
        )?;
        let context_probe = parse_context_probe(
            std::env::var_os("SENTINEL_CONTEXT_PROBE"),
            std::env::var_os("SENTINEL_CONTEXT_PROBE_PATH"),
        )?;
        if let Some(options) = options.as_mut() {
            options.context_probe = context_probe;
        } else {
            ensure!(
                context_probe.is_none(),
                "SENTINEL_CONTEXT_PROBE=1 requires SENTINEL_OBSERVE_0X8B=1"
            );
        }
        if options.is_some() {
            ensure!(
                cfg!(all(windows, target_arch = "x86_64")),
                "0x8B observer requires Windows x86_64"
            );
            ensure!(
                !cfg!(feature = "diagnostics"),
                "0x8B observer refuses diagnostics builds: TLS watch also owns DR0"
            );
        }
        Ok(options)
    }

    fn parse(
        flag: Option<OsString>,
        path: Option<OsString>,
        live_getter: Option<OsString>,
        dry_run: Option<OsString>,
    ) -> Result<Option<Self>> {
        if flag.as_deref() != Some(OsStr::new("1")) {
            return Ok(None);
        }
        let live_getter = match live_getter.as_deref() {
            None => false,
            Some(value) if value == OsStr::new("1") => true,
            Some(_) => anyhow::bail!("SENTINEL_T3_LIVE_GETTER must be exactly \"1\" when present"),
        };
        ensure!(
            !(live_getter && dry_run.as_deref() == Some(OsStr::new("1"))),
            "SENTINEL_T3_LIVE_GETTER cannot be combined with SENTINEL_T3_DRY_RUN=1"
        );
        let log_path = PathBuf::from(path.unwrap_or_else(|| r"D:\GTA6\8b-observe.ndjson".into()));
        ensure!(
            log_path.is_absolute() && log_path.file_name().is_some(),
            "0x8B observer log must be an absolute file path"
        );
        sentinel_core::ensure_outside_repo(&log_path)
            .context("0x8B observer output must be outside every Sentinel source tree")?;
        Ok(Some(Self {
            log_path,
            live_getter,
            context_probe: None,
        }))
    }

    fn open_log(&self) -> Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&self.log_path)
            .with_context(|| {
                format!(
                    "creating fresh 0x8B observer log {}",
                    self.log_path.display()
                )
            })
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(crate) fn validate_modes(observer: bool, t2: bool) -> Result<()> {
    ensure!(
        !(observer && t2),
        "0x8B observer and resident T2 cannot share thread-suspension ownership; select one mode"
    );
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn validate_mapped_only(
    original_sha256: [u8; 32],
    preferred_base: u64,
    loaded_base: usize,
    image_size: usize,
    saved_tls_index: Option<u32>,
) -> Result<()> {
    use sentinel_title_tick::native_observer::DiagnosticConfig;

    validate_unarmed_observer(DiagnosticConfig {
        original_sha256,
        preferred_base,
        loaded_base,
        image_size,
        saved_tls_index,
    })?;
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn validate_unarmed_observer(
    config: sentinel_title_tick::native_observer::DiagnosticConfig,
) -> std::result::Result<(), sentinel_title_tick::native_observer::ObserverError> {
    let observer = sentinel_title_tick::native_observer::DiagnosticObserver::new(config)?;
    // Construction validates the mapping and saved index; arming is separate.
    debug_assert!(!observer.is_armed());
    drop(observer);
    Ok(())
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn validate_mapped_only(
    _: [u8; 32],
    _: u64,
    _: usize,
    _: usize,
    _: Option<u32>,
) -> Result<()> {
    anyhow::bail!("0x8B observer requires Windows x86_64")
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use platform::run;

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(crate) fn run(
    _: Options,
    _: [u8; 32],
    _: std::sync::Arc<sentinel_loader::LoadedImage>,
    _: Vec<(String, sentinel_loader::LoadedImage)>,
    _: Option<u32>,
    _: fn(),
    _: Option<crate::run::GetterPoller>,
    _: Option<std::sync::Arc<sentinel_plugin_host::world::WorldService>>,
    _: Option<std::sync::Arc<sentinel_plugin_host::spawn::SpawnService>>,
) -> Result<u32> {
    anyhow::bail!("0x8B observer requires Windows x86_64")
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
use platform::{write_capture, write_failure, write_live_call, write_live_status, write_summary};

#[cfg(all(windows, target_arch = "x86_64"))]
mod platform {
    use super::*;
    use sentinel_title_tick::native_observer::{
        Capture, DiagnosticConfig, DiagnosticCounts, DiagnosticObserver, DiagnosticOptIn,
        MAX_CAPTURES, NATIVE_CALL_RVA_0X8B,
    };
    use std::fs::File;
    use std::io::{self, Write};
    use std::os::windows::io::AsRawHandle;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, ResumeThread, SuspendThread, TerminateProcess,
    };

    fn handler_name(ranges: &[(u64, u64, &'static str)], pc: u64) -> &'static str {
        let mut found = ranges.iter().filter(|&&(start, end, _)| start <= pc && pc < end);
        match (found.next(), found.next()) {
            (Some(&(_, _, name)), None) => name,
            _ => "unknown",
        }
    }

    fn handler_ranges(image: &sentinel_loader::LoadedImage) -> Vec<(u64, u64, &'static str)> {
        use sentinel_title_tick::vise_native::{Native, verify_mapped_entry};
        let base = image.base();
        let size = image.info().size_of_image as usize;
        let mut ranges = Vec::new();
        for native in Native::ALL {
            if !verify_mapped_entry(base, size, native.info()) {
                continue;
            }
            let start = base as u64 + u64::from(native.rva());
            let mut module = 0;
            // SAFETY: the live title owns the mapped code and unwind table throughout observation.
            let entry = unsafe {
                windows_sys::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry(
                    start, &mut module, std::ptr::null_mut(),
                )
            };
            if entry.is_null() || module != base as u64 {
                continue;
            }
            // SAFETY: the returned entry is in the still-loaded title's function table.
            let function = unsafe { &*entry };
            if function.BeginAddress == native.rva() && function.EndAddress > native.rva()
                && function.EndAddress as usize <= size
            {
                ranges.push((start, module + u64::from(function.EndAddress), native.name()));
            }
        }
        ranges
    }

    #[test]
    fn handler_identity_requires_exact_nonoverlapping_bounds() {
        let ranges = [(100, 110, "player"), (110, 125, "entity")];
        assert_eq!(handler_name(&ranges, 100), "player");
        assert_eq!(handler_name(&ranges, 109), "player");
        assert_eq!(handler_name(&ranges, 110), "entity");
        assert_eq!(handler_name(&ranges, 125), "unknown");
        assert_eq!(handler_name(&[(10, 30, "a"), (20, 40, "b")], 25), "unknown");
    }

    #[derive(Default)]
    pub(super) struct Rendezvous {
        pub(super) start_ready: AtomicBool,
        pub(super) start_release: AtomicBool,
        pub(super) completion_ready: AtomicBool,
        pub(super) completion_release: AtomicBool,
    }

    impl Rendezvous {
        pub(super) fn start(&self) -> Result<()> {
            self.start_ready.store(true, Ordering::Release);
            while !self.start_release.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
            Ok(())
        }

        pub(super) fn complete(&self) {
            self.completion_ready.store(true, Ordering::Release);
            while !self.completion_release.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
        }
    }

    // Once a title thread exists, unwinding without completing the protocol
    // must not release it or leave a detached observer behind.
    struct FailStopOnDrop(bool);
    impl Drop for FailStopOnDrop {
        fn drop(&mut self) {
            if self.0 {
                fail_stop();
            }
        }
    }

    fn fail_stop() -> ! {
        unsafe { TerminateProcess(GetCurrentProcess(), 0x8B01) };
        std::process::abort()
    }

    fn fatal(log: &mut File, phase: &str, message: &str, retained: bool) -> ! {
        let _ = write_failure(log, phase, message, retained);
        let _ = log.flush();
        let _ = log.sync_data();
        eprintln!("observe-0x8b incomplete phase={phase} retained={retained} error={message}");
        fail_stop()
    }

    fn suspend_parked(log: &mut File, thread: HANDLE, phase: &str, retained: bool) {
        // The hook has acknowledged a park outside title/VEH code and performs
        // only atomic loads until the controller explicitly releases it.
        let prior = unsafe { SuspendThread(thread) };
        if prior != 0 {
            fatal(
                log,
                phase,
                "could not acquire exclusive suspension of the cooperative park",
                retained,
            );
        }
    }

    fn resume_parked(log: &mut File, thread: HANDLE, phase: &str, retained: bool) {
        if unsafe { ResumeThread(thread) } != 1 {
            fatal(
                log,
                phase,
                "unexpected resume count; cooperative thread remains unreleased",
                retained,
            );
        }
    }

    fn wait_for_park<T>(
        ready: &AtomicBool,
        thread: &JoinHandle<T>,
        timeout: Duration,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while !ready.load(Ordering::Acquire) {
            ensure!(
                !thread.is_finished(),
                "thread exited without its cooperative rendezvous"
            );
            ensure!(
                Instant::now() < deadline,
                "cooperative rendezvous deadline exceeded"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    pub(crate) fn run(
        options: Options,
        original_sha256: [u8; 32],
        image: Arc<sentinel_loader::LoadedImage>,
        dlls: Vec<(String, sentinel_loader::LoadedImage)>,
        saved_tls_index: Option<u32>,
        on_start: fn(),
        mut getter_diagnostic: Option<crate::run::GetterPoller>,
        world_service: Option<Arc<sentinel_plugin_host::world::WorldService>>,
        spawn_service: Option<Arc<sentinel_plugin_host::spawn::SpawnService>>,
    ) -> Result<u32> {
        let mut log = options.open_log()?;
        let config = DiagnosticConfig {
            original_sha256,
            preferred_base: image.info().image_base,
            loaded_base: image.base(),
            image_size: image.info().size_of_image as usize,
            saved_tls_index,
        };
        let observer = match DiagnosticObserver::new(config) {
            Ok(observer) => observer,
            Err(error) => {
                write_failure(&mut log, "validation", &error.to_string(), false)?;
                log.sync_data()?;
                anyhow::bail!("0x8B observer validation refused: {error}");
            }
        };
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        if let Some(path) = options.context_probe.as_deref() {
            sentinel_title_tick::native_observer::context_probe::configure(&config, path)
                .context("configuring context probe output")?;
        }
        #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
        anyhow::ensure!(options.context_probe.is_none(), "context probe requires Windows x86_64 MSVC");
        let mode = parse_live_mode(std::env::var_os("SENTINEL_T3_LIVE_MODE"))?;
        let live_getter = if options.live_getter {
            if let Err(error) =
                sentinel_title_tick::native_observer::enable_live_getter_mode(&config, mode)
            {
                write_failure(&mut log, "live_getter_config", &error.to_string(), false)?;
                log.sync_data()?;
                anyhow::bail!("one-shot live getter enable refused: {error}");
            }
            true
        } else {
            false
        };
        #[cfg(target_env = "msvc")]
        let probe = std::env::var("SENTINEL_RPH6_SCRIPT_PROBE").as_deref() == Ok("1");
        #[cfg(target_env = "msvc")]
        let script_ped = std::env::var("SENTINEL_RPH6_SCRIPT_PED").as_deref() == Ok("1");
        #[cfg(target_env = "msvc")]
        if probe || script_ped {
            ensure!(!(probe && script_ped) && std::env::var("SENTINEL_TRAINER_CONSOLE").as_deref() == Ok("1"),
                "Script observation and the live trainer require separate runs");
            ensure!(!live_getter && options.context_probe.is_none() && spawn_service.is_some()
                && std::env::var("SENTINEL_TRAINER_PED_ONLY").as_deref() == Ok("1"), "Script probe requires the isolated ped trainer");
            // SAFETY: no title thread has been started, and the observer validated the mapped build.
            unsafe { super::script_probe::install(observer.gate(), script_ped) }?;
        }
        write_header_mode(&mut log, &config, live_getter, mode)?;
        log.flush()?;
        let rendezvous = Arc::new(Rendezvous::default());
        let before = rendezvous.clone();
        let after = rendezvous.clone();
        // Keep our mapping owner alive through teardown and the thread join.
        let spawn = unsafe {
            image.clone().spawn_main_with_lifecycle(
                dlls,
                on_start,
                move || before.start(),
                move || after.complete(),
            )
        };
        let main = match spawn {
            Ok(main) => main,
            Err(error) => {
                write_failure(&mut log, "spawn", &format!("{error:#}"), false)?;
                log.sync_data()?;
                return Err(error);
            }
        };
        let mut fail_guard = FailStopOnDrop(true);
        if let Err(error) = wait_for_park(&rendezvous.start_ready, &main, Duration::from_secs(30)) {
            fatal(&mut log, "start_rendezvous", &error.to_string(), false);
        }
        let handle = main.as_raw_handle();
        suspend_parked(&mut log, handle, "start_suspend", false);
        let mut armed =
            match unsafe { observer.arm_retained(DiagnosticOptIn::ExplicitReadOnly0x8B, handle) } {
                Ok(armed) => armed,
                Err(error) => fatal(&mut log, "arm", &error.to_string(), true),
            };
        let root = armed.observer();
        if let Err(error) = writeln!(log,
            "{{\"kind\":\"armed\",\"timestamp_unix_ms\":{},\"tid\":{},\"thread_birth\":{},\"coverage\":\"title_main_only\"}}",
            unix_ms(), armed.slot_record().thread_id, armed.slot_record().birth)
            .and_then(|()| log.flush())
        {
            fatal(&mut log, "armed_export", &error.to_string(), true);
        }
        eprintln!(
            "observe-0x8b armed tid={} coverage=title_main_only capacity=64",
            armed.slot_record().thread_id
        );
        crate::hooks::TICK_THREADS.observe(armed.slot_record().thread_id);
        resume_parked(&mut log, handle, "start_resume", true);
        let getter_started = Instant::now();
        rendezvous.start_release.store(true, Ordering::Release);

        let mut exported = 0;
        let mut live_written = false;
        let mut last_live_status = Instant::now();
        let mut last_world_status = Instant::now();
        let native_stacks = std::env::var("SENTINEL_RPH6_NATIVE_STACKS").as_deref() == Ok("1")
            && std::env::var("SENTINEL_RPH6_DIAGNOSTIC").as_deref() == Ok("1");
        let mut stack_start = None;
        let mut handlers = None;
        let mut next_walk = Instant::now();
        let mut walks = 0usize;
        let mut samples = 0usize;
        let mut spawn_evidence = spawn_service
            .as_ref()
            .map(|_| crate::world_source::SpawnEvidence::default());
        // No timeout is converted into a successful close. The external guard
        // remains responsible for a title that never returns or exits nonlocally.
        while !rendezvous.completion_ready.load(Ordering::Acquire) {
            #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
            if sentinel_title_tick::native_observer::context_probe::poll().is_err() {
                fatal(&mut log, "context_probe_write", "context probe output failed", true);
            }
            if let Some(service) = world_service.as_ref() {
                if last_world_status.elapsed() >= Duration::from_millis(if spawn_service.is_some() { 250 } else { 5000 })
                    && sentinel_title_tick::vise_native::enabled()
                    && let Some(source) = sentinel_title_tick::world_source::installed_source()
                {
                    let (hits, attempts, state, retry_qpc) = source.vise_progress();
                    #[cfg(target_env = "msvc")]
                    if (probe || script_ped) && super::script_probe::export(&mut log, script_ped).is_err() {
                        fatal(&mut log, "script_probe", "script observation export failed", true);
                    }
                    if let Err(error) = write_observer_progress(
                        &mut log,
                        root.diagnostic_counts(),
                        hits,
                        state,
                        armed.title_cpu_100ns(&main),
                        crate::hooks::ingame_tick_returns(),
                        crate::hooks::TICK_THREADS.snapshot(),
                        root.is_armed(),
                    )
                    .and_then(|()| log.flush())
                    {
                        fatal(&mut log, "observer_progress_export", &error.to_string(), true);
                    }
                    if state != 3 {
                        if let Err(error) = writeln!(log,
                            "{{\"kind\":\"vise_progress\",\"hits\":{hits},\"attempts\":{attempts},\"state\":{state},\"retry_qpc\":{retry_qpc}}}")
                            .and_then(|()| log.flush())
                        {
                            fatal(&mut log, "world_progress_export", &error.to_string(), true);
                        }
                    }
                    last_world_status = Instant::now();
                }
                if let Err(error) = crate::world_source::ingest_available(service, spawn_service.as_deref(), &mut log) {
                    fatal(&mut log, "world_snapshot_export", &error.to_string(), true);
                }
            }
            if let (Some(evidence), Some(service)) = (&mut spawn_evidence, &spawn_service)
            {
                let before = root.diagnostic_counts().owned_hits;
                service.pump_mailbox();
                let after = root.diagnostic_counts().owned_hits;
                if let Err(error) = evidence.export(service, &mut log, (before, after, unix_ms())) {
                    fatal(&mut log, "native_spawn_export", &error.to_string(), true);
                }
            }
            if native_stacks && samples < 2000 && Instant::now() >= next_walk
                && root.diagnostic_counts().owned_hits >= 130
                && stack_start.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(100)
            {
                let return_pc = image.base() as u64 + NATIVE_CALL_RVA_0X8B
                    + sentinel_title_tick::native_observer::SITE_BYTES_0X8B.len() as u64;
                let ranges = handlers.get_or_insert_with(|| {
                    let ranges = handler_ranges(&image);
                    for &(_, _, name) in &ranges {
                        eprintln!("native-range verified={name}");
                    }
                    ranges
                });
                let (count, matches) = sentinel_loader::sample_callers(return_pc);
                samples += 1;
                walks += count;
                for (tid, depth, pc) in matches {
                    let handler = handler_name(ranges, pc);
                    eprintln!("native-caller ms={} sample={samples} tid={tid} depth={depth} handler={handler}", unix_ms());
                }
                if samples == 1 || samples % 50 == 0 {
                    eprintln!("native-walk ms={} samples={samples} contexts={walks}", unix_ms());
                }
                next_walk = Instant::now() + Duration::from_millis(32 + (samples % 11) as u64);
            }
            if let Some(getter) = getter_diagnostic.as_mut() {
                getter.poll_blocked(getter_started.elapsed());
            }
            if main.is_finished() {
                fatal(
                    &mut log,
                    "completion_rendezvous",
                    "title thread exited without completion park",
                    true,
                );
            }
            if let Err(error) = export_available(&mut log, root, image.base(), &mut exported) {
                fatal(&mut log, "capture_export", &error.to_string(), true);
            }
            if let Err(error) = export_live_decisive(&mut log, image.base(), &mut live_written) {
                fatal(&mut log, "live_getter_export", &error.to_string(), true);
            }
            if live_getter
                && last_live_status.elapsed() >= Duration::from_secs(2)
                && let Err(error) = write_live_status(
                    &mut log,
                    image.base(),
                    &sentinel_title_tick::native_observer::live_getter_snapshot(),
                )
                .and_then(|()| log.flush())
            {
                fatal(&mut log, "live_status_export", &error.to_string(), true);
            }
            if live_getter && last_live_status.elapsed() >= Duration::from_secs(2) {
                last_live_status = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        if sentinel_title_tick::native_observer::context_probe::poll().is_err() {
            fatal(&mut log, "context_probe_write", "context probe output failed", true);
        }
        if let Some(getter) = getter_diagnostic.as_mut() {
            getter.poll_blocked(getter_started.elapsed());
        }
        suspend_parked(&mut log, handle, "completion_suspend", true);
        if let Err(error) = unsafe { armed.disarm(handle) } {
            fatal(&mut log, "disarm", &error.to_string(), true);
        }
        if let Some(service) = world_service.as_ref() {
            if let Err(error) = crate::world_source::ingest_available(service, spawn_service.as_deref(), &mut log) {
                fatal(&mut log, "world_snapshot_final_export", &error.to_string(), false);
            }
        }
        if let (Some(evidence), Some(service)) = (&mut spawn_evidence, &spawn_service)
            && let Err(error) = evidence.export(service, &mut log, (root.diagnostic_counts().owned_hits, root.diagnostic_counts().owned_hits, unix_ms()))
        {
            fatal(&mut log, "native_spawn_final_export", &error.to_string(), false);
        }
        if let Err(error) = export_available(&mut log, root, image.base(), &mut exported)
            .and_then(|()| export_live_final(&mut log, image.base(), &mut live_written))
            .and_then(|()| {
                if live_getter {
                    write_live_status(
                        &mut log,
                        image.base(),
                        &sentinel_title_tick::native_observer::live_getter_snapshot(),
                    )
                } else {
                    Ok(())
                }
            })
            .and_then(|()| write_summary(&mut log, root.diagnostic_counts(), true))
            .and_then(|()| log.flush())
            .and_then(|()| log.sync_data())
        {
            fatal(&mut log, "completion_export", &error.to_string(), false);
        }
        resume_parked(&mut log, handle, "completion_resume", false);
        rendezvous.completion_release.store(true, Ordering::Release);
        // Debug state is restored before thread exit can run TLS detach callbacks.
        let result = main
            .join()
            .map_err(|_| anyhow::anyhow!("observed title main thread panicked"));
        fail_guard.0 = false;
        match result {
            Ok(Ok(code)) => {
                writeln!(
                    log,
                    "{{\"kind\":\"title_return\",\"timestamp_unix_ms\":{},\"code\":{code},\"source_disarmed\":true,\"qualified\":false}}",
                    unix_ms()
                )?;
                log.sync_data()?;
                if let Err(error) = validate_observation_result(code, exported) {
                    write_failure(&mut log, "observation_result", &error.to_string(), false)?;
                    log.sync_data()?;
                    return Err(error);
                }
                Ok(code)
            }
            Ok(Err(error)) | Err(error) => {
                write_failure(&mut log, "title_result", &format!("{error:#}"), false)?;
                log.sync_data()?;
                Err(error)
            }
        }
    }

    pub(super) fn validate_observation_result(code: u32, exported: usize) -> Result<()> {
        ensure!(code == 0, "observed title returned nonzero code {code}");
        ensure!(
            exported > 0,
            "0x8B observation incomplete: no captures on title-main; no other title thread was armed"
        );
        Ok(())
    }

    /// Periodic dispatch-table record: which `r15` callees the 0x8B site
    /// actually called, so an abruptly ended process still states whether the
    /// exact target was ever dispatched.
    pub(super) fn write_live_status(
        out: &mut impl Write,
        base: usize,
        s: &sentinel_title_tick::native_observer::LiveGetterSnapshot,
    ) -> io::Result<()> {
        use std::fmt::Write as _;

        let mut observed = String::from("[");
        let mut first = true;
        for (target, count) in s.observed {
            if target == 0 {
                continue;
            }
            if !first {
                observed.push(',');
            }
            first = false;
            let rva = target.wrapping_sub(base as u64);
            let _ = write!(
                observed,
                "{{\"target\":\"0x{target:x}\",\"rva\":\"0x{rva:x}\",\"count\":{count}}}"
            );
        }
        observed.push(']');
        let mode = s.mode.as_str();
        let context_refused = s.context_refused;
        writeln!(
            out,
            "{{\"kind\":\"live_status\",\"mode\":\"{mode}\",\"context_refused\":{context_refused},\"timestamp_unix_ms\":{},\"loaded_base\":\"0x{base:x}\",\"target\":\"0x{:x}\",\"permit\":\"{}\",\"owned_hits\":{},\"target_hits\":{},\"wrong_target\":{},\"unique_overflow\":{},\"observed\":{observed},\"qualified\":false}}",
            unix_ms(),
            s.target,
            s.permit.as_str(),
            s.owned_hits,
            s.hits.saturating_sub(s.wrong_target),
            s.wrong_target,
            s.unique_overflow
        )
    }

    /// Writes the live-getter record as soon as its outcome is decisive.
    /// Never fabricates an attempt: an unconsumed permit is left for
    /// `export_live_final`, which records the exact reason.
    fn export_live_decisive(log: &mut File, base: usize, written: &mut bool) -> io::Result<()> {
        if *written {
            return Ok(());
        }
        let snapshot = sentinel_title_tick::native_observer::live_getter_snapshot();
        if !snapshot.enabled || !snapshot.permit.is_real_return() && !live_faulted(&snapshot) {
            return Ok(());
        }
        write_live_call(log, base, &snapshot)?;
        log.flush()?;
        *written = true;
        Ok(())
    }

    /// Final live-getter record after disarm: writes the exact reason even
    /// when the target was never hit.
    fn export_live_final(log: &mut File, base: usize, written: &mut bool) -> io::Result<()> {
        if *written {
            return Ok(());
        }
        let snapshot = sentinel_title_tick::native_observer::live_getter_snapshot();
        if !snapshot.enabled {
            return Ok(());
        }
        write_live_call(log, base, &snapshot)?;
        log.flush()?;
        *written = true;
        Ok(())
    }

    fn live_faulted(snapshot: &sentinel_title_tick::native_observer::LiveGetterSnapshot) -> bool {
        snapshot.permit == sentinel_title_tick::native_observer::LivePermit::FaultedOrUnknown
    }

    fn export_available(
        log: &mut File,
        observer: &DiagnosticObserver,
        base: usize,
        exported: &mut usize,
    ) -> io::Result<()> {
        let start = *exported;
        while *exported < MAX_CAPTURES {
            let Some(capture) = observer.get_capture(*exported) else {
                break;
            };
            write_capture(log, *exported + 1, base, &capture)?;
            *exported += 1;
        }
        if *exported != start {
            log.flush()?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn write_header(
        out: &mut impl Write,
        config: &DiagnosticConfig,
        live_getter: bool,
    ) -> io::Result<()> {
        write_header_mode(out, config, live_getter, LiveCallMode::HostInitiated)
    }

    fn write_header_mode(
        out: &mut impl Write,
        config: &DiagnosticConfig,
        live_getter: bool,
        mode: LiveCallMode,
    ) -> io::Result<()> {
        let hash = config
            .original_sha256
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let index = config
            .saved_tls_index
            .expect("mapped gate validated TLS index");
        let provenance = if index == 0 {
            "saved_os_assigned_zero"
        } else {
            "saved_os_assigned"
        };
        let mode = mode.as_str();
        writeln!(
            out,
            "{{\"kind\":\"header\",\"mode\":\"{mode}\",\"schema\":\"native-observer-0x8b/2\",\"timestamp_unix_ms\":{},\"original_sha256\":\"{hash}\",\"preferred_base\":\"0x{:x}\",\"loaded_base\":\"0x{:x}\",\"image_size\":{},\"site_rva\":\"0x{:x}\",\"saved_tls_index\":{index},\"saved_tls_index_provenance\":\"{provenance}\",\"capacity_captures\":{MAX_CAPTURES},\"coverage\":\"title_main_only\",\"read_only\":true,\"live_getter\":{live_getter},\"qualified\":false}}",
            unix_ms(),
            config.preferred_base,
            config.loaded_base,
            config.image_size,
            NATIVE_CALL_RVA_0X8B
        )
    }

    /// One NDJSON record for the one-shot live getter call. It states the
    /// exact reason when nothing was attempted; it never invents a return.
    pub(super) fn write_live_call(
        out: &mut impl Write,
        base: usize,
        s: &sentinel_title_tick::native_observer::LiveGetterSnapshot,
    ) -> io::Result<()> {
        use sentinel_title_tick::native_observer::LivePermit;

        let reason = match s.permit {
            LivePermit::FinishedClean => "returned",
            LivePermit::FaultedOrUnknown => "faulted_or_unknown",
            LivePermit::Committed => "in_progress",
            LivePermit::Unused if s.context_refused > 0 => "context_refused",
            LivePermit::Unused
                if s.hits == 0
                    || (s.mode == LiveCallMode::Dispatched && s.hits == s.wrong_target) =>
            {
                "target_not_hit"
            }
            LivePermit::Unused => "permit_unconsumed",
        };
        let mode = s.mode.as_str();
        let context_refused = s.context_refused;
        writeln!(
            out,
            "{{\"kind\":\"live_getter\",\"mode\":\"{mode}\",\"context_refused\":{context_refused},\"timestamp_unix_ms\":{},\"loaded_base\":\"0x{base:x}\",\"target\":\"0x{:x}\",\"global\":\"0x{:x}\",\"site\":\"0x{:x}\",\"permit\":\"{}\",\"status\":\"{reason}\",\"real_return\":{},\"hits\":{},\"wrong_target\":{},\"owned_hits\":{},\"unique_overflow\":{},\"tid\":{},\"script_context\":\"0x{:x}\",\"observed_rcx\":\"0x{:x}\",\"host_ctx_args\":\"0x{:x}\",\"host_ctx_ret\":\"0x{:x}\",\"host_ctx_arg_count\":{},\"host_ctx_ret_count\":{},\"ret\":\"0x{:x}\",\"ret_written\":{},\"global_before\":\"0x{:x}\",\"global_after\":\"0x{:x}\",\"sign_extended\":\"0x{:x}\",\"matches_sign_extended\":{},\"retained\":{},\"qualified\":false}}",
            unix_ms(),
            s.target,
            s.global,
            s.site,
            s.permit.as_str(),
            s.permit.is_real_return(),
            s.hits,
            s.wrong_target,
            s.owned_hits,
            s.unique_overflow,
            s.tid,
            s.script_context,
            s.rcx,
            s.args,
            s.ret_ptr,
            s.arg_count,
            s.ret_count,
            s.ret,
            s.ret_written,
            s.global_before,
            s.global_after,
            s.sign_extended,
            s.matches_expected,
            s.permit == LivePermit::FaultedOrUnknown
        )
    }

    pub(super) fn write_capture(
        out: &mut impl Write,
        sequence: usize,
        base: usize,
        c: &Capture,
    ) -> io::Result<()> {
        if !(1..=MAX_CAPTURES).contains(&sequence) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "capture sequence outside 1..=64",
            ));
        }
        writeln!(
            out,
            "{{\"kind\":\"capture\",\"seq\":{sequence},\"timestamp_unix_ms\":{},\"loaded_base\":\"0x{base:x}\",\"site_rva\":\"0x{NATIVE_CALL_RVA_0X8B:x}\",\"register_rcx\":\"0x{:x}\",\"register_rdx\":\"0x{:x}\",\"register_r15\":\"0x{:x}\",\"tid\":{},\"thread_birth\":{},\"saved_tls_index\":{},\"tls_array\":\"0x{:x}\",\"tls_slot\":\"0x{:x}\",\"tls_block\":\"0x{:x}\",\"tls_plus_1470\":\"0x{:x}\",\"tls_plus_1478\":\"0x{:x}\"}}",
            c.timestamp_unix_ms,
            c.rcx,
            c.rdx,
            c.r15,
            c.tid,
            c.birth,
            c.tls_index,
            c.tls.array,
            c.tls.slot,
            c.tls.block,
            c.tls.plus_1470,
            c.tls.plus_1478
        )
    }

    // World sampling can finish while the observer continues past its capture limit.
    pub(super) fn write_observer_progress(
        out: &mut impl Write,
        c: DiagnosticCounts,
        world_hits: u64,
        world_state: u8,
        title_cpu_100ns: Option<u64>,
        ingame_tick_returns: u64,
        (tick_tid, tick_other_returns): (u32, u64),
        observer_armed: bool,
    ) -> io::Result<()> {
        let cpu = title_cpu_100ns.map_or_else(|| "null".to_owned(), |ticks| ticks.to_string());
        writeln!(
            out,
            "{{\"kind\":\"observer_progress\",\"timestamp_unix_ms\":{},\"title_cpu_100ns\":{cpu},\"world_hits\":{world_hits},\"world_state\":{world_state},\"owned_hits\":{},\"tls_valid_hits\":{},\"published\":{},\"ring_full\":{},\"dropped\":{},\"foreign_rip\":{},\"foreign_dr0\":{},\"mixed_dr6\":{},\"missing_owned_dr6\":{},\"dr7_not_owned\":{},\"inactive_activation\":{},\"identity_mismatch\":{},\"missing_birth\":{},\"missing_tls_sample\":{},\"missing_tls_array\":{},\"missing_tls_block\":{},\"tls_slot_mismatch\":{},\"tick_tid\":{tick_tid},\"tick_other_returns\":{tick_other_returns},\"observer_armed\":{observer_armed},\"ingame_tick_returns\":{}}}",
            unix_ms(),
            c.owned_hits,
            c.published.saturating_add(c.ring_full),
            c.published,
            c.ring_full,
            c.dropped,
            c.foreign_rip,
            c.foreign_dr0,
            c.mixed_dr6,
            c.missing_owned_dr6,
            c.dr7_not_owned,
            c.inactive_activation,
            c.identity_mismatch,
            c.missing_birth,
            c.missing_tls_sample,
            c.missing_tls_array,
            c.missing_tls_block,
            c.tls_slot_mismatch,
            ingame_tick_returns
        )
    }

    pub(super) fn write_summary(
        out: &mut impl Write,
        c: DiagnosticCounts,
        disarmed: bool,
    ) -> io::Result<()> {
        writeln!(
            out,
            "{{\"kind\":\"summary\",\"timestamp_unix_ms\":{},\"published\":{},\"dropped\":{},\"foreign_rip\":{},\"foreign_dr0\":{},\"mixed_dr6\":{},\"missing_owned_dr6\":{},\"dr7_not_owned\":{},\"inactive_activation\":{},\"identity_mismatch\":{},\"missing_birth\":{},\"missing_tls_sample\":{},\"missing_tls_array\":{},\"missing_tls_block\":{},\"tls_slot_mismatch\":{},\"ring_full\":{},\"source_disarmed\":{disarmed},\"retained\":{},\"qualified\":false}}",
            unix_ms(),
            c.published,
            c.dropped,
            c.foreign_rip,
            c.foreign_dr0,
            c.mixed_dr6,
            c.missing_owned_dr6,
            c.dr7_not_owned,
            c.inactive_activation,
            c.identity_mismatch,
            c.missing_birth,
            c.missing_tls_sample,
            c.missing_tls_array,
            c.missing_tls_block,
            c.tls_slot_mismatch,
            c.ring_full,
            !disarmed
        )
    }

    pub(super) fn write_failure(
        out: &mut impl Write,
        phase: &str,
        message: &str,
        retained: bool,
    ) -> io::Result<()> {
        fn escaped(value: &str) -> String {
            let mut text = String::new();
            for character in value.chars() {
                match character {
                    '"' => text.push_str("\\\""),
                    '\\' => text.push_str("\\\\"),
                    c if c <= '\u{1f}' => {
                        use std::fmt::Write;
                        let _ = write!(text, "\\u{:04x}", c as u32);
                    }
                    c => text.push(c),
                }
            }
            text
        }
        writeln!(
            out,
            "{{\"kind\":\"failure\",\"timestamp_unix_ms\":{},\"phase\":\"{}\",\"message\":\"{}\",\"retained\":{retained},\"qualified\":false}}",
            unix_ms(),
            escaped(phase),
            escaped(message)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn live_mode_defaults_to_compatibility_and_rejects_unknown_values() {
        assert_eq!(parse_live_mode(None).unwrap(), LiveCallMode::HostInitiated);
        assert_eq!(
            parse_live_mode(Some("host_initiated".into())).unwrap(),
            LiveCallMode::HostInitiated
        );
        assert_eq!(
            parse_live_mode(Some("dispatched".into())).unwrap(),
            LiveCallMode::Dispatched
        );
        for value in ["", "1", "DISPATCHED", " dispatched", "host-initiated"] {
            assert!(parse_live_mode(Some(value.into())).is_err());
        }
    }

    #[test]
    fn disabled_options_ignore_incomplete_or_relative_log_paths() {
        for flag in [None, Some("0"), Some("true"), Some(" 1"), Some("1 ")] {
            assert!(
                Options::parse(flag.map(Into::into), Some("relative".into()), None, None)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn live_getter_flag_is_default_off_and_exact() {
        let base = Some(
            std::env::temp_dir()
                .join("observe-live-flag.ndjson")
                .into_os_string(),
        );
        let off = Options::parse(Some("1".into()), base.clone(), None, None)
            .unwrap()
            .unwrap();
        assert!(!off.live_getter);
        let on = Options::parse(Some("1".into()), base.clone(), Some("1".into()), None)
            .unwrap()
            .unwrap();
        assert!(on.live_getter);
        for value in ["0", "", "true", "01", " 1", "1 ", "2"] {
            assert!(
                Options::parse(Some("1".into()), base.clone(), Some(value.into()), None).is_err(),
                "live getter {value:?} must be rejected, never silently enabled"
            );
        }
        // A dry run stays non-calling: live getter + dry run is refused.
        assert!(
            Options::parse(
                Some("1".into()),
                base.clone(),
                Some("1".into()),
                Some("1".into())
            )
            .is_err()
        );
        assert!(
            Options::parse(Some("1".into()), base, None, Some("1".into()))
                .unwrap()
                .unwrap()
                .live_getter
                == false
        );
    }

    #[test]
    fn observer_and_resident_t2_cannot_compete_for_suspension() {
        assert!(validate_modes(true, true).is_err());
        assert!(validate_modes(true, false).is_ok());
        assert!(validate_modes(false, true).is_ok());
        assert!(validate_modes(false, false).is_ok());
    }

    #[test]
    fn explicit_opt_in_selects_default_or_absolute_override() {
        let options = Options::parse(Some("1".into()), None, None, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            options.log_path,
            PathBuf::from(r"D:\GTA6\8b-observe.ndjson")
        );
        let path = std::env::temp_dir().join("observe-8b-override.ndjson");
        let options = Options::parse(Some("1".into()), Some(path.clone().into()), None, None)
            .unwrap()
            .unwrap();
        assert_eq!(options.log_path, path);
        for path in [OsString::new(), "relative.ndjson".into()] {
            assert!(Options::parse(Some("1".into()), Some(path), None, None).is_err());
        }
    }

    #[test]
    fn rejects_repository_output_paths() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("observer-test.ndjson");
        assert!(Options::parse(Some("1".into()), Some(path.into()), None, None).is_err());
    }

    fn fresh_context_probe_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "context-probe-{}-{}.ndjson",
            std::process::id(),
            unix_ms()
        ))
    }

    #[test]
    fn context_probe_is_default_off_and_exact_when_present() {
        assert_eq!(parse_context_probe(None, None).unwrap(), None);
        let path = fresh_context_probe_path();
        assert!(
            parse_context_probe(None, Some(path.clone().into_os_string())).is_err()
        );
        assert!(parse_context_probe(Some("1".into()), None).is_err());
        assert_eq!(
            parse_context_probe(Some("1".into()), Some(path.clone().into_os_string())).unwrap(),
            Some(path.clone())
        );
        for value in ["0", "", "true", "01", " 1", "1 ", "2", "TRUE"] {
            assert!(
                parse_context_probe(Some(value.into()), Some(path.clone().into_os_string()))
                    .is_err(),
                "context probe {value:?} must be rejected, never silently enabled"
            );
        }
        for relative in [OsString::new(), "relative.ndjson".into()] {
            assert!(parse_context_probe(Some("1".into()), Some(relative)).is_err());
        }
        let repo_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("context-probe-test.ndjson");
        assert!(parse_context_probe(Some("1".into()), Some(repo_path.into())).is_err());
    }

    #[test]
    fn context_probe_requires_observer_and_refuses_cli_budgets() {
        let path = fresh_context_probe_path();
        let accepted = validate_context_probe(
            Some(OsStr::new("1")),
            Some(path.as_os_str()),
            true,
            false,
            &[],
        )
        .unwrap();
        assert_eq!(accepted, Some(path.clone()));
        assert!(
            validate_context_probe(
                Some(OsStr::new("1")),
                Some(path.as_os_str()),
                false,
                false,
                &[]
            )
            .is_err()
        );
        assert!(
            validate_context_probe(
                Some(OsStr::new("1")),
                Some(path.as_os_str()),
                true,
                true,
                &[]
            )
            .is_err()
        );
        // Default off: neither an observer nor a budget-free environment is required.
        assert_eq!(
            validate_context_probe(None, None, false, true, &[]).unwrap(),
            None
        );
        assert!(
            validate_context_probe(Some(OsStr::new("yes")), None, true, false, &[]).is_err()
        );
    }

    #[test]
    fn context_probe_refuses_conflicting_env_flags_case_insensitively() {
        let path = fresh_context_probe_path();
        for name in [
            "sentinel_world_service",
            "SENTINEL_WORLD_SPAWN",
            "Sentinel_World_Budget_Us",
            "sentinel_spawn_service",
            "SENTINEL_VISE_CATALOG",
            "VISE_VERIFIED_CATALOG",
            "sentinel_plugin_dll",
            "SENTINEL_PLUGIN_STRICT",
            "sentinel_native_call_exec",
            "SENTINEL_NATIVE_CALL_SERVICE",
            "sentinel_managed_frame_ticks",
            "SENTINEL_MANAGED_OTHER",
            "sentinel_title_tick_t2",
            "SENTINEL_TITLE_TICK_T2_LOG",
            "sentinel_t2_fault_dir",
            "sentinel_t3_live_getter",
            "SENTINEL_T3_LIVE_MODE",
            "sentinel_title_tick_t3",
            "sentinel_stream_budget",
            "PERCYSTAR_TEX_BUDGET_MB",
        ] {
            assert!(
                validate_context_probe(
                    Some(OsStr::new("1")),
                    Some(path.as_os_str()),
                    true,
                    false,
                    &[OsString::from(name)],
                )
                .is_err(),
                "{name} must be refused alongside the context probe"
            );
        }
        for name in [
            "SENTINEL_CONTEXT_PROBE",
            "sentinel_context_probe_path",
            "SENTINEL_OBSERVE_0X8B",
            "SENTINEL_OBSERVE_0X8B_PATH",
            "SENTINEL_GAME_DIR",
            "PATH",
        ] {
            assert!(
                validate_context_probe(
                    Some(OsStr::new("1")),
                    Some(path.as_os_str()),
                    true,
                    false,
                    &[OsString::from(name)],
                )
                .is_ok(),
                "{name} must stay allowed alongside the context probe"
            );
        }
        // The same flags are ordinary switches when the probe is off.
        assert_eq!(
            validate_context_probe(
                None,
                None,
                false,
                false,
                &[OsString::from("SENTINEL_WORLD_SERVICE")],
            )
            .unwrap(),
            None
        );
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    mod windows {
        use super::*;
        use sentinel_title_tick::native_observer::{Capture, DiagnosticCounts, TlsCapture};
        use std::collections::BTreeMap;

        #[test]
        fn mapped_only_validation_rejects_missing_index_and_invalid_base_before_reads() {
            use sentinel_title_tick::native_observer::{DiagnosticConfig, ObserverError};

            let config = DiagnosticConfig {
                original_sha256: *sentinel_title_tick::SUPPORTED_TITLE_SHA256.as_bytes(),
                preferred_base: sentinel_title_tick::SUPPORTED_TITLE_PREFERRED_BASE,
                loaded_base: 0x140000000,
                image_size: 0x10000000,
                saved_tls_index: None,
            };
            assert_eq!(
                validate_unarmed_observer(config),
                Err(ObserverError::MissingTlsIndex),
            );
            assert_eq!(
                validate_unarmed_observer(DiagnosticConfig {
                    loaded_base: 0,
                    saved_tls_index: Some(7),
                    ..config
                }),
                Err(ObserverError::MissingLoadedBase),
            );
        }

        #[test]
        fn cooperative_parks_block_work_and_exit_until_controller_releases() {
            use std::sync::Arc;
            use std::sync::atomic::{AtomicU32, Ordering};
            use std::time::{Duration, Instant};

            let rendezvous = Arc::new(platform::Rendezvous::default());
            let worker_rendezvous = rendezvous.clone();
            let work = Arc::new(AtomicU32::new(0));
            let worker_work = work.clone();
            let thread = std::thread::spawn(move || {
                worker_rendezvous.start().unwrap();
                worker_work.store(1, Ordering::Release);
                worker_rendezvous.complete();
                worker_work.store(2, Ordering::Release);
            });
            let wait = |ready: &std::sync::atomic::AtomicBool| {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !ready.load(Ordering::Acquire) {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
            };
            wait(&rendezvous.start_ready);
            assert_eq!(work.load(Ordering::Acquire), 0);
            assert!(!thread.is_finished());
            rendezvous.start_release.store(true, Ordering::Release);
            wait(&rendezvous.completion_ready);
            assert_eq!(work.load(Ordering::Acquire), 1);
            assert!(!thread.is_finished());
            rendezvous.completion_release.store(true, Ordering::Release);
            thread.join().unwrap();
            assert_eq!(work.load(Ordering::Acquire), 2);
        }

        fn fields(bytes: &[u8]) -> BTreeMap<&str, &str> {
            let line = std::str::from_utf8(bytes).unwrap();
            assert_eq!(line.lines().count(), 1);
            line.trim()
                .strip_prefix('{')
                .unwrap()
                .strip_suffix('}')
                .unwrap()
                .split(',')
                .map(|field| {
                    let (key, value) = field.split_once(':').unwrap();
                    (
                        key.strip_prefix('"').unwrap().strip_suffix('"').unwrap(),
                        value,
                    )
                })
                .collect()
        }

        fn fresh_directory() -> PathBuf {
            let path = std::env::temp_dir().join(format!(
                "observer-8b-{}-{}",
                std::process::id(),
                unix_ms()
            ));
            std::fs::create_dir_all(&path).unwrap();
            path
        }

        fn capture() -> Capture {
            Capture {
                rcx: 0x10,
                rdx: 0x20,
                r15: 0x30,
                tid: 42,
                birth: 123,
                tls_index: 7,
                timestamp_unix_ms: 1700000000123,
                tls: TlsCapture {
                    array: 0x1000,
                    slot: 0x1038,
                    block: 0x2000,
                    plus_1470: 0x40,
                    plus_1478: 0x50,
                },
            }
        }

        #[test]
        fn capture_record_preserves_register_identity_tls_and_timestamp() {
            let mut bytes = Vec::new();
            write_capture(&mut bytes, 1, 0x180000000, &capture()).unwrap();
            let record = fields(&bytes);
            assert_eq!(record["kind"], "\"capture\"");
            assert_eq!(record["seq"], "1");
            assert_eq!(record["timestamp_unix_ms"], "1700000000123");
            assert_eq!(record["loaded_base"], "\"0x180000000\"");
            assert_eq!(record["site_rva"], "\"0x3de750e\"");
            assert_eq!(record["register_rcx"], "\"0x10\"");
            assert_eq!(record["register_rdx"], "\"0x20\"");
            assert_eq!(record["register_r15"], "\"0x30\"");
            assert_eq!(record["tid"], "42");
            assert_eq!(record["thread_birth"], "123");
            assert_eq!(record["saved_tls_index"], "7");
            assert_eq!(record["tls_array"], "\"0x1000\"");
            assert_eq!(record["tls_slot"], "\"0x1038\"");
            assert_eq!(record["tls_block"], "\"0x2000\"");
            assert_eq!(record["tls_plus_1470"], "\"0x40\"");
            assert_eq!(record["tls_plus_1478"], "\"0x50\"");
            assert!(record.get("native_call_authority").is_none());
            assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        }

        #[test]
        fn header_identifies_title_mapping_and_explicit_saved_zero() {
            let config = sentinel_title_tick::native_observer::DiagnosticConfig {
                original_sha256: *sentinel_title_tick::SUPPORTED_TITLE_SHA256.as_bytes(),
                preferred_base: 0x140000000,
                loaded_base: 0x180000000,
                image_size: 0x0B06D000,
                saved_tls_index: Some(0),
            };
            let mut bytes = Vec::new();
            platform::write_header(&mut bytes, &config, false).unwrap();
            let record = fields(&bytes);
            assert_eq!(record["loaded_base"], "\"0x180000000\"");
            assert_eq!(record["saved_tls_index"], "0");
            assert_eq!(
                record["saved_tls_index_provenance"],
                "\"saved_os_assigned_zero\""
            );
            assert_eq!(record["coverage"], "\"title_main_only\"");
            assert_eq!(record["read_only"], "true");
            assert_eq!(record["qualified"], "false");
            assert_eq!(record["mode"], "\"host_initiated\"");
        }

        #[test]
        fn base_and_saved_index_refusals_do_not_query_an_invalid_mapping() {
            use sentinel_title_tick::native_observer::{
                DiagnosticConfig, DiagnosticObserver, ObserverError,
            };
            let mut config = DiagnosticConfig {
                original_sha256: *sentinel_title_tick::SUPPORTED_TITLE_SHA256.as_bytes(),
                preferred_base: 0x140000000,
                loaded_base: 0,
                image_size: 0x0B06D000,
                saved_tls_index: Some(7),
            };
            assert!(matches!(
                DiagnosticObserver::new(config),
                Err(ObserverError::MissingLoadedBase)
            ));
            config.loaded_base = 0x180000000;
            config.saved_tls_index = None;
            assert!(matches!(
                DiagnosticObserver::new(config),
                Err(ObserverError::MissingTlsIndex)
            ));
            config.saved_tls_index = Some(u32::MAX);
            assert!(matches!(
                DiagnosticObserver::new(config),
                Err(ObserverError::InvalidTlsIndex)
            ));
        }

        #[test]
        fn log_creation_never_truncates_existing_evidence() {
            let root = fresh_directory();
            let path = root.join("observe.ndjson");
            std::fs::write(&path, b"keep evidence").unwrap();
            assert!(
                Options {
                    log_path: path.clone(),
                    live_getter: false,
                    context_probe: None,
                }
                .open_log()
                .is_err()
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"keep evidence");
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn progress_after_world_capture_excludes_invalid_tls_drops() {
            let mut bytes = Vec::new();
            super::super::platform::write_observer_progress(
                &mut bytes,
                DiagnosticCounts {
                    owned_hits: 97,
                    published: 64,
                    ring_full: 31,
                    missing_tls_block: 2,
                    dropped: 35,
                    missing_birth: 2,
                    identity_mismatch: 4,
                    ..DiagnosticCounts::default()
                },
                92,
                3,
                Some(12345678),
                4_294_967_311,
                (0, 0),
                false,
            )
            .unwrap();
            let record = fields(&bytes);
            assert_eq!(record["kind"], "\"observer_progress\"");
            assert_eq!(record["owned_hits"], "97");
            assert_eq!(record["title_cpu_100ns"], "12345678");
            assert_eq!(record["tls_valid_hits"], "95");
            assert_eq!(record["world_hits"], "92");
            assert_eq!(record["world_state"], "3");
            assert_eq!(record["ring_full"], "31");
            assert_eq!(record["missing_birth"], "2");
            assert_eq!(record["identity_mismatch"], "4");
            assert_eq!(record["dr7_not_owned"], "0");
            assert_eq!(record["ingame_tick_returns"], "4294967311");
            assert_eq!(record.get("tick_tid").copied(), Some("0"));
            assert_eq!(record.get("tick_other_returns").copied(), Some("0"));
            assert_eq!(record.get("observer_armed").copied(), Some("false"));
        }

        #[test]
        fn counters_record_reports_each_reason_and_real_lifecycle_result() {
            let counts = DiagnosticCounts {
                foreign_rip: 2,
                ring_full: 4,
                published: 64,
                dropped: 5,
                ..DiagnosticCounts::default()
            };
            let mut bytes = Vec::new();
            write_summary(&mut bytes, counts, true).unwrap();
            let record = fields(&bytes);
            assert_eq!(record["kind"], "\"summary\"");
            assert_eq!(record["published"], "64");
            assert_eq!(record["dropped"], "5");
            assert_eq!(record["foreign_rip"], "2");
            assert_eq!(record["ring_full"], "4");
            assert_eq!(record["source_disarmed"], "true");
            assert_eq!(record["retained"], "false");
            assert_eq!(record["qualified"], "false");
            assert!(record["timestamp_unix_ms"].parse::<u64>().unwrap() > 0);
        }

        #[test]
        fn failure_record_escapes_control_characters_and_quotes() {
            let mut bytes = Vec::new();
            write_failure(&mut bytes, "startup", "bad \"path\"\nC:\\test", false).unwrap();
            let record = fields(&bytes);
            assert_eq!(record["message"], r#""bad \"path\"\u000aC:\\test""#);
            assert_eq!(record["retained"], "false");
            assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        }

        #[test]
        fn capture_sequence_cannot_exceed_the_64_record_bound() {
            for seq in [0, 65, usize::MAX] {
                let mut bytes = Vec::new();
                assert!(write_capture(&mut bytes, seq, 0x180000000, &capture()).is_err());
                assert!(bytes.is_empty());
            }
        }

        #[test]
        fn empty_observation_and_failed_title_are_incomplete() {
            assert!(platform::validate_observation_result(0, 0).is_err());
            assert!(platform::validate_observation_result(3, 2).is_err());
            assert!(platform::validate_observation_result(0, 1).is_ok());
        }

        fn live_snapshot(
            permit: sentinel_title_tick::native_observer::LivePermit,
            hits: u64,
        ) -> sentinel_title_tick::native_observer::LiveGetterSnapshot {
            sentinel_title_tick::native_observer::LiveGetterSnapshot {
                enabled: true,
                mode: LiveCallMode::HostInitiated,
                permit,
                hits,
                wrong_target: 0,
                context_refused: 0,
                target: 0x143e85810,
                global: 0x14abbef40,
                site: 0x143de750e,
                rcx: 0x2a11,
                script_context: 0x3b22,
                args: 0,
                ret_ptr: 0x4c33,
                arg_count: 0,
                ret_count: 1,
                ret: 0xfffffffffffffff0,
                ret_written: true,
                global_before: 0xfffffff0,
                global_after: 0xfffffff0,
                sign_extended: 0xfffffffffffffff0,
                matches_expected: true,
                tid: 1234,
                owned_hits: 1,
                unique_overflow: 0,
                observed: {
                    let mut table = [(0u64, 0u64); 16];
                    table[0] = (0x143e85810, 1);
                    table
                },
            }
        }

        #[test]
        fn live_call_record_reports_real_return_and_exact_values() {
            let mut bytes = Vec::new();
            write_live_call(
                &mut bytes,
                0x140000000,
                &live_snapshot(
                    sentinel_title_tick::native_observer::LivePermit::FinishedClean,
                    1,
                ),
            )
            .unwrap();
            let record = fields(&bytes);
            assert_eq!(record["kind"], "\"live_getter\"");
            assert_eq!(record["mode"], "\"host_initiated\"");
            assert_eq!(record["permit"], "\"FinishedClean\"");
            assert_eq!(record["status"], "\"returned\"");
            assert_eq!(record["real_return"], "true");
            assert_eq!(record["target"], "\"0x143e85810\"");
            assert_eq!(record["global"], "\"0x14abbef40\"");
            assert_eq!(record["site"], "\"0x143de750e\"");
            assert_eq!(record["ret"], "\"0xfffffffffffffff0\"");
            assert_eq!(record["global_before"], "\"0xfffffff0\"");
            assert_eq!(record["global_after"], "\"0xfffffff0\"");
            assert_eq!(record["sign_extended"], "\"0xfffffffffffffff0\"");
            assert_eq!(record["matches_sign_extended"], "true");
            assert_eq!(record["script_context"], "\"0x3b22\"");
            assert_eq!(record["host_ctx_args"], "\"0x0\"");
            assert_eq!(record["host_ctx_ret"], "\"0x4c33\"");
            assert_eq!(record["host_ctx_arg_count"], "0");
            assert_eq!(record["host_ctx_ret_count"], "1");
            assert_eq!(record["retained"], "false");
            assert_eq!(record["qualified"], "false");
        }

        #[test]
        fn live_status_lists_dispatched_callees_by_rva() {
            let mut bytes = Vec::new();
            write_live_status(
                &mut bytes,
                0x140000000,
                &live_snapshot(sentinel_title_tick::native_observer::LivePermit::Unused, 0),
            )
            .unwrap();
            let line = std::str::from_utf8(&bytes).unwrap().trim().to_owned();
            assert!(line.contains("\"kind\":\"live_status\""), "{line}");
            assert!(
                line.contains(
                    "\"observed\":[{\"target\":\"0x143e85810\",\"rva\":\"0x3e85810\",\"count\":1}]"
                ),
                "{line}"
            );
            assert!(line.contains("\"permit\":\"Unused\""), "{line}");
            assert!(line.contains("\"owned_hits\":1"), "{line}");
        }

        #[test]
        fn live_call_record_never_fakes_an_unattempted_hit() {
            let mut bytes = Vec::new();
            write_live_call(
                &mut bytes,
                0x140000000,
                &live_snapshot(sentinel_title_tick::native_observer::LivePermit::Unused, 0),
            )
            .unwrap();
            let record = fields(&bytes);
            assert_eq!(record["status"], "\"target_not_hit\"");
            assert_eq!(record["real_return"], "false");
            assert_eq!(record["hits"], "0");

            let mut bytes = Vec::new();
            write_live_call(
                &mut bytes,
                0x140000000,
                &live_snapshot(
                    sentinel_title_tick::native_observer::LivePermit::FaultedOrUnknown,
                    1,
                ),
            )
            .unwrap();
            let record = fields(&bytes);
            assert_eq!(record["status"], "\"faulted_or_unknown\"");
            assert_eq!(record["real_return"], "false");
            assert_eq!(record["retained"], "true");
        }

        #[test]
        fn dispatched_refusals_export_target_not_hit_and_correct_count() {
            let mut snapshot =
                live_snapshot(sentinel_title_tick::native_observer::LivePermit::Unused, 7);
            snapshot.mode = LiveCallMode::Dispatched;
            snapshot.wrong_target = 7;
            let mut bytes = Vec::new();
            write_live_call(&mut bytes, 0x140000000, &snapshot).unwrap();
            let record = fields(&bytes);
            assert_eq!(record["mode"], "\"dispatched\"");
            assert_eq!(record["status"], "\"target_not_hit\"");
            assert_eq!(record["real_return"], "false");
            let mut bytes = Vec::new();
            write_live_status(&mut bytes, 0x140000000, &snapshot).unwrap();
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("\"target_hits\":0"));
            assert!(text.contains("\"mode\":\"dispatched\""));

            snapshot.wrong_target = 3;
            snapshot.context_refused = 1;
            let mut bytes = Vec::new();
            write_live_call(&mut bytes, 0x140000000, &snapshot).unwrap();
            assert_eq!(fields(&bytes)["status"], "\"context_refused\"");
            let mut bytes = Vec::new();
            write_live_status(&mut bytes, 0x140000000, &snapshot).unwrap();
            assert!(
                std::str::from_utf8(&bytes)
                    .unwrap()
                    .contains("\"target_hits\":4")
            );
        }
    }
}
