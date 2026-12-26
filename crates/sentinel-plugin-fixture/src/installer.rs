use sentinel_loader::{ImportResolver, LoadedImage, Provenance, Resolution, UnimplementedPolicy};
use sentinel_pe::ImportSymbol;
use sentinel_plugin::{EventSource, PluginRuntime, PresentDispatcher, Status, StopReason};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{AttachmentState, FixtureError, FixturePlan, Trace, TraceEvent, image};

const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

thread_local! {
    static DISPATCH_TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

fn statistics() {
    DISPATCH_TRACE.with(|active| {
        if let Some(trace) = active.borrow().as_ref() {
            trace.record(TraceEvent::Statistics);
        }
    });
}

struct DispatchTrace(Option<Trace>);

impl DispatchTrace {
    fn enter(trace: Trace) -> Self {
        Self(DISPATCH_TRACE.with(|active| active.replace(Some(trace))))
    }
}

impl Drop for DispatchTrace {
    fn drop(&mut self) {
        DISPATCH_TRACE.with(|active| active.replace(self.0.take()));
    }
}

struct FixtureResolver;

impl ImportResolver for FixtureResolver {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        if !dll.eq_ignore_ascii_case(image::IMPORT_DLL) {
            return Resolution::Missing;
        }
        let address = match symbol {
            ImportSymbol::Name { name, .. } if name == "fixture_cookie" => {
                fixture_cookie as *const () as usize
            }
            ImportSymbol::Name { name, .. } if name == "fixture_wrong_cookie" => {
                wrong_cookie as *const () as usize
            }
            _ => return Resolution::Missing,
        };
        Resolution::Found {
            address,
            provenance: Provenance::Host,
        }
    }
}

extern "system" fn fixture_cookie() -> u64 {
    image::COOKIE
}

extern "system" fn wrong_cookie() -> u64 {
    0
}

struct Mapping {
    image: Option<LoadedImage>,
    cache: PathBuf,
    trace: Trace,
}

impl Mapping {
    fn load(plan: &FixturePlan, trace: Trace) -> Result<Self, FixtureError> {
        static NEXT_CACHE: AtomicU64 = AtomicU64::new(1);
        let prepared = sentinel_loader::prepare(&plan.bytes)
            .map_err(|error| FixtureError::Map(error.to_string()))?;
        let parent = std::env::temp_dir().join("opencode");
        sentinel_core::ensure_outside_repo(&parent).map_err(|_| FixtureError::OutputPolicy)?;
        std::fs::create_dir_all(&parent).map_err(|error| FixtureError::Map(error.to_string()))?;
        let mut cache = None;
        for _ in 0..32 {
            let candidate = parent.join(format!(
                "sentinel-g2-{}-{}",
                std::process::id(),
                NEXT_CACHE.fetch_add(1, Ordering::Relaxed),
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    cache = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(FixtureError::Map(error.to_string())),
            }
        }
        let cache =
            cache.ok_or_else(|| FixtureError::Map("temporary cache name exhausted".into()))?;
        let mut mapping = Self {
            image: None,
            cache,
            trace,
        };
        let loaded = sentinel_loader::load(&prepared, &mapping.cache)
            .map_err(|error| FixtureError::Map(error.to_string()))?;
        mapping.image = Some(loaded);
        mapping.trace.record(TraceEvent::Mapped);
        Ok(mapping)
    }

    fn image(&self) -> &LoadedImage {
        self.image
            .as_ref()
            .expect("mapping exists until fixture detach")
    }

    fn bind(&self) -> Result<usize, FixtureError> {
        let image = self.image();
        let resolver = FixtureResolver;
        // Fail before bind_imports can create process-lifetime missing-import thunks.
        for module in &image.info().imports {
            for entry in &module.entries {
                if matches!(
                    resolver.resolve(&module.dll, &entry.symbol),
                    Resolution::Missing
                ) {
                    return Err(FixtureError::Bind(format!(
                        "unresolved {}!{}",
                        module.dll, entry.symbol
                    )));
                }
            }
        }
        let report = image
            .bind_imports(&resolver, UnimplementedPolicy::ReturnZero)
            .map_err(|error| FixtureError::Bind(error.to_string()))?;
        if report.host != 1 || report.hle != 0 || report.title != 0 || !report.missing.is_empty() {
            return Err(FixtureError::Bind(
                "unexpected synthetic bind report".into(),
            ));
        }
        let import = &image.info().imports[0].entries[0];
        let Resolution::Found { address, .. } = resolver.resolve(image::IMPORT_DLL, &import.symbol)
        else {
            return Err(FixtureError::Bind(
                "fixture resolver changed during binding".into(),
            ));
        };
        // SAFETY: the generated data slot is readable; no fixture code has run yet.
        let bound = unsafe { image.read_pointer(image::IAT_OFFSET) }
            .map_err(|error| FixtureError::Bind(error.to_string()))?;
        // SAFETY: the generated aligned relocation marker lies in .idata.
        let relocated = unsafe { image.read_pointer(image::RELOCATED_POINTER_OFFSET) }
            .map_err(|error| FixtureError::Bind(error.to_string()))?;
        let entry = image
            .code_address(image::ENTRY_OFFSET)
            .map_err(|error| FixtureError::Bind(error.to_string()))?;
        if bound != address || relocated != entry {
            return Err(FixtureError::Bind(
                "bound IAT or relocated marker mismatch".into(),
            ));
        }
        self.trace.record(TraceEvent::Bound {
            imports: report.host,
        });
        Ok(entry)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        if let Some(image) = self.image.take() {
            // SAFETY: Mapping is private. Its owner drains plugin callbacks before
            // dropping it; attach-time failures have no remaining fixture code.
            unsafe { image.unload() };
            self.trace.record(TraceEvent::Unmapped);
        }
        let _ = std::fs::remove_dir_all(&self.cache);
    }
}

/// Owns a mapped synthetic image and its in-tree plugin attachment.
/// No title DLL/TLS attach or production callback is performed.
pub struct InstalledFixture {
    runtime: Option<PluginRuntime>,
    mapping: Option<Mapping>,
    dispatcher: Arc<PresentDispatcher>,
    state: Arc<AttachmentState>,
    owner_id: u64,
}

pub(crate) fn install(plan: FixturePlan, trace: Trace) -> Result<InstalledFixture, FixtureError> {
    plan.validate()?;
    trace.record(TraceEvent::Validated);
    let mapping = Mapping::load(&plan, trace.clone())?;
    let entry = mapping.bind()?;
    let dispatcher = Arc::new(PresentDispatcher::default());
    dispatcher.initialize_stats(statistics);
    trace.record(TraceEvent::StatisticsReady);
    let state = Arc::new(AttachmentState {
        trace: trace.clone(),
        entry,
        result: Mutex::new(None),
    });
    let runtime = PluginRuntime::start(
        plan.api,
        plan.title,
        &plan.allowed_hashes,
        dispatcher.clone(),
        state.clone(),
    )
    .map_err(FixtureError::Attachment)?;
    let owner_id = runtime.context().owner.id();
    debug_assert!(Arc::ptr_eq(&dispatcher, &runtime.context().present));
    trace.record(TraceEvent::Attached { owner_id });
    Ok(InstalledFixture {
        runtime: Some(runtime),
        mapping: Some(mapping),
        dispatcher,
        state,
        owner_id,
    })
}

impl InstalledFixture {
    pub fn owner_id(&self) -> u64 {
        self.owner_id
    }

    pub fn dispatcher(&self) -> &Arc<PresentDispatcher> {
        &self.dispatcher
    }

    pub fn entry_result(&self) -> Option<u64> {
        *self.state.result.lock().unwrap()
    }

    pub fn production_tick(&self) -> Status {
        self.runtime.as_ref().map_or(Status::Quiescing, |runtime| {
            runtime.context().production_tick()
        })
    }

    pub fn synthetic_tick(&self, frame: u64) -> Status {
        self.runtime
            .as_ref()
            .map_or(Status::Quiescing, |runtime| runtime.synthetic_tick(frame))
    }

    pub fn dispatch(&self, frame: u64) -> Status {
        if self.runtime.is_none() {
            return Status::Quiescing;
        }
        let _trace = DispatchTrace::enter(self.state.trace.clone());
        self.dispatcher
            .dispatch(frame, false, EventSource::Synthetic)
    }

    pub fn detach(&mut self) -> Status {
        let Some(runtime) = self.runtime.as_ref() else {
            return Status::Ok;
        };
        let status = runtime.unload(StopReason::UnloadRequest, DRAIN_TIMEOUT);
        if status != Status::Ok {
            return status;
        }
        self.runtime = None;
        self.mapping = None;
        Status::Ok
    }
}

impl Drop for InstalledFixture {
    fn drop(&mut self) {
        if self.detach() != Status::Ok {
            self.state.trace.record(TraceEvent::Retained);
            // A timed-out owner must retain its code and state, even on fixture drop.
            if let Some(runtime) = self.runtime.take() {
                std::mem::forget(runtime);
            }
            if let Some(mapping) = self.mapping.take() {
                std::mem::forget(mapping);
            }
        }
    }
}
