use super::Lifecycle;
use std::collections::VecDeque;
use std::sync::Mutex;

/// The two independent managed lifecycles. Each target owns its own mailbox,
/// so a Controls shortcut or console request can never reach the trainer and
/// the trainer's bounded console requests never reach Controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleTarget {
    Controls,
    Trainer,
}

impl LifecycleTarget {
    pub fn label(self) -> &'static str {
        match self {
            LifecycleTarget::Controls => "controls",
            LifecycleTarget::Trainer => "trainer",
        }
    }

    pub fn unavailable(self) -> &'static str {
        match self {
            LifecycleTarget::Controls => "Controls example unavailable.",
            LifecycleTarget::Trainer => "Trainer unavailable.",
        }
    }
}

impl std::fmt::Display for LifecycleTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleRequest {
    pub id: u64,
    pub action: Lifecycle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginState { Running, Unloaded, Busy, Retained, Faulted, Completed, Closed }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleOutcome { Success, Ignored, Failed(i32), Cancelled }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LifecycleResult {
    pub target: LifecycleTarget,
    pub request: LifecycleRequest,
    pub outcome: LifecycleOutcome,
    pub generation: u64,
}

impl std::fmt::Display for LifecycleResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} request={} action={:?} result={:?} generation={}",
            self.target, self.request.id, self.request.action, self.outcome, self.generation)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LifecycleStatus {
    pub target: LifecycleTarget,
    pub generation: u64,
    pub state: PluginState,
    pub last_failure: Option<i32>,
    pub accepted: u64,
    pub completed: u64,
    pub pending: usize,
}

impl std::fmt::Display for LifecycleStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} generation={} state={:?} last_failure={:?} accepted={} completed={} pending={}",
            self.target, self.generation, self.state, self.last_failure, self.accepted, self.completed, self.pending)
    }
}

/// Exactly the acceptance evidence line the free-roam monitor parses:
/// `trainer accepted request=<id> action=<Action>`. Emitted on successful
/// admission, before any worker response.
pub fn lifecycle_accepted_line(target: LifecycleTarget, id: u64, action: Lifecycle) -> String {
    format!("{target} accepted request={id} action={action:?}")
}

/// Exactly the terminal step evidence line the free-roam monitor parses:
/// `trainer state=Completed generation=<n> status=7` or the Faulted form.
/// Emitted by the worker when a step reaches a terminal outcome.
pub fn lifecycle_terminal_line(state: PluginState, generation: u64, status: i32) -> String {
    format!("trainer state={state:?} generation={generation} status={status}")
}

struct MailboxState {
    status: LifecycleStatus,
    queue: VecDeque<LifecycleRequest>,
    active: Option<LifecycleRequest>,
    results: VecDeque<LifecycleResult>,
    closed: bool,
}

/// Host-owned copied requests survive managed generation replacement. No lock
/// is held while a plugin callback, load or unload executes.
pub struct LifecycleMailbox {
    target: LifecycleTarget,
    state: Mutex<MailboxState>,
}

impl LifecycleMailbox {
    /// The historical mailbox: the disposable Controls example.
    pub fn new(generation: u64) -> Self {
        Self::new_for(LifecycleTarget::Controls, generation)
    }

    /// A mailbox for exactly one target. A trainer mailbox starts dormant at
    /// generation zero and reports `Unloaded` until a bounded request runs.
    pub fn new_for(target: LifecycleTarget, generation: u64) -> Self {
        Self {
            target,
            state: Mutex::new(MailboxState {
                status: LifecycleStatus { target, generation,
                    state: if generation == 0 { PluginState::Unloaded } else { PluginState::Running },
                    last_failure: None, accepted: 0, completed: 0, pending: 0 },
                queue: VecDeque::new(), active: None, results: VecDeque::new(), closed: false,
            }),
        }
    }

    pub fn target(&self) -> LifecycleTarget {
        self.target
    }

    pub fn submit(&self, action: Lifecycle) -> Result<u64, &'static str> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.closed { return Err(self.target.unavailable()); }
        // Reserve result space at admission, including an in-flight command.
        let pending = s.queue.len() + usize::from(s.active.is_some());
        if pending >= 16 || pending + s.results.len() >= 64 { return Err("Command queue full."); }
        let id = s.status.accepted.checked_add(1).ok_or("Command identifiers exhausted.")?;
        s.status.accepted = id;
        s.queue.push_back(LifecycleRequest { id, action });
        // Acceptance is logged before the lock is released, so a worker's take
        // and result cannot be printed ahead of the marker. A refusal returns
        // above and logs nothing, and only the trainer profile announces.
        if self.target == LifecycleTarget::Trainer {
            eprintln!("{}", lifecycle_accepted_line(self.target, id, action));
        }
        Ok(id)
    }

    pub fn take(&self) -> Option<LifecycleRequest> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.closed || s.active.is_some() { return None; }
        let request = s.queue.pop_front()?;
        s.active = Some(request);
        s.status.state = PluginState::Busy;
        Some(request)
    }

    pub fn complete(&self, request: LifecycleRequest, outcome: LifecycleOutcome, generation: u64, state: PluginState) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.active != Some(request) || s.closed { return false; }
        s.active = None;
        s.status.generation = generation;
        s.status.state = state;
        Self::record(&mut s, self.target, request, outcome);
        true
    }

    fn record(s: &mut MailboxState, target: LifecycleTarget, request: LifecycleRequest, outcome: LifecycleOutcome) {
        if let LifecycleOutcome::Failed(code) = outcome { s.status.last_failure = Some(code); }
        s.status.completed += 1;
        let result = LifecycleResult { target, request, outcome, generation: s.status.generation };
        eprintln!("{result}");
        s.results.push_back(result);
    }

    pub fn observe(&self, generation: u64, state: PluginState, failure: Option<i32>) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.closed { return; }
        s.status.generation = generation;
        s.status.state = state;
        if failure.is_some() { s.status.last_failure = failure; }
    }

    pub fn status(&self) -> LifecycleStatus {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut status = s.status.clone();
        status.pending = s.queue.len() + usize::from(s.active.is_some());
        status
    }

    pub fn drain_results(&self) -> Vec<LifecycleResult> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).results.drain(..).collect()
    }

    pub fn close(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.closed { return; }
        s.closed = true;
        s.status.state = PluginState::Closed;
        if let Some(request) = s.active.take() { Self::record(&mut s, self.target, request, LifecycleOutcome::Cancelled); }
        while let Some(request) = s.queue.pop_front() { Self::record(&mut s, self.target, request, LifecycleOutcome::Cancelled); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_results_are_exactly_once_and_status_is_read_only() {
        let m = LifecycleMailbox::new(7);
        for _ in 0..16 { m.submit(Lifecycle::Reload).unwrap(); }
        assert!(m.submit(Lifecycle::Load).is_err());
        let request = m.take().unwrap();
        let status = m.status();
        assert_eq!(status, m.status());
        assert_eq!((status.generation, status.state, status.pending), (7, PluginState::Busy, 16));
        assert!(m.take().is_none());
        assert!(m.complete(request, LifecycleOutcome::Failed(-9), 7, PluginState::Retained));
        assert!(!m.complete(request, LifecycleOutcome::Success, 8, PluginState::Running));
        m.close(); m.close();
        assert_eq!(m.status().last_failure, Some(-9));
        assert_eq!((m.status().accepted, m.status().completed, m.status().pending), (16, 16, 0));
        let results = m.drain_results();
        assert_eq!(results.len(), 16);
        assert_eq!(results.iter().map(|r| r.request.id).collect::<Vec<_>>(), (1..=16).collect::<Vec<_>>());
        assert_eq!(results.iter().filter(|r| r.outcome == LifecycleOutcome::Cancelled).count(), 15);
        assert!(m.drain_results().is_empty());
        assert!(m.submit(Lifecycle::Load).is_err());
    }

    #[test]
    fn lifecycle_result_capacity_is_reserved_before_acceptance() {
        let m = LifecycleMailbox::new(1);
        for _ in 0..64 {
            m.submit(Lifecycle::Load).unwrap();
            let request = m.take().unwrap();
            assert!(m.complete(request, LifecycleOutcome::Ignored, 1, PluginState::Running));
        }
        assert!(m.submit(Lifecycle::Load).is_err());
        assert_eq!(m.drain_results().len(), 64);
        assert_eq!(m.submit(Lifecycle::Unload), Ok(65));
        let request = m.take().unwrap();
        m.close();
        assert!(!m.complete(request, LifecycleOutcome::Success, 0, PluginState::Unloaded));
        assert_eq!(m.drain_results()[0].outcome, LifecycleOutcome::Cancelled);
    }

    #[test]
    fn controls_mailbox_keeps_its_historical_labels_and_state_names() {
        let m = LifecycleMailbox::new(7);
        assert_eq!(m.target(), LifecycleTarget::Controls);
        assert_eq!(m.status().to_string(),
            "controls generation=7 state=Running last_failure=None accepted=0 completed=0 pending=0");
        assert_eq!(m.submit(Lifecycle::Load), Ok(1));
        let request = m.take().unwrap();
        assert!(m.complete(request, LifecycleOutcome::Success, 8, PluginState::Running));
        let result = &m.drain_results()[0];
        assert_eq!(result.target, LifecycleTarget::Controls);
        assert_eq!(result.to_string(), "controls request=1 action=Load result=Success generation=8");
    }

    #[test]
    fn trainer_mailbox_is_dormant_at_generation_zero_and_reports_completion() {
        let m = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
        assert_eq!(m.target(), LifecycleTarget::Trainer);
        assert_eq!(m.status().to_string(),
            "trainer generation=0 state=Unloaded last_failure=None accepted=0 completed=0 pending=0");
        assert_eq!(m.submit(Lifecycle::Load), Ok(1));
        let request = m.take().unwrap();
        assert!(m.complete(request, LifecycleOutcome::Success, 7, PluginState::Completed));
        assert_eq!(m.status().generation, 7);
        assert_eq!(m.status().state, PluginState::Completed);
        assert_eq!(m.drain_results()[0].to_string(),
            "trainer request=1 action=Load result=Success generation=7");
        // A completed generation is a terminal observation, not an unload.
        assert_eq!(m.status().last_failure, None);
        m.close();
        assert_eq!(m.status().state, PluginState::Closed);
        assert_eq!(m.submit(Lifecycle::Load), Err("Trainer unavailable."));
    }

    #[test]
    fn only_the_trainer_mailbox_labels_its_refusal_for_the_trainer() {
        assert_eq!(LifecycleMailbox::new(0).submit(Lifecycle::Load), Ok(1));
        let closed = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 3);
        closed.close();
        assert_eq!(closed.submit(Lifecycle::Load), Err("Trainer unavailable."));
    }

    /// The free-roam monitor parses these two lines with anchored patterns
    /// (`^trainer accepted request=([1-9]\d*) action=Load$` and
    /// `^trainer state=Completed generation=(\d+) status=7$`); the exact text
    /// is part of the contract, so it is asserted literally.
    #[test]
    fn evidence_lines_are_exactly_what_the_monitor_parses() {
        assert_eq!(
            lifecycle_accepted_line(LifecycleTarget::Trainer, 1, Lifecycle::Load),
            "trainer accepted request=1 action=Load"
        );
        assert_eq!(
            lifecycle_terminal_line(PluginState::Completed, 7, 7),
            "trainer state=Completed generation=7 status=7"
        );
        assert_eq!(
            lifecycle_terminal_line(PluginState::Faulted, 7, 1),
            "trainer state=Faulted generation=7 status=1"
        );
        // No leading prefix is added: the monitor anchors these lines at the
        // start, so `rph6 ` would hide them.
        assert!(!lifecycle_terminal_line(PluginState::Completed, 7, 7).starts_with("rph6"));
        assert!(!lifecycle_accepted_line(LifecycleTarget::Trainer, 1, Lifecycle::Load).starts_with("rph6"));        assert_eq!(
            lifecycle_accepted_line(LifecycleTarget::Controls, 1, Lifecycle::Load),
            "controls accepted request=1 action=Load"
        );
    }
}
