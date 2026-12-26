use super::*;

const BACKSPACE_KEY: u8 = 0x08;
const HOME_KEY: u8 = 0x24;
const RIGHT_KEY: u8 = 0x27;
const END_KEY: u8 = 0x23;
const DELETE_KEY: u8 = 0x2e;
const UNKNOWN_KEY: u8 = 0x70;
const ALT_KEY: u8 = 0x12;
const F4_KEY: u8 = 0x73;

fn menu_open_page_console_mode() -> (bool, usize, bool) {
    let guard = state();
    let menu = &guard.as_ref().unwrap().menu;
    (menu.open, menu.page, menu.console_mode)
}

#[test]
fn surrogate_pair_inserts_one_scalar_then_key_backspace_and_char_backspace_do_not_double_delete() {
    let mut harness = Harness::new();
    harness.open_console();

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.caret(), 0);
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "🦀");
    assert_eq!(harness.caret(), 4);

    harness.text("a");
    assert_eq!(harness.editor_text(), "🦀a");
    assert_eq!(harness.caret(), 5);

    assert_eq!(harness.down(BACKSPACE_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "🦀");
    assert_eq!(harness.caret(), 4);
    assert_eq!(harness.char_unit(0x08), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "🦀");
    assert_eq!(harness.caret(), 4);
    assert_eq!(harness.up(BACKSPACE_KEY), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "🦀");
    assert_eq!(harness.caret(), 4);
}

#[test]
fn caret_keys_move_and_delete_by_unicode_scalar() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("aé🦀z");
    assert_eq!(harness.editor_text(), "aé🦀z");
    assert_eq!(harness.caret(), 8);

    harness.tap(LEFT_KEY);
    assert_eq!(harness.caret(), 7);
    harness.tap(LEFT_KEY);
    assert_eq!(harness.caret(), 3);
    harness.tap(RIGHT_KEY);
    assert_eq!(harness.caret(), 7);
    harness.tap(HOME_KEY);
    assert_eq!(harness.caret(), 0);
    harness.tap(END_KEY);
    assert_eq!(harness.caret(), 8);

    harness.tap(LEFT_KEY);
    assert_eq!(harness.caret(), 7);
    harness.tap(DELETE_KEY);
    assert_eq!(harness.editor_text(), "aé🦀");
    assert_eq!(harness.caret(), 7);

    harness.tap(HOME_KEY);
    assert_eq!(harness.caret(), 0);
    harness.tap(DELETE_KEY);
    assert_eq!(harness.editor_text(), "é🦀");
    assert_eq!(harness.caret(), 0);
}

#[test]
fn orphan_low_surrogates_are_discarded_and_a_normal_char_clears_a_pending_high() {
    let mut harness = Harness::new();
    harness.open_console();

    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.caret(), 0);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.char_unit(b'B' as u16), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "B");
    assert_eq!(harness.caret(), 1);

    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "B");
    assert_eq!(harness.caret(), 1);
}

#[test]
fn unknown_key_down_discards_a_pending_high_surrogate() {
    let mut harness = Harness::new();
    harness.open_console();

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.down(UNKNOWN_KEY, false), Delivery::Consumed(0));
    assert_eq!(harness.up(UNKNOWN_KEY), Delivery::Consumed(0));

    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.caret(), 0);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "🦀");
    assert_eq!(harness.caret(), 4);
}

#[test]
fn tab_exit_discards_a_pending_high_surrogate() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("x");

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    harness.tap(TAB);
    assert_eq!(
        menu_open_page_console_mode(),
        (true, COMMAND_PAGE, false),
        "Tab must leave text entry for the command browser"
    );

    harness.tap(TAB);
    assert_eq!(menu_open_page_console_mode(), (true, COMMAND_PAGE, true));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "x");
    assert_eq!(harness.caret(), 1);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "x🦀");
    assert_eq!(harness.caret(), 5);
}

#[test]
fn escape_close_discards_a_pending_high_surrogate() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("y");

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    harness.tap(ESCAPE);
    assert_eq!(menu_open_page_console_mode(), (false, COMMAND_PAGE, false));
    assert_eq!(harness.editor_text(), "y");
    assert_eq!(harness.caret(), 1);

    harness.tap(F10);
    assert_eq!(menu_open_page_console_mode(), (true, COMMAND_PAGE, false));
    harness.tap(TAB);
    assert_eq!(menu_open_page_console_mode(), (true, COMMAND_PAGE, true));

    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "y");
    assert_eq!(harness.caret(), 1);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "y🦀");
    assert_eq!(harness.caret(), 5);
}

#[test]
fn saturated_editor_rejects_extra_scalars_atomically_until_a_pair_fits() {
    let max = sentinel_plugin_host::commands::CONSOLE_EDITOR_REQUEST_MAX;
    let mut harness = Harness::new();
    harness.open_console();
    harness.text(&"x".repeat(max));

    let full = harness.editor_text();
    assert_eq!(full.len(), max);
    assert_eq!(full.chars().count(), max);
    assert!(full.bytes().all(|byte| byte == b'x'));
    assert_eq!(harness.caret(), max);

    assert_eq!(harness.char_unit(b'y' as u16), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), full);
    assert_eq!(harness.caret(), max);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), full);
    assert_eq!(harness.caret(), max);

    for _ in 0..3 {
        harness.tap(BACKSPACE_KEY);
    }
    assert_eq!(harness.editor_text().len(), max - 3);
    assert_eq!(harness.caret(), max - 3);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text().len(), max - 3);
    assert_eq!(harness.caret(), max - 3);
    assert!(!harness.editor_text().ends_with("🦀"));

    harness.tap(BACKSPACE_KEY);
    assert_eq!(harness.editor_text().len(), max - 4);
    assert_eq!(harness.caret(), max - 4);

    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    let filled = harness.editor_text();
    assert_eq!(filled.len(), max);
    assert_eq!(filled.chars().count(), max - 3);
    assert!(filled.starts_with(&"x".repeat(max - 4)));
    assert!(filled.ends_with("🦀"));
    assert_eq!(harness.caret(), max);
}

#[test]
fn open_non_text_pages_swallow_characters_without_editing() {
    let mut harness = Harness::new();
    harness.tap(F10);
    assert_eq!(menu_open_page_console_mode(), (true, 0, false));

    assert_eq!(harness.char_unit(b'a' as u16), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.caret(), 0);

    harness.tap(LEFT_KEY);
    assert_eq!(
        menu_open_page_console_mode(),
        (true, COMMAND_PAGE, false),
        "the command browser is open but does not own text"
    );
    assert_eq!(harness.char_unit(b'a' as u16), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xD83E), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.caret(), 0);

    harness.tap(TAB);
    assert_eq!(menu_open_page_console_mode(), (true, COMMAND_PAGE, true));
    assert_eq!(harness.char_unit(0xDD80), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.char_unit(b'b' as u16), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "b");
    assert_eq!(harness.caret(), 1);
}

#[test]
fn closed_menu_forwards_committed_characters() {
    let mut harness = Harness::new();
    assert_eq!(menu_open_page_console_mode(), (false, 0, false));

    assert_eq!(harness.char_unit(b'a' as u16), Delivery::Forwarded);
    assert_eq!(harness.char_unit(0xD83E), Delivery::Forwarded);
    assert_eq!(harness.char_unit(0xDD80), Delivery::Forwarded);
    assert_eq!(harness.editor_text(), "");
    assert_eq!(harness.caret(), 0);
}

#[test]
fn paste_ime_and_dead_characters_swallow_open_and_forward_closed_without_inserting() {
    let messages = [
        wm::WM_PASTE,
        wm::WM_DEADCHAR,
        wm::WM_SYSDEADCHAR,
        wm::WM_IME_STARTCOMPOSITION,
        wm::WM_IME_ENDCOMPOSITION,
        wm::WM_IME_COMPOSITION,
        wm::WM_IME_CHAR,
    ];
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("k");

    for message in messages {
        assert_eq!(
            harness.window.send(message, usize::from(b'p'), 0),
            Delivery::Consumed(0),
            "message {message:#06x} must be swallowed while the menu is open"
        );
        assert_eq!(harness.editor_text(), "k");
        assert_eq!(harness.caret(), 1);
    }

    harness.tap(ESCAPE);
    assert_eq!(menu_open_page_console_mode(), (false, COMMAND_PAGE, false));
    for message in messages {
        assert_eq!(
            harness.window.send(message, usize::from(b'p'), 0),
            Delivery::Forwarded,
            "message {message:#06x} must leave the console dispatcher while the menu is closed"
        );
        assert_eq!(harness.editor_text(), "k");
        assert_eq!(harness.caret(), 1);
    }
}

#[test]
fn syschar_swallows_open_and_forwards_closed() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("s");

    assert_eq!(
        harness.window.send(wm::WM_SYSCHAR, usize::from(b'a'), 0),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "s");
    assert_eq!(harness.caret(), 1);

    harness.tap(ESCAPE);
    assert_eq!(
        harness.window.send(wm::WM_SYSCHAR, usize::from(b'a'), 0),
        Delivery::Forwarded
    );
    assert_eq!(harness.editor_text(), "s");
    assert_eq!(harness.caret(), 1);
}

#[test]
fn alt_letter_syskey_swallows_open_while_exempt_system_keys_forward() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("n");

    assert_eq!(
        harness
            .window
            .send(wm::WM_SYSKEYDOWN, usize::from(ALT_KEY), 0),
        Delivery::Forwarded
    );
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYDOWN, usize::from(b'a'), 0),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "n");
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYUP, usize::from(b'a'), 0),
        Delivery::Consumed(0)
    );
    assert_eq!(
        harness
            .window
            .send(wm::WM_SYSKEYUP, usize::from(ALT_KEY), 0),
        Delivery::Forwarded
    );

    assert_eq!(
        harness.window.send(wm::WM_SYSKEYDOWN, usize::from(TAB), 0),
        Delivery::Forwarded
    );
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYUP, usize::from(TAB), 0),
        Delivery::Forwarded
    );
    assert_eq!(
        harness
            .window
            .send(wm::WM_SYSKEYDOWN, usize::from(F4_KEY), 0),
        Delivery::Forwarded
    );
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYUP, usize::from(F4_KEY), 0),
        Delivery::Forwarded
    );
    assert_eq!(menu_open_page_console_mode(), (true, COMMAND_PAGE, true));
    assert_eq!(harness.editor_text(), "n");
    assert_eq!(harness.caret(), 1);

    harness.tap(TAB);
    assert_eq!(menu_open_page_console_mode(), (true, COMMAND_PAGE, false));
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYDOWN, usize::from(b'a'), 0),
        Delivery::Consumed(0)
    );
    assert_eq!(harness.editor_text(), "n");
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYUP, usize::from(b'a'), 0),
        Delivery::Consumed(0)
    );

    harness.tap(ESCAPE);
    assert_eq!(menu_open_page_console_mode(), (false, COMMAND_PAGE, false));
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYDOWN, usize::from(b'a'), 0),
        Delivery::Forwarded
    );
    assert_eq!(
        harness.window.send(wm::WM_SYSKEYUP, usize::from(b'a'), 0),
        Delivery::Forwarded
    );
    assert_eq!(harness.editor_text(), "n");
}
