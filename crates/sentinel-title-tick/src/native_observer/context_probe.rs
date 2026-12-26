//! One title-thread producer. Only the observer controller writes the file.
use super::{
    DiagnosticConfig, HostErrorGuard, ObserverGate, RET_POISON, ROOT, current_thread_birth,
    read_exact,
};
use crate::native_service::{NATIVE_READERS, qpc_clock};
use sentinel_plugin_abi::NativeCtx;
use std::io::{self, Write};
use std::sync::{
    Mutex, OnceLock,
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{AcqRel, Acquire, Release},
    },
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

const LIMIT: u64 = 600;
const SECONDS: u64 = 120;
const CAPACITY: usize = 65536;
static PROBE: OnceLock<Probe> = OnceLock::new();

#[derive(Clone, Copy, Default)]
struct Reading {
    results: [u64; 3],
    globals: [u32; 3],
    attempted: usize,
    fault: bool,
    matched: bool,
}
#[derive(Clone, Copy)]
struct Identity {
    tid: u32,
    birth: u64,
    qpc: u64,
    rdx: u64,
}
enum Event {
    Sample(Identity, u64, Reading),
    Hit(u64, u64, u64),
    Stop(&'static str),
}
struct Probe {
    gate: ObserverGate,
    first: OnceLock<Identity>,
    deadline: AtomicU64,
    frame: AtomicU64,
    busy: AtomicBool,
    stopped: AtomicBool,
    events: Box<[OnceLock<Event>]>,
    next: AtomicU64,
    output: Mutex<(std::fs::File, usize)>,
}

pub fn configure(config: &DiagnosticConfig, path: &std::path::Path) -> io::Result<()> {
    if std::env::var_os("SENTINEL_CONTEXT_PROBE").as_deref() != Some(std::ffi::OsStr::new("1"))
        || !path.is_absolute()
    {
        return Err(io::Error::other(
            "context probe requires explicit opt-in and absolute path",
        ));
    }
    let gate = ObserverGate::validate_mapped(config).map_err(io::Error::other)?;
    for reader in NATIVE_READERS {
        for (offset, len) in [(reader.rva, 1), (reader.global_rva, 4)] {
            let offset = offset as usize;
            if offset + len > gate.image_size
                || !read_exact(gate.loaded_base + offset, &mut [0; 4][..len])
            {
                return Err(io::Error::other("unmapped context probe reader or global"));
            }
        }
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    PROBE
        .set(Probe {
            gate,
            first: OnceLock::new(),
            deadline: AtomicU64::new(0),
            frame: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            next: AtomicU64::new(0),
            events: (0..CAPACITY).map(|_| OnceLock::new()).collect(),
            output: Mutex::new((file, 0)),
        })
        .map_err(|_| io::Error::other("context probe already configured"))
}

impl Probe {
    fn emit(&self, event: Event) {
        let index = self.next.fetch_add(1, AcqRel) as usize;
        if let Some(slot) = self.events.get(index) {
            let _ = slot.set(event);
        } else {
            self.stopped.store(true, Release);
        }
    }
    fn stop(&self, reason: &'static str) {
        if !self.stopped.swap(true, AcqRel) {
            self.emit(Event::Stop(reason));
        }
    }
    fn expired(&self, now: u64) -> bool {
        let end = self.deadline.load(Acquire);
        if end != 0 && now >= end {
            self.stop("deadline");
            return true;
        }
        self.stopped.load(Acquire)
    }
    fn sample(&self, id: Identity, frame: u64) {
        let mut data = Reading::default();
        for (i, reader) in NATIVE_READERS.iter().enumerate() {
            let Some((now, _)) = qpc_clock() else {
                return self.stop("clock");
            };
            if self.expired(now) {
                return;
            }
            let mut bytes = [0; 4];
            if !read_exact(
                self.gate.loaded_base + reader.global_rva as usize,
                &mut bytes,
            ) {
                return self.stop("global_read");
            }
            data.globals[i] = u32::from_le_bytes(bytes);
            data.attempted = i + 1;
            data.results[i] = RET_POISON;
            let mut ctx = NativeCtx {
                args: std::ptr::null_mut(),
                ret: &mut data.results[i],
                arg_count: 0,
                ret_count: 1,
            };
            // Pinned image, fixed zero-input readers, synchronous AV boundary.
            let target = self.gate.loaded_base + reader.rva as usize;
            data.fault = !unsafe {
                crate::native_fault::call(std::mem::transmute(target), &mut ctx, id.rdx as *mut _)
            };
            if data.fault || !matches_global(data.results[i], data.globals[i]) {
                break;
            }
            data.matched = i == 2;
        }
        self.emit(Event::Sample(id, frame, data));
        if !data.matched {
            self.stop(if data.fault { "fault" } else { "mismatch" });
        } else if frame == LIMIT {
            self.stop("full_window");
        }
    }
}
fn matches_global(value: u64, global: u32) -> bool {
    value == i64::from(global as i32) as u64
}

pub(super) fn owned(tid: u32, birth: u64, rdx: u64, gated: bool) {
    let Some(p) = PROBE.get() else {
        return;
    };
    if p.stopped.load(Acquire) {
        return;
    }
    let Some((qpc, frequency)) = qpc_clock() else {
        return p.stop("clock");
    };
    if p.expired(qpc) {
        return;
    }
    if p.first.get().is_some() {
        p.emit(Event::Hit(p.frame.load(Acquire), qpc, rdx));
    } else if gated && rdx != 0 && birth != 0 && !p.busy.swap(true, AcqRel) {
        let id = Identity {
            tid,
            birth,
            qpc,
            rdx,
        };
        p.deadline.store(
            qpc.saturating_add(frequency.saturating_mul(SECONDS)),
            Release,
        );
        if p.first.set(id).is_ok() {
            p.sample(id, 0);
        }
        p.busy.store(false, Release);
    }
}

pub fn tick() {
    let Some(p) = PROBE.get() else {
        return;
    };
    let Some(&first) = p.first.get() else {
        return;
    };
    if p.stopped.load(Acquire) {
        return;
    }
    let _errors = HostErrorGuard::new();
    if unsafe { GetCurrentThreadId() } != first.tid
        || current_thread_birth() != Some(first.birth)
        || !ROOT
            .get()
            .is_some_and(|root| root.is_armed() && root.gate == p.gate)
    {
        return p.stop("thread_or_gate");
    }
    if p.busy.swap(true, AcqRel) {
        return p.stop("reentry");
    }
    if let Some((qpc, _)) = qpc_clock() {
        if !p.expired(qpc) {
            let frame = p.frame.fetch_add(1, AcqRel) + 1;
            p.sample(Identity { qpc, ..first }, frame);
        }
    } else {
        p.stop("clock");
    }
    p.busy.store(false, Release);
}

pub fn poll() -> io::Result<()> {
    let Some(p) = PROBE.get() else {
        return Ok(());
    };
    if !p.busy.load(Acquire)
        && let Some((now, _)) = qpc_clock()
    {
        p.expired(now);
    }
    let mut out = p
        .output
        .lock()
        .map_err(|_| io::Error::other("probe output lock"))?;
    let (file, index) = &mut *out;
    while let Some(event) = p.events.get(*index).and_then(OnceLock::get) {
        match event {
            Event::Sample(id, frame, data) => {
                let kind = if *frame == 0 { "acquisition" } else { "frame" };
                writeln!(
                    file,
                    r#"{{"event":"{kind}","frame":{frame},"tid":{},"birth":{},"qpc":{},"rdx":{},"results":{:?},"globals":{:?},"match_bool":{},"fault_count":{}}}"#,
                    id.tid,
                    id.birth,
                    id.qpc,
                    id.rdx,
                    &data.results[..data.attempted],
                    &data.globals[..data.attempted],
                    data.matched,
                    u8::from(data.fault)
                )?;
            }
            Event::Hit(frame, qpc, rdx) => writeln!(
                file,
                r#"{{"event":"owned_hit","frame":{frame},"qpc":{qpc},"rdx":{rdx},"rdx_equals_captured":{}}}"#,
                p.first.get().is_some_and(|id| id.rdx == *rdx)
            )?,
            Event::Stop(reason) => writeln!(file, r#"{{"event":"stop","reason":"{reason}"}}"#)?,
        }
        *index += 1;
    }
    if p.next.load(Acquire) > CAPACITY as u64 {
        return Err(io::Error::other("probe event capacity exceeded"));
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_entire_sign_extended_slot() {
        assert!(matches_global(u64::MAX, u32::MAX));
        assert!(!matches_global(u32::MAX as u64, u32::MAX));
        assert!(!matches_global(RET_POISON, RET_POISON as u32));
    }
}
