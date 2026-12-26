use super::*;

#[test]
fn zero_owner_tab_messages_enter_text_without_an_intervening_input_poll() {
    let mut harness = Harness::new();
    harness.tap(F10);
    harness.tap(LEFT_KEY);
    assert_eq!(state().as_ref().unwrap().menu.page, COMMAND_PAGE);
    assert!(state().as_ref().unwrap().menu.browser.owners().is_empty());

    assert_eq!(harness.down(TAB, false), Delivery::Consumed(0));
    assert_eq!(harness.char_unit(0x09), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "");
    assert!(
        console_text_input_active(),
        "Tab key-down must open the editor before the next poll"
    );
    assert_eq!(harness.down(TAB, true), Delivery::Consumed(0));
    assert!(
        console_text_input_active(),
        "the entry key's repeat cannot leave text mode"
    );
    assert_eq!(harness.up(TAB), Delivery::Consumed(0));
    harness.poll();
    assert!(console_text_input_active());
    harness.text("help");
    harness.tap(ENTER);
    assert_eq!(harness.history()[0].status, ConsoleExecutionStatus::Success);
    assert!(state().as_ref().unwrap().menu.console_rx.is_none());
}

#[test]
fn poll_first_tab_entry_survives_its_late_window_message_and_char() {
    let mut harness = Harness::new();
    harness.tap(F10);
    harness.tap(LEFT_KEY);
    harness.keys.insert(TAB);
    harness.poll();
    assert!(console_text_input_active());
    harness.down(TAB, false);
    harness.char_unit(0x09);
    harness.poll();
    assert!(console_text_input_active());
    assert_eq!(harness.editor_text(), "");
    harness.up(TAB);
    harness.poll();
    harness.tap(TAB);
    assert!(!console_text_input_active());
}

#[test]
fn tab_messages_on_picture_do_not_enter_text_or_select_an_owner() {
    let mut harness = Harness::new();
    harness.tap(F10);
    harness.down(TAB, false);
    harness.up(TAB);
    harness.poll();
    assert!(!console_text_input_active());
    assert_eq!(state().as_ref().unwrap().menu.page, 0);
    harness.tap(LEFT_KEY);
    harness.tap(ENTER);
    assert!(state().as_ref().unwrap().menu.browser.owner().is_none());
    harness.down(TAB, false);
    harness.up(TAB);
    assert!(console_text_input_active());
}

#[test]
fn f10_poll_toggle_and_tab_release_keep_menu_and_editor_ownership_exclusive() {
    let mut harness = Harness::new();
    assert_eq!(harness.down(F10, false), Delivery::Consumed(0));
    assert!(!is_open(), "F10 must remain owned by the polled path");
    assert!(harness.poll().keys.is_empty());
    assert!(is_open());
    assert_eq!(harness.down(F10, true), Delivery::Consumed(0));
    harness.poll();
    assert!(is_open(), "a held F10 cannot toggle twice");
    harness.up(F10);
    harness.poll();
    harness.tap(LEFT_KEY);
    harness.tap(TAB);
    harness.text("draft");
    assert!(console_text_input_active());

    assert_eq!(harness.down(TAB, false), Delivery::Consumed(0));
    assert!(!console_text_input_active());
    assert!(console_suppresses_keyboard_menu_keys());
    harness.poll();
    assert_eq!(harness.down(TAB, true), Delivery::Consumed(0));
    harness.poll();
    assert!(
        !console_text_input_active(),
        "held Tab cannot reopen text entry"
    );
    assert_eq!(state().as_ref().unwrap().menu.page, COMMAND_PAGE);
    assert_eq!(harness.up(TAB), Delivery::Consumed(0));
    harness.poll();
    assert!(!console_suppresses_keyboard_menu_keys());
    harness.tap(TAB);
    assert!(console_text_input_active());
    assert_eq!(harness.editor_text(), "draft");

    harness.tap(F10);
    assert!(!is_open());
    assert!(!console_text_input_active());
    harness.tap(F10);
    assert!(is_open());
    assert!(
        !console_text_input_active(),
        "reopening returns to the command browser"
    );
    harness.tap(TAB);
    assert_eq!(harness.editor_text(), "draft");
}

#[test]
fn close_swallows_held_keys_characters_and_mouse_release_until_all_controls_are_up() {
    let mut harness = Harness::new();
    harness.open_console();
    assert_eq!(harness.down(b'W', false), Delivery::Consumed(0));
    assert_eq!(
        harness.window.send(wm::WM_LBUTTONDOWN, 0, 0),
        Delivery::Consumed(0)
    );
    harness.tap(F10);
    assert!(!is_open());
    assert!(state().as_ref().unwrap().menu.swallow);

    assert_eq!(harness.down(b'W', true), Delivery::Consumed(0));
    assert_eq!(
        harness
            .window
            .send(wm::WM_CHAR, usize::from(b'w'), 0x11 << 16),
        Delivery::Consumed(0)
    );
    assert!(harness.poll().keys.is_empty());
    assert_eq!(harness.down(b'A', false), Delivery::Forwarded);
    assert!(harness.poll().keys.is_empty());
    assert_eq!(
        harness.window.send(wm::WM_LBUTTONUP, 0, 0),
        Delivery::Consumed(0)
    );
    assert_eq!(
        harness.window.send(wm::WM_LBUTTONUP, 0, 0),
        Delivery::Forwarded
    );
    assert_eq!(harness.up(b'W'), Delivery::Consumed(0));
    assert!(
        harness.poll().keys.is_empty(),
        "another held key keeps the release swallow active"
    );
    harness.up(b'A');

    // A deflected analog stick also holds the closed-menu release barrier,
    // including values too small to count as menu navigation.
    assert_eq!(harness.poll_pad(0, 0.4).left_x, 0.0);
    assert!(state().as_ref().unwrap().menu.swallow);
    assert_eq!(harness.poll_pad(0, 0.0).left_x, 0.0);
    assert!(!state().as_ref().unwrap().menu.swallow);
    assert_eq!(harness.down(b'W', false), Delivery::Forwarded);
    assert_eq!(harness.poll().keys, vec![b'W']);
    assert_eq!(
        harness
            .window
            .send(wm::WM_CHAR, usize::from(b'w'), 0x11 << 16),
        Delivery::Forwarded
    );
    assert_eq!(harness.poll_pad(0x10, 0.4).buttons, 0x10);
    assert_eq!(harness.poll_pad(0x10, 0.4).left_x, 0.4);
}

#[test]
fn polled_keyboard_cannot_drive_editor_or_pages_while_text_route_owns_focus() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("draft");
    for vk in [LEFT_KEY, 0x27, 0x26, 0x28, ENTER, ESCAPE, TAB] {
        // Model an input poll without a matching HWND message.
        harness.keys.insert(vk);
        assert!(harness.poll().keys.is_empty());
        harness.keys.remove(&vk);
        harness.poll();
        assert!(console_text_input_active());
        assert_eq!(harness.editor_text(), "draft");
        assert_eq!(state().as_ref().unwrap().menu.page, COMMAND_PAGE);
    }
    // Pad B still uses the production menu action path while text input is active.
    assert_eq!(harness.poll_pad(0x08, 0.0).buttons, 0);
    assert!(!is_open());
    assert_eq!(harness.poll_pad(0x08, 0.0).buttons, 0);
    harness.poll();
    assert_eq!(harness.editor_text(), "draft");
}

#[test]
fn capture_restores_only_the_path_that_was_captured_before_menu_entry() {
    for (simple, native) in [(true, false), (false, true), (true, true), (false, false)] {
        let mut harness = Harness::with_capture(simple, native);
        harness.tap(F10);
        let opened = capture::snapshot();
        assert!(!opened.simple_captured);
        assert!(!opened.native_captured);
        assert_eq!(opened.simple_restore_pending, simple);
        assert_eq!(opened.native_restore_pending, native);

        // Repeated polls must not overwrite the pre-entry snapshot.
        harness.poll();
        harness.poll();
        harness.tap(F10);
        let closed = capture::snapshot();
        assert_eq!(closed.simple_captured, simple);
        assert_eq!(closed.native_captured, native);
        assert!(!closed.simple_restore_pending);
        assert!(!closed.native_restore_pending);
    }
}

#[test]
fn menu_close_without_foreground_focus_cannot_restore_prior_capture() {
    let mut harness = Harness::with_capture(true, true);
    harness.tap(F10);
    capture::set_focused(false);
    harness.tap(F10);
    assert!(!is_open());
    let closed = capture::snapshot();
    assert!(!closed.simple_captured && !closed.native_captured);
    assert!(!closed.simple_restore_pending && !closed.native_restore_pending);
    capture::set_focused(true);
    harness.poll();
    let regained = capture::snapshot();
    assert!(!regained.simple_captured && !regained.native_captured);
}

#[test]
fn alt_tab_focus_loss_closes_console_discards_partial_pair_and_cancels_capture_restore() {
    let mut harness = Harness::with_capture(true, true);
    harness.open_console();
    harness.text("draft");
    harness.down(b'W', false);
    harness.char_unit(0xd83e);
    assert_eq!(
        harness.window.send(wm::WM_LBUTTONDOWN, 0, 0),
        Delivery::Consumed(0)
    );
    harness.poll();
    for vk in [0x12, TAB] {
        assert_eq!(
            harness
                .window
                .send(wm::WM_SYSKEYDOWN, usize::from(vk), 1 << 29),
            Delivery::Forwarded
        );
    }
    capture::set_focused(false);
    assert_eq!(
        harness.window.send(wm::WM_ACTIVATE, 0, 0),
        Delivery::Forwarded
    );
    assert_eq!(
        harness.window.send(wm::WM_KILLFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(!is_open());
    assert!(state().as_ref().unwrap().menu.focus_lost);
    assert!(
        state()
            .as_ref()
            .unwrap()
            .menu
            .console_high_surrogate
            .is_none()
    );
    let lost = capture::snapshot();
    assert!(!lost.simple_captured && !lost.native_captured);
    assert!(!lost.simple_restore_pending && !lost.native_restore_pending);
    assert_eq!(
        harness.window.send(wm::WM_LBUTTONUP, 0, 0),
        Delivery::Forwarded,
        "focus loss clears the route's mouse latch; unlike key releases this mouse-up forwards"
    );
    assert!(harness.poll().keys.is_empty());
    assert_eq!(harness.down(b'W', true), Delivery::Consumed(0));

    capture::set_focused(true);
    harness.window.send(wm::WM_SETFOCUS, 0, 0);
    assert!(harness.poll().keys.is_empty());
    assert_eq!(harness.up(b'W'), Delivery::Consumed(0));
    harness.poll();
    let regained = capture::snapshot();
    assert!(!regained.simple_captured && !regained.native_captured);
    harness.tap(F10);
    harness.tap(TAB);
    harness.char_unit(0xdd80);
    assert_eq!(harness.editor_text(), "draft");
}

#[test]
fn f10_held_across_alt_tab_cannot_reopen_until_a_fresh_press() {
    let mut harness = Harness::with_capture(true, true);
    harness.down(F10, false);
    harness.poll();
    assert!(is_open());
    capture::set_focused(false);
    harness.window.send(wm::WM_KILLFOCUS, 0, 0);
    assert!(!is_open());
    assert!(harness.poll().keys.is_empty());
    assert_eq!(state().as_ref().unwrap().menu.held, TOGGLE);

    capture::set_focused(true);
    harness.window.send(wm::WM_ACTIVATE, 1, 0);
    harness.window.send(wm::WM_SETFOCUS, 0, 0);
    assert_eq!(harness.down(F10, true), Delivery::Consumed(0));
    harness.poll();
    assert!(!is_open());
    assert!(state().as_ref().unwrap().menu.swallow);
    assert_eq!(harness.up(F10), Delivery::Consumed(0));
    harness.poll();
    assert!(!state().as_ref().unwrap().menu.swallow);
    harness.tap(F10);
    assert!(is_open());
    let capture = capture::snapshot();
    assert!(!capture.simple_captured && !capture.native_captured);
    assert!(!capture.simple_restore_pending && !capture.native_restore_pending);
}

#[test]
fn unrelated_and_destroyed_window_tokens_cannot_mutate_console_state() {
    let mut harness = Harness::with_capture(true, true);
    harness.open_console();
    harness.text("keep");
    let other = harness.window.hwnd + 1;
    for (message, wparam) in [
        (wm::WM_CHAR, usize::from(b'x')),
        (wm::WM_KEYDOWN, usize::from(ESCAPE)),
        (wm::WM_KILLFOCUS, 0),
        (wm::WM_NCDESTROY, 0),
    ] {
        assert_eq!(
            harness.window.send_to(other, message, wparam, 0),
            Delivery::Forwarded
        );
    }
    assert!(console_text_input_active());
    assert_eq!(harness.editor_text(), "keep");
    assert_eq!(capture::snapshot().simple_hwnd, harness.window.hwnd);

    capture::set_focused(false);
    assert_eq!(
        harness.window.send(wm::WM_NCDESTROY, 0, 0),
        Delivery::Forwarded
    );
    assert!(!is_open());
    let destroyed = capture::snapshot();
    assert_eq!(destroyed.simple_hwnd, 0);
    assert_eq!(destroyed.native_hwnd, 0);
    assert!(!destroyed.simple_captured && !destroyed.native_captured);
    assert_eq!(
        harness.window.send(wm::WM_SETFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(
        state().as_ref().unwrap().menu.focus_lost,
        "a stale token cannot regain focus"
    );
    assert_eq!(harness.char_unit(b'x' as u16), Delivery::Forwarded);
    assert_eq!(harness.down(F10, false), Delivery::Forwarded);
    assert_eq!(harness.editor_text(), "keep");
}

#[test]
fn delayed_simple_capture_restore_is_rechecked_after_reopen_focus_loss_and_destroy() {
    let mut harness = Harness::with_capture(true, false);
    harness.tap(F10);
    assert!(!capture::snapshot().simple_captured);
    harness.down(F10, false);
    input::poll(&[F10], 0, 0.0);
    let restore = capture::drain_messages();
    assert_eq!(restore, vec![(harness.window.hwnd, true)]);
    harness.up(F10);
    harness.poll();
    harness.tap(F10);
    assert!(is_open());
    for (hwnd, captured) in restore {
        harness.window.send_to(
            hwnd,
            crate::modules::gameinput::mouse::MENU_CAPTURE_MESSAGE,
            usize::from(captured),
            0,
        );
    }
    assert!(
        !capture::snapshot().simple_captured,
        "reopening cancels a queued restore"
    );

    capture::set_focused(false);
    harness.window.send(wm::WM_KILLFOCUS, 0, 0);
    harness
        .window
        .send(crate::modules::gameinput::mouse::MENU_CAPTURE_MESSAGE, 1, 0);
    assert!(!capture::snapshot().simple_captured);
    harness.window.send(wm::WM_NCDESTROY, 0, 0);
    capture::set_focused(true);
    harness
        .window
        .send(crate::modules::gameinput::mouse::MENU_CAPTURE_MESSAGE, 1, 0);
    assert!(
        !capture::snapshot().simple_captured,
        "a destroyed owner rejects late capture messages"
    );
}

#[test]
fn uninitialized_settings_do_not_create_an_editor_or_claim_ordinary_input() {
    let mut harness = Harness::new();
    *state() = None;
    assert_eq!(harness.char_unit(b'x' as u16), Delivery::Forwarded);
    assert_eq!(harness.down(b'X', false), Delivery::Forwarded);
    assert_eq!(harness.poll().keys, vec![b'X']);
    assert!(!is_open());
    assert!(!console_text_input_active());
    assert!(!console_key_down(ENTER as u32, false));
    assert!(!console_char_input(b'x' as u16));
    harness.window.send(wm::WM_KILLFOCUS, 0, 0);
    harness.window.send(wm::WM_SETFOCUS, 0, 0);
    assert!(!is_open());
}

#[test]
fn input_messages_are_owned_while_open_and_return_to_downstream_after_close() {
    let mut harness = Harness::new();
    harness.open_console();
    let forwarded_before = harness.window.forwarded.len();
    for message in [wm::WM_INPUT, wm::WM_MOUSEWHEEL] {
        assert_eq!(harness.window.send(message, 0, 0), Delivery::Consumed(0));
    }
    assert_eq!(harness.window.forwarded.len(), forwarded_before);
    for (down, up, wparam) in [
        (wm::WM_RBUTTONDOWN, wm::WM_RBUTTONUP, 0),
        (wm::WM_MBUTTONDOWN, wm::WM_MBUTTONUP, 0),
        (wm::WM_XBUTTONDOWN, wm::WM_XBUTTONUP, 1 << 16),
        (wm::WM_XBUTTONDOWN, wm::WM_XBUTTONUP, 2 << 16),
    ] {
        assert_eq!(harness.window.send(down, wparam, 0), Delivery::Consumed(0));
        harness.tap(F10);
        assert_eq!(harness.window.send(up, wparam, 0), Delivery::Consumed(0));
        assert_eq!(harness.window.send(up, wparam, 0), Delivery::Forwarded);
        harness.tap(F10);
        harness.tap(TAB);
    }
    harness.tap(F10);
    let forwarded_before = harness.window.forwarded.len();
    for message in [wm::WM_INPUT, wm::WM_MOUSEWHEEL] {
        assert_eq!(harness.window.send(message, 0, 0), Delivery::Forwarded);
    }
    assert_eq!(
        &harness.window.forwarded[forwarded_before..],
        &[(wm::WM_INPUT, 0, 0), (wm::WM_MOUSEWHEEL, 0, 0)]
    );
}

#[test]
fn held_backspace_repeats_editing_but_its_char_messages_do_not_delete_again() {
    let mut harness = Harness::new();
    harness.open_console();
    harness.text("aé🦀");
    assert_eq!(harness.down(0x08, false), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "aé");
    harness.char_unit(0x08);
    assert_eq!(harness.editor_text(), "aé");
    assert_eq!(harness.down(0x08, true), Delivery::Consumed(0));
    assert_eq!(harness.editor_text(), "a");
    harness.char_unit(0x08);
    harness.poll();
    assert_eq!(harness.editor_text(), "a");
    assert_eq!(harness.caret(), 1);
    harness.up(0x08);
}
