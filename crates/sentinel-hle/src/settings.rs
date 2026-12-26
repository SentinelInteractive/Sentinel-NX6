//! The layer's settings for the title (`sentinel_game::settings`): the
//! settings file beside the saves, the values it gives put into the
//! title's settings blocks at the title's own points, and the menu over
//! the game that changes them (F10, [`input`]).
//!
//! How a value reaches the title: at the entry of every
//! `frame_settings_mgr_apply` ([`applying`]), the block the title is about
//! to make current gets every value of ours, so the boot apply has them
//! before anything reads them. What this run puts in is fixed at the start
//! for an option that takes effect at the next start. An option that takes
//! effect while the title runs is changed the way the title's menu pages
//! change a setting: at the entry of the condition of the settings
//! manager's update ([`asking`]), which the title asks every frame, a copy
//! of the current block with the new value goes to the manager's set. The set keeps it as
//! pending, which the update then commits through the apply, or, for a
//! field of the title's restart list, as restart-pending with a frame
//! reset asked for, which the render thread commits at its next frame
//! boundary before it makes the renderer's resources again
//! (`sentinel_game::settings::When::Reset`).

mod file;
mod menu;
mod title;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use sentinel_game::hooks::SettingsManager;
use sentinel_game::settings::{
    BLOCK_SIZE, DEFAULT_DISPLAY_SIZE, DisplaySize, Kind, OUTPUT_SIZE_ENV, SETTINGS, Setting,
    Target, When, parse_output_size, size, size_of,
};

pub use menu::{
    BACK, CONFIRM, CONSOLE, DOWN, FIRST_PERSON, LEFT, NEXT_PAGE, PREV_PAGE, RIGHT, TOGGLE, UP,
    console_char_input, console_insert_text, console_key_down, console_key_up,
    console_open_shortcut, console_suppresses_keyboard_menu_keys, console_text_input_active, input,
    is_open, set_command_host, window_gained_focus, window_lost_focus,
};

/// An option's value: one of its choices, or `None` for the default.
type Pick = Option<usize>;

struct Opt {
    def: &'static Setting,
    /// The file's value.
    wanted: Pick,
    /// What this run puts into the title: the file's value at the start for
    /// an option that takes effect at the next start, the last one given to
    /// the title for one that takes effect at once.
    running: Pick,
    /// A change of an option that takes effect at once, waiting for the
    /// manager's next update.
    queued: Option<Pick>,
    /// The title's own value as its blocks carry it where ours is not in
    /// them (read at its first apply for every option).
    title: Option<f64>,
    /// The environment's value, when a variable fixes the option: its text,
    /// the variable that gave it, and the number.
    env: Option<(String, &'static str, f64)>,
    /// The environment's value is out of the block in this turn
    /// ([`turn`]).
    held_back: bool,
}

impl Opt {
    fn default_value(&self) -> Option<f64> {
        matches!(self.def.target, Target::OutputSize { .. })
            .then(|| size(DEFAULT_DISPLAY_SIZE.width, DEFAULT_DISPLAY_SIZE.height))
    }

    /// The number this run writes, if any.
    fn written(&self) -> Option<f64> {
        self.env
            .as_ref()
            .filter(|_| !self.held_back)
            .map(|e| e.2)
            .or_else(|| self.running.map(|i| self.def.choices[i].value))
            .or_else(|| self.default_value())
    }

    fn display_size(&self) -> DisplaySize {
        let (width, height) = self
            .written()
            .map(size_of)
            .unwrap_or((DEFAULT_DISPLAY_SIZE.width, DEFAULT_DISPLAY_SIZE.height));
        let source = self
            .env
            .as_ref()
            .map(|(_, var, _)| *var)
            .or_else(|| self.running.map(|_| "settings.ini"))
            .unwrap_or(DEFAULT_DISPLAY_SIZE.source);
        DisplaySize {
            width,
            height,
            source,
        }
    }

    /// When a change takes effect in this run. One of the layer's own
    /// options does not go through the title's settings manager.
    fn when(&self, live: bool) -> When {
        match self.def.when {
            When::Now | When::Reset if !live && self.def.target.in_block() => {
                When::Start("no hook of the condition of the settings manager's update")
            }
            When::Reset
                if matches!(self.def.target, Target::Upscaler | Target::UpscalerScale)
                    && !sentinel_gpu::dlss::live() =>
            {
                When::Start("neither DLSS nor FSR is there, or no hook of the title's frame reset")
            }
            w => w,
        }
    }

    fn text(&self, pick: Pick) -> String {
        match pick {
            Some(i) => self.def.choices[i].text.to_owned(),
            None if let Some(value) = self.default_value() => {
                format!("default ({})", self.number(value))
            }
            None if let Some(ours) = self.def.target.layer_default() => format!("default ({ours})"),
            None if self.def.key == "taa"
                && sentinel_gpu::dlss::external_active()
                && !keep_game_taa() =>
            {
                "default (0)".to_owned()
            }
            None => match self.title {
                Some(v) => format!("title ({})", self.number(v)),
                None => "title".to_owned(),
            },
        }
    }

    /// Display text for the F10 overlay menu (localised, unlike [`Self::text`]).
    fn display_text(&self, pick: Pick) -> String {
        match pick {
            Some(i) => display_choice(self.def.target, self.def.choices[i].text),
            None if let Some(value) = self.default_value() => {
                let default_word = sentinel_core::i18n::text("menu.value.default");
                format!("{default_word} ({})", self.number(value))
            }
            None if let Some(ours) = self.def.target.layer_default() => {
                let default_word = sentinel_core::i18n::text("menu.value.default");
                let ours_label = match self.def.target {
                    Target::Upscaler | Target::FrameGenerator => {
                        sentinel_core::i18n::text("menu.default.dlss_or_fsr").to_owned()
                    }
                    _ => display_choice(self.def.target, ours),
                };
                format!("{default_word} ({ours_label})")
            }
            None if self.def.key == "taa"
                && sentinel_gpu::dlss::external_active()
                && !keep_game_taa() =>
            {
                format!("{} (0)", sentinel_core::i18n::text("menu.value.default"))
            }
            None => {
                let title_word = sentinel_core::i18n::text("menu.value.title");
                match self.title {
                    Some(v) => format!("{title_word} ({})", self.number(v)),
                    None => title_word.to_owned(),
                }
            }
        }
    }

    /// A number as its choice's text if one has it.
    fn number(&self, v: f64) -> String {
        if let Some(c) = self.def.choices.iter().find(|c| (c.value - v).abs() < 1e-4) {
            return c.text.to_owned();
        }
        if let Target::OutputSize { .. } = self.def.target {
            let (w, h) = size_of(v);
            return format!("{w}x{h}");
        }
        let t = format!("{v:.3}");
        t.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

struct State {
    path: PathBuf,
    file: file::File,
    opts: Vec<Opt>,
    menu: menu::Menu,
    /// The title's settings manager as the hooks found it, and whether its
    /// update is hooked (changes at once).
    manager: Option<&'static SettingsManager>,
    live: bool,
    /// The title's first apply was seen.
    applied: bool,
    /// The values of [`title::VAR`] are in the title's settings
    /// ([`turn`]).
    title_values_in: bool,
    /// The values of [`LATE`] were given ([`settle`]).
    settled: bool,
}

/// Options whose value the title loses when it has it from its first apply:
/// the apply writes the object detail scale into a global that the start of
/// the title's level of detail sets to 1 after it, and nothing writes it
/// again until a setting changes. Given once its frames run ([`settle`]).
const LATE: [&str; 1] = ["lod_scale"];

/// How often the title asks the condition of its settings manager's update,
/// once a frame, before the values of [`LATE`] are given: well past its start.
const LATE_ASKS: u32 = 300;

/// The asks still to come before then; 0 when there is nothing to give.
static LATE_IN: AtomicU32 = AtomicU32::new(0);

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// A change waits for the manager's update: the one thing the update's
/// hook reads while none does.
static QUEUED: AtomicBool = AtomicBool::new(false);

/// Opt-in (`SENTINEL_KEEP_GAME_TAA=1`) to keep the title's own TAA pass enabled
/// when DLSS, FSR, or DittoSR is active instead of bypassing it.
fn keep_game_taa() -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    *KEEP.get_or_init(|| {
        std::env::var("SENTINEL_KEEP_GAME_TAA").is_ok_and(|v| {
            let trimmed = v.trim();
            trimmed == "1"
                || trimmed.eq_ignore_ascii_case("true")
                || trimmed.eq_ignore_ascii_case("on")
                || trimmed.eq_ignore_ascii_case("yes")
        })
    })
}

fn effective_block_value(
    key: &str,
    explicit: Option<f64>,
    external_upscaler_active: bool,
    keep_taa: bool,
) -> Option<f64> {
    if explicit.is_some() {
        return explicit;
    }
    if key == "taa" && external_upscaler_active && !keep_taa {
        return Some(0.0);
    }
    None
}

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The choice of `s` whose text is `value` (any case) or whose number it
/// is; `Some(None)` for `default`, `None` if it is neither.
fn parse(s: &Setting, value: &str) -> Option<Pick> {
    if value.eq_ignore_ascii_case("default") {
        return Some(None);
    }
    if let Some(i) = s
        .choices
        .iter()
        .position(|c| c.text.eq_ignore_ascii_case(value))
    {
        return Some(Some(i));
    }
    let n = value.parse::<f64>().ok()?;
    s.choices
        .iter()
        .position(|c| (c.value - n).abs() < 1e-4)
        .map(Some)
}

fn env_output_size() -> Option<(String, &'static str, f64)> {
    for var in OUTPUT_SIZE_ENV {
        let Ok(text) = std::env::var(var) else {
            continue;
        };
        match parse_output_size(&text) {
            Some((width, height)) => {
                return Some((text.trim().to_owned(), var, size(width, height)));
            }
            None => {
                tracing::warn!("settings: {var}={text} is not a value this option takes, not used")
            }
        }
    }
    None
}

/// The environment's value for `s`, if a variable fixes it.
fn env(s: &Setting, listed: &[(&'static str, f64)]) -> Option<(String, &'static str, f64)> {
    if let Some((_, v)) = listed.iter().find(|(key, _)| *key == s.key) {
        return Some((v.to_string(), title::VAR, *v));
    }
    if matches!(s.target, Target::OutputSize { .. }) {
        return env_output_size();
    }
    let var = s.env?;
    let text = std::env::var(var).ok()?;
    let value = match s.target {
        Target::UpscalerScale => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| (0.33..=1.0).contains(v)),
        Target::Field { .. } => text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|r| (1..=1000).contains(r))
            .map(f64::from),
        // One of the option's own values, by its text, or its number; off
        // also leaves the title's upscaler unhooked
        // (`sentinel_gpu::dlss::wanted`).
        Target::Upscaler | Target::FrameGenerator => match text.trim() {
            "0" if s.target == Target::Upscaler => Some(0.0),
            "1" => Some(1.0),
            "2" => Some(2.0),
            t => s
                .choices
                .iter()
                .find(|c| c.text.eq_ignore_ascii_case(t))
                .map(|c| c.value),
        },
        // A strength from 0 to 1, or off.
        Target::Sharpening => match text.trim() {
            t if t.eq_ignore_ascii_case("off") => Some(0.0),
            t => t.parse::<f64>().ok().filter(|v| (0.0..=1.0).contains(v)),
        },
        Target::Borderless => match text.trim() {
            "0" => Some(0.0),
            "1" => Some(1.0),
            t => s
                .choices
                .iter()
                .find(|c| c.text.eq_ignore_ascii_case(t))
                .map(|c| c.value),
        },
        Target::Exposure => match text.trim() {
            t if t.eq_ignore_ascii_case("off") => Some(0.0),
            t => t.parse::<f64>().ok().filter(|v| (-2.0..=2.0).contains(v)),
        },
        // One of the option's own values, by its text.
        Target::Reflex => s
            .choices
            .iter()
            .find(|c| c.text.eq_ignore_ascii_case(text.trim()))
            .map(|c| c.value),
        // Also the switch's old numbers, which the documented variable
        // takes: 0 off, 1 on.
        Target::AntiLag2 => match text.trim() {
            "0" => Some(0.0),
            "1" => Some(1.0),
            t => s
                .choices
                .iter()
                .find(|c| c.text.eq_ignore_ascii_case(t))
                .map(|c| c.value),
        },
        // The same, or the variable's numbers: 0 none, 1 or 2 one picture
        // to each frame, 3 two, 4 three.
        Target::FrameGeneration => match text.trim() {
            "0" => Some(0.0),
            "1" | "2" => Some(1.0),
            "3" => Some(2.0),
            "4" => Some(3.0),
            t => s
                .choices
                .iter()
                .find(|c| c.text.eq_ignore_ascii_case(t))
                .map(|c| c.value),
        },
        // An output size is read by the chain above ([`env_output_size`]).
        Target::OutputSize { .. } => None,
        // The levels down, 0 to 2 (0 or 1 for a switch), or one of the
        // option's own values.
        Target::TextureDetail | Target::FirstPerson | Target::DarnerMouse => match text.trim() {
            "0" => Some(0.0),
            "1" => Some(1.0),
            "2" if s.target == Target::TextureDetail => Some(2.0),
            t => s
                .choices
                .iter()
                .find(|c| c.text.eq_ignore_ascii_case(t))
                .map(|c| c.value),
        },
        Target::Language => {
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("auto") || trimmed.eq_ignore_ascii_case("system") {
                Some(-1.0)
            } else {
                sentinel_core::i18n::language_tag(trimmed)
                    .and_then(|tag| s.choices.iter().find(|c| c.text.eq_ignore_ascii_case(tag)))
                    .map(|c| c.value)
            }
        }
    };
    match value {
        Some(v) => Some((text.trim().to_owned(), var, v)),
        None => {
            tracing::warn!("settings: {var}={text} is not a value this option takes, not used");
            None
        }
    }
}

/// Gives the layer the value of one of its own options that takes effect
/// while the title runs (`None`: its default); nothing for the others.
fn ours(target: Target, value: Option<f64>) {
    use sentinel_gpu::reflex::{self, Mode};
    match target {
        Target::Reflex => reflex::set(match value {
            Some(0.0) => Mode::Off,
            Some(2.0) => Mode::Boost,
            _ => Mode::On,
        }),
        Target::AntiLag2 => sentinel_gpu::antilag::set(value == Some(1.0)),
        Target::FrameGeneration => {
            sentinel_gpu::dlssfg::ask(value.unwrap_or(0.0) as u32);
        }
        Target::Upscaler => sentinel_gpu::dlss::ask_upscaler(value.map(|v| v as u32)),
        Target::UpscalerScale => sentinel_gpu::dlss::ask_scale(value.unwrap_or(0.5)),
        Target::Sharpening => sentinel_gpu::sharpen::ask(value.unwrap_or(0.0)),
        Target::Exposure => sentinel_gpu::planes::ask_exposure(value.unwrap_or(0.0)),
        Target::Borderless => sentinel_gpu::ask_borderless(value.map(|v| v >= 0.5)),
        Target::FrameGenerator => sentinel_gpu::dlssfg::ask_generator(value.map(|v| v as u32)),
        Target::TextureDetail => {
            sentinel_gpu::cardmem::ask_texture_drop(value.unwrap_or(0.0) as u32)
        }
        Target::FirstPerson => crate::firstperson::set(value == Some(1.0)),
        Target::DarnerMouse => crate::modules::gameinput::mnk::set_enabled(value == Some(1.0)),
        Target::Language => {
            const LANG_TAGS: [&str; 7] = ["en", "de", "fr", "pl", "tr", "zh-CN", "zh-TW"];
            let tag = match value {
                Some(v) if v >= 0.0 => LANG_TAGS.get(v as usize).copied(),
                _ => None,
            };
            sentinel_core::i18n::set_language(tag);
        }
        Target::Field { .. } | Target::OutputSize { .. } => {}
    }
}

fn display_choice(target: Target, text: &str) -> String {
    if target == Target::Language {
        return sentinel_core::i18n::language_name(text)
            .unwrap_or(text)
            .to_owned();
    }
    let key = match text {
        "off" => Some("menu.choice.off"),
        "on" => Some("menu.choice.on"),
        "low" => Some("menu.choice.low"),
        "medium" => Some("menu.choice.medium"),
        "high" => Some("menu.choice.high"),
        "ultra" => Some("menu.choice.ultra"),
        "native" => Some("menu.choice.native"),
        "quality" => Some("menu.choice.quality"),
        "balanced" => Some("menu.choice.balanced"),
        "performance" => Some("menu.choice.performance"),
        "ultra performance" => Some("menu.choice.ultra_performance"),
        "boost" => Some("menu.choice.boost"),
        "full" => Some("menu.choice.full"),
        "1 level down" => Some("menu.choice.1_level_down"),
        "2 levels down" => Some("menu.choice.2_levels_down"),
        "auto" => Some("menu.choice.auto"),
        _ => None,
    };
    key.map_or_else(
        || text.to_owned(),
        |k| sentinel_core::i18n::text(k).to_owned(),
    )
}

/// How one of the layer's own options stands, where it can say: a line
/// for the menu, empty with nothing to say.
fn ours_status(target: Target) -> String {
    match target {
        Target::Reflex => sentinel_gpu::reflex::status(),
        // The menu's line for Anti-Lag 2 comes with its status text.
        Target::AntiLag2 => String::new(),
        Target::FrameGeneration => sentinel_gpu::dlssfg::status(),
        Target::Upscaler | Target::UpscalerScale => sentinel_gpu::dlss::status(),
        Target::Sharpening => sentinel_gpu::sharpen::status(),
        Target::Exposure => sentinel_gpu::planes::exposure_status(),
        Target::Borderless => sentinel_gpu::borderless_status(),
        Target::FrameGenerator => sentinel_gpu::dlssfg::status(),
        Target::TextureDetail => sentinel_gpu::cardmem::texture_drop_status(),
        Target::Language
        | Target::FirstPerson
        | Target::DarnerMouse
        | Target::Field { .. }
        | Target::OutputSize { .. } => String::new(),
    }
}

/// Writes the file's text, through a new file put in its place.
fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let new = path.with_extension("ini.new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path)
}

/// Loads startup settings, creating a default file if needed. Returns the
/// output size to use for the title, its UI pool and the host swap chain.
pub fn load(path: PathBuf) -> DisplaySize {
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let text = file::default_text();
            match save(&path, &text) {
                Ok(()) => println!(
                    "settings       {} written with its defaults",
                    path.display()
                ),
                Err(e) => tracing::warn!(
                    "settings: {} not written ({e}), the defaults are used",
                    path.display()
                ),
            }
            text
        }
        Err(e) => {
            tracing::warn!(
                "settings: {} not read ({e}), the defaults are used",
                path.display()
            );
            String::new()
        }
    };
    let file = file::File::parse(&text);
    let (listed, refused) = title::parse(&std::env::var(title::VAR).unwrap_or_default());
    for why in refused {
        tracing::warn!("settings: {}: {why}, not used", title::VAR);
    }
    let mut opts: Vec<Opt> = SETTINGS
        .iter()
        .map(|def| Opt {
            def,
            wanted: None,
            running: None,
            queued: None,
            title: None,
            env: env(def, &listed),
            held_back: false,
        })
        .collect();
    for line in file.strays() {
        tracing::warn!(
            "settings: {} line {line}: not a `key = value` line, ignored",
            path.display()
        );
    }
    for e in file.entries() {
        let Some(o) = opts.iter_mut().find(|o| o.def.key == e.key) else {
            tracing::warn!(
                "settings: {} line {}: unknown key `{}`, ignored",
                path.display(),
                e.line,
                e.key
            );
            continue;
        };
        match parse(o.def, e.value) {
            Some(pick) => o.wanted = pick,
            None => tracing::warn!(
                "settings: {} line {}: `{}` is not a value of {} ({}), ignored",
                path.display(),
                e.line,
                e.value,
                e.key,
                file::values(o.def)
            ),
        }
    }
    for o in &mut opts {
        o.running = o.wanted;
        if o.def.target != Target::Language || o.written().is_some() {
            ours(o.def.target, o.written());
        }
    }
    let set: Vec<String> = opts
        .iter()
        .filter(|o| o.wanted.is_some())
        .map(|o| format!("{}={}", o.def.key, o.text(o.wanted)))
        .collect();
    let fixed: Vec<String> = opts
        .iter()
        .filter_map(|o| {
            o.env
                .as_ref()
                .map(|(t, var, _)| format!("{}={t} ({var})", o.def.key))
        })
        .collect();
    println!(
        "settings       {}: {}{}",
        path.display(),
        if set.is_empty() {
            "every option at default".to_owned()
        } else {
            format!(
                "{} of {} options set: {}",
                set.len(),
                opts.len(),
                set.join(", ")
            )
        },
        if fixed.is_empty() {
            String::new()
        } else {
            format!("; fixed by the environment: {}", fixed.join(", "))
        }
    );
    let late = opts.iter().any(|o| is_late(o.def) && o.written().is_some());
    LATE_IN.store(if late { LATE_ASKS } else { 0 }, Ordering::Relaxed);
    let display_size = opts
        .iter()
        .find(|o| matches!(o.def.target, Target::OutputSize { .. }))
        .map(Opt::display_size)
        .unwrap_or(DEFAULT_DISPLAY_SIZE);
    *state() = Some(State {
        path,
        file,
        opts,
        menu: menu::Menu::default(),
        manager: None,
        live: false,
        applied: false,
        title_values_in: true,
        settled: false,
    });
    display_size
}

/// The title's settings manager is hooked: its apply always, its update's
/// condition if `live` (else every change waits for the next start).
pub fn hooked(manager: &'static SettingsManager, live: bool) {
    if let Some(s) = state().as_mut() {
        s.manager = Some(manager);
        s.live = live;
    }
    #[cfg(feature = "diagnostics")]
    if live {
        let _ = count::TABLE.set(manager);
        sentinel_gpu::on_report(count::report);
    }
}

/// Diagnostics: what the hooks of the manager's update and of its condition
/// saw since the last report, so a run's log says whether a change made in
/// the menu was given, held by a flag of the manager ([`asking`] gives
/// nothing while either is set), and committed by an update.
#[cfg(feature = "diagnostics")]
mod count {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use sentinel_game::hooks::SettingsManager;

    /// The manager's offsets, read at every entry without the state's lock.
    pub(super) static TABLE: OnceLock<&'static SettingsManager> = OnceLock::new();
    /// Updates entered, and times the update's condition was asked.
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static ASKED: AtomicU64 = AtomicU64::new(0);
    /// Of them, with the pending flag set and with the restart flag set at
    /// entry, whether or not a change of ours waited.
    static PENDING: AtomicU64 = AtomicU64::new(0);
    static RESTART: AtomicU64 = AtomicU64::new(0);
    /// Of them, with a change of ours waiting, and of those held by a flag.
    static WAITING: AtomicU64 = AtomicU64::new(0);
    static HELD: AtomicU64 = AtomicU64::new(0);
    /// Sets of ours given, and of those the title took as no change.
    static GIVEN: AtomicU64 = AtomicU64::new(0);
    static UNCHANGED: AtomicU64 = AtomicU64::new(0);

    /// At the update's entry.
    ///
    /// # Safety
    /// As [`super::updating`].
    pub(super) unsafe fn entered(manager: usize) {
        CALLS.fetch_add(1, Relaxed);
        let Some(m) = TABLE.get() else { return };
        // SAFETY: the manager's flag bytes (the caller; offsets of the table).
        let (pending, restart) = unsafe {
            (
                ((manager + m.pending_flag_at) as *const u8).read() != 0,
                ((manager + m.restart_flag_at) as *const u8).read() != 0,
            )
        };
        PENDING.fetch_add(u64::from(pending), Relaxed);
        RESTART.fetch_add(u64::from(restart), Relaxed);
    }

    pub(super) fn asked() {
        ASKED.fetch_add(1, Relaxed);
    }

    pub(super) fn waiting() {
        WAITING.fetch_add(1, Relaxed);
    }

    pub(super) fn held() {
        HELD.fetch_add(1, Relaxed);
    }

    pub(super) fn given(changed: bool) {
        GIVEN.fetch_add(1, Relaxed);
        UNCHANGED.fetch_add(u64::from(!changed), Relaxed);
    }

    /// The report's line: when the update ran or a change of ours waits.
    pub(super) fn report() {
        let take = |c: &AtomicU64| c.swap(0, Relaxed);
        let (calls, asked) = (take(&CALLS), take(&ASKED));
        let (pending, restart) = (take(&PENDING), take(&RESTART));
        let (waiting, held) = (take(&WAITING), take(&HELD));
        let (given, unchanged) = (take(&GIVEN), take(&UNCHANGED));
        let queued = super::QUEUED.load(Relaxed);
        if calls == 0 && given == 0 && !queued {
            return;
        }
        tracing::debug!(
            "settings manager's update since the last report: {calls} calls, at entry the pending flag set in \
             {pending} and the restart flag in {restart}; its condition asked {asked} times, {waiting} with a \
             change of ours waiting, {held} of them held by a flag; {given} sets given ({unchanged} taken as no \
             change); a change of ours waiting now: {}",
            if queued { "yes" } else { "no" }
        );
    }
}

/// Reads a field of a settings block.
///
/// # Safety
/// `block` must be a settings block of [`BLOCK_SIZE`] bytes.
unsafe fn read(block: *const u8, at: usize, kind: Kind) -> f64 {
    // SAFETY: inside the block, by the caller and the table.
    unsafe {
        let p = block.add(at);
        match kind {
            Kind::Bool => f64::from(p.read()),
            Kind::U32 => f64::from(p.cast::<u32>().read_unaligned()),
            Kind::I32 => f64::from(p.cast::<i32>().read_unaligned()),
            Kind::F32 => f64::from(p.cast::<f32>().read_unaligned()),
        }
    }
}

/// Writes a field of a settings block.
///
/// # Safety
/// As [`read`], and the block writable.
unsafe fn write(block: *mut u8, at: usize, kind: Kind, v: f64) {
    // SAFETY: inside the block, by the caller and the table.
    unsafe {
        let p = block.add(at);
        match kind {
            Kind::Bool => p.write(u8::from(v != 0.0)),
            Kind::U32 => p.cast::<u32>().write_unaligned(v as u32),
            Kind::I32 => p.cast::<i32>().write_unaligned(v as i32),
            Kind::F32 => p.cast::<f32>().write_unaligned(v as f32),
        }
    }
}

/// The value an option has in a settings block; `None` for one of the
/// layer's own options.
///
/// # Safety
/// As [`read`].
unsafe fn get(block: *const u8, target: Target) -> Option<f64> {
    // SAFETY: the caller's block; the offsets lie inside it (the table).
    unsafe {
        match target {
            Target::Field { at, kind } => Some(read(block, at, kind)),
            Target::OutputSize {
                width_at,
                height_at,
            } => Some(size(
                read(block, width_at, Kind::U32) as u32,
                read(block, height_at, Kind::U32) as u32,
            )),
            Target::UpscalerScale
            | Target::Reflex
            | Target::AntiLag2
            | Target::Upscaler
            | Target::Sharpening
            | Target::Exposure
            | Target::Borderless
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::TextureDetail
            | Target::FirstPerson
            | Target::DarnerMouse
            | Target::Language => None,
        }
    }
}

/// Puts an option's value into a settings block; nothing for one of the
/// layer's own options.
///
/// # Safety
/// As [`write`].
unsafe fn put(block: *mut u8, target: Target, v: f64) {
    // SAFETY: the caller's block; the offsets lie inside it (the table).
    unsafe {
        match target {
            Target::Field { at, kind } => write(block, at, kind, v),
            Target::OutputSize {
                width_at,
                height_at,
            } => {
                let (w, h) = size_of(v);
                write(block, width_at, Kind::U32, f64::from(w));
                write(block, height_at, Kind::U32, f64::from(h));
                // When rendering 16:9 below 4K (e.g. 2560x1440 or 1920x1080 on Series X), enable
                // the title's legacy 4K UI layout flag (+0x638) and size (+0x63C/+0x640) so
                // HUD/menus scale properly and match the patched UI memory pool (Issues #7, #14).
                // For non-16:9 ultrawide outputs (e.g. 3440x1440), keep the single-plane UI so
                // the ultrawide UI-root scaling patches preserve native 21:9 HUD proportions.
                let is_non_16_9 =
                    h > 0 && ((f64::from(w) / f64::from(h)) - (16.0 / 9.0)).abs() > 0.02;
                if (w, h) != (3840, 2160) && !is_non_16_9 {
                    write(block, 0x638, Kind::Bool, 1.0);
                    write(block, 0x63C, Kind::U32, 3840.0);
                    write(block, 0x640, Kind::U32, 2160.0);
                }
            }
            Target::UpscalerScale
            | Target::Reflex
            | Target::AntiLag2
            | Target::Upscaler
            | Target::Sharpening
            | Target::Exposure
            | Target::Borderless
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::TextureDetail
            | Target::FirstPerson
            | Target::DarnerMouse
            | Target::Language => {}
        }
    }
}

/// At the entry of `frame_settings_mgr_apply(manager, block, flag)`: our
/// values into `block`, which the title is about to make current; the
/// title's own values read from it first where ours are not in it.
///
/// # Safety
/// `block` must be the title's settings block, [`BLOCK_SIZE`] bytes,
/// writable, and not read by another thread meanwhile.
pub unsafe fn applying(block: *mut u8) {
    if let Some(s) = state().as_mut() {
        // SAFETY: the caller's.
        unsafe { fill(s, block) };
    }
}

/// [`applying`] with the state held.
///
/// # Safety
/// As [`applying`].
unsafe fn fill(s: &mut State, block: *mut u8) {
    let first = !s.applied;
    s.applied = true;
    let external_upscaler = sentinel_gpu::dlss::external_active();
    let keep_taa = keep_game_taa();
    let mut ours = Vec::new();
    let mut own = Vec::new();
    let mut late = Vec::new();
    for o in &mut s.opts {
        // SAFETY: the caller's block.
        let Some(was) = (unsafe { get(block, o.def.target) }) else {
            continue;
        };
        if first {
            own.push(format!("{}={}", o.def.key, o.number(was)));
        }
        // Left as the block has it until it is given.
        if s.live && !s.settled && is_late(o.def) && o.written().is_some() {
            if first {
                o.title = Some(was);
                late.push(format!(
                    "{} {}",
                    o.def.key,
                    o.number(o.written().unwrap_or(was))
                ));
            }
            continue;
        }
        match effective_block_value(o.def.key, o.written(), external_upscaler, keep_taa) {
            None => o.title = Some(was),
            Some(v) => {
                if first {
                    o.title = Some(was);
                }
                // SAFETY: as above, and writable (the caller).
                unsafe { put(block, o.def.target, v) };
                if first {
                    ours.push(format!(
                        "{} {} (the title's {})",
                        o.def.key,
                        o.number(v),
                        o.number(was)
                    ));
                }
                if o.def.env == Some("SENTINEL_FRAME_RATE") && o.env.is_some() && was != v {
                    println!(
                        "frame rate     the title's settings held a cap of {was} frames a second: made {v} (SENTINEL_FRAME_RATE)"
                    );
                }
            }
        }
    }
    if first {
        tracing::info!(
            "settings: the title's own values at its first apply: {}",
            own.join(", ")
        );
        println!(
            "settings       the title's first settings apply: {}",
            if ours.is_empty() {
                "nothing of ours in it".to_owned()
            } else {
                format!("ours put in: {}", ours.join(", "))
            }
        );
        if !late.is_empty() {
            println!(
                "settings       given once the title's frames run: {}",
                late.join(", ")
            );
        }
    }
}

/// At the entry of `frame_settings_mgr_update(manager)`, in a diagnostics
/// build: counted.
///
/// # Safety
/// `manager` must be the title's settings manager.
#[cfg(feature = "diagnostics")]
pub unsafe fn updating(manager: usize) {
    // SAFETY: the caller's.
    unsafe { count::entered(manager) };
}

fn is_late(def: &Setting) -> bool {
    LATE.contains(&def.key)
}

/// Counts an ask of the condition towards [`LATE_ASKS`]; whether the values
/// of [`LATE`] are due, at this ask and every one after it until they are given.
fn late_due() -> bool {
    match LATE_IN.load(Ordering::Relaxed) {
        0 => false,
        1 => true,
        n => {
            LATE_IN.store(n - 1, Ordering::Relaxed);
            false
        }
    }
}

/// The values of [`LATE`], from here on put into every block as the others are.
fn settle(s: &mut State) -> Vec<(&'static Setting, f64)> {
    s.settled = true;
    LATE_IN.store(0, Ordering::Relaxed);
    s.opts
        .iter()
        .filter(|o| is_late(o.def))
        .filter_map(|o| Some((o.def, o.written()?)))
        .collect()
}

/// `SENTINEL_AB=title_settings`: whether the turn of the values of
/// [`title::VAR`] is another than the one in the title's settings, which
/// [`asking`] then gives it.
fn turned(s: &State) -> Option<bool> {
    sentinel_gpu::ab::title_settings().filter(|on| s.applied && *on != s.title_values_in)
}

/// Takes the turn `on`: the values of [`title::VAR`] whose change needs no
/// frame reset go in or out, and are given by key with what the block is to
/// hold. The others stay in, so that no turn rebuilds the title's targets.
fn turn(s: &mut State, on: bool) -> Vec<(&'static Setting, f64)> {
    s.title_values_in = on;
    s.opts
        .iter_mut()
        .filter(|o| o.def.when == When::Now)
        .filter(|o| o.env.as_ref().is_some_and(|(_, var, _)| *var == title::VAR))
        .filter_map(|o| {
            o.held_back = !on;
            Some((o.def, o.written().or(o.title)?))
        })
        .collect()
}

/// At the entry of `frame_settings_mgr_needs_update(manager)`: a change
/// waiting to take effect in this run goes to the manager's set in a copy
/// of its current block, unless the manager holds a pending or a
/// restart-pending block of its own (then at a later frame).
///
/// The place is the title's: the manager's update is a node of a job
/// graph the title begins every frame, and this function is the node's
/// condition. With the settings file idle and nothing pending it answers
/// no and the update is not entered, which is every frame of the world;
/// the update itself is no place to hand a change over. The condition is
/// asked every frame, after the frame before's run of the graph was waited
/// for and before this one's update can be queued, so the set races with
/// no update, and its answer then has the pending flag the set raised:
/// the update commits the change in the same frame. A change of the
/// restart list needs no update (`sentinel_game::settings::When::Reset`).
///
/// # Safety
/// `manager` must be the title's settings manager, at the entry of its
/// update's condition.
pub unsafe fn asking(manager: usize) {
    #[cfg(feature = "diagnostics")]
    count::asked();
    let turning = sentinel_gpu::ab::title_settings().is_some();
    let late = late_due();
    if !QUEUED.load(Ordering::Acquire) && !turning && !late {
        return;
    }
    #[cfg(feature = "diagnostics")]
    count::waiting();
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return };
    let Some(m) = s.manager else { return };
    let turned = turned(s);
    let late = late && s.applied;
    if turned.is_none() && !late && !QUEUED.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: the manager's flag bytes (the caller; offsets of the table).
    let busy = unsafe {
        ((manager + m.pending_flag_at) as *const u8).read() != 0
            || ((manager + m.restart_flag_at) as *const u8).read() != 0
    };
    if busy {
        #[cfg(feature = "diagnostics")]
        count::held();
        return;
    }
    // Aligned as the title's own blocks; a copy the title only reads.
    let mut copy = vec![0u128; BLOCK_SIZE.div_ceil(16)];
    let block = copy.as_mut_ptr().cast::<u8>();
    // SAFETY: the manager's current block, BLOCK_SIZE bytes; written only
    // on this thread (by the apply).
    unsafe {
        std::ptr::copy_nonoverlapping((manager + m.current_at) as *const u8, block, BLOCK_SIZE)
    };
    let mut given = Vec::new();
    let mut ours = turned.map_or_else(Vec::new, |on| turn(s, on));
    if late {
        ours.extend(settle(s));
    }
    for (def, v) in ours {
        // SAFETY: our copy, BLOCK_SIZE bytes.
        unsafe { put(block, def.target, v) };
        given.push(format!("{}={v}", def.key));
    }
    let external_upscaler = sentinel_gpu::dlss::external_active();
    let keep_taa = keep_game_taa();
    for o in &mut s.opts {
        let Some(pick) = o.queued.take() else {
            continue;
        };
        o.running = pick;
        if o.def.target.in_block()
            && let Some(v) = effective_block_value(
                o.def.key,
                pick.map(|i| o.def.choices[i].value),
                external_upscaler,
                keep_taa,
            )
            .or(o.title)
        {
            // SAFETY: our copy, BLOCK_SIZE bytes.
            unsafe { put(block, o.def.target, v) };
            given.push(format!("{}={}", o.def.key, o.number(v)));
        }
    }
    QUEUED.store(false, Ordering::Release);
    drop(guard);
    if given.is_empty() {
        return;
    }
    // SAFETY: the manager's vtable and its set slot (the table); the set
    // reads the copy (frame_settings_copy into its pending block) and does
    // not keep it.
    let changed = unsafe {
        let vtable = *(manager as *const usize);
        let set: extern "system" fn(usize, usize) -> u8 =
            std::mem::transmute(*((vtable + m.set_slot) as *const usize));
        set(manager, block as usize)
    };
    #[cfg(feature = "diagnostics")]
    count::given(changed & 1 != 0);
    println!(
        "settings       given at once to the title's settings manager ({}): {}{}",
        thread(),
        given.join(", "),
        if changed & 1 != 0 {
            ""
        } else {
            "; it took no change"
        }
    );
    drop(copy);
}

/// The calling thread, for the log.
fn thread() -> String {
    // SAFETY: a plain query.
    let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    format!("thread {id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_game::settings::NATIVE_OUTPUT_ENV;

    #[test]
    fn taa_bypass_follows_external_upscaler_and_explicit_overrides() {
        // Default TAA is bypassed to 0 when an external upscaler (DLSS/FSR/DittoSR) is active.
        assert_eq!(effective_block_value("taa", None, true, false), Some(0.0));
        // Title's own upscaler leaves TAA untouched so the title's default (1) applies.
        assert_eq!(effective_block_value("taa", None, false, false), None);
        // Explicit user choice (menu or options.ini) always wins over automatic bypass.
        assert_eq!(
            effective_block_value("taa", Some(1.0), true, false),
            Some(1.0)
        );
        assert_eq!(
            effective_block_value("taa", Some(2.0), true, false),
            Some(2.0)
        );
        // SENTINEL_KEEP_GAME_TAA=1 opt-out preserves the title's TAA pass even with external upscaling.
        assert_eq!(effective_block_value("taa", None, true, true), None);
        // Other settings are unaffected.
        assert_eq!(effective_block_value("sharpen", None, true, false), None);
    }

    #[test]
    fn antilag2_takes_its_two_values_by_text_or_number() {
        let s = SETTINGS
            .iter()
            .find(|s| s.key == "antilag2")
            .expect("the anti-lag option");
        assert_eq!(parse(s, "off"), Some(Some(0)));
        assert_eq!(parse(s, "on"), Some(Some(1)));
        assert_eq!(parse(s, "0"), Some(Some(0)));
        assert_eq!(parse(s, "1"), Some(Some(1)));
        assert_eq!(parse(s, "boost"), None);
    }

    #[test]
    fn output_resolution_defaults_to_1080p_when_unset() {
        let def = SETTINGS
            .iter()
            .find(|s| s.key == "resolution")
            .expect("the resolution option");
        let option = output_opt(def, None, None);

        assert_eq!(option.display_size(), DEFAULT_DISPLAY_SIZE);
    }

    #[test]
    fn output_resolution_uses_the_ini_choice_when_no_environment_value_is_valid() {
        let def = SETTINGS
            .iter()
            .find(|s| s.key == "resolution")
            .expect("the resolution option");
        let pick = def
            .choices
            .iter()
            .position(|choice| choice.text == "2560x1440")
            .expect("1440p choice");
        let option = output_opt(def, Some(pick), None);

        assert_eq!(
            option.display_size(),
            sentinel_game::settings::DisplaySize {
                width: 2560,
                height: 1440,
                source: "settings.ini",
            }
        );
    }

    #[test]
    fn native_output_environment_value_overrides_the_ini_choice() {
        let def = SETTINGS
            .iter()
            .find(|s| s.key == "resolution")
            .expect("the resolution option");
        let pick = def
            .choices
            .iter()
            .position(|choice| choice.text == "2560x1440")
            .expect("1440p choice");
        let option = output_opt(
            def,
            Some(pick),
            Some(("1280x720".to_owned(), NATIVE_OUTPUT_ENV, size(1280, 720))),
        );

        assert_eq!(
            option.display_size(),
            sentinel_game::settings::DisplaySize {
                width: 1280,
                height: 720,
                source: NATIVE_OUTPUT_ENV,
            }
        );
    }

    #[test]
    fn a_turn_takes_the_listed_values_out_and_in_but_not_those_of_a_frame_reset() {
        let (listed, refused) = title::parse(
            "lod_scale=0.3,directional_shadow_quality=medium,shadow_particle_shadows=off,\
             shadow_alpha_tinted_shadows=on",
        );
        assert!(refused.is_empty());
        let opts = SETTINGS
            .iter()
            .map(|def| {
                let listed = listed.iter().find(|(key, _)| *key == def.key);
                let mut o = output_opt(
                    def,
                    None,
                    listed.map(|(_, v)| (v.to_string(), title::VAR, *v)),
                );
                o.title = Some(0.75);
                o
            })
            .collect();
        let mut s = State {
            path: PathBuf::new(),
            file: file::File::parse(""),
            opts,
            menu: menu::Menu::default(),
            manager: None,
            live: true,
            applied: true,
            title_values_in: true,
            settled: true,
        };
        let keys = |v: Vec<(&'static Setting, f64)>| -> Vec<(&str, f64)> {
            v.into_iter().map(|(d, v)| (d.key, v)).collect()
        };
        let written = |s: &State, key: &str| {
            s.opts
                .iter()
                .find(|o| o.def.key == key)
                .and_then(Opt::written)
        };
        assert_eq!(keys(turn(&mut s, false)), [("lod_scale", 0.75)]);
        assert_eq!(written(&s, "lod_scale"), None);
        assert_eq!(written(&s, "directional_shadow_quality"), Some(1.0));
        // The title crashes where one of these goes on after its start.
        for (key, held) in [
            ("shadow_particle_shadows", 0.0),
            ("shadow_alpha_tinted_shadows", 1.0),
        ] {
            assert_eq!(written(&s, key), Some(held));
            let o = s.opts.iter().find(|o| o.def.key == key).expect(key);
            assert!(matches!(o.when(true), When::Start(_)), "{key}");
        }
        assert!(!s.title_values_in);
        assert_eq!(keys(turn(&mut s, true)), [("lod_scale", 0.3)]);
        assert_eq!(written(&s, "lod_scale"), Some(0.3));
        assert!(s.title_values_in);
    }

    #[test]
    fn the_object_detail_is_held_back_at_the_start_then_put_into_every_block() {
        let at = |key: &str| {
            let s = SETTINGS.iter().find(|s| s.key == key).expect(key);
            match s.target {
                Target::Field { at, kind } => (at, kind),
                _ => panic!("{key} is a field"),
            }
        };
        let ((lod, lod_kind), (decal, decal_kind)) = (at("lod_scale"), at("decal_quality"));
        // (whether changes reach the title while it runs)
        let state = |live| State {
            path: PathBuf::new(),
            file: file::File::parse(""),
            opts: SETTINGS
                .iter()
                .map(|def| {
                    let v = match def.key {
                        "lod_scale" => Some(0.25),
                        "decal_quality" => Some(0.0),
                        _ => None,
                    };
                    output_opt(def, None, v.map(|v| (v.to_string(), title::VAR, v)))
                })
                .collect(),
            menu: menu::Menu::default(),
            manager: None,
            live,
            applied: false,
            title_values_in: true,
            settled: false,
        };
        let filled = |s: &mut State| {
            let mut own = vec![0u128; BLOCK_SIZE.div_ceil(16)];
            let block = own.as_mut_ptr().cast::<u8>();
            // SAFETY: a block of ours of BLOCK_SIZE bytes; the offsets are the table's.
            unsafe {
                write(block, lod, lod_kind, 1.0);
                write(block, decal, decal_kind, 2.0);
                fill(s, block);
                (read(block, lod, lod_kind), read(block, decal, decal_kind))
            }
        };
        let mut s = state(true);
        // The title's own value stays at the start; the others go in.
        assert_eq!(filled(&mut s), (1.0, 0.0));
        let given: Vec<_> = settle(&mut s).iter().map(|(d, v)| (d.key, *v)).collect();
        assert_eq!(given, [("lod_scale", 0.25)]);
        assert_eq!(filled(&mut s), (0.25, 0.0));
        // Where nothing can be given later, it goes in at the start.
        assert_eq!(filled(&mut state(false)), (0.25, 0.0));
    }

    fn output_opt(
        def: &'static Setting,
        running: Pick,
        env: Option<(String, &'static str, f64)>,
    ) -> Opt {
        Opt {
            def,
            wanted: running,
            running,
            queued: None,
            title: None,
            env,
            held_back: false,
        }
    }
}
