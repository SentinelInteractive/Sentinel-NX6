use super::*;
use sentinel_plugin_host::commands::console_io;

#[test]
fn queued_output_is_retained_closed_and_open_requests_use_capture_lifecycle() {
    let mut harness = Harness::new();
    console_io::drain();
    console_io::print("managed output while closed");
    harness.poll();
    assert!(!is_open());
    assert_eq!(
        harness.history().last().unwrap().output,
        "managed output while closed"
    );
    assert!(console_io::request_open(true));
    harness.poll();
    assert!(console_text_input_active());
    assert!(console_io::is_open());
    console_io::print("managed output while open");
    harness.poll();
    assert_eq!(
        harness.history().last().unwrap().output,
        "managed output while open"
    );
    assert!(console_io::request_open(false));
    harness.poll();
    assert!(!console_io::is_open());
    assert!(!is_open());
    assert_eq!(harness.history().len(), 2);
}

#[test]
fn queued_open_discards_settings_edit_before_switching_pages() {
    let mut harness = Harness::new();
    console_io::drain();
    harness.tap(F10);
    {
        let mut guard = state();
        let menu = &mut guard.as_mut().unwrap().menu;
        menu.edit = Some(usize::MAX);
        menu.note = Some("old setting".to_owned());
        menu.repeat = Some((LEFT, Instant::now()));
    }
    console_io::request_open(true);
    harness.poll();
    assert!(console_text_input_active());
    let guard = state();
    let menu = &guard.as_ref().unwrap().menu;
    assert!(menu.edit.is_none());
    assert!(menu.note.is_none());
    assert!(menu.repeat.is_none());
}

#[test]
fn queued_open_ignores_the_same_poll_f10_edge() {
    let mut harness = Harness::new();
    console_io::drain();
    console_io::request_open(true);
    harness.down(F10, false);
    harness.poll();
    assert!(console_text_input_active());
    harness.up(F10);
    harness.poll();
    harness.tap(F10);
    assert!(!is_open());
}

#[test]
fn clear_history_and_help_work_without_a_command_owner() {
    let mut harness = Harness::new();
    console_io::drain();
    harness.open_console();
    harness.text("help");
    harness.tap(ENTER);
    assert!(harness.history().last().unwrap().output.contains("clear"));
    assert!(!state().as_ref().unwrap().menu.console_pending);
    harness.text("history");
    harness.tap(ENTER);
    assert!(harness.history().last().unwrap().output.contains("help"));
    harness.text("clear");
    harness.tap(ENTER);
    assert!(harness.history().is_empty());
    assert_eq!(state().as_ref().unwrap().menu.console_history_bytes, 0);
    harness.text("clear please");
    harness.tap(ENTER);
    assert!(
        harness
            .history()
            .last()
            .unwrap()
            .diagnostic
            .contains("Usage: clear")
    );
    assert!(console_insert_text("clear\t"));
    harness.tap(ENTER);
    assert!(harness.history().is_empty());
}

#[test]
fn focus_loss_refuses_queued_open_until_focus_returns() {
    let mut harness = Harness::new();
    console_io::drain();
    harness.open_console();
    harness.window.send(wm::WM_KILLFOCUS, 0, 0);
    console_io::request_open(true);
    harness.poll();
    assert!(!is_open());
    assert!(!console_io::is_open());
    harness.window.send(wm::WM_SETFOCUS, 0, 0);
    harness.poll();
    console_io::request_open(true);
    harness.poll();
    assert!(console_io::is_open());
    harness.tap(ESCAPE);
    assert!(!console_io::is_open());
}

#[test]
fn queued_utf8_output_is_bounded_without_breaking_scalar_values() {
    let mut harness = Harness::new();
    console_io::drain();
    console_io::print(&"界".repeat(MAX_CONSOLE_OUTPUT_BYTES));
    harness.poll();
    let history = harness.history();
    let output = &history.last().unwrap().output;
    assert!(output.len() <= MAX_CONSOLE_OUTPUT_BYTES);
    assert!(output.len() >= MAX_CONSOLE_OUTPUT_BYTES - 3);
    assert!(output.chars().all(|ch| ch == '界'));
}

#[test]
fn parameterless_print_renders_a_blank_line_without_command_status() {
    let mut harness = Harness::new();
    console_io::drain();
    console_io::print("");
    harness.poll();
    let guard = state();
    let lines = console_visible_lines(&guard.as_ref().unwrap().menu);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].0, "");
}
