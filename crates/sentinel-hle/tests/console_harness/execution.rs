use super::*;

use sentinel_plugin_host::commands::{CommandRegistry, CommandSpec};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

fn ping_host() -> (Arc<HostState>, Arc<AtomicUsize>) {
    let host = HostState::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut spec = CommandSpec::new("sentinel_ping", "Read the offline ping status.");
    spec.output.kind = OutputKind::Text;
    spec.output.fixed_len = Some(4);
    host.commands
        .register_typed(spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(b"pong").unwrap();
            0
        })
        .unwrap();
    (host, calls)
}

#[test]
fn enter_executes_once_and_history_restores_the_unsent_draft() {
    let mut harness = Harness::new();
    let (host, calls) = ping_host();
    harness.select_host(host);
    harness.text("sentinel_ping");
    assert_eq!(harness.down(ENTER, true), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "sentinel_ping");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    harness.up(ENTER);

    assert_eq!(harness.down(ENTER, false), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert!(state().as_ref().unwrap().menu.console_pending);
    assert_eq!(harness.char_unit(0x0d), Delivery::Consumed(0));
    assert_eq!(harness.down(ENTER, true), Delivery::Consumed(0));
    harness.up(ENTER);
    harness.finish_worker();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let history = harness.history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].request, "sentinel_ping");
    assert_eq!(history[0].status, ConsoleExecutionStatus::Success);
    assert_eq!(history[0].dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(history[0].output, "pong");

    for request in ["help sentinel_ping", "describe sentinel_ping", "list"] {
        harness.text(request);
        harness.tap(ENTER);
        harness.finish_worker();
        let history = harness.history();
        let entry = history.last().unwrap();
        assert_eq!(entry.request, request);
        assert_eq!(entry.status, ConsoleExecutionStatus::Success);
        assert!(entry.output.contains("sentinel_ping"));
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "metadata cannot call a command"
    );

    harness.text("é draft");
    harness.tap(0x24);
    harness.tap(0x27);
    assert_eq!(harness.caret(), 2);
    harness.tap(0x26);
    assert_eq!(harness.editor_text(), "list");
    harness.tap(0x26);
    assert_eq!(harness.editor_text(), "describe sentinel_ping");
    harness.tap(0x28);
    assert_eq!(harness.editor_text(), "list");
    harness.tap(0x28);
    assert_eq!(harness.editor_text(), "é draft");
    assert_eq!(harness.caret(), 2);
    assert!(console_text_input_active());
    assert_eq!(state().as_ref().unwrap().menu.page, COMMAND_PAGE);
}

#[test]
fn blank_invalid_and_unselected_owner_requests_never_start_a_worker() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("   ");
    harness.tap(ENTER);
    assert_eq!(harness.editor_text(), "");
    assert!(harness.history().is_empty());
    assert!(state().as_ref().unwrap().menu.console_rx.is_none());

    harness.text(" list");
    harness.tap(ENTER);
    assert_eq!(harness.editor_text(), " list");
    let history = harness.history();
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].dispatch_status,
        Some(DispatchStatus::InvalidInput)
    );
    assert_eq!(history[0].status, ConsoleExecutionStatus::Failure);
    assert!(state().as_ref().unwrap().menu.console_rx.is_none());

    harness.tap(0x24);
    harness.tap(0x2e);
    assert_eq!(harness.editor_text(), "list");
    harness.tap(0x24);
    harness.text("sentinel_");
    harness.tap(ENTER);
    assert_eq!(harness.editor_text(), "");
    let history = harness.history();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].dispatch_status, Some(DispatchStatus::WrongOwner));
    assert_eq!(history[1].status, ConsoleExecutionStatus::StaleOwner);
    assert!(state().as_ref().unwrap().menu.console_rx.is_none());
}

#[test]
fn zero_owner_metadata_and_menu_builtins_never_start_a_worker() {
    let mut harness = Harness::new();
    harness.open_console();
    for request in ["help", "list", "help clear", "describe history", "history"] {
        harness.text(request);
        harness.tap(ENTER);
        let history = harness.history();
        let entry = history.last().unwrap();
        assert_eq!(entry.request, request);
        assert_eq!(entry.status, ConsoleExecutionStatus::Success, "{request}");
        assert!(!entry.output.is_empty());
        assert!(state().as_ref().unwrap().menu.console_rx.is_none());
        assert!(state().as_ref().unwrap().menu.browser.owners().is_empty());
    }
    for request in ["list extra", "describe", "describe a b", "help a b"] {
        harness.text(request);
        harness.tap(ENTER);
        assert_eq!(
            harness.history().last().unwrap().dispatch_status,
            Some(DispatchStatus::InvalidInput)
        );
    }
    harness.text("describe sentinel_ping");
    harness.tap(ENTER);
    assert_eq!(
        harness.history().last().unwrap().dispatch_status,
        Some(DispatchStatus::WrongOwner)
    );
    harness.text("clear");
    harness.tap(ENTER);
    assert!(harness.history().is_empty());
    assert!(!state().as_ref().unwrap().menu.console_pending);
}

#[test]
fn unselected_loaded_owner_list_explains_scope_and_cannot_run_commands() {
    let mut harness = Harness::new();
    let (host, calls) = ping_host();
    set_command_host(Some(host));
    harness.open_console();
    harness.text("list");
    harness.tap(ENTER);
    assert!(
        harness.history()[0]
            .output
            .contains("Select a command owner")
    );
    harness.text("help sentinel_ping");
    harness.tap(ENTER);
    assert_eq!(
        harness.history()[1].dispatch_status,
        Some(DispatchStatus::WrongOwner)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(state().as_ref().unwrap().menu.console_rx.is_none());
}

#[test]
fn closed_and_replaced_owner_requests_cannot_enter_a_ping_handler() {
    let mut harness = Harness::new();
    let (host, calls) = ping_host();
    harness.select_host(host.clone());
    host.commands.close_owner();
    harness.text("sentinel_ping");
    harness.tap(ENTER);
    harness.finish_worker();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(harness.history()[0].status, ConsoleExecutionStatus::Closed);
    assert_eq!(
        harness.history()[0].dispatch_status,
        Some(DispatchStatus::Closed)
    );

    let (replacement, replacement_calls) = ping_host();
    // Inject a stale selection to reach the submit-time owner defense. The public
    // setter clears this selection, which has separate coverage below.
    state().as_mut().unwrap().menu.command_host = Some(replacement.clone());
    harness.text("sentinel_ping");
    assert_eq!(harness.down(ENTER, false), Delivery::Consumed(0));
    harness.up(ENTER);
    harness.finish_worker();
    assert_eq!(replacement_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        harness.history()[1].status,
        ConsoleExecutionStatus::StaleOwner
    );
    assert_eq!(
        harness.history()[1].dispatch_status,
        Some(DispatchStatus::WrongOwner)
    );

    assert!(state().as_ref().unwrap().menu.browser.owner().is_none());
    harness.tap(TAB);
    harness.tap(ENTER);
    harness.tap(TAB);
    harness.text("sentinel_ping");
    state().as_mut().unwrap().menu.command_host = None;
    assert_eq!(harness.down(ENTER, false), Delivery::Consumed(0));
    harness.up(ENTER);
    assert_eq!(harness.history()[2].status, ConsoleExecutionStatus::Closed);
    assert_eq!(replacement_calls.load(Ordering::SeqCst), 0);
}

struct ReleaseWorker(Arc<(Mutex<bool>, Condvar)>);

impl Drop for ReleaseWorker {
    fn drop(&mut self) {
        let (released, ready) = &*self.0;
        *released.lock().unwrap_or_else(|error| error.into_inner()) = true;
        ready.notify_all();
    }
}

#[test]
fn busy_submission_keeps_draft_and_result_is_harvested_after_focus_loss() {
    let mut harness = Harness::new();
    let host = HostState::new();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = gate.clone();
    let release = ReleaseWorker(gate);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let mut spec = CommandSpec::new("sentinel_ping", "Wait for the offline fixture.");
    spec.output.kind = OutputKind::Text;
    spec.output.fixed_len = Some(4);
    host.commands
        .register_typed(spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            started_tx.send(()).unwrap();
            let (released, ready) = &*worker_gate;
            let (released, _) = ready
                .wait_timeout_while(
                    released.lock().unwrap_or_else(|error| error.into_inner()),
                    Duration::from_secs(5),
                    |released| !*released,
                )
                .unwrap();
            assert!(*released, "fixture must release the callback");
            output.write(b"pong").unwrap();
            0
        })
        .unwrap();
    harness.select_host(host);
    harness.text("sentinel_ping");
    harness.tap(ENTER);
    started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    harness.text("list");
    harness.tap(ENTER);
    assert_eq!(harness.editor_text(), "list");
    assert_eq!(
        harness.history()[0].dispatch_status,
        Some(DispatchStatus::Busy)
    );
    assert_eq!(
        state().as_ref().unwrap().menu.console_editor.history_len(),
        2
    );
    assert_eq!(
        state()
            .as_ref()
            .unwrap()
            .menu
            .console_pending_line
            .as_deref(),
        Some("sentinel_ping")
    );

    capture::set_focused(false);
    harness.window.send(wm::WM_KILLFOCUS, 0, 0);
    assert!(!is_open());
    drop(release);
    harness.finish_worker();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(harness.history().len(), 2);
    assert_eq!(harness.history()[1].status, ConsoleExecutionStatus::Success);
    assert_eq!(
        harness.history()[1].dispatch_status,
        Some(DispatchStatus::Ok)
    );
    assert_eq!(harness.history()[1].output, "pong");
    assert_eq!(harness.editor_text(), "list");
    assert!(state().as_ref().unwrap().menu.focus_lost);
}

#[test]
fn loading_owner_requires_a_fresh_enter_after_publication() {
    let mut harness = Harness::new();
    let host = Arc::new(HostState {
        fibers: Default::default(),
        log_lines: Default::default(),
        commands: CommandRegistry::new_loading(),
        invoker: sentinel_plugin_host::NativeInvokeQueue::new(),
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let mut spec = CommandSpec::new("sentinel_ping", "Read the offline ping status.");
    spec.output.kind = OutputKind::Text;
    spec.output.fixed_len = Some(4);
    host.commands
        .register_typed(spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(b"pong").unwrap();
            0
        })
        .unwrap();
    harness.select_host(host.clone());
    harness.text("sentinel_ping");
    harness.tap(ENTER);
    harness.finish_worker();
    assert_eq!(harness.history()[0].status, ConsoleExecutionStatus::Pending);
    assert_eq!(
        harness.history()[0].dispatch_status,
        Some(DispatchStatus::Loading)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        state()
            .as_ref()
            .unwrap()
            .menu
            .console_pending_line
            .is_none()
    );

    host.commands.publish().unwrap();
    harness.tap(0x26);
    assert_eq!(harness.editor_text(), "sentinel_ping");
    harness.tap(ENTER);
    harness.finish_worker();
    assert_eq!(harness.history()[1].status, ConsoleExecutionStatus::Success);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn disconnected_worker_is_reported_once_and_keeps_the_editor_draft() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("draft");
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let mut state = state();
        let menu = &mut state.as_mut().unwrap().menu;
        menu.console_pending = true;
        menu.console_pending_line = Some("sentinel_ping".to_owned());
        menu.console_rx = Some(rx);
    }
    drop(tx);
    harness.poll();
    assert_eq!(harness.editor_text(), "draft");
    let history = harness.history();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].request, "sentinel_ping");
    assert_eq!(history[0].status, ConsoleExecutionStatus::Failure);
    assert_eq!(history[0].dispatch_status, Some(DispatchStatus::BadState));
    assert!(!state().as_ref().unwrap().menu.console_pending);
    assert!(state().as_ref().unwrap().menu.console_rx.is_none());
    harness.poll();
    assert_eq!(harness.history().len(), 1);
}

#[test]
fn enter_repeat_leaves_a_new_draft_untouched_until_key_release() {
    let mut harness = Harness::new();
    let (host, calls) = ping_host();
    harness.select_host(host);
    harness.text("sentinel_ping");
    assert_eq!(harness.down(ENTER, false), Delivery::Consumed(0));
    harness.finish_worker();
    harness.text("list");
    assert_eq!(harness.down(ENTER, true), Delivery::Consumed(0));
    harness.poll();
    assert_eq!(harness.editor_text(), "list");
    assert_eq!(harness.history().len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    harness.up(ENTER);
    harness.poll();
    harness.tap(ENTER);
    harness.finish_worker();
    assert_eq!(harness.history().len(), 2);
    assert_eq!(harness.history()[1].request, "list");
    assert_eq!(harness.history()[1].status, ConsoleExecutionStatus::Success);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn replacing_host_through_public_lifecycle_requires_explicit_owner_selection() {
    let mut harness = Harness::new();
    let (host, old_calls) = ping_host();
    harness.select_host(host);
    let (replacement, new_calls) = ping_host();
    set_command_host(Some(replacement.clone()));
    assert!(state().as_ref().unwrap().menu.browser.owner().is_none());
    harness.text("sentinel_ping");
    harness.tap(ENTER);
    assert_eq!(
        harness.history()[0].status,
        ConsoleExecutionStatus::StaleOwner
    );
    assert_eq!(
        harness.history()[0].dispatch_status,
        Some(DispatchStatus::WrongOwner)
    );
    assert_eq!(old_calls.load(Ordering::SeqCst), 0);
    assert_eq!(new_calls.load(Ordering::SeqCst), 0);
    assert!(!state().as_ref().unwrap().menu.console_pending);

    harness.tap(TAB);
    harness.tap(ENTER);
    harness.tap(TAB);
    harness.text("sentinel_ping");
    harness.tap(ENTER);
    harness.finish_worker();
    assert_eq!(harness.history()[1].output, "pong");
    assert_eq!(old_calls.load(Ordering::SeqCst), 0);
    assert_eq!(new_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn withdrawing_host_clears_selection_before_the_next_enter_message() {
    let mut harness = Harness::new();
    let (host, calls) = ping_host();
    harness.select_host(host);
    harness.text("sentinel_ping");
    set_command_host(None);
    assert!(console_text_input_active());
    assert!(state().as_ref().unwrap().menu.browser.owner().is_none());
    harness.tap(ENTER);
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.history().len(), 1);
    assert_eq!(
        harness.history()[0].status,
        ConsoleExecutionStatus::StaleOwner
    );
    assert_eq!(
        harness.history()[0].dispatch_status,
        Some(DispatchStatus::WrongOwner)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!state().as_ref().unwrap().menu.console_pending);
}
