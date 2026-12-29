//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! An optimization read by [`env_bool`] defaults to ON; set `<FLAG>=0` or
//! `<FLAG>=off` to disable it for A/B testing without rebuilding. One read by
//! [`env_opt_in`] is off until asked for.

use std::sync::OnceLock;

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = std::env::var_os(var).is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"));
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// A switch that is off unless its variable is `1`, `on` or `true`.
#[inline]
pub(crate) fn env_opt_in(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = std::env::var_os(var)
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true"));
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "SENTINEL_FAST_HEAP_TABLES", "fast heap table cache")
}

/// Memory the CPU writes and shaders read at nearly every draw is read from
/// the card's own memory on hosts without a GPU upload heap
/// (`crate::cardmirror`).
#[inline]
pub(crate) fn card_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_CARD_TABLES",
        "slot lists, constants and tables in the card's memory",
    )
}

/// Records the bind copies (scratch memory and tables in the card's memory)
/// ahead of a submission in a list on the submission's own host queue, first
/// in the queue's `ExecuteCommandLists` call, instead of copying them on the
/// copy queue (`crate::host`, `SENTINEL_BIND_PROLOGUE=1`). Off by default:
/// the copy-queue waits it would remove have not been measured.
#[inline]
pub(crate) fn bind_prologue() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::BindPrologue) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_BIND_PROLOGUE",
        "bind copies in the submission's own command list",
    )
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_OPT_COPY_BATCH",
        "copy-upload batching & coalescing",
    )
}

/// A write lock's close sends the bytes of the object that changed, not all
/// of it (`crate::sentbytes`).
///
/// Off by default: turned within one run of build `c44cadc` it took 0.6 ms a
/// frame off the card's work, cost the submitting thread 0.4 ms, and left the
/// frame time as it was.
#[inline]
pub(crate) fn object_diff() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::ObjectDiff) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_OBJECT_DIFF",
        "buffer objects' changed bytes sent alone",
    )
}

/// Helper threads read buffer objects for a submission while its lists are
/// prepared (`crate::host`, `objects`). Off by default: a run of build
/// `4186e6f` read some 3 MB a frame there, 0.3 ms of the submitting thread at
/// most, and turning it within the run changed no frame time.
#[inline]
pub(crate) fn object_helpers() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::ObjectHelpers) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_OBJECT_HELPERS",
        "buffer objects read by helpers at a submission",
    )
}

/// What a graphics submission touches is gathered after its lists are sent
/// where no compute flight can ask for it (`crate::host`, `Touch`).
#[inline]
pub(crate) fn touch_after_send() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::TouchAfterSend) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_TOUCH_AFTER_SEND",
        "a submission's touches gathered once it is sent",
    )
}

/// Graphics submissions gather what they touch whether or not the title uses
/// its compute queues (`crate::host`, `touch_wanted`).
#[inline]
pub(crate) fn touch_always() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::TouchAlways) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_TOUCH_ALWAYS",
        "a submission's touches gathered with no compute work about",
    )
}

/// What waits for the copy queue is sent once as a submission's preparation
/// begins, beside the drain at its end (`crate::host`).
#[inline]
pub(crate) fn first_send() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::FirstSend) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_FIRST_SEND",
        "waiting copies sent before a submission is prepared",
    )
}

/// Objects used under an open write lock are read before a submission's first
/// copy send, not behind its preparation (`crate::host`, `objects`).
#[inline]
pub(crate) fn objects_first() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::ObjectsFirst) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_OBJECTS_FIRST",
        "objects used under a lock sent with a submission's first copies",
    )
}

/// The copy worker is woken for a quarter of the usual batch
/// (`crate::heapfeed`, `Pending`).
#[inline]
pub(crate) fn small_copy_batches() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::SmallBatches) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_SMALL_COPY_BATCHES",
        "waiting copies sent in smaller batches",
    )
}

/// A test's [`copies_beside`], on whichever thread asks.
#[cfg(test)]
pub(crate) static BESIDE_FOR_TEST: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

/// The copy worker sends while a submission is being prepared, in smaller
/// batches, and lists that would carry next to nothing are not made
/// (`crate::host::copywindow`, `SENTINEL_COPIES_BESIDE=1`). Off by default:
/// not measured in the game yet.
#[inline]
pub(crate) fn copies_beside() -> bool {
    #[cfg(test)]
    if let Some(on) = *BESIDE_FOR_TEST.lock().unwrap() {
        return on;
    }
    if let Some(on) = crate::ab::turned(crate::ab::Switch::CopiesBeside) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_COPIES_BESIDE",
        "waiting copies sent beside a submission's preparation",
    )
}

/// A test's [`submit_line`]: on.
#[cfg(test)]
pub(crate) static LINE_FOR_TEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A test's [`idle_feed`] and [`dry_copies`], on whichever thread asks.
#[cfg(test)]
pub(crate) static IDLE_FOR_TEST: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

/// Copies and texture uploads that wait for the next submission are sent
/// while the graphics queue has nothing to run (`crate::host::idlefeed`,
/// `SENTINEL_IDLE_FEED=1`). Off by default: its A/B in the game showed no
/// change.
#[inline]
pub(crate) fn idle_feed() -> bool {
    #[cfg(test)]
    if let Some(on) = *IDLE_FOR_TEST.lock().unwrap() {
        return on;
    }
    if let Some(on) = crate::ab::turned(crate::ab::Switch::IdleFeed) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_IDLE_FEED",
        "waiting copies and textures sent while the graphics queue is dry",
    )
}

/// A submission's last copies go on the graphics queue itself where it has
/// nothing to run (`crate::host::idlefeed`, `SENTINEL_DRY_COPIES=1`). Off by
/// default: frames took longer with it in its A/B in the game.
#[inline]
pub(crate) fn dry_copies() -> bool {
    #[cfg(test)]
    if let Some(on) = *IDLE_FOR_TEST.lock().unwrap() {
        return on;
    }
    if let Some(on) = crate::ab::turned(crate::ab::Switch::DryCopies) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_DRY_COPIES",
        "last copies on a dry graphics queue",
    )
}

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_OPT_VIEW_MIRROR",
        "descriptor view mirror fast path",
    )
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_OPT_LIST_REUSE",
        "command-list reset/recycle fast path",
    )
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// A memory value a queue stands at is read every few microseconds at
/// first, not after a sleep (`crate::queue`, the value watcher).
#[inline]
pub(crate) fn close_value_watch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_CLOSE_VALUE_WATCH",
        "queue memory values watched without sleeping at first",
    )
}

/// The threads that land flights and send what they free run ahead of the
/// title's (`crate::host::ahead_of_title`).
#[inline]
pub(crate) fn landing_priority() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_LANDING_PRIORITY",
        "landing threads above the title's",
    )
}

/// The first lists of a long submission go to a card with little left to run
/// before the rest are prepared (`crate::host`, `leads`).
///
/// Off by default: turned within one run of build `c44cadc` it was no faster
/// (0.3 ms a frame slower, twice the error at most), cost the submitting
/// thread 0.4 ms and made four submissions and four copy waits more a frame.
#[inline]
pub(crate) fn early_start() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::EarlyStart) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_EARLY_START",
        "long submissions sent in parts to a card with little to run",
    )
}

/// The title's submissions, signals and presents are made by a thread of the
/// layer's, in their order, and its calls return at once
/// (`crate::submitline`, `SENTINEL_SUBMIT_LINE=1`). Off by default: its A/B
/// in the game showed no change.
#[inline]
pub(crate) fn submit_line() -> bool {
    #[cfg(test)]
    if LINE_FOR_TEST.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    if let Some(on) = crate::ab::turned(crate::ab::Switch::SubmitLine) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_SUBMIT_LINE",
        "submissions and presents made by a thread of the layer's",
    )
}

/// What a bind reads of a pipeline is asked into the caches when the title
/// sets it (`crate::bindahead`).
#[inline]
pub(crate) fn bind_ahead() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::BindAhead) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "SENTINEL_BIND_AHEAD",
        "pipeline layouts fetched when a pipeline is set",
    )
}

/// The staged views a table's list is about to take are asked into the
/// caches some entries at a time (`crate::descriptor::stage::ahead`).
#[inline]
pub(crate) fn entries_ahead() -> bool {
    if let Some(on) = crate::ab::turned(crate::ab::Switch::EntriesAhead) {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(
        &ON,
        "SENTINEL_ENTRIES_AHEAD",
        "staged views fetched some table entries at a time",
    )
}

/// Splits the card's idle time and the title's `ExecuteCommandLists` calls
/// by cause and phase (`crate::waitcause`), logged as key=value lines
/// beside the card clock.
#[inline]
pub(crate) fn idle_causes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_opt_in(&ON, "SENTINEL_IDLE_CAUSES", "card idle and submit call causes")
}
