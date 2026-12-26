//! The passive observer and the separate Demo path share the interpreter checks.
//! Only the live dispatch callback can borrow a worker's current activation.
use super::{HostErrorGuard, ObserverGate, ROOT, Sample, current_thread_birth, sample, tls_matches_gate};
use crate::native_service::{OwnedContextObservation, ThreadIdentity, qpc_clock};
use crate::vise_native::Native;
use crate::vise_object::{ScriptOwner, read_at};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

mod selection;
use selection::Selection;

pub(super) fn matches(gate: &ObserverGate, tls: Sample, receiver: usize, payload: usize, target: usize) -> bool {
    tls_matches_gate(gate, &tls) && tls.plus_1470 >= 0x10000 && receiver >= 0x10000
        && tls.plus_1478 == receiver as u64 && payload >= 0x10000
        && target.checked_sub(gate.loaded_base).is_some_and(|rva| rva < gate.image_size)
}

#[derive(Clone, Copy)]
pub struct Reading {
    pub frame: u64,
    pub tid: u32,
    pub main: bool,
    pub state: u32,
    pub script: u32,
    pub status: &'static str,
    pub getter: bool,
    pub arena: u32,
}

const EMPTY: Reading = Reading { frame: 0, tid: 0, main: false, state: u32::MAX, script: 0,
    status: "tls", getter: false, arena: u32::MAX };
static BUFFER: Mutex<([Reading; 512], usize)> = Mutex::new(([EMPTY; 512], 0));
static SEEN: [AtomicU64; 2048] = [const { AtomicU64::new(0) }; 2048];
static CALLS: AtomicU64 = AtomicU64::new(0);
static DROPS: AtomicU64 = AtomicU64::new(0);
static GETTERS: AtomicU64 = AtomicU64::new(0);
static DEMO_SCRIPT: Mutex<Selection> = Mutex::new(Selection::EMPTY);

impl Reading {
    fn refusal(&self) -> Option<&'static str> {
        if self.status != "ready" { return Some(self.status); }
        if self.main || self.tid == 0 || self.frame == 0 || !self.getter { return Some("dispatch"); }
        if self.script == 0 { return Some("script"); }
        if self.arena != 2 { return Some("arena"); }
        if self.state >= 4 { return Some("state"); }
        None
    }

    fn select(&self, choice: &Mutex<Selection>) -> Result<(), &'static str> {
        if let Some(reason) = self.refusal() { return Err(reason); }
        choice.try_lock().map_err(|_| "selection_busy")?.admit(self.frame, self.script)
    }
}

/// A worker dispatch never gets access to the main thread's VEH service.
pub(crate) struct SpawnHit<'a> {
    observation: &'a OwnedContextObservation,
    base: usize,
    size: usize,
    pub(crate) worker: Option<ScriptOwner>,
    _same_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl<'a> SpawnHit<'a> {
    pub(crate) fn main(hit: &'a super::VehOwnedHit<'_>) -> Self {
        Self { observation: &hit.observation, base: hit.loaded_base(), size: hit.image_size(),
            worker: None, _same_thread: std::marker::PhantomData }
    }
    pub(crate) fn observation(&self) -> OwnedContextObservation { *self.observation }
    pub(crate) fn loaded_base(&self) -> usize { self.base }
    pub(crate) fn image_size(&self) -> usize { self.size }

    pub(crate) fn still_current(&self) -> bool {
        let Some(owner) = self.worker else { return true };
        let o = self.observation;
        super::service_observer_ready(self.base, self.size, Some(o.tls_index))
            && unsafe { GetCurrentThreadId() } == o.thread_id
            && current_thread_birth() == Some(o.thread_birth)
            && sample(o.tls_index).is_some_and(|s| (s.block, s.plus_1470, s.plus_1478)
                == (o.tls_block, o.tls_owner, o.tls_context))
            && ScriptOwner::inspect(o.thread(), o.tls_block, owner.context, owner.collector, &mut None) == Ok(owner)
            && unsafe { crate::native_fault::vise_program(self.base, self.size, owner.context, Some(o.tls_index)) }
                == Some(o.script_context as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_verified_getters_vote_and_a_script_can_run_on_several_workers() {
        let choice = Mutex::new(Selection::default());
        let mut row = Reading { tid: 1, script: 6, state: 2, arena: 2, getter: true, status: "ready", ..EMPTY };
        for frame in 1..=16 {
            row.frame = frame;
            for invalid in [Reading { status: "changed", ..row }, Reading { main: true, ..row },
                Reading { getter: false, ..row }, Reading { arena: 1, ..row }, Reading { state: 5, ..row }] {
                assert!(invalid.select(&choice).is_err());
            }
        }
        for frame in 17..29 {
            row.frame = frame;
            row.tid = 1 + (frame % 5) as u32;
            assert_eq!(row.select(&choice), Err("selecting"));
        }
        row.frame = 29;
        assert_eq!(row.select(&choice), Ok(()));
        assert_eq!(Reading { script: 7, ..row }.select(&choice), Err("script"));
        let _busy = choice.lock().unwrap();
        assert_eq!(row.select(&choice), Err("selection_busy"));
    }

    #[test]
    fn reports_why_a_ready_lookup_did_not_reach_the_sampler() {
        let valid = Reading { tid: 1, script: 7, state: 2, frame: 1, arena: 2, getter: true, status: "ready", ..EMPTY };
        assert_eq!(valid.refusal(), None);
        assert_eq!(Reading { script: 0, ..valid }.refusal(), Some("script"));
        assert_eq!(Reading { state: 5, ..valid }.refusal(), Some("state"));
        assert_eq!(Reading { status: "collector", ..valid }.refusal(), Some("collector"));
        assert_eq!(Reading { arena: 0, ..valid }.refusal(), Some("arena"));
    }
    #[test]
    fn only_a_verified_live_worker_getter_can_service_the_ped() {
        let mut r = Reading { tid: 50, script: 7, state: 2, frame: 99, arena: 2, getter: true, status: "ready", ..EMPTY };
        let choice = Mutex::new(Selection::EMPTY);
        for frame in 87..99 { assert_eq!(Reading { frame, ..r }.select(&choice), Err("selecting")); }
        assert_eq!(r.select(&choice), Ok(()));
        for invalid in [Reading { main: true, ..r }, Reading { script: 28, ..r },
            Reading { getter: false, ..r }, Reading { arena: 0, ..r }, Reading { state: 5, ..r },
            Reading { tid: 0, ..r }, Reading { frame: 0, ..r }] {
            assert!(invalid.select(&choice).is_err());
        }
        for reason in ["receiver", "init", "birth", "collector", "program", "payload", "changed", "capacity", "helpers"] {
            r.status = reason;
            assert_eq!(r.select(&choice), Err(reason));
        }
    }
}

pub fn drain() -> (Vec<Reading>, u64, u64, u64) {
    let mut batch = Vec::with_capacity(512);
    if let Ok(mut b) = BUFFER.try_lock() {
        batch.extend_from_slice(&b.0[..b.1]);
        b.1 = 0;
    }
    (batch, CALLS.load(Relaxed), GETTERS.load(Relaxed), DROPS.load(Relaxed))
}

fn inspect(gate: &ObserverGate, row: &mut Reading, receiver: usize, payload: usize, target: usize,
    accept: impl FnOnce(&Reading, Sample, ThreadIdentity, ScriptOwner)) -> &'static str {
    let Some(tls) = sample(gate.saved_index) else { return "tls" };
    if !matches(gate, tls, receiver, payload, target) { return "receiver"; }
    if read_at::<1>(tls.block as usize, 8) != Some([1]) { return "init"; }
    row.arena = read_at(tls.block as usize, 0x1458).map(u32::from_le_bytes).unwrap_or(u32::MAX);
    let Some(birth) = current_thread_birth().filter(|&x| x != 0) else { return "birth" };
    let thread = ThreadIdentity { thread_id: row.tid, thread_birth: birth };
    let mut fields = None;
    let owner = ScriptOwner::inspect(thread, tls.block, receiver, tls.plus_1470 as usize, &mut fields);
    if let Some((word, id)) = fields { row.state = word; row.script = id; }
    let owner = match owner { Ok(o) => o, Err(reason) => return reason };
    let status = crate::vise_spawn::inspect_dispatch(gate.loaded_base, gate.image_size, gate.saved_index, owner, payload);
    if sample(gate.saved_index) != Some(tls) { return "changed"; }
    row.status = status;
    if status == "ready" { accept(row, tls, thread, owner); }
    status
}

/// # Safety
/// Must be called synchronously from the verified pre-call instruction in the
/// mapped interpreter, with that invocation's original registers and return PC.
pub unsafe fn service_ped(frame: u64, receiver: usize, payload: usize, target: usize, return_pc: usize) {
    let Some(root) = ROOT.get().copied().filter(|root| root.is_armed()) else { return };
    let gate = &root.gate;
    if return_pc != gate.site - 6 || frame == 0 { return; }
    CALLS.fetch_add(1, Relaxed);
    let Some(native) = [Native::PlayerPedId, Native::GetPlayerPed].into_iter()
        .find(|n| target == gate.loaded_base + n.info().rva as usize) else { return };
    GETTERS.fetch_add(1, Relaxed);
    let _errors = HostErrorGuard::new();
    let tid = unsafe { GetCurrentThreadId() };
    if tid == 0 || tid == root.armed_tid { return; }
    let mut row = Reading { frame, tid, getter: true, ..EMPTY };
    let skip = |stage| {
        if SEEN[0].swap(frame, Relaxed) != frame { record(Reading { status: stage, ..row }); }
    };
    let Some(source) = crate::world_source::installed_source() else { return skip("source") };
    if let Err(reason) = source.script_ped_ready() { return skip(reason); }
    if !crate::vise_native::verify_mapped_entry(gate.loaded_base, gate.image_size, native.info()) { return skip("entry") }
    let Some((captured_qpc, _)) = qpc_clock() else { return skip("clock") };
    let mut action = None;
    let status = inspect(gate, &mut row, receiver, payload, target, |reading, tls, thread, owner| {
        if let Err(reason) = reading.select(&DEMO_SCRIPT) {
            action = Some(reason);
            return;
        }
        let observation = OwnedContextObservation {
            thread_id: tid, thread_birth: thread.thread_birth, sequence: frame,
            captured_qpc, script_context: payload as u64, tls_index: gate.saved_index,
            tls_block: tls.block, tls_context: tls.plus_1478, tls_owner: tls.plus_1470,
        };
        let hit = SpawnHit { observation: &observation, base: gate.loaded_base, size: gate.image_size,
            worker: Some(owner), _same_thread: std::marker::PhantomData };
        action = if hit.still_current() { source.on_script_ped(&hit) } else { Some("recheck") };
    });
    row.status = action.unwrap_or(status);
    if matches!(row.status, "sample" | "queue") || SEEN[1].swap(frame, Relaxed) != frame {
        record(row);
    }
}

pub fn observe(frame: u64, receiver: usize, payload: usize, target: usize, return_pc: usize) {
    let Some(root) = ROOT.get().copied().filter(|root| root.is_armed()) else { return };
    let gate = &root.gate;
    if return_pc != gate.site - 6 || frame == 0 { return; }
    CALLS.fetch_add(1, Relaxed);
    let getter = [Native::PlayerPedId, Native::GetPlayerPed].iter()
        .any(|n| target == gate.loaded_base + n.info().rva as usize);
    if getter { GETTERS.fetch_add(1, Relaxed); }
    let _errors = HostErrorGuard::new();
    let tid = unsafe { GetCurrentThreadId() };
    // Hash collisions can suppress a sample. Only the raw counters cover every dispatch.
    let index = ((receiver >> 4) ^ (receiver >> 15) ^ (tid as usize >> 2)) % SEEN.len();
    if !getter && SEEN[index].swap(frame, Relaxed) == frame { return; }
    let mut row = Reading { frame, tid, main: tid == root.armed_tid, getter, ..EMPTY };
    row.status = inspect(gate, &mut row, receiver, payload, target, |_, _, _, _| {});
    record(row);
}

fn record(row: Reading) {
    if let Ok(mut b) = BUFFER.try_lock() {
        let i = b.1;
        if i < b.0.len() { b.0[i] = row; b.1 += 1; return; }
    }
    DROPS.fetch_add(1, Relaxed);
}
