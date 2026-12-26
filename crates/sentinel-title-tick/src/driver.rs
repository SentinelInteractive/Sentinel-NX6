//! Narrow resident synthetic source adapter plus a fake `script_call`
//! driver, modelled on the outermost-return seam that
//! `rph-integration/production-title-tick-feasibility.md` ranks first for
//! investigation (original returns first; tick only when per-thread
//! nesting depth falls back to zero). This module is an offline fixture:
//! it patches nothing, assumes no native ABI, and never dispatches on a
//! worker thread.
//!
//! The source state machine is independent of the callback session. A
//! [`SyntheticSource`] owns exactly one mutex + condvar pair that
//! serialises admission, counts in-flight source entries, and fences
//! removal; a [`SourceGuard`] is held across the whole handler
//! (original body *and* outermost-return notification), so removal
//! stays retained until every entered handler has left, including work
//! entered after the callback session has closed. Callback accounting
//! lives only in `TickSession`; the source count never depends on it.
//!
//! [`FakeScriptCallDriver::unload`] is the combined adapter unload: it
//! closes callback admission, fences the source first, and only then
//! releases the session's source retention and unloads the session.
//! While the retention token is held, a raw session unload is retained
//! with `RetainReason::SourceNotFenced`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use crate::lifecycle::SessionSourceRetention;
use crate::{
    DispatchReport, RejectReason, SyntheticContextProvider, SyntheticTitleFields, TickPhase,
    TickSession,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Identity of one installed source generation. Fresh on every install,
/// so a handle minted by an earlier installation can never enter again
/// after a reinstall. Allocated with checked increments only: on
/// exhaustion no identity is ever reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceId(u64);

impl SourceId {
    pub fn get(self) -> u64 {
        self.0
    }
}

static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

fn next_source_id() -> Option<SourceId> {
    NEXT_SOURCE_ID
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |id| id.checked_add(1))
        .ok()
        .map(SourceId)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InstalledSource {
    id: SourceId,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcePhase {
    /// Fully removed (or never installed). Reinstallation is allowed
    /// only from this phase, with a fresh generation.
    Absent,
    /// Admission open for the current generation.
    Installed,
    /// Admission closed by `uninstall`; the generation is retained
    /// until every in-flight source entry has left.
    Closing,
}

struct SourceState {
    phase: SourcePhase,
    /// Permanent retirement fence, set only by `retire` (the final
    /// adapter unload). While set, entry and install are rejected
    /// even through source clones, so no new epoch can arise while
    /// the session root is being released. Plain `uninstall` never
    /// sets it and stays reversible.
    retired: bool,
    current: Option<InstalledSource>,
    /// In-flight source entries (guard count). Independent of any
    /// callback-session accounting.
    active_entries: usize,
    active_threads: HashMap<ThreadId, usize>,
    /// Next generation to allocate; `None` once identities are exhausted.
    next_generation: Option<u64>,
    total_installed: u64,
    total_removed: u64,
}

struct SourceInner {
    state: Mutex<SourceState>,
    fence: Condvar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallError {
    AlreadyInstalled {
        generation: u64,
    },
    RemovalRetained {
        active_entries: usize,
        generation: u64,
    },
    /// The source has been permanently retired by the final adapter
    /// unload; no new epoch can be installed.
    Retired,
    /// Generation, source identity, or install count exhausted. No
    /// already-issued identity is ever reused.
    IdentityExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UninstallOutcome {
    /// Admission was closed and the captured generation fully removed;
    /// the removal count for this source advanced exactly once.
    Removed { generation: u64, removed_count: u64 },
    /// Admission is closed but entries are still in flight (or the
    /// wait cannot be bounded): the source (and its generation) is
    /// retained, nothing was released, and a later `uninstall` retry
    /// completes the removal.
    Retained {
        active_entries: usize,
        generation: u64,
    },
    /// Nothing was installed, the captured generation was already
    /// removed concurrently, or a newer generation has been installed
    /// since. No count changed.
    NotInstalled,
}

/// Resident synthetic source. Install/uninstall is reversible with an
/// epoch generation per installation.
#[derive(Clone)]
pub struct SyntheticSource {
    inner: Arc<SourceInner>,
}

impl SyntheticSource {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(SourceInner {
                state: Mutex::new(SourceState {
                    phase: SourcePhase::Absent,
                    retired: false,
                    current: None,
                    active_entries: 0,
                    active_threads: HashMap::new(),
                    next_generation: Some(1),
                    total_installed: 0,
                    total_removed: 0,
                }),
                fence: Condvar::new(),
            }),
        }
    }

    /// Install with a fresh generation. Fails while installed, while a
    /// closing generation is still retained by in-flight work, or when
    /// a checked identity/count would overflow.
    pub fn install(&self) -> Result<SourceHandle, InstallError> {
        let mut state = lock(&self.inner.state);
        if state.retired {
            return Err(InstallError::Retired);
        }
        match state.phase {
            SourcePhase::Absent => {
                let generation = state
                    .next_generation
                    .ok_or(InstallError::IdentityExhausted)?;
                let id = next_source_id().ok_or(InstallError::IdentityExhausted)?;
                let total_installed = state
                    .total_installed
                    .checked_add(1)
                    .ok_or(InstallError::IdentityExhausted)?;
                state.next_generation = generation.checked_add(1);
                state.total_installed = total_installed;
                let installed = InstalledSource { id, generation };
                state.current = Some(installed);
                state.phase = SourcePhase::Installed;
                Ok(SourceHandle {
                    inner: Arc::clone(&self.inner),
                    installed,
                })
            }
            SourcePhase::Installed => Err(InstallError::AlreadyInstalled {
                generation: state
                    .current
                    .map(|c| c.generation)
                    .unwrap_or(state.next_generation.unwrap_or(u64::MAX)),
            }),
            SourcePhase::Closing => Err(InstallError::RemovalRetained {
                active_entries: state.active_entries,
                generation: state
                    .current
                    .map(|c| c.generation)
                    .unwrap_or(state.next_generation.unwrap_or(u64::MAX)),
            }),
        }
    }

    /// Close source admission first, then wait up to `wait` for
    /// in-flight entries to drain. The epoch captured at entry is the
    /// only generation this call may remove: after any wait, if the
    /// current installation differs (already removed, or a newer
    /// generation reinstalled concurrently), this call removes nothing
    /// and reports `NotInstalled`. Removal (and the exactly-once
    /// removal count) completes only when the active count reaches
    /// zero for the captured epoch. A caller owning an active entry returns
    /// `Retained` immediately. An overflowing wait also retains active work.
    pub fn uninstall(&self, wait: Duration) -> UninstallOutcome {
        let mut state = lock(&self.inner.state);
        let epoch = match state.phase {
            SourcePhase::Absent => return UninstallOutcome::NotInstalled,
            SourcePhase::Installed | SourcePhase::Closing => match state.current {
                Some(current) => {
                    state.phase = SourcePhase::Closing;
                    current
                }
                None => return UninstallOutcome::NotInstalled,
            },
        };
        let deadline = Instant::now().checked_add(wait);
        loop {
            if state.current != Some(epoch) {
                return UninstallOutcome::NotInstalled;
            }
            if state.active_entries == 0 {
                let Some(total_removed) = state.total_removed.checked_add(1) else {
                    return UninstallOutcome::Retained {
                        active_entries: state.active_entries,
                        generation: epoch.generation,
                    };
                };
                state.total_removed = total_removed;
                state.current = None;
                state.phase = SourcePhase::Absent;
                return UninstallOutcome::Removed {
                    generation: epoch.generation,
                    removed_count: total_removed,
                };
            }
            if state.active_threads.contains_key(&thread::current().id()) {
                return UninstallOutcome::Retained {
                    active_entries: state.active_entries,
                    generation: epoch.generation,
                };
            }
            let Some(deadline) = deadline else {
                return UninstallOutcome::Retained {
                    active_entries: state.active_entries,
                    generation: epoch.generation,
                };
            };
            let now = Instant::now();
            if now >= deadline {
                return UninstallOutcome::Retained {
                    active_entries: state.active_entries,
                    generation: epoch.generation,
                };
            }
            let waited = self
                .inner
                .fence
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = waited.0;
        }
    }

    /// Permanently retire this source, then disarm/drain exactly as
    /// [`Self::uninstall`] does. The `retired` flag is set under the
    /// same source lock *before* draining, so from that instant no
    /// new entry or install is admitted — through this source or any
    /// clone of it — and no new epoch can arise in the window between
    /// removal completing and the session root being released during
    /// the final adapter unload. Retirement is irreversible; plain
    /// `uninstall` remains the reversible path for standalone use.
    pub fn retire(&self, wait: Duration) -> UninstallOutcome {
        {
            let mut state = lock(&self.inner.state);
            state.retired = true;
        }
        self.uninstall(wait)
    }

    pub fn is_retired(&self) -> bool {
        lock(&self.inner.state).retired
    }

    /// Resident entry for the current generation, if admission is open.
    /// The returned guard keeps the entry counted (and removal fenced)
    /// until dropped, on every exit path including unwinding.
    pub fn enter(&self) -> Option<SourceGuard> {
        self.try_enter(None)
    }

    fn try_enter(&self, expected: Option<InstalledSource>) -> Option<SourceGuard> {
        let entering_thread = thread::current().id();
        let installed = {
            let mut state = lock(&self.inner.state);
            if state.retired || state.phase != SourcePhase::Installed {
                return None;
            }
            let current = state.current?;
            if let Some(expected) = expected
                && expected != current
            {
                return None;
            }
            let active_entries = state.active_entries.checked_add(1)?;
            let active_thread = state
                .active_threads
                .get(&entering_thread)
                .copied()
                .unwrap_or(0)
                .checked_add(1)?;
            state.active_entries = active_entries;
            state.active_threads.insert(entering_thread, active_thread);
            current
        };
        Some(SourceGuard {
            inner: Some(Arc::clone(&self.inner)),
            installed,
            entering_thread,
            _entry_thread_only: PhantomData,
        })
    }

    pub fn phase(&self) -> SourcePhase {
        lock(&self.inner.state).phase
    }

    pub fn generation(&self) -> Option<u64> {
        lock(&self.inner.state).current.map(|c| c.generation)
    }

    pub fn active_entries(&self) -> usize {
        lock(&self.inner.state).active_entries
    }

    pub fn removed_count(&self) -> u64 {
        lock(&self.inner.state).total_removed
    }

    pub fn installed_count(&self) -> u64 {
        lock(&self.inner.state).total_installed
    }
}

impl Default for SyntheticSource {
    fn default() -> Self {
        Self::new()
    }
}

/// Handle to one installed generation. A handle from an earlier
/// generation is stale forever: it cannot enter after removal, nor
/// after a reinstall under a new generation.
#[derive(Clone)]
pub struct SourceHandle {
    inner: Arc<SourceInner>,
    installed: InstalledSource,
}

impl SourceHandle {
    pub fn id(&self) -> SourceId {
        self.installed.id
    }

    pub fn generation(&self) -> u64 {
        self.installed.generation
    }

    /// Enter only if this exact generation is still the installed one.
    pub fn enter(&self) -> Option<SourceGuard> {
        let source = SyntheticSource {
            inner: Arc::clone(&self.inner),
        };
        source.try_enter(Some(self.installed))
    }

    pub fn is_current(&self) -> bool {
        let state = lock(&self.inner.state);
        !state.retired
            && state.phase == SourcePhase::Installed
            && state.current == Some(self.installed)
    }
}

/// RAII source-entry guard. Dropping it (normally or during unwinding)
/// decrements the active count exactly once and wakes any fenced
/// `uninstall`. While a guard lives, removal cannot complete. The
/// decrement is plain: the `Option` take guarantees exactly one
/// release against the increment that created this guard.
/// The guard cannot move off its entry thread, which also makes self-unload
/// detection valid for every safe caller.
///
/// ```compile_fail
/// use sentinel_title_tick::SyntheticSource;
/// let source = SyntheticSource::new();
/// source.install().unwrap();
/// let guard = source.enter().unwrap();
/// std::thread::scope(|scope| {
///     scope.spawn(move || drop(guard));
/// });
/// ```
pub struct SourceGuard {
    inner: Option<Arc<SourceInner>>,
    installed: InstalledSource,
    entering_thread: ThreadId,
    _entry_thread_only: PhantomData<Rc<()>>,
}

impl SourceGuard {
    pub fn id(&self) -> SourceId {
        self.installed.id
    }

    pub fn generation(&self) -> u64 {
        self.installed.generation
    }

    fn release(&mut self) {
        if let Some(inner) = self.inner.take() {
            {
                let mut state = lock(&inner.state);
                state.active_entries -= 1;
                let count = state
                    .active_threads
                    .get_mut(&self.entering_thread)
                    .expect("counted source thread");
                *count -= 1;
                if *count == 0 {
                    state.active_threads.remove(&self.entering_thread);
                }
            }
            inner.fence.notify_all();
        }
    }
}

impl Drop for SourceGuard {
    fn drop(&mut self) {
        self.release();
    }
}

thread_local! {
    /// Per-thread `script_call` nesting depth, keyed by source id.
    /// No entry means depth zero on this thread for that source.
    static CALL_DEPTHS: RefCell<Vec<(SourceId, usize)>> =
        const { RefCell::new(Vec::new()) };
}

/// RAII depth entry. Incremented (checked) before the original body
/// runs and removed on *every* exit path (ordinary return or
/// unwinding). Entry fails only if the checked increment overflows.
struct DepthGuard {
    id: SourceId,
}

impl DepthGuard {
    fn enter(id: SourceId) -> Option<(Self, bool)> {
        CALL_DEPTHS.with(|depths| {
            let mut depths = depths.borrow_mut();
            match depths.iter_mut().find(|(entry_id, _)| *entry_id == id) {
                Some((_, depth)) => {
                    *depth = depth.checked_add(1)?;
                    Some((Self { id }, *depth == 1))
                }
                None => {
                    depths.push((id, 1));
                    Some((Self { id }, true))
                }
            }
        })
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        let _ = CALL_DEPTHS.try_with(|depths| {
            if let Ok(mut depths) = depths.try_borrow_mut()
                && let Some(position) = depths.iter().position(|(id, _)| *id == self.id)
            {
                let depth = depths[position].1 - 1;
                if depth == 0 {
                    depths.swap_remove(position);
                } else {
                    depths[position].1 = depth;
                }
            }
        });
    }
}

fn default_synthetic_context() -> SyntheticContextProvider {
    SyntheticContextProvider::new(
        7,
        SyntheticTitleFields {
            sentinel: 0x7000,
            script: 0x7007,
        },
    )
}

/// Result of one fake `script_call`: the original's return value,
/// preserved exactly, plus optional notification bookkeeping. The
/// report/rejection are stored and never acted on.
pub struct CallOutcome<R> {
    pub value: R,
    /// A source guard was held across the original and any dispatch.
    pub source_entered: bool,
    pub source_id: Option<SourceId>,
    /// This call was outermost on its thread for its source *and*
    /// returned ordinarily, so one activation was attempted.
    pub was_outermost: bool,
    pub dispatch_report: Option<DispatchReport>,
    pub activation_rejection: Option<RejectReason>,
}

/// Outcome of the combined adapter unload ([`FakeScriptCallDriver::unload`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterUnloadOutcome {
    /// The source was fenced. Callback cleanup has its own outcome and may
    /// still require retention; this variant alone is not a release claim.
    SourceFenced(crate::UnloadOutcome),
    /// The source is still retained by in-flight entries; the session
    /// unload was *not* attempted and no token was released.
    RetainedSource(UninstallOutcome),
}

/// Fake `script_call` driver: a resident [`SyntheticSource`] in front
/// of a `TickSession`. Notification runs synchronously on the
/// caller's thread after the outermost ordinary return; this driver
/// creates no worker threads for callbacks.
///
/// Constructing a driver retains the session's source obligation
/// exactly once (`TickSession::retain_source`); clones share that one
/// token. Dropping a driver without [`Self::unload`] abandons the
/// token unreleased, leaving the obligation retained.
/// A session accepts notifications only on its creating thread; calls on other
/// threads still run the original and reject notification with `WrongThread`.
/// Drivers sharing one source share its handle authority and retirement fate.
pub struct FakeScriptCallDriver {
    source: SyntheticSource,
    session: TickSession,
    context: SyntheticContextProvider,
    retention: Arc<Mutex<Option<SessionSourceRetention>>>,
}

fn retain_source_token(session: &TickSession) -> Arc<Mutex<Option<SessionSourceRetention>>> {
    Arc::new(Mutex::new(session.retain_source()))
}

impl FakeScriptCallDriver {
    pub fn new(session: TickSession) -> Self {
        Self::with_context(session, default_synthetic_context())
    }

    /// Driver whose activations carry exactly `context` (saved title
    /// slot and sentinel/script fields), so full-path tests can pin
    /// the installed fields observed inside the callback.
    pub fn with_context(session: TickSession, context: SyntheticContextProvider) -> Self {
        let retention = retain_source_token(&session);
        Self {
            source: SyntheticSource::new(),
            session,
            context,
            retention,
        }
    }

    pub fn with_source(session: TickSession, source: SyntheticSource) -> Self {
        let retention = retain_source_token(&session);
        Self {
            source,
            session,
            context: default_synthetic_context(),
            retention,
        }
    }

    pub fn install_source(&self) -> Result<SourceHandle, InstallError> {
        self.source.install()
    }

    pub fn uninstall_source(&self, wait: Duration) -> UninstallOutcome {
        self.source.uninstall(wait)
    }

    pub fn source(&self) -> &SyntheticSource {
        &self.source
    }

    pub fn session(&self) -> &TickSession {
        &self.session
    }

    pub fn context(&self) -> &SyntheticContextProvider {
        &self.context
    }

    /// Combined adapter unload. Source fence FIRST: close callback
    /// admission, then permanently retire the source (retirement flag
    /// set under the source lock, then disarm/drain within `wait`), so
    /// no new epoch can be installed through any source clone while
    /// the session root is released. If the source stays retained,
    /// return [`AdapterUnloadOutcome::RetainedSource`] without
    /// touching the session unload or the retention token. Once the
    /// source is removed (or was never installed), take the token
    /// under the retention lock, release it with no lock held, and
    /// unload the session with the remaining wait. No plugin code
    /// runs while any source or retention lock is held.
    pub fn unload(&self, wait: Duration) -> AdapterUnloadOutcome {
        let deadline = Instant::now().checked_add(wait);
        self.session.close();
        let source_outcome = self.source.retire(wait);
        if let UninstallOutcome::Retained { .. } = source_outcome {
            return AdapterUnloadOutcome::RetainedSource(source_outcome);
        }
        let token = {
            let mut slot = lock(&self.retention);
            slot.take()
        };
        if let Some(token) = token {
            token.release();
        }
        let remaining = match deadline {
            Some(deadline) => deadline
                .checked_duration_since(Instant::now())
                .unwrap_or(Duration::ZERO),
            None => wait,
        };
        AdapterUnloadOutcome::SourceFenced(self.session.unload(remaining))
    }

    /// Call the fake original once. The return type `R` is fully
    /// generic and passed through exactly; no title ABI is assumed.
    ///
    /// * Source absent/closing/stale/foreign: the original still runs
    ///   on this caller, no activation is attempted, no callback can
    ///   run.
    /// * Source entered: a [`SourceGuard`] fences removal across the
    ///   original and any notification, and a per-source thread-local
    ///   depth entry is held across the original body only. Nested
    ///   calls on this thread are suppressed; the outermost ordinary
    ///   return removes the depth entry first, then attempts exactly
    ///   one activation + dispatch on this thread.
    /// * Original panics: no dispatch happens, both guards clean up
    ///   during unwinding, and the panic propagates to the caller.
    ///   Rust unwinding is not Windows SEH and is never treated as
    ///   fault containment for native code.
    pub fn call<R, F>(&self, original: F) -> CallOutcome<R>
    where
        F: FnOnce() -> R,
    {
        match self.source.enter() {
            Some(guard) => self.call_entered(guard, original),
            None => Self::call_without_source(original),
        }
    }

    /// Like [`Self::call`], but entry is attempted through a specific
    /// handle. Handles minted by a different source are rejected
    /// outright, and a stale handle of this source behaves exactly
    /// like an absent source: the original runs, nothing dispatches.
    pub fn call_via_handle<R, F>(&self, handle: &SourceHandle, original: F) -> CallOutcome<R>
    where
        F: FnOnce() -> R,
    {
        if !Arc::ptr_eq(&handle.inner, &self.source.inner) {
            return Self::call_without_source(original);
        }
        match handle.enter() {
            Some(guard) => self.call_entered(guard, original),
            None => Self::call_without_source(original),
        }
    }

    fn call_without_source<R, F>(original: F) -> CallOutcome<R>
    where
        F: FnOnce() -> R,
    {
        let value = original();
        CallOutcome {
            value,
            source_entered: false,
            source_id: None,
            was_outermost: false,
            dispatch_report: None,
            activation_rejection: None,
        }
    }

    fn call_entered<R, F>(&self, guard: SourceGuard, original: F) -> CallOutcome<R>
    where
        F: FnOnce() -> R,
    {
        let id = guard.id();
        // Depth entry lives only across the original body. On a panic
        // the DepthGuard drops during unwinding (depth restored) and
        // the SourceGuard drops as this frame unwinds; no dispatch.
        let (value, was_outermost) = match DepthGuard::enter(id) {
            Some((depth_guard, outermost)) => {
                let value = original();
                // Ordinary return only. Remove the depth entry *before*
                // notification: the tick runs outside any script-body
                // nesting, so a script call made from notification is a
                // fresh outermost for depth purposes (the session's own
                // reentrancy rejection still applies to it).
                drop(depth_guard);
                (value, outermost)
            }
            None => {
                // Checked depth increment exhausted: the original still
                // runs under the source guard, but never dispatches.
                (original(), false)
            }
        };

        let mut dispatch_report = None;
        let mut activation_rejection = None;
        if was_outermost {
            // The source guard is still held here: removal remains
            // fenced across the whole notification, even if this
            // activation is rejected because the session is closed.
            match self.session.activation(
                TickPhase::SyntheticOutermostScriptReturn,
                self.context.clone(),
            ) {
                Ok(activation) => {
                    dispatch_report = Some(self.session.dispatch(&activation));
                }
                Err(reason) => {
                    activation_rejection = Some(reason);
                }
            }
        }

        let outcome = CallOutcome {
            value,
            source_entered: true,
            source_id: Some(id),
            was_outermost,
            dispatch_report,
            activation_rejection,
        };
        drop(guard);
        outcome
    }
}

impl Clone for FakeScriptCallDriver {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            session: self.session.clone(),
            context: self.context.clone(),
            retention: Arc::clone(&self.retention),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BudgetPolicy, CallbackFault, DispatchOutcome, NotificationLease, RetainReason,
        SyntheticTlsSnapshot, UnloadOutcome, synthetic_tls_snapshot,
    };
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    fn test_budget() -> BudgetPolicy {
        BudgetPolicy {
            max_work: 64,
            max_elapsed: Duration::from_secs(60),
        }
    }

    fn counting_session(counter: Arc<AtomicUsize>) -> TickSession {
        TickSession::new_synthetic(
            test_budget(),
            move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
    }

    #[test]
    fn original_runs_without_source_and_return_is_exact_with_source() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));

        // Absent source: original still executes on the caller, no tick.
        let absent = driver.call(|| "exact".to_string());
        assert_eq!(absent.value, "exact");
        assert!(!absent.source_entered);
        assert!(!absent.was_outermost);
        assert!(absent.dispatch_report.is_none());
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        let _handle = driver.install_source().unwrap();

        // Arbitrary R passes through exactly, including collections…
        let out = driver.call(|| vec![41_u64, 1]);
        assert_eq!(out.value, vec![41, 1]);
        assert!(out.source_entered);
        assert!(out.was_outermost);
        assert!(out.dispatch_report.is_some());
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // …and `Result` values, error payload included.
        let out = driver.call(|| Err::<i32, &'static str>("boom"));
        assert_eq!(out.value, Err("boom"));
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn nested_calls_produce_exactly_one_outer_tick() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));
        let _handle = driver.install_source().unwrap();

        let outer = driver.call(|| {
            let inner = driver.call(|| 20_u32);
            assert_eq!(inner.value, 20);
            assert!(inner.source_entered);
            assert!(!inner.was_outermost);
            assert!(inner.dispatch_report.is_none());
            inner.value + 22
        });

        assert_eq!(outer.value, 42);
        assert!(outer.was_outermost);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn original_panic_restores_depth_and_source_without_dispatch() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));
        let _handle = driver.install_source().unwrap();

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = driver.call(|| -> u32 { panic!("fixture original panic") });
        }));
        assert!(panicked.is_err());
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert_eq!(driver.source().active_entries(), 0);

        // Depth was restored by RAII during unwinding: the next call is
        // outermost again and ticks exactly once.
        let out = driver.call(|| 7_u32);
        assert_eq!(out.value, 7);
        assert!(out.was_outermost);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn callback_fault_closes_session_and_original_value_unchanged() {
        let counter = Arc::new(AtomicUsize::new(0));
        let session_counter = Arc::clone(&counter);
        let session = TickSession::new_synthetic(
            test_budget(),
            move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
                session_counter.fetch_add(1, Ordering::SeqCst);
                Err(CallbackFault(7))
            },
        );
        let driver = FakeScriptCallDriver::new(session);
        let _handle = driver.install_source().unwrap();

        let first = driver.call(|| "original-value".to_string());
        assert_eq!(first.value, "original-value");
        let report = first.dispatch_report.expect("fault still reports");
        assert_eq!(
            report.outcome,
            DispatchOutcome::CallbackFault(CallbackFault(7))
        );
        assert!(report.started);
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // The fault closed the session: the original still runs and
        // its value is preserved, but activation is rejected Closed
        // and the callback does not run again.
        let second = driver.call(|| 99_u32);
        assert_eq!(second.value, 99);
        assert!(second.source_entered);
        assert!(second.was_outermost);
        assert!(second.dispatch_report.is_none());
        assert_eq!(second.activation_rejection, Some(RejectReason::Closed));
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn install_is_reversible_stale_handles_never_enter_and_unload_counts() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));
        let original_runs = Arc::new(AtomicUsize::new(0));

        let first = driver.install_source().unwrap();
        let first_generation = first.generation();
        assert!(matches!(
            driver.install_source(),
            Err(InstallError::AlreadyInstalled { .. })
        ));
        assert!(first.enter().is_some());

        assert_eq!(
            driver.uninstall_source(Duration::ZERO),
            UninstallOutcome::Removed {
                generation: first_generation,
                removed_count: 1,
            }
        );
        assert_eq!(
            driver.uninstall_source(Duration::ZERO),
            UninstallOutcome::NotInstalled
        );
        assert!(!first.is_current());
        assert!(first.enter().is_none());

        // Stale handle: original still runs, no callback.
        let runs = Arc::clone(&original_runs);
        let out = driver.call_via_handle(&first, move || {
            runs.fetch_add(1, Ordering::SeqCst);
            5_u32
        });
        assert_eq!(out.value, 5);
        assert!(!out.source_entered);
        assert_eq!(original_runs.load(Ordering::SeqCst), 1);
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        // Reinstall mints a new generation; the stale handle stays out.
        let second = driver.install_source().unwrap();
        assert_eq!(second.generation(), first_generation + 1);
        assert_ne!(second.id(), first.id());
        assert!(first.enter().is_none());

        let runs = Arc::clone(&original_runs);
        let stale = driver.call_via_handle(&first, move || {
            runs.fetch_add(1, Ordering::SeqCst);
            6_u32
        });
        assert_eq!(stale.value, 6);
        assert!(!stale.source_entered);
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        let live = driver.call_via_handle(&second, || 7_u32);
        assert_eq!(live.value, 7);
        assert!(live.source_entered);
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // Combined unload final counts: the held retention makes a raw
        // session unload retained (SourceNotFenced) until the adapter
        // fences its source and releases the token exactly once.
        assert_eq!(driver.session().snapshot().retained_sources, 1);
        assert_eq!(
            driver.session().unload(Duration::ZERO),
            UnloadOutcome::Retained(RetainReason::SourceNotFenced)
        );
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
        );
        assert_eq!(driver.source().removed_count(), 2);
        assert_eq!(driver.session().snapshot().retained_sources, 0);
        assert_eq!(driver.session().snapshot().release_commits, 1);
    }

    #[test]
    fn closed_session_entry_blocks_adapter_unload_until_handler_exits() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));
        let handle = driver.install_source().unwrap();
        assert_eq!(driver.session().snapshot().retained_sources, 1);

        // Close callback admission BEFORE any source entry happens.
        driver.session().close();

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        std::thread::scope(|scope| {
            let driver_ref = &driver;
            let handle_ref = &handle;
            let worker = scope.spawn(move || {
                driver_ref.call_via_handle(handle_ref, move || {
                    let _ = entered_tx.send(());
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    42_u32
                })
            });

            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // Source handler in flight; callback active count is zero.
            assert_eq!(driver.source().active_entries(), 1);
            assert_eq!(counter.load(Ordering::SeqCst), 0);
            assert_eq!(driver.session().snapshot().active_callbacks, 0);

            // Combined unload fences the source first: retained, and
            // the session unload is not attempted at all.
            let retained = driver.unload(Duration::ZERO);
            assert!(matches!(
                retained,
                AdapterUnloadOutcome::RetainedSource(UninstallOutcome::Retained {
                    active_entries: 1,
                    ..
                })
            ));
            assert_eq!(driver.session().snapshot().release_commits, 0);
            assert_eq!(driver.session().snapshot().retained_sources, 1);
            assert_eq!(driver.source().removed_count(), 0);
            // Final-unload retirement is already in force: reopening
            // the source for a new epoch is refused outright.
            assert!(matches!(
                driver.install_source(),
                Err(InstallError::Retired)
            ));
            assert!(handle.enter().is_none());

            release_tx.send(()).unwrap();
            let outcome = worker.join().unwrap();
            assert_eq!(outcome.value, 42);
            assert!(outcome.source_entered);
            assert!(outcome.was_outermost);
            // Session was closed before entry: activation rejected
            // Closed, callback never ran.
            assert_eq!(outcome.activation_rejection, Some(RejectReason::Closed));
            assert_eq!(counter.load(Ordering::SeqCst), 0);
            assert_eq!(driver.source().active_entries(), 0);

            // Now the combined unload releases exactly once: source
            // removal count 1, retention back to zero, one commit. A
            // repeat unload changes none of those counts.
            assert_eq!(
                driver.unload(Duration::ZERO),
                AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
            );
            assert_eq!(driver.source().removed_count(), 1);
            assert_eq!(driver.session().snapshot().retained_sources, 0);
            assert_eq!(driver.session().snapshot().release_commits, 1);

            assert_eq!(
                driver.unload(Duration::ZERO),
                AdapterUnloadOutcome::SourceFenced(UnloadOutcome::AlreadyReleased)
            );
            assert_eq!(driver.source().removed_count(), 1);
            assert_eq!(driver.session().snapshot().release_commits, 1);
        });
    }

    #[test]
    fn guard_release_and_removal_counts_are_exactly_once() {
        // Source machine alone: no callback session involved at all.
        let source = SyntheticSource::new();
        let first = source.install().unwrap();

        {
            let guard = first.enter().unwrap();
            assert_eq!(source.active_entries(), 1);
            drop(guard);
            assert_eq!(source.active_entries(), 0);
        }

        assert_eq!(
            source.uninstall(Duration::ZERO),
            UninstallOutcome::Removed {
                generation: first.generation(),
                removed_count: 1,
            }
        );
        assert_eq!(
            source.uninstall(Duration::ZERO),
            UninstallOutcome::NotInstalled
        );
        assert_eq!(source.removed_count(), 1);

        let second = source.install().unwrap();
        assert_eq!(source.removed_count(), 1);
        assert!(first.enter().is_none());
        assert_eq!(
            source.uninstall(Duration::ZERO),
            UninstallOutcome::Removed {
                generation: second.generation(),
                removed_count: 2,
            }
        );
        assert_eq!(
            source.uninstall(Duration::ZERO),
            UninstallOutcome::NotInstalled
        );
        assert_eq!(source.removed_count(), 2);
        assert_eq!(source.installed_count(), 2);
    }

    #[test]
    fn foreign_handle_original_runs_without_callback() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));
        let _own = driver.install_source().unwrap();

        // A handle minted by an unrelated source must not tick this
        // driver, even while this driver's own source is installed.
        let other_source = SyntheticSource::new();
        let foreign = other_source.install().unwrap();
        assert!(foreign.enter().is_some());
        assert_eq!(other_source.active_entries(), 0);

        let runs = Arc::new(AtomicUsize::new(0));
        let run_counter = Arc::clone(&runs);
        let out = driver.call_via_handle(&foreign, move || {
            run_counter.fetch_add(1, Ordering::SeqCst);
            55_u32
        });
        assert_eq!(out.value, 55);
        assert!(!out.source_entered);
        assert!(!out.was_outermost);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn adapter_unload_retires_source_against_clone_reinstall() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(Arc::clone(&counter)));
        let source_clone = driver.source().clone();

        // Install through the clone: same underlying source.
        let handle = source_clone.install().unwrap();
        let out = driver.call_via_handle(&handle, || 1_u32);
        assert_eq!(out.value, 1);
        assert!(out.source_entered);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        assert!(!source_clone.is_retired());

        // Final adapter unload fences and retires the source, then
        // releases the session root exactly once.
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
        );
        assert_eq!(source_clone.removed_count(), 1);
        assert!(source_clone.is_retired());
        assert_eq!(driver.session().snapshot().retained_sources, 0);
        assert_eq!(driver.session().snapshot().release_commits, 1);

        // No reopening through any clone or handle after final unload:
        // install and entry stay rejected, and the removal count does
        // not move again.
        assert!(matches!(source_clone.install(), Err(InstallError::Retired)));
        assert!(matches!(
            driver.install_source(),
            Err(InstallError::Retired)
        ));
        assert!(handle.enter().is_none());
        assert!(source_clone.enter().is_none());
        assert!(!handle.is_current());
        assert_eq!(
            source_clone.uninstall(Duration::ZERO),
            UninstallOutcome::NotInstalled
        );
        assert_eq!(source_clone.removed_count(), 1);

        // The original still runs on the caller; nothing ticks.
        let out = driver.call(|| 9_u32);
        assert_eq!(out.value, 9);
        assert!(!out.source_entered);
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        // A repeat final unload changes no final count.
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::AlreadyReleased)
        );
        assert_eq!(source_clone.removed_count(), 1);
        assert_eq!(driver.session().snapshot().release_commits, 1);
    }

    #[test]
    fn with_context_installs_exact_sentinel_fields_during_callback() {
        let seen: Arc<Mutex<Option<SyntheticTlsSnapshot>>> = Arc::new(Mutex::new(None));
        let seen_in_callback = Arc::clone(&seen);
        let session = TickSession::new_synthetic(
            test_budget(),
            move |_lease: &mut NotificationLease<'_>| -> Result<(), CallbackFault> {
                if let Ok(snapshot) = synthetic_tls_snapshot() {
                    *seen_in_callback.lock().unwrap() = Some(snapshot);
                }
                Ok(())
            },
        );

        let fields = SyntheticTitleFields {
            sentinel: 0xABCD_7000,
            script: 0xABCD_7007,
        };
        let provider = SyntheticContextProvider::new(7, fields);
        assert_eq!(provider.saved_title_slot(), 7);
        let driver = FakeScriptCallDriver::with_context(session, provider);
        let _handle = driver.install_source().unwrap();

        let out = driver.call(|| 1_u32);
        assert_eq!(out.value, 1);
        assert!(out.was_outermost);

        let snapshot = seen.lock().unwrap().clone().expect("callback ran");
        assert_eq!(snapshot.slots.get(&7), Some(&fields));
    }

    #[derive(Debug, PartialEq, Eq)]
    struct FakeReturn {
        integer_bits: u64,
        float_bits: [u8; 16],
        return_storage: Vec<u64>,
    }

    fn fake_return() -> FakeReturn {
        FakeReturn {
            integer_bits: 0xFEDC_BA98_7654_3210,
            float_bits: [0xA5; 16],
            return_storage: vec![17, 23, 0xDEAD_BEEF],
        }
    }

    #[test]
    fn callback_rust_panic_preserves_original_bundle_and_balances_source_fence() {
        let original_runs = AtomicUsize::new(0);
        let callback_runs = Arc::new(AtomicUsize::new(0));
        let bodies = callback_runs.clone();
        let session = TickSession::new_synthetic(test_budget(), move |_| {
            bodies.fetch_add(1, Ordering::SeqCst);
            panic!("synthetic callback Rust panic, not Windows SEH");
        });
        let driver = FakeScriptCallDriver::new(session);
        driver.install_source().unwrap();
        let before = synthetic_tls_snapshot().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver.call(|| {
                original_runs.fetch_add(1, Ordering::SeqCst);
                fake_return()
            })
        }));
        let result = result.unwrap();
        assert_eq!(result.value, fake_return());
        assert_eq!(
            result.dispatch_report.unwrap().outcome,
            DispatchOutcome::Panicked {
                payload_drop_panicked: false
            }
        );
        assert_eq!(original_runs.load(Ordering::SeqCst), 1);
        assert_eq!(callback_runs.load(Ordering::SeqCst), 1);
        assert_eq!(driver.source().active_entries(), 0);
        let counts = driver.session().snapshot();
        assert_eq!(
            (
                counts.starts,
                counts.returns,
                counts.active_callbacks,
                counts.callback_panics
            ),
            (1, 1, 0, 1)
        );
        assert_eq!(synthetic_tls_snapshot().unwrap(), before);
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
        );
        assert_eq!(driver.source().removed_count(), 1);
    }

    struct PayloadDropProbe {
        source: SyntheticSource,
        session: TickSession,
        seen: Arc<Mutex<Vec<(usize, usize, UninstallOutcome)>>>,
    }

    impl Drop for PayloadDropProbe {
        fn drop(&mut self) {
            let source_active = self.source.active_entries();
            let callback_active = self.session.snapshot().active_callbacks;
            let removed = self.source.uninstall(Duration::ZERO);
            self.seen
                .lock()
                .unwrap()
                .push((source_active, callback_active, removed));
            panic!("synthetic panic payload destructor fault");
        }
    }

    #[test]
    fn payload_destructor_stays_inside_both_fences_and_original_bundle_survives() {
        let source = SyntheticSource::new();
        let source_in_callback = source.clone();
        let session_slot: Arc<Mutex<Option<TickSession>>> = Arc::new(Mutex::new(None));
        let slot_in_callback = session_slot.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in_callback = seen.clone();
        let session = TickSession::new_synthetic(test_budget(), move |_| {
            std::panic::panic_any(PayloadDropProbe {
                source: source_in_callback.clone(),
                session: slot_in_callback.lock().unwrap().as_ref().unwrap().clone(),
                seen: seen_in_callback.clone(),
            });
        });
        *session_slot.lock().unwrap() = Some(session.clone());
        let driver = FakeScriptCallDriver::with_source(session, source);
        let handle = driver.install_source().unwrap();
        let before = synthetic_tls_snapshot().unwrap();
        let mut originals = 0;
        let out = driver.call(|| {
            originals += 1;
            fake_return()
        });
        assert_eq!(out.value, fake_return());
        assert_eq!(originals, 1);
        assert_eq!(
            out.dispatch_report.unwrap().outcome,
            DispatchOutcome::Panicked {
                payload_drop_panicked: true
            }
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                1,
                1,
                UninstallOutcome::Retained {
                    active_entries: 1,
                    generation: handle.generation()
                }
            )]
        );
        assert_eq!(driver.source().active_entries(), 0);
        assert_eq!(driver.session().snapshot().active_callbacks, 0);
        assert_eq!(synthetic_tls_snapshot().unwrap(), before);
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Retained(
                RetainReason::PanicPayloadDestructor
            ))
        );
        assert_eq!(driver.session().snapshot().release_commits, 0);
        assert_eq!(driver.source().removed_count(), 1);
    }

    #[test]
    fn callback_script_call_reentry_runs_original_twice_but_starts_one_notification() {
        let slot: Arc<Mutex<Option<FakeScriptCallDriver>>> = Arc::new(Mutex::new(None));
        let callback_slot = slot.clone();
        let originals = Arc::new(AtomicUsize::new(0));
        let nested_originals = originals.clone();
        let bodies = Arc::new(AtomicUsize::new(0));
        let body_count = bodies.clone();
        let session = TickSession::new_synthetic(test_budget(), move |lease| {
            body_count.fetch_add(1, Ordering::SeqCst);
            let driver = callback_slot.lock().unwrap().as_ref().unwrap().clone();
            assert_eq!(driver.source().active_entries(), 1);
            let nested = driver.call(|| {
                nested_originals.fetch_add(1, Ordering::SeqCst);
                23
            });
            assert_eq!(nested.value, 23);
            assert_eq!(
                nested.dispatch_report.unwrap().outcome,
                DispatchOutcome::Rejected(RejectReason::Reentrant)
            );
            assert_eq!(lease.validate(), Ok(()));
            assert_eq!(driver.source().active_entries(), 1);
            Ok(())
        });
        let driver = FakeScriptCallDriver::new(session);
        *slot.lock().unwrap() = Some(driver.clone());
        driver.install_source().unwrap();
        let out = driver.call(|| {
            originals.fetch_add(1, Ordering::SeqCst);
            19
        });
        assert_eq!(out.value, 19);
        assert_eq!(
            out.dispatch_report.unwrap().outcome,
            DispatchOutcome::Completed
        );
        assert_eq!(originals.load(Ordering::SeqCst), 2);
        assert_eq!(bodies.load(Ordering::SeqCst), 1);
        let counts = driver.session().snapshot();
        assert_eq!(
            (
                counts.starts,
                counts.returns,
                counts.rejected,
                counts.active_callbacks
            ),
            (1, 1, 1, 0)
        );
        assert_eq!(driver.source().active_entries(), 0);
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
        );
        slot.lock().unwrap().take();
    }

    #[test]
    fn callback_self_unload_defers_source_fence_without_waiting_on_its_stack() {
        let slot: Arc<Mutex<Option<FakeScriptCallDriver>>> = Arc::new(Mutex::new(None));
        let callback_slot = slot.clone();
        let seen = Arc::new(Mutex::new(None));
        let seen_in_callback = seen.clone();
        let session = TickSession::new_synthetic(test_budget(), move |lease| {
            let driver = callback_slot.lock().unwrap().as_ref().unwrap().clone();
            let began = Instant::now();
            let outcome = driver.unload(Duration::from_secs(60));
            assert!(
                began.elapsed() < Duration::from_secs(5),
                "self unload waited on its own source frame"
            );
            assert_eq!(lease.validate(), Err(RejectReason::Closed));
            *seen_in_callback.lock().unwrap() = Some(outcome);
            assert_eq!(driver.source().active_entries(), 1);
            assert_eq!(driver.session().snapshot().active_callbacks, 1);
            assert_eq!(driver.session().snapshot().release_commits, 0);
            Ok(())
        });
        let driver = FakeScriptCallDriver::new(session);
        *slot.lock().unwrap() = Some(driver.clone());
        let handle = driver.install_source().unwrap();
        let out = driver.call(|| 31);
        assert_eq!(out.value, 31);
        assert_eq!(
            out.dispatch_report.unwrap().outcome,
            DispatchOutcome::Completed
        );
        assert_eq!(
            *seen.lock().unwrap(),
            Some(AdapterUnloadOutcome::RetainedSource(
                UninstallOutcome::Retained {
                    active_entries: 1,
                    generation: handle.generation()
                }
            ))
        );
        assert_eq!(driver.source().removed_count(), 0);
        assert_eq!(driver.session().snapshot().release_commits, 0);
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
        );
        assert_eq!(driver.source().removed_count(), 1);
        assert_eq!(driver.session().snapshot().release_commits, 1);
        slot.lock().unwrap().take();
    }

    #[test]
    fn actual_other_thread_runs_original_but_never_notification() {
        let counter = Arc::new(AtomicUsize::new(0));
        let driver = FakeScriptCallDriver::new(counting_session(counter.clone()));
        driver.install_source().unwrap();
        let caller_thread = thread::current().id();
        let out = thread::scope(|scope| {
            scope
                .spawn(|| driver.call(|| thread::current().id()))
                .join()
                .unwrap()
        });
        assert_ne!(out.value, caller_thread);
        assert!(out.source_entered);
        assert_eq!(
            out.dispatch_report.unwrap().outcome,
            DispatchOutcome::Rejected(RejectReason::WrongThread)
        );
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert_eq!(driver.source().active_entries(), 0);
        let counts = driver.session().snapshot();
        assert_eq!(
            (
                counts.starts,
                counts.returns,
                counts.rejected,
                counts.active_callbacks
            ),
            (0, 0, 1, 0)
        );
        assert_eq!(
            driver.unload(Duration::ZERO),
            AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released)
        );
        assert_eq!(driver.source().removed_count(), 1);
    }
}
