//! Poison/resume journal for background compiles.
//!
//! Before a background compile (one no draw or waiting title thread asked
//! for) its title pipeline key is appended to `pipeline-journal.txt` in the
//! pipeline cache folder, and after it (in `Drop`, so success, refusal and
//! panic all remove it) a line removes it. Appends are plain writes, never
//! flushed to the disk; the file's header names the adapter and driver
//! identity, so a driver update starts it and the poison list empty.
//!
//! On the next start the keys still in the journal are those a crash left
//! between their two lines. A key is poisoned only after it is left over
//! in two consecutive runs (`pipeline-poison.txt` keeps the first), and
//! only when at most [`MAX_LEFTOVERS`] keys were left over; a clean end
//! (`clean_end`) truncates the journal, so a normal exit leaves none, a
//! single kill or power cut leaves at most a first strike, and a run that
//! compiled the key and removed it clears its strike. Background workers
//! skip poisoned keys (logged once with its shaders), while a draw that
//! needs one still compiles it and clears the poison on success.
//!
//! `SENTINEL_PIPELINE_POISON=0` or `off` turns it off. A corrupt or
//! truncated journal or poison file is ignored.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::permits;

const JOURNAL_FILE: &str = "pipeline-journal.txt";
const POISON_FILE: &str = "pipeline-poison.txt";

/// Keys left over by one run beyond this are not counted (a crash leaves
/// at most the workers' in-flight compiles).
const MAX_LEFTOVERS: usize = 64;

fn parse_switch(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_switch(std::env::var("SENTINEL_PIPELINE_POISON").ok().as_deref());
        tracing::info!(on, "pipelines: background compile poison journal (SENTINEL_PIPELINE_POISON)");
        on
    })
}

fn is_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

fn header(id: &str) -> String {
    format!("id {id}\n")
}

fn identity_of(identity: &str) -> String {
    blake3::hash(identity.as_bytes()).to_hex()[..16].to_owned()
}

/// The previous run's in-flight keys from `text`, or `None` if its header
/// is missing, torn or of another identity. A torn last line is ignored.
fn parse_journal(text: &str, id: &str) -> Option<HashMap<String, String>> {
    let mut lines = text.split_inclusive('\n');
    if lines.next()? != header(id) {
        return None;
    }
    let mut active = HashMap::new();
    for line in lines {
        let Some(line) = line.strip_suffix('\n') else {
            break;
        };
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("+ ") {
            let Some((key, shaders)) = rest.split_once(' ') else {
                continue;
            };
            if is_key(key) {
                active.insert(key.to_owned(), shaders.trim().to_owned());
            }
        } else if let Some(key) = line.strip_prefix("- ") {
            active.remove(key.trim());
        }
    }
    Some(active)
}

/// The poison file: `(poisoned, pending first strikes)`, or `None` if its
/// header is missing or of another identity.
fn parse_poison(
    text: &str,
    id: &str,
) -> Option<(HashMap<String, String>, HashMap<String, String>)> {
    let mut lines = text.split_inclusive('\n');
    if lines.next()? != header(id) {
        return None;
    }
    let mut poisoned = HashMap::new();
    let mut pending = HashMap::new();
    for line in lines {
        let Some(line) = line.strip_suffix('\n') else {
            break;
        };
        let line = line.trim_end_matches('\r');
        let mut parts = line.splitn(3, '\t');
        let Some(count) = parts.next().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let Some(key) = parts.next().filter(|k| is_key(k)) else {
            continue;
        };
        let hashes = parts.next().unwrap_or("").trim().to_owned();
        if count >= 2 {
            poisoned.insert(key.to_owned(), hashes);
            pending.remove(key);
        } else if count == 1 && !poisoned.contains_key(key) {
            pending.insert(key.to_owned(), hashes);
        }
    }
    Some((poisoned, pending))
}

fn poison_text(id: &str, poisoned: &HashMap<String, String>, pending: &HashMap<String, String>) -> String {
    let mut text = header(id);
    for (key, hashes) in pending {
        text.push_str(&format!("1\t{key}\t{hashes}\n"));
    }
    for (key, hashes) in poisoned {
        text.push_str(&format!("2\t{key}\t{hashes}\n"));
    }
    text
}

fn write_atomic(path: &Path, text: &str) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

struct State {
    /// Keys recorded in the journal now (the current run's background
    /// compiles), with their shaders.
    active: HashMap<String, String>,
    poisoned: HashMap<String, String>,
    /// One leftover so far; a second consecutive one poisons.
    pending: HashMap<String, String>,
    logged: HashSet<String>,
    closed: bool,
    file: Option<File>,
}

/// One run's journal, in `dir`.
pub(crate) struct Journal {
    dir: PathBuf,
    id: String,
    state: Mutex<State>,
}

impl Journal {
    /// Opens the journal in `dir` for `identity`: consumes the previous
    /// run's leftovers (applying the poisoning rule) and starts a fresh
    /// journal for this run. `None` with `enabled` false.
    fn open(dir: &Path, identity: &str, enabled: bool) -> Option<Journal> {
        if !enabled {
            return None;
        }
        let id = identity_of(identity);
        let journal_path = dir.join(JOURNAL_FILE);
        let poison_path = dir.join(POISON_FILE);
        let previous = std::fs::read_to_string(&journal_path)
            .ok()
            .and_then(|text| parse_journal(&text, &id))
            .unwrap_or_default();
        let (mut poisoned, old_pending) = std::fs::read_to_string(&poison_path)
            .ok()
            .and_then(|text| parse_poison(&text, &id))
            .unwrap_or_default();
        let leftovers = previous.len();
        let mut pending = HashMap::new();
        if leftovers <= MAX_LEFTOVERS {
            for (key, hashes) in previous {
                let strikes = if poisoned.contains_key(&key) {
                    2
                } else {
                    u32::from(old_pending.contains_key(&key))
                };
                if strikes + 1 >= 2 {
                    if !poisoned.contains_key(&key) {
                        tracing::warn!(
                            pipeline = %key,
                            shaders = %hashes,
                            "pipelines: left over in two runs, poisoned for background workers (a draw still compiles it)"
                        );
                    }
                    poisoned.insert(key, hashes);
                } else {
                    pending.insert(key, hashes);
                }
            }
        } else if leftovers > 0 {
            tracing::warn!(
                leftovers,
                limit = MAX_LEFTOVERS,
                "pipelines: too many journal keys left over, ignored"
            );
        }
        let _ = std::fs::create_dir_all(dir);
        write_atomic(
            &poison_path,
            &poison_text(&id, &poisoned, &pending),
        );
        let text = header(&id);
        let _ = std::fs::write(&journal_path, &text);
        let file = OpenOptions::new().append(true).open(&journal_path).ok();
        if leftovers > 0 || !poisoned.is_empty() {
            tracing::info!(
                leftovers,
                poisoned = poisoned.len(),
                "pipelines: background compile journal resumed"
            );
        }
        Some(Journal {
            dir: dir.to_path_buf(),
            id,
            state: Mutex::new(State {
                active: HashMap::new(),
                poisoned,
                pending,
                logged: HashSet::new(),
                closed: false,
                file,
            }),
        })
    }

    fn append(&self, state: &mut State, line: &str) {
        if let Some(file) = state.file.as_mut() {
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// Whether `key` is poisoned for background work now.
    fn is_poisoned(&self, key: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.poisoned.contains_key(key)
    }

    /// Logs a poisoned background skip once per key; whether it was logged
    /// now.
    fn log_skip(&self, key: &str, shaders: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.logged.insert(key.to_owned()) {
            return false;
        }
        tracing::warn!(
            pipeline = %key,
            shaders = %shaders,
            "pipelines: poisoned pipeline skipped in the background; a draw that needs it still compiles it"
        );
        true
    }

    /// Records that a background compile of `key` is beginning.
    fn begin(&self, key: &str, shaders: &str) {
        if !is_key(key) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        let clean = shaders.replace(['\r', '\n', '\t'], " ");
        state.active.insert(key.to_owned(), clean.clone());
        self.append(&mut state, &format!("+ {key} {clean}\n"));
    }

    /// Records that the background compile of `key` ended.
    fn end(&self, key: &str) {
        if !is_key(key) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        state.active.remove(key);
        self.append(&mut state, &format!("- {key}\n"));
    }

    /// The pipeline compiled (or loaded from its blob) successfully: it is
    /// not poisoned, nor carrying a first strike.
    fn succeeded(&self, key: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let changed = state.poisoned.remove(key).is_some() | state.pending.remove(key).is_some();
        if changed {
            write_atomic(
                &self.dir.join(POISON_FILE),
                &poison_text(&self.id, &state.poisoned, &state.pending),
            );
        }
    }

    /// A clean end: forget this run's in-flight keys.
    fn clean_end(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        state.closed = true;
        state.active.clear();
        state.file.take();
        let _ = std::fs::write(self.dir.join(JOURNAL_FILE), header(&self.id));
    }
}

/// The adapter and driver identity the journal is keyed on.
fn host_identity() -> String {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter3, IDXGIDevice, IDXGIFactory4,
    };
    use windows::core::Interface;
    let Some(host) = crate::host::host() else {
        return "no host".to_owned();
    };
    let ids = host.adapter_ids();
    let name = host.adapter_name();
    let luid = unsafe { host.device.GetAdapterLuid() };
    let adapter = unsafe {
        CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter3>(luid))
    }
    .ok();
    let driver = adapter
        .as_ref()
        .and_then(|a| unsafe { a.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok())
        .map(crate::amdgen::driver_version)
        .unwrap_or_default();
    let desc = adapter
        .as_ref()
        .and_then(|a| unsafe { a.GetDesc1() }.ok())
        .map(|d| {
            let end = d
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(d.Description.len());
            String::from_utf16_lossy(&d.Description[..end])
        })
        .unwrap_or_default();
    format!("{ids:?}|{name}|{desc}|{driver}")
}

static JOURNAL: OnceLock<Option<Journal>> = OnceLock::new();

fn journal() -> Option<&'static Journal> {
    JOURNAL
        .get_or_init(|| {
            let on = enabled();
            let dir = super::blobs::dir()?;
            let identity = host_identity();
            Journal::open(dir, &identity, on)
        })
        .as_ref()
}

/// Starts the journal (loads the previous run's leftovers) once the cache
/// folder and host are known.
pub(crate) fn startup() {
    let _ = journal();
}

thread_local! {
    /// This thread's make was skipped. Per thread: a make runs whole on one
    /// worker, and one that cleared or took another's flag left that
    /// pipeline standing as refused, so its draws were never made.
    static SKIPPED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn reset_skipped() {
    SKIPPED.set(false);
}

pub(crate) fn take_poison_skipped() -> bool {
    SKIPPED.replace(false)
}

/// Whether the current background compile must be skipped: its key is
/// poisoned. Logs once per key with its shaders and sets the flag
/// [`take_poison_skipped`] reads.
pub(crate) fn skip_poisoned() -> bool {
    if !permits::current_background() {
        return false;
    }
    let Some(job) = permits::current_job() else {
        return false;
    };
    let Some(journal) = journal() else {
        return false;
    };
    if !journal.is_poisoned(&job.key) {
        return false;
    }
    journal.log_skip(&job.key, &job.shaders);
    SKIPPED.set(true);
    true
}

/// Records the current background compile before the host is called; the
/// returned guard removes it when dropped.
pub(crate) struct Recorded {
    key: String,
}

impl Drop for Recorded {
    fn drop(&mut self) {
        if let Some(journal) = journal() {
            journal.end(&self.key);
        }
    }
}

/// Records a background compile now; `None` for light or demanded work.
pub(crate) fn record_background() -> Option<Recorded> {
    if !permits::current_background() {
        return None;
    }
    let job = permits::current_job()?;
    let journal = journal()?;
    journal.begin(&job.key, &job.shaders);
    Some(Recorded { key: job.key })
}

/// The pipeline with `key` was made (or loaded) successfully: clear any
/// poison or first strike.
pub(crate) fn succeeded(key: &str) {
    if let Some(journal) = journal() {
        journal.succeeded(key);
    }
}

/// At a clean end of the run: forget the in-flight keys.
pub(crate) fn clean_end() {
    if let Some(Some(journal)) = JOURNAL.get() {
        journal.clean_end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skip_is_seen_by_the_worker_that_skipped_only() {
        SKIPPED.set(true);
        std::thread::spawn(|| {
            assert!(!take_poison_skipped());
            reset_skipped();
        })
        .join()
        .unwrap();
        assert!(take_poison_skipped());
        assert!(!take_poison_skipped());
    }
    use std::sync::atomic::AtomicUsize;

    fn key(n: u8) -> String {
        format!("{:032x}", n)
    }

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Temp {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join("opencode").join(format!(
                "sentinel-journal-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Temp(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn switch_parses_off_values() {
        assert!(parse_switch(None));
        assert!(parse_switch(Some("1")));
        for off in ["0", "off", "false", "no", " OFF "] {
            assert!(!parse_switch(Some(off)));
        }
    }

    #[test]
    fn round_trip_records_and_clears_a_background_compile() {
        let tmp = Temp::new();
        let j = Journal::open(&tmp.0, "gpu-a-driver-1", true).unwrap();
        j.begin(&key(1), "[mesh aaaa, pixel bbbb]");
        let text = std::fs::read_to_string(tmp.0.join(JOURNAL_FILE)).unwrap();
        assert!(text.contains(&format!("+ {} ", key(1))));
        assert!(text.contains("[mesh aaaa, pixel bbbb]"));
        j.end(&key(1));
        let text = std::fs::read_to_string(tmp.0.join(JOURNAL_FILE)).unwrap();
        assert!(text.contains(&format!("- {}", key(1))));
        j.clean_end();
        let j = Journal::open(&tmp.0, "gpu-a-driver-1", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
    }

    #[test]
    fn one_leftover_is_a_strike_and_two_are_poison() {
        let tmp = Temp::new();
        // Run 1 crashes mid-compile.
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        j.begin(&key(1), "shaders1");
        drop(j);
        // Run 2 sees one strike, not poison.
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
        j.begin(&key(1), "shaders1");
        drop(j);
        // Run 3 sees two consecutive leftovers: poisoned.
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(j.is_poisoned(&key(1)));
        j.clean_end();
        // A clean end leaves it poisoned until a successful compile.
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(j.is_poisoned(&key(1)));
        j.succeeded(&key(1));
        assert!(!j.is_poisoned(&key(1)));
        j.clean_end();
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
    }

    #[test]
    fn a_healthy_run_between_crashes_clears_a_strike() {
        let tmp = Temp::new();
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        j.begin(&key(1), "s");
        drop(j);
        // Run 2 leaves it once, but finishes it with a clean end.
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
        j.begin(&key(1), "s");
        j.end(&key(1));
        j.clean_end();
        // Run 3 crashes on it: still only one consecutive leftover.
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
        j.begin(&key(1), "s");
        drop(j);
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
    }

    #[test]
    fn too_many_leftovers_are_ignored() {
        let tmp = Temp::new();
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        for i in 0..=MAX_LEFTOVERS as u8 {
            try_key(&j, i);
        }
        drop(j);
        for run in 0..2 {
            let j = Journal::open(&tmp.0, "gpu", true).unwrap();
            for i in 0..=MAX_LEFTOVERS as u8 {
                assert!(!j.is_poisoned(&key(i)), "run {run} key {i}");
                try_key(&j, i);
            }
            drop(j);
        }
    }

    fn try_key(j: &Journal, i: u8) {
        // Keys are 32-hex; u8 indices wrap into distinct keys.
        let k = format!("{:032x}", u64::from(i));
        j.begin(&k, "s");
    }

    #[test]
    fn truncated_and_corrupt_files_are_ignored() {
        let tmp = Temp::new();
        // Garbage header.
        std::fs::write(tmp.0.join(JOURNAL_FILE), "not a journal at all").unwrap();
        std::fs::write(tmp.0.join(POISON_FILE), "garbage").unwrap();
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
        j.begin(&key(1), "s");
        drop(j);
        // A torn last line is ignored, and so is a torn poison line.
        let text = std::fs::read_to_string(tmp.0.join(JOURNAL_FILE)).unwrap();
        let torn = format!("{text}+ {}\n- {}\n+ {}", key(2), key(2), "truncated");
        std::fs::write(tmp.0.join(JOURNAL_FILE), torn).unwrap();
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        // Only key 1 was a whole `+` line; key 2 was added and removed.
        assert!(!j.is_poisoned(&key(1)));
        j.clean_end();
        let poison = format!("{}1\t{}\tsho", header(&identity_of("gpu")), key(3));
        std::fs::write(tmp.0.join(POISON_FILE), poison).unwrap();
        let j = Journal::open(&tmp.0, "gpu", true).unwrap();
        assert!(!j.is_poisoned(&key(3)));
        j.clean_end();
    }

    #[test]
    fn a_driver_change_clears_the_journal_and_poison() {
        let tmp = Temp::new();
        // Poison key 1 under driver A.
        for _ in 0..2 {
            let j = Journal::open(&tmp.0, "driver-a", true).unwrap();
            j.begin(&key(1), "s");
            drop(j);
        }
        let j = Journal::open(&tmp.0, "driver-a", true).unwrap();
        assert!(j.is_poisoned(&key(1)));
        j.clean_end();
        // Another driver ignores and rewrites both files.
        let j = Journal::open(&tmp.0, "driver-b", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
        j.clean_end();
        // Back under driver A, the old files are gone too.
        let j = Journal::open(&tmp.0, "driver-a", true).unwrap();
        assert!(!j.is_poisoned(&key(1)));
    }

    #[test]
    fn disabled_journal_creates_no_files() {
        let tmp = Temp::new();
        assert!(Journal::open(&tmp.0, "gpu", false).is_none());
    }
}
