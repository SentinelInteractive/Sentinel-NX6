use super::*;

use std::collections::BTreeSet;
use std::sync::MutexGuard;

use crate::modules::gameinput::console_harness::{self as input, PolledInput};
use crate::modules::gameinput::mouse::console_harness as capture;
use crate::modules::lifecycle::console_harness::{self as window, Delivery, FakeWindow};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

mod characters;
mod execution;
mod focus;
mod output;
mod paste_ime;
mod trainer_console;

const F10: u8 = 0x79;
const F4: u8 = 0x73;
const LEFT_KEY: u8 = 0x25;
const TAB: u8 = 0x09;
const ENTER: u8 = 0x0d;
const ESCAPE: u8 = 0x1b;
const V_KEY: u8 = 0x56;
const INSERT_KEY: u8 = 0x2d;
/// `GCS_COMPSTR`: interim composition text, no committed result yet.
const GCS_COMPSTR: isize = 0x0008;
/// `GCS_RESULTSTR`: the composition's committed result is available.
const GCS_RESULTSTR: isize = 0x0800;

struct Harness {
    window: FakeWindow,
    keys: BTreeSet<u8>,
    previous_state: Option<State>,
    _capture: capture::Guard,
    /// The trainer console profile, once a bound harness has taken it.
    trainer: Option<sentinel_plugin_host::facade::LifecycleBinding>,
    _serial: MutexGuard<'static, ()>,
}

impl Harness {
    fn new() -> Self {
        Self::with_capture(false, false)
    }

    fn with_capture(simple_captured: bool, native_captured: bool) -> Self {
        let serial = window::lock();
        let window = FakeWindow::new(&serial);
        let fake_capture = capture::install(window.hwnd, simple_captured, native_captured);
        let previous_state = state().replace(State {
            path: std::path::PathBuf::new(),
            file: file::File::parse(""),
            opts: sentinel_game::settings::SETTINGS
                .iter()
                .map(|def| crate::settings::Opt {
                    def,
                    wanted: None,
                    running: None,
                    queued: None,
                    title: None,
                    env: None,
                    held_back: false,
                })
                .collect(),
            menu: Menu::default(),
            manager: None,
            live: false,
            applied: false,
            title_values_in: true,
            settled: true,
        });
        // Globals shared with the other tests: an empty console queue and an
        // empty evidence record to start from.
        let _ = sentinel_plugin_host::commands::console_io::drain();
        sentinel_plugin_host::commands::console_io::publish_open(false);
        super::evidence::take();
        Self {
            window,
            keys: BTreeSet::new(),
            previous_state,
            _capture: fake_capture,
            trainer: None,
            _serial: serial,
        }
    }

    /// A harness in the trainer console profile. The serial guard is already
    /// held when the profile binds, and the facade is given the fake window's
    /// focus so its lifecycle commands can be queued.
    fn with_trainer() -> Self {
        let mut harness = Self::new();
        harness.trainer = Some(
            sentinel_plugin_host::facade::bind_lifecycle_for(
                sentinel_plugin_host::facade::LifecycleTarget::Trainer,
            )
            .expect("the trainer console profile binds in this process"),
        );
        sentinel_plugin_host::facade::observe_window(harness.window.hwnd, true);
        harness
    }

    /// The bound profile's mailbox: what a typed line leaves pending.
    fn trainer_mailbox(&self) -> &sentinel_plugin_host::facade::LifecycleMailbox {
        self.trainer
            .as_ref()
            .expect("only a trainer-bound harness has a mailbox")
    }

    /// The evidence lines announced since the last call.
    fn markers(&mut self) -> Vec<&'static str> {
        super::evidence::take()
    }

    fn down(&mut self, vk: u8, repeat: bool) -> Delivery {
        self.keys.insert(vk);
        let delivered = self.window.send(
            wm::WM_KEYDOWN,
            usize::from(vk),
            if repeat { 1 << 30 } else { 0 },
        );
        self.pump_capture();
        delivered
    }

    fn up(&mut self, vk: u8) -> Delivery {
        self.keys.remove(&vk);
        let delivered = self.window.send(wm::WM_KEYUP, usize::from(vk), 0);
        self.pump_capture();
        delivered
    }

    fn poll(&mut self) -> PolledInput {
        self.poll_pad(0, 0.0)
    }

    fn poll_pad(&mut self, buttons: u32, left_x: f32) -> PolledInput {
        let delivered = input::poll(
            &self.keys.iter().copied().collect::<Vec<_>>(),
            buttons,
            left_x,
        );
        self.pump_capture();
        delivered
    }

    fn pump_capture(&mut self) {
        for (hwnd, captured) in capture::drain_messages() {
            assert_eq!(
                hwnd, self.window.hwnd,
                "capture posts must target this fixture's token"
            );
            let forwarded_before = self.window.forwarded.len();
            assert_eq!(
                self.window.send_to(
                    hwnd,
                    crate::modules::gameinput::mouse::MENU_CAPTURE_MESSAGE,
                    usize::from(captured),
                    0,
                ),
                Delivery::Consumed(0)
            );
            assert_eq!(self.window.forwarded.len(), forwarded_before);
        }
    }

    fn tap(&mut self, vk: u8) {
        self.down(vk, false);
        self.poll();
        self.up(vk);
        self.poll();
    }

    fn open_console(&mut self) {
        self.tap(F10);
        self.tap(LEFT_KEY);
        assert_eq!(state().as_ref().unwrap().menu.page, COMMAND_PAGE);
        self.tap(TAB);
        assert!(console_text_input_active());
    }

    fn char_unit(&mut self, unit: u16) -> Delivery {
        let delivered = self.window.send(wm::WM_CHAR, usize::from(unit), 0);
        self.pump_capture();
        delivered
    }

    fn text(&mut self, text: &str) {
        for unit in text.encode_utf16() {
            assert_eq!(self.char_unit(unit), Delivery::Consumed(0));
        }
    }

    fn set_clipboard_text(&mut self, text: Option<&str>) {
        self.window.set_clipboard_text(text);
    }

    fn set_clipboard_utf16(&mut self, units: Option<Vec<u16>>) {
        self.window.set_clipboard_utf16(units);
    }

    fn set_ime_result_text(&mut self, text: Option<&str>) {
        self.window.set_ime_result_text(text);
    }

    fn set_ime_result_utf16(&mut self, units: Option<Vec<u16>>) {
        self.window.set_ime_result_utf16(units);
    }

    fn set_control_down(&mut self, down: bool) {
        self.window.set_control_down(down);
    }

    fn set_shift_down(&mut self, down: bool) {
        self.window.set_shift_down(down);
    }

    fn paste(&mut self) -> Delivery {
        let delivered = self.window.send(wm::WM_PASTE, 0, 0);
        self.pump_capture();
        delivered
    }

    fn ime_start(&mut self) -> Delivery {
        let delivered = self.window.send(wm::WM_IME_STARTCOMPOSITION, 0, 0);
        self.pump_capture();
        delivered
    }

    fn ime_composition(&mut self, lparam: isize) -> Delivery {
        let delivered = self.window.send(wm::WM_IME_COMPOSITION, 0, lparam);
        self.pump_capture();
        delivered
    }

    fn ime_end(&mut self) -> Delivery {
        let delivered = self.window.send(wm::WM_IME_ENDCOMPOSITION, 0, 0);
        self.pump_capture();
        delivered
    }

    fn editor_text(&self) -> String {
        state()
            .as_ref()
            .unwrap()
            .menu
            .console_editor
            .text()
            .to_owned()
    }

    fn caret(&self) -> usize {
        state().as_ref().unwrap().menu.console_editor.caret()
    }

    fn select_host(&mut self, host: Arc<HostState>) {
        set_command_host(Some(host.clone()));
        self.tap(F10);
        self.tap(LEFT_KEY);
        self.tap(ENTER);
        assert_eq!(
            state().as_ref().unwrap().menu.browser.owner(),
            Some(host.commands.owner())
        );
        self.tap(TAB);
        assert!(console_text_input_active());
    }

    fn history(&self) -> Vec<ConsoleHistoryEntry> {
        state()
            .as_ref()
            .unwrap()
            .menu
            .console_history
            .iter()
            .cloned()
            .collect()
    }

    fn finish_worker(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.poll();
            if !state().as_ref().unwrap().menu.console_pending {
                assert!(state().as_ref().unwrap().menu.console_rx.is_none());
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the offline command worker must complete within five seconds"
            );
            std::thread::park_timeout(Duration::from_millis(1));
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        overlay::hide();
        if self.trainer.is_some() {
            sentinel_plugin_host::facade::forget_window(self.window.hwnd);
        }
        *state() = self.previous_state.take();
    }
}

#[test]
fn focus_loss_through_fake_window_closes_console_until_held_keys_release() {
    let mut harness = Harness::new();
    harness.open_console();
    assert_eq!(harness.down(b'W', false), Delivery::Consumed(0));
    assert!(harness.poll().keys.is_empty());

    capture::set_focused(false);
    assert_eq!(
        harness.window.send(wm::WM_KILLFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(
        !is_open(),
        "the WNDPROC focus route must close the F10 console"
    );
    assert!(!console_text_input_active());
    assert!(harness.poll().keys.is_empty());
    capture::set_focused(true);
    assert_eq!(
        harness.window.send(wm::WM_SETFOCUS, 0, 0),
        Delivery::Forwarded
    );
    assert!(harness.poll().keys.is_empty());
    assert_eq!(harness.up(b'W'), Delivery::Consumed(0));
    assert!(harness.poll().keys.is_empty());
    assert_eq!(harness.down(b'W', false), Delivery::Forwarded);
    assert_eq!(harness.poll().keys, vec![b'W']);
}
