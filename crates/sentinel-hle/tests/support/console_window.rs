use super::*;

static SERIAL: Mutex<()> = Mutex::new(());
static SCAN_KEYS: Mutex<Option<Vec<(u32, u32)>>> = Mutex::new(None);

pub(crate) fn lock() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) fn mapped_key(scan: u32) -> Option<u32> {
    SCAN_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .map(|keys| {
            keys.iter()
                .find_map(|&(code, key)| (code == scan).then_some(key))
                .expect("closed-character scenarios require an explicit fake scan-code mapping")
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Consumed(LRESULT),
    /// The console dispatcher declined the message; no downstream handler is run.
    Forwarded,
}

/// Stored clipboard/IME/modifier data for one fake dispatch. The fake
/// window token is never passed to a Win32 call: this source is the only
/// platform text the shared dispatcher reads on the fake route.
#[derive(Clone, Default)]
pub(crate) struct FakeTextSource {
    pub(crate) clipboard_utf16: Option<Vec<u16>>,
    pub(crate) ime_result_utf16: Option<Vec<u16>>,
    pub(crate) control_down: bool,
    pub(crate) shift_down: bool,
}

impl ConsoleTextSource for FakeTextSource {
    fn control_down(&self) -> bool {
        self.control_down
    }

    fn shift_down(&self) -> bool {
        self.shift_down
    }

    fn clipboard_utf16(&self) -> Option<Vec<u16>> {
        self.clipboard_utf16.clone()
    }

    fn ime_result_utf16(&self) -> Option<Vec<u16>> {
        self.ime_result_utf16.clone()
    }
}

/// No HWND is created. The token is passed only to the shared console dispatcher.
pub(crate) struct FakeWindow {
    pub(crate) hwnd: usize,
    previous_hwnd: usize,
    previous_keys: Vec<u32>,
    previous_mouse: usize,
    previous_scan_keys: Option<Vec<(u32, u32)>>,
    previous_ime: ConsoleImeState,
    clipboard_utf16: Option<Vec<u16>>,
    ime_result_utf16: Option<Vec<u16>>,
    control_down: bool,
    shift_down: bool,
    pub(crate) forwarded: Vec<(u32, WPARAM, LPARAM)>,
}

impl FakeWindow {
    pub(crate) fn new(_serial: &MutexGuard<'static, ()>) -> Self {
        let hwnd = 0xC0_501E;
        let previous_hwnd = CONSOLE_HWND.swap(hwnd, Ordering::SeqCst);
        let previous_keys = std::mem::take(
            &mut *CONSOLE_SWALLOWED_KEYS
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let previous_mouse = CONSOLE_MOUSE_HELD.swap(0, Ordering::SeqCst);
        let previous_ime = std::mem::take(
            &mut *CONSOLE_IME_STATE
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let previous_scan_keys = SCAN_KEYS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .replace(vec![
                (0, 0),
                (0x1e, 0x41),
                (0x11, 0x57),
                (0x1c, 0x0d),
                (0x44, 0x79),
                (0x0e, 0x08),
                (0x0f, 0x09),
                (0x01, 0x1b),
            ]);
        Self {
            hwnd,
            previous_hwnd,
            previous_keys,
            previous_mouse,
            previous_scan_keys,
            previous_ime,
            clipboard_utf16: None,
            ime_result_utf16: None,
            control_down: false,
            shift_down: false,
            forwarded: Vec::new(),
        }
    }

    pub(crate) fn set_clipboard_utf16(&mut self, units: Option<Vec<u16>>) {
        self.clipboard_utf16 = units;
    }

    pub(crate) fn set_clipboard_text(&mut self, text: Option<&str>) {
        self.clipboard_utf16 = text.map(|value| value.encode_utf16().collect());
    }

    pub(crate) fn set_ime_result_utf16(&mut self, units: Option<Vec<u16>>) {
        self.ime_result_utf16 = units;
    }

    pub(crate) fn set_ime_result_text(&mut self, text: Option<&str>) {
        self.ime_result_utf16 = text.map(|value| value.encode_utf16().collect());
    }

    pub(crate) fn set_control_down(&mut self, down: bool) {
        self.control_down = down;
    }

    pub(crate) fn set_shift_down(&mut self, down: bool) {
        self.shift_down = down;
    }

    fn text_source(&self) -> FakeTextSource {
        FakeTextSource {
            clipboard_utf16: self.clipboard_utf16.clone(),
            ime_result_utf16: self.ime_result_utf16.clone(),
            control_down: self.control_down,
            shift_down: self.shift_down,
        }
    }

    pub(crate) fn send(&mut self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Delivery {
        self.send_to(self.hwnd, message, wparam, lparam)
    }

    pub(crate) fn send_to(
        &mut self,
        hwnd: usize,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Delivery {
        let source = self.text_source();
        let answer =
            console_window_message_with_source(hwnd as HWND, message, wparam, lparam, &source);
        match answer {
            Some(result) => Delivery::Consumed(result),
            None => {
                self.forwarded.push((message, wparam, lparam));
                Delivery::Forwarded
            }
        }
    }
}

impl Drop for FakeWindow {
    fn drop(&mut self) {
        CONSOLE_HWND.store(self.previous_hwnd, Ordering::SeqCst);
        *CONSOLE_SWALLOWED_KEYS
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = std::mem::take(&mut self.previous_keys);
        CONSOLE_MOUSE_HELD.store(self.previous_mouse, Ordering::SeqCst);
        *CONSOLE_IME_STATE
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = std::mem::take(&mut self.previous_ime);
        *SCAN_KEYS.lock().unwrap_or_else(|error| error.into_inner()) =
            self.previous_scan_keys.take();
    }
}
