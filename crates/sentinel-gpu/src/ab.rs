//! One switch turned off and on by turns within a run (`SENTINEL_AB`).
//!
//! Two runs of one build and one environment differ by several percent at the
//! same draw count, more than most changes give. Turns a few seconds long in
//! one run meet the same scene, clocks and caches, and the change is told by
//! neighbouring turns.
//!
//! `SENTINEL_AB=<switch>[:<seconds>]`, with `<switch>` one of
//! `object_diff`, `early_start`, `bind_prologue`,
//! `object_helpers`, `touch_after_send`, `touch_always`,
//! `first_send`, `objects_first`, `small_batches`, `defer_close` and
//! `title_settings` (the values of `SENTINEL_TITLE_SETTINGS`), and turns
//! of 2 seconds where none are given. The switch's own variable is not read then. A turn is
//! told by the wall clock alone, so that the frame trace with
//! `SENTINEL_FRAME_UTC=1` needs no other mark: the switch is on while
//! `unix microseconds / turn` is odd. `scripts/rph6-ab.rs` reads it so.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switch {
    ObjectDiff,
    EarlyStart,
    BindPrologue,
    ObjectHelpers,
    TouchAfterSend,
    TouchAlways,
    FirstSend,
    ObjectsFirst,
    SmallBatches,
    DeferClose,
    TitleSettings,
}

const TURN_US: u64 = 2_000_000;

/// Whether the switch is on in this turn, taken once a frame ([`presented`]),
/// so that it holds still within one.
static ON: AtomicBool = AtomicBool::new(false);

fn parse(value: &str) -> Option<(Switch, u64)> {
    let (name, turn) = match value.split_once(':') {
        Some((name, seconds)) => {
            let seconds: u64 = seconds.parse().ok()?;
            (name, (1..=60).contains(&seconds).then_some(seconds * 1_000_000)?)
        }
        None => (value, TURN_US),
    };
    let switch = match name {
        "object_diff" => Switch::ObjectDiff,
        "early_start" => Switch::EarlyStart,
        "bind_prologue" => Switch::BindPrologue,
        "object_helpers" => Switch::ObjectHelpers,
        "touch_after_send" => Switch::TouchAfterSend,
        "touch_always" => Switch::TouchAlways,
        "first_send" => Switch::FirstSend,
        "objects_first" => Switch::ObjectsFirst,
        "small_batches" => Switch::SmallBatches,
        "defer_close" => Switch::DeferClose,
        "title_settings" => Switch::TitleSettings,
        _ => return None,
    };
    Some((switch, turn))
}

fn on_at(unix_us: u64, turn: u64) -> bool {
    unix_us / turn % 2 == 1
}

fn asked() -> Option<(Switch, u64)> {
    static ASKED: OnceLock<Option<(Switch, u64)>> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let value = std::env::var("SENTINEL_AB").ok().filter(|v| !v.is_empty())?;
        let asked = parse(&value);
        match asked {
            Some((switch, turn)) => tracing::info!(
                "ab: {switch:?} off and on by turns of {} s (SENTINEL_AB)",
                turn / 1_000_000
            ),
            None => tracing::warn!(value, "ab: SENTINEL_AB names no switch it can turn; not used"),
        }
        asked
    })
}

/// Whether `switch` is on now if it is the one being turned.
#[inline]
pub(crate) fn turned(switch: Switch) -> Option<bool> {
    asked()
        .filter(|(s, _)| *s == switch)
        .map(|_| ON.load(Relaxed))
}

/// `title_settings`: whether the values of `SENTINEL_TITLE_SETTINGS` are in
/// the title's settings in this turn; `None` where they are not turned.
pub fn title_settings() -> Option<bool> {
    turned(Switch::TitleSettings)
}

/// Once a frame, at its present.
pub(crate) fn presented() {
    if let Some((_, turn)) = asked() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        ON.store(on_at(now.as_micros() as u64, turn), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_and_its_turn_are_read_and_anything_else_is_refused() {
        assert_eq!(parse("object_diff"), Some((Switch::ObjectDiff, TURN_US)));
        assert_eq!(parse("early_start:4"), Some((Switch::EarlyStart, 4_000_000)));
        assert_eq!(parse("title_settings:8"), Some((Switch::TitleSettings, 8_000_000)));
        assert_eq!(parse("bind_prologue:60"), Some((Switch::BindPrologue, 60_000_000)));
        for bad in ["", "1", "early_start:", "early_start:0", "early_start:61", "early_start:x"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn turns_alternate_with_the_clock() {
        assert!(!on_at(0, 10) && !on_at(9, 10));
        assert!(on_at(10, 10) && on_at(19, 10));
        assert!(!on_at(20, 10));
    }
}