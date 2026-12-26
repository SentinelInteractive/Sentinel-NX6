//! Host observations and bounded UI work shared by the input, managed and GPU layers.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::sync::Arc;
mod lifecycle;
pub use lifecycle::*;

pub const MAX_DRAWS: usize = 4096;

pub fn enabled_value(value: Option<&str>) -> bool {
    value == Some("1")
}

pub fn enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| enabled_value(std::env::var("SENTINEL_FACADE_SERVICES").ok().as_deref()));
    *ENABLED
}

#[derive(Clone, Debug)]
pub struct DrawCommand {
    pub kind: u32,
    pub args: [f32; 8],
    pub argb: u32,
    pub font_size: f32,
    pub font_name: String,
    pub text: String,
}

#[derive(Clone, Default)]
struct Pad {
    buttons: u32,
    lt: f32,
    rt: f32,
    x: f32,
    y: f32,
}

#[derive(Default)]
struct Controls {
    taps: u8,
    owner: u64,
    host_buttons: u32,
    previous: Option<u8>,
    pending: VecDeque<u8>,
}

impl Controls {
    fn reset(&mut self) {
        self.taps = 0;
        self.previous = None;
        self.host_buttons = 0;
        self.pending.clear();
    }

    fn sample(&mut self, f8: bool) {
        let now = u8::from(f8) | (u8::from(self.host_buttons & 0x10 != 0) << 1);
        let mut pressed = now & !self.previous.replace(now).unwrap_or(now);
        if self.taps > 0 {
            pressed |= 1;
            for _ in 1..self.taps {
                if self.pending.len() < 64 { self.pending.push_back(1); }
            }
            self.taps = 0;
        }
        if pressed != 0 && self.pending.len() < 64 {
            self.pending.push_back(pressed);
        }
    }
}

pub fn observe_host_buttons(buttons: u32) {
    with(|s| {
        if s.focus == 2 {
            s.controls.host_buttons = buttons;
        }
    });
}

pub fn register_controls(owner: u64) -> Result<(), i32> {
    with(|s| {
        if !s.owners.contains(&owner) {
            return Err(-18);
        }
        if s.controls.owner != 0 {
            return Err(-3);
        }
        s.controls.owner = owner;
        Ok(())
    })
}

pub fn submit_controls(fault: bool) -> Result<(), &'static str> {
    with(|s| {
        if s.controls.owner == 0 || s.focus != 2 {
            return Err("The controls plugin must be loaded and focused.");
        }
        if s.controls.pending.len() >= 64 {
            return Err("The controls queue is full.");
        }
        s.controls.pending.push_back(if fault { 8 } else { 4 });
        Ok(())
    })
}

pub fn poll_controls(owner: u64) -> Result<(u8, u64, u64), i32> {
    with(|s| {
        if owner == 0 || s.controls.owner != owner {
            return Err(-18);
        }
        Ok((s.controls.pending.pop_front().unwrap_or(0), s.tick, s.focus))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle { Load, Unload, Reload }

// The worker owns these bindings across DLL generations, including while unloaded.
pub struct LifecycleBinding {
    mailbox: Arc<LifecycleMailbox>,
    target: LifecycleTarget,
}

/// The historical Controls binding: the disposable example only.
pub fn bind_lifecycle() -> Option<LifecycleBinding> {
    bind_lifecycle_for(LifecycleTarget::Controls)
}

/// Bind exactly one target. The trainer profile binds its own mailbox at
/// generation zero and holds it on a dormant worker until a bounded console
/// request arrives, so nothing is loaded or ticked before that request.
pub fn bind_lifecycle_for(target: LifecycleTarget) -> Option<LifecycleBinding> {
    with(|s| {
        if !enabled() { return None; }
        let slot = match target {
            LifecycleTarget::Controls => &mut s.lifecycle,
            LifecycleTarget::Trainer => &mut s.trainer,
        };
        if slot.is_some() { return None; }
        let mailbox = Arc::new(LifecycleMailbox::new_for(target, 0));
        *slot = Some(mailbox.clone());
        Some(LifecycleBinding { mailbox, target })
    })
}

impl Drop for LifecycleBinding {
    fn drop(&mut self) {
        self.target_cleanup();
    }
}

impl LifecycleBinding {
    fn target_cleanup(&mut self) {
        self.mailbox.close();
        let results: Vec<_> = self.mailbox.drain_results();
        let target = self.target;
        with(|s| {
            for result in results {
                if s.lifecycle_results.len() == 64 { s.lifecycle_results.pop_front(); }
                s.lifecycle_results.push_back(result);
            }
            match target {
                LifecycleTarget::Controls => s.lifecycle = None,
                LifecycleTarget::Trainer => s.trainer = None,
            }
        });
    }
}

impl std::ops::Deref for LifecycleBinding {
    type Target = LifecycleMailbox;
    fn deref(&self) -> &Self::Target { &self.mailbox }
}

fn queue_lifecycle(s: &mut State, target: LifecycleTarget, action: Lifecycle) -> Result<u64, &'static str> {
    if s.focus != 2 { return Err("Focus the game first."); }
    let mailbox = match target {
        LifecycleTarget::Controls => s.lifecycle.as_ref(),
        LifecycleTarget::Trainer => s.trainer.as_ref(),
    };
    match mailbox {
        Some(mailbox) => mailbox.submit(action),
        None => Err(target.unavailable()),
    }
}

/// Submit on one target. Controls keeps its historical entry point below.
pub fn submit_lifecycle_for(target: LifecycleTarget, action: Lifecycle) -> Result<u64, &'static str> {
    with(|s| queue_lifecycle(s, target, action))
}

pub fn submit_lifecycle(action: Lifecycle) -> Result<u64, &'static str> {
    submit_lifecycle_for(LifecycleTarget::Controls, action)
}

pub fn lifecycle_status_for(target: LifecycleTarget) -> Option<LifecycleStatus> {
    with(|s| {
        let mailbox = match target {
            LifecycleTarget::Controls => s.lifecycle.as_ref(),
            LifecycleTarget::Trainer => s.trainer.as_ref(),
        };
        Some(mailbox?.status())
    })
}

pub fn lifecycle_status() -> Option<LifecycleStatus> {
    lifecycle_status_for(LifecycleTarget::Controls)
}

/// Every lifecycle result exactly once: results retired by a dropped binding,
/// then the live Controls mailbox, then the live trainer mailbox. The menu
/// calls only this and `lifecycle_console`, so the trainer's outcome reaches
/// the console even while it stays open.
pub fn drain_lifecycle_results() -> Vec<LifecycleResult> {
    with(|s| {
        let mut results: Vec<_> = s.lifecycle_results.drain(..).collect();
        if let Some(mailbox) = &s.lifecycle { results.extend(mailbox.drain_results()); }
        if let Some(mailbox) = &s.trainer { results.extend(mailbox.drain_results()); }
        results
    })
}

/// Drain only the trainer's results, leaving Controls entries queued. The menu
/// uses `drain_lifecycle_results`; this is the per-target accessor for callers
/// that must not see Controls results at all.
pub fn drain_trainer_results() -> Vec<LifecycleResult> {
    with(|s| {
        let mut trainer_results = Vec::new();
        let mut kept = VecDeque::with_capacity(s.lifecycle_results.len());
        while let Some(result) = s.lifecycle_results.pop_front() {
            if result.target == LifecycleTarget::Trainer {
                trainer_results.push(result);
            } else {
                kept.push_back(result);
            }
        }
        s.lifecycle_results = kept;
        if let Some(mailbox) = &s.trainer { trainer_results.extend(mailbox.drain_results()); }
        trainer_results
    })
}

/// Whether the trainer profile bound its facade mailbox. The separate input
/// agent gates the direct F11 shortcut on this bound target, never on a loaded
/// plugin instance: the boundary exists before any load and after a failure.
pub fn trainer_console_bound() -> bool {
    with(|s| s.trainer.is_some())
}

fn console_action(name: &str) -> Option<Option<Lifecycle>> {
    Some(match name {
        "rphload" => Some(Lifecycle::Load),
        "rphunload" => Some(Lifecycle::Unload),
        "rphreload" => Some(Lifecycle::Reload),
        "rphstatus" => None,
        _ => return None,
    })
}

/// Route one console line to exactly one bound target. Only the target's own
/// name is accepted, so `controls` can never address the trainer and
/// `trainer` can never address Controls; the trainer accepts loads only. The
/// caller supplies the submission so the historical admission rules (focus)
/// are applied by the same code the hotkey and console paths already use.
pub fn console_route(
    target: LifecycleTarget,
    mailbox: Option<&LifecycleMailbox>,
    action: Option<Lifecycle>,
    words: &[&str],
    submit: impl FnOnce(Lifecycle) -> Result<u64, &'static str>,
) -> Result<String, &'static str> {
    let named = matches!(words, [word] if *word == target.label());
    // The Controls example keeps accepting a bare command; the trainer profile
    // accepts only its registered name.
    if !named && (target == LifecycleTarget::Trainer || !words.is_empty()) {
        return Err(match target {
            LifecycleTarget::Controls => "Only the registered controls example is supported.",
            LifecycleTarget::Trainer => "Only the registered trainer is supported.",
        });
    }
    let Some(mailbox) = mailbox else { return Err(target.unavailable()) };
    let Some(action) = action else { return Ok(mailbox.status().to_string()) };
    if target == LifecycleTarget::Trainer && action != Lifecycle::Load {
        return Err("Manual trainer unload and reload are disabled in this profile.");
    }
    submit(action).map(|id| format!("Accepted {} request={id}.", target.label()))
}

/// The single console entry point the menu calls. Inside the trainer profile
/// the bound trainer answers (`rphload trainer`, `rphstatus trainer`); outside
/// it the registered disposable Controls example answers exactly as before.
/// The two targets are never mixed and hotkeys are not routed here at all.
pub fn lifecycle_console(name: &str, tail: &str) -> Option<Result<String, &'static str>> {
    let action = console_action(name)?;
    let words: Vec<&str> = tail.split_ascii_whitespace().collect();
    Some(with(|s| {
        let target = if s.trainer.is_some() {
            LifecycleTarget::Trainer
        } else {
            LifecycleTarget::Controls
        };
        let mailbox = match target {
            LifecycleTarget::Controls => s.lifecycle.clone(),
            LifecycleTarget::Trainer => s.trainer.clone(),
        };
        console_route(target, mailbox.as_deref(), action, &words,
            |action| queue_lifecycle(s, target, action))
    }))
}

struct State {
    lifecycle: Option<Arc<LifecycleMailbox>>,
    trainer: Option<Arc<LifecycleMailbox>>,
    lifecycle_results: VecDeque<LifecycleResult>,
    controls: Controls,
    window: usize,
    focus: u64,
    keys: [bool; 255],
    pad: Pad,
    frozen_keys: [bool; 255],
    frozen_pad: Pad,
    disabled: [bool; 1024],
    owner_disabled: BTreeMap<u64, BTreeSet<u32>>,
    tick: u64,
    mouse: [f32; 2],
    draws: VecDeque<(u64, DrawCommand)>,
    owners: BTreeSet<u64>,
    checkpoints: BTreeMap<(u64, u64), ([f32; 3], f32, u32)>,
    camera: Option<Camera>,
    query_camera_pending: Option<Camera>,
    frozen_camera: Option<Camera>,
    resolution: Option<(u32, u32)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            lifecycle: None,
            trainer: None,
            lifecycle_results: VecDeque::new(),
            controls: Controls::default(),
            window: 0,
            focus: 0,
            keys: [false; 255],
            pad: Pad::default(),
            frozen_keys: [false; 255],
            frozen_pad: Pad::default(),
            disabled: [false; 1024],
            owner_disabled: BTreeMap::new(),
            tick: 0,
            mouse: [0.0; 2],
            draws: VecDeque::new(),
            owners: BTreeSet::new(),
            checkpoints: BTreeMap::new(),
            camera: None,
            query_camera_pending: None,
            frozen_camera: None,
            resolution: None,
        }
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(&mut STATE.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn observe_window(window: usize, focused: bool) {
    if !enabled() || window == 0 {
        return;
    }
    with(|s| {
        if s.window != window || !focused {
            s.controls.reset();
            s.keys.fill(false);
            s.pad = Pad::default();
            s.frozen_keys.fill(false);
            s.frozen_pad = Pad::default();
            // Force edge consumers to reject a baseline across an unobserved loss.
            s.tick = s.tick.saturating_add(2);
        }
        s.window = window;
        s.focus = if focused { 2 } else { 1 };
    });
}

pub fn forget_window(window: usize) {
    if enabled() { with(|s| forget_window_in(s, window)); }
}

fn forget_window_in(s: &mut State, window: usize) {
    if s.window != window || window == 0 { return; }
    s.window = 0;
    s.focus = 0;
    s.controls.reset();
    s.keys.fill(false);
    s.frozen_keys.fill(false);
    s.pad = Pad::default();
    s.frozen_pad = Pad::default();
    s.tick = s.tick.saturating_add(2);
}

pub fn observe_key(vk: u32, down: bool) {
    if !enabled() || !(1..=254).contains(&vk) {
        return;
    }
    with(|s| {
        if s.focus == 2 {
            if s.lifecycle.is_some() && matches!(vk, 0x74 | 0x75 | 0x77 | 0x78) {
                eprintln!("controls window vk={vk} down={down} frame={}", s.tick);
            }
            if down && !s.keys[vk as usize] {
                if vk == 0x77 && s.controls.owner != 0 && s.controls.previous.is_some() {
                    s.controls.taps = (s.controls.taps + 1).min(64);
                }
                let action = match vk {
                    0x74 => Some(Lifecycle::Load),
                    0x75 => Some(Lifecycle::Unload),
                    0x78 => Some(Lifecycle::Reload),
                    _ => None,
                };
                if let Some(action) = action { let _ = queue_lifecycle(s, LifecycleTarget::Controls, action); }
            }
            update_key(s, vk as usize, down);
        }
    });
}

fn update_key(s: &mut State, vk: usize, down: bool) {
    s.keys[vk] = down;
    for (generic, left, right) in [(0x10, 0xA0, 0xA1), (0x11, 0xA2, 0xA3), (0x12, 0xA4, 0xA5)] {
        if vk == left || vk == right {
            s.keys[generic] = s.keys[left] || s.keys[right];
        }
    }
}

pub fn observe_mouse(dx: f32, dy: f32) {
    if !enabled() || !dx.is_finite() || !dy.is_finite() {
        return;
    }
    with(|s| {
        if s.focus == 2 {
            s.mouse[0] = (s.mouse[0] + dx).clamp(-32768.0, 32768.0);
            s.mouse[1] = (s.mouse[1] + dy).clamp(-32768.0, 32768.0);
        }
    });
}

pub fn observe_pad(buttons: u32, lt: f32, rt: f32, x: f32, y: f32) {
    if !enabled() || ![lt, rt, x, y].iter().all(|v| v.is_finite()) {
        return;
    }
    with(|s| {
        if s.focus == 2 {
            s.pad = Pad {
                buttons,
                lt: lt.clamp(0.0, 1.0),
                rt: rt.clamp(0.0, 1.0),
                x: x.clamp(-1.0, 1.0),
                y: y.clamp(-1.0, 1.0),
            };
        }
    });
}

fn freeze(s: &mut State) {
    s.tick = s.tick.saturating_add(1);
    if s.focus == 2 && s.controls.owner != 0 {
        s.controls.sample(s.keys[0x77]);
    }
    s.frozen_keys = s.keys;
    s.frozen_pad = s.pad.clone();
    s.mouse = [0.0; 2];
    s.frozen_camera = s.query_camera_pending.take();
    s.camera = None;
}

/// One immutable observation interval per host present notification.
pub fn advance_frame() {
    if enabled() {
        with(freeze);
    }
}

pub fn focus() -> u64 {
    with(|s| s.focus)
}
pub fn tick() -> u64 {
    with(|s| s.tick)
}
pub fn key(vk: u32) -> (bool, u64) {
    with(|s| {
        (
            s.focus == 2 && (1..=254).contains(&vk) && s.frozen_keys[vk as usize],
            s.tick,
        )
    })
}

// The facade IDs are explicitly mapped to the HLE GameInput pad bits, not title IDs.
fn mapped(p: &Pad, control: u32) -> Option<f32> {
    let bit = |mask| if p.buttons & mask != 0 { 1.0 } else { 0.0 };
    Some(match control {
        21 => bit(0x4),
        22 => bit(0x10),
        24 | 71 => p.rt,
        25 | 72 => p.lt,
        32 => p.y.max(0.0),
        33 => (-p.y).max(0.0),
        34 | 63 => (-p.x).max(0.0),
        35 | 64 => p.x.max(0.0),
        36 => bit(0x1000),
        38 | 75 => bit(0x20),
        44 => bit(0x800),
        45 => bit(0x8),
        76 => bit(0x400),
        _ => return None,
    })
}

pub fn control(group: u32, id: u32) -> Option<(f32, bool, u64)> {
    if group != 0 || id > 1023 {
        return None;
    }
    with(|s| {
        mapped(&s.frozen_pad, id).map(|v| {
            (
                if s.focus == 2 { v } else { 0.0 },
                s.disabled[id as usize],
                s.tick,
            )
        })
    })
}

pub fn disable(group: u32, id: u32, disabled: bool) -> bool {
    if group != 0 || mapped(&Pad::default(), id).is_none() {
        return false;
    }
    with(|s| s.disabled[id as usize] = disabled);
    true
}

pub fn control_owned(owner: u64, group: u32, id: u32) -> Option<(f32, bool, u64)> {
    if group != 0 || id > 1023 {
        return None;
    }
    with(|s| {
        if !s.owners.contains(&owner) {
            return None;
        }
        mapped(&s.frozen_pad, id).map(|v| {
            (
                if s.focus == 2 { v } else { 0.0 },
                s.owner_disabled
                    .get(&owner)
                    .is_some_and(|d| d.contains(&id)),
                s.tick,
            )
        })
    })
}

pub fn disable_owned(owner: u64, group: u32, id: u32, disabled: bool) -> bool {
    if group != 0 || mapped(&Pad::default(), id).is_none() {
        return false;
    }
    with(|s| {
        if !s.owners.contains(&owner) {
            return false;
        }
        let set = s.owner_disabled.entry(owner).or_default();
        if disabled {
            set.insert(id);
        } else {
            set.remove(&id);
        }
        true
    })
}

/// Applies facade disables to the title's copied pad after observing its raw state.
pub fn filter_pad(
    mut buttons: u32,
    mut lt: f32,
    mut rt: f32,
    mut x: f32,
    mut y: f32,
) -> (u32, f32, f32, f32, f32) {
    if !enabled() {
        return (buttons, lt, rt, x, y);
    }
    with(|s| {
        let disabled = |id: usize| {
            s.disabled[id] || s.owner_disabled.values().any(|d| d.contains(&(id as u32)))
        };
        for (id, bit) in [
            (21, 0x4),
            (22, 0x10),
            (36, 0x1000),
            (38, 0x20),
            (75, 0x20),
            (44, 0x800),
            (45, 0x8),
            (76, 0x400),
        ] {
            if disabled(id) {
                buttons &= !bit;
            }
        }
        if disabled(24) || disabled(71) {
            rt = 0.0;
        }
        if disabled(25) || disabled(72) {
            lt = 0.0;
        }
        if (disabled(32) && y > 0.0) || (disabled(33) && y < 0.0) {
            y = 0.0;
        }
        if ((disabled(34) || disabled(63)) && x < 0.0)
            || ((disabled(35) || disabled(64)) && x > 0.0)
        {
            x = 0.0;
        }
    });
    (buttons, lt, rt, x, y)
}

fn enqueue_into(s: &mut State, command: DrawCommand) -> Result<(), i32> {
    if !(1..=4).contains(&command.kind)
        || !command.args.iter().all(|v| v.is_finite())
        || !command.font_size.is_finite()
        || command.text.encode_utf16().count() > 4096
        || command.font_name.encode_utf16().count() > 128
    {
        return Err(-1);
    }
    if s.draws.len() >= MAX_DRAWS {
        return Err(-19);
    }
    s.draws.push_back((0, command));
    Ok(())
}

pub fn enqueue(command: DrawCommand) -> Result<(), i32> {
    if !enabled() {
        return Err(-6);
    }
    with(|s| enqueue_into(s, command))
}

pub fn open_owner(owner: u64) -> Result<(), i32> {
    if !enabled() {
        return Err(-6);
    }
    with(|s| {
        if owner == 0 {
            return Err(-1);
        }
        if s.owners.contains(&owner) {
            return Err(-3);
        }
        if s.owners.len() >= 128 {
            return Err(-19);
        }
        s.owners.insert(owner);
        Ok(())
    })
}

pub fn close_owner(owner: u64) {
    with(|s| close_in(s, owner));
}

pub fn owner_is_open(owner: u64) -> bool {
    with(|s| s.owners.contains(&owner))
}

fn close_in(s: &mut State, owner: u64) {
    if s.controls.owner == owner {
        s.controls = Controls::default();
    }
    s.owners.remove(&owner);
    s.owner_disabled.remove(&owner);
    s.draws.retain(|(o, _)| *o != owner);
    s.checkpoints.retain(|(o, _), _| *o != owner);
}

pub fn enqueue_owned(owner: u64, command: DrawCommand) -> Result<(), i32> {
    if !enabled() {
        return Err(-6);
    }
    with(|s| {
        if !s.owners.contains(&owner) {
            return Err(-18);
        }
        enqueue_into(s, command)?;
        s.draws.back_mut().unwrap().0 = owner;
        Ok(())
    })
}

pub fn checkpoint_upsert_owned(
    owner: u64,
    id: u64,
    position: [f32; 3],
    radius: f32,
    argb: u32,
) -> Result<(), i32> {
    if !enabled() {
        return Err(-6);
    }
    with(|s| {
        if !s.owners.contains(&owner) {
            return Err(-18);
        }
        if id == 0
            || !position.iter().all(|v| v.is_finite())
            || !radius.is_finite()
            || radius <= 0.0
            || radius > 10000.0
        {
            return Err(-1);
        }
        if !s.checkpoints.contains_key(&(owner, id)) && s.checkpoints.len() >= 128 {
            return Err(-19);
        }
        s.checkpoints.insert((owner, id), (position, radius, argb));
        Ok(())
    })
}

pub fn checkpoint_delete_owned(owner: u64, id: u64) -> Result<(), i32> {
    with(|s| {
        if !s.owners.contains(&owner) {
            return Err(-18);
        }
        s.checkpoints.remove(&(owner, id)).map(|_| ()).ok_or(-2)
    })
}

#[derive(Clone, Debug)]
pub struct Camera {
    pub matrix: [[f32; 4]; 4],
    pub fov_degrees: f32,
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
}

fn valid_camera(c: &Camera) -> bool {
    c.matrix.iter().flatten().all(|v| v.is_finite())
        && c.fov_degrees.is_finite()
        && (1.0..179.0).contains(&c.fov_degrees)
        && c.aspect.is_finite()
        && c.aspect > 0.1
        && c.aspect < 10.0
        && c.near.is_finite()
        && c.far.is_finite()
        && c.near.min(c.far) > 0.0
        && c.near.max(c.far) > c.near.min(c.far)
        && (0..3).all(|i| {
            let len = c.matrix[i][..3].iter().map(|v| v * v).sum::<f32>();
            (len - 1.0).abs() < 0.02
        })
        && (0..3).all(|i| {
            (i + 1..3).all(|j| {
                (0..3)
                    .map(|k| c.matrix[i][k] * c.matrix[j][k])
                    .sum::<f32>()
                    .abs()
                    < 0.02
            })
        })
}

/// Mirrors the existing upscaler qualification of viewport planes and FOV.
pub fn camera_matches_dispatch(c: &Camera, planes: [f32; 2], fov_radians: f32) -> bool {
    let close = |a: f32, b: f32| {
        a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-3 * a.abs().max(b.abs())
    };
    valid_camera(c)
        && close(c.near.min(c.far), planes[0].min(planes[1]))
        && close(c.near.max(c.far), planes[0].max(planes[1]))
        && close(c.fov_degrees.to_radians(), fov_radians)
}

/// Called only with a camera captured on the existing upscaler-recording thread.
pub fn observe_camera(camera: Option<Camera>) {
    if enabled() {
        with(|s| {
            if let Some(camera) = camera.filter(valid_camera) {
                s.query_camera_pending = Some(camera.clone());
                s.camera = Some(camera);
            }
        });
    }
}

fn project_with(c: &Camera, point: [f32; 3]) -> Option<[f32; 2]> {
    if !point.iter().all(|v| v.is_finite()) {
        return None;
    }
    let d: [f32; 3] = std::array::from_fn(|i| point[i] - c.matrix[3][i]);
    let dot = |axis: usize| (0..3).map(|i| d[i] * c.matrix[axis][i]).sum::<f32>();
    let depth = -dot(2);
    if depth <= c.near.min(c.far) || depth >= c.near.max(c.far) {
        return None;
    }
    let tan = (c.fov_degrees.to_radians() * 0.5).tan();
    let x = (1.0 + dot(0) / (depth * tan * c.aspect)) * 960.0;
    let y = (1.0 - dot(1) / (depth * tan)) * 540.0;
    (x.is_finite() && y.is_finite()).then_some([x, y])
}

pub fn project(point: [f32; 3]) -> Option<[f32; 2]> {
    with(|s| {
        s.frozen_camera
            .as_ref()
            .and_then(|c| project_with(c, point))
    })
}

pub fn has_draws() -> bool {
    enabled() && with(|s| !s.draws.is_empty() || (!s.checkpoints.is_empty() && s.camera.is_some()))
}
pub fn resolution() -> Option<(u32, u32)> {
    with(|s| s.resolution)
}
pub fn take_draws(width: u32, height: u32) -> Vec<DrawCommand> {
    if !enabled() || width == 0 || height == 0 {
        return Vec::new();
    }
    with(|s| {
        s.resolution = Some((width, height));
        let mut draws: Vec<_> = s.draws.drain(..).map(|(_, c)| c).collect();
        if let Some(camera) = s.camera.take() {
            for (position, radius, argb) in s.checkpoints.values() {
                if draws.len() >= MAX_DRAWS {
                    break;
                }
                if let Some([x, y]) = project_with(&camera, *position) {
                    let depth = (0..3)
                        .map(|i| (position[i] - camera.matrix[3][i]) * -camera.matrix[2][i])
                        .sum::<f32>();
                    let diameter = (radius * 1080.0
                        / (depth * (camera.fov_degrees.to_radians() * 0.5).tan()))
                    .clamp(1.0, 512.0);
                    let mut args = [0.0; 8];
                    args[..3].copy_from_slice(&[x, y, diameter]);
                    draws.push(DrawCommand {
                        kind: 4,
                        args,
                        argb: *argb,
                        font_size: 0.0,
                        font_name: String::new(),
                        text: String::new(),
                    });
                }
            }
        }
        draws
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flag_is_exact() {
        assert!(enabled_value(Some("1")));
        for value in [
            None,
            Some(""),
            Some("true"),
            Some(" 1"),
            Some("1 "),
            Some("0"),
        ] {
            assert!(!enabled_value(value));
        }
    }

    #[test]
    fn generic_modifier_stays_down_while_either_side_is_held() {
        let mut s = State::default();
        update_key(&mut s, 0xA0, true);
        update_key(&mut s, 0xA1, true);
        update_key(&mut s, 0xA0, false);
        assert!(s.keys[0x10]);
        assert!(!s.keys[0xA0]);
        assert!(s.keys[0xA1]);
        update_key(&mut s, 0xA1, false);
        assert!(!s.keys[0x10]);
    }

    #[test]
    fn destroyed_host_window_makes_focus_unavailable_and_clears_input() {
        let mut s = State::default();
        s.window = 123;
        s.focus = 2;
        s.keys[65] = true;
        s.frozen_keys[65] = true;
        forget_window_in(&mut s, 999);
        assert_eq!(s.focus, 2);
        forget_window_in(&mut s, 123);
        assert_eq!(s.window, 0);
        assert_eq!(s.focus, 0);
        assert!(!s.keys[65]);
        assert!(!s.frozen_keys[65]);
        assert_eq!(s.tick, 2);
    }
    #[test]
    fn snapshot_does_not_change_between_frames() {
        let mut s = State::default();
        s.keys[65] = true;
        s.pad.rt = 0.75;
        freeze(&mut s);
        s.keys[65] = false;
        s.pad.rt = 0.0;
        assert!(s.frozen_keys[65]);
        assert_eq!(mapped(&s.frozen_pad, 24), Some(0.75));
        freeze(&mut s);
        assert!(!s.frozen_keys[65]);
        assert_eq!(s.tick, 2);
    }
    #[test]
    fn facade_map_is_bounded_and_uses_hle_pad_bits() {
        let p = Pad {
            buttons: 0x4 | 0x800,
            lt: 0.2,
            rt: 0.8,
            x: -0.5,
            y: 0.75,
        };
        assert_eq!(mapped(&p, 21), Some(1.0));
        assert_eq!(mapped(&p, 44), Some(1.0));
        assert_eq!(mapped(&p, 63), Some(0.5));
        assert_eq!(mapped(&p, 71), Some(0.8));
        assert_eq!(mapped(&p, 999), None);
    }
    #[test]
    fn queue_refuses_overflow_and_invalid_payload() {
        let mut s = State::default();
        let mut c = DrawCommand {
            kind: 2,
            args: [0.0; 8],
            argb: 0xffffffff,
            font_size: 12.0,
            font_name: String::new(),
            text: String::new(),
        };
        for _ in 0..MAX_DRAWS {
            assert_eq!(enqueue_into(&mut s, c.clone()), Ok(()));
        }
        assert_eq!(enqueue_into(&mut s, c.clone()), Err(-19));
        s.draws.clear();
        c.args[0] = f32::NAN;
        assert_eq!(enqueue_into(&mut s, c), Err(-1));
        assert!(s.draws.is_empty());
    }

    fn camera() -> Camera {
        Camera {
            matrix: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            fov_degrees: 90.0,
            aspect: 1920.0 / 1080.0,
            near: 0.1,
            far: 1000.0,
        }
    }

    #[test]
    fn camera_projection_requires_finite_orthonormal_observation() {
        let mut c = camera();
        assert!(valid_camera(&c));
        assert_eq!(project_with(&c, [0.0, 0.0, -10.0]), Some([960.0, 540.0]));
        assert!(project_with(&c, [0.0, 0.0, 10.0]).is_none());
        assert!(project_with(&c, [0.0, 0.0, -0.01]).is_none());
        assert!(project_with(&c, [f32::NAN, 0.0, -10.0]).is_none());
        c.matrix[0][0] = 2.0;
        assert!(!valid_camera(&c));
        c = camera();
        c.matrix[1] = c.matrix[0];
        assert!(!valid_camera(&c));
        c = camera();
        c.aspect = f32::INFINITY;
        assert!(!valid_camera(&c));
    }

    #[test]
    fn projection_snapshot_survives_ui_consumption_for_one_tick() {
        let mut s = State::default();
        s.camera = Some(camera());
        s.query_camera_pending = s.camera.clone();
        let _ui_camera = s.camera.take();
        freeze(&mut s);
        assert_eq!(
            s.frozen_camera
                .as_ref()
                .and_then(|c| project_with(c, [0.0, 0.0, -10.0])),
            Some([960.0, 540.0])
        );
        freeze(&mut s);
        assert!(s.frozen_camera.is_none());
    }

    #[test]
    fn camera_requires_matching_upscaler_planes_and_fov() {
        let c = camera();
        assert!(camera_matches_dispatch(
            &c,
            [0.1, 1000.0],
            90.0f32.to_radians()
        ));
        assert!(camera_matches_dispatch(
            &c,
            [1000.0, 0.1],
            90.0f32.to_radians()
        ));
        assert!(!camera_matches_dispatch(
            &c,
            [0.2, 1000.0],
            90.0f32.to_radians()
        ));
        assert!(!camera_matches_dispatch(
            &c,
            [0.1, 1000.0],
            60.0f32.to_radians()
        ));
        assert!(!camera_matches_dispatch(
            &c,
            [f32::NAN, 1000.0],
            90.0f32.to_radians()
        ));
    }

    #[test]
    fn owner_close_purges_only_its_work_and_disables() {
        let mut s = State::default();
        s.owners.extend([7, 8]);
        s.owner_disabled.insert(7, BTreeSet::from([24]));
        s.owner_disabled.insert(8, BTreeSet::from([25]));
        s.checkpoints.insert((7, 1), ([0.0; 3], 1.0, 0xffffffff));
        s.checkpoints.insert((8, 1), ([0.0; 3], 1.0, 0xffffffff));
        let c = DrawCommand {
            kind: 2,
            args: [0.0; 8],
            argb: 0xffffffff,
            font_size: 0.0,
            font_name: String::new(),
            text: String::new(),
        };
        s.draws.extend([(7, c.clone()), (8, c)]);
        close_in(&mut s, 7);
        close_in(&mut s, 7);
        assert_eq!(s.owners, BTreeSet::from([8]));
        assert_eq!(s.draws.len(), 1);
        assert_eq!(s.draws[0].0, 8);
        assert_eq!(s.checkpoints.len(), 1);
        assert!(s.checkpoints.contains_key(&(8, 1)));
        assert_eq!(s.owner_disabled.len(), 1);
        assert!(s.owner_disabled.contains_key(&8));
    }

    fn bound_trainer() -> Arc<LifecycleMailbox> {
        Arc::new(LifecycleMailbox::new_for(LifecycleTarget::Trainer, 0))
    }

    #[test]
    fn controls_entry_points_never_operate_on_a_bound_trainer() {
        let mut s = State::default();
        s.focus = 2;
        let trainer = bound_trainer();
        s.trainer = Some(trainer.clone());
        // No Controls mailbox: every Controls path refuses, including the
        // F5/F6/F9 hotkey route this function backs.
        assert_eq!(
            queue_lifecycle(&mut s, LifecycleTarget::Controls, Lifecycle::Load),
            Err("Controls example unavailable.")
        );
        assert_eq!(
            queue_lifecycle(&mut s, LifecycleTarget::Controls, Lifecycle::Unload),
            Err("Controls example unavailable.")
        );
        assert_eq!(
            queue_lifecycle(&mut s, LifecycleTarget::Controls, Lifecycle::Reload),
            Err("Controls example unavailable.")
        );
        let status = trainer.status();
        assert_eq!((status.generation, status.state, status.accepted), (0, PluginState::Unloaded, 0));
        assert!(s.lifecycle.is_none());
        assert!(s.trainer.is_some());
        // The trainer route itself is bounded and load-only.
        assert_eq!(queue_lifecycle(&mut s, LifecycleTarget::Trainer, Lifecycle::Load), Ok(1));
        assert_eq!(
            queue_lifecycle(&mut s, LifecycleTarget::Trainer, Lifecycle::Unload),
            Ok(2)
        );
        assert_eq!(trainer.status().accepted, 2);
    }

    #[test]
    fn console_routes_accept_only_their_own_registered_name() {
        let controls = LifecycleMailbox::new(7);
        let trainer = bound_trainer();
        assert_eq!(
            console_route(LifecycleTarget::Controls, Some(&controls), None, &["trainer"],
                |action| controls.submit(action)),
            Err("Only the registered controls example is supported.")
        );
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), None, &["controls"],
                |action| trainer.submit(action)),
            Err("Only the registered trainer is supported.")
        );
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), None, &["trainer", "extra"],
                |action| trainer.submit(action)),
            Err("Only the registered trainer is supported.")
        );
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), None, &[],
                |action| trainer.submit(action)),
            Err("Only the registered trainer is supported.")
        );
        // The Controls example still accepts a bare command name.
        assert!(
            console_route(LifecycleTarget::Controls, Some(&controls), None, &[],
                |action| controls.submit(action)).is_ok()
        );
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), None, &["trainer"],
                |action| trainer.submit(action)).as_deref(),
            Ok("trainer generation=0 state=Unloaded last_failure=None accepted=0 completed=0 pending=0")
        );
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), Some(Lifecycle::Load), &["trainer"],
                |action| trainer.submit(action)),
            Ok("Accepted trainer request=1.".to_owned())
        );
        // Duplicate loads are admitted by the mailbox and refused by the
        // dormant worker; a manual unload or reload is refused here.
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), Some(Lifecycle::Unload), &["trainer"],
                |action| trainer.submit(action)),
            Err("Manual trainer unload and reload are disabled in this profile.")
        );
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), Some(Lifecycle::Reload), &["trainer"],
                |action| trainer.submit(action)),
            Err("Manual trainer unload and reload are disabled in this profile.")
        );
        assert_eq!(trainer.status().accepted, 1);
    }

    #[test]
    fn console_routes_refuse_a_profile_whose_mailbox_is_missing() {
        assert_eq!(
            console_route(LifecycleTarget::Trainer, None, None, &["trainer"], |_| Ok(0)),
            Err("Trainer unavailable.")
        );
        assert_eq!(
            console_route(LifecycleTarget::Controls, None, None, &[], |_| Ok(0)),
            Err("Controls example unavailable.")
        );
        assert_eq!(
            console_route(LifecycleTarget::Controls, None, Some(Lifecycle::Load), &["controls"], |_| Ok(0)),
            Err("Controls example unavailable.")
        );
    }

    /// The menu has one console entry point and can only see the response
    /// string, so every response names the target that answered: status lines
    /// start with the label and acceptance lines carry it after `Accepted`.
    #[test]
    fn console_responses_identify_their_target_for_the_menu() {
        let trainer = bound_trainer();
        let controls = LifecycleMailbox::new(7);
        let trainer_status = console_route(LifecycleTarget::Trainer, Some(&trainer), None, &["trainer"],
            |action| trainer.submit(action)).unwrap();
        assert!(trainer_status.starts_with("trainer "), "{trainer_status}");
        assert_eq!(
            console_route(LifecycleTarget::Trainer, Some(&trainer), Some(Lifecycle::Load), &["trainer"],
                |action| trainer.submit(action)),
            Ok("Accepted trainer request=1.".to_owned())
        );
        let controls_status = console_route(LifecycleTarget::Controls, Some(&controls), None, &[],
            |action| controls.submit(action)).unwrap();
        assert!(controls_status.starts_with("controls "), "{controls_status}");
        assert_eq!(
            console_route(LifecycleTarget::Controls, Some(&controls), Some(Lifecycle::Load), &[],
                |action| controls.submit(action)),
            Ok("Accepted controls request=1.".to_owned())
        );
    }
}
