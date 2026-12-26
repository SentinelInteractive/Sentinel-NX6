//! The settings menu over the game: toggled with F10, driven by a pad's
//! d-pad or left stick, A and B and the shoulders, or by the keyboard's
//! arrows, Enter, Escape, Tab and the page keys (`crate::modules::gameinput`
//! gives the buttons held at each of its polls). While it is open, and
//! until everything is let go after it closes, the title is given no pad
//! or keyboard input. Drawn by `sentinel_gpu::overlay`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use sentinel_game::settings::{Page, Target, When};
use sentinel_gpu::overlay::{self, Band, Panel, Row, Span, Tone};
use sentinel_plugin_host::HostState;
use sentinel_plugin_host::commands::{
    CommandBrowser, ConsoleEditError, ConsoleEditor, ConsoleEditorLimits, ConsoleExecutionService,
    ConsoleExecutionStatus, ConsoleHistoryEntry, DispatchStatus, MAX_CONSOLE_HISTORY_BYTES,
    MAX_CONSOLE_HISTORY_ENTRIES, MAX_CONSOLE_OUTPUT_BYTES, OutputKind,
};

use super::{Pick, QUEUED, State, file, save, state};

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
pub const TOGGLE: u32 = 0x100;
/// Not the menu's: F7 switches the `first_person` option, menu open or not.
pub const FIRST_PERSON: u32 = 0x200;
/// Tab switches from command browsing to the text console on the same F10 page.
pub const CONSOLE: u32 = 0x400;

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
/// A direction held repeats after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);

const COLUMNS: u16 = 76;
/// Options shown at once; the list scrolls past them.
const VISIBLE: usize = 14;
const LABEL_AT: u16 = 2;
const VALUE_AT: u16 = 34;
const WHEN_AT: u16 = 60;
/// Rows of the selected option's description.
const ABOUT_ROWS: usize = 2;
/// Rows of when its change takes effect.
const EFFECT_ROWS: usize = 2;
const HELP_ROWS: usize = VISIBLE + ABOUT_ROWS + EFFECT_ROWS + 1;
const CONSOLE_WIDTH: usize = 68;
const CONSOLE_VISIBLE_ROWS: usize = 18;

/// The exact stderr lines the trainer profile's evidence uses. None of them
/// carries typed text: the demonstration correlates these fixed markers with
/// the game-side records, and rejects a run that shows the ordinary menu or
/// loses focus.
const CONSOLE_OPENED: &str = "rph6 console opened";
const CONSOLE_CLOSED: &str = "rph6 console closed";
const CONSOLE_SUBMIT_TRAINER: &str = "rph6 console submit command=rphload target=trainer";
const CONSOLE_REFUSED_TRAINER: &str = "rph6 console refused command=rphload target=trainer";
const FOCUS_LOST: &str = "rph6 focus lost";
const MENU_OPENED: &str = "rph6 menu opened";

/// Whether the trainer profile owns the console (the facade's trainer binding).
fn trainer_bound() -> bool {
    sentinel_plugin_host::facade::trainer_console_bound()
}

/// One evidence line, once per actual transition.
fn announce(line: &'static str) {
    eprintln!("{line}");
    #[cfg(test)]
    evidence::record(line);
}

/// What this process announced, for the offline harness.
#[cfg(test)]
mod evidence {
    use std::sync::{Mutex, MutexGuard};

    static LINES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

    pub(crate) fn record(line: &'static str) {
        lines().push(line);
    }

    pub(crate) fn take() -> Vec<&'static str> {
        std::mem::take(&mut *lines())
    }

    fn lines() -> MutexGuard<'static, Vec<&'static str>> {
        LINES.lock().unwrap_or_else(|error| error.into_inner())
    }
}

fn console_editor() -> ConsoleEditor {
    ConsoleEditor::with_limits(ConsoleEditorLimits {
        width: CONSOLE_WIDTH,
        ..ConsoleEditorLimits::default()
    })
    .expect("the built-in console editor limits are valid")
}

pub(super) struct Menu {
    open: bool,
    page: usize,
    /// Per page: the option the cursor is on and the first one shown.
    cursor: [usize; 2],
    top: [usize; 2],
    /// While a value is being chosen: its index in the option's picks
    /// (0 the default).
    edit: Option<usize>,
    /// What was held at the last poll.
    held: u32,
    /// The direction repeating and when it repeats next.
    repeat: Option<(u32, Instant)>,
    /// Closed, and the title gets nothing until all is let go.
    swallow: bool,
    /// Input polling is suspended until the title window regains focus.
    focus_lost: bool,
    /// A line for the next panel (a refused change).
    note: Option<String>,
    panel: Option<Panel>,
    command_host: Option<Arc<HostState>>,
    browser: CommandBrowser,
    command_cursor: usize,
    command_top: usize,
    command_help: bool,
    help_top: usize,
    console_mode: bool,
    console_editor: ConsoleEditor,
    console_high_surrogate: Option<u16>,
    console_swallow_tab: bool,
    console_history: VecDeque<ConsoleHistoryEntry>,
    console_history_bytes: usize,
    console_pending: bool,
    console_rx: Option<Receiver<ConsoleHistoryEntry>>,
    console_pending_line: Option<String>,
    /// The text console's state as last published, and logged.
    console_published: bool,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            open: false,
            page: 0,
            cursor: [0; 2],
            top: [0; 2],
            edit: None,
            held: 0,
            repeat: None,
            swallow: false,
            focus_lost: false,
            note: None,
            panel: None,
            command_host: None,
            browser: CommandBrowser::default(),
            command_cursor: 0,
            command_top: 0,
            command_help: false,
            help_top: 0,
            console_mode: false,
            console_editor: console_editor(),
            console_high_surrogate: None,
            console_swallow_tab: false,
            console_history: VecDeque::new(),
            console_history_bytes: 0,
            console_pending: false,
            console_rx: None,
            console_pending_line: None,
            console_published: false,
        }
    }
}

const PAGES: [Page; 2] = [Page::Picture, Page::Untested];
const COMMAND_PAGE: usize = PAGES.len();
const PAGE_COUNT: usize = PAGES.len() + 1;

fn closed_menu_result(open: bool) -> Option<bool> {
    (!open).then_some(false)
}

impl Menu {
    fn pressed(&mut self, held: u32) -> u32 {
        let pressed = held & !self.held;
        self.held = held;
        pressed
    }

    /// Ignore unfocused polls without losing the last known held state. Once
    /// focused, a closed menu keeps swallowing input until every control lets go.
    fn poll_input(&mut self, held: u32, anything: bool) -> Option<u32> {
        if self.focus_lost {
            return None;
        }
        let pressed = self.pressed(held);
        if !self.open && self.consume_closed(anything || held != 0) {
            return None;
        }
        Some(pressed)
    }

    fn lose_focus(&mut self) {
        self.focus_lost = true;
        self.swallow = true;
        if self.open {
            self.close();
        }
    }

    fn regain_focus(&mut self) {
        self.focus_lost = false;
    }

    fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.swallow = false;
        }
        self.open
    }

    fn close(&mut self) {
        self.open = false;
        self.edit = None;
        self.repeat = None;
        self.note = None;
        self.panel = None;
        self.swallow = true;
        self.console_mode = false;
        self.console_high_surrogate = None;
        self.console_swallow_tab = false;
        self.publish_console();
    }

    /// Publishes the text console's state and, in the trainer profile, the one
    /// evidence line a real transition deserves. The closed state it starts in
    /// is never announced.
    fn publish_console(&mut self) {
        let open = self.open && self.page == COMMAND_PAGE && self.console_mode;
        sentinel_plugin_host::commands::console_io::publish_open(open);
        if open == self.console_published {
            return;
        }
        self.console_published = open;
        if trainer_bound() {
            announce(if open { CONSOLE_OPENED } else { CONSOLE_CLOSED });
        }
    }

    fn consume_closed(&mut self, anything: bool) -> bool {
        if self.swallow && anything {
            return true;
        }
        self.swallow = false;
        false
    }

    fn changed_panel(&mut self, panel: Panel) -> Option<Panel> {
        if self.panel.as_ref() == Some(&panel) {
            return None;
        }
        self.panel = Some(panel.clone());
        Some(panel)
    }

    fn refresh_commands(&mut self) {
        let owners = self.command_host.as_ref().map_or_else(Vec::new, |host| {
            let owner = host.commands.owner();
            vec![(
                owner,
                format!(
                    "Native plugin (owner {}, session {})",
                    owner.owner_id(),
                    owner.session_id()
                ),
            )]
        });
        if self.browser.owners() != owners.as_slice() {
            self.browser.set_owners(owners);
            self.command_cursor = 0;
            self.command_top = 0;
            self.command_help = false;
            self.help_top = 0;
        }
        if let Some(host) = &self.command_host
            && self.browser.owner().is_some()
        {
            let _ = self.browser.refresh(&host.commands);
        }
        if self.browser.selected_name().is_none() {
            self.command_help = false;
            self.help_top = 0;
        }
        let len = if self.browser.owner().is_some() {
            self.browser.page().commands.len()
        } else {
            self.browser.owners().len()
        };
        self.command_cursor = self.command_cursor.min(len.saturating_sub(1));
        self.keep_command_visible();
        if self.command_help {
            self.help_top = self
                .help_top
                .min(help_lines(&self.browser).len().saturating_sub(HELP_ROWS));
        }
    }

    fn keep_command_visible(&mut self) {
        let len = if self.browser.owner().is_some() {
            self.browser.page().commands.len()
        } else {
            self.browser.owners().len()
        };
        self.command_top = self.command_top.min(len.saturating_sub(VISIBLE));
        if self.command_cursor < self.command_top {
            self.command_top = self.command_cursor;
        } else if self.command_cursor >= self.command_top + VISIBLE {
            self.command_top = self.command_cursor + 1 - VISIBLE;
        }
    }

    fn command_action(&mut self, act: u32) -> bool {
        if act & LEFT != 0 {
            self.page = (self.page + PAGE_COUNT - 1) % PAGE_COUNT;
            self.console_mode = false;
            self.console_high_surrogate = None;
            self.console_swallow_tab = false;
        } else if act & RIGHT != 0 {
            self.page = (self.page + 1) % PAGE_COUNT;
            self.console_mode = false;
            self.console_high_surrogate = None;
            self.console_swallow_tab = false;
        } else if act & CONSOLE != 0 {
            self.console_mode = true;
            self.console_high_surrogate = None;
            self.console_swallow_tab = true;
        } else if self.command_help {
            if act & UP != 0 {
                self.help_top = self.help_top.saturating_sub(1);
            } else if act & DOWN != 0 {
                let last = help_lines(&self.browser).len().saturating_sub(HELP_ROWS);
                self.help_top = (self.help_top + 1).min(last);
            } else if act & PREV_PAGE != 0 {
                self.help_top = self.help_top.saturating_sub(HELP_ROWS);
            } else if act & NEXT_PAGE != 0 {
                let last = help_lines(&self.browser).len().saturating_sub(HELP_ROWS);
                self.help_top = (self.help_top + HELP_ROWS).min(last);
            } else if act & BACK != 0 {
                self.command_help = false;
                self.help_top = 0;
            }
        } else {
            let len = if self.browser.owner().is_some() {
                self.browser.page().commands.len()
            } else {
                self.browser.owners().len()
            };
            if act & UP != 0 && len > 0 {
                self.command_cursor = (self.command_cursor + len - 1) % len;
            } else if act & DOWN != 0 && len > 0 {
                self.command_cursor = (self.command_cursor + 1) % len;
            } else if act & (PREV_PAGE | NEXT_PAGE) != 0 {
                if self.browser.owner().is_some() {
                    if let Some(host) = &self.command_host {
                        let first = self
                            .browser
                            .page()
                            .commands
                            .first()
                            .map(|command| command.handle);
                        if act & PREV_PAGE != 0 {
                            let _ = self.browser.previous_page(&host.commands);
                        } else {
                            let _ = self.browser.next_page(&host.commands);
                        }
                        let next = self
                            .browser
                            .page()
                            .commands
                            .first()
                            .map(|command| command.handle);
                        if first != next {
                            self.command_cursor = 0;
                            self.command_top = 0;
                        }
                    }
                } else if act & PREV_PAGE != 0 {
                    self.page = (self.page + PAGE_COUNT - 1) % PAGE_COUNT;
                } else {
                    self.page = (self.page + 1) % PAGE_COUNT;
                }
            } else if act & CONFIRM != 0 {
                if self.browser.owner().is_none() {
                    if let Some((owner, _)) = self.browser.owners().get(self.command_cursor) {
                        self.browser.select_owner(*owner);
                        self.command_cursor = 0;
                        self.command_top = 0;
                    }
                    self.refresh_commands();
                } else if let Some(host) = &self.command_host
                    && let Some(command) = self.browser.page().commands.get(self.command_cursor)
                {
                    let name = command.name.clone();
                    self.command_help = self.browser.select_name(&host.commands, &name).is_ok();
                    self.help_top = 0;
                }
            } else if act & BACK != 0 {
                return true;
            }
            self.keep_command_visible();
        }
        false
    }

    fn poll_console(&mut self) {
        let mut received = Vec::new();
        let mut disconnected = false;
        if let Some(receiver) = &self.console_rx {
            loop {
                match receiver.try_recv() {
                    Ok(entry) => received.push(entry),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected || !received.is_empty() {
            self.console_rx = None;
        }
        if !received.is_empty() {
            self.console_pending = false;
            self.console_pending_line = None;
            for entry in received {
                self.push_console_history(entry);
            }
        } else if disconnected && self.console_pending {
            self.console_pending = false;
            let request = self.console_pending_line.take().unwrap_or_default();
            self.push_console_history(local_console_error(
                request,
                DispatchStatus::BadState,
                "The command caller stopped before returning a result.",
            ));
        }
    }

    fn console_suppresses_keyboard_menu_keys(&self) -> bool {
        self.open && self.page == COMMAND_PAGE && (self.console_mode || self.console_swallow_tab)
    }

    fn console_key_up(&mut self, vk: u32) {
        if vk == 0x09 {
            self.console_swallow_tab = false;
        }
    }

    fn leave_console_with_tab(&mut self) {
        self.console_mode = false;
        self.console_high_surrogate = None;
        self.console_swallow_tab = true;
        self.publish_console();
    }

    fn can_submit_console(&self) -> bool {
        !self.console_pending
    }

    /// Returns a request only for an initial Enter key-down. Repeats remain
    /// consumed by the console but cannot submit the same line again.
    fn console_enter_key(&mut self, repeat: bool) -> (bool, Option<String>) {
        if repeat {
            return (false, None);
        }
        match self.console_editor.enter() {
            Ok(request) => (true, request),
            Err(ConsoleEditError::InvalidRequest) => {
                let request = self.console_editor.text().to_owned();
                self.push_console_history(local_console_error(
                    request,
                    DispatchStatus::InvalidInput,
                    "Invalid command line.",
                ));
                (true, None)
            }
            Err(_) => (false, None),
        }
    }

    fn push_console_history(&mut self, mut entry: ConsoleHistoryEntry) {
        entry.request = bounded_console_text(&entry.request, 4161);
        entry.output = bounded_console_text(&entry.output, 4096);
        entry.diagnostic = bounded_console_text(&entry.diagnostic, 512);
        let cost = console_entry_bytes(&entry);
        while self.console_history.len() >= MAX_CONSOLE_HISTORY_ENTRIES
            || self.console_history_bytes.saturating_add(cost) > MAX_CONSOLE_HISTORY_BYTES
        {
            let Some(old) = self.console_history.pop_front() else {
                break;
            };
            self.console_history_bytes = self
                .console_history_bytes
                .saturating_sub(console_entry_bytes(&old));
        }
        self.console_history_bytes = self.console_history_bytes.saturating_add(cost);
        self.console_history.push_back(entry);
    }
}

/// The options of page `page`, by index into the state's.
fn on_page(s: &State, page: usize) -> Vec<usize> {
    (0..s.opts.len())
        .filter(|&i| s.opts[i].def.page == PAGES[page])
        .collect()
}

/// Where `pick` stands in an option's picks: the default first.
fn index(pick: Pick) -> usize {
    pick.map_or(0, |i| i + 1)
}

fn pick(index: usize) -> Pick {
    index.checked_sub(1)
}

/// Whether the menu is shown (mouse and keyboard lets the mouse go while it is).
pub fn is_open() -> bool {
    state().as_ref().is_some_and(|s| s.menu.open)
}

/// Whether the text editor, rather than the title, owns committed characters.
pub fn console_text_input_active() -> bool {
    state()
        .as_ref()
        .is_some_and(|s| s.menu.open && s.menu.page == COMMAND_PAGE && s.menu.console_mode)
}

/// Keep a Tab release used to leave text entry from reopening the editor via
/// the polled-key menu path.
pub fn console_suppresses_keyboard_menu_keys() -> bool {
    state()
        .as_ref()
        .is_some_and(|s| s.menu.console_suppresses_keyboard_menu_keys())
}

pub fn console_key_up(vk: u32) {
    if let Some(s) = state().as_mut() {
        s.menu.console_key_up(vk);
    }
}

/// Routes one HWND virtual-key down to the F10 console editor. `repeat` is the
/// Win32 previous-key-state bit; Enter submits only on its initial key-down.
pub fn console_key_down(vk: u32, repeat: bool) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if !(s.menu.open && s.menu.page == COMMAND_PAGE) {
        return false;
    }
    if !s.menu.console_mode {
        if vk != 0x09 || repeat || s.menu.console_swallow_tab {
            return false;
        }
        // A short Tab tap may begin and end between GameInput polls.
        s.menu.command_action(CONSOLE);
        show(s);
        return true;
    }
    s.menu.console_high_surrogate = None;
    let changed = match vk {
        0x79 => true, // VK_F10 remains owned by the existing menu input path.
        0x25 => s.menu.console_editor.left(),
        0x27 => s.menu.console_editor.right(),
        0x24 => s.menu.console_editor.home(),
        0x23 => s.menu.console_editor.end(),
        0x08 => s.menu.console_editor.backspace(),
        0x2e => s.menu.console_editor.delete(),
        0x26 => s.menu.console_editor.history_up(),
        0x28 => s.menu.console_editor.history_down(),
        0x09 => {
            if !repeat && !s.menu.console_swallow_tab {
                s.menu.leave_console_with_tab();
            }
            true
        }
        0x0d => {
            let (changed, request) = s.menu.console_enter_key(repeat);
            if let Some(request) = request {
                submit_console(s, request);
            }
            changed
        }
        0x1b => {
            close(s);
            true
        }
        _ => false,
    };
    if changed && s.menu.open {
        show(s);
    }
    // Every key-down reaches this HWND route while the text console owns focus,
    // including keys with no editor action, so none can leak to the title.
    true
}

/// Accepts one committed UTF-16 code unit from WM_CHAR. Composition and
/// clipboard messages are not handled by this route.
pub fn console_char_input(unit: u16) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if !(s.menu.open && s.menu.page == COMMAND_PAGE && s.menu.console_mode) {
        return false;
    }
    // Tab belongs to the mode switch; paste/IME use console_insert_text.
    if unit == 0x09 {
        s.menu.console_high_surrogate = None;
        return true;
    }
    if let Some(ch) = decode_utf16(&mut s.menu.console_high_surrogate, unit) {
        let mut encoded = [0; 4];
        let text = ch.encode_utf8(&mut encoded);
        let _ = s.menu.console_editor.insert(text);
        show(s);
    }
    true
}

/// Focus loss closes the F10 page, discards a partial UTF-16 pair, and lets
/// the input module release capture. The menu's normal held-until-release path
/// remains in effect when focus returns.
pub fn window_lost_focus() {
    crate::modules::gameinput::focus_lost();
    let mut guard = state();
    if let Some(s) = guard.as_mut() {
        let was_open = s.menu.open;
        let already_lost = s.menu.focus_lost;
        if !already_lost && trainer_bound() {
            announce(FOCUS_LOST);
        }
        s.menu.lose_focus();
        if was_open {
            overlay::hide();
            crate::modules::gameinput::menu_capture_transition(false);
        }
    }
}

/// Resume menu input after the title window regains focus. The closed-menu
/// release swallow remains active until the first all-controls-up poll.
pub fn window_gained_focus() {
    if let Some(s) = state().as_mut() {
        s.menu.regain_focus();
    }
}

fn submit_console(s: &mut State, request: String) {
    if console_builtin(&mut s.menu, &request) {
        return;
    }
    if !s.menu.can_submit_console() {
        let _ = s.menu.console_editor.insert(&request);
        s.menu.push_console_history(local_console_error(
            request,
            DispatchStatus::Busy,
            "Wait for the current command before submitting another line.",
        ));
        return;
    }
    let Some(owner) = s.menu.browser.owner() else {
        s.menu.push_console_history(local_console_error(
            request,
            DispatchStatus::WrongOwner,
            "Select a command owner before running commands.",
        ));
        return;
    };
    let Some(host) = s.menu.command_host.as_ref().cloned() else {
        s.menu.push_console_history(local_console_error(
            request,
            DispatchStatus::Closed,
            "The command owner is no longer available.",
        ));
        return;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let submitted = request.clone();
    let task = std::thread::Builder::new()
        .name("sentinel-console-command".to_owned())
        .spawn(move || {
            let mut service = ConsoleExecutionService::new(owner, MAX_CONSOLE_OUTPUT_BYTES);
            service.submit_line(&submitted);
            service.run_pending(&host.commands);
            if let Some(entry) = service.history().last().cloned() {
                let _ = tx.send(entry);
            }
        });
    match task {
        Ok(_) => {
            s.menu.console_pending = true;
            s.menu.console_pending_line = Some(request);
            s.menu.console_rx = Some(rx);
        }
        Err(_) => s.menu.push_console_history(local_console_error(
            request,
            DispatchStatus::BadState,
            "The command could not be started.",
        )),
    }
}

fn console_success(request: String, output: String) -> ConsoleHistoryEntry {
    ConsoleHistoryEntry {
        request,
        status: ConsoleExecutionStatus::Success,
        dispatch_status: Some(DispatchStatus::Ok),
        output,
        diagnostic: String::new(),
    }
}

fn console_builtin(menu: &mut Menu, request: &str) -> bool {
    let Ok((name, tail, _)) = sentinel_plugin_host::commands::split_request(request.as_bytes())
    else {
        return false;
    };
    use sentinel_plugin_host::facade;
    if facade::enabled() {
        let args = std::str::from_utf8(tail).expect("validated request");
        let trainer_load = name == "rphload" && args.split_ascii_whitespace().eq(["trainer"]) && trainer_bound();
        // The mailbox logs acceptance during dispatch. Log the attempt first,
        // without exposing arbitrary console text.
        if trainer_load {
            announce(CONSOLE_SUBMIT_TRAINER);
        }
        if let Some(result) = facade::lifecycle_console(name, args)
            .or_else(|| trainer_load.then_some(Err("The trainer console is unavailable.")))
        {
            if trainer_load && result.is_err() {
                announce(CONSOLE_REFUSED_TRAINER);
            }
            let entry = match result {
                Ok(output) => console_success(request.to_owned(), output),
                Err(reason) => local_console_error(request.to_owned(), DispatchStatus::BadState, reason),
            };
            menu.push_console_history(entry);
            return true;
        }
    }
    if matches!(name, "rphnotify" | "rphfault") && facade::enabled() {
        let entry = if !tail.iter().all(u8::is_ascii_whitespace) {
            local_console_error(request.to_owned(), DispatchStatus::InvalidInput, "No arguments expected.")
        } else {
            let queued = facade::submit_controls(name == "rphfault");
            match queued {
                Ok(()) => console_success(request.to_owned(), "Queued for the controls plugin.".into()),
                Err(reason) => local_console_error(request.to_owned(), DispatchStatus::BadState, reason),
            }
        };
        menu.push_console_history(entry);
        return true;
    }
    if matches!(name, "clear" | "history") && !tail.iter().all(|byte| matches!(byte, b' ' | b'\t'))
    {
        menu.push_console_history(local_console_error(
            request.to_owned(),
            DispatchStatus::InvalidInput,
            &format!("Usage: {name} (takes no arguments)."),
        ));
        return true;
    }
    match name {
        "clear" => {
            menu.console_history.clear();
            menu.console_history_bytes = 0;
        }
        "history" => {
            let mut output = String::new();
            for entry in &menu.console_history {
                if !entry.request.is_empty() {
                    let line = format!("{}\n", entry.request);
                    if output.len() + line.len() > MAX_CONSOLE_OUTPUT_BYTES { break; }
                    output.push_str(&line);
                }
            }
            menu.push_console_history(console_success(request.to_owned(), output));
        }
        "help" if menu.browser.owner().is_none()
            && tail.iter().all(|byte| matches!(byte, b' ' | b'\t')) => menu.push_console_history(console_success(
            request.to_owned(),
            "help [command] | list | describe <command> | clear | history\nSelect a command owner to discover and run declared typed text commands.".to_owned(),
        )),
        "help" | "list" | "describe" if menu.browser.owner().is_none() => {
            use sentinel_plugin_host::commands::UI_BUILTINS;
            let tail = std::str::from_utf8(tail).expect("split_request validates UTF-8");
            let words: Vec<_> = tail.split_ascii_whitespace().collect();
            let output = if name == "list" && words.is_empty() {
                let mut builtins: Vec<_> = UI_BUILTINS.iter().collect();
                builtins.sort_by_key(|builtin| builtin.name);
                let mut output: String = builtins.iter().map(|builtin| format!("{}  {}\n", builtin.name, builtin.summary)).collect();
                if !menu.browser.owners().is_empty() {
                    output.push_str("Select a command owner to list its declared commands.\n");
                }
                output
            } else if name == "list" || words.len() != 1 {
                menu.push_console_history(local_console_error(
                    request.to_owned(), DispatchStatus::InvalidInput,
                    if name == "list" { "The list command takes no arguments." } else { "Expected one command name." },
                ));
                return true;
            } else if let Some(builtin) = UI_BUILTINS.iter().find(|builtin| builtin.name == words[0]) {
                format!("{}\n{}\nUsage: {}\n{}\n", builtin.name, builtin.summary, builtin.usage,
                    if builtin.menu_local { "Menu-local builtin: the console UI handles this without running a command callback." }
                    else { "Host builtin: runs no command callback." })
            } else {
                return false;
            };
            menu.push_console_history(console_success(request.to_owned(), output));
        }
        _ => return false,
    }
    true
}

/// Bulk committed text from the shared paste/IME dispatcher. The editor rejects
/// the entire insertion if it exceeds the remaining UTF-8 budget or grammar.
pub fn console_insert_text(text: &str) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if !(s.menu.open && s.menu.page == COMMAND_PAGE && s.menu.console_mode) {
        return false;
    }
    s.menu.console_high_surrogate = None;
    if let Err(error) = s.menu.console_editor.insert(text) {
        s.menu.push_console_history(local_console_error(
            String::new(),
            DispatchStatus::InvalidInput,
            &format!("Text insertion rejected: {error:?}"),
        ));
    }
    show(s);
    true
}

/// The one way the text console takes focus: command page, console mode, the
/// command list refreshed and the mouse handed over. Queued `Open(true)`
/// requests and the trainer profile's plain F4 both end here.
fn focus_console(s: &mut State) {
    let was_open = s.menu.open;
    s.menu.edit = None;
    s.menu.note = None;
    s.menu.repeat = None;
    s.menu.open = true;
    s.menu.page = COMMAND_PAGE;
    s.menu.console_mode = true;
    // A poll may already have sampled this press: apply no fresh menu actions.
    s.menu.swallow = true;
    s.menu.refresh_commands();
    if !was_open {
        crate::modules::gameinput::menu_capture_transition(true);
    }
    show(s);
}

/// The trainer profile's plain F4: an immediately taken console focus through
/// the same path. False when the menu has lost the window's focus.
pub fn console_open_shortcut() -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if s.menu.focus_lost {
        return false;
    }
    focus_console(s);
    true
}

fn service_console_requests(s: &mut State) {
    use sentinel_plugin_host::commands::console_io::{self, ConsoleRequest};
    for result in sentinel_plugin_host::facade::drain_lifecycle_results() {
        s.menu.push_console_history(console_success(String::new(), result.to_string()));
    }
    for request in console_io::drain() {
        match request {
            ConsoleRequest::Print(text) => s
                .menu
                .push_console_history(console_success(String::new(), text)),
            ConsoleRequest::Open(true) if !s.menu.focus_lost => focus_console(s),
            ConsoleRequest::Open(false) => close(s),
            ConsoleRequest::Open(true) => {}
        }
    }
}

fn local_console_error(
    request: String,
    status: DispatchStatus,
    diagnostic: &str,
) -> ConsoleHistoryEntry {
    let state = match status {
        DispatchStatus::Closed => ConsoleExecutionStatus::Closed,
        DispatchStatus::WrongOwner => ConsoleExecutionStatus::StaleOwner,
        _ => ConsoleExecutionStatus::Failure,
    };
    ConsoleHistoryEntry {
        request,
        status: state,
        dispatch_status: Some(status),
        output: String::new(),
        diagnostic: diagnostic.to_owned(),
    }
}

fn bounded_console_text(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn console_entry_bytes(entry: &ConsoleHistoryEntry) -> usize {
    entry.request.len() + entry.output.len() + entry.diagnostic.len()
}

fn decode_utf16(high: &mut Option<u16>, unit: u16) -> Option<char> {
    match unit {
        0xD800..=0xDBFF => {
            *high = Some(unit);
            None
        }
        0xDC00..=0xDFFF => {
            let first = high.take()?;
            char::from_u32(0x10000 + ((u32::from(first) - 0xD800) << 10) + u32::from(unit) - 0xDC00)
        }
        _ => {
            *high = None;
            char::from_u32(u32::from(unit))
        }
    }
}

fn console_action(s: &mut State, act: u32) {
    if act & CONSOLE != 0 {
        s.menu.console_mode = false;
        s.menu.console_high_surrogate = None;
        return;
    }
    if act & (LEFT | RIGHT) != 0 {
        s.menu.command_action(act);
        return;
    }
    if act & BACK != 0 {
        close(s);
        return;
    }
    if act & UP != 0 {
        s.menu.console_editor.history_up();
    } else if act & DOWN != 0 {
        s.menu.console_editor.history_down();
    } else if act & CONFIRM != 0 {
        let (_, request) = s.menu.console_enter_key(false);
        if let Some(request) = request {
            submit_console(s, request);
        }
    }
}

/// Supplies discovery from an already-loaded native plugin, or withdraws it before stop.
/// Browsing never loads a plugin or invokes a command handler.
pub fn set_command_host(host: Option<Arc<HostState>>) {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return;
    };
    s.menu.command_host = host;
    s.menu.refresh_commands();
    if s.menu.open && s.menu.page == COMMAND_PAGE {
        show(s);
    }
}

/// The menu's share of a poll of the input: `held`, the actions held now,
/// and whether anything at all is pressed. True if the title is to get no
/// input from this poll.
pub fn input(held: u32, anything: bool) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    // A worker may outlive the menu or its page. Keep collecting its result
    // before deciding whether this poll can drive menu input.
    s.menu.poll_console();
    service_console_requests(s);
    if s.menu.open && s.menu.swallow {
        s.menu.held = held;
        s.menu.swallow = false;
        show(s);
        return true;
    }
    let Some(pressed) = s.menu.poll_input(held, anything) else {
        return true;
    };
    if pressed & FIRST_PERSON != 0
        && let Some(o) = s
            .opts
            .iter()
            .position(|o| o.def.target == Target::FirstPerson)
    {
        // Its choices are off, on.
        change(s, o, Some(usize::from(!crate::firstperson::on())));
        if s.menu.open {
            show(s);
        }
    }
    if pressed & TOGGLE != 0 {
        let was_open = s.menu.open;
        if s.menu.toggle() {
            if !was_open && trainer_bound() {
                announce(MENU_OPENED);
            }
            if s.menu.page == COMMAND_PAGE {
                s.menu.refresh_commands();
            }
            show(s);
        } else {
            overlay::hide();
        }
        if was_open != s.menu.open {
            crate::modules::gameinput::menu_capture_transition(s.menu.open);
        }
        return true;
    }
    // A release swallow is handled above by `poll_input`; once it clears, a
    // closed menu must return ownership to the title without running actions.
    if let Some(answer) = closed_menu_result(s.menu.open) {
        return answer;
    }
    if s.menu.page == COMMAND_PAGE {
        s.menu.refresh_commands();
    }
    let now = Instant::now();
    let mut act = pressed;
    match s.menu.repeat {
        _ if pressed & DIRECTIONS != 0 => {
            let d = pressed & DIRECTIONS;
            s.menu.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => s.menu.repeat = None,
        Some((d, at)) if now >= at => {
            act |= d;
            s.menu.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 {
        let was_command_page = s.menu.page == COMMAND_PAGE;
        act_on(s, act);
        if s.menu.open && s.menu.page == COMMAND_PAGE && !was_command_page {
            s.menu.refresh_commands();
        }
    }
    if s.menu.open && (act != 0 || s.menu.page == COMMAND_PAGE) {
        show(s);
    }
    true
}

fn close(s: &mut State) {
    let was_open = s.menu.open;
    s.menu.close();
    overlay::hide();
    if was_open {
        crate::modules::gameinput::menu_capture_transition(false);
    }
}

fn act_on(s: &mut State, act: u32) {
    if s.menu.page == COMMAND_PAGE {
        if s.menu.console_mode {
            console_action(s, act);
            return;
        }
        if s.menu.command_action(act) {
            close(s);
        }
        return;
    }
    let page = s.menu.page;
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let Some(&o) = list.get(at) else { return };
    s.menu.note = None;
    if let Some(e) = s.menu.edit {
        let n = s.opts[o].def.choices.len() + 1;
        if act & (UP | LEFT) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            change(s, o, pick(e));
        } else if act & BACK != 0 {
            s.menu.edit = None;
        }
        return;
    }
    if act & UP != 0 {
        s.menu.cursor[page] = (at + list.len() - 1) % list.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[page] = (at + 1) % list.len();
    } else if act & (LEFT | PREV_PAGE) != 0 {
        s.menu.page = (page + PAGE_COUNT - 1) % PAGE_COUNT;
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (page + 1) % PAGE_COUNT;
    } else if act & CONFIRM != 0 {
        match s.opts[o].env.as_ref().map(|(_, var, _)| *var) {
            Some(var) => {
                s.menu.note = Some(sentinel_core::i18n::format(
                    "menu.note.fixed_by_env",
                    &[&var],
                ));
            }
            None => s.menu.edit = Some(index(s.opts[o].wanted)),
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    // The cursor's row stays in view.
    let page = s.menu.page;
    let Some(&at) = s.menu.cursor.get(page) else {
        return;
    };
    let top = &mut s.menu.top[page];
    if at < *top {
        *top = at;
    } else if at >= *top + VISIBLE {
        *top = at + 1 - VISIBLE;
    }
}

/// The file's value of option `o` becomes `to`: written to the file at
/// once, and given to the title at once or at the next start.
fn change(s: &mut State, o: usize, to: Pick) {
    let opt = &mut s.opts[o];
    if opt.wanted == to {
        return;
    }
    let (was, def) = (opt.text(opt.wanted), opt.def);
    opt.wanted = to;
    let text = to.map_or("default", |i| def.choices[i].text);
    s.file.set(def.key, text, def.page);
    let saved = match save(&s.path, &s.file.text()) {
        Ok(()) => format!("written to {}", s.path.display()),
        Err(e) => format!("not written to {} ({e})", s.path.display()),
    };
    let opt = &mut s.opts[o];
    let when = match opt.when(s.live) {
        w @ (When::Now | When::Reset) if !def.target.in_block() => {
            opt.running = to;
            super::ours(def.target, to.map(|i| def.choices[i].value));
            if w == When::Now {
                "at once, by the layer"
            } else {
                "at the title's frame reset, which the layer asks for"
            }
            .to_owned()
        }
        w @ (When::Now | When::Reset) => {
            opt.queued = Some(to);
            QUEUED.store(true, std::sync::atomic::Ordering::Release);
            if w == When::Now {
                "at once"
            } else {
                "at once, by the title's frame reset"
            }
            .to_owned()
        }
        When::Start(why) => format!("at the next start ({why})"),
    };
    println!(
        "settings       menu: {} {} -> {}, {when}; {saved}",
        def.key,
        was,
        opt.text(to)
    );
    if def.target == Target::Upscaler
        && s.live
        && let Some(taa) = s.opts.iter_mut().find(|opt| opt.def.key == "taa")
        && taa.wanted.is_none()
        && taa.running.is_none()
        && taa.env.is_none()
    {
        taa.queued = Some(None);
        QUEUED.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Words / characters of `text` in lines of at most `width` display columns.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut col = 0usize;
    let mut is_first_word = true;
    for word in text.split_whitespace() {
        let word_w = sentinel_core::i18n::display_width(word);
        let need_space = usize::from(!is_first_word && col > 0);
        if col > 0 && col + need_space + word_w <= width {
            let line = lines.last_mut().expect("one line at least");
            if need_space > 0 {
                line.push(' ');
                col += 1;
            }
            line.push_str(word);
            col += word_w;
        } else if word_w <= width {
            if col > 0 {
                lines.push(String::new());
            }
            let line = lines.last_mut().expect("one line at least");
            line.push_str(word);
            col = word_w;
        } else {
            // Long CJK run or unspaced token: break on char boundaries by display width.
            if col > 0 && need_space > 0 {
                let first_cw = word
                    .chars()
                    .next()
                    .map_or(1, sentinel_core::i18n::char_width);
                if col + 1 + first_cw <= width {
                    lines.last_mut().expect("one line at least").push(' ');
                    col += 1;
                } else {
                    lines.push(String::new());
                    col = 0;
                }
            }
            for ch in word.chars() {
                let cw = sentinel_core::i18n::char_width(ch);
                if col > 0 && col + cw > width {
                    lines.push(String::new());
                    col = 0;
                }
                lines.last_mut().expect("one line at least").push(ch);
                col += cw;
            }
        }
        is_first_word = false;
    }
    lines
}

fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
    Span {
        column,
        text: text.into(),
        tone,
    }
}

fn row(band: Band, spans: Vec<Span>) -> Row {
    Row { band, spans }
}

fn rule() -> Row {
    row(Band::Rule, Vec::new())
}

fn when_text(when: When) -> (&'static str, Tone) {
    match when {
        When::Now => (sentinel_core::i18n::text("menu.when.now"), Tone::Now),
        When::Reset => (sentinel_core::i18n::text("menu.when.reset"), Tone::Now),
        When::Start(_) => (sentinel_core::i18n::text("menu.when.start"), Tone::Later),
    }
}

fn setting_label(def: &sentinel_game::settings::Setting) -> &str {
    let key = format!("setting.{}.label", def.key);
    sentinel_core::i18n::lookup(&key).unwrap_or(def.label)
}

fn setting_about(def: &sentinel_game::settings::Setting) -> &str {
    let key = format!("setting.{}.about", def.key);
    sentinel_core::i18n::lookup(&key).unwrap_or(def.about)
}

/// The panel for the menu as it stands, shown from the next present.
fn show(s: &mut State) {
    s.menu.publish_console();
    let panel = panel(s);
    if let Some(panel) = s.menu.changed_panel(panel) {
        overlay::show(panel);
    }
}

fn panel(s: &State) -> Panel {
    let page = s.menu.page;
    if page == COMMAND_PAGE {
        return if s.menu.console_mode {
            console_panel(&s.menu)
        } else {
            command_panel(&s.menu)
        };
    }
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let top = s.menu.top[page];
    let mut rows = vec![title(page)];
    let about_page = match PAGES[page] {
        Page::Picture => sentinel_core::i18n::text("menu.page_about.picture"),
        Page::Untested => sentinel_core::i18n::text("menu.page_about.untested"),
    };
    rows.push(row(
        Band::Plain,
        vec![
            span(1, about_page, Tone::Dim),
            span(WHEN_AT + 6, format!("{}/{}", at + 1, list.len()), Tone::Dim),
        ],
    ));
    rows.push(rule());
    for slot in 0..VISIBLE {
        let Some(&o) = list.get(top + slot) else {
            rows.push(row(Band::Plain, Vec::new()));
            continue;
        };
        let opt = &s.opts[o];
        let selected = top + slot == at;
        let label_tone = if selected { Tone::Heading } else { Tone::Text };
        let mut spans = vec![span(LABEL_AT, setting_label(opt.def), label_tone)];
        match (&opt.env, s.menu.edit.filter(|_| selected)) {
            (Some((text, _, _)), _) => {
                spans.push(span(VALUE_AT, text.clone(), Tone::Fixed));
                spans.push(span(
                    WHEN_AT,
                    sentinel_core::i18n::text("menu.when.env"),
                    Tone::Fixed,
                ));
            }
            (None, Some(e)) => {
                spans.push(span(
                    VALUE_AT,
                    format!("< {} >", opt.display_text(pick(e))),
                    Tone::Value,
                ));
                let (w, t) = when_text(opt.when(s.live));
                spans.push(span(WHEN_AT, w, t));
            }
            (None, None) => {
                spans.push(span(VALUE_AT, opt.display_text(opt.wanted), Tone::Value));
                let (w, t) = when_text(opt.when(s.live));
                spans.push(span(WHEN_AT, w, t));
            }
        }
        rows.push(row(
            if selected {
                Band::Selected
            } else {
                Band::Plain
            },
            spans,
        ));
    }
    rows.push(rule());
    let selected = list.get(at).map(|&o| &s.opts[o]);
    let mut about = selected.map_or_else(Vec::new, |o| {
        wrap(setting_about(o.def), (COLUMNS - 2) as usize)
    });
    about.resize(ABOUT_ROWS, String::new());
    for line in about.into_iter().take(ABOUT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
    }
    let (effect, effect_tone, state_line) = match selected {
        Some(o) => match &o.env {
            Some((text, var, _)) => (
                sentinel_core::i18n::format("menu.effect.env", &[&var, text]),
                Tone::Fixed,
                String::new(),
            ),
            _ => {
                let when = o.when(s.live);
                let tone = if matches!(when, When::Now | When::Reset) {
                    Tone::Now
                } else {
                    Tone::Later
                };
                let running = if o.wanted != o.running && !matches!(when, When::Now | When::Reset) {
                    sentinel_core::i18n::format(
                        "menu.status.this_run",
                        &[&o.display_text(o.running)],
                    )
                } else {
                    super::ours_status(o.def.target)
                };
                (file::when_localized(when), tone, running)
            }
        },
        None => (String::new(), Tone::Dim, String::new()),
    };
    let mut effect = wrap(&effect, (COLUMNS - 2) as usize);
    effect.resize(EFFECT_ROWS, String::new());
    for line in effect.into_iter().take(EFFECT_ROWS) {
        rows.push(row(Band::Plain, vec![span(1, line, effect_tone)]));
    }
    let line = s.menu.note.clone().unwrap_or(state_line);
    rows.push(row(Band::Plain, vec![span(1, line, Tone::Later)]));
    if s.manager.is_none() && selected.is_some_and(|o| o.def.target.in_block()) {
        let last = rows.len() - 1;
        rows[last] = row(
            Band::Plain,
            vec![span(
                1,
                sentinel_core::i18n::text("menu.status.no_hooks"),
                Tone::Fixed,
            )],
        );
    }
    rows.push(rule());
    let hints = if s.menu.edit.is_some() {
        sentinel_core::i18n::text("menu.hints.edit")
    } else {
        sentinel_core::i18n::text("menu.hints.browse")
    };
    rows.push(row(Band::Plain, vec![span(1, hints, Tone::Dim)]));
    Panel {
        columns: COLUMNS,
        rows,
    }
}

fn title(page: usize) -> Row {
    let mut title = vec![span(
        1,
        sentinel_core::i18n::text("menu.title"),
        Tone::Heading,
    )];
    let page_names = [
        sentinel_core::i18n::text("menu.page.picture"),
        sentinel_core::i18n::text("menu.page.untested"),
        sentinel_core::i18n::lookup("menu.page.commands").unwrap_or("Commands"),
    ];
    let tabs_width: u16 = page_names
        .iter()
        .map(|name| sentinel_core::i18n::display_width(name) as u16 + 4)
        .sum();
    let mut column = (COLUMNS - 2).saturating_sub(tabs_width);
    for (i, name) in page_names.iter().enumerate() {
        let tone = if i == page { Tone::Value } else { Tone::Dim };
        let text = if i == page {
            format!("[{name}]")
        } else {
            format!(" {name} ")
        };
        let width = sentinel_core::i18n::display_width(&text) as u16 + 2;
        title.push(span(column, text, tone));
        column += width;
    }
    row(Band::Title, title)
}

fn single_line(text: &str, width: usize) -> String {
    let mut line = String::new();
    let mut column = 0;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() || ch.is_control() {
            space = !line.is_empty();
            continue;
        }
        let columns = sentinel_core::i18n::char_width(ch);
        if column + usize::from(space) + columns > width {
            break;
        }
        if space {
            line.push(' ');
            column += 1;
            space = false;
        }
        line.push(ch);
        column += columns;
    }
    line
}

fn command_panel(menu: &Menu) -> Panel {
    let browser = &menu.browser;
    let caption = browser
        .owners()
        .iter()
        .find(|(owner, _)| Some(*owner) == browser.owner())
        .map_or(
            "Browse metadata, help, or open the text console with Tab.",
            |(_, label)| label.as_str(),
        );
    let mut rows = vec![
        title(COMMAND_PAGE),
        row(Band::Plain, vec![span(1, caption, Tone::Dim)]),
        rule(),
    ];
    if menu.command_help {
        let lines = help_lines(browser);
        for slot in 0..HELP_ROWS {
            let line = lines.get(menu.help_top + slot).cloned().unwrap_or_default();
            rows.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
        }
        rows.push(rule());
        rows.push(row(
            Band::Plain,
            vec![span(
                1,
                "Up/Down scroll   LB/RB page   Left/Right tab   B/Esc back",
                Tone::Dim,
            )],
        ));
    } else {
        for slot in 0..VISIBLE {
            let at = menu.command_top + slot;
            let selected = at == menu.command_cursor;
            let tone = if selected { Tone::Heading } else { Tone::Text };
            let spans = if browser.owner().is_some() {
                browser
                    .page()
                    .commands
                    .get(at)
                    .map_or_else(Vec::new, |command| {
                        vec![
                            span(
                                LABEL_AT,
                                single_line(&command.name, (VALUE_AT - LABEL_AT - 2) as usize),
                                tone,
                            ),
                            span(
                                VALUE_AT,
                                single_line(&command.summary, (COLUMNS - VALUE_AT - 1) as usize),
                                Tone::Dim,
                            ),
                        ]
                    })
            } else {
                browser
                    .owners()
                    .get(at)
                    .map_or_else(Vec::new, |(_, label)| {
                        vec![span(
                            LABEL_AT,
                            single_line(label, (COLUMNS - LABEL_AT - 1) as usize),
                            tone,
                        )]
                    })
            };
            rows.push(row(
                if selected && !spans.is_empty() {
                    Band::Selected
                } else {
                    Band::Plain
                },
                spans,
            ));
        }
        rows.push(rule());
        let summary = if browser.owner().is_some() {
            browser
                .page()
                .commands
                .get(menu.command_cursor)
                .map_or("", |command| command.summary.as_str())
        } else if !browser.owners().is_empty() {
            "Select the loaded plugin's command owner."
        } else {
            ""
        };
        let mut about = wrap(summary, (COLUMNS - 2) as usize);
        about.resize(ABOUT_ROWS, String::new());
        for line in about.into_iter().take(ABOUT_ROWS) {
            rows.push(row(Band::Plain, vec![span(1, line, Tone::Text)]));
        }
        let status = if let Some(error) = browser.error() {
            match error.status {
                DispatchStatus::Loading => "The plugin is still publishing its commands.",
                DispatchStatus::Closed => "This plugin's command owner has closed.",
                _ => error.diagnostic.as_str(),
            }
        } else if browser.owners().is_empty() {
            "No native plugin command owner is available."
        } else if browser.owner().is_some() && browser.page().commands.is_empty() {
            "This owner has no commands to display."
        } else {
            ""
        };
        let mut status = wrap(status, (COLUMNS - 2) as usize);
        status.resize(EFFECT_ROWS, String::new());
        for line in status.into_iter().take(EFFECT_ROWS) {
            rows.push(row(Band::Plain, vec![span(1, line, Tone::Later)]));
        }
        let count = if browser.owner().is_some() {
            browser.page().commands.len()
        } else {
            browser.owners().len()
        };
        let position = if count == 0 {
            0
        } else {
            menu.command_cursor + 1
        };
        rows.push(row(
            Band::Plain,
            vec![span(
                1,
                format!("{position}/{count} on this page"),
                Tone::Dim,
            )],
        ));
        rows.push(rule());
        rows.push(row(
            Band::Plain,
            vec![span(
                1,
                if browser.owner().is_some() {
                    "Up/Down move   A/Enter help   LB/RB page   Left/Right tab   B/Esc close"
                } else {
                    "Up/Down move   A/Enter select owner   Left/Right tab   B/Esc close"
                },
                Tone::Dim,
            )],
        ));
    }
    Panel {
        columns: COLUMNS,
        rows,
    }
}

fn console_panel(menu: &Menu) -> Panel {
    let mut rows = vec![
        title(COMMAND_PAGE),
        row(
            Band::Plain,
            vec![span(
                1,
                "Read-only console. Type help, list, describe, clear, or history.",
                Tone::Dim,
            )],
        ),
        rule(),
    ];
    for (text, tone) in console_visible_lines(menu) {
        rows.push(row(
            Band::Plain,
            vec![span(1, single_line(&text, (COLUMNS - 2) as usize), tone)],
        ));
    }
    for _ in rows.len()..3 + CONSOLE_VISIBLE_ROWS {
        rows.push(row(Band::Plain, Vec::new()));
    }
    rows.push(rule());
    let input = console_input_line(&menu.console_editor);
    rows.push(row(
        Band::Selected,
        vec![span(
            1,
            single_line(&input, (COLUMNS - 2) as usize),
            Tone::Value,
        )],
    ));
    rows.push(row(
        Band::Plain,
        vec![span(
            1,
            "Enter run/retry pending   Up/Down history   Tab browse   Esc close",
            Tone::Dim,
        )],
    ));
    Panel {
        columns: COLUMNS,
        rows,
    }
}

/// Latest console rows, collected backwards and reversed once at the end so
/// each command precedes its output and later output remains below earlier lines.
fn console_visible_lines(menu: &Menu) -> Vec<(String, Tone)> {
    let mut reverse = Vec::with_capacity(CONSOLE_VISIBLE_ROWS);
    if let Some(request) = &menu.console_pending_line {
        reverse.push((format!("> {request}  [pending]"), Tone::Value));
    }
    'history: for entry in menu.console_history.iter().rev() {
        let (label, tone) = match entry.status {
            ConsoleExecutionStatus::Idle => ("Idle", Tone::Dim),
            ConsoleExecutionStatus::Pending => ("Pending", Tone::Value),
            ConsoleExecutionStatus::Success => ("Success", Tone::Now),
            ConsoleExecutionStatus::Failure => ("Failure", Tone::Later),
            ConsoleExecutionStatus::Closed => ("Closed", Tone::Fixed),
            ConsoleExecutionStatus::StaleOwner => ("Stale owner", Tone::Fixed),
        };
        if !entry.diagnostic.is_empty() {
            reverse.push((entry.diagnostic.clone(), Tone::Later));
        }
        for text in entry.output.lines().rev() {
            reverse.push((text.to_owned(), tone));
            if reverse.len() >= CONSOLE_VISIBLE_ROWS {
                break 'history;
            }
        }
        if !entry.request.is_empty() {
            reverse.push((format!("> {}  [{label}]", entry.request), Tone::Heading));
        } else if entry.output.is_empty() && entry.diagnostic.is_empty() {
            reverse.push((String::new(), tone));
        }
        if reverse.len() >= CONSOLE_VISIBLE_ROWS {
            break;
        }
    }
    if reverse.is_empty() {
        reverse.push(("No command results yet.".to_owned(), Tone::Dim));
    }
    reverse.truncate(CONSOLE_VISIBLE_ROWS);
    reverse.reverse();
    reverse
}

/// Keep the caret in a row-width-bounded display-column viewport. The editor's
/// default view is bounded by scalar count, which can exceed panel width for CJK.
fn console_input_line(editor: &ConsoleEditor) -> String {
    let text = editor.text();
    let chars: Vec<char> = text.chars().collect();
    let caret = text[..editor.caret()].chars().count();
    let row_width = (COLUMNS - 2) as usize;
    let text_width = row_width.saturating_sub(2 + 1 + 2); // prompt, caret, and both clip marks
    let left_budget = text_width / 2;
    let right_budget = text_width - left_budget;

    let mut start = caret;
    let mut left_width = 0;
    while start > 0 {
        let width = sentinel_core::i18n::char_width(chars[start - 1]);
        if left_width + width > left_budget {
            break;
        }
        start -= 1;
        left_width += width;
    }

    let mut end = caret;
    let mut right_width = 0;
    while end < chars.len() {
        let width = sentinel_core::i18n::char_width(chars[end]);
        if right_width + width > right_budget {
            break;
        }
        end += 1;
        right_width += width;
    }

    // Spend an unused half (for example, when the caret is at either end) on
    // neighboring text while keeping the total within the panel row width.
    let mut remaining = text_width - left_width - right_width;
    while start > 0 {
        let width = sentinel_core::i18n::char_width(chars[start - 1]);
        if width > remaining {
            break;
        }
        start -= 1;
        remaining -= width;
    }
    while end < chars.len() {
        let width = sentinel_core::i18n::char_width(chars[end]);
        if width > remaining {
            break;
        }
        end += 1;
        remaining -= width;
    }

    let before: String = chars[start..caret].iter().collect();
    let after: String = chars[caret..end].iter().collect();
    let left_mark = if start > 0 { "<" } else { "" };
    let right_mark = if end < chars.len() { ">" } else { "" };
    format!("{left_mark}> {before}|{after}{right_mark}")
}

fn help_lines(browser: &CommandBrowser) -> Vec<String> {
    let Some(help) = browser.help() else {
        return vec!["No command help is available.".to_owned()];
    };
    let text = if help.status == DispatchStatus::Ok && help.output_kind == OutputKind::Text {
        match std::str::from_utf8(&help.bytes) {
            Ok(text) => text,
            Err(_) => "The command help is not valid UTF-8.",
        }
    } else {
        help.diagnostic.as_str()
    };
    text.lines()
        .flat_map(|line| wrap(line, (COLUMNS - 2) as usize))
        .collect()
}

#[cfg(test)]
#[path = "../../tests/console_harness/mod.rs"]
mod console_message_harness;

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    use sentinel_plugin_host::commands::{CommandRegistry, CommandSpec};

    fn panel_text(panel: &Panel) -> String {
        panel
            .rows
            .iter()
            .flat_map(|row| &row.spans)
            .map(|span| span.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn held_toggle_does_not_reopen_and_close_waits_for_release() {
        let mut menu = Menu::default();

        assert_eq!(menu.pressed(TOGGLE), TOGGLE);
        assert!(menu.toggle());
        assert!(menu.open);
        assert_eq!(menu.pressed(TOGGLE), 0);
        assert!(menu.open);

        assert_eq!(menu.pressed(0), 0);
        assert_eq!(menu.pressed(TOGGLE), TOGGLE);
        menu.edit = Some(0);
        menu.repeat = Some((DOWN, Instant::now()));
        menu.note = Some("A setting could not be changed.".to_owned());
        assert!(!menu.toggle());
        assert!(menu.edit.is_none());
        assert!(menu.repeat.is_none());
        assert!(menu.note.is_none());

        assert_eq!(menu.pressed(TOGGLE), 0);
        assert!(menu.consume_closed(true));
        assert!(menu.consume_closed(true));
        assert!(!menu.consume_closed(false));
        assert!(!menu.consume_closed(true));
    }

    #[test]
    fn idle_refresh_removes_retired_help_and_observes_closed_owner() {
        let host = HostState::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let handle = host
            .commands
            .register_typed(
                CommandSpec::new("metadata", "Read the command description."),
                move |_, _| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    0
                },
            )
            .expect("the metadata fixture registers");
        let mut menu = Menu {
            page: COMMAND_PAGE,
            command_host: Some(host.clone()),
            ..Menu::default()
        };
        menu.refresh_commands();
        assert!(menu.browser.owner().is_none());
        menu.command_action(CONFIRM);
        assert_eq!(menu.browser.owner(), Some(host.commands.owner()));
        menu.command_action(CONFIRM);
        assert!(menu.command_help);
        assert!(menu.browser.description().is_some());

        host.commands
            .unregister_scoped(handle)
            .expect("the idle command can retire");
        menu.refresh_commands();
        assert!(!menu.command_help);
        assert!(menu.browser.description().is_none());
        assert!(menu.browser.page().commands.is_empty());

        host.commands.close_owner();
        menu.refresh_commands();
        assert_eq!(
            menu.browser.error().map(|error| error.status),
            Some(DispatchStatus::Closed)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn unchanged_panels_are_retained_until_close() {
        let mut menu = Menu::default();
        let initial = command_panel(&menu);
        assert!(menu.changed_panel(initial).is_some());
        menu.refresh_commands();
        assert!(menu.changed_panel(command_panel(&menu)).is_none());

        menu.close();
        assert!(menu.changed_panel(command_panel(&menu)).is_some());
    }

    #[test]
    fn cursor_stays_on_unchanged_page_and_scroll_clamps_after_retirement() {
        let host = HostState::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for index in 0..21 {
            let observed = calls.clone();
            let handle = host
                .commands
                .register_typed(
                    CommandSpec::new(format!("item{index:02}"), "A command."),
                    move |_, _| {
                        observed.fetch_add(1, Ordering::SeqCst);
                        0
                    },
                )
                .expect("the navigation fixture registers");
            handles.push(handle);
        }
        let mut menu = Menu {
            page: COMMAND_PAGE,
            command_host: Some(host.clone()),
            ..Menu::default()
        };
        menu.refresh_commands();
        menu.command_action(CONFIRM);
        for _ in 0..20 {
            menu.command_action(DOWN);
        }
        assert_eq!(menu.command_cursor, 20);
        assert_eq!(menu.command_top, 7);
        menu.command_action(NEXT_PAGE);
        menu.command_action(PREV_PAGE);
        assert_eq!(menu.command_cursor, 20);
        assert_eq!(menu.command_top, 7);

        for handle in handles.into_iter().skip(5) {
            host.commands
                .unregister_scoped(handle)
                .expect("the idle navigation fixture retires");
        }
        menu.refresh_commands();
        assert_eq!(menu.command_cursor, 4);
        assert_eq!(menu.command_top, 0);
        let panel = command_panel(&menu);
        assert!(panel_text(&panel).contains("item00"));
        assert!(panel_text(&panel).contains("item04"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn command_panel_bounds_summaries_and_renders_states_without_handlers() {
        let calls = Arc::new(AtomicUsize::new(0));
        let host = Arc::new(HostState {
            fibers: Default::default(),
            log_lines: Default::default(),
            commands: CommandRegistry::new_loading(),
            invoker: sentinel_plugin_host::NativeInvokeQueue::new(),
        });
        let mut menu = Menu {
            page: COMMAND_PAGE,
            command_host: Some(host.clone()),
            ..Menu::default()
        };
        menu.refresh_commands();
        assert!(!menu.command_action(CONFIRM));
        let loading = command_panel(&menu);
        assert!(panel_text(&loading).contains("The plugin is still publishing its commands."));

        host.commands
            .publish()
            .expect("the fixture owner publishes");
        menu.refresh_commands();
        let empty = command_panel(&menu);
        assert!(panel_text(&empty).contains("This owner has no commands to display."));
        assert!(panel_text(&empty).contains("0/0 on this page"));

        let observed = calls.clone();
        host.commands
            .register_typed(
                CommandSpec::new(
                    "abcdefghijklmnopqrstuvwxyz0123456789",
                    "A\tbounded\nsummary\r\nwith  spaces. Extra details stay in help.",
                ),
                move |_, _| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    0
                },
            )
            .expect("the long-name fixture registers");
        let observed = calls.clone();
        host.commands
            .register_typed(
                CommandSpec::new("zz_other", "Another command."),
                move |_, _| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    0
                },
            )
            .expect("the second fixture registers");
        menu.refresh_commands();
        let listed = command_panel(&menu);
        let selected = listed
            .rows
            .iter()
            .find(|row| row.band == Band::Selected)
            .expect("the first command row is selected");
        assert_eq!(selected.spans[0].column, 2);
        assert_eq!(selected.spans[0].text, "abcdefghijklmnopqrstuvwxyz0123");
        assert_eq!(selected.spans[1].column, 34);
        assert_eq!(
            selected.spans[1].text,
            "A bounded summary with spaces. Extra deta"
        );
        assert!(panel_text(&listed).contains("Another command."));

        assert!(!menu.command_action(DOWN));
        assert!(!menu.command_action(CONFIRM));
        assert!(panel_text(&command_panel(&menu)).contains("zz_other"));
        assert!(!menu.command_action(BACK));
        assert!(!menu.command_action(UP));
        assert!(!menu.command_action(CONFIRM));
        assert!(panel_text(&command_panel(&menu)).contains("abcdefghijklmnopqrstuvwxyz0123456789"));

        host.commands.close_owner();
        menu.refresh_commands();
        let closed = command_panel(&menu);
        assert!(panel_text(&closed).contains("This plugin's command owner has closed."));
        assert!(!panel_text(&closed).contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn console_is_exclusive_with_browser_and_renders_bounded_input_and_states() {
        let mut menu = Menu {
            page: COMMAND_PAGE,
            console_mode: true,
            ..Menu::default()
        };
        menu.console_editor.insert("help sentinel_ping").unwrap();
        menu.console_history.push_back(ConsoleHistoryEntry {
            request: "list".into(),
            status: ConsoleExecutionStatus::Success,
            dispatch_status: Some(DispatchStatus::Ok),
            output: "sentinel_ping  Read-only ping".into(),
            diagnostic: String::new(),
        });
        menu.console_history.push_back(ConsoleHistoryEntry {
            request: "sentinel_ping".into(),
            status: ConsoleExecutionStatus::Pending,
            dispatch_status: None,
            output: String::new(),
            diagnostic: String::new(),
        });
        menu.console_pending = true;
        menu.console_pending_line = Some("sentinel_ping".into());

        let rendered = console_panel(&menu);
        let text = panel_text(&rendered);
        assert!(text.contains("Read-only console."));
        assert!(text.contains("[Success]"));
        assert!(text.contains("[Pending]"));
        assert!(text.contains("help sentinel_ping|"));
        assert_eq!(rendered.rows.len(), 3 + CONSOLE_VISIBLE_ROWS + 3);

        let browser = command_panel(&menu);
        assert!(!panel_text(&browser).contains("Read-only console."));
        assert!(!menu.command_help);
    }

    #[test]
    fn close_preserves_pending_worker_and_console_editor_until_result_is_polled() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut menu = Menu {
            open: true,
            page: COMMAND_PAGE,
            console_mode: true,
            ..Menu::default()
        };
        menu.console_editor.insert("list").unwrap();
        assert_eq!(
            menu.console_editor.enter().unwrap().as_deref(),
            Some("list")
        );
        menu.console_editor.insert("draft").unwrap();
        menu.console_rx = Some(rx);
        menu.console_pending = true;
        menu.console_pending_line = Some("sentinel_ping".into());

        menu.close();
        assert!(!menu.open);
        assert!(!menu.console_mode);
        assert!(!menu.can_submit_console());
        assert_eq!(menu.console_editor.text(), "draft");
        assert_eq!(menu.console_editor.history_len(), 1);
        menu.command_action(CONSOLE);
        assert_eq!(menu.console_editor.text(), "draft");

        assert!(
            tx.send(ConsoleHistoryEntry {
                request: "sentinel_ping".into(),
                status: ConsoleExecutionStatus::Success,
                dispatch_status: Some(DispatchStatus::Ok),
                output: "pong".into(),
                diagnostic: String::new(),
            })
            .is_ok()
        );
        menu.poll_console();
        assert!(menu.can_submit_console());
        assert!(!menu.console_pending);
        assert!(menu.console_rx.is_none());
        assert!(menu.console_pending_line.is_none());
        assert_eq!(menu.console_history.back().unwrap().output, "pong");
        assert_eq!(menu.console_editor.text(), "draft");
    }

    #[test]
    fn focus_loss_keeps_closed_swallow_until_f10_is_released() {
        let mut menu = Menu {
            open: true,
            ..Menu::default()
        };
        menu.lose_focus();
        assert!(!menu.open);
        assert!(menu.swallow);
        assert_eq!(menu.held, 0);
        assert_eq!(menu.poll_input(0, false), None);
        assert!(menu.swallow);
        assert_eq!(menu.held, 0);

        menu.regain_focus();
        assert_eq!(menu.poll_input(TOGGLE, true), None);
        assert!(menu.swallow);
        assert_eq!(menu.held, TOGGLE);
        assert_eq!(menu.poll_input(0, false), Some(0));
        assert!(!menu.swallow);
        let pressed = menu.poll_input(TOGGLE, true).unwrap();
        assert_ne!(pressed & TOGGLE, 0);
        assert!(menu.toggle());
    }

    #[test]
    fn closed_menu_returns_input_to_the_title_after_swallow_clears() {
        assert_eq!(closed_menu_result(false), Some(false));
        assert_eq!(closed_menu_result(true), None);
    }

    #[test]
    fn enter_repeat_is_suppressed_and_tab_stays_suppressed_until_key_up() {
        let mut menu = Menu {
            open: true,
            page: COMMAND_PAGE,
            console_mode: true,
            ..Menu::default()
        };
        menu.console_editor.insert("list").unwrap();
        let (changed, repeated_request) = menu.console_enter_key(true);
        assert!(!changed);
        assert!(repeated_request.is_none());
        assert_eq!(menu.console_editor.text(), "list");

        let (changed, request) = menu.console_enter_key(false);
        assert!(changed);
        assert_eq!(request.as_deref(), Some("list"));
        let (changed, repeated_request) = menu.console_enter_key(true);
        assert!(!changed);
        assert!(repeated_request.is_none());
        assert_eq!(menu.console_editor.history_len(), 1);

        menu.leave_console_with_tab();
        assert!(!menu.console_mode);
        assert!(menu.console_suppresses_keyboard_menu_keys());
        menu.console_key_up(0x41);
        assert!(menu.console_suppresses_keyboard_menu_keys());
        menu.console_key_up(0x09);
        assert!(!menu.console_suppresses_keyboard_menu_keys());
    }

    #[test]
    fn console_rows_are_chronological_and_wide_input_keeps_its_caret_visible() {
        let mut menu = Menu::default();
        for (request, output) in [
            ("older", "older first\nolder second"),
            ("newer", "newer first\nnewer second"),
        ] {
            menu.console_history.push_back(ConsoleHistoryEntry {
                request: request.into(),
                status: ConsoleExecutionStatus::Success,
                dispatch_status: Some(DispatchStatus::Ok),
                output: output.into(),
                diagnostic: String::new(),
            });
        }
        let lines = console_visible_lines(&menu)
            .into_iter()
            .map(|(line, _)| line)
            .collect::<Vec<_>>();
        let text = lines.join("\n");
        let position = |needle: &str| text.find(needle).unwrap();
        assert!(position("> older  [Success]") < position("older first"));
        assert!(position("older first") < position("older second"));
        assert!(position("older second") < position("> newer  [Success]"));
        assert!(position("> newer  [Success]") < position("newer first"));
        assert!(position("newer first") < position("newer second"));

        menu.console_editor.insert(&"界".repeat(100)).unwrap();
        for _ in 0..40 {
            menu.console_editor.left();
        }
        let input = console_input_line(&menu.console_editor);
        assert!(input.contains('|'));
        assert!(input.starts_with("<> "));
        assert!(input.ends_with('>'));
        assert!(sentinel_core::i18n::display_width(&input) <= (COLUMNS - 2) as usize);
    }

    #[test]
    fn committed_utf16_decodes_pairs_and_discards_unpaired_surrogates() {
        let mut high = None;
        assert_eq!(decode_utf16(&mut high, b'A' as u16), Some('A'));
        assert_eq!(decode_utf16(&mut high, 0xD83E), None);
        assert_eq!(high, Some(0xD83E));
        assert_eq!(decode_utf16(&mut high, 0xDD80), Some('🦀'));
        assert_eq!(high, None);
        assert_eq!(decode_utf16(&mut high, 0xDD80), None);
        assert_eq!(decode_utf16(&mut high, 0xD800), None);
        assert_eq!(decode_utf16(&mut high, b'B' as u16), Some('B'));
        assert_eq!(high, None);
    }

    #[test]
    fn console_history_eviction_keeps_entry_and_byte_caps() {
        let mut menu = Menu::default();
        for _ in 0..MAX_CONSOLE_HISTORY_ENTRIES + 3 {
            menu.push_console_history(ConsoleHistoryEntry {
                request: "list".into(),
                status: ConsoleExecutionStatus::Success,
                dispatch_status: Some(DispatchStatus::Ok),
                output: "x".repeat(1024),
                diagnostic: String::new(),
            });
            assert!(menu.console_history.len() <= MAX_CONSOLE_HISTORY_ENTRIES);
            assert!(menu.console_history_bytes <= MAX_CONSOLE_HISTORY_BYTES);
        }
        assert_eq!(menu.console_history.len(), 63);
    }
}
