use super::*;
use sentinel_plugin::facade::{Lifecycle, LifecycleMailbox, LifecycleOutcome, PluginState};

trait ControlsBackend {
    fn load_controls(&self, request: &str) -> Result<u64, sentinel_plugin_dotnet_host::LoadError>;
    fn unload_controls(&self, token: u64) -> i32;
    fn advance_controls(&self, token: u64, tick: TickV1) -> (i32, StepResultV1);
}

impl ControlsBackend for NetFxBackend {
    fn load_controls(&self, request: &str) -> Result<u64, sentinel_plugin_dotnet_host::LoadError> { self.load(request) }
    fn unload_controls(&self, token: u64) -> i32 { self.unload(token, UNLOAD_TIMEOUT_MS) }
    fn advance_controls(&self, token: u64, tick: TickV1) -> (i32, StepResultV1) { self.advance(token, tick) }
}

pub(super) struct ControlsWorker {
    slot: Arc<AtomicU64>,
    request: String,
    seen: Vec<u64>,
    state: PluginState,
    cutoff: Option<Instant>,
}

impl ControlsWorker {
    pub(super) fn new(slot: Arc<AtomicU64>, request: String) -> Self {
        let token = slot.load(Ordering::SeqCst);
        Self { slot, request, seen: if token == 0 { Vec::new() } else { vec![token] },
            state: if token == 0 { PluginState::Unloaded } else { PluginState::Running }, cutoff: None }
    }

    pub(super) fn initial_failure(&mut self, mailbox: &LifecycleMailbox, code: i32) {
        let token = self.slot.load(Ordering::SeqCst);
        self.state = if token == 0 { PluginState::Unloaded } else { PluginState::Retained };
        mailbox.observe(token, self.state, Some(code));
    }

    pub(super) fn run(&mut self, mailbox: &LifecycleMailbox, stopping: &AtomicBool,
        tick: TickV1, published: Instant, backend: &NetFxBackend) -> (i32, StepResultV1) {
        self.tick(mailbox, stopping, tick, published, backend)
    }

    fn tick(&mut self, mailbox: &LifecycleMailbox, stopping: &AtomicBool,
        tick: TickV1, published: Instant, backend: &impl ControlsBackend) -> (i32, StepResultV1) {
        let idle = (STATUS_OK, StepResultV1::new(STATUS_OK, 0));
        if stopping.load(Ordering::SeqCst) { mailbox.close(); return idle; }
        if let Some(command) = mailbox.take() {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.execute(command.action, stopping, tick, backend)
            })).unwrap_or_else(|_| {
                self.state = if self.slot.load(Ordering::SeqCst) == 0 { PluginState::Unloaded } else { PluginState::Retained };
                LifecycleOutcome::Failed(sentinel_plugin_dotnet_host::STATUS_FAULT)
            });
            mailbox.complete(command, outcome, self.slot.load(Ordering::SeqCst), self.state);
            self.cutoff = Some(Instant::now());
            return idle;
        }
        if self.state != PluginState::Running || self.cutoff.is_some_and(|at| published <= at) { return idle; }
        let token = self.slot.load(Ordering::SeqCst);
        let started = sentinel_plugin::frame_profile::start();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.advance_controls(token, tick)))
            .unwrap_or((sentinel_plugin_dotnet_host::STATUS_FAULT, StepResultV1::new(sentinel_plugin_dotnet_host::STATUS_FAULT, 0)));
        if let Some(started) = started { sentinel_plugin::frame_profile::advanced(started); }
        if result.0 != STATUS_OK || result.1.status != STATUS_OK {
            self.state = PluginState::Faulted;
            let code = if result.0 != STATUS_OK { result.0 } else { result.1.status };
            mailbox.observe(token, self.state, Some(code));
        }
        // The command worker must remain callable even after the plugin stops.
        idle
    }

    fn execute(&mut self, action: Lifecycle, stopping: &AtomicBool, tick: TickV1,
        backend: &impl ControlsBackend) -> LifecycleOutcome {
        let current = self.slot.load(Ordering::SeqCst);
        if (action == Lifecycle::Load) != (current == 0) { return LifecycleOutcome::Ignored; }
        if current != 0 {
            self.state = PluginState::Retained;
            let status = retire_token(&self.slot, |old| backend.unload_controls(old));
            if status != STATUS_UNLOADED {
                if self.slot.load(Ordering::SeqCst) == 0 { self.state = PluginState::Unloaded; }
                return LifecycleOutcome::Failed(status);
            }
            self.state = PluginState::Unloaded;
            let stale = backend.advance_controls(current, tick).0;
            if stale != sentinel_plugin_dotnet_host::STATUS_STALE_TOKEN {
                self.slot.store(current, Ordering::SeqCst);
                self.state = PluginState::Retained;
                return LifecycleOutcome::Failed(if stale == STATUS_OK { sentinel_plugin_dotnet_host::STATUS_FAULT } else { stale });
            }
        }
        if action != Lifecycle::Unload {
            if stopping.load(Ordering::SeqCst) { return LifecycleOutcome::Cancelled; }
            // Bound token history without admitting an unverifiable generation.
            if self.seen.len() >= 4096 { return LifecycleOutcome::Failed(sentinel_plugin_dotnet_host::STATUS_FAULT); }
            match install_token(&self.slot, &self.seen, || backend.load_controls(&self.request)) {
                Ok(token) => { self.seen.push(token); self.state = PluginState::Running; }
                Err(status) => {
                    let token = self.slot.load(Ordering::SeqCst);
                    if token != 0 && !self.seen.contains(&token) { self.seen.push(token); }
                    self.state = if token == 0 { PluginState::Unloaded } else { PluginState::Retained };
                    return LifecycleOutcome::Failed(status);
                }
            }
        }
        LifecycleOutcome::Success
    }
}

/// Trainer-only backend boundary. There is deliberately no unload: the profile
/// disables manual unloading, and any retained failed-load cleanup token stays
/// on the worker slot for host shutdown to drain.
trait TrainerBackend {
    fn load_trainer(&self, request: &str) -> Result<u64, sentinel_plugin_dotnet_host::LoadError>;
    fn advance_trainer(&self, token: u64, tick: TickV1) -> (i32, StepResultV1);
}

impl TrainerBackend for NetFxBackend {
    fn load_trainer(&self, request: &str) -> Result<u64, sentinel_plugin_dotnet_host::LoadError> {
        self.load(request)
    }
    fn advance_trainer(&self, token: u64, tick: TickV1) -> (i32, StepResultV1) {
        self.advance(token, tick)
    }
}

/// Opt-in trainer profile worker. The slot stays zero until a bounded console
/// request arrives, so generation zero performs no load and no tick, and a
/// duplicate load can never create a second instance. A terminal step is
/// recorded once (Completed or Faulted) and no further advance follows it.
pub(super) struct TrainerWorker {
    slot: Arc<AtomicU64>,
    request: String,
    seen: Vec<u64>,
    state: PluginState,
    cutoff: Option<Instant>,
}

impl TrainerWorker {
    pub(super) fn new(slot: Arc<AtomicU64>, request: String) -> Self {
        let token = slot.load(Ordering::SeqCst);
        Self {
            seen: if token == 0 { Vec::new() } else { vec![token] },
            state: if token == 0 { PluginState::Unloaded } else { PluginState::Running },
            cutoff: None,
            slot,
            request,
        }
    }

    pub(super) fn run(&mut self, mailbox: &LifecycleMailbox, stopping: &AtomicBool,
        tick: TickV1, published: Instant, backend: &NetFxBackend) -> (i32, StepResultV1) {
        self.tick(mailbox, stopping, tick, published, backend)
    }

    fn tick(&mut self, mailbox: &LifecycleMailbox, stopping: &AtomicBool,
        tick: TickV1, published: Instant, backend: &impl TrainerBackend) -> (i32, StepResultV1) {
        let idle = (STATUS_OK, StepResultV1::new(STATUS_OK, 0));
        if stopping.load(Ordering::SeqCst) { mailbox.close(); return idle; }
        if let Some(command) = mailbox.take() {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.execute(command.action, stopping, backend)
            })).unwrap_or_else(|_| {
                self.state = if self.slot.load(Ordering::SeqCst) == 0 { PluginState::Unloaded } else { PluginState::Retained };
                LifecycleOutcome::Failed(sentinel_plugin_dotnet_host::STATUS_FAULT)
            });
            mailbox.complete(command, outcome, self.slot.load(Ordering::SeqCst), self.state);
            self.cutoff = Some(Instant::now());
            return idle;
        }
        if self.state != PluginState::Running || self.cutoff.is_some_and(|at| published <= at) {
            return idle;
        }
        let token = self.slot.load(Ordering::SeqCst);
        let started = sentinel_plugin::frame_profile::start();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            backend.advance_trainer(token, tick)
        })).unwrap_or((sentinel_plugin_dotnet_host::STATUS_FAULT,
            StepResultV1::new(sentinel_plugin_dotnet_host::STATUS_FAULT, 0)));
        if let Some(started) = started { sentinel_plugin::frame_profile::advanced(started); }
        if result.0 != STATUS_OK {
            self.finish(mailbox, PluginState::Faulted, token, result.0);
        } else if result.1.status == sentinel_plugin_dotnet_host::STEP_STATUS_COMPLETED {
            self.finish(mailbox, PluginState::Completed, token, result.1.status);
        } else if result.1.status != STATUS_OK {
            self.finish(mailbox, PluginState::Faulted, token, result.1.status);
        }
        // The worker must remain callable after a terminal step.
        idle
    }

    fn finish(&mut self, mailbox: &LifecycleMailbox, state: PluginState, token: u64, status: i32) {
        self.state = state;
        mailbox.observe(token, state, (state == PluginState::Faulted).then_some(status));
        eprintln!(
            "{}",
            sentinel_plugin::facade::lifecycle_terminal_line(state, token, status)
        );
    }

    fn execute(&mut self, action: Lifecycle, stopping: &AtomicBool,
        backend: &impl TrainerBackend) -> LifecycleOutcome {
        // Loads only. A manual unload or reload is disabled in this profile,
        // and a load is admissible only while no generation or cleanup token
        // is retained, so a duplicate cannot replace or duplicate the instance.
        if action != Lifecycle::Load || self.slot.load(Ordering::SeqCst) != 0 {
            return LifecycleOutcome::Ignored;
        }
        if stopping.load(Ordering::SeqCst) { return LifecycleOutcome::Cancelled; }
        // Bound token history without admitting an unverifiable generation.
        if self.seen.len() >= 4096 {
            return LifecycleOutcome::Failed(sentinel_plugin_dotnet_host::STATUS_FAULT);
        }
        match install_token(&self.slot, &self.seen, || backend.load_trainer(&self.request)) {
            Ok(token) => {
                self.seen.push(token);
                self.state = PluginState::Running;
                LifecycleOutcome::Success
            }
            Err(status) => {
                let token = self.slot.load(Ordering::SeqCst);
                if token != 0 && !self.seen.contains(&token) { self.seen.push(token); }
                self.state = if token == 0 { PluginState::Unloaded } else { PluginState::Retained };
                // A retained cleanup token is owned by host shutdown, which
                // reads this worker slot; it is never unloaded here.
                LifecycleOutcome::Failed(status)
            }
        }
    }
}

#[cfg(test)]
#[path = "managed_command_tests.rs"]
mod tests;
