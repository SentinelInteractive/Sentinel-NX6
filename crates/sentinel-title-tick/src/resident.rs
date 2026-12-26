//! Opt-in, resident, read-only observations of the pinned wrapper entry.
//!
//! Installing before title execution and opening observation are separate:
//! the control thread waits for a fresh arm file, then admits at most 4096
//! activations for 30 seconds. The arm file is the harness owner's signal;
//! this crate cannot establish that the harness returned `RESULT_OK` or that
//! input stopped. No callback, native invocation or context lease is exposed.
//!
//! A closed gate is not source removal. An uncertain native fence retains the
//! source, trampoline, counters and buffers for the process lifetime and leaves
//! the log incomplete. Such a log has no invented `source_disarm` or footer.

#![allow(unsafe_code)]

use std::fmt;
use std::path::{Path, PathBuf};

use crate::{
    SUPPORTED_TITLE_ENTRY_BYTES, SUPPORTED_TITLE_PREFERRED_BASE, SUPPORTED_TITLE_SHA256,
    SUPPORTED_TITLE_TARGET_RVA,
};

/// Installation, observation or native-source shutdown failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidentError {
    OriginalHashMismatch,
    PreferredBaseMismatch,
    MissingLoadedBase,
    LoadedBaseMismatch,
    MappingNotImage,
    InvalidImageRange,
    SiteBytesMismatch,
    MissingTlsIndex,
    InvalidTlsIndex,
    InvalidPaths,
    UnsupportedPlatform,
    AlreadyInstalled,
    MemoryAllocation,
    MemoryProtection,
    InstructionCache,
    UnwindRegistration,
    PatchRetained,
    FileIo,
    ControlThread,
    ObservationIncomplete,
    SourceRetained {
        source_active: usize,
        active_observations: usize,
    },
}

impl fmt::Display for ResidentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OriginalHashMismatch => {
                f.write_str("original image SHA-256 is not the pinned identity")
            }
            Self::PreferredBaseMismatch => {
                f.write_str("preferred image base is not the pinned base")
            }
            Self::MissingLoadedBase => f.write_str("loaded image base is missing"),
            Self::LoadedBaseMismatch => {
                f.write_str("OS allocation base differs from the supplied loaded base")
            }
            Self::MappingNotImage => {
                f.write_str("resident production source must belong to a committed image mapping")
            }
            Self::InvalidImageRange => {
                f.write_str("mapped image does not contain the complete hook site")
            }
            Self::SiteBytesMismatch => {
                f.write_str("mapped hook-site bytes do not match the pinned prefix")
            }
            Self::MissingTlsIndex => f.write_str("saved OS title TLS index is missing"),
            Self::InvalidTlsIndex => {
                f.write_str("saved OS title TLS index is the reserved sentinel")
            }
            Self::InvalidPaths => f.write_str(
                "log and arm paths must be absolute, distinct and fresh, with existing parents",
            ),
            Self::UnsupportedPlatform => f.write_str("resident hook requires Windows x86-64"),
            Self::AlreadyInstalled => {
                f.write_str("a resident source was already installed or attempted in this process")
            }
            Self::MemoryAllocation => f.write_str("resident preallocation failed"),
            Self::MemoryProtection => {
                f.write_str("native page protection could not be changed or restored")
            }
            Self::InstructionCache => f.write_str("native instruction cache flush failed"),
            Self::UnwindRegistration => f.write_str("native trampoline unwind registration failed"),
            Self::PatchRetained => {
                f.write_str("native patch state is uncertain and remains resident")
            }
            Self::FileIo => f.write_str("resident observation log could not be written"),
            Self::ControlThread => f.write_str("resident control thread could not start or finish"),
            Self::ObservationIncomplete => {
                f.write_str("resident observation ended without a complete 30-second trace")
            }
            Self::SourceRetained {
                source_active,
                active_observations,
            } => write!(
                f,
                "resident source retained; removal was not proved (source_active={source_active}, active_observations={active_observations}); log is incomplete"
            ),
        }
    }
}

impl std::error::Error for ResidentError {}

/// Why admission closed. Only normal elapsed-window closure can qualify a
/// clean footer; the verifier still independently checks the written records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidentStopReason {
    WaitingForArm,
    Observing,
    ObservationLimit,
    StopRequested,
    ActivationLimit,
    CapacityLimit,
    TrackingLimit,
    NestedEntry,
    SamplingFault,
    ThreadIdentityMismatch,
    TlsBlockChanged,
    RestorationFailure,
    InstrumentationPanic,
    InvalidArmFile,
    FileIo,
}

/// A snapshot of native and observation accounting. It is not T2 qualification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentStopReport {
    pub source_disarmed: bool,
    pub retained: bool,
    pub source_active: usize,
    pub active_observations: usize,
    pub entries: u64,
    pub returns: u64,
    pub stop_reason: ResidentStopReason,
    pub source_entries: u64,
    pub max_nesting: usize,
    pub nested_entries: u64,
    pub throttled_skips: u64,
    /// Broad unadmitted total: every counted source entry that is neither
    /// admitted (`entries`), nested (`nested_entries`) nor throttled
    /// (`throttled_skips`). This includes calls before admission opens,
    /// calls after it closes, and calls rejected while open (window
    /// expiry, activation/capacity limits, sampling, TLS and tracking
    /// faults), so the partition
    /// `source_entries == entries + nested_entries + throttled_skips + pre_admission`
    /// holds exactly. Despite the name, this is not only pre-arm calls.
    pub pre_admission: u64,
    pub observation_elapsed: std::time::Duration,
    pub failed: bool,
    pub fence_error: Option<ResidentError>,
}

/// Hashes the exact original bytes supplied to the loader, independently of
/// the loader's cache digest. Call this only for an explicitly opted-in run.
pub fn original_sha256(original: &[u8]) -> [u8; 32] {
    crate::resident_sha256::sha256(original)
}

fn identity_gate(
    sha256: [u8; 32],
    preferred_base: u64,
    loaded_base: usize,
    image_size: usize,
    saved_tls_index: Option<u32>,
) -> Result<(usize, u32), ResidentError> {
    if sha256 != *SUPPORTED_TITLE_SHA256.as_bytes() {
        return Err(ResidentError::OriginalHashMismatch);
    }
    if preferred_base != SUPPORTED_TITLE_PREFERRED_BASE {
        return Err(ResidentError::PreferredBaseMismatch);
    }
    if loaded_base == 0 {
        return Err(ResidentError::MissingLoadedBase);
    }
    let offset = usize::try_from(SUPPORTED_TITLE_TARGET_RVA)
        .map_err(|_| ResidentError::InvalidImageRange)?;
    let end = offset
        .checked_add(SUPPORTED_TITLE_ENTRY_BYTES.len())
        .ok_or(ResidentError::InvalidImageRange)?;
    if end > image_size || loaded_base.checked_add(image_size).is_none() {
        return Err(ResidentError::InvalidImageRange);
    }
    let index = saved_tls_index.ok_or(ResidentError::MissingTlsIndex)?;
    if index == u32::MAX {
        return Err(ResidentError::InvalidTlsIndex);
    }
    Ok((loaded_base + offset, index))
}

fn fresh_path(path: &Path) -> Result<PathBuf, ResidentError> {
    if !path.is_absolute() {
        return Err(ResidentError::InvalidPaths);
    }
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(ResidentError::InvalidPaths),
    }
    let name = path.file_name().ok_or(ResidentError::InvalidPaths)?;
    let parent = path.parent().ok_or(ResidentError::InvalidPaths)?;
    let parent = parent
        .canonicalize()
        .map_err(|_| ResidentError::InvalidPaths)?;
    if !parent.is_dir() {
        return Err(ResidentError::InvalidPaths);
    }
    Ok(parent.join(name))
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
#[derive(Debug)]
pub struct ResidentLogger;

#[cfg(not(all(windows, target_arch = "x86_64")))]
impl ResidentLogger {
    pub fn shutdown(&mut self) -> Result<ResidentStopReport, ResidentError> {
        Err(ResidentError::UnsupportedPlatform)
    }
}

/// Installs the pinned source, initially closed, and starts its arm-file and
/// 30-second control worker. Existing [`crate::ProductionHook`] remains blocked.
///
/// The caller must compute `sha256` from the exact original bytes used for this
/// mapping, supply the mapping's actual preferred/loaded bases and extent, and
/// preserve the mapping for the complete process lifetime if shutdown reports
/// retention. Missing saved TLS index is never replaced with slot zero.
///
/// The caller owns explicit opt-in policy and creates `arm_path` only after its
/// input harness has exited successfully and concurrent input has stopped.
/// This API is not an attestation of that external condition or of T0 closure.
///
/// # Safety
/// The mapping must remain valid, and no title thread may execute the target
/// until installation returns. This source must be the sole owner of its entry
/// patch. Title ABI/fault qualification remains the caller's runtime risk; no
/// function pointer or sampled value grants native/context access.
pub unsafe fn install(
    sha256: [u8; 32],
    preferred_base: u64,
    loaded_base: usize,
    image_size: usize,
    saved_tls_index: Option<u32>,
    log_path: &Path,
    arm_path: &Path,
) -> Result<ResidentLogger, ResidentError> {
    let (site, index) = identity_gate(
        sha256,
        preferred_base,
        loaded_base,
        image_size,
        saved_tls_index,
    )?;
    let log_path = fresh_path(log_path)?;
    let arm_path = fresh_path(arm_path)?;
    if log_path
        .to_string_lossy()
        .eq_ignore_ascii_case(&arm_path.to_string_lossy())
    {
        return Err(ResidentError::InvalidPaths);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        // SAFETY: forwarded from this function's pre-start mapping contract.
        unsafe { platform::install(site, index, loaded_base, image_size, log_path, arm_path) }
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (site, index, log_path, arm_path);
        Err(ResidentError::UnsupportedPlatform)
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub use platform::ResidentLogger;

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn on_entry(frame: &mut crate::resident_native::RawFrame) {
    platform::on_entry(frame);
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn on_return(frame: &mut crate::resident_native::RawFrame) {
    platform::on_return(frame);
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn source_active() -> usize {
    platform::source_active()
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod platform {
    use super::*;
    use crate::resident_log::{CAPACITY_RECORDS, Edge, Identity, Record};
    use crate::resident_native::{NativePatch, RawFrame};
    use crate::resident_sample::{HostErrorGuard, Sample, read_exact, sample};
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, GetThreadTimes,
        SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };

    const LOG_BYTES: usize = 64 * 1024 * 1024;
    const LINE_RESERVE: usize = 2048;
    const MAX_THREADS: usize = 1024;
    const MAX_ACTIVATIONS: u64 = 4096;
    const ADMITTED: u64 = 1 << 63;
    const FRAME_BITS: u32 = 11;
    const FRAME_MASK: u64 = (1 << FRAME_BITS) - 1;
    const MAX_SOURCE_ID: u64 = (1 << (63 - FRAME_BITS)) - 1;
    const WINDOW: Duration = Duration::from_secs(30);
    const THROTTLE: Duration = Duration::from_millis(15);
    const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
    static ROOT: OnceLock<Arc<Runtime>> = OnceLock::new();
    #[cfg(test)]
    static SYNTHETIC_SAMPLE: OnceLock<Sample> = OnceLock::new();
    #[cfg(test)]
    static SYNTHETIC_ENTRY_PANIC: AtomicBool = AtomicBool::new(false);

    fn edge_sample(index: u32) -> Option<Sample> {
        #[cfg(test)]
        if SYNTHETIC_ENTRY_PANIC.swap(false, Ordering::AcqRel) {
            panic!("synthetic entry instrumentation panic");
        }
        #[cfg(test)]
        if let Some(sampled) = SYNTHETIC_SAMPLE.get() {
            return Some(*sampled);
        }
        sample(index)
    }

    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        value.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct TrackedThread {
        tid: u32,
        birth: u64,
        depth: usize,
        top_token: u64,
        per_tid_seq: u64,
        tls_block: u64,
        tls_array: u64,
        tls_slot: u64,
        diagnostic_exported: bool,
        activation: u64,
    }

    #[derive(Clone, Copy, Debug, Default)]
    struct SourceFrame {
        occupied: bool,
        source_id: u64,
        thread_slot: usize,
        parent_token: u64,
        depth: usize,
        admitted: bool,
        activation: u64,
    }

    struct FixedWriter<'a>(&'a mut Vec<u8>);

    impl Write for FixedWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.0.capacity().saturating_sub(self.0.len()) {
                return Err(io::ErrorKind::WriteZero.into());
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct State {
        log: Vec<u8>,
        records: usize,
        threads: [TrackedThread; MAX_THREADS],
        frames: [SourceFrame; MAX_THREADS],
        used_threads: usize,
        entries: u64,
        returns: u64,
        active: usize,
        source_entries: u64,
        max_nesting: usize,
        nested_entries: u64,
        throttled_skips: u64,
        // Broad unadmitted total (see ResidentStopReport::pre_admission):
        // every counted source entry that is neither admitted, nested nor
        // throttled. The close-line `pre_admission` token reports this.
        pre_admission: u64,
        last_admitted: Option<Instant>,
        throttle: Duration,
        started: Option<Instant>,
        observation_elapsed: Duration,
        reason: ResidentStopReason,
        failed: bool,
        fence_error: Option<ResidentError>,
        disarmed: bool,
        finished: bool,
    }

    impl State {
        fn new(identity: &Identity) -> Result<Self, ResidentError> {
            let mut log = Vec::new();
            log.try_reserve_exact(LOG_BYTES)
                .map_err(|_| ResidentError::MemoryAllocation)?;
            let mut state = Self {
                log,
                records: 0,
                threads: [TrackedThread::default(); MAX_THREADS],
                frames: [SourceFrame::default(); MAX_THREADS],
                used_threads: 0,
                entries: 0,
                returns: 0,
                active: 0,
                source_entries: 0,
                max_nesting: 0,
                nested_entries: 0,
                throttled_skips: 0,
                pre_admission: 0,
                last_admitted: None,
                throttle: THROTTLE,
                started: None,
                observation_elapsed: Duration::ZERO,
                reason: ResidentStopReason::WaitingForArm,
                failed: false,
                fence_error: None,
                disarmed: false,
                finished: false,
            };
            state.append(identity, Record::Header)?;
            Ok(state)
        }

        fn append(&mut self, identity: &Identity, record: Record) -> Result<(), ResidentError> {
            let before = self.log.len();
            if self.records >= CAPACITY_RECORDS
                || self.log.capacity().saturating_sub(before) < LINE_RESERVE
            {
                self.close(ResidentStopReason::CapacityLimit, true);
                return Err(ResidentError::MemoryAllocation);
            }
            if identity
                .write_record(&mut FixedWriter(&mut self.log), self.records + 1, record)
                .is_err()
                || self.log.len() - before > LINE_RESERVE
            {
                self.log.truncate(before);
                self.close(ResidentStopReason::CapacityLimit, true);
                return Err(ResidentError::MemoryAllocation);
            }
            self.records += 1;
            Ok(())
        }

        fn close(&mut self, reason: ResidentStopReason, failure: bool) {
            if matches!(
                self.reason,
                ResidentStopReason::WaitingForArm | ResidentStopReason::Observing
            ) {
                self.reason = reason;
                self.observation_elapsed = self.started.map_or(Duration::ZERO, |at| at.elapsed());
            }
            self.failed |= failure;
        }

        fn admit_capacity(&self) -> bool {
            self.entries < MAX_ACTIVATIONS
                && self.records + self.active + 4 <= CAPACITY_RECORDS
                && (self.active + 4).saturating_mul(LINE_RESERVE)
                    <= LOG_BYTES.saturating_sub(self.log.len())
        }

        /// Exact partition of counted source entries: each `source_entries`
        /// increment is counted once as admitted (`entries`), nested
        /// (`nested_entries`), throttled (`throttled_skips`) or broadly
        /// unadmitted (`pre_admission`). Checked arithmetic: overflow is
        /// inconsistency, never a wrap into false consistency.
        fn accounting_consistent(&self) -> bool {
            self.entries
                .checked_add(self.nested_entries)
                .and_then(|sum| sum.checked_add(self.throttled_skips))
                .and_then(|sum| sum.checked_add(self.pre_admission))
                .is_some_and(|sum| sum == self.source_entries)
        }

        fn begin(
            &mut self,
            identity: &Identity,
            tid: u32,
            birth: u64,
            registers: &RawFrame,
            sampled: Option<Sample>,
        ) -> u64 {
            if self.source_entries >= MAX_SOURCE_ID {
                // No source_entries increment on this path, so no category
                // increment either; the partition is over counted entries.
                self.close(ResidentStopReason::ThreadIdentityMismatch, true);
                return u64::MAX;
            }
            self.source_entries += 1;
            let slot = match self.threads[..self.used_threads]
                .iter()
                .position(|thread| thread.tid == tid)
            {
                Some(slot) if self.threads[slot].birth == birth => slot,
                Some(_) => {
                    self.pre_admission += 1;
                    self.close(ResidentStopReason::ThreadIdentityMismatch, true);
                    return u64::MAX;
                }
                None if self.used_threads < MAX_THREADS => {
                    let slot = self.used_threads;
                    self.used_threads += 1;
                    self.threads[slot].tid = tid;
                    self.threads[slot].birth = birth;
                    slot
                }
                None => {
                    self.pre_admission += 1;
                    self.close(ResidentStopReason::TrackingLimit, true);
                    return u64::MAX;
                }
            };
            let Some(frame_slot) = self.frames.iter().position(|frame| !frame.occupied) else {
                self.pre_admission += 1;
                self.close(ResidentStopReason::TrackingLimit, true);
                return u64::MAX;
            };
            let token = (self.source_entries << FRAME_BITS) | (frame_slot as u64 + 1);
            let parent_token = self.threads[slot].top_token;
            self.threads[slot].depth += 1;
            self.threads[slot].top_token = token;
            self.max_nesting = self.max_nesting.max(self.threads[slot].depth);
            self.frames[frame_slot] = SourceFrame {
                occupied: true,
                source_id: self.source_entries,
                thread_slot: slot,
                parent_token,
                depth: self.threads[slot].depth,
                admitted: false,
                activation: 0,
            };
            if self.reason != ResidentStopReason::Observing {
                // Broad unadmitted: pre-arm and post-close calls alike.
                self.pre_admission += 1;
                return token;
            }
            if self.started.is_some_and(|at| at.elapsed() >= WINDOW) {
                self.pre_admission += 1;
                self.close(ResidentStopReason::ObservationLimit, false);
                return token;
            }
            if self.threads[slot].depth != 1 {
                self.nested_entries += 1;
                return token;
            }
            if self.entries >= MAX_ACTIVATIONS {
                self.pre_admission += 1;
                self.close(ResidentStopReason::ActivationLimit, true);
                return token;
            }
            if !self.admit_capacity() {
                self.pre_admission += 1;
                self.close(ResidentStopReason::CapacityLimit, true);
                return token;
            }
            if self
                .last_admitted
                .is_some_and(|at| at.elapsed() < self.throttle)
            {
                self.throttled_skips += 1;
                return token;
            }
            let Some(sampled) = sampled else {
                self.pre_admission += 1;
                self.close(ResidentStopReason::SamplingFault, true);
                return token;
            };
            let thread = &mut self.threads[slot];
            if thread.tls_block != 0 && thread.tls_block != sampled.block {
                self.pre_admission += 1;
                self.close(ResidentStopReason::TlsBlockChanged, true);
                return token;
            }
            thread.tls_block = sampled.block;
            thread.tls_array = sampled.array;
            thread.tls_slot = sampled.slot;
            thread.per_tid_seq += 1;
            thread.activation = self.entries + 1;
            let edge = Edge {
                tid,
                per_tid_seq: thread.per_tid_seq,
                activation_id: thread.activation,
                tls_block: sampled.block,
                tls_1470: sampled.plus_1470,
                tls_1478: sampled.plus_1478,
                rax: registers.rax,
                rcx: registers.rcx,
                rdx: registers.rdx,
                r8: registers.r8,
                r9: registers.r9,
                ..Edge::default()
            };
            if self.append(identity, Record::Entry(edge)).is_err() {
                self.pre_admission += 1;
                return token;
            }
            self.entries += 1;
            self.active += 1;
            self.frames[frame_slot].admitted = true;
            self.frames[frame_slot].activation = edge.activation_id;
            self.threads[slot].top_token = token | ADMITTED;
            self.last_admitted = Some(Instant::now());
            token | ADMITTED
        }

        fn end(
            &mut self,
            identity: &Identity,
            tid: u32,
            token: u64,
            rax: u64,
            before: Option<Sample>,
            after: Option<Sample>,
        ) -> bool {
            let raw = token & FRAME_MASK;
            if raw == 0 {
                self.close(ResidentStopReason::ThreadIdentityMismatch, true);
                return false;
            }
            let frame_slot = (raw - 1) as usize;
            if frame_slot >= self.frames.len() {
                self.close(ResidentStopReason::ThreadIdentityMismatch, true);
                return false;
            }
            let frame = self.frames[frame_slot];
            let slot = frame.thread_slot;
            if !frame.occupied
                || frame.source_id != ((token & !ADMITTED) >> FRAME_BITS)
                || frame.admitted != (token & ADMITTED != 0)
                || slot >= self.used_threads
                || self.threads[slot].tid != tid
                || self.threads[slot].top_token != token
                || self.threads[slot].depth != frame.depth
                || frame.depth == 0
            {
                self.close(ResidentStopReason::ThreadIdentityMismatch, true);
                return false;
            }
            if token & ADMITTED != 0 {
                if self.active == 0
                    || frame.activation == 0
                    || self.threads[slot].activation != frame.activation
                {
                    self.close(ResidentStopReason::ThreadIdentityMismatch, true);
                    return false;
                }
                let Some((before, after)) = before.zip(after) else {
                    self.close(ResidentStopReason::SamplingFault, true);
                    return false;
                };
                let thread = &mut self.threads[slot];
                if before.block != thread.tls_block || after.block != thread.tls_block {
                    self.close(ResidentStopReason::TlsBlockChanged, true);
                    return false;
                }
                if before.plus_1478 != after.plus_1478 {
                    self.close(ResidentStopReason::RestorationFailure, true);
                    return false;
                }
                thread.per_tid_seq += 1;
                let edge = Edge {
                    tid,
                    per_tid_seq: thread.per_tid_seq,
                    activation_id: thread.activation,
                    tls_block: before.block,
                    tls_1470: before.plus_1470,
                    tls_1478: before.plus_1478,
                    rax,
                    logger_before: before.plus_1478,
                    logger_after: after.plus_1478,
                    restoration_claimed: true,
                    ..Edge::default()
                };
                if self.append(identity, Record::Return(edge)).is_err() {
                    return false;
                }
                self.returns += 1;
                self.active -= 1;
                self.threads[slot].activation = 0;
            }
            self.threads[slot].depth -= 1;
            self.threads[slot].top_token = frame.parent_token;
            self.frames[frame_slot] = SourceFrame::default();
            true
        }
    }

    struct Runtime {
        identity: Identity,
        state: Mutex<State>,
        drained: Condvar,
        wake: Condvar,
        control: Mutex<bool>,
        stopping: AtomicBool,
        source_active: AtomicUsize,
        io_failed: AtomicBool,
        completion: Mutex<Option<Result<ResidentStopReport, ResidentError>>>,
    }

    impl Runtime {
        fn source_count(&self) -> usize {
            // The assembly counter covers the complete native interval,
            // including execution before the first Rust/API call. Rust debt
            // is retained after an incomplete instrumentation edge.
            let native = ROOT
                .get()
                .filter(|root| std::ptr::eq(root.as_ref(), self))
                .map_or(0, |_| crate::resident_native::active_count());
            native.max(self.source_active.load(Ordering::Acquire))
        }

        fn report(&self) -> ResidentStopReport {
            let state = lock(&self.state);
            ResidentStopReport {
                source_disarmed: state.disarmed,
                retained: !state.disarmed,
                source_active: self.source_count(),
                active_observations: state.active,
                entries: state.entries,
                returns: state.returns,
                stop_reason: state.reason,
                source_entries: state.source_entries,
                max_nesting: state.max_nesting,
                nested_entries: state.nested_entries,
                throttled_skips: state.throttled_skips,
                pre_admission: state.pre_admission,
                observation_elapsed: if state.reason == ResidentStopReason::Observing {
                    state.started.map_or(Duration::ZERO, |at| at.elapsed())
                } else {
                    state.observation_elapsed
                },
                failed: state.failed,
                fence_error: state.fence_error,
            }
        }

        fn panic_stop(&self) {
            lock(&self.state).close(ResidentStopReason::InstrumentationPanic, true);
        }

        fn close(&self, reason: ResidentStopReason, failed: bool) {
            lock(&self.state).close(reason, failed);
        }
    }

    pub fn source_active() -> usize {
        ROOT.get()
            .map_or_else(crate::resident_native::active_count, |runtime| {
                runtime.source_count()
            })
    }

    fn current_thread_birth() -> Option<u64> {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: reads timing identity of this calling thread into local
        // fixed-size structures; no title memory or handles are retained.
        let ok = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        (ok != 0).then_some(
            (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime),
        )
    }

    fn validate_mapping(
        loaded_base: usize,
        image_size: usize,
        site: usize,
    ) -> Result<(), ResidentError> {
        let image_end = loaded_base
            .checked_add(image_size)
            .ok_or(ResidentError::InvalidImageRange)?;
        let site_end = site
            .checked_add(SUPPORTED_TITLE_ENTRY_BYTES.len())
            .ok_or(ResidentError::InvalidImageRange)?;
        if site < loaded_base || site_end > image_end {
            return Err(ResidentError::InvalidImageRange);
        }
        let mut address = loaded_base;
        let mut base_checked = false;
        loop {
            let mut region = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: queries the OS memory map and fills a local structure;
            // this does not dereference caller-supplied mapped memory.
            let got = unsafe {
                VirtualQuery(
                    address as *const _,
                    &mut region,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if got != std::mem::size_of_val(&region) {
                return Err(ResidentError::LoadedBaseMismatch);
            }
            if region.AllocationBase as usize != loaded_base {
                return Err(ResidentError::LoadedBaseMismatch);
            }
            if region.State != MEM_COMMIT || region.Type != MEM_IMAGE {
                return Err(ResidentError::MappingNotImage);
            }
            let region_end = (region.BaseAddress as usize)
                .checked_add(region.RegionSize)
                .ok_or(ResidentError::InvalidImageRange)?;
            if address < region.BaseAddress as usize || address >= region_end {
                return Err(ResidentError::InvalidImageRange);
            }
            if !base_checked {
                base_checked = true;
                address = site;
                if site != loaded_base {
                    continue;
                }
            }
            if region_end >= site_end {
                return Ok(());
            }
            address = region_end;
        }
    }

    pub fn on_entry(frame: &mut RawFrame) {
        frame.token = 0;
        let Some(runtime) = ROOT.get() else {
            return;
        };
        let _host = HostErrorGuard::new();
        runtime.source_active.fetch_add(1, Ordering::AcqRel);
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: plain OS measurement of this calling thread.
            let tid = unsafe { GetCurrentThreadId() };
            let mut state = lock(&runtime.state);
            let Some(birth) = current_thread_birth() else {
                state.close(ResidentStopReason::ThreadIdentityMismatch, true);
                frame.token = u64::MAX;
                return;
            };
            let sampled = (state.reason == ResidentStopReason::Observing)
                .then(|| edge_sample(runtime.identity.tls_index))
                .flatten();
            frame.token = state.begin(&runtime.identity, tid, birth, frame, sampled);
        }));
        if let Err(payload) = result {
            // Never run an arbitrary panic-payload destructor across the ABI.
            std::mem::forget(payload);
            runtime.panic_stop();
            frame.token = u64::MAX;
        }
    }

    pub fn on_return(frame: &mut RawFrame) {
        let Some(runtime) = ROOT.get() else {
            return;
        };
        let _host = HostErrorGuard::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            if frame.token == u64::MAX {
                return false;
            }
            // SAFETY: measured independently on the normal-return edge.
            let tid = unsafe { GetCurrentThreadId() };
            let mut state = lock(&runtime.state);
            let before = (frame.token & ADMITTED != 0)
                .then(|| edge_sample(runtime.identity.tls_index))
                .flatten();
            // No title TLS is installed or written. Check the selected block
            // again around the logger's own state preparation, independently
            // of the original call's entry snapshot.
            let after = before.and_then(|_| edge_sample(runtime.identity.tls_index));
            let checkpoint = (state.log.len(), state.records, state.returns, state.active);
            let frame_slot = ((frame.token & FRAME_MASK).saturating_sub(1)) as usize;
            let source_frame = state.frames.get(frame_slot).copied();
            let slot = source_frame.map_or(usize::MAX, |source| source.thread_slot);
            let tracked = state.threads.get(slot).copied();
            if tracked.is_none_or(|thread| current_thread_birth() != Some(thread.birth)) {
                state.close(ResidentStopReason::ThreadIdentityMismatch, true);
                return false;
            }
            let complete = state.end(
                &runtime.identity,
                tid,
                frame.token,
                frame.rax,
                before,
                after,
            );
            if complete && frame.token & ADMITTED != 0 {
                // This last read is after formatting and bookkeeping, while
                // the log is still private under the lock. Never export a
                // restoration claim contradicted by the end of instrumentation.
                let final_sample = edge_sample(runtime.identity.tls_index);
                let restored = after.zip(final_sample).is_some_and(|(expected, actual)| {
                    expected.block == actual.block && expected.plus_1478 == actual.plus_1478
                });
                if !restored {
                    state.log.truncate(checkpoint.0);
                    state.records = checkpoint.1;
                    state.returns = checkpoint.2;
                    state.active = checkpoint.3;
                    if let Some(tracked) = tracked {
                        state.threads[slot] = tracked;
                    }
                    if let Some(source) = source_frame {
                        state.frames[frame_slot] = source;
                    }
                    state.close(ResidentStopReason::RestorationFailure, true);
                    return false;
                }
            }
            complete
        }));
        match result {
            Ok(true) => {
                runtime.source_active.fetch_sub(1, Ordering::AcqRel);
                runtime.drained.notify_all();
            }
            Ok(false) => {}
            Err(payload) => {
                std::mem::forget(payload);
                runtime.panic_stop();
            }
        }
    }

    fn finalize_native(
        runtime: &Runtime,
        remove: &mut impl FnMut() -> Result<bool, ResidentError>,
    ) {
        let deadline = Instant::now() + DRAIN_TIMEOUT;
        let removed = loop {
            let mut state = lock(&runtime.state);
            while runtime.source_count() != 0 && Instant::now() < deadline {
                // Short slices also cover a normal-return notification between
                // the atomic predicate read and the condition-variable enqueue.
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(20));
                state = runtime
                    .drained
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|error| error.into_inner())
                    .0;
            }
            drop(state);
            // No state lock is held across a native thread fence. A failed
            // convergence/IP round resumes every thread before retrying within
            // the same bounded drain budget.
            match remove() {
                Ok(false) if Instant::now() < deadline => {
                    let state = lock(&runtime.state);
                    let remaining = deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(20));
                    drop(
                        runtime
                            .drained
                            .wait_timeout(state, remaining)
                            .unwrap_or_else(|error| error.into_inner()),
                    );
                }
                result => break result,
            }
        };
        let mut state = lock(&runtime.state);
        if !matches!(removed, Ok(true)) || runtime.source_count() != 0 || state.active != 0 {
            state.failed = true;
            state.fence_error = removed.err();
            return;
        }
        state.disarmed = true;
        state.failed |= !state.accounting_consistent();
        // The exact source partition must hold before any terminal record
        // is written; an inconsistent count withholds the clean footer
        // and leaves `finished` false, so completion cannot report success.
        let good = !state.failed
            && state.accounting_consistent()
            && state.reason == ResidentStopReason::ObservationLimit
            && state.entries >= 2
            && state.entries == state.returns;
        if good {
            let disarm = state.append(&runtime.identity, Record::SourceDisarm { active_pairs: 0 });
            let footer = Record::Footer {
                entries: state.entries,
                returns: state.returns,
                clean_pairs: state.returns,
                lost: 0,
                active: 0,
                observation_limit: true,
            };
            state.finished = disarm.is_ok()
                && state.append(&runtime.identity, footer).is_ok()
                && !state.failed
                && state.accounting_consistent();
        }
    }

    fn control_worker(
        runtime: Arc<Runtime>,
        mut output: File,
        arm_path: PathBuf,
        mut remove: impl FnMut() -> Result<bool, ResidentError>,
    ) {
        // SAFETY: lower this control thread's own scheduling priority.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
        // Allocated before the first loop; file I/O occurs outside the state
        // lock. Hook records append only into the fixed preallocated log.
        let mut chunk = vec![0u8; 64 * 1024];
        let mut exported = 0usize;
        let mut finalized = false;
        loop {
            if runtime.stopping.load(Ordering::Acquire) {
                let mut state = lock(&runtime.state);
                if state.reason == ResidentStopReason::Observing
                    && state.started.is_some_and(|at| at.elapsed() >= WINDOW)
                {
                    state.close(ResidentStopReason::ObservationLimit, false);
                }
                state.close(ResidentStopReason::StopRequested, false);
            } else {
                let waiting = lock(&runtime.state).reason == ResidentStopReason::WaitingForArm;
                if waiting {
                    match std::fs::symlink_metadata(&arm_path) {
                        Ok(metadata) => {
                            if !metadata.file_type().is_file() || metadata.file_type().is_symlink()
                            {
                                runtime.close(ResidentStopReason::InvalidArmFile, true);
                            } else {
                                let mut state = lock(&runtime.state);
                                let mut armed = false;
                                if state.reason == ResidentStopReason::WaitingForArm
                                    && runtime.source_count() == 0
                                    && state.threads[..state.used_threads]
                                        .iter()
                                        .all(|thread| thread.depth == 0)
                                {
                                    state.started = Some(Instant::now());
                                    state.reason = ResidentStopReason::Observing;
                                    runtime.drained.notify_all();
                                    armed = true;
                                }
                                drop(state);
                                if armed {
                                    eprintln!("title-tick-t2 armed admission=open window_ms=30000");
                                }
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(_) => runtime.close(ResidentStopReason::InvalidArmFile, true),
                    }
                }
                let mut state = lock(&runtime.state);
                if state.reason == ResidentStopReason::Observing
                    && state.started.is_some_and(|at| at.elapsed() >= WINDOW)
                {
                    state.close(ResidentStopReason::ObservationLimit, false);
                    runtime.drained.notify_all();
                }
            }
            let closing = !matches!(
                lock(&runtime.state).reason,
                ResidentStopReason::WaitingForArm | ResidentStopReason::Observing
            );
            if closing && !finalized {
                finalize_native(&runtime, &mut remove);
                finalized = true;
            }
            loop {
                let diagnostic = {
                    let mut state = lock(&runtime.state);
                    let used = state.used_threads;
                    state.threads[..used]
                        .iter_mut()
                        .find(|thread| thread.tls_block != 0 && !thread.diagnostic_exported)
                        .map(|thread| {
                            thread.diagnostic_exported = true;
                            (
                                thread.tid,
                                thread.tls_array,
                                thread.tls_slot,
                                thread.tls_block,
                            )
                        })
                };
                let Some((tid, array, slot, block)) = diagnostic else {
                    break;
                };
                let index = runtime.identity.tls_index;
                let provenance = if index == 0 {
                    "saved_os_assigned_zero"
                } else {
                    "saved_os_assigned"
                };
                eprintln!(
                    "title-tick-t2 tls_validation tid={tid} lookup=saved_loader_index saved_index={index} provenance={provenance} array=0x{array:x} selected_slot=0x{slot:x} block=0x{block:x} range_read=exact validation=each_edge"
                );
            }
            loop {
                let count = {
                    let state = lock(&runtime.state);
                    let count = state.log.len().saturating_sub(exported).min(chunk.len());
                    chunk[..count].copy_from_slice(&state.log[exported..exported + count]);
                    count
                };
                if count == 0 {
                    break;
                }
                if output.write_all(&chunk[..count]).is_err() {
                    runtime.io_failed.store(true, Ordering::Release);
                    runtime.close(ResidentStopReason::FileIo, true);
                    if !finalized {
                        finalize_native(&runtime, &mut remove);
                    }
                    finalized = true;
                    break;
                }
                exported += count;
            }
            if finalized {
                break;
            }
            let control = lock(&runtime.control);
            let _ = runtime
                .wake
                .wait_timeout(control, Duration::from_millis(20));
        }
        if output.flush().is_err() || output.sync_data().is_err() {
            runtime.io_failed.store(true, Ordering::Release);
            runtime.close(ResidentStopReason::FileIo, true);
        }
        let report = runtime.report();
        eprintln!(
            "title-tick-t2 closed reason={:?} elapsed_ms={} source_max_nesting={} source_entries={} source_active={} active_observations={} entries={} returns={} nested_entries={} throttled_skips={} pre_admission={} source_disarmed={} retained={} failed={} fence_error={:?}",
            report.stop_reason,
            report.observation_elapsed.as_millis(),
            report.max_nesting,
            report.source_entries,
            report.source_active,
            report.active_observations,
            report.entries,
            report.returns,
            report.nested_entries,
            report.throttled_skips,
            report.pre_admission,
            report.source_disarmed,
            report.retained,
            report.failed,
            report.fence_error
        );
        let result = if runtime.io_failed.load(Ordering::Acquire) {
            Err(ResidentError::FileIo)
        } else if let Some(error) = report.fence_error {
            Err(error)
        } else if !report.source_disarmed {
            Err(ResidentError::SourceRetained {
                source_active: report.source_active,
                active_observations: report.active_observations,
            })
        } else if !lock(&runtime.state).finished {
            Err(ResidentError::ObservationIncomplete)
        } else {
            Ok(report)
        };
        *lock(&runtime.completion) = Some(result);
        runtime.drained.notify_all();
    }

    /// Process-resident source handle. `Drop` closes and attempts the same
    /// native fence as explicit shutdown; failed drainage never frees state.
    pub struct ResidentLogger {
        runtime: Arc<Runtime>,
        worker: Option<JoinHandle<()>>,
        shutdown_result: Option<Result<ResidentStopReport, ResidentError>>,
    }

    impl fmt::Debug for ResidentLogger {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("ResidentLogger")
                .field("snapshot", &self.snapshot())
                .finish()
        }
    }

    impl ResidentLogger {
        pub fn snapshot(&self) -> ResidentStopReport {
            self.runtime.report()
        }

        pub fn shutdown(&mut self) -> Result<ResidentStopReport, ResidentError> {
            if let Some(result) = self.shutdown_result {
                return result;
            }
            {
                let mut state = lock(&self.runtime.state);
                if state.reason == ResidentStopReason::Observing
                    && state.started.is_some_and(|at| at.elapsed() >= WINDOW)
                {
                    state.close(ResidentStopReason::ObservationLimit, false);
                }
                state.close(ResidentStopReason::StopRequested, false);
            }
            self.runtime.stopping.store(true, Ordering::Release);
            self.runtime.wake.notify_all();
            let worker_failed = self
                .worker
                .take()
                .is_some_and(|worker| worker.join().is_err());
            let result = if worker_failed {
                Err(ResidentError::ControlThread)
            } else {
                (*lock(&self.runtime.completion)).unwrap_or(Err(ResidentError::ControlThread))
            };
            self.shutdown_result = Some(result);
            result
        }
    }

    impl Drop for ResidentLogger {
        fn drop(&mut self) {
            let _ = self.shutdown();
        }
    }

    pub unsafe fn install(
        site: usize,
        tls_index: u32,
        loaded_base: usize,
        image_size: usize,
        log_path: PathBuf,
        arm_path: PathBuf,
    ) -> Result<ResidentLogger, ResidentError> {
        if ROOT.get().is_some() {
            return Err(ResidentError::AlreadyInstalled);
        }
        validate_mapping(loaded_base, image_size, site)?;
        let mut bytes = [0u8; SUPPORTED_TITLE_ENTRY_BYTES.len()];
        if !read_exact(site, &mut bytes) || bytes != SUPPORTED_TITLE_ENTRY_BYTES {
            return Err(ResidentError::SiteBytesMismatch);
        }
        // Recheck immediately before claiming the fresh log. create_new is
        // exclusive and rejects existing files, directories and reparse links.
        if std::fs::symlink_metadata(&arm_path).is_ok() {
            return Err(ResidentError::InvalidPaths);
        }
        let output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&log_path)
            .map_err(|_| ResidentError::FileIo)?;
        // Windows aliases (case, parent junctions and trailing-dot rules) can
        // make distinct path spellings refer to the log we just created.
        // Rechecking the arm path catches this before exposing native code.
        match std::fs::symlink_metadata(&arm_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(ResidentError::InvalidPaths),
        }
        // SAFETY: plain OS process identity, no title access.
        let pid = unsafe { GetCurrentProcessId() };
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let identity = Identity {
            session_id: format!("t2_{pid}_{epoch:x}"),
            loaded_base: loaded_base as u64,
            tls_index,
        };
        let state = State::new(&identity)?;
        let runtime = Arc::new(Runtime {
            identity,
            state: Mutex::new(state),
            drained: Condvar::new(),
            wake: Condvar::new(),
            control: Mutex::new(false),
            stopping: AtomicBool::new(false),
            source_active: AtomicUsize::new(0),
            io_failed: AtomicBool::new(false),
            completion: Mutex::new(None),
        });
        // Start the worker first. A spawn failure therefore cannot leave a
        // patched source with no owner. It waits until installation sends the
        // complete NativePatch; a failed install closes this channel instead.
        let (sender, receiver) = std::sync::mpsc::sync_channel::<NativePatch>(1);
        let worker_runtime = runtime.clone();
        let worker = thread::Builder::new()
            .name("title-tick-t2-control".into())
            .spawn(move || {
                if let Ok(mut patch) = receiver.recv() {
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        control_worker(worker_runtime.clone(), output, arm_path, || {
                            patch.try_remove()
                        });
                    }));
                    if let Err(payload) = result {
                        std::mem::forget(payload);
                        worker_runtime.close(ResidentStopReason::InstrumentationPanic, true);
                        *lock(&worker_runtime.completion) = Some(Err(ResidentError::ControlThread));
                        worker_runtime.drained.notify_all();
                    }
                }
            })
            .map_err(|_| ResidentError::ControlThread)?;
        // The root remains valid even if a partial native install or original
        // nonlocal exit prevents this function from returning a handle.
        if ROOT.set(runtime.clone()).is_err() {
            drop(sender);
            let _ = worker.join();
            return Err(ResidentError::AlreadyInstalled);
        }
        // SAFETY: this function has the public install's pre-start contract.
        let patch = match unsafe { crate::resident_native::install_site(site) } {
            Ok(patch) => patch,
            Err(error) => {
                runtime.close(ResidentStopReason::StopRequested, true);
                drop(sender);
                let _ = worker.join();
                return Err(error);
            }
        };
        if sender.send(patch).is_err() {
            runtime.close(ResidentStopReason::StopRequested, true);
            return Err(ResidentError::PatchRetained);
        }
        Ok(ResidentLogger {
            runtime,
            worker: Some(worker),
            shutdown_result: None,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        mod fault_cases {
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/resident_fault_tests.rs"
            ));
        }
        fn identity() -> Identity {
            Identity {
                session_id: "unit_only".into(),
                loaded_base: 0x180000000,
                tls_index: 7,
            }
        }
        fn registers() -> RawFrame {
            // SAFETY: the raw frame contains only numeric carriers and arrays.
            unsafe { std::mem::zeroed() }
        }
        fn sampled(block: u64, value: u64) -> Option<Sample> {
            Some(Sample {
                block,
                plus_1470: value,
                plus_1478: value + 1,
                ..Sample::default()
            })
        }
        fn open(state: &mut State) {
            state.reason = ResidentStopReason::Observing;
            state.started = Some(Instant::now());
            state.throttle = Duration::ZERO;
        }

        #[test]
        fn source_accounting_categorizes_all_admission_paths_once() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            // Before admission opens, the call is a bypass (not an admission,
            // nesting or throttle skip) and counts toward the broad
            // `pre_admission` unadmitted total.
            let pre = state.begin(&identity, 17, 1, &registers(), None);
            assert!(state.end(&identity, 17, pre, 0, None, None));
            assert_eq!(
                (state.source_entries, state.entries, state.pre_admission),
                (1, 0, 1)
            );
            assert!(state.accounting_consistent());
            open(&mut state);
            let first = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            let nested = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert!(state.end(&identity, 17, nested, 0, None, None));
            assert!(state.end(
                &identity,
                17,
                first,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            state.throttle = Duration::from_secs(10);
            state.last_admitted = Some(Instant::now());
            let throttled = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert!(state.end(&identity, 17, throttled, 0, None, None));
            state.close(ResidentStopReason::ObservationLimit, false);
            let closed = state.begin(&identity, 17, 1, &registers(), None);
            assert!(state.end(&identity, 17, closed, 0, None, None));
            // Five counted source entries partition exactly once: one admitted,
            // one nested and one throttled while open, plus two broadly
            // unadmitted (the pre-arm call above and this post-close call),
            // which the close-line `pre_admission` token reports as one total.
            assert_eq!(
                (
                    state.source_entries,
                    state.entries,
                    state.nested_entries,
                    state.throttled_skips,
                    state.pre_admission
                ),
                (5, 1, 1, 1, 2)
            );
            assert_eq!(
                state.source_entries,
                state.entries + state.nested_entries + state.throttled_skips + state.pre_admission
            );
            assert!(state.accounting_consistent());
        }

        #[test]
        fn source_accounting_retains_sampling_identity_tracking_and_capacity_rejections() {
            for case in 0..8 {
                let identity = identity();
                let mut state = State::new(&identity).unwrap();
                open(&mut state);
                match case {
                    0 => state.started = Some(Instant::now() - WINDOW),
                    1 => {
                        state.entries = MAX_ACTIVATIONS;
                        state.source_entries = MAX_ACTIVATIONS;
                    }
                    2 => state.records = CAPACITY_RECORDS,
                    3 => {} // Missing sample.
                    4 => {
                        state.used_threads = 1;
                        state.threads[0] = TrackedThread {
                            tid: 17,
                            birth: 1,
                            tls_block: 0x2000,
                            ..TrackedThread::default()
                        };
                    }
                    5 => {
                        state.used_threads = 1;
                        state.threads[0] = TrackedThread {
                            tid: 17,
                            birth: 2,
                            ..TrackedThread::default()
                        };
                    }
                    6 => state.used_threads = MAX_THREADS,
                    7 => state.frames.fill(SourceFrame {
                        occupied: true,
                        ..SourceFrame::default()
                    }),
                    _ => unreachable!(),
                }
                let entries_before = state.entries;
                let source_before = state.source_entries;
                let token = state.begin(
                    &identity,
                    17,
                    1,
                    &registers(),
                    if case == 3 { None } else { sampled(0x1000, 5) },
                );
                assert!(token == u64::MAX || token & ADMITTED == 0, "case {case}");
                assert_eq!(state.source_entries, source_before + 1, "case {case}");
                assert_eq!(state.entries, entries_before, "case {case}");
                // Every rejected counted entry (expiry, activation/capacity,
                // sampling, TLS change, identity/tracking limits) falls in
                // the broad unadmitted total, never in nested/throttled, and
                // the partition still holds exactly once.
                assert_eq!(state.pre_admission, 1, "case {case}");
                assert_eq!(
                    (state.nested_entries, state.throttled_skips),
                    (0, 0),
                    "case {case}"
                );
                assert!(state.accounting_consistent(), "case {case}");
            }
        }

        #[test]
        fn source_accounting_detects_an_uncounted_source_entry() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            // A counted source entry in no category breaks the partition the
            // clean-footer gate relies on; categorizing it restores it.
            state.source_entries = 1;
            assert!(!state.accounting_consistent());
            state.pre_admission = 1;
            assert!(state.accounting_consistent());
        }

        #[test]
        fn source_accounting_keeps_an_entry_whose_record_cannot_be_written() {
            let mut identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            // Exceed the per-record bound after the valid header was written.
            // The entry formatter must roll back bytes without losing its call.
            identity.session_id = "x".repeat(LINE_RESERVE * 2);
            let before_bytes = state.log.len();
            let token = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert_eq!(token & ADMITTED, 0);
            assert_eq!(
                (state.source_entries, state.entries, state.pre_admission),
                (1, 0, 1)
            );
            assert_eq!(state.log.len(), before_bytes);
            assert_eq!(state.records, 1);
            assert!(state.failed && state.accounting_consistent());
        }

        #[test]
        fn observed_pairs_track_concurrent_tids_and_both_sequences() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let a = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            let b = state.begin(&identity, 18, 2, &registers(), sampled(0x2000, 9));
            assert_eq!(state.active, 2);
            assert!(state.end(
                &identity,
                18,
                b,
                44,
                sampled(0x2000, 20),
                sampled(0x2000, 20)
            ));
            assert!(state.end(
                &identity,
                17,
                a,
                45,
                sampled(0x1000, 30),
                sampled(0x1000, 30)
            ));
            assert_eq!((state.entries, state.returns, state.active), (2, 2, 0));
            assert_eq!(state.threads[0].per_tid_seq, 2);
            assert_eq!(state.threads[1].per_tid_seq, 2);
            assert!(!state.failed);
            assert_eq!(state.records, 5);
        }

        #[test]
        fn nested_depth_is_excluded_not_failed() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            let bypass = state.begin(&identity, 17, 1, &registers(), None);
            open(&mut state);
            let nested = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert_eq!(state.reason, ResidentStopReason::Observing);
            assert_eq!(state.nested_entries, 1);
            assert_eq!(state.entries, 0);
            assert!(state.end(&identity, 17, nested, 0, None, None));
            assert!(state.end(&identity, 17, bypass, 0, None, None));
            assert_eq!(state.threads[0].depth, 0);
            assert!(!state.failed);
        }

        #[test]
        fn nested_depth_after_open_does_not_admit_or_fail() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let outer = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            let nested = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 6));
            assert_ne!(outer & ADMITTED, 0);
            assert_eq!(nested & ADMITTED, 0);
            assert_eq!((state.entries, state.nested_entries), (1, 1));
            assert!(state.end(&identity, 17, nested, 0, None, None));
            assert!(state.end(
                &identity,
                17,
                outer,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            assert_eq!((state.entries, state.returns, state.active), (1, 1, 0));
            assert!(!state.failed);
        }

        #[test]
        fn throttle_limits_admitted_pairs() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            state.throttle = Duration::from_millis(15);
            let first = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert_ne!(first & ADMITTED, 0);
            assert!(state.end(
                &identity,
                17,
                first,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            // Pin the throttle origin so a descheduled test thread cannot
            // turn the second call into a late admission.
            state.last_admitted = Some(Instant::now());
            let second = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 6));
            assert_eq!(second & ADMITTED, 0);
            assert_eq!((state.entries, state.throttled_skips), (1, 1));
            assert!(state.end(&identity, 17, second, 0, None, None));
            assert_eq!((state.entries, state.returns, state.active), (1, 1, 0));
            assert!(!state.failed);
        }

        #[test]
        fn throttle_zero_admits_every_outer_call() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let first = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert_ne!(first & ADMITTED, 0);
            assert!(state.end(
                &identity,
                17,
                first,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            let second = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 6));
            assert_ne!(second & ADMITTED, 0);
            assert!(state.end(
                &identity,
                17,
                second,
                0,
                sampled(0x1000, 6),
                sampled(0x1000, 6)
            ));
            assert_eq!(state.throttled_skips, 0);
        }

        #[test]
        fn max_nesting_is_recorded_without_failure() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let outer = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            let d2 = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 6));
            let d3 = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 7));
            let d4 = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 8));
            assert_eq!(state.max_nesting, 4);
            assert_eq!(state.nested_entries, 3);
            assert!(state.end(&identity, 17, d4, 0, None, None));
            assert!(state.end(&identity, 17, d3, 0, None, None));
            assert!(state.end(&identity, 17, d2, 0, None, None));
            assert!(state.end(
                &identity,
                17,
                outer,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            assert_eq!(state.threads[0].depth, 0);
            assert!(!state.failed);
        }

        #[test]
        fn close_during_nested_call_keeps_admitted_returns() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let outer = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            let nested = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 6));
            state.close(ResidentStopReason::ObservationLimit, false);
            assert!(state.end(&identity, 17, nested, 0, None, None));
            assert!(state.end(
                &identity,
                17,
                outer,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            assert_eq!(state.reason, ResidentStopReason::ObservationLimit);
            assert_eq!((state.entries, state.returns, state.active), (1, 1, 0));
            assert!(!state.failed);
        }

        #[test]
        fn stale_and_duplicate_tokens_cannot_close_a_newer_activation() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let old = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert!(state.end(
                &identity,
                17,
                old,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            let fresh = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert_ne!(old, fresh);
            assert!(!state.end(
                &identity,
                17,
                old,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            assert_eq!((state.active, state.returns), (1, 1));
            assert!(state.end(
                &identity,
                17,
                fresh,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            assert!(!state.end(
                &identity,
                17,
                fresh,
                0,
                sampled(0x1000, 5),
                sampled(0x1000, 5)
            ));
            assert_eq!((state.active, state.returns), (0, 2));
            assert!(state.failed);
        }

        #[test]
        fn non_lifo_and_forged_admission_tokens_retain_debt() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            let parent = state.begin(&identity, 17, 1, &registers(), None);
            let nested = state.begin(&identity, 17, 1, &registers(), None);
            assert!(!state.end(&identity, 17, parent, 0, None, None));
            assert_eq!(state.threads[0].depth, 2);
            assert!(!state.end(&identity, 17, nested | ADMITTED, 0, None, None));
            assert_eq!(state.threads[0].depth, 2);
            assert!(state.end(&identity, 17, nested, 0, None, None));
            assert!(state.end(&identity, 17, parent, 0, None, None));
            assert_eq!(state.threads[0].depth, 0);
            assert!(state.failed);
        }

        #[test]
        fn tid_reuse_is_detected_by_os_creation_identity() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            let first = state.begin(&identity, 17, 1, &registers(), None);
            assert!(state.end(&identity, 17, first, 0, None, None));
            assert_eq!(state.begin(&identity, 17, 2, &registers(), None), u64::MAX);
            assert_eq!(state.reason, ResidentStopReason::ThreadIdentityMismatch);
            assert!(state.failed);
        }

        #[test]
        fn sampling_fault_on_return_keeps_active_debt_and_open_pair() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let token = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert!(!state.end(&identity, 17, token, 0, None, None));
            assert_eq!((state.active, state.returns), (1, 0));
            assert!(state.failed);
        }

        #[test]
        fn close_reserves_returns_and_never_reopens() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let token = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            state.close(ResidentStopReason::ObservationLimit, false);
            let bypass = state.begin(&identity, 18, 2, &registers(), None);
            assert!(state.end(&identity, 18, bypass, 0, None, None));
            assert!(state.end(
                &identity,
                17,
                token,
                0,
                sampled(0x1000, 7),
                sampled(0x1000, 7)
            ));
            assert_eq!((state.entries, state.returns), (1, 1));
            state.close(ResidentStopReason::StopRequested, false);
            assert_eq!(state.reason, ResidentStopReason::ObservationLimit);
        }

        #[test]
        fn fixed_storage_cannot_grow_or_overwrite() {
            let mut bytes = Vec::with_capacity(8);
            bytes.extend_from_slice(b"1234567");
            let capacity = bytes.capacity();
            assert!(FixedWriter(&mut bytes).write_all(b"89").is_err());
            assert_eq!(bytes, b"1234567");
            assert_eq!(bytes.capacity(), capacity);
        }

        #[test]
        fn activation_limit_stops_without_growing_or_overwriting_the_log() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            let allocation = state.log.as_ptr();
            let capacity = state.log.capacity();
            for _ in 0..MAX_ACTIVATIONS {
                let token = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
                assert_ne!(token & ADMITTED, 0);
                assert!(state.end(
                    &identity,
                    17,
                    token,
                    99,
                    sampled(0x1000, 5),
                    sampled(0x1000, 5)
                ));
            }
            let bytes = state.log.len();
            let bypass = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
            assert_eq!(bypass & ADMITTED, 0);
            assert!(state.end(&identity, 17, bypass, 99, None, None));
            assert_eq!(state.reason, ResidentStopReason::ActivationLimit);
            assert!(state.failed);
            assert_eq!(
                (state.entries, state.returns, state.active),
                (4096, 4096, 0)
            );
            assert_eq!(state.records, 8193);
            assert_eq!(state.log.len(), bytes);
            assert_eq!(state.log.capacity(), capacity);
            assert_eq!(state.log.as_ptr(), allocation);
            assert!(state.log.len() <= LOG_BYTES);
        }

        #[test]
        fn prearm_thread_tracking_capacity_is_bounded_and_never_evicts() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            for tid in 1..=MAX_THREADS as u32 {
                let token = state.begin(&identity, tid, u64::from(tid), &registers(), None);
                assert!(state.end(&identity, tid, token, 0, None, None));
            }
            assert_eq!(state.used_threads, MAX_THREADS);
            assert_eq!(
                state.begin(&identity, MAX_THREADS as u32 + 1, 1, &registers(), None),
                u64::MAX
            );
            assert_eq!(state.reason, ResidentStopReason::TrackingLimit);
            assert!(state.failed);
            assert_eq!(state.records, 1);
            assert_eq!(state.threads[0].tid, 1);
        }

        #[test]
        fn production_mapping_rejects_a_shifted_base_and_private_memory() {
            let here = validate_mapping as *const () as usize;
            let mut region = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: queries the code page of this test binary itself.
            assert_ne!(
                unsafe {
                    VirtualQuery(
                        here as *const _,
                        &mut region,
                        std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                    )
                },
                0
            );
            let base = region.AllocationBase as usize;
            assert_eq!(
                validate_mapping(base + 1, here - base + 32, here),
                Err(ResidentError::LoadedBaseMismatch)
            );
            assert_eq!(validate_mapping(base, here - base + 32, here), Ok(()));
            use windows_sys::Win32::System::Memory::{
                MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
            };
            // SAFETY: creates and later releases a single private test page.
            let allocation = unsafe {
                VirtualAlloc(
                    std::ptr::null(),
                    4096,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                )
            };
            assert!(!allocation.is_null());
            assert_eq!(
                validate_mapping(allocation as usize, 4096, allocation as usize + 16),
                Err(ResidentError::MappingNotImage)
            );
            assert_ne!(unsafe { VirtualFree(allocation, 0, MEM_RELEASE) }, 0);
        }

        #[test]
        fn fence_error_withholds_terminal_records_and_worker_completion() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            for _ in 0..2 {
                let token = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
                assert!(state.end(
                    &identity,
                    17,
                    token,
                    123,
                    sampled(0x1000, 8),
                    sampled(0x1000, 8)
                ));
            }
            state.started = Some(Instant::now() - WINDOW);
            state.close(ResidentStopReason::ObservationLimit, false);
            let runtime = Arc::new(Runtime {
                identity,
                state: Mutex::new(state),
                drained: Condvar::new(),
                wake: Condvar::new(),
                control: Mutex::new(false),
                stopping: AtomicBool::new(false),
                source_active: AtomicUsize::new(0),
                io_failed: AtomicBool::new(false),
                completion: Mutex::new(None),
            });
            let root = std::env::temp_dir().join("opencode").join(format!(
                "t2-fence-error-{}-{:x}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let log = root.join("incomplete.ndjson");
            let file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&log)
                .unwrap();
            control_worker(runtime.clone(), file, root.join("unused.arm"), || {
                Err(ResidentError::PatchRetained)
            });
            let state = lock(&runtime.state);
            assert!(state.failed);
            assert_eq!(state.fence_error, Some(ResidentError::PatchRetained));
            assert!(!state.disarmed && !state.finished);
            let records = std::fs::read_to_string(&log).unwrap();
            assert!(records.contains("\"kind\":\"header\""));
            assert_eq!(records.matches("\"kind\":\"entry\"").count(), 2);
            assert_eq!(records.matches("\"kind\":\"return\"").count(), 2);
            assert!(!records.contains("source_disarm"));
            assert!(!records.contains("footer"));
            assert_eq!(
                *lock(&runtime.completion),
                Some(Err(ResidentError::PatchRetained))
            );
            drop(state);
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn synthetic_state_fixture_matches_external_live_schema_verifier() {
            let identity = identity();
            let mut state = State::new(&identity).unwrap();
            open(&mut state);
            for _ in 0..2 {
                let token = state.begin(&identity, 17, 1, &registers(), sampled(0x1000, 5));
                assert!(state.end(
                    &identity,
                    17,
                    token,
                    123,
                    sampled(0x1000, 8),
                    sampled(0x1000, 8)
                ));
            }
            state.started = Some(Instant::now() - WINDOW);
            state.close(ResidentStopReason::ObservationLimit, false);
            let runtime = Runtime {
                identity,
                state: Mutex::new(state),
                drained: Condvar::new(),
                wake: Condvar::new(),
                control: Mutex::new(false),
                stopping: AtomicBool::new(false),
                source_active: AtomicUsize::new(0),
                io_failed: AtomicBool::new(false),
                completion: Mutex::new(None),
            };
            // This fence is a unit-fixture assertion only. No native source is
            // installed in this test, and the output is never live evidence.
            finalize_native(&runtime, &mut || Ok(true));
            let root = std::env::temp_dir().join("opencode").join(format!(
                "synthetic-resident-schema-{}-{:x}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let log = root.join("synthetic-state-fixture-not-live.ndjson");
            std::fs::write(&log, &lock(&runtime.state).log).unwrap();
            let stdout = root.join("verifier.stdout.txt");
            let stderr = root.join("verifier.stderr.txt");
            let verifier = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/title-tick/Verify-TitleTickLog.ps1");
            let mut child = std::process::Command::new("pwsh")
                .args(["-NoProfile", "-NonInteractive", "-File"])
                .arg(verifier)
                .arg("-LogPath")
                .arg(&log)
                .args(["-ExpectedEvidenceKind", "LiveProposed"])
                .args(["-ExpectedLoadedBase", "0x180000000"])
                .stdin(std::process::Stdio::null())
                .stdout(File::create(&stdout).unwrap())
                .stderr(File::create(&stderr).unwrap())
                .spawn()
                .expect("PowerShell 7 verifier must be available");
            let deadline = Instant::now() + Duration::from_secs(30);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "synthetic schema verifier timed out; fixture at {}",
                        root.display()
                    );
                }
                thread::sleep(Duration::from_millis(10));
            };
            let text = std::fs::read_to_string(&stdout).unwrap();
            let errors = std::fs::read_to_string(&stderr).unwrap();
            assert!(
                status.success(),
                "synthetic fixture failed consistency: {text}\n{errors}"
            );
            assert!(text.lines().any(|line| line == "RECORDS_CONSISTENT"));
            assert!(text.contains("T2_STATUS=NOT_RUN_UNPROVEN"));
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn control_worker_waits_for_arm_and_expires_without_source_callbacks() {
            let identity = identity();
            let state = State::new(&identity).unwrap();
            let runtime = Arc::new(Runtime {
                identity,
                state: Mutex::new(state),
                drained: Condvar::new(),
                wake: Condvar::new(),
                control: Mutex::new(false),
                stopping: AtomicBool::new(false),
                source_active: AtomicUsize::new(0),
                io_failed: AtomicBool::new(false),
                completion: Mutex::new(None),
            });
            let root = std::env::temp_dir().join("opencode").join(format!(
                "t2-control-{}-{:x}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let arm = root.join("arm");
            let log = root.join("trace.ndjson");
            let file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&log)
                .unwrap();
            let worker_runtime = runtime.clone();
            let worker_arm = arm.clone();
            let worker = thread::spawn(move || {
                control_worker(worker_runtime, file, worker_arm, || Ok(false))
            });
            assert_eq!(
                lock(&runtime.state).reason,
                ResidentStopReason::WaitingForArm
            );
            std::fs::write(&arm, b"").unwrap();
            runtime.wake.notify_all();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut state = lock(&runtime.state);
            while state.reason == ResidentStopReason::WaitingForArm && Instant::now() < deadline {
                state = runtime
                    .drained
                    .wait_timeout(state, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
            assert_eq!(state.reason, ResidentStopReason::Observing);
            state.started = Some(Instant::now() - WINDOW);
            drop(state);
            runtime.wake.notify_all();
            let mut state = lock(&runtime.state);
            while state.reason == ResidentStopReason::Observing && Instant::now() < deadline {
                state = runtime
                    .drained
                    .wait_timeout(state, Duration::from_millis(50))
                    .unwrap()
                    .0;
            }
            assert_eq!(state.reason, ResidentStopReason::ObservationLimit);
            assert_eq!(state.entries, 0);
            drop(state);
            // The still-present arm file cannot reopen an expired observation.
            runtime.stopping.store(true, Ordering::Release);
            runtime.wake.notify_all();
            worker.join().unwrap();
            let log = std::fs::read_to_string(&log).unwrap();
            assert!(log.contains("\"schema\":\"title-tick-log/1\""));
            assert!(!log.contains("source_disarm"));
            assert!(!log.contains("footer"));
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn synthetic_native_resident_child() {
            let Some(root) = std::env::var_os("SENTINEL_T2_SYNTHETIC_CHILD_DIR") else {
                return;
            };
            let root = PathBuf::from(root);
            // This private child uses generated executable code and an explicit
            // scalar sample. It neither authenticates nor reads a title image.
            SYNTHETIC_SAMPLE
                .set(Sample {
                    array: 0x5000,
                    slot: 0x5038,
                    block: 0x1000,
                    plus_1470: 0x55,
                    plus_1478: 0x66,
                })
                .unwrap();
            use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
            use windows_sys::Win32::System::Memory::{
                MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
            };
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let fixture = unsafe {
                VirtualAlloc(
                    std::ptr::null(),
                    4096,
                    MEM_RESERVE | MEM_COMMIT,
                    PAGE_READWRITE,
                )
            };
            assert!(!fixture.is_null());
            const BODY: [u8; 26] = [
                0x48, 0x89, 0xc8, 0x48, 0x01, 0xd0, 0x4c, 0x01, 0xc0, 0x4c, 0x01, 0xc8, 0x48, 0x83,
                0xc4, 0x30, 0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f,
            ];
            unsafe {
                std::ptr::copy_nonoverlapping(
                    SUPPORTED_TITLE_ENTRY_BYTES.as_ptr(),
                    fixture.cast(),
                    14,
                );
                std::ptr::copy_nonoverlapping(
                    BODY.as_ptr(),
                    fixture.cast::<u8>().add(14),
                    BODY.len(),
                );
                fixture.cast::<u8>().add(14 + BODY.len()).write(0xc3);
                let mut protection = 0;
                assert_ne!(
                    VirtualProtect(fixture, 4096, PAGE_EXECUTE_READ, &mut protection),
                    0
                );
                assert_ne!(
                    FlushInstructionCache(GetCurrentProcess(), fixture, 14 + BODY.len() + 1),
                    0
                );
            }
            let identity = identity();
            let runtime = Arc::new(Runtime {
                state: Mutex::new(State::new(&identity).unwrap()),
                identity,
                drained: Condvar::new(),
                wake: Condvar::new(),
                control: Mutex::new(false),
                stopping: AtomicBool::new(false),
                source_active: AtomicUsize::new(0),
                io_failed: AtomicBool::new(false),
                completion: Mutex::new(None),
            });
            ROOT.set(runtime.clone())
                .unwrap_or_else(|_| panic!("child root must be fresh"));
            let mut patch =
                unsafe { crate::resident_native::install_site(fixture as usize) }.unwrap();
            let log = root.join("synthetic-native-resident-not-live.ndjson");
            let arm = root.join("synthetic-native-resident.arm");
            let output = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&log)
                .unwrap();
            let worker_runtime = runtime.clone();
            let worker_arm = arm.clone();
            let worker = thread::spawn(move || {
                control_worker(worker_runtime, output, worker_arm, || patch.try_remove())
            });
            type Fixture = unsafe extern "system" fn(u64, u64, u64, u64, u64, u64) -> u64;
            let call: Fixture = unsafe { std::mem::transmute(fixture) };
            // Closed source forwarding is real even before any arm file exists.
            assert_eq!(unsafe { call(1, 2, 3, 4, 5, 6) }, 10);
            assert_eq!(lock(&runtime.state).entries, 0);
            std::fs::write(&arm, b"").unwrap();
            runtime.wake.notify_all();
            let admission_deadline = Instant::now() + Duration::from_secs(3);
            let mut state = lock(&runtime.state);
            while state.reason == ResidentStopReason::WaitingForArm
                && Instant::now() < admission_deadline
            {
                state = runtime
                    .drained
                    .wait_timeout(state, Duration::from_millis(20))
                    .unwrap()
                    .0;
            }
            assert_eq!(state.reason, ResidentStopReason::Observing);
            drop(state);
            assert_eq!(unsafe { call(1, 2, 3, 4, 5, 6) }, 10);
            // The live gate admits at most one outermost pair per 15 ms. Wait
            // past the throttle so this second call is a distinct admission,
            // not a skipped same-instant call.
            thread::sleep(Duration::from_millis(20));
            assert_eq!(unsafe { call(9, 8, 7, 6, 5, 4) }, 30);
            // Exercise the actual monotonic 30-second worker deadline without
            // backdating the start or waiting for a title/main-thread join.
            let completion_deadline = Instant::now() + WINDOW + Duration::from_secs(8);
            let mut state = lock(&runtime.state);
            while lock(&runtime.completion).is_none() && Instant::now() < completion_deadline {
                state = runtime
                    .drained
                    .wait_timeout(state, Duration::from_millis(20))
                    .unwrap()
                    .0;
            }
            drop(state);
            let completed = (*lock(&runtime.completion))
                .expect("native resident worker must complete autonomously")
                .unwrap();
            assert!(completed.source_disarmed);
            assert!(!completed.retained);
            assert_eq!((completed.entries, completed.returns), (2, 2));
            assert!(completed.observation_elapsed >= WINDOW);
            worker.join().unwrap();
            let source_entries = runtime.report().source_entries;
            assert_eq!(unsafe { call(7, 7, 7, 7, 7, 7) }, 28);
            assert_eq!(
                runtime.report().source_entries,
                source_entries,
                "no source callbacks after native removal"
            );
            let mut restored = [0u8; 14];
            assert!(read_exact(fixture as usize, &mut restored));
            assert_eq!(restored, SUPPORTED_TITLE_ENTRY_BYTES);
            let mut verifier = std::process::Command::new("pwsh")
                .args(["-NoProfile", "-NonInteractive", "-File"])
                .arg(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../tools/title-tick/Verify-TitleTickLog.ps1"),
                )
                .arg("-LogPath")
                .arg(&log)
                .args(["-ExpectedEvidenceKind", "LiveProposed"])
                .args(["-ExpectedLoadedBase", "0x180000000"])
                .spawn()
                .unwrap();
            let verifier_deadline = Instant::now() + Duration::from_secs(10);
            let status = loop {
                if let Some(status) = verifier.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= verifier_deadline {
                    let _ = verifier.kill();
                    let _ = verifier.wait();
                    panic!("synthetic native schema verifier timed out");
                }
                thread::sleep(Duration::from_millis(10));
            };
            assert!(
                status.success(),
                "synthetic native output must match the external schema verifier"
            );
        }

        #[test]
        fn synthetic_native_resident_runs_in_an_isolated_process() {
            let root = std::env::temp_dir().join("opencode").join(format!(
                "synthetic-native-resident-{}-{:x}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let stdout = root.join("child.stdout.txt");
            let stderr = root.join("child.stderr.txt");
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "resident::platform::tests::synthetic_native_resident_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("SENTINEL_T2_SYNTHETIC_CHILD_DIR", &root)
                .stdin(std::process::Stdio::null())
                .stdout(File::create(&stdout).unwrap())
                .stderr(File::create(&stderr).unwrap())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(45);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "synthetic native child timed out; fixture at {}",
                        root.display()
                    );
                }
                thread::sleep(Duration::from_millis(20));
            };
            let output = std::fs::read_to_string(&stdout).unwrap();
            let errors = std::fs::read_to_string(&stderr).unwrap();
            assert!(
                status.success(),
                "synthetic native resident child failed:\n{output}\n{errors}"
            );
            assert!(output.lines().any(|line| line == "RECORDS_CONSISTENT"));
            assert!(errors.contains("source_disarmed=true retained=false"));
            assert!(errors.contains("lookup=saved_loader_index"));
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_gate_requires_actual_bounds_and_saved_index() {
        let digest = *SUPPORTED_TITLE_SHA256.as_bytes();
        let size = SUPPORTED_TITLE_TARGET_RVA as usize + SUPPORTED_TITLE_ENTRY_BYTES.len();
        assert_eq!(
            identity_gate([0; 32], SUPPORTED_TITLE_PREFERRED_BASE, 1, size, Some(0)),
            Err(ResidentError::OriginalHashMismatch)
        );
        assert_eq!(
            identity_gate(digest, 0, 1, size, Some(0)),
            Err(ResidentError::PreferredBaseMismatch)
        );
        assert_eq!(
            identity_gate(digest, SUPPORTED_TITLE_PREFERRED_BASE, 0, size, Some(0)),
            Err(ResidentError::MissingLoadedBase)
        );
        assert_eq!(
            identity_gate(digest, SUPPORTED_TITLE_PREFERRED_BASE, 1, size - 1, Some(0)),
            Err(ResidentError::InvalidImageRange)
        );
        assert_eq!(
            identity_gate(
                digest,
                SUPPORTED_TITLE_PREFERRED_BASE,
                usize::MAX - size,
                size + 1,
                Some(0)
            ),
            Err(ResidentError::InvalidImageRange)
        );
        assert_eq!(
            identity_gate(digest, SUPPORTED_TITLE_PREFERRED_BASE, 1, size, None),
            Err(ResidentError::MissingTlsIndex)
        );
        assert_eq!(
            identity_gate(
                digest,
                SUPPORTED_TITLE_PREFERRED_BASE,
                1,
                size,
                Some(u32::MAX)
            ),
            Err(ResidentError::InvalidTlsIndex)
        );
        assert!(identity_gate(digest, SUPPORTED_TITLE_PREFERRED_BASE, 1, size, Some(0)).is_ok());
    }

    #[test]
    fn sha256_is_not_loader_blake3_identity() {
        assert_eq!(
            original_sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );
    }
}
