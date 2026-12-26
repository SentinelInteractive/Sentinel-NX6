//! G0/P-DISP/G2 fixture using generated PE bytes and the in-tree Rust plugin seam.
//! No fixture result is evidence about a title, title TLS, or native DLL attachment.

mod image;
#[cfg(all(windows, target_arch = "x86_64"))]
mod installer;

use sentinel_pe::ImageInfo;
use sentinel_plugin::{
    API_VERSION, Event, EventSource, MINIMUM_SERVICES, POST_PRESENT, PluginApi, PluginContext,
    Status, StopReason, TitleDescriptor, VERIFIED_TICK,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[cfg(all(windows, target_arch = "x86_64"))]
pub use installer::InstalledFixture;

pub const SYNTHETIC_IMAGE_NAME: &str = "sentinel-g2-synthetic.exe";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportCase {
    Supported,
    Unresolved,
    WrongAnswer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixtureOutput {
    /// Only the generated prepared PE may be written to a unique temporary cache.
    TemporaryCache,
    /// Arbitrary file output is rejected before map or plugin entry.
    Filesystem(PathBuf),
}

#[derive(Clone, Debug)]
pub enum TraceEvent {
    Validated,
    Mapped,
    Bound { imports: usize },
    StatisticsReady,
    Statistics,
    EntryReturned { value: u64 },
    Attached { owner_id: u64 },
    Notification(Event),
    Detached { owner_id: u64, reason: StopReason },
    Unmapped,
    Retained,
}

#[derive(Clone, Default)]
pub struct Trace(Arc<Mutex<Vec<TraceEvent>>>);

impl Trace {
    pub fn events(&self) -> Vec<TraceEvent> {
        self.0.lock().unwrap().clone()
    }

    pub(crate) fn record(&self, event: TraceEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[derive(Debug)]
pub enum FixtureError {
    Abi,
    Descriptor(Status),
    Capability(Status),
    OutputPolicy,
    Image(String),
    Map(String),
    Bind(String),
    Attachment(Status),
    UnsupportedPlatform,
}

impl std::fmt::Display for FixtureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for FixtureError {}

pub struct FixturePlan {
    pub title: TitleDescriptor,
    pub api: PluginApi,
    pub output: FixtureOutput,
    pub allowed_hashes: Vec<[u8; 32]>,
    pub(crate) bytes: Vec<u8>,
    metadata: Arc<ImageInfo>,
    original_hash: [u8; 32],
}

impl FixturePlan {
    pub fn synthetic(case: ImportCase) -> Result<Self, FixtureError> {
        let bytes = image::synthetic_pe(case);
        let metadata =
            ImageInfo::parse(&bytes).map_err(|error| FixtureError::Image(error.to_string()))?;
        let original_hash = *blake3::hash(&bytes).as_bytes();
        let title =
            TitleDescriptor::new(PathBuf::from(SYNTHETIC_IMAGE_NAME), original_hash, metadata);
        Ok(Self {
            metadata: title.metadata.clone(),
            title,
            api: PluginApi {
                version: API_VERSION,
                prefix_size: size_of::<PluginApi>() as u32,
                name: "G2 synthetic attachment",
                required: POST_PRESENT,
                optional: VERIFIED_TICK,
                on_load: Some(plugin_load),
                on_tick: Some(plugin_notify),
                on_present: Some(plugin_notify),
                on_unload: Some(plugin_unload),
            },
            output: FixtureOutput::TemporaryCache,
            allowed_hashes: vec![original_hash],
            bytes,
            original_hash,
        })
    }

    /// This typed Rust fixture requires the full local layouts before reading fields.
    /// External native tables are covered separately by the ABI reader tests.
    pub fn validate(&self) -> Result<u64, FixtureError> {
        if self.title.version != API_VERSION
            || self.api.version != API_VERSION
            || self.title.prefix_size < size_of::<TitleDescriptor>() as u32
            || self.api.prefix_size < size_of::<PluginApi>() as u32
        {
            return Err(FixtureError::Abi);
        }
        if self.output != FixtureOutput::TemporaryCache {
            return Err(FixtureError::OutputPolicy);
        }
        let status = self.title.validate(&self.allowed_hashes);
        if status != Status::Ok {
            return Err(FixtureError::Descriptor(status));
        }
        if self.title.core_id == 0
            || self.title.original_path.as_path() != std::path::Path::new(SYNTHETIC_IMAGE_NAME)
            || !Arc::ptr_eq(&self.title.metadata, &self.metadata)
            || self.title.original_hash != self.original_hash
            || *blake3::hash(&self.bytes).as_bytes() != self.original_hash
        {
            return Err(FixtureError::Descriptor(Status::InvalidArgument));
        }
        let granted = self.api.validate().map_err(FixtureError::Capability)?;
        if granted & !MINIMUM_SERVICES != 0
            || self.api.name.is_empty()
            || self.api.on_load.map(|callback| callback as usize)
                != Some(plugin_load as *const () as usize)
            || self.api.on_unload.map(|callback| callback as usize)
                != Some(plugin_unload as *const () as usize)
            || self
                .api
                .on_present
                .is_some_and(|callback| callback as usize != plugin_notify as *const () as usize)
            || self
                .api
                .on_tick
                .is_some_and(|callback| callback as usize != plugin_notify as *const () as usize)
        {
            return Err(FixtureError::Capability(Status::InvalidArgument));
        }
        Ok(granted)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub fn install(self, trace: Trace) -> Result<InstalledFixture, FixtureError> {
        installer::install(self, trace)
    }

    #[cfg(not(all(windows, target_arch = "x86_64")))]
    pub fn install(self, _trace: Trace) -> Result<(), FixtureError> {
        self.validate()?;
        Err(FixtureError::UnsupportedPlatform)
    }
}

pub(crate) struct AttachmentState {
    trace: Trace,
    entry: usize,
    result: Mutex<Option<u64>>,
}

fn plugin_load(context: &PluginContext) -> Status {
    let state = context.data::<AttachmentState>();
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        type Entry = unsafe extern "system" fn() -> u64;
        // SAFETY: installer admits only our generated bytes, validates their hash,
        // executable entry and bound IAT, and retains the mapping during on_load.
        let entry: Entry = unsafe { std::mem::transmute(state.entry) };
        // SAFETY: the generated Win64 entry calls only the fixture-owned bound shim.
        let value = unsafe { entry() };
        *state.result.lock().unwrap() = Some(value);
        state.trace.record(TraceEvent::EntryReturned { value });
        if value != image::COOKIE {
            return Status::CallbackFault;
        }
        Status::Ok
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = state;
        Status::Unsupported
    }
}

fn plugin_notify(context: &PluginContext, event: &Event) -> Status {
    if event.source != EventSource::Synthetic {
        return Status::InvalidArgument;
    }
    context
        .data::<AttachmentState>()
        .trace
        .record(TraceEvent::Notification(event.clone()));
    Status::Ok
}

fn plugin_unload(context: &PluginContext, reason: StopReason) -> Status {
    context
        .data::<AttachmentState>()
        .trace
        .record(TraceEvent::Detached {
            owner_id: context.owner.id(),
            reason,
        });
    Status::Ok
}
