use super::*;
use sentinel_plugin::facade::LifecycleTarget;
use sentinel_plugin_dotnet_host::{
    LoadError, STATUS_FAULT, STATUS_RETAINED_CLOSED, STATUS_STALE_TOKEN, STEP_STATUS_COMPLETED,
};
use std::collections::VecDeque;
use std::sync::mpsc;

struct Backend {
    loaded: Mutex<VecDeque<Result<u64, LoadError>>>,
    retired: Mutex<VecDeque<i32>>,
    live: Mutex<Vec<u64>>,
    calls: Mutex<Vec<String>>,
    fail_tick: AtomicBool,
    panic_unload: AtomicBool,
    bad_stale: AtomicBool,
    self_request: Option<Arc<LifecycleMailbox>>,
    entered: Option<mpsc::SyncSender<()>>,
    release: Option<Mutex<mpsc::Receiver<()>>>,
}

impl Backend {
    fn new() -> Self {
        Self { loaded: Mutex::new(VecDeque::new()), retired: Mutex::new(VecDeque::new()),
            live: Mutex::new(vec![7]), calls: Mutex::new(Vec::new()), fail_tick: AtomicBool::new(false),
            panic_unload: AtomicBool::new(false), bad_stale: AtomicBool::new(false), self_request: None, entered: None, release: None }
    }
}

impl ControlsBackend for Backend {
    fn load_controls(&self, request: &str) -> Result<u64, LoadError> {
        assert_eq!(request, "private-load-request");
        self.calls.lock().unwrap().push("load".into());
        let result = self.loaded.lock().unwrap().pop_front().expect("unexpected load");
        if let Ok(token) = &result { self.live.lock().unwrap().push(*token); }
        result
    }
    fn unload_controls(&self, token: u64) -> i32 {
        self.calls.lock().unwrap().push(format!("unload:{token}"));
        if self.panic_unload.swap(false, Ordering::SeqCst) { panic!("private path C:\\secret\\example.dll"); }
        let status = self.retired.lock().unwrap().pop_front().unwrap_or(STATUS_UNLOADED);
        if status == STATUS_UNLOADED || status == STATUS_CLEANUP_FAULT { self.live.lock().unwrap().retain(|t| *t != token); }
        status
    }
    fn advance_controls(&self, token: u64, _: TickV1) -> (i32, StepResultV1) {
        self.calls.lock().unwrap().push(format!("advance:{token}"));
        if !self.live.lock().unwrap().contains(&token) {
            let code = if self.bad_stale.swap(false, Ordering::SeqCst) { STATUS_OK } else { STATUS_STALE_TOKEN };
            return (code, StepResultV1::new(code, 0));
        }
        if let Some(entered) = &self.entered { entered.send(()).unwrap(); }
        if let Some(release) = &self.release { release.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap(); }
        if let Some(mailbox) = &self.self_request { mailbox.submit(Lifecycle::Unload).unwrap(); }
        if self.fail_tick.swap(false, Ordering::SeqCst) { panic!("plugin tick exception"); }
        (STATUS_OK, StepResultV1::new(STATUS_OK, 1))
    }
}

fn worker() -> ControlsWorker { ControlsWorker::new(Arc::new(AtomicU64::new(7)), "private-load-request".into()) }
fn tick(worker: &mut ControlsWorker, mailbox: &LifecycleMailbox, backend: &Backend) {
    let result = worker.tick(mailbox, &AtomicBool::new(false), TickV1::new(1, 0.0, 0), Instant::now() + Duration::from_secs(1), backend);
    assert_eq!((result.0, result.1.status), (STATUS_OK, STATUS_OK), "recovery worker must stay reachable");
}

#[test]
fn command_duplicates_have_one_result_each_and_fresh_generations() {
    let mailbox = LifecycleMailbox::new(7);
    let backend = Backend::new();
    backend.loaded.lock().unwrap().extend([Ok(8), Ok(9)]);
    let mut worker = worker();
    for action in [Lifecycle::Load, Lifecycle::Reload, Lifecycle::Unload, Lifecycle::Unload, Lifecycle::Load] {
        mailbox.submit(action).unwrap();
        tick(&mut worker, &mailbox, &backend);
    }
    let results = mailbox.drain_results();
    assert_eq!(results.iter().map(|r| (r.request.id, r.outcome, r.generation)).collect::<Vec<_>>(), vec![
        (1, LifecycleOutcome::Ignored, 7), (2, LifecycleOutcome::Success, 8),
        (3, LifecycleOutcome::Success, 0), (4, LifecycleOutcome::Ignored, 0), (5, LifecycleOutcome::Success, 9)]);
    assert_eq!((mailbox.status().accepted, mailbox.status().completed), (5, 5));
    assert_eq!(backend.calls.lock().unwrap().as_slice(), ["unload:7", "advance:7", "load", "unload:8", "advance:8", "load"]);
    assert!(mailbox.drain_results().is_empty());
    assert!(!mailbox.status().to_string().contains("private"));
}

#[test]
fn command_retained_cleanup_and_cleanup_fault_allow_explicit_recovery() {
    let mailbox = LifecycleMailbox::new(7);
    let backend = Backend::new();
    backend.retired.lock().unwrap().extend([STATUS_RETAINED_CLOSED, STATUS_CLEANUP_FAULT]);
    backend.loaded.lock().unwrap().push_back(Ok(8));
    let mut worker = worker();
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (7, PluginState::Retained));
    tick(&mut worker, &mailbox, &backend);
    assert_eq!(backend.calls.lock().unwrap().as_slice(), ["unload:7"]);
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!(mailbox.status().state, PluginState::Unloaded);
    mailbox.submit(Lifecycle::Load).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (8, PluginState::Running));
    assert_eq!(mailbox.status().last_failure, Some(STATUS_CLEANUP_FAULT));
    assert_eq!(mailbox.drain_results().len(), 3);
}

#[test]
fn command_failed_load_retains_cleanup_and_reused_tokens_never_advance() {
    let mailbox = LifecycleMailbox::new(7);
    let backend = Backend::new();
    backend.loaded.lock().unwrap().extend([Err(LoadError { status: STATUS_FAULT, cleanup_token: Some(8) }), Ok(8), Ok(9)]);
    let mut worker = worker();
    for expected in [8, 8, 9] {
        mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
        assert_eq!(mailbox.status().generation, expected);
        if expected != 9 {
            assert_eq!(mailbox.status().state, PluginState::Retained);
            let before = backend.calls.lock().unwrap().clone();
            tick(&mut worker, &mailbox, &backend);
            assert_eq!(*backend.calls.lock().unwrap(), before);
        }
    }
    assert_eq!(mailbox.status().state, PluginState::Running);
    assert_eq!(mailbox.drain_results().len(), 3);
}

#[test]
fn command_failed_stale_probe_blocks_load_until_retirement_is_verified() {
    let mailbox = LifecycleMailbox::new(7); let backend = Backend::new(); let mut worker = worker();
    backend.bad_stale.store(true, Ordering::SeqCst);
    backend.loaded.lock().unwrap().push_back(Ok(8));
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (7, PluginState::Retained));
    mailbox.submit(Lifecycle::Load).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert!(!backend.calls.lock().unwrap().iter().any(|s| s == "load"));
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (8, PluginState::Running));
}

#[test]
fn command_initial_load_failure_keeps_recovery_and_cleanup_only_tokens() {
    for initial in [0, 8] {
        let mailbox = LifecycleMailbox::new(initial); let backend = Backend::new();
        backend.loaded.lock().unwrap().push_back(Ok(9));
        let mut worker = ControlsWorker::new(Arc::new(AtomicU64::new(initial)), "private-load-request".into());
        worker.initial_failure(&mailbox, STATUS_FAULT);
        tick(&mut worker, &mailbox, &backend);
        assert!(backend.calls.lock().unwrap().is_empty());
        assert_eq!(mailbox.status().last_failure, Some(STATUS_FAULT));
        mailbox.submit(if initial == 0 { Lifecycle::Load } else { Lifecycle::Reload }).unwrap();
        tick(&mut worker, &mailbox, &backend);
        assert_eq!((mailbox.status().generation, mailbox.status().state), (9, PluginState::Running));
        assert_eq!(mailbox.drain_results()[0].outcome, LifecycleOutcome::Success);
    }
}

#[test]
fn command_exceptions_are_contained_without_private_status_or_worker_loss() {
    let mailbox = LifecycleMailbox::new(7);
    let backend = Backend::new();
    backend.panic_unload.store(true, Ordering::SeqCst);
    backend.loaded.lock().unwrap().extend([Ok(8), Ok(9)]);
    let mut worker = worker();
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!(mailbox.status().state, PluginState::Retained);
    assert_eq!(mailbox.status().last_failure, Some(STATUS_FAULT));
    assert!(!mailbox.status().to_string().contains("secret"));
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    backend.fail_tick.store(true, Ordering::SeqCst);
    tick(&mut worker, &mailbox, &backend);
    assert_eq!(mailbox.status().state, PluginState::Faulted);
    mailbox.submit(Lifecycle::Reload).unwrap(); tick(&mut worker, &mailbox, &backend);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (9, PluginState::Running));
    assert_eq!(mailbox.drain_results().len(), 3);
}

#[test]
fn command_self_unload_is_deferred_until_callback_returns() {
    let mailbox = Arc::new(LifecycleMailbox::new(7));
    let mut backend = Backend::new(); backend.self_request = Some(mailbox.clone());
    let mut worker = worker();
    tick(&mut worker, &mailbox, &backend);
    assert_eq!(mailbox.status().pending, 1);
    assert_eq!(backend.calls.lock().unwrap().as_slice(), ["advance:7"]);
    tick(&mut worker, &mailbox, &backend);
    assert_eq!(backend.calls.lock().unwrap().as_slice(), ["advance:7", "unload:7", "advance:7"]);
    assert_eq!(mailbox.drain_results()[0].outcome, LifecycleOutcome::Success);
    assert_eq!(mailbox.status().state, PluginState::Unloaded);
}

#[test]
fn command_busy_worker_keeps_status_nonblocking_and_peer_progressing() {
    let mailbox = Arc::new(LifecycleMailbox::new(7));
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::channel();
    let mut backend = Backend::new(); backend.entered = Some(entered_tx); backend.release = Some(Mutex::new(release_rx));
    let backend = Arc::new(backend);
    let mailbox_worker = mailbox.clone(); let backend_worker = backend.clone();
    let worker_thread = std::thread::spawn(move || {
        let mut worker = worker();
        tick(&mut worker, &mailbox_worker, &backend_worker);
        tick(&mut worker, &mailbox_worker, &backend_worker);
        std::thread::current().id()
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    mailbox.submit(Lifecycle::Unload).unwrap();
    assert_eq!(mailbox.status().pending, 1);
    let peer = std::thread::spawn(|| {
        let state = Mutex::new(ManagedTickState::default()); let closing = AtomicBool::new(false);
        let mut count = 0;
        for frame in 1..=3 {
            let event = Event { phase: EventPhase::PostPresentNotification, source: EventSource::Production,
                host_present_returned: true, frame, owner_id: 99, sequence: frame,
                handle: RegistrationHandle(1), occurrence_thread: std::thread::current().id(),
                dispatch_thread: std::thread::current().id() };
            assert_eq!(dispatch_managed_tick(&state, &closing, 99, &event, Instant::now(), |_| {
                count += 1; (STATUS_OK, StepResultV1::new(STATUS_OK, count))
            }), Status::Ok);
        }
        count
    });
    assert_eq!(peer.join().unwrap(), 3);
    assert_eq!(backend.calls.lock().unwrap().as_slice(), ["advance:7"], "unload cannot overlap callback");
    release_tx.send(()).unwrap();
    assert_ne!(worker_thread.join().unwrap(), std::thread::current().id());
    assert_eq!(mailbox.drain_results()[0].outcome, LifecycleOutcome::Success);
    assert_eq!(backend.calls.lock().unwrap().as_slice(), ["advance:7", "unload:7", "advance:7"]);
}

#[test]
fn command_shutdown_cancels_requests_without_loading_replacement() {
    let mailbox = LifecycleMailbox::new(7); let backend = Backend::new(); let mut worker = worker();
    mailbox.submit(Lifecycle::Reload).unwrap(); mailbox.submit(Lifecycle::Unload).unwrap();
    worker.tick(&mailbox, &AtomicBool::new(true), TickV1::new(1, 0.0, 0), Instant::now(), &backend);
    assert!(backend.calls.lock().unwrap().is_empty());
    assert_eq!(mailbox.status().completed, 2);
    assert!(mailbox.drain_results().iter().all(|r| r.outcome == LifecycleOutcome::Cancelled));
}

#[test]
fn command_real_clr_controls_reload_and_peer_progress() {
    const TEST: &str = "managed::managed_commands::tests::command_real_clr_controls_reload_and_peer_progress";
    const PASS: &str = "PASS command_clr generations=3 results=4 peer_ticks=5 unloaded=2 live=false";
    let Some(directory) = clr_fixture::isolated(TEST, "command-clr-test.exe", PASS, |_| {}) else { return };
    let clr = clr_fixture::Host::start(directory, None);
    let backend = &clr.backend;
    let controls_request = clr.request("Sentinel.Managed.Controls.dll", CONTROLS_ENTRY);
    let initial = backend.load(&controls_request).unwrap();
    let peer = backend.load(&clr.request("Sentinel.Managed.ReloadPeer.dll", RELOAD_PEER)).unwrap();
    let slot = Arc::new(AtomicU64::new(initial));
    let mailbox = LifecycleMailbox::new(initial);
    let mut worker = ControlsWorker::new(slot.clone(), controls_request);
    let stopping = AtomicBool::new(false);
    sentinel_plugin::facade::observe_window(1, true);
    sentinel_plugin::facade::advance_frame();
    let result = worker.run(&mailbox, &stopping, TickV1::new(1, 0.016, 0), Instant::now(), backend);
    assert_eq!((result.0, result.1.status), (STATUS_OK, STATUS_OK));
    assert_eq!(backend.advance(peer, TickV1::new(1, 0.016, 0)).0, STATUS_OK);
    for (index, action) in [Lifecycle::Reload, Lifecycle::Unload, Lifecycle::Load, Lifecycle::Unload].into_iter().enumerate() {
        mailbox.submit(action).unwrap();
        let tick = TickV1::new(index as u64 + 2, 0.016, 0);
        let result = worker.run(&mailbox, &stopping, tick, Instant::now(), backend);
        assert_eq!((result.0, result.1.status), (STATUS_OK, STATUS_OK));
        assert_eq!(backend.advance(peer, tick).0, STATUS_OK);
    }
    let results = mailbox.drain_results();
    assert_eq!(results.len(), 4);
    assert!(results.iter().all(|r| r.outcome == LifecycleOutcome::Success));
    assert_eq!(worker.seen.len(), 3);
    assert_eq!(slot.load(Ordering::SeqCst), 0);
    assert_eq!(backend.advance(initial, TickV1::new(9, 0.0, 0)).0, STATUS_STALE_TOKEN);
    assert_eq!(backend.unload(peer, UNLOAD_TIMEOUT_MS), STATUS_UNLOADED);
    let logs = clr.state.log_lines.lock().unwrap();
    assert!(logs.iter().any(|s| s.contains("reload-peer unload delivered=5")));
    assert_eq!(logs.iter().filter(|s| s.contains("controls registered")).count(), 3);
    assert_eq!(logs.iter().filter(|s| s.contains("controls unloaded")).count(), 3);
    println!("{PASS}");
}

// ---------------------------------------------------------------------------
// Trainer profile: dormant generation zero, bounded loads only, terminal steps.
// ---------------------------------------------------------------------------

const TRAINER_REQUEST: &str = "trainer-load-request";

struct TrainerFake {
    loaded: Mutex<VecDeque<Result<u64, LoadError>>>,
    calls: Mutex<Vec<String>>,
    live: Mutex<Vec<u64>>,
    steps: Mutex<VecDeque<i32>>,
}

impl TrainerFake {
    fn new() -> Self {
        Self {
            loaded: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            live: Mutex::new(Vec::new()),
            steps: Mutex::new(VecDeque::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl TrainerBackend for TrainerFake {
    fn load_trainer(&self, request: &str) -> Result<u64, LoadError> {
        assert_eq!(request, TRAINER_REQUEST);
        self.calls.lock().unwrap().push("load".into());
        let result = self
            .loaded
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected trainer load");
        if let Ok(token) = &result {
            self.live.lock().unwrap().push(*token);
        }
        result
    }

    fn advance_trainer(&self, token: u64, _: TickV1) -> (i32, StepResultV1) {
        self.calls.lock().unwrap().push(format!("advance:{token}"));
        if !self.live.lock().unwrap().contains(&token) {
            return (STATUS_STALE_TOKEN, StepResultV1::new(STATUS_STALE_TOKEN, 0));
        }
        let status = self.steps.lock().unwrap().pop_front().unwrap_or(STATUS_OK);
        (STATUS_OK, StepResultV1::new(status, 1))
    }
}

fn trainer_worker(slot: &Arc<AtomicU64>) -> TrainerWorker {
    TrainerWorker::new(slot.clone(), TRAINER_REQUEST.into())
}

fn trainer_tick(worker: &mut TrainerWorker, mailbox: &LifecycleMailbox, backend: &TrainerFake) {
    let result = worker.tick(
        mailbox,
        &AtomicBool::new(false),
        TickV1::new(1, 0.0, 0),
        Instant::now() + Duration::from_secs(1),
        backend,
    );
    assert_eq!((result.0, result.1.status), (STATUS_OK, STATUS_OK), "worker must stay callable");
}

#[test]
fn trainer_generation_zero_has_no_load_or_tick_until_a_command() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().push_back(Ok(7));
    let mut worker = trainer_worker(&slot);
    for _ in 0..3 {
        trainer_tick(&mut worker, &mailbox, &backend);
    }
    assert!(backend.calls().is_empty());
    assert_eq!(slot.load(Ordering::SeqCst), 0);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (0, PluginState::Unloaded));
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    assert_eq!(backend.calls(), ["load"]);
    assert_eq!(slot.load(Ordering::SeqCst), 7);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (7, PluginState::Running));
    assert!(!mailbox.status().to_string().contains(TRAINER_REQUEST));
}

#[test]
fn trainer_duplicate_load_cannot_duplicate_the_instance() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().extend([Ok(7), Ok(8)]);
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    assert_eq!(backend.calls(), ["load"]);
    assert_eq!(slot.load(Ordering::SeqCst), 7);
    let results = mailbox.drain_results();
    assert_eq!(results[0].outcome, LifecycleOutcome::Success);
    assert_eq!(results[1].outcome, LifecycleOutcome::Ignored);
    assert_eq!((results[0].request.id, results[1].request.id), (1, 2));
}

#[test]
fn trainer_completed_step_stops_advances_without_a_fault() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().push_back(Ok(7));
    backend.steps.lock().unwrap().extend([STATUS_OK, STEP_STATUS_COMPLETED]);
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    for _ in 0..4 {
        trainer_tick(&mut worker, &mailbox, &backend);
    }
    assert_eq!(backend.calls(), ["load", "advance:7", "advance:7"]);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (7, PluginState::Completed));
    assert_eq!(mailbox.status().last_failure, None);
    assert!(
        mailbox.status().to_string().starts_with("trainer generation=7 state=Completed "),
        "{}",
        mailbox.status()
    );
}

#[test]
fn trainer_faulted_step_reports_its_status_and_stops_advances() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().push_back(Ok(7));
    backend.steps.lock().unwrap().push_back(STATUS_FAULT);
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    for _ in 0..3 {
        trainer_tick(&mut worker, &mailbox, &backend);
    }
    assert_eq!(backend.calls(), ["load", "advance:7"]);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (7, PluginState::Faulted));
    assert_eq!(mailbox.status().last_failure, Some(STATUS_FAULT));
    assert_ne!(mailbox.status().state, PluginState::Completed);
}

#[test]
fn trainer_failed_load_retains_cleanup_and_blocks_a_retry() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend
        .loaded
        .lock()
        .unwrap()
        .push_back(Err(LoadError { status: STATUS_RETAINED_CLOSED, cleanup_token: Some(8) }));
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    assert_eq!(slot.load(Ordering::SeqCst), 8, "the cleanup token stays owned for shutdown");
    assert_eq!((mailbox.status().generation, mailbox.status().state), (8, PluginState::Retained));
    assert_eq!(mailbox.status().last_failure, Some(STATUS_RETAINED_CLOSED));
    // A retained attempt cannot be replaced, and the worker never unloads it.
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    assert_eq!(backend.calls(), ["load"]);
    assert_eq!(slot.load(Ordering::SeqCst), 8);
    assert_eq!(mailbox.drain_results()[1].outcome, LifecycleOutcome::Ignored);
}

#[test]
fn trainer_retry_after_a_load_failure_without_a_token_is_explicit() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().extend([
        Err(LoadError { status: STATUS_FAULT, cleanup_token: None }),
        Ok(9),
    ]);
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    assert_eq!(slot.load(Ordering::SeqCst), 0);
    assert_eq!((mailbox.status().generation, mailbox.status().state), (0, PluginState::Unloaded));
    let results = mailbox.drain_results();
    assert_eq!(results[0].outcome, LifecycleOutcome::Failed(STATUS_FAULT));
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    assert_eq!(slot.load(Ordering::SeqCst), 9);
    assert_eq!(mailbox.status().state, PluginState::Running);
    assert_eq!(mailbox.drain_results()[0].outcome, LifecycleOutcome::Success);
}

#[test]
fn trainer_unload_and_reload_requests_are_refused_without_cleanup() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().push_back(Ok(7));
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    for action in [Lifecycle::Unload, Lifecycle::Reload] {
        mailbox.submit(action).unwrap();
        trainer_tick(&mut worker, &mailbox, &backend);
    }
    assert_eq!(backend.calls(), ["load"]);
    assert_eq!(slot.load(Ordering::SeqCst), 7);
    let outcomes: Vec<_> = mailbox.drain_results().into_iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [
        LifecycleOutcome::Success,
        LifecycleOutcome::Ignored,
        LifecycleOutcome::Ignored,
    ]);
}

#[test]
fn trainer_shutdown_cancels_pending_requests_without_loading() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().push_back(Ok(7));
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    mailbox.submit(Lifecycle::Unload).unwrap();
    let result = worker.tick(
        &mailbox,
        &AtomicBool::new(true),
        TickV1::new(1, 0.0, 0),
        Instant::now(),
        &backend,
    );
    assert_eq!((result.0, result.1.status), (STATUS_OK, STATUS_OK));
    assert!(backend.calls().is_empty());
    assert_eq!(slot.load(Ordering::SeqCst), 0);
    let results = mailbox.drain_results();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.outcome == LifecycleOutcome::Cancelled));
    assert_eq!(mailbox.status().state, PluginState::Closed);
}

#[test]
fn trainer_outcomes_name_the_target_request_and_generation() {
    let mailbox = LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0);
    let slot = Arc::new(AtomicU64::new(0));
    let backend = TrainerFake::new();
    backend.loaded.lock().unwrap().push_back(Ok(7));
    backend.steps.lock().unwrap().push_back(STEP_STATUS_COMPLETED);
    let mut worker = trainer_worker(&slot);
    mailbox.submit(Lifecycle::Load).unwrap();
    trainer_tick(&mut worker, &mailbox, &backend);
    trainer_tick(&mut worker, &mailbox, &backend);
    let results = mailbox.drain_results();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].target, LifecycleTarget::Trainer);
    assert_eq!(results[0].generation, 7);
    assert_eq!(
        results[0].to_string(),
        "trainer request=1 action=Load result=Success generation=7"
    );
}

fn trainer_gates(
    ped_only: bool,
    world_spawn: bool,
    facade: bool,
    world: bool,
    spawn: bool,
) -> super::super::TrainerGates {
    super::super::TrainerGates {
        ped_only,
        world_spawn,
        facade_services: facade,
        world_service: world,
        spawn_service: spawn,
    }
}

#[test]
fn trainer_profile_requires_one_ped_only_trainer_and_every_gate() {
    let trainer = "Sentinel.Managed.TrainerDemo.TrainerDemoPlugin";
    let controls = "Sentinel.Managed.Controls.Controls";
    assert_eq!(
        super::super::trainer_candidate(&[trainer], trainer_gates(true, true, true, true, true)),
        Ok(trainer)
    );
    // Discovery: exactly one staged TrainerDemo and nothing else.
    assert!(super::super::trainer_candidate(&[], trainer_gates(true, true, true, true, true)).is_err());
    assert!(super::super::trainer_candidate(&[controls], trainer_gates(true, true, true, true, true)).is_err());
    assert!(super::super::trainer_candidate(&[trainer, trainer], trainer_gates(true, true, true, true, true)).is_err());
    assert!(super::super::trainer_candidate(&[trainer, controls], trainer_gates(true, true, true, true, true)).is_err());
    // The real profile gates: ped-only trainer mode, world spawn, facade,
    // world and spawn services.
    assert!(super::super::trainer_candidate(&[trainer], trainer_gates(false, true, true, true, true)).is_err());
    assert!(super::super::trainer_candidate(&[trainer], trainer_gates(true, false, true, true, true)).is_err());
    assert!(super::super::trainer_candidate(&[trainer], trainer_gates(true, true, false, true, true)).is_err());
    assert!(super::super::trainer_candidate(&[trainer], trainer_gates(true, true, true, false, true)).is_err());
    assert!(super::super::trainer_candidate(&[trainer], trainer_gates(true, true, true, true, false)).is_err());
    // The opt-in is exact.
    assert!(super::super::trainer_console_enabled_from(Some("1")));
    for value in [None, Some(""), Some("0"), Some("true"), Some(" 1")] {
        assert!(!super::super::trainer_console_enabled_from(value), "{value:?}");
    }
}

#[test]
fn dormant_trainer_sentinel_never_discards_a_loaded_generation() {
    let slot = Arc::new(AtomicU64::new(0));
    let mut generation = super::super::ManagedGeneration {
        token: Some(0),
        worker_token: Some(slot.clone()),
        assembly_path: PathBuf::from("Sentinel.Managed.TrainerDemo.dll"),
        owner: Owner::new(),
        present_handle: None,
        closing: Arc::new(AtomicBool::new(false)),
        tickable: true,
        tick_worker: None,
        tick_core: None,
    };
    // Dormant trainer: the zero sentinel with a zero slot owns nothing.
    assert_eq!(super::super::managed_token(&generation), None);
    // A load moves the real token into the slot and leaves the sentinel alone.
    slot.store(7, Ordering::SeqCst);
    assert_eq!(generation.token, Some(0));
    assert_eq!(super::super::managed_token(&generation), Some(7));
    // The Controls shape is unchanged: a stored token is still owned.
    generation.worker_token = None;
    generation.token = Some(9);
    assert_eq!(super::super::managed_token(&generation), Some(9));
    // A released token owns nothing.
    generation.token = Some(0);
    assert_eq!(super::super::managed_token(&generation), None);
}

// ---------------------------------------------------------------------------
// Host drop: a retained worker that can still publish a token keeps ownership.
// ---------------------------------------------------------------------------

/// The in-flight trainer load the review race needs: the worker is already
/// inside managed code when admission is sealed, and the real token reaches its
/// slot only after shutdown's bounded stop has given up.
struct LateTrainerLoad {
    entered: mpsc::SyncSender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    slot: Arc<AtomicU64>,
    token: u64,
}

impl LateTrainerLoad {
    fn load(&self) -> (i32, StepResultV1) {
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
        self.slot.store(self.token, Ordering::SeqCst);
        (STATUS_OK, StepResultV1::new(STATUS_OK, 0))
    }
}

fn trainer_generation(
    slot: &Arc<AtomicU64>,
    closing: &Arc<AtomicBool>,
    worker: super::super::ManagedTickWorker,
) -> super::super::ManagedGeneration {
    super::super::ManagedGeneration {
        token: Some(0),
        worker_token: Some(slot.clone()),
        assembly_path: PathBuf::from("Sentinel.Managed.TrainerDemo.dll"),
        owner: Owner::new(),
        present_handle: None,
        closing: Arc::clone(closing),
        tickable: true,
        tick_worker: Some(worker),
        tick_core: None,
    }
}

fn post_present(owner_id: u64) -> Event {
    Event {
        phase: EventPhase::PostPresentNotification,
        source: EventSource::Production,
        host_present_returned: true,
        frame: 1,
        owner_id,
        sequence: 1,
        handle: RegistrationHandle(1),
        occurrence_thread: std::thread::current().id(),
        dispatch_thread: std::thread::current().id(),
    }
}

/// Bounded wait on the worker's own completion flag: the shutdown decision is
/// observed through the signal the worker sets, never through a fixed delay.
fn wait_worker_done(generations: &[super::super::ManagedGeneration]) {
    let worker = generations[0].tick_worker.as_ref().expect("tick worker present");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker.done.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the sealed tick worker did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn drop_retains_a_sealed_worker_that_can_still_publish_a_token() {
    let slot = Arc::new(AtomicU64::new(0));
    let closing = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::channel();
    let late = LateTrainerLoad {
        entered: entered_tx,
        release: Mutex::new(release_rx),
        slot: Arc::clone(&slot),
        token: 7,
    };
    let worker = super::super::ManagedTickWorker::spawn(
        Arc::new(Mutex::new(ManagedTickState::default())),
        Arc::clone(&closing),
        17,
        move |_, _| late.load(),
    )
    .unwrap();
    let sender = worker.sender_clone();
    let admission_closed = Arc::clone(&worker.admission_closed);
    let mut generations = vec![trainer_generation(&slot, &closing, worker)];
    assert_eq!(
        super::super::enqueue_managed_tick(
            &sender,
            &admission_closed,
            &closing,
            17,
            &post_present(17),
            Instant::now(),
        ),
        Status::Ok
    );
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    // The race: shutdown timed out inside the load, so the sentinel is zero and
    // the slot the token check reads is still zero too.
    super::super::seal_admission(&generations);
    assert!(
        super::super::managed_token(&generations[0]).is_none(),
        "the in-flight load has not published its token yet"
    );
    assert!(
        super::super::retained_managed_ownership(&mut generations),
        "a possibly running worker must keep its records"
    );

    // The late load publishes the real generation only now.
    release_tx.send(()).unwrap();
    wait_worker_done(&generations);
    assert_eq!(slot.load(Ordering::SeqCst), 7);
    assert!(
        super::super::retained_managed_ownership(&mut generations),
        "the late token is still owned after the worker stops"
    );
    assert_eq!(super::super::managed_token(&generations[0]), Some(7));
}

#[test]
fn drop_releases_a_dormant_trainer_once_its_worker_is_stopped() {
    let slot = Arc::new(AtomicU64::new(0));
    let closing = Arc::new(AtomicBool::new(false));
    let worker = super::super::ManagedTickWorker::spawn(
        Arc::new(Mutex::new(ManagedTickState::default())),
        Arc::clone(&closing),
        17,
        |_, _| (STATUS_OK, StepResultV1::new(STATUS_OK, 0)),
    )
    .unwrap();
    let mut generations = vec![trainer_generation(&slot, &closing, worker)];

    // A never-loaded trainer publishes nothing, so the bounded stop of the
    // ordinary shutdown path observes it stopped with a zero slot.
    super::super::seal_admission(&generations);
    wait_worker_done(&generations);
    assert_eq!(super::super::managed_token(&generations[0]), None);
    assert!(
        !super::super::retained_managed_ownership(&mut generations),
        "a dormant trainer owns no managed cleanup"
    );
    assert_eq!(generations[0].token, Some(0));
    assert!(
        generations[0].tick_worker.as_ref().unwrap().join.is_none(),
        "the stopped worker is joined before the slot is read"
    );
}
