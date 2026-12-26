//! Test-only fake mouse-capture transport for the console harness.
//!
//! Included only under `cfg(test)` as `mouse::console_harness`, so this code
//! can reach the simple mouse path's private globals. The native (`mnk`)
//! path's globals are reached through its own `cfg(test)` seed/snapshot
//! helpers in `mnk.rs`; only the state listed there is exposed.
//!
//! While a [`Guard`] is installed the fabricated `hwnd` token is never sent
//! to Win32: `request_capture` enqueues instead of posting, `set_capture`
//! and `mnk::apply_capture` keep their state updates but skip every OS
//! cursor/window call, foreground checks read [`is_focused`] instead of
//! `GetForegroundWindow`, and raw-input registration only seeds state. The
//! queue is deliberately not applied inside `request_capture`: menu capture
//! transitions run while the settings state lock is held, and applying a
//! capture there would deadlock on `settings::is_open`. The harness drains
//! the queue after the originating call returns and feeds each entry to the
//! real `console_window_message` / `apply_menu_capture_message` route.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;

use super::*;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static FOCUSED: AtomicBool = AtomicBool::new(false);
static QUEUE: Mutex<VecDeque<(usize, bool)>> = Mutex::new(VecDeque::new());

fn lock_queue() -> std::sync::MutexGuard<'static, VecDeque<(usize, bool)>> {
    QUEUE.lock().unwrap_or_else(|error| error.into_inner())
}

/// Capture state of both mouse paths, as the harness asserts on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureSnapshot {
    pub(crate) simple_captured: bool,
    pub(crate) native_captured: bool,
    pub(crate) simple_restore_pending: bool,
    pub(crate) native_restore_pending: bool,
    pub(crate) simple_hwnd: usize,
    pub(crate) native_hwnd: usize,
}

#[derive(Clone, Copy)]
struct MousePrevious {
    hwnd: usize,
    captured: bool,
    menu_captured: bool,
    registered: bool,
    raw_dx: i32,
    raw_dy: i32,
    wheel_accum: i32,
    mouse_buttons: u32,
    look_filter: (f32, f32, Option<Instant>, Option<Instant>),
}

/// RAII handle for one installed fake transport. Dropping it deactivates the
/// transport and restores every atomic (and the transient filter/latch
/// state) the install or the paths under test touched, plus the pending
/// queue, so harness tests cannot contaminate each other or other unit
/// tests. The harness serializes its own tests under a lock, so installs
/// never race in practice; the saved previous values still make nesting
/// restore in stack order.
pub(crate) struct Guard {
    mouse: MousePrevious,
    native: crate::modules::gameinput::mnk::CaptureHarnessState,
    queue: VecDeque<(usize, bool)>,
    active: bool,
    focused: bool,
}

/// Installs the fake transport for `hwnd` (a fabricated token, never a real
/// window), seeding the simple path with `simple_captured` and the native
/// path with `native_captured`, both focused and with no restore pending.
pub(crate) fn install(hwnd: usize, simple_captured: bool, native_captured: bool) -> Guard {
    let queue = std::mem::take(&mut *lock_queue());
    let active = ACTIVE.swap(true, Ordering::SeqCst);
    let focused = FOCUSED.swap(true, Ordering::SeqCst);
    let native = crate::modules::gameinput::mnk::capture_harness_seed(hwnd, native_captured);

    let look_filter = {
        let filter = LOOK_FILTER
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (filter.vx, filter.vy, filter.last, filter.last_motion)
    };
    let mouse = MousePrevious {
        hwnd: GAME_HWND.load(Ordering::SeqCst),
        captured: CAPTURED.load(Ordering::SeqCst),
        menu_captured: MENU_CAPTURED.load(Ordering::SeqCst),
        registered: REGISTERED.load(Ordering::SeqCst),
        raw_dx: RAW_DX.load(Ordering::SeqCst),
        raw_dy: RAW_DY.load(Ordering::SeqCst),
        wheel_accum: WHEEL_ACCUM.load(Ordering::SeqCst),
        mouse_buttons: MOUSE_BUTTONS.load(Ordering::SeqCst),
        look_filter,
    };

    GAME_HWND.store(hwnd, Ordering::SeqCst);
    CAPTURED.store(simple_captured, Ordering::SeqCst);
    MENU_CAPTURED.store(false, Ordering::SeqCst);
    // Seeded so a window message can never trigger a real raw-input
    // registration against the fabricated token.
    REGISTERED.store(true, Ordering::SeqCst);
    RAW_DX.store(0, Ordering::Relaxed);
    RAW_DY.store(0, Ordering::Relaxed);
    WHEEL_ACCUM.store(0, Ordering::Relaxed);
    MOUSE_BUTTONS.store(0, Ordering::Relaxed);
    if let Ok(mut filter) = LOOK_FILTER.lock() {
        filter.vx = 0.0;
        filter.vy = 0.0;
        filter.last = None;
        filter.last_motion = None;
    }

    Guard {
        mouse,
        native,
        queue,
        active,
        focused,
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Restore every global while ACTIVE is still true, and store the
        // previous ACTIVE last, so no reader can take a production OS branch
        // with the fabricated hwnd still seeded.
        GAME_HWND.store(self.mouse.hwnd, Ordering::SeqCst);
        CAPTURED.store(self.mouse.captured, Ordering::SeqCst);
        MENU_CAPTURED.store(self.mouse.menu_captured, Ordering::SeqCst);
        REGISTERED.store(self.mouse.registered, Ordering::SeqCst);
        RAW_DX.store(self.mouse.raw_dx, Ordering::SeqCst);
        RAW_DY.store(self.mouse.raw_dy, Ordering::SeqCst);
        WHEEL_ACCUM.store(self.mouse.wheel_accum, Ordering::SeqCst);
        MOUSE_BUTTONS.store(self.mouse.mouse_buttons, Ordering::SeqCst);
        if let Ok(mut filter) = LOOK_FILTER.lock() {
            filter.vx = self.mouse.look_filter.0;
            filter.vy = self.mouse.look_filter.1;
            filter.last = self.mouse.look_filter.2;
            filter.last_motion = self.mouse.look_filter.3;
        }

        crate::modules::gameinput::mnk::capture_harness_restore(self.native);
        *lock_queue() = std::mem::take(&mut self.queue);
        FOCUSED.store(self.focused, Ordering::SeqCst);
        ACTIVE.store(self.active, Ordering::SeqCst);
    }
}

/// Whether the fake transport is currently installed.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

/// The fake foreground state: active and focused. Production-shaped
/// foreground checks use this instead of `GetForegroundWindow` while active.
pub(crate) fn is_focused() -> bool {
    is_active() && FOCUSED.load(Ordering::SeqCst)
}

pub(crate) fn set_focused(focused: bool) {
    FOCUSED.store(focused, Ordering::SeqCst);
}

/// Queues one `(hwnd, capture)` post for the harness to pump through the
/// real capture-message route after the current caller returns.
pub(crate) fn enqueue(hwnd: usize, capture: bool) {
    lock_queue().push_back((hwnd, capture));
}

/// Takes every queued message in order. The queue lock is released before
/// this returns, so the caller applies messages with no transport lock held.
pub(crate) fn drain_messages() -> Vec<(usize, bool)> {
    std::mem::take(&mut *lock_queue()).into_iter().collect()
}

pub(crate) fn snapshot() -> CaptureSnapshot {
    let (native_captured, native_restore_pending, native_hwnd) =
        crate::modules::gameinput::mnk::capture_harness_values();
    CaptureSnapshot {
        simple_captured: CAPTURED.load(Ordering::SeqCst),
        native_captured,
        simple_restore_pending: MENU_CAPTURED.load(Ordering::SeqCst),
        native_restore_pending,
        simple_hwnd: GAME_HWND.load(Ordering::SeqCst),
        native_hwnd,
    }
}
