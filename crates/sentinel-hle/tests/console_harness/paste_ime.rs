use super::*;

const HOME_KEY: u8 = 0x24;

#[test]
fn committed_result_is_accepted_if_console_missed_composition_start() {
    let mut harness = Harness::new();
    harness.set_ime_result_text(Some("commit"));
    assert_eq!(harness.ime_start(), Delivery::Forwarded);
    harness.open_console();
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "commit");
    harness.ime_end();
    assert_eq!(harness.editor_text(), "commit");
}

#[test]
fn wm_paste_flattens_multiline_text_at_the_caret() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("ac");
    harness.tap(LEFT_KEY);
    harness.set_clipboard_text(Some("b\r\n"));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "ab c");
    assert_eq!(harness.caret(), 3);

    harness.tap(HOME_KEY);
    harness.set_clipboard_text(Some("\rd\ne🦀\t界"));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), " d e🦀\t界ab c");
    assert_eq!(harness.caret(), " d e🦀\t界".len());
}

#[test]
fn ctrl_v_and_shift_insert_paste_with_their_modifier_and_repeat() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.set_clipboard_text(Some("X"));

    // The bare keys are ordinary consumed key-downs with no editor action.
    assert_eq!(harness.down(V_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.up(V_KEY), Delivery::Consumed(0));
    assert_eq!(harness.down(INSERT_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.up(INSERT_KEY), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");

    harness.set_control_down(true);
    assert_eq!(harness.down(V_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "X");
    // A held chord repeats like a platform paste key-down.
    assert_eq!(harness.down(V_KEY, true), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "XX");
    assert_eq!(harness.up(V_KEY), Delivery::Consumed(0));
    harness.set_control_down(false);

    harness.set_shift_down(true);
    assert_eq!(harness.down(INSERT_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.up(INSERT_KEY), Delivery::Consumed(0));
    harness.set_shift_down(false);
    assert_eq!(harness.editor_text(), "XXX");
    assert_eq!(harness.caret(), 3);
}

#[test]
fn paste_chords_and_wm_paste_insert_only_in_text_mode() {
    let mut harness = Harness::new();
    harness.set_clipboard_text(Some("P"));
    harness.set_control_down(true);
    assert_eq!(
        harness.down(V_KEY, false),
        Delivery::Forwarded,
        "a closed menu leaves Ctrl+V to the title"
    );
    assert_eq!(harness.up(V_KEY), Delivery::Forwarded);
    assert_eq!(harness.paste(), Delivery::Forwarded);

    harness.tap(F10);
    harness.tap(LEFT_KEY);
    assert!(is_open());
    assert!(
        !console_text_input_active(),
        "the command browser owns no text"
    );
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.down(V_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.up(V_KEY), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");

    harness.tap(TAB);
    assert!(console_text_input_active());
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    harness.set_control_down(false);
    assert_eq!(harness.editor_text(), "P");
}

#[test]
fn paste_rejects_oversized_unpaired_and_control_text_atomically() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");

    harness.set_clipboard_utf16(Some(vec![b'x' as u16; 4097]));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "k");

    for units in [
        vec![0xD83E],
        vec![0xDD80],
        vec![b'a' as u16, 0xD83E, b'b' as u16],
        "a\u{1}b".encode_utf16().collect::<Vec<_>>(),
        "a\u{7f}b".encode_utf16().collect::<Vec<_>>(),
    ] {
        harness.set_clipboard_utf16(Some(units));
        assert_eq!(harness.paste(), Delivery::Consumed(0));
        assert_eq!(harness.editor_text(), "k");
        assert_eq!(harness.caret(), 1);
    }

    // Clipboard text ends at its NUL terminator.
    harness.set_clipboard_utf16(Some(vec![b'a' as u16, b'b' as u16, 0, b'c' as u16]));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "kab");

    // Absent and empty clipboards consume the message and insert nothing.
    harness.set_clipboard_text(None);
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    harness.set_clipboard_text(Some(""));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "kab");
    assert_eq!(harness.caret(), 3);
}

#[test]
fn paste_accepts_a_maximum_payload_with_terminator_and_rejects_one_more_unit() {
    let mut harness = Harness::new();
    harness.open_console();

    let mut units = vec![b'x' as u16; 4096];
    units.push(0);
    harness.set_clipboard_utf16(Some(units));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text().len(), 4096);

    let mut units = vec![b'y' as u16; 4097];
    units.push(0);
    harness.set_clipboard_utf16(Some(units));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    assert_eq!(
        harness.editor_text().len(),
        4096,
        "the payload bound excludes the terminator and rejects 4097 units whole"
    );
}

#[test]
fn ime_result_inserts_once_and_echoed_characters_do_not_duplicate() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("pre");
    harness.set_ime_result_text(Some("界"));

    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "pre");
    assert_eq!(harness.char_unit('n' as u16), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_COMPSTR),
        Delivery::Consumed(0),
        "interim composition text is not committed text"
    );
    assert_eq!(harness.editor_text(), "pre");

    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "pre界");
    assert_eq!(harness.caret(), 6);

    // The title's echo of the commit, by either character route, is dropped.
    assert_eq!(harness.char_unit(0x754c), Delivery::Consumed(0));
    assert_eq!(
        harness
            .window
            .send(wm::WM_IME_CHAR, usize::from(0x754cu16), 0),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    assert_eq!(
        harness.editor_text(),
        "pre界",
        "composition end must not insert the same result again"
    );

    harness.text("z");
    assert_eq!(harness.editor_text(), "pre界z");
}

#[test]
fn two_results_in_one_composition_each_insert_and_end_repeats_neither() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");

    harness.set_ime_result_text(Some("a"));
    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "ka");

    harness.set_ime_result_text(Some("界"));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0),
        "a second committed result in the same composition must insert"
    );
    assert_eq!(harness.editor_text(), "ka界");

    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    assert_eq!(
        harness.editor_text(),
        "ka界",
        "composition end must not repeat either committed result"
    );

    // Both echoes arrive after END and are swallowed once, in order.
    assert_eq!(harness.char_unit(b'a' as u16), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0x754c), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "ka界");
    harness.text("a");
    assert_eq!(harness.editor_text(), "ka界a");
}

#[test]
fn wm_char_echo_after_end_is_swallowed_once_then_the_same_char_types() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");
    harness.set_ime_result_text(Some("界"));

    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "k界");
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));

    // The suppression queue survives END: the first echoed character is
    // the commit's echo, the second identical character is deliberate.
    assert_eq!(harness.char_unit(0x754c), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "k界");
    assert_eq!(harness.char_unit(0x754c), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "k界界");
}

#[test]
fn mismatched_char_after_end_is_new_input_and_clears_the_queue() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");
    harness.set_ime_result_text(Some("界"));

    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));

    harness.text("z");
    assert_eq!(harness.editor_text(), "k界z");
    harness.text("界");
    assert_eq!(harness.editor_text(), "k界z界");
}

#[test]
fn ime_result_offered_only_at_end_inserts_once_then_typing_resumes() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.set_ime_result_text(Some("é🦀"));

    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(harness.ime_composition(GCS_COMPSTR), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "é🦀");
    assert_eq!(harness.caret(), 6);

    // The exact committed string echoes in order, including its leading scalar.
    assert_eq!(harness.char_unit(0x00e9), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "é🦀");
    harness.text("é🦀");
    assert_eq!(harness.editor_text(), "é🦀é🦀");
}

#[test]
fn ime_without_a_result_inserts_nothing_and_ordinary_typing_resumes() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");

    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(harness.ime_composition(GCS_COMPSTR), Delivery::Consumed(0));
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "k");

    harness.text("a");
    assert_eq!(harness.editor_text(), "ka");
    assert_eq!(harness.caret(), 2);
}

#[test]
fn ime_rejects_unpaired_and_oversized_results_atomically() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");

    for units in [vec![0xD83E], vec![b'a' as u16, 0xDD80, b'b' as u16]] {
        harness.set_ime_result_utf16(Some(units));
        assert_eq!(harness.ime_start(), Delivery::Consumed(0));
        assert_eq!(
            harness.ime_composition(GCS_RESULTSTR),
            Delivery::Consumed(0)
        );
        assert_eq!(harness.ime_end(), Delivery::Consumed(0));
        assert_eq!(harness.editor_text(), "k");
        assert_eq!(harness.caret(), 1);
    }

    harness.set_ime_result_utf16(Some(vec![b'x' as u16; 4097]));
    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "k");
}

#[test]
fn ime_forwards_while_closed_and_inserts_nothing_in_the_browser() {
    let mut harness = Harness::new();
    harness.set_ime_result_text(Some("界"));

    assert_eq!(harness.ime_start(), Delivery::Forwarded);
    assert_eq!(harness.ime_composition(GCS_RESULTSTR), Delivery::Forwarded);
    assert_eq!(harness.ime_end(), Delivery::Forwarded);
    assert_eq!(harness.editor_text(), "");

    harness.tap(F10);
    harness.tap(LEFT_KEY);
    assert!(is_open());
    assert!(!console_text_input_active());
    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");

    // No composition state leaks into text mode opened afterwards.
    harness.tap(TAB);
    harness.text("界");
    assert_eq!(harness.editor_text(), "界");
}

#[test]
fn focus_loss_mid_composition_discards_the_pending_result_and_suppression() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("keep");
    harness.set_ime_result_text(Some("界"));

    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "keep界");

    assert_eq!(
        harness.window.send(wm::WM_KILLFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(!is_open());
    assert!(!console_text_input_active());
    assert_eq!(
        harness.window.send(wm::WM_SETFOCUS, 0, 0),
        Delivery::Forwarded
    );

    // The existing focus policy requires an all-controls-up poll before F10.
    harness.poll();
    harness.tap(F10);
    harness.tap(TAB);
    assert!(console_text_input_active());
    // The stale composition's end inserts nothing, and a deliberate
    // character equal to the discarded commit is not swallowed.
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));
    harness.text("界");
    assert_eq!(harness.editor_text(), "keep界界");
}

#[test]
fn paste_and_ime_commit_preserve_the_pre_menu_capture_state() {
    let mut harness = Harness::with_capture(true, true);
    harness.open_console();
    let before = capture::snapshot();

    harness.set_clipboard_text(Some("P"));
    assert_eq!(harness.paste(), Delivery::Consumed(0));
    harness.set_ime_result_text(Some("界"));
    assert_eq!(harness.ime_start(), Delivery::Consumed(0));
    assert_eq!(
        harness.ime_composition(GCS_RESULTSTR),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.ime_end(), Delivery::Consumed(0));

    assert_eq!(harness.editor_text(), "P界");
    assert_eq!(
        capture::snapshot(),
        before,
        "paste and IME handling must not take or release capture"
    );
    assert!(console_text_input_active());
}
