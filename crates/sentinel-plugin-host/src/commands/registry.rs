use super::{
    CommandSpec, OutputKind, ValidationError, Value, split_request, validate_args, validate_name,
};
use sentinel_plugin_abi::{
    COMMAND_ARGS_MAX, COMMAND_OUT_MAX, CommandFn, CommandHandle, HOST_STATUS_BAD_STATE,
    HOST_STATUS_BOUNDS, HOST_STATUS_DUPLICATE, HOST_STATUS_INVALID_ARG, HOST_STATUS_NOT_FOUND,
    HOST_STATUS_OK, HOST_STATUS_PANIC, HOST_STATUS_UNSUPPORTED, HOST_STATUS_WOULD_DEADLOCK,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Identity is supplied by the host, never by a plugin registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerSession {
    owner: u64,
    session: u64,
}

impl OwnerSession {
    pub fn owner_id(self) -> u64 {
        self.owner
    }
    pub fn session_id(self) -> u64 {
        self.session
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopedCommandHandle {
    owner: OwnerSession,
    value: CommandHandle,
}

impl ScopedCommandHandle {
    pub fn owner(self) -> OwnerSession {
        self.owner
    }
    pub fn value(self) -> CommandHandle {
        self.value
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchStatus {
    Ok,
    InvalidInput,
    Bounds,
    Duplicate,
    NotFound,
    Loading,
    Closed,
    Busy,
    WrongOwner,
    Quota,
    StaleCursor,
    CallbackFailed,
    Panicked,
    Overflow,
    BadOutput,
    BadState,
    WouldDeadlock,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionState {
    NotStarted,
    Started,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleError {
    pub status: DispatchStatus,
    pub diagnostic: String,
    pub argument: Option<String>,
    pub span: Option<Range<usize>>,
}

impl ConsoleError {
    fn new(status: DispatchStatus, message: &str) -> Self {
        Self {
            status,
            diagnostic: bounded_text(message, 512),
            argument: None,
            span: None,
        }
    }

    fn abi_status(&self) -> i32 {
        match self.status {
            DispatchStatus::InvalidInput => HOST_STATUS_INVALID_ARG,
            DispatchStatus::Bounds | DispatchStatus::Quota | DispatchStatus::Overflow => {
                HOST_STATUS_BOUNDS
            }
            DispatchStatus::Duplicate => HOST_STATUS_DUPLICATE,
            DispatchStatus::NotFound => HOST_STATUS_NOT_FOUND,
            DispatchStatus::Panicked => HOST_STATUS_PANIC,
            DispatchStatus::Unsupported => HOST_STATUS_UNSUPPORTED,
            DispatchStatus::WouldDeadlock => HOST_STATUS_WOULD_DEADLOCK,
            _ => HOST_STATUS_BAD_STATE,
        }
    }
}

impl From<ValidationError> for ConsoleError {
    fn from(error: ValidationError) -> Self {
        Self {
            status: DispatchStatus::InvalidInput,
            diagnostic: bounded_text(&error.message, 512),
            argument: error.argument,
            span: error.span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    pub status: DispatchStatus,
    pub execution: ExecutionState,
    pub callback_code: Option<i32>,
    pub output_kind: OutputKind,
    pub written_len: Option<usize>,
    pub required_capacity: Option<usize>,
    pub bytes: Vec<u8>,
    pub diagnostic: String,
    pub argument: Option<String>,
    pub span: Option<Range<usize>>,
}

impl CommandResult {
    fn rejected(error: ConsoleError, budget: usize) -> Self {
        Self {
            status: error.status,
            execution: ExecutionState::NotStarted,
            callback_code: None,
            output_kind: OutputKind::Unknown,
            written_len: None,
            required_capacity: None,
            bytes: Vec::new(),
            diagnostic: bounded_text(&error.diagnostic, budget.min(COMMAND_OUT_MAX)),
            argument: error.argument,
            span: error.span,
        }
    }

    fn failure(status: DispatchStatus, message: &str, budget: usize) -> Self {
        Self::rejected(ConsoleError::new(status, message), budget)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputOverflow {
    pub required: usize,
}

/// A failed write is remembered even if a handler ignores its return value.
pub struct OutputWriter {
    bytes: Vec<u8>,
    limit: usize,
    required: usize,
    overflow: bool,
}

impl OutputWriter {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            required: 0,
            overflow: false,
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<(), OutputOverflow> {
        self.required = self.required.saturating_add(bytes.len());
        if self.overflow || self.required > self.limit {
            self.overflow = true;
            return Err(OutputOverflow {
                required: self.required,
            });
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitPolicy {
    pub max_entries: usize,
    pub max_metadata_bytes: usize,
}

impl Default for LimitPolicy {
    fn default() -> Self {
        Self {
            max_entries: 128,
            max_metadata_bytes: 64 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accounting {
    pub loading: usize,
    pub live: usize,
    pub retiring: usize,
    pub in_flight: usize,
    pub metadata_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandDescription {
    pub handle: ScopedCommandHandle,
    pub name: String,
    /// None means an opaque legacy byte contract, including unknown output length.
    pub spec: Option<CommandSpec>,
    pub legacy: bool,
}

/// A lookup snapshot is not admission. Execution rechecks its session and handle.
#[derive(Clone, Debug)]
pub struct ResolvedCommand {
    description: Arc<CommandDescription>,
}

#[derive(Clone, Debug)]
pub struct ListCursor {
    owner: OwnerSession,
    generation: u128,
    after: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSummary {
    pub handle: ScopedCommandHandle,
    pub name: String,
    pub summary: String,
    pub legacy: bool,
}

#[derive(Clone, Debug)]
pub struct CommandPage {
    pub commands: Vec<CommandSummary>,
    pub next: Option<ListCursor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainStatus {
    Drained,
    TimedOut,
    WouldDeadlock,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Loading,
    Live,
    Closed,
    Faulted,
    Cleaned,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryPhase {
    Loading,
    Live,
    Retiring,
}

#[derive(Clone, Copy)]
struct LegacyCallback {
    cb: CommandFn,
    ctx: *mut c_void,
}

// The legacy ABI permits concurrent calls. Pointee lifetime and synchronization
// remain the plugin's responsibility; this host only retains code/context at unload.
unsafe impl Send for LegacyCallback {}
unsafe impl Sync for LegacyCallback {}

type TypedCallback = dyn Fn(&[Value], &mut OutputWriter) -> i32 + Send + Sync;

#[derive(Clone)]
enum Handler {
    Legacy(LegacyCallback),
    Typed(Arc<TypedCallback>),
}

struct Entry {
    description: Arc<CommandDescription>,
    handler: Handler,
    phase: EntryPhase,
    active: usize,
    metadata_bytes: usize,
}

struct RegistryInner {
    by_name: BTreeMap<String, CommandHandle>,
    entries: BTreeMap<CommandHandle, Entry>,
    next_handle: Option<CommandHandle>,
    generation: u128,
    phase: Phase,
    counts: Accounting,
    cleanup_error: Option<ConsoleError>,
}

pub struct CommandRegistry {
    owner: OwnerSession,
    limits: LimitPolicy,
    inner: Mutex<RegistryInner>,
    idle: Condvar,
}

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
thread_local! {
    static ACTIVE_COMMANDS: RefCell<Vec<OwnerSession>> = const { RefCell::new(Vec::new()) };
}

struct Admission<'a> {
    registry: &'a CommandRegistry,
    handle: CommandHandle,
}

// Reclamation can run arbitrary captured Rust destructors. Keep it in the same
// drain budget and TLS self-drain guard as callbacks, without holding the mutex.
struct Reclamation<'a> {
    registry: &'a CommandRegistry,
    entries: usize,
    metadata_bytes: usize,
    finish_owner: bool,
    cleanup_failed: bool,
}

impl Drop for Reclamation<'_> {
    fn drop(&mut self) {
        let mut g = self.registry.lock();
        g.counts.in_flight -= 1;
        if self.cleanup_failed {
            g.phase = Phase::Faulted;
        } else {
            g.counts.retiring -= self.entries;
            g.counts.metadata_bytes -= self.metadata_bytes;
            if self.finish_owner {
                g.phase = Phase::Cleaned;
                g.generation += 1;
            }
        }
        self.registry.idle.notify_all();
        drop(g);
        ACTIVE_COMMANDS.with(|active| {
            active.borrow_mut().pop();
        });
    }
}

fn reclaim_entry_safely(
    registry: &CommandRegistry,
    entry: Entry,
    mut completion: Reclamation<'_>,
) -> bool {
    let failed = match catch_unwind(AssertUnwindSafe(|| drop(entry))) {
        Ok(()) => false,
        Err(payload) => {
            // A foreign panic payload has an arbitrary destructor. Do not run
            // it outside this containment boundary while unwinding cleanup.
            std::mem::forget(payload);
            true
        }
    };
    if failed {
        completion.cleanup_failed = true;
        registry.mark_cleanup_faulted();
    }
    drop(completion);
    !failed
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let mut g = self.registry.lock();
        let phase = g.phase;
        let reclaim = if let Some(entry) = g.entries.get_mut(&self.handle) {
            entry.active -= 1;
            entry.phase == EntryPhase::Retiring
                && entry.active == 0
                && !matches!(phase, Phase::Closed | Phase::Faulted | Phase::Cleaned)
        } else {
            false
        };
        let removed = if reclaim {
            let entry = g.entries.remove(&self.handle).expect("retiring entry");
            let completion = Reclamation {
                registry: self.registry,
                entries: 1,
                metadata_bytes: entry.metadata_bytes,
                finish_owner: false,
                cleanup_failed: false,
            };
            // Transfer this admission's in-flight count and TLS marker until the
            // last handler reference and its captured state have been destroyed.
            Some((entry, completion))
        } else {
            g.counts.in_flight -= 1;
            self.registry.idle.notify_all();
            None
        };
        drop(g);
        if let Some((entry, completion)) = removed {
            reclaim_entry_safely(self.registry, entry, completion);
        } else {
            ACTIVE_COMMANDS.with(|active| {
                active.borrow_mut().pop();
            });
        }
    }
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self::with_limits(LimitPolicy::default(), false)
    }
    pub fn new_loading() -> Self {
        Self::with_limits(LimitPolicy::default(), true)
    }

    pub fn with_limits(limits: LimitPolicy, loading: bool) -> Self {
        let id = NEXT_SESSION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("command session identity exhausted");
        Self {
            owner: OwnerSession {
                owner: id,
                session: id,
            },
            limits: LimitPolicy {
                max_entries: limits.max_entries.min(128),
                max_metadata_bytes: limits.max_metadata_bytes.min(64 * 1024),
            },
            inner: Mutex::new(RegistryInner {
                by_name: BTreeMap::new(),
                entries: BTreeMap::new(),
                next_handle: Some(1),
                generation: 1,
                phase: if loading { Phase::Loading } else { Phase::Live },
                counts: Accounting::default(),
                cleanup_error: None,
            }),
            idle: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, RegistryInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn mark_cleanup_faulted(&self) {
        let mut g = self.lock();
        if matches!(g.phase, Phase::Faulted | Phase::Cleaned) {
            return;
        }
        g.phase = Phase::Faulted;
        g.cleanup_error = Some(ConsoleError::new(
            DispatchStatus::Panicked,
            "Command state cleanup panicked; owner retained.",
        ));
        for entry in g.entries.values_mut() {
            entry.phase = EntryPhase::Retiring;
        }
        g.counts.retiring += g.counts.loading + g.counts.live;
        g.counts.loading = 0;
        g.counts.live = 0;
        g.by_name.clear();
        g.generation += 1;
        self.idle.notify_all();
    }

    pub fn owner(&self) -> OwnerSession {
        self.owner
    }
    pub fn accounting(&self) -> Accounting {
        self.lock().counts
    }

    fn check_owner(&self, owner: OwnerSession) -> Result<(), ConsoleError> {
        if owner == self.owner {
            Ok(())
        } else {
            Err(ConsoleError::new(
                DispatchStatus::WrongOwner,
                "Command owner/session mismatch.",
            ))
        }
    }

    pub fn publish(&self) -> Result<(), ConsoleError> {
        let mut g = self.lock();
        match g.phase {
            Phase::Live => return Ok(()),
            Phase::Loading => {}
            _ => {
                return Err(ConsoleError::new(
                    DispatchStatus::Closed,
                    "Command owner is closed.",
                ));
            }
        }
        for entry in g.entries.values_mut() {
            if entry.phase == EntryPhase::Loading {
                entry.phase = EntryPhase::Live;
            }
        }
        g.counts.live += g.counts.loading;
        g.counts.loading = 0;
        g.phase = Phase::Live;
        g.generation += 1;
        Ok(())
    }

    pub fn register(
        &self,
        name: &str,
        cb: CommandFn,
        cmd_ctx: *mut c_void,
    ) -> Result<CommandHandle, i32> {
        validate_name(name)?;
        self.insert(
            name.to_owned(),
            None,
            Handler::Legacy(LegacyCallback { cb, ctx: cmd_ctx }),
        )
        .map(|handle| handle.value)
        .map_err(|e| e.abi_status())
    }

    pub fn register_typed<F>(
        &self,
        spec: CommandSpec,
        handler: F,
    ) -> Result<ScopedCommandHandle, ConsoleError>
    where
        F: Fn(&[Value], &mut OutputWriter) -> i32 + Send + Sync + 'static,
    {
        spec.validate()?;
        // Copy the logical schema rather than retaining caller-reserved capacity.
        self.insert(
            spec.name.clone(),
            Some(spec.clone()),
            Handler::Typed(Arc::new(handler)),
        )
    }

    /// An explicit adapter for zero-argument legacy callbacks with a fixed output
    /// contract. It does not translate arbitrary typed values to plugin bytes.
    pub fn register_legacy_adapter(
        &self,
        spec: CommandSpec,
        cb: CommandFn,
        ctx: *mut c_void,
    ) -> Result<ScopedCommandHandle, ConsoleError> {
        spec.validate()?;
        if !spec.args.is_empty() || spec.output.fixed_len.is_none() {
            return Err(ConsoleError::new(
                DispatchStatus::InvalidInput,
                "Legacy adapters require zero arguments and fixed output.",
            ));
        }
        self.insert(
            spec.name.clone(),
            Some(spec.clone()),
            Handler::Legacy(LegacyCallback { cb, ctx }),
        )
    }

    fn insert(
        &self,
        name: String,
        spec: Option<CommandSpec>,
        handler: Handler,
    ) -> Result<ScopedCommandHandle, ConsoleError> {
        let metadata_bytes = name
            .len()
            .saturating_mul(2)
            .saturating_add(std::mem::size_of::<Entry>())
            .saturating_add(spec.as_ref().map_or(0, CommandSpec::metadata_bytes));
        let mut g = self.lock();
        if matches!(g.phase, Phase::Closed | Phase::Faulted | Phase::Cleaned) {
            return Err(ConsoleError::new(
                DispatchStatus::Closed,
                "Command owner is closed.",
            ));
        }
        if g.by_name.contains_key(&name) {
            return Err(ConsoleError::new(
                DispatchStatus::Duplicate,
                "Command name is already registered.",
            ));
        }
        if g.counts.loading + g.counts.live + g.counts.retiring >= self.limits.max_entries
            || metadata_bytes
                > self
                    .limits
                    .max_metadata_bytes
                    .saturating_sub(g.counts.metadata_bytes)
        {
            return Err(ConsoleError::new(
                DispatchStatus::Quota,
                "Command registration quota exhausted.",
            ));
        }
        let value = g.next_handle.ok_or_else(|| {
            ConsoleError::new(DispatchStatus::BadState, "Command handles exhausted.")
        })?;
        let handle = ScopedCommandHandle {
            owner: self.owner,
            value,
        };
        let phase = if g.phase == Phase::Loading {
            EntryPhase::Loading
        } else {
            EntryPhase::Live
        };
        let legacy = matches!(handler, Handler::Legacy(_));
        let description = Arc::new(CommandDescription {
            handle,
            name: name.clone(),
            spec,
            legacy,
        });
        g.next_handle = value.checked_add(1);
        g.by_name.insert(name, value);
        g.entries.insert(
            value,
            Entry {
                description,
                handler,
                phase,
                active: 0,
                metadata_bytes,
            },
        );
        match phase {
            EntryPhase::Loading => g.counts.loading += 1,
            _ => g.counts.live += 1,
        }
        g.counts.metadata_bytes += metadata_bytes;
        g.generation += 1;
        Ok(handle)
    }

    /// Legacy unregistration hides the name without waiting, including self-removal.
    pub fn unregister(&self, handle: CommandHandle) -> i32 {
        match self.unregister_scoped(ScopedCommandHandle {
            owner: self.owner,
            value: handle,
        }) {
            Ok(()) => HOST_STATUS_OK,
            Err(error) => error.abi_status(),
        }
    }

    pub fn unregister_scoped(&self, handle: ScopedCommandHandle) -> Result<(), ConsoleError> {
        self.check_owner(handle.owner)?;
        let mut g = self.lock();
        let Some(entry) = g.entries.get_mut(&handle.value) else {
            return Ok(());
        };
        if entry.phase == EntryPhase::Retiring {
            return Ok(());
        }
        let old_phase = entry.phase;
        entry.phase = EntryPhase::Retiring;
        let name = entry.description.name.clone();
        let active = entry.active;
        match old_phase {
            EntryPhase::Loading => g.counts.loading -= 1,
            _ => g.counts.live -= 1,
        }
        g.counts.retiring += 1;
        g.by_name.remove(&name);
        g.generation += 1;
        let removed =
            if active == 0 && !matches!(g.phase, Phase::Closed | Phase::Faulted | Phase::Cleaned) {
                let entry = g.entries.remove(&handle.value).expect("registered entry");
                g.counts.in_flight += 1;
                ACTIVE_COMMANDS.with(|active| active.borrow_mut().push(self.owner));
                let completion = Reclamation {
                    registry: self,
                    entries: 1,
                    metadata_bytes: entry.metadata_bytes,
                    finish_owner: false,
                    cleanup_failed: false,
                };
                Some((entry, completion))
            } else {
                None
            };
        drop(g);
        if let Some((entry, completion)) = removed
            && !reclaim_entry_safely(self, entry, completion)
        {
            return Err(ConsoleError::new(
                DispatchStatus::Panicked,
                "Command state cleanup panicked; owner retained.",
            ));
        }
        Ok(())
    }

    pub fn close_owner(&self) {
        let mut g = self.lock();
        if matches!(g.phase, Phase::Closed | Phase::Faulted | Phase::Cleaned) {
            return;
        }
        g.phase = Phase::Closed;
        for entry in g.entries.values_mut() {
            entry.phase = EntryPhase::Retiring;
        }
        // Detached entries may still be running captured-state destructors.
        g.counts.retiring += g.counts.loading + g.counts.live;
        g.counts.live = 0;
        g.counts.loading = 0;
        g.by_name.clear();
        g.generation += 1;
        self.idle.notify_all();
    }

    pub fn in_callback(&self) -> bool {
        ACTIVE_COMMANDS.with(|active| active.borrow().contains(&self.owner))
    }

    pub fn drain_owner(&self, timeout: Duration) -> DrainStatus {
        if self.in_callback() {
            return DrainStatus::WouldDeadlock;
        }
        let start = Instant::now();
        let mut g = self.lock();
        while g.counts.in_flight != 0 {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return DrainStatus::TimedOut;
            }
            let (next, _) = self
                .idle
                .wait_timeout(g, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            g = next;
        }
        DrainStatus::Drained
    }

    /// Call only after the plugin cleanup callback succeeds. Failed cleanup keeps
    /// all owner tombstones and copied metadata available for a later retry.
    pub fn finish_owner_cleanup(&self) -> Result<(), ConsoleError> {
        let mut g = self.lock();
        if g.phase == Phase::Cleaned {
            return Ok(());
        }
        if g.phase == Phase::Faulted {
            return Err(g.cleanup_error.clone().unwrap_or_else(|| {
                ConsoleError::new(
                    DispatchStatus::Panicked,
                    "Command state cleanup panicked; owner retained.",
                )
            }));
        }
        if g.phase != Phase::Closed || g.counts.in_flight != 0 {
            return Err(ConsoleError::new(
                DispatchStatus::BadState,
                "Command owner has not closed and drained.",
            ));
        }
        let removed = std::mem::take(&mut g.entries);
        let mut completion = Reclamation {
            registry: self,
            entries: g.counts.retiring,
            metadata_bytes: g.counts.metadata_bytes,
            finish_owner: true,
            cleanup_failed: false,
        };
        g.counts.in_flight += 1;
        ACTIVE_COMMANDS.with(|active| active.borrow_mut().push(self.owner));
        drop(g);
        let cleanup_failed = match catch_unwind(AssertUnwindSafe(|| drop(removed))) {
            Ok(()) => false,
            Err(payload) => {
                // Keep an arbitrary panic payload from running its destructor
                // after the completion guard has been released.
                std::mem::forget(payload);
                true
            }
        };
        if cleanup_failed {
            completion.cleanup_failed = true;
            self.mark_cleanup_faulted();
        }
        drop(completion);
        if cleanup_failed {
            Err(ConsoleError::new(
                DispatchStatus::Panicked,
                "Command state cleanup panicked; owner retained.",
            ))
        } else {
            Ok(())
        }
    }

    pub fn contains_name(&self, name: &str) -> bool {
        self.handle_for(name).is_some()
    }
    pub fn handle_for(&self, name: &str) -> Option<CommandHandle> {
        let g = self.lock();
        g.by_name
            .get(name)
            .copied()
            .filter(|handle| g.entries[handle].phase == EntryPhase::Live)
    }

    pub fn resolve(
        &self,
        owner: OwnerSession,
        name: &str,
    ) -> Result<ResolvedCommand, ConsoleError> {
        self.check_owner(owner)?;
        validate_name(name).map_err(|code| {
            ConsoleError::new(
                if code == HOST_STATUS_BOUNDS {
                    DispatchStatus::Bounds
                } else {
                    DispatchStatus::InvalidInput
                },
                "Invalid command name.",
            )
        })?;
        let g = self.lock();
        if g.phase == Phase::Loading {
            return Err(ConsoleError::new(
                DispatchStatus::Loading,
                "Plugin commands are still loading.",
            ));
        }
        if matches!(g.phase, Phase::Closed | Phase::Faulted | Phase::Cleaned) {
            return Err(ConsoleError::new(
                DispatchStatus::Closed,
                "Command owner is closed.",
            ));
        }
        let handle = g
            .by_name
            .get(name)
            .ok_or_else(|| ConsoleError::new(DispatchStatus::NotFound, "Command was not found."))?;
        Ok(ResolvedCommand {
            description: g.entries[handle].description.clone(),
        })
    }

    pub fn resolve_handle(
        &self,
        handle: ScopedCommandHandle,
    ) -> Result<ResolvedCommand, ConsoleError> {
        self.check_owner(handle.owner)?;
        let g = self.lock();
        if g.phase == Phase::Loading {
            return Err(ConsoleError::new(
                DispatchStatus::Loading,
                "Plugin commands are still loading.",
            ));
        }
        if matches!(g.phase, Phase::Closed | Phase::Faulted | Phase::Cleaned) {
            return Err(ConsoleError::new(
                DispatchStatus::Closed,
                "Command owner is closed.",
            ));
        }
        let entry = g
            .entries
            .get(&handle.value)
            .filter(|entry| entry.phase != EntryPhase::Retiring)
            .ok_or_else(|| ConsoleError::new(DispatchStatus::NotFound, "Command was not found."))?;
        Ok(ResolvedCommand {
            description: entry.description.clone(),
        })
    }

    pub fn describe(
        &self,
        owner: OwnerSession,
        name: &str,
    ) -> Result<CommandDescription, ConsoleError> {
        Ok((*self.resolve(owner, name)?.description).clone())
    }

    pub fn list(
        &self,
        owner: OwnerSession,
        cursor: Option<&ListCursor>,
        page_limit: usize,
        budget: usize,
    ) -> Result<CommandPage, ConsoleError> {
        self.check_owner(owner)?;
        if page_limit == 0 || page_limit > 128 || budget > COMMAND_OUT_MAX {
            return Err(ConsoleError::new(
                DispatchStatus::Bounds,
                "Invalid command page budget.",
            ));
        }
        let g = self.lock();
        if g.phase == Phase::Loading {
            return Err(ConsoleError::new(
                DispatchStatus::Loading,
                "Plugin commands are still loading.",
            ));
        }
        if matches!(g.phase, Phase::Closed | Phase::Faulted | Phase::Cleaned) {
            return Err(ConsoleError::new(
                DispatchStatus::Closed,
                "Command owner is closed.",
            ));
        }
        if let Some(cursor) = cursor {
            self.check_owner(cursor.owner)?;
            if cursor.generation != g.generation {
                return Err(ConsoleError::new(
                    DispatchStatus::StaleCursor,
                    "Command list changed; restart discovery.",
                ));
            }
        }
        let mut commands = Vec::new();
        let mut used: usize = 0;
        let mut more = false;
        for (name, handle) in &g.by_name {
            if cursor.is_some_and(|cursor| name <= &cursor.after) {
                continue;
            }
            let entry = &g.entries[handle];
            if entry.phase != EntryPhase::Live {
                continue;
            }
            let summary = entry.description.spec.as_ref().map_or(
                "Raw bytes; no declared argument or output schema.",
                |spec| spec.summary.as_str(),
            );
            let cost = std::mem::size_of::<CommandSummary>() + name.len() + summary.len();
            if commands.len() == page_limit || cost > budget.saturating_sub(used) {
                if commands.is_empty() {
                    return Err(ConsoleError::new(
                        DispatchStatus::Bounds,
                        "Command page budget is too small.",
                    ));
                }
                more = true;
                break;
            }
            used += cost;
            commands.push(CommandSummary {
                handle: entry.description.handle,
                name: name.clone(),
                summary: summary.to_owned(),
                legacy: entry.description.legacy,
            });
        }
        let next = if more {
            Some(ListCursor {
                owner,
                generation: g.generation,
                after: commands.last().expect("nonempty page").name.clone(),
            })
        } else {
            None
        };
        Ok(CommandPage { commands, next })
    }

    pub fn help(&self, owner: OwnerSession, name: &str, budget: usize) -> CommandResult {
        if budget > COMMAND_OUT_MAX {
            return CommandResult::failure(
                DispatchStatus::Bounds,
                "Output budget exceeds 4096 bytes.",
                budget,
            );
        }
        let description = match self.describe(owner, name) {
            Ok(description) => description,
            Err(error) => return CommandResult::rejected(error, budget),
        };
        let text = match description.spec {
            Some(spec) => {
                let mut text = format!("{}\n{}\n", spec.usage(), spec.summary);
                for example in &spec.examples {
                    text.push_str(example);
                    text.push('\n');
                }
                text
            }
            None => format!(
                "{} <raw bytes>\nNo declared argument or output schema; output length is unknown.\n",
                description.name
            ),
        };
        if text.len() > budget {
            let mut result = CommandResult::failure(
                DispatchStatus::Overflow,
                "Help exceeds the output budget.",
                budget,
            );
            result.output_kind = OutputKind::Text;
            result.required_capacity = Some(text.len());
            return result;
        }
        CommandResult {
            status: DispatchStatus::Ok,
            execution: ExecutionState::NotStarted,
            callback_code: None,
            output_kind: OutputKind::Text,
            written_len: Some(text.len()),
            required_capacity: None,
            bytes: text.into_bytes(),
            diagnostic: String::new(),
            argument: None,
            span: None,
        }
    }

    fn admit(
        &self,
        resolved: &ResolvedCommand,
        typed_only: bool,
    ) -> Result<(Admission<'_>, Handler), ConsoleError> {
        self.check_owner(resolved.description.handle.owner)?;
        let mut g = self.lock();
        match g.phase {
            Phase::Loading => {
                return Err(ConsoleError::new(
                    DispatchStatus::Loading,
                    "Plugin commands are still loading.",
                ));
            }
            Phase::Closed | Phase::Faulted | Phase::Cleaned => {
                return Err(ConsoleError::new(
                    DispatchStatus::Closed,
                    "Command owner is closed.",
                ));
            }
            Phase::Live => {}
        }
        if sentinel_plugin::process_admission_closed() {
            return Err(ConsoleError::new(
                DispatchStatus::Closed,
                "Host callback admission is closed.",
            ));
        }
        let handle = resolved.description.handle.value;
        let entry = g
            .entries
            .get_mut(&handle)
            .filter(|entry| entry.phase == EntryPhase::Live)
            .ok_or_else(|| {
                ConsoleError::new(
                    DispatchStatus::NotFound,
                    "Command registration has retired.",
                )
            })?;
        if typed_only && !matches!(entry.handler, Handler::Typed(_)) {
            return Err(ConsoleError::new(
                DispatchStatus::Unsupported,
                "Console execution requires a typed command handler.",
            ));
        }
        if let Some(spec) = &entry.description.spec {
            if spec.policy.requires_non_vm && crate::invoker::is_vm_drain_context() {
                return Err(ConsoleError::new(
                    DispatchStatus::WouldDeadlock,
                    "This command must run outside the VM drain thread.",
                ));
            }
            if !spec.policy.concurrent && entry.active != 0 {
                return Err(ConsoleError::new(
                    DispatchStatus::Busy,
                    "Command is already running.",
                ));
            }
        }
        let handler = entry.handler.clone();
        entry.active += 1;
        g.counts.in_flight += 1;
        ACTIVE_COMMANDS.with(|active| active.borrow_mut().push(self.owner));
        Ok((
            Admission {
                registry: self,
                handle,
            },
            handler,
        ))
    }

    /// Original ABI path: raw bytes, original callback code, direct buffer writes,
    /// and concurrent legacy admission. Typed-only commands have no raw encoding.
    pub fn execute(
        &self,
        name: &str,
        args_ptr: *const u8,
        args_len: usize,
        out_ptr: *mut u8,
        out_len: usize,
    ) -> i32 {
        if let Err(code) = validate_name(name) {
            return code;
        }
        if let Err(code) = validate_args(args_ptr, args_len, out_ptr, out_len) {
            return code;
        }
        let resolved = match self.resolve(self.owner, name) {
            Ok(resolved) => resolved,
            Err(error) => return error.abi_status(),
        };
        if !resolved.description.legacy {
            return HOST_STATUS_UNSUPPORTED;
        }
        let (_admission, handler) = match self.admit(&resolved, false) {
            Ok(admitted) => admitted,
            Err(error) => return error.abi_status(),
        };
        let Handler::Legacy(callback) = handler else {
            return HOST_STATUS_UNSUPPORTED;
        };
        let callback_result = match catch_unwind(AssertUnwindSafe(|| unsafe {
            (callback.cb)(callback.ctx, args_ptr, args_len, out_ptr, out_len)
        })) {
            Ok(code) => Ok(code),
            Err(payload) => {
                std::mem::forget(payload);
                Err(())
            }
        };
        let cleanup_failed = match catch_unwind(AssertUnwindSafe(|| drop(handler))) {
            Ok(()) => false,
            Err(payload) => {
                std::mem::forget(payload);
                true
            }
        };
        if cleanup_failed {
            return HOST_STATUS_PANIC;
        }
        match callback_result {
            Ok(code) => code,
            Err(_) => HOST_STATUS_PANIC,
        }
    }

    pub fn execute_line(
        &self,
        owner: OwnerSession,
        request: &[u8],
        budget: usize,
    ) -> CommandResult {
        self.execute_line_inner(owner, request, budget, None)
    }

    /// Text execution bound to a previously inspected handle. This retains the
    /// line parser and admission path while preventing name replacement between
    /// metadata inspection and callback admission. Only a non-legacy typed
    /// registration that declared text output and explicitly opted in to
    /// console execution (see `CommandSpec::allows_console_text_execution`)
    /// is eligible; legacy handlers, non-text output kinds, and typed text
    /// registrations without the opt-in are rejected before admission. The
    /// opt-in is a registrant declaration, not a sandbox: handler code is
    /// still trusted plugin code, bounded and validated as before.
    pub(crate) fn execute_line_scoped_typed(
        &self,
        owner: OwnerSession,
        request: &[u8],
        budget: usize,
        expected: ScopedCommandHandle,
    ) -> CommandResult {
        self.execute_line_inner(owner, request, budget, Some(expected))
    }

    fn execute_line_inner(
        &self,
        owner: OwnerSession,
        request: &[u8],
        budget: usize,
        expected: Option<ScopedCommandHandle>,
    ) -> CommandResult {
        if let Err(error) = self.check_owner(owner) {
            return CommandResult::rejected(error, budget);
        }
        let (name, tail, offset) = match split_request(request) {
            Ok(parts) => parts,
            Err(error) => return CommandResult::rejected(error.into(), budget),
        };
        let resolved = match expected {
            Some(handle) => {
                if handle.owner != owner {
                    return CommandResult::rejected(
                        ConsoleError::new(
                            DispatchStatus::WrongOwner,
                            "Command owner/session mismatch.",
                        ),
                        budget,
                    );
                }
                let resolved = match self.resolve_handle(handle) {
                    Ok(resolved) => resolved,
                    Err(error) => return CommandResult::rejected(error, budget),
                };
                if resolved.description.name != name {
                    return CommandResult::rejected(
                        ConsoleError::new(
                            DispatchStatus::NotFound,
                            "Command registration has changed.",
                        ),
                        budget,
                    );
                }
                resolved
            }
            None => match self.resolve(owner, name) {
                Ok(resolved) => resolved,
                Err(error) => return CommandResult::rejected(error, budget),
            },
        };
        if expected.is_some() {
            let eligible = !resolved.description.legacy
                && resolved
                    .description
                    .spec
                    .as_ref()
                    .is_some_and(CommandSpec::allows_console_text_execution);
            if !eligible {
                return CommandResult::failure(
                    DispatchStatus::Unsupported,
                    "Scoped console execution requires a declared console-safe typed text command.",
                    budget,
                );
            }
        }
        if let Some(spec) = &resolved.description.spec {
            let values = match spec.parse_args(tail, offset) {
                Ok(values) => values,
                Err(error) => return CommandResult::rejected(error.into(), budget),
            };
            self.execute_validated(&resolved, &values, &[], budget, expected.is_some())
        } else {
            self.execute_raw(&resolved, tail, budget)
        }
    }

    pub fn execute_values(
        &self,
        resolved: &ResolvedCommand,
        values: &[Value],
        budget: usize,
    ) -> CommandResult {
        if let Err(error) = self.check_owner(resolved.description.handle.owner) {
            return CommandResult::rejected(error, budget);
        }
        let Some(spec) = &resolved.description.spec else {
            return CommandResult::failure(
                DispatchStatus::Unsupported,
                "Legacy command requires raw bytes.",
                budget,
            );
        };
        let values = match spec.validate_values(values) {
            Ok(values) => values,
            Err(error) => return CommandResult::rejected(error.into(), budget),
        };
        self.execute_validated(resolved, &values, &[], budget, false)
    }

    pub fn execute_raw(
        &self,
        resolved: &ResolvedCommand,
        args: &[u8],
        budget: usize,
    ) -> CommandResult {
        if let Err(error) = self.check_owner(resolved.description.handle.owner) {
            return CommandResult::rejected(error, budget);
        }
        if !resolved.description.legacy || resolved.description.spec.is_some() {
            return CommandResult::failure(
                DispatchStatus::Unsupported,
                "Command requires its declared argument schema.",
                budget,
            );
        }
        if args.len() > COMMAND_ARGS_MAX {
            return CommandResult::failure(
                DispatchStatus::Bounds,
                "Raw arguments exceed 4096 bytes.",
                budget,
            );
        }
        self.execute_validated(resolved, &[], args, budget, false)
    }

    fn execute_validated(
        &self,
        resolved: &ResolvedCommand,
        values: &[Value],
        raw: &[u8],
        budget: usize,
        typed_only: bool,
    ) -> CommandResult {
        if let Err(error) = self.check_owner(resolved.description.handle.owner) {
            return CommandResult::rejected(error, budget);
        }
        if budget > COMMAND_OUT_MAX {
            return CommandResult::failure(
                DispatchStatus::Bounds,
                "Output budget exceeds 4096 bytes.",
                budget,
            );
        }
        let spec = resolved.description.spec.as_ref();
        let kind = spec.map_or(OutputKind::Unknown, |spec| spec.output.kind);
        let fixed = spec.and_then(|spec| spec.output.fixed_len);
        if fixed.is_some_and(|length| length > budget) {
            let mut result = CommandResult::failure(
                DispatchStatus::Bounds,
                "Output budget is too small for the fixed result.",
                budget,
            );
            result.output_kind = kind;
            result.required_capacity = fixed;
            return result;
        }
        let (_admission, handler) = match self.admit(resolved, typed_only) {
            Ok(admitted) => admitted,
            Err(error) => return CommandResult::rejected(error, budget),
        };
        let is_legacy = matches!(handler, Handler::Legacy(_));
        let mut writer = OutputWriter::new(budget);
        let mut legacy_bytes = Vec::new();
        let outcome = match catch_unwind(AssertUnwindSafe(|| match &handler {
            Handler::Typed(callback) => callback(values, &mut writer),
            Handler::Legacy(callback) => {
                // This buffer has a capacity, not a discovered written length.
                legacy_bytes.resize(budget, 0);
                unsafe {
                    (callback.cb)(
                        callback.ctx,
                        if raw.is_empty() {
                            std::ptr::null()
                        } else {
                            raw.as_ptr()
                        },
                        raw.len(),
                        if budget == 0 {
                            std::ptr::null_mut()
                        } else {
                            legacy_bytes.as_mut_ptr()
                        },
                        budget,
                    )
                }
            }
        })) {
            Ok(code) => Ok(code),
            Err(payload) => {
                std::mem::forget(payload);
                Err(())
            }
        };
        let cleanup_failed = match catch_unwind(AssertUnwindSafe(|| drop(handler))) {
            Ok(()) => false,
            Err(payload) => {
                std::mem::forget(payload);
                true
            }
        };
        let mut result = CommandResult {
            status: if cleanup_failed {
                DispatchStatus::Panicked
            } else {
                DispatchStatus::Ok
            },
            execution: ExecutionState::Finished,
            callback_code: outcome.as_ref().ok().copied(),
            output_kind: kind,
            written_len: None,
            required_capacity: None,
            bytes: Vec::new(),
            diagnostic: String::new(),
            argument: None,
            span: None,
        };
        if cleanup_failed {
            result.diagnostic = bounded_text("Command state cleanup panicked.", budget);
            return result;
        }
        let (status, message) = match outcome {
            Err(_) => (DispatchStatus::Panicked, "Command callback panicked."),
            Ok(code) if code != 0 => (
                DispatchStatus::CallbackFailed,
                "Command callback returned an error.",
            ),
            Ok(_) if writer.overflow => {
                result.required_capacity = Some(writer.required);
                (
                    DispatchStatus::Overflow,
                    "Command output exceeded its budget.",
                )
            }
            Ok(_) => {
                if is_legacy {
                    if let Some(length) = fixed {
                        writer.bytes.extend_from_slice(&legacy_bytes[..length]);
                    } else {
                        return result;
                    }
                }
                if fixed.is_some_and(|length| length != writer.bytes.len()) {
                    (
                        DispatchStatus::BadOutput,
                        "Command did not write its declared fixed length.",
                    )
                } else if kind == OutputKind::Text && std::str::from_utf8(&writer.bytes).is_err() {
                    (
                        DispatchStatus::BadOutput,
                        "Command output is not declared UTF-8 text.",
                    )
                } else {
                    result.written_len = Some(writer.bytes.len());
                    result.bytes = writer.bytes;
                    return result;
                }
            }
        };
        result.status = status;
        result.diagnostic = bounded_text(message, budget);
        result
    }
}

impl Default for CommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

fn bounded_text(text: &str, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_are_never_reused_after_the_last_nonzero_value() {
        let registry = CommandRegistry::new();
        registry.lock().next_handle = Some(u64::MAX);
        let handle = registry
            .register_typed(CommandSpec::new("last", "Last handle."), |_, _| 0)
            .unwrap();
        assert_eq!(handle.value(), u64::MAX);
        registry.unregister_scoped(handle).unwrap();
        let error = registry
            .register_typed(CommandSpec::new("overflow", "No more handles."), |_, _| 0)
            .unwrap_err();
        assert_eq!(error.status, DispatchStatus::BadState);
        assert_eq!(registry.accounting(), Accounting::default());
    }
}
