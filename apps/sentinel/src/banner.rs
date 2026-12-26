//! The Sentinel Interactive startup mark.
//!
//! The mark is three rows of two blocks, the same shape as
//! `assets/sentinel-logo.ico`. It prints to stderr only when stderr is a
//! terminal, so piped output stays clean. `--no-banner` or
//! `SENTINEL_NO_BANNER=1` turns it off.

use std::io::{IsTerminal, Write};
use std::time::Duration;

const MARK: &str = "  \u{2588}\u{2588} \u{2588}\u{2588}";

pub fn print(disabled: bool) {
    if disabled
        || std::env::var_os("SENTINEL_NO_BANNER").is_some_and(|v| v.to_string_lossy() == "1")
    {
        return;
    }
    if !std::io::stderr().is_terminal() && !forced_for_test() {
        return;
    }
    let previous = enable_utf8_console();

    let version = option_env!("SENTINEL_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    let lines = [
        format!("{MARK}   SENTINEL INTERACTIVE"),
        format!("{MARK}   Sentinel AMD {version}"),
        MARK.to_owned(),
    ];
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err);
    for line in lines {
        let _ = writeln!(err, "{line}");
        let _ = err.flush();
        std::thread::sleep(Duration::from_millis(40));
    }
    let _ = writeln!(err);
    drop(err);
    restore_console(previous);
}

/// Debug builds can render the mark into a captured shell. Release builds
/// ignore the variable.
fn forced_for_test() -> bool {
    cfg!(debug_assertions) && std::env::var_os("SENTINEL_BANNER_FORCE").is_some()
}

#[cfg(windows)]
fn enable_utf8_console() -> u32 {
    use windows_sys::Win32::System::Console::{GetConsoleOutputCP, SetConsoleOutputCP};

    // SAFETY: reads and sets the code page of this process's own console. A
    // failure leaves the banner readable as ASCII boxes, so it is ignored.
    unsafe {
        let previous = GetConsoleOutputCP();
        if previous != 65001 {
            SetConsoleOutputCP(65001);
        }
        previous
    }
}

#[cfg(not(windows))]
fn enable_utf8_console() -> u32 {
    0
}

#[cfg(windows)]
fn restore_console(previous: u32) {
    use windows_sys::Win32::System::Console::SetConsoleOutputCP;

    if previous != 0 && previous != 65001 {
        // SAFETY: restores the code page read before the banner changed it.
        unsafe {
            SetConsoleOutputCP(previous);
        }
    }
}

#[cfg(not(windows))]
fn restore_console(_previous: u32) {}
