//! Plain F4 in the trainer console profile, and the fixed evidence lines it
//! announces.
//!
//! The facade's gate is a process-wide `LazyLock`, so the bound scenarios run
//! in a child of this test binary with `SENTINEL_FACADE_SERVICES=1` set there
//! alone; in the ordinary process they return at once and the child test below
//! is what exercises them.

use super::*;

/// libtest's path for this module.
const PREFIX: &str = "settings::menu::console_message_harness::trainer_console::";

const BOUND: [&str; 7] = [
    "plain_f4_opens_and_escape_closes_the_trainer_console_once_per_transition",
    "alt_f4_escape_and_a_bare_repeat_keep_their_existing_routes_while_bound",
    "control_and_shift_f4_are_not_the_plain_shortcut",
    "the_typed_line_queues_one_load_without_a_selected_owner",
    "a_full_trainer_queue_refuses_the_typed_line_without_a_load",
    "the_menu_marker_and_the_focus_loss_marker_only_appear_in_a_bound_run",
    "focus_loss_marks_the_loss_then_the_console_it_closed_and_f4_needs_focus",
];

/// Whether this process may bind the trainer profile.
fn facade_enabled() -> bool {
    std::env::var("SENTINEL_FACADE_SERVICES").as_deref() == Ok("1")
}

/// The bound harness, or `None` in the ordinary test process.
fn bound_harness() -> Option<Harness> {
    facade_enabled().then(Harness::with_trainer)
}

#[test]
fn the_bound_scenarios_run_in_an_isolated_child_process() {
    if facade_enabled() {
        return;
    }
    let exe = std::env::current_exe().expect("the test binary's path");
    for name in BOUND {
        let output = std::process::Command::new(&exe)
            .arg(format!("{PREFIX}{name}"))
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .env("SENTINEL_FACADE_SERVICES", "1")
            .output()
            .expect("the child test process starts");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{name} must pass in its own process:\n{stdout}\n{stderr}"
        );
    }
}

#[test]
fn plain_f4_opens_and_escape_closes_the_trainer_console_once_per_transition() {
    let Some(mut harness) = bound_harness() else {
        return;
    };
    assert!(harness.poll().keys.is_empty());
    assert!(harness.markers().is_empty(), "nothing at startup");

    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(state().as_ref().unwrap().menu.page, COMMAND_PAGE);
    assert_eq!(harness.markers(), ["rph6 console opened"]);

    // A held F4 repeats, and a repeat is not a second press.
    assert_eq!(harness.down(F4, true), Delivery::Consumed(0));
    harness.poll();
    assert!(console_text_input_active());
    assert!(harness.markers().is_empty(), "a repeat announces nothing");

    assert_eq!(harness.up(F4), Delivery::Consumed(0));
    harness.poll();
    assert!(console_text_input_active(), "the release leaves it open");
    assert!(harness.markers().is_empty());

    // Escape keeps its existing route out of the console.
    assert_eq!(harness.down(ESCAPE, false), Delivery::Consumed(0));
    assert_eq!(harness.up(ESCAPE), Delivery::Consumed(0));
    assert!(!is_open());
    assert!(!console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console closed"]);

    // A fresh press after the release opens it once more.
    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console opened"]);
}

#[test]
fn alt_f4_escape_and_a_bare_repeat_keep_their_existing_routes_while_bound() {
    let Some(mut harness) = bound_harness() else {
        return;
    };

    // Alt+F4 is the system's own: the title's procedure still sees it.
    assert_eq!(
        harness
            .window
            .send(wm::WM_SYSKEYDOWN, usize::from(F4), 1 << 29),
        Delivery::Forwarded
    );
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYUP, usize::from(F4), 1 << 29),
        Delivery::Forwarded
    );
    assert!(!is_open());
    assert!(!console_text_input_active());
    assert!(harness.markers().is_empty());

    // Escape with the console closed belongs to the title.
    assert_eq!(harness.down(ESCAPE, false), Delivery::Forwarded);
    assert_eq!(harness.up(ESCAPE), Delivery::Forwarded);
    assert!(harness.markers().is_empty());

    // A key-down carrying only the repeat bit is no fresh press.
    assert_eq!(harness.down(F4, true), Delivery::Forwarded);
    assert!(!is_open());
    assert!(harness.markers().is_empty());
    assert_eq!(harness.up(F4), Delivery::Forwarded);
    assert!(harness.markers().is_empty());
}

#[test]
fn control_and_shift_f4_are_not_the_plain_shortcut() {
    let Some(mut harness) = bound_harness() else {
        return;
    };
    harness.set_control_down(true);
    assert_eq!(harness.down(F4, false), Delivery::Forwarded);
    assert_eq!(harness.up(F4), Delivery::Forwarded);
    harness.set_control_down(false);
    harness.set_shift_down(true);
    assert_eq!(harness.down(F4, false), Delivery::Forwarded);
    assert_eq!(harness.up(F4), Delivery::Forwarded);
    harness.set_shift_down(false);
    assert!(!is_open());
    assert!(harness.markers().is_empty());

    // The same harness and press without a modifier opens the console, so the
    // two negatives above are the modifier's doing.
    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console opened"]);
}

#[test]
fn the_typed_line_queues_one_load_without_a_selected_owner() {
    let Some(mut harness) = bound_harness() else {
        return;
    };
    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console opened"]);
    assert!(state().as_ref().unwrap().menu.browser.owner().is_none());

    for request in [
        "rphload controls",
        "rphload trainer extra",
        "rphstatus trainer",
        "load trainer",
    ] {
        harness.text(request);
        harness.tap(ENTER);
        assert!(
            harness.markers().is_empty(),
            "{request} is not the trainer line"
        );
        assert!(
            harness.trainer_mailbox().take().is_none(),
            "{request} queues nothing"
        );
    }

    harness.text("rphload trainer");
    assert_eq!(harness.down(ENTER, false), Delivery::Consumed(0));
    assert_eq!(harness.up(ENTER), Delivery::Consumed(0));
    assert_eq!(
        harness.markers(),
        ["rph6 console submit command=rphload target=trainer"]
    );
    let request = harness
        .trainer_mailbox()
        .take()
        .expect("the typed line queued a load");
    assert_eq!(request.action, sentinel_plugin_host::facade::Lifecycle::Load);
    assert_ne!(request.id, 0);
    assert!(
        harness.trainer_mailbox().take().is_none(),
        "one line is one request"
    );
}

#[test]
fn a_full_trainer_queue_refuses_the_typed_line_without_a_load() {
    let Some(mut harness) = bound_harness() else {
        return;
    };
    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console opened"]);

    // Fill the bounded queue through the profile's own mailbox.
    for _ in 0..16 {
        harness
            .trainer_mailbox()
            .submit(sentinel_plugin_host::facade::Lifecycle::Load)
            .expect("the bounded queue accepts sixteen requests");
    }
    let accepted = harness.trainer_mailbox().status().accepted;

    harness.text("rphload trainer");
    assert_eq!(harness.down(ENTER, false), Delivery::Consumed(0));
    assert_eq!(harness.up(ENTER), Delivery::Consumed(0));
    assert_eq!(
        harness.markers(),
        [
            "rph6 console submit command=rphload target=trainer",
            "rph6 console refused command=rphload target=trainer",
        ],
        "an attempt that is not accepted is announced as refused"
    );

    let status = harness.trainer_mailbox().status();
    assert_eq!(status.accepted, accepted, "a refusal is no acceptance");
    assert_eq!(status.pending, 16, "the refused line adds no request");
    let history = harness.history();
    let entry = history.last().expect("the refusal is left in history");
    assert_eq!(entry.request, "rphload trainer");
    assert_eq!(entry.status, ConsoleExecutionStatus::Failure);
    assert!(
        state().as_ref().unwrap().menu.browser.owner().is_none(),
        "no ordinary command owner is involved"
    );
    assert!(
        !state().as_ref().unwrap().menu.console_pending,
        "the refused line dispatches no command worker"
    );
}

#[test]
fn the_menu_marker_and_the_focus_loss_marker_only_appear_in_a_bound_run() {
    let Some(mut harness) = bound_harness() else {
        return;
    };
    harness.tap(F10);
    assert!(is_open());
    assert_eq!(harness.markers(), ["rph6 menu opened"]);
    harness.tap(F10);
    assert!(!is_open());
    assert!(
        harness.markers().is_empty(),
        "closing the ordinary menu is not evidence"
    );

    capture::set_focused(false);
    assert_eq!(
        harness.window.send(wm::WM_KILLFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert_eq!(harness.markers(), ["rph6 focus lost"]);
    assert_eq!(
        harness.window.send(wm::WM_KILLFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(harness.markers().is_empty(), "one loss is one marker");
    capture::set_focused(true);
    assert_eq!(
        harness.window.send(wm::WM_SETFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(harness.markers().is_empty());
}

#[test]
fn focus_loss_marks_the_loss_then_the_console_it_closed_and_f4_needs_focus() {
    let Some(mut harness) = bound_harness() else {
        return;
    };
    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console opened"]);

    capture::set_focused(false);
    assert_eq!(
        harness.window.send(wm::WM_KILLFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(!is_open());
    assert!(!console_text_input_active());
    assert_eq!(
        harness.markers(),
        ["rph6 focus lost", "rph6 console closed"],
        "the loss is announced before the console it closed"
    );
    assert!(state().as_ref().unwrap().menu.focus_lost);

    // The held F4 released now is swallowed; while the window is unfocused a
    // fresh press opens nothing, exactly as the console's own focus rule.
    assert_eq!(harness.up(F4), Delivery::Consumed(0));
    harness.poll();
    assert_eq!(harness.down(F4, false), Delivery::Forwarded);
    assert!(!is_open());
    assert!(harness.markers().is_empty());
    assert_eq!(harness.up(F4), Delivery::Forwarded);

    // Focus returns; the next fresh press takes the console again.
    capture::set_focused(true);
    assert_eq!(
        harness.window.send(wm::WM_SETFOCUS, 0, 0),
        Delivery::Forwarded
    );
    harness.poll();
    assert_eq!(harness.down(F4, false), Delivery::Consumed(0));
    assert!(console_text_input_active());
    assert_eq!(harness.markers(), ["rph6 console opened"]);
    assert!(!capture::snapshot().simple_captured);
    assert!(!capture::snapshot().native_captured);
}

#[test]
fn plain_f4_stays_the_title_key_without_the_trainer_profile() {
    if facade_enabled() {
        return;
    }
    let mut harness = Harness::new();
    assert_eq!(harness.down(F4, false), Delivery::Forwarded);
    assert!(!is_open());
    assert!(!console_text_input_active());
    assert_eq!(harness.poll().keys, vec![F4]);
    assert_eq!(harness.up(F4), Delivery::Forwarded);
    harness.poll();

    // F10 keeps the ordinary menu, which an unbound run does not announce.
    harness.tap(F10);
    assert!(is_open());
    assert!(
        harness.markers().is_empty(),
        "an unbound run announces no trainer evidence"
    );
}
