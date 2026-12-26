//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first suspends it (its suspend
//! routines run, and it has a second to save) and then ends the process.
//! Closing the title's window does the same here; a new launch then starts
//! `sentinel` again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

pub(super) mod suspend_trace;

type Routine = extern "system" fn(quiesced: u8, context: *mut c_void);

/// Registration id, routine and context of each suspend routine.
static ROUTINES: Mutex<Vec<(usize, Routine, usize)>> = Mutex::new(Vec::new());
/// The first unparented HWND created by the title, used to scope console text
/// and focus teardown to its main window rather than utility child windows.
static CONSOLE_HWND: AtomicUsize = AtomicUsize::new(0);
static CONSOLE_SWALLOWED_KEYS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static CONSOLE_MOUSE_HELD: AtomicUsize = AtomicUsize::new(0);

fn routines() -> MutexGuard<'static, Vec<(usize, Routine, usize)>> {
    ROUTINES.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

/// `SENTINEL_LIFECYCLE_DEFER_CLOSE=1`: forward a close command to the title
/// instead of ending the process below the loader completion hook. Off by
/// default; ordinary console semantics are unchanged.
fn defer_close_to_title() -> bool {
    static DEFER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEFER.get_or_init(|| {
        defer_close_selected(std::env::var_os("SENTINEL_LIFECYCLE_DEFER_CLOSE").as_deref())
    })
}

fn defer_close_selected(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

fn trainer_console_selected(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

/// The trainer's window close must retire managed workers before the window disappears.
fn primary_close_routed(
    message: u32,
    hwnd: usize,
    console_hwnd: usize,
    trainer_console: bool,
    defer_close: bool,
) -> bool {
    message == wm::WM_CLOSE
        && trainer_console
        && !defer_close
        && console_hwnd != 0
        && hwnd == console_hwnd
}

const ERROR_INVALID_PARAMETER: u32 = 87;

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    let Some(routine) = routine else {
        return ERROR_INVALID_PARAMETER;
    };
    if registration.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    suspend_trace::registered(id);
    routines().push((id, routine, context as usize));
    // SAFETY: checked non-null; the title passes room for its registration.
    unsafe { registration.write(id) };
    0
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    routines().retain(|&(id, ..)| id != registration);
}

/// The window procedure a title window had before ours.
const TITLE_PROC: PCWSTR = w!("sentinel.wndproc");

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    hwnd
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches).
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let fitted = fit_into(&area, width, height);
    if !parent.is_null() || known == 0 || fitted == (width, height) {
        return (x, y, width, height);
    }
    tracing::debug!(width, height, to = ?fitted, "title window: fitted to the screen");
    let (w, h) = fitted;
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: plain query on a just-created window.
    if unsafe { wm::GetParent(hwnd) }.is_null() {
        let _ =
            CONSOLE_HWND.compare_exchange(0, hwnd as usize, Ordering::SeqCst, Ordering::Relaxed);
    }
    // SAFETY: a window this thread just created. The title's procedure is
    // stored before ours can run.
    unsafe {
        let title = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        wm::SetPropW(hwnd, TITLE_PROC, title as *mut c_void);
        wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, window_proc as *const () as isize);
    }
    if sentinel_plugin_host::facade::enabled()
        && CONSOLE_HWND.load(Ordering::Relaxed) == hwnd as usize
    {
        // Creation can deliver focus before the procedure was installed.
        let focused = unsafe { wm::GetForegroundWindow() } == hwnd;
        sentinel_plugin_host::facade::observe_window(hwnd as usize, focused);
    }
    super::theme::apply(hwnd);
    super::gameinput::mnk::register_raw_mouse(hwnd);
}

/// Mouse and keyboard's share of the window's messages
/// (`super::gameinput::mnk`): `Some` answers the message, the title does not see it.
fn mouse_and_keyboard(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    use super::gameinput::mnk;
    if !mnk::enabled() {
        return None;
    }
    match message {
        wm::WM_INPUT if mnk::mouse_captured() => {
            mnk::on_raw_input(lparam);
            return Some(0);
        }
        wm::WM_SETCURSOR
            if mnk::native_mouse_enabled() && (lparam & 0xffff) == wm::HTCLIENT as isize =>
        {
            // SAFETY: plain cursor calls on the window's thread.
            unsafe {
                wm::SetCursor(if mnk::mouse_captured() {
                    std::ptr::null_mut()
                } else {
                    wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW)
                });
            }
            return Some(1);
        }
        wm::WM_LBUTTONDOWN
        | wm::WM_LBUTTONUP
        | wm::WM_RBUTTONDOWN
        | wm::WM_RBUTTONUP
        | wm::WM_MBUTTONDOWN
        | wm::WM_MBUTTONUP => {
            if mnk::on_button(message) {
                return Some(0);
            }
        }
        wm::WM_KILLFOCUS | wm::WM_NCDESTROY => mnk::on_focus_lost(),
        wm::WM_MOVE | wm::WM_SIZE => mnk::refresh_cursor_clip(hwnd),
        wm::WM_KEYDOWN if (lparam & (1 << 30)) == 0 => match wparam as u32 {
            mnk::VK_TOGGLE => {
                mnk::toggle_capture();
                return Some(0);
            }
            mnk::VK_SENS_DOWN if mnk::native_mouse_enabled() => {
                mnk::adjust_mouse_sensitivity(1.0 / 1.15);
            }
            mnk::VK_SENS_UP if mnk::native_mouse_enabled() => {
                mnk::adjust_mouse_sensitivity(1.15);
            }
            _ => {}
        },
        _ => {}
    }
    None
}

/// Maximum UTF-16 units accepted from one clipboard paste or one IME
/// committed result. Larger input is rejected whole, never truncated.
pub(crate) const CONSOLE_TEXT_MAX_UNITS: usize = 4096;

/// Virtual-key codes for the paste chords the console dispatcher owns.
/// The Control and Shift halves of the chords are read through the text
/// source's modifier queries, not compared here.
const VK_INSERT_CONSOLE: u32 = 0x2d;
const VK_V_CONSOLE: u32 = 0x56;

/// `GCS_RESULTSTR` in a `WM_IME_COMPOSITION` `lparam`: the composition's
/// committed result string is available from the text source.
const GCS_RESULTSTR_LPARAM: isize = 0x0800;

/// Platform text the shared console dispatcher needs beyond the window
/// messages themselves: modifier state for the paste chords, the clipboard's
/// UTF-16 text, and an IME composition's committed result string.
///
/// The real `WNDPROC` supplies a [`Win32ConsoleTextSource`] bound to the
/// title HWND. The offline fake supplies stored values and holds no window
/// handle, so no Win32 clipboard/IME call is ever made with the fake's
/// fabricated token. Implementations return `None` when the data is absent
/// or unavailable; the dispatcher still consumes the message while the menu
/// owns input.
pub(crate) trait ConsoleTextSource {
    fn control_down(&self) -> bool;
    fn shift_down(&self) -> bool;
    fn clipboard_utf16(&self) -> Option<Vec<u16>>;
    fn ime_result_utf16(&self) -> Option<Vec<u16>>;
}

/// The dispatcher's IME composition state: whether a composition is active,
/// whether any result was already inserted in it (which gates only the
/// end-of-composition fallback; each `GCS_RESULTSTR` composition message may
/// commit again), and the UTF-16 units of inserted results still to swallow
/// if the title echoes them back as `WM_CHAR` after committing. The queue
/// survives `WM_IME_ENDCOMPOSITION`; only a new key-down, a new composition,
/// or focus loss discards it.
#[derive(Default)]
pub(crate) struct ConsoleImeState {
    composing: bool,
    result_inserted: bool,
    suppress: VecDeque<u16>,
}

static CONSOLE_IME_STATE: Mutex<ConsoleImeState> = Mutex::new(ConsoleImeState {
    composing: false,
    result_inserted: false,
    suppress: VecDeque::new(),
});

fn console_ime_state() -> MutexGuard<'static, ConsoleImeState> {
    CONSOLE_IME_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// Forget any composition in progress. Called on focus loss, window
/// destruction, so a stale result or suppression queue
/// can never insert or swallow input after the console loses its window.
fn reset_console_ime_state() {
    *console_ime_state() = ConsoleImeState::default();
}

fn clear_console_ime_suppress() {
    console_ime_state().suppress.clear();
}

/// Ends the active composition without forgetting the committed results'
/// echo suppression: the title may still deliver the just-committed
/// characters as `WM_CHAR` after `WM_IME_ENDCOMPOSITION`, and those must
/// not duplicate the insertion. The queue is discarded by the next fresh
/// key-down, the next composition, or focus loss.
fn end_console_ime_composition() {
    let mut state = console_ime_state();
    state.composing = false;
    state.result_inserted = false;
}

/// Bounded, surrogate-strict UTF-16 to text conversion for paste and IME
/// results. Returns `None` (reject the whole input) when the payload unit
/// count exceeds [`CONSOLE_TEXT_MAX_UNITS`], when a surrogate is unpaired,
/// or when a control character other than tab is present. Text ends at the
/// first NUL unit, as clipboard text does, and the bound applies to the
/// payload before that terminator, so a maximum-size payload followed by
/// its NUL is accepted. Line breaks (`CRLF`, `CR`, `LF`, VT, FF, U+2028,
/// U+2029) are flattened to one space each (a CRLF pair to one space)
/// because the console edits a single line.
fn console_text_from_bounded_utf16(units: &[u16]) -> Option<String> {
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    if end > CONSOLE_TEXT_MAX_UNITS {
        return None;
    }
    let text = String::from_utf16(&units[..end]).ok()?;
    let mut flattened = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                flattened.push(' ');
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{2028}' | '\u{2029}' => flattened.push(' '),
            '\t' => flattened.push('\t'),
            ch if ch.is_control() => return None,
            ch => flattened.push(ch),
        }
    }
    Some(flattened)
}

/// The payload of a locked `CF_UNICODETEXT` block: units before its first
/// NUL terminator. The terminator is required (a block without one is not
/// clipboard text), and the payload is bounded by
/// [`CONSOLE_TEXT_MAX_UNITS`] excluding the terminator, so a maximum-size
/// payload plus its NUL copies successfully.
fn clipboard_payload_units(units: &[u16]) -> Option<Vec<u16>> {
    let end = units.iter().position(|&unit| unit == 0)?;
    if end > CONSOLE_TEXT_MAX_UNITS {
        return None;
    }
    Some(units[..end].to_vec())
}

/// Validates a second `ImmGetCompositionStringW` byte count against the
/// buffer its first query sized: positive, even (whole UTF-16 units), and
/// no larger than the allocation. Returns exactly the filled prefix.
fn ime_result_units_from_buffer(buffer: &[u16], got_bytes: i32) -> Option<Vec<u16>> {
    if got_bytes <= 0 || got_bytes % 2 != 0 {
        return None;
    }
    let units = got_bytes as usize / 2;
    if units > buffer.len() {
        return None;
    }
    Some(buffer[..units].to_vec())
}

/// Inserts the source's clipboard text, converted and bounded, at the
/// editor caret through the menu's bulk-insert route. Absent, oversized or
/// invalid clipboard data inserts nothing.
fn paste_console_text(source: &dyn ConsoleTextSource) {
    let Some(units) = source.clipboard_utf16() else {
        return;
    };
    if let Some(text) = console_text_from_bounded_utf16(&units)
        && !text.is_empty()
    {
        crate::settings::console_insert_text(&text);
    }
}

/// Inserts the composition's committed result. Returns whether the source
/// offered a result at all; recording it gates only the
/// `WM_IME_ENDCOMPOSITION` fallback, so one composition may still commit
/// several results through successive `GCS_RESULTSTR` messages. Each
/// inserted text's UTF-16 units are appended to the suppression queue so a
/// `WM_CHAR` echo of the same commits is not duplicated in the editor.
fn insert_ime_committed_result(source: &dyn ConsoleTextSource) -> bool {
    let Some(units) = source.ime_result_utf16() else {
        return false;
    };
    let converted = console_text_from_bounded_utf16(&units);
    {
        let mut state = console_ime_state();
        state.result_inserted = true;
        // Append: one composition may commit several results, and each
        // one's echo must be swallowed in order.
        if let Some(text) = converted.as_ref() {
            let count = text.encode_utf16().count();
            if state.suppress.len().saturating_add(count) > CONSOLE_TEXT_MAX_UNITS {
                state.suppress.clear();
            }
            state.suppress.extend(text.encode_utf16());
        }
    }
    if let Some(text) = converted
        && !text.is_empty()
    {
        crate::settings::console_insert_text(&text);
    }
    true
}

/// Whether a committed `WM_CHAR` unit belongs to the current composition
/// and must not reach the editor. While composing, every character message
/// is composition traffic, not new typing. After the result was inserted,
/// the exact queued units of that result are swallowed once; a mismatching
/// unit is new input and clears the queue.
fn ime_swallow_char(unit: u16) -> bool {
    let mut state = console_ime_state();
    if state.composing {
        if state.suppress.front() == Some(&unit) {
            state.suppress.pop_front();
        }
        return true;
    }
    if state.suppress.front() == Some(&unit) {
        state.suppress.pop_front();
        return true;
    }
    if !state.suppress.is_empty() {
        state.suppress.clear();
    }
    false
}

/// The real platform source, bound to the title window. Clipboard and IME
/// calls fail soft (`None`) on a null or foreign handle; they are only ever
/// constructed by the real `WNDPROC` route, never with a fake token.
struct Win32ConsoleTextSource(HWND);

fn win32_key_down(vk: i32) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    // SAFETY: a plain key-state query; the high bit is the key's down state.
    unsafe { (GetKeyState(vk) as u16 & 0x8000) != 0 }
}

impl ConsoleTextSource for Win32ConsoleTextSource {
    fn control_down(&self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL;
        win32_key_down(VK_CONTROL as i32)
    }

    fn shift_down(&self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT;
        win32_key_down(VK_SHIFT as i32)
    }

    fn clipboard_utf16(&self) -> Option<Vec<u16>> {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        };
        use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
        if self.0.is_null() {
            return None;
        }
        // SAFETY: the clipboard is opened for this window, read while open,
        // and always closed again; the locked block is copied out before
        // unlocking, and its size is bounded before any copy.
        unsafe {
            if OpenClipboard(self.0) == 0 {
                return None;
            }
            let result = (|| {
                if IsClipboardFormatAvailable(CF_UNICODETEXT as u32) == 0 {
                    return None;
                }
                let handle = GetClipboardData(CF_UNICODETEXT as u32);
                if handle.is_null() {
                    return None;
                }
                let bytes = GlobalSize(handle);
                // CF_UNICODETEXT includes its NUL terminator in the block
                // size, so the bound allows one unit past the payload
                // limit. An odd byte count cannot be whole UTF-16 units.
                // The locked copy is truncated at the terminator (which
                // the helper requires) before it leaves this function.
                if bytes == 0 || bytes % 2 != 0 || bytes / 2 > CONSOLE_TEXT_MAX_UNITS + 1 {
                    return None;
                }
                let locked = GlobalLock(handle);
                if locked.is_null() {
                    return None;
                }
                let payload = clipboard_payload_units(std::slice::from_raw_parts(
                    locked.cast::<u16>(),
                    bytes / 2,
                ));
                let _ = GlobalUnlock(handle);
                payload
            })();
            let _ = CloseClipboard();
            result
        }
    }

    fn ime_result_utf16(&self) -> Option<Vec<u16>> {
        use windows_sys::Win32::UI::Input::Ime::{
            GCS_RESULTSTR, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
        };
        if self.0.is_null() {
            return None;
        }
        // SAFETY: the context is released on every path; the result buffer
        // is sized by the first query and bounded before the second.
        unsafe {
            let context = ImmGetContext(self.0);
            if context.is_null() {
                return None;
            }
            let result = (|| {
                let bytes =
                    ImmGetCompositionStringW(context, GCS_RESULTSTR, std::ptr::null_mut(), 0);
                if bytes <= 0 || bytes % 2 != 0 || bytes as usize > CONSOLE_TEXT_MAX_UNITS * 2 {
                    return None;
                }
                let mut buffer = vec![0u16; bytes as usize / 2];
                let got = ImmGetCompositionStringW(
                    context,
                    GCS_RESULTSTR,
                    buffer.as_mut_ptr().cast(),
                    (buffer.len() * 2) as u32,
                );
                ime_result_units_from_buffer(&buffer, got)
            })();
            let _ = ImmReleaseContext(self.0, context);
            result
        }
    }
}

/// The console reads committed character messages from the title window's
/// existing character source, pastes clipboard text on `WM_PASTE` and the
/// Ctrl+V / Shift+Insert chords, and inserts an IME composition's committed
/// result exactly once. While the menu is open every one of these messages
/// is consumed here; only the text mode inserts.
fn console_input(
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    source: &dyn ConsoleTextSource,
) -> Option<LRESULT> {
    let active = crate::settings::console_text_input_active();
    let menu_open = crate::settings::is_open();
    if let Some((bit, down)) = console_mouse_button(message, wparam) {
        if menu_open && down {
            CONSOLE_MOUSE_HELD.fetch_or(bit, Ordering::Relaxed);
        } else if !down && CONSOLE_MOUSE_HELD.fetch_and(!bit, Ordering::Relaxed) & bit != 0 {
            return Some(0);
        }
    }
    match message {
        wm::WM_KEYDOWN => {
            if wparam as u32 == 0x79 {
                remember_console_key(wparam as u32);
                return Some(0);
            }
            if !menu_open {
                // Only F4 asks the platform for its modifiers.
                if wparam as u32 == VK_F4_CONSOLE
                    && console_shortcut(lparam, source.control_down(), source.shift_down())
                {
                    remember_console_key(wparam as u32);
                    return Some(0);
                }
                return console_key_is_held(wparam as u32).then_some(0);
            }
            remember_console_key(wparam as u32);
            // F10 remains owned by the existing menu toggle path.
            if wparam as u32 == 0x79 {
                return Some(0);
            }
            if active || wparam as u32 == 0x09 {
                // A fresh key-down is new intent, not an echo of the last
                // IME commit: drop any queued suppression before routing.
                clear_console_ime_suppress();
                let vk = wparam as u32;
                let paste_chord = (vk == VK_V_CONSOLE && source.control_down())
                    || (vk == VK_INSERT_CONSOLE && source.shift_down());
                if paste_chord {
                    paste_console_text(source);
                } else {
                    let repeat = lparam & (1 << 30) != 0;
                    crate::settings::console_key_down(vk, repeat);
                }
            }
            Some(0)
        }
        wm::WM_SYSKEYDOWN if matches!(wparam as u32, 0x09 | 0x12 | 0x73) => None,
        // Preserve the Alt+Tab and Alt+F4 system key sequences.
        wm::WM_SYSKEYDOWN => {
            if !menu_open {
                return None;
            }
            remember_console_key(wparam as u32);
            if active {
                let repeat = lparam & (1 << 30) != 0;
                crate::settings::console_key_down(wparam as u32, repeat);
            }
            Some(0)
        }
        wm::WM_KEYUP if wparam as u32 == 0x79 && menu_open => {
            forget_console_key(wparam as u32);
            Some(0)
        }
        wm::WM_SYSKEYUP if matches!(wparam as u32, 0x09 | 0x12 | 0x73) => None,
        wm::WM_KEYUP | wm::WM_SYSKEYUP if menu_open => {
            forget_console_key(wparam as u32);
            crate::settings::console_key_up(wparam as u32);
            Some(0)
        }
        wm::WM_KEYUP | wm::WM_SYSKEYUP if take_console_key(wparam as u32) => Some(0),
        wm::WM_CHAR => {
            if !menu_open {
                let scan = (lparam as usize >> 16) & 0xff;
                let key = console_scan_key(scan as u32);
                return console_key_is_held(key).then_some(0);
            }
            if active && !ime_swallow_char(wparam as u16) {
                crate::settings::console_char_input(wparam as u16);
            }
            Some(0)
        }
        wm::WM_SYSCHAR if menu_open => Some(0),
        wm::WM_PASTE if menu_open => {
            if active {
                paste_console_text(source);
            }
            Some(0)
        }
        wm::WM_IME_STARTCOMPOSITION if menu_open => {
            let mut state = console_ime_state();
            state.composing = true;
            state.result_inserted = false;
            state.suppress.clear();
            Some(0)
        }
        wm::WM_IME_COMPOSITION if menu_open => {
            if active && lparam & GCS_RESULTSTR_LPARAM != 0 {
                // Each result-bearing composition message is its own
                // commit: a composition may commit more than once, so
                // this arm inserts again even after an earlier result in
                // the same composition. The end-of-composition arm below
                // is the one gated against repeating them.
                console_ime_state().composing = true;
                insert_ime_committed_result(source);
            }
            Some(0)
        }
        wm::WM_IME_ENDCOMPOSITION if menu_open => {
            if active {
                let pending = {
                    let state = console_ime_state();
                    state.composing && !state.result_inserted
                };
                if pending {
                    // Fallback for IMEs that only expose the result here.
                    insert_ime_committed_result(source);
                }
            }
            // Keep the suppression queue: the title may echo the committed
            // characters as WM_CHAR after this message.
            end_console_ime_composition();
            Some(0)
        }
        // A composition ending after the menu closed belongs to the title
        // again; the dispatcher's composition flags end with it either way.
        wm::WM_IME_ENDCOMPOSITION => {
            end_console_ime_composition();
            None
        }
        // Committed IME characters arrive through the result string above;
        // the legacy per-character message must never insert a second copy.
        wm::WM_IME_CHAR if menu_open => Some(0),
        wm::WM_DEADCHAR | wm::WM_SYSDEADCHAR if menu_open => Some(0),
        wm::WM_INPUT
        | wm::WM_LBUTTONDOWN
        | wm::WM_LBUTTONUP
        | wm::WM_RBUTTONDOWN
        | wm::WM_RBUTTONUP
        | wm::WM_MBUTTONDOWN
        | wm::WM_MBUTTONUP
        | wm::WM_XBUTTONDOWN
        | wm::WM_XBUTTONUP
        | wm::WM_MOUSEWHEEL
            if menu_open =>
        {
            Some(0)
        }
        _ => None,
    }
}

fn console_scan_key(scan: u32) -> u32 {
    #[cfg(test)]
    if let Some(key) = console_harness::mapped_key(scan) {
        return key;
    }
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::MapVirtualKeyW(
            scan,
            windows_sys::Win32::UI::Input::KeyboardAndMouse::MAPVK_VSC_TO_VK,
        )
    }
}

fn console_mouse_button(message: u32, wparam: usize) -> Option<(usize, bool)> {
    Some(match message {
        wm::WM_LBUTTONDOWN => (1, true),
        wm::WM_LBUTTONUP => (1, false),
        wm::WM_RBUTTONDOWN => (2, true),
        wm::WM_RBUTTONUP => (2, false),
        wm::WM_MBUTTONDOWN => (4, true),
        wm::WM_MBUTTONUP => (4, false),
        wm::WM_XBUTTONDOWN => (if wparam >> 16 == 1 { 8 } else { 16 }, true),
        wm::WM_XBUTTONUP => (if wparam >> 16 == 1 { 8 } else { 16 }, false),
        _ => return None,
    })
}

/// The virtual key of plain F4: the trainer profile's console shortcut.
const VK_F4_CONSOLE: u32 = 0x73;

/// Plain, non-repeating F4 opens the trainer profile's console through the
/// menu's own console focus path. A modifier makes it another key (Ctrl+F4,
/// Shift+F4), Alt+F4 arrives as `WM_SYSKEYDOWN` and is forwarded above, and
/// outside the trainer profile F4 stays the title's.
fn console_shortcut(lparam: LPARAM, control: bool, shift: bool) -> bool {
    if control || shift || lparam & (1 << 30) != 0 || lparam & (1 << 29) != 0 {
        return false;
    }
    sentinel_plugin_host::facade::trainer_console_bound()
        && crate::settings::console_open_shortcut()
}

fn console_key_is_held(key: u32) -> bool {
    CONSOLE_SWALLOWED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains(&key)
}

fn remember_console_key(key: u32) {
    let mut keys = CONSOLE_SWALLOWED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if !keys.contains(&key) && keys.len() < 256 {
        keys.push(key);
    }
}

fn forget_console_key(key: u32) {
    let mut keys = CONSOLE_SWALLOWED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    keys.retain(|candidate| *candidate != key);
}

fn take_console_key(key: u32) -> bool {
    let mut keys = CONSOLE_SWALLOWED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(index) = keys.iter().position(|candidate| *candidate == key) else {
        return false;
    };
    keys.swap_remove(index);
    true
}

#[cfg(test)]
#[path = "../../tests/support/console_window.rs"]
pub(crate) mod console_harness;

#[cfg(test)]
mod tests {
    use super::{
        CONSOLE_SWALLOWED_KEYS, CONSOLE_TEXT_MAX_UNITS, clipboard_payload_units,
        console_text_from_bounded_utf16, defer_close_selected, forget_console_key,
        ime_result_units_from_buffer, plugin_key_event, plugin_modifier_side, plugin_window_focus,
        primary_close_routed, remember_console_key, take_console_key, trainer_console_selected, wm,
    };

    #[test]
    fn deferred_close_requires_the_exact_one() {
        use std::ffi::OsStr;
        assert!(defer_close_selected(Some(OsStr::new("1"))));
        for value in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("0")),
            Some(OsStr::new("true")),
            Some(OsStr::new(" 1")),
            Some(OsStr::new("1 ")),
        ] {
            assert!(!defer_close_selected(value), "{value:?} must stay off");
        }
    }

    #[test]
    fn trainer_console_profile_requires_the_exact_one() {
        use std::ffi::OsStr;
        assert!(trainer_console_selected(Some(OsStr::new("1"))));
        for value in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("0")),
            Some(OsStr::new("true")),
            Some(OsStr::new(" 1")),
            Some(OsStr::new("1 ")),
        ] {
            assert!(!trainer_console_selected(value), "{value:?} must stay off");
        }
    }

    #[test]
    fn window_close_routes_only_the_opt_in_primary_window() {
        let primary = 0x1234usize;
        assert!(primary_close_routed(wm::WM_CLOSE, primary, primary, true, false));
        // Another window of the same title: a utility child, a later one.
        assert!(!primary_close_routed(wm::WM_CLOSE, primary + 0x40, primary, true, false));
        // No primary window was recorded, or it is already gone.
        assert!(!primary_close_routed(wm::WM_CLOSE, primary, 0, true, false));
        assert!(!primary_close_routed(wm::WM_CLOSE, 0, 0, true, false));
        // Any other message, including the existing system close that the
        // window procedure already ends the title on.
        for message in [wm::WM_SYSCOMMAND, wm::WM_DESTROY, wm::WM_NCDESTROY, wm::WM_CLOSE + 1] {
            assert!(
                !primary_close_routed(message, primary, primary, true, false),
                "{message:#x} is not a close"
            );
        }
        // The trainer profile's opt-in and the listener's deferral are both
        // required; either one alone leaves the console's behavior alone.
        assert!(!primary_close_routed(wm::WM_CLOSE, primary, primary, false, false));
        assert!(!primary_close_routed(wm::WM_CLOSE, primary, primary, true, true));
        assert!(!primary_close_routed(wm::WM_CLOSE, primary, primary, false, true));
    }

    #[test]
    fn held_keys_remain_swallowed_across_focus_loss_until_their_release() {
        let _serial = super::console_harness::lock();
        let mut keys = CONSOLE_SWALLOWED_KEYS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        keys.clear();
        drop(keys);

        remember_console_key(0x41);
        remember_console_key(0x41);
        remember_console_key(0x42);
        forget_console_key(0x41);
        assert!(!take_console_key(0x41));
        assert!(take_console_key(0x42));
        assert!(!take_console_key(0x42));

        remember_console_key(0x43);
        // WM_KILLFOCUS may arrive before a matching key-up, so keep the hold.
        assert!(take_console_key(0x43));
        assert!(!take_console_key(0x43));
    }

    #[test]
    fn ime_echo_queue_stays_bounded_across_many_commits() {
        use super::{
            CONSOLE_TEXT_MAX_UNITS, ConsoleTextSource, console_ime_state,
            insert_ime_committed_result, reset_console_ime_state,
        };
        struct Source;
        impl ConsoleTextSource for Source {
            fn control_down(&self) -> bool {
                false
            }
            fn shift_down(&self) -> bool {
                false
            }
            fn clipboard_utf16(&self) -> Option<Vec<u16>> {
                None
            }
            fn ime_result_utf16(&self) -> Option<Vec<u16>> {
                Some(vec![b'x' as u16; CONSOLE_TEXT_MAX_UNITS])
            }
        }
        let _serial = super::console_harness::lock();
        reset_console_ime_state();
        for _ in 0..3 {
            assert!(insert_ime_committed_result(&Source));
            assert!(console_ime_state().suppress.len() <= CONSOLE_TEXT_MAX_UNITS);
        }
        reset_console_ime_state();
    }

    #[test]
    fn bounded_utf16_flattens_line_breaks_and_keeps_tab_and_pairs() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        assert_eq!(
            console_text_from_bounded_utf16(&units("a\r\nb\rc\nd\u{b}e\u{c}f\u{2028}g\u{2029}h")),
            Some("a b c d e f g h".to_owned())
        );
        assert_eq!(
            console_text_from_bounded_utf16(&units("a\t🦀界")),
            Some("a\t🦀界".to_owned())
        );
        assert_eq!(console_text_from_bounded_utf16(&[]), Some(String::new()));
        assert_eq!(
            console_text_from_bounded_utf16(&[b'a' as u16, 0, b'b' as u16]),
            Some("a".to_owned()),
            "clipboard text ends at its NUL terminator"
        );
    }

    #[test]
    fn bounded_utf16_rejects_unpaired_surrogates_controls_and_oversize() {
        for units in [
            vec![0xD83E],
            vec![0xDD80],
            vec![b'a' as u16, 0xD83E, b'b' as u16],
            vec![b'a' as u16, 0x01],
            vec![0x7f],
            vec![0x85],
        ] {
            assert_eq!(console_text_from_bounded_utf16(&units), None);
        }
        assert_eq!(
            console_text_from_bounded_utf16(&vec![b'x' as u16; CONSOLE_TEXT_MAX_UNITS + 1]),
            None
        );
        assert!(
            console_text_from_bounded_utf16(&vec![b'x' as u16; CONSOLE_TEXT_MAX_UNITS]).is_some()
        );
    }

    #[test]
    fn clipboard_payload_bound_excludes_the_required_terminator() {
        let mut max_payload = vec![b'x' as u16; CONSOLE_TEXT_MAX_UNITS];
        max_payload.push(0);
        assert_eq!(
            clipboard_payload_units(&max_payload).map(|units| units.len()),
            Some(CONSOLE_TEXT_MAX_UNITS),
            "a maximum-size payload plus its NUL terminator is accepted"
        );
        assert!(
            console_text_from_bounded_utf16(&max_payload).is_some(),
            "the converter applies the same payload bound before the terminator"
        );

        let mut over_payload = vec![b'x' as u16; CONSOLE_TEXT_MAX_UNITS + 1];
        over_payload.push(0);
        assert_eq!(clipboard_payload_units(&over_payload), None);
        assert_eq!(console_text_from_bounded_utf16(&over_payload), None);

        // The terminator is required, content after it is not payload, and
        // an empty payload is a valid (empty) clipboard text.
        assert_eq!(clipboard_payload_units(&[b'a' as u16]), None);
        assert_eq!(clipboard_payload_units(&[]), None);
        assert_eq!(clipboard_payload_units(&[0]), Some(Vec::new()));
        assert_eq!(
            clipboard_payload_units(&[b'a' as u16, 0, b'b' as u16]),
            Some(vec![b'a' as u16])
        );
    }

    #[test]
    fn plugin_window_focus_mirrors_the_console_focus_branches() {
        assert_eq!(plugin_window_focus(wm::WM_SETFOCUS, 0), Some(true));
        assert_eq!(plugin_window_focus(wm::WM_KILLFOCUS, 0), Some(false));
        assert_eq!(plugin_window_focus(wm::WM_NCDESTROY, 0), Some(false));
        // WM_ACTIVATE's low word: WA_INACTIVE (0) loses, WA_ACTIVE (1) and
        // WA_CLICKACTIVE (2) gain; anything packed above the word is ignored.
        assert_eq!(plugin_window_focus(wm::WM_ACTIVATE, 0), Some(false));
        assert_eq!(plugin_window_focus(wm::WM_ACTIVATE, 1), Some(true));
        assert_eq!(plugin_window_focus(wm::WM_ACTIVATE, 2), Some(true));
        assert_eq!(plugin_window_focus(wm::WM_ACTIVATE, 0x1_0000), Some(false));
        assert_eq!(plugin_window_focus(wm::WM_KEYDOWN, 0x41), None);
        assert_eq!(plugin_window_focus(wm::WM_MOUSEMOVE, 0), None);
    }

    #[test]
    fn plugin_key_event_translates_only_key_down_and_up() {
        assert_eq!(plugin_key_event(wm::WM_KEYDOWN, 0x41), Some((0x41, true)));
        assert_eq!(
            plugin_key_event(wm::WM_SYSKEYDOWN, 0x12),
            Some((0x12, true))
        );
        assert_eq!(plugin_key_event(wm::WM_KEYUP, 0x41), Some((0x41, false)));
        assert_eq!(plugin_key_event(wm::WM_SYSKEYUP, 0x12), Some((0x12, false)));
        // Characters, composition and focus carry no key state.
        assert_eq!(plugin_key_event(wm::WM_CHAR, 0x61), None);
        assert_eq!(plugin_key_event(wm::WM_SYSCHAR, 0x61), None);
        assert_eq!(plugin_key_event(wm::WM_SETFOCUS, 0), None);
    }

    #[test]
    fn plugin_mouse_buttons_and_modifier_sides_use_virtual_keys() {
        assert_eq!(plugin_key_event(wm::WM_LBUTTONDOWN, 0), Some((1, true)));
        assert_eq!(plugin_key_event(wm::WM_RBUTTONUP, 0), Some((2, false)));
        assert_eq!(plugin_key_event(wm::WM_MBUTTONDOWN, 0), Some((4, true)));
        assert_eq!(
            plugin_key_event(wm::WM_XBUTTONDOWN, 1 << 16),
            Some((5, true))
        );
        assert_eq!(
            plugin_key_event(wm::WM_XBUTTONUP, 2 << 16),
            Some((6, false))
        );
        assert_eq!(plugin_modifier_side(0x10, 0x2A << 16), Some(0xA0));
        assert_eq!(plugin_modifier_side(0x10, 0x36 << 16), Some(0xA1));
        assert_eq!(plugin_modifier_side(0x11, 0), Some(0xA2));
        assert_eq!(plugin_modifier_side(0x11, 1 << 24), Some(0xA3));
        assert_eq!(plugin_modifier_side(0x12, 1 << 24), Some(0xA5));
        assert_eq!(plugin_modifier_side(0x41, 0), None);
    }

    #[test]
    fn ime_result_byte_count_must_fit_the_sized_buffer_wholly() {
        let buffer = [b'a' as u16, b'b' as u16, b'c' as u16];
        assert_eq!(
            ime_result_units_from_buffer(&buffer, 4),
            Some(buffer[..2].to_vec())
        );
        assert_eq!(
            ime_result_units_from_buffer(&buffer, 6),
            Some(buffer.to_vec())
        );
        for got in [0, -2, 1, 3, 5, 8, 4096] {
            assert_eq!(
                ime_result_units_from_buffer(&buffer, got),
                None,
                "byte count {got} is empty, odd, or beyond the allocation"
            );
        }
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    suspend_trace::window_message(hwnd as usize);
    if wparam == 13 && matches!(message, wm::WM_KEYDOWN | wm::WM_KEYUP) {
        super::gameinput::story_enter(message == wm::WM_KEYDOWN);
    }
    // A user close (close button, Alt+F4, window or taskbar menu); a
    // console title never sees one, nor a WM_CLOSE from it. Diagnostic
    // observer runs opt out: the close is forwarded to the title's own
    // procedure so its entry point can return through the loader completion
    // hook and the observer can disarm before the process ends.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize {
        if !defer_close_to_title() {
            end_title("window closed", Box::new(|| {}));
            return 0;
        }
    }
    // CloseMainWindow sends WM_CLOSE directly. Forwarding it can leave the
    // title rendering indefinitely after the window disappears.
    if message == wm::WM_CLOSE {
        let profile = std::env::var_os(sentinel_plugin_host::managed::TRAINER_CONSOLE_ENV);
        if primary_close_routed(
            message,
            hwnd as usize,
            CONSOLE_HWND.load(Ordering::Relaxed),
            trainer_console_selected(profile.as_deref()),
            defer_close_to_title(),
        ) {
            end_title_marked("window closed", Box::new(|| {}), true);
            return 0;
        }
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // Alt+Enter is the layer's (a console title has no such key): the
    // window the picture is shown in becomes a borderless one over its
    // monitor, or goes back.
    if message == wm::WM_SETTINGCHANGE {
        super::theme::apply_for_setting(hwnd, lparam);
    }
    if sentinel_gpu::alt_enter(hwnd, message, wparam, lparam) {
        return 0;
    }
    if let Some(answer) = console_window_message(hwnd, message, wparam, lparam) {
        return answer;
    }
    // Darner's mouse and keyboard (`SENTINEL_MNK=1`) take the window's mouse and key messages
    // in place of the built-in mouse and keyboard, which then sees none of them.
    if let Some(answer) = mouse_and_keyboard(hwnd, message, wparam, lparam) {
        return answer;
    }
    if !super::gameinput::mnk::enabled()
        && super::gameinput::mouse::handle_window_message(hwnd, message, wparam, lparam)
    {
        return 0;
    }
    // SAFETY: the procedure `hook` stored, called the way the system would.
    unsafe {
        let title = wm::GetPropW(hwnd, TITLE_PROC);
        if message == wm::WM_NCDESTROY {
            wm::RemovePropW(hwnd, TITLE_PROC);
        }
        let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
        wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
    }
}

/// The focus a window message reports, for the plugin runtime:
/// `Some(true)` when the console window gains focus, `Some(false)` when it
/// loses it. This mirrors the `window_lost_focus` / `window_gained_focus`
/// branches in [`console_window_message_with_source`] exactly (`WM_ACTIVATE`
/// reads its low word: `WA_INACTIVE` is 0, any other value is active), and
/// `WM_NCDESTROY` counts as a loss. Pure translation: no window is touched.
fn plugin_window_focus(message: u32, wparam: WPARAM) -> Option<bool> {
    match message {
        wm::WM_SETFOCUS => Some(true),
        wm::WM_KILLFOCUS | wm::WM_NCDESTROY => Some(false),
        wm::WM_ACTIVATE => Some((wparam & 0xffff) != 0),
        _ => None,
    }
}

/// The key a window message presses or releases, for the plugin runtime:
/// the virtual key and whether it went down. Auto-repeat key-downs translate
/// to a repeated `down`, which a down-set consumer absorbs; `WM_CHAR` and
/// the IME messages carry no key state and translate to `None`. Pure
/// translation: no window is touched.
fn plugin_key_event(message: u32, wparam: WPARAM) -> Option<(u32, bool)> {
    match message {
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN => Some((wparam as u32, true)),
        wm::WM_KEYUP | wm::WM_SYSKEYUP => Some((wparam as u32, false)),
        wm::WM_LBUTTONDOWN => Some((1, true)),
        wm::WM_LBUTTONUP => Some((1, false)),
        wm::WM_RBUTTONDOWN => Some((2, true)),
        wm::WM_RBUTTONUP => Some((2, false)),
        wm::WM_MBUTTONDOWN => Some((4, true)),
        wm::WM_MBUTTONUP => Some((4, false)),
        wm::WM_XBUTTONDOWN | wm::WM_XBUTTONUP => Some((
            if wparam >> 16 == 1 { 5 } else { 6 },
            message == wm::WM_XBUTTONDOWN,
        )),
        _ => None,
    }
}

fn plugin_modifier_side(vk: u32, lparam: LPARAM) -> Option<u32> {
    match vk {
        0x10 => Some(if (lparam >> 16) & 0xFF == 0x36 {
            0xA1
        } else {
            0xA0
        }),
        0x11 => Some(if lparam & (1 << 24) != 0 { 0xA3 } else { 0xA2 }),
        0x12 => Some(if lparam & (1 << 24) != 0 { 0xA5 } else { 0xA4 }),
        _ => None,
    }
}

/// Shared with the offline dispatcher, which supplies only a fabricated
/// window token. The real `WNDPROC` route binds the Win32 text source to
/// the title HWND; the fake route binds stored data and never passes its
/// token to a Win32 clipboard/IME call.
fn console_window_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    console_window_message_with_source(hwnd, message, wparam, lparam, &Win32ConsoleTextSource(hwnd))
}

pub(crate) fn console_window_message_with_source(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    source: &dyn ConsoleTextSource,
) -> Option<LRESULT> {
    if message == super::gameinput::mouse::MENU_CAPTURE_MESSAGE {
        super::gameinput::mouse::apply_menu_capture_message(hwnd, wparam != 0);
        return Some(0);
    }
    let console_window = CONSOLE_HWND.load(Ordering::Relaxed) == hwnd as usize;
    // The plugin runtime hears focus changes of the console window only,
    // on the actual focus messages, before the menu's focus handling below.
    if console_window && let Some(focused) = plugin_window_focus(message, wparam) {
        sentinel_plugin_host::facade::observe_window(hwnd as usize, focused);
    }
    if console_window
        && (matches!(message, wm::WM_KILLFOCUS | wm::WM_NCDESTROY)
            || (message == wm::WM_ACTIVATE && (wparam & 0xFFFF) == 0))
    {
        crate::settings::window_lost_focus();
        CONSOLE_MOUSE_HELD.store(0, Ordering::Relaxed);
        // A composition does not survive focus loss: its pending result and
        // duplicate suppression are discarded with the window's focus.
        reset_console_ime_state();
    }
    if console_window
        && (message == wm::WM_SETFOCUS || (message == wm::WM_ACTIVATE && (wparam & 0xffff) != 0))
    {
        crate::settings::window_gained_focus();
    }
    if console_window && message == wm::WM_NCDESTROY {
        sentinel_plugin_host::facade::forget_window(hwnd as usize);
        super::gameinput::window_destroyed(hwnd);
        CONSOLE_HWND.store(0, Ordering::Relaxed);
        reset_console_ime_state();
    }
    if console_window {
        // The plugin runtime sees the key before the console dispatcher
        // below can consume the message (menu open, swallowed holds), and
        // before `mouse_and_keyboard` sees it on its way back up `window_proc`.
        if let Some((vk, down)) = plugin_key_event(message, wparam) {
            sentinel_plugin_host::facade::observe_key(vk, down);
            if let Some(side) = plugin_modifier_side(vk, lparam) {
                sentinel_plugin_host::facade::observe_key(side, down);
            }
        }
        console_input(message, wparam, lparam, source)
    } else {
        None
    }
}

type Retirement = Mutex<Option<Box<dyn FnOnce() + Send>>>;

static RETIRE_MANAGED: Retirement = Mutex::new(None);

pub fn set_managed_retirement(retire: Option<Box<dyn FnOnce() + Send>>) {
    *RETIRE_MANAGED.lock().unwrap_or_else(|e| e.into_inner()) = retire;
}

fn run_suspend(retire: &Retirement, suspend: Vec<(usize, Routine, usize)>) {
    let cleanup = retire.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(cleanup) = cleanup {
        cleanup();
    }
    for (index, (registration, routine, context)) in suspend.into_iter().enumerate() {
        suspend_trace::routine(index, registration, true);
        tracing::info!(index, "title: suspend routine started");
        routine(1, context as *mut c_void);
        tracing::info!(index, "title: suspend routine completed");
        suspend_trace::routine(index, registration, false);
    }
}

#[test]
fn window_close_retires_once_before_title_callbacks() {
    use std::sync::atomic::AtomicUsize;
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    extern "system" fn observe(_: u8, _: *mut c_void) {
        COUNT
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| Some(n * 10 + 2))
            .unwrap();
    }
    let retire: Retirement = Mutex::new(Some(Box::new(|| {
        COUNT.fetch_add(1, Ordering::SeqCst);
    })));
    run_suspend(&retire, vec![(0, observe, 0)]);
    run_suspend(&retire, vec![]);
    assert_eq!(COUNT.load(Ordering::SeqCst), 12);
}

fn finish_reason(worker_returned: bool, elapsed: Duration) -> &'static str {
    if worker_returned && elapsed < SUSPEND_DEADLINE {
        "suspended"
    } else {
        "did not finish suspending in time"
    }
}

fn begin_close(ending: &AtomicBool) -> bool {
    !ending.swap(true, Ordering::SeqCst)
}

#[test]
fn late_worker_cannot_claim_suspension_before_delayed_watchdog() {
    assert_eq!(finish_reason(true, Duration::from_millis(999)), "suspended");
    for ms in [1000, 1001] {
        assert_eq!(
            finish_reason(true, Duration::from_millis(ms)),
            "did not finish suspending in time"
        );
    }
    assert_eq!(
        finish_reason(false, SUSPEND_DEADLINE),
        "did not finish suspending in time"
    );
}

#[test]
fn duplicate_close_during_retirement_preserves_both_routines_in_order() {
    use std::sync::mpsc;
    static CALLS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    extern "system" fn record(quiesced: u8, context: *mut c_void) {
        CALLS
            .lock()
            .unwrap()
            .push(10 * quiesced as usize + context as usize);
    }
    let ending = AtomicBool::new(false);
    let (entered, active) = mpsc::channel();
    let (release, drain) = mpsc::channel();
    let retire: Retirement = Mutex::new(Some(Box::new(move || {
        entered.send(()).unwrap();
        drain.recv_timeout(Duration::from_secs(3)).unwrap();
        CALLS.lock().unwrap().push(0);
    })));
    assert!(begin_close(&ending));
    let worker = std::thread::spawn(move || {
        run_suspend(&retire, vec![(1, record, 1), (2, record, 2)]);
    });
    active.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(!begin_close(&ending));
    assert!(CALLS.lock().unwrap().is_empty());
    release.send(()).unwrap();
    worker.join().unwrap();
    assert!(!begin_close(&ending));
    assert_eq!(*CALLS.lock().unwrap(), [0, 11, 12]);
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    end_title_marked(why, then, false);
}

fn end_title_marked(why: &'static str, then: Box<dyn FnOnce() + Send>, window_close: bool) {
    static ENDING: AtomicBool = AtomicBool::new(false);
    if !begin_close(&ENDING) {
        return;
    }
    if window_close {
        suspend_trace::window_close_accepted(CONSOLE_HWND.load(Ordering::Relaxed));
        eprintln!("rph6 window close requested");
    }
    super::gameinput::title_exiting();
    crate::settings::window_lost_focus();
    let suspend = routines().clone();
    let started = std::time::Instant::now();
    suspend_trace::start(started);
    tracing::info!(routines = suspend.len(), "title: suspending ({why})");
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |worker_returned: bool| {
        let how = finish_reason(worker_returned, started.elapsed());
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        suspend_trace::finish(worker_returned);
        tracing::info!("title: ending ({how})");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        sentinel_tracy::thread_name("sentinel: title suspend routines");
        super::placement::title_thread();
        suspend_trace::event("retire", 0, 0);
        run_suspend(&RETIRE_MANAGED, suspend);
        finish(true);
    });
    std::thread::spawn(move || {
        let armed = started.elapsed();
        std::thread::sleep(SUSPEND_DEADLINE);
        suspend_trace::watchdog(armed);
        late(false);
    });
}

/// Set in the environment of a relaunched `sentinel`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "SENTINEL_RELAUNCHED_FROM";

/// Starts `sentinel` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunch: started"),
        Err(e) => tracing::warn!(%e, "relaunch: failed, the title just ends"),
    }
}

/// In a relaunched `sentinel`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = std::env::var(RELAUNCHED_FROM)
        .ok()
        .and_then(|h| h.parse::<usize>().ok())
    else {
        return;
    };
    // SAFETY: removing our own variable before any other thread reads it.
    unsafe { std::env::remove_var(RELAUNCHED_FROM) };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

fn end() {
    // Compiled host pipelines kept for the next run.
    sentinel_gpu::pipeline::save_pipeline_cache();
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}
