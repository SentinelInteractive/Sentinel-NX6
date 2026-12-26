//! In-tree Rust plugin plumbing. These records are not an external binary ABI.

mod descriptor;
pub mod facade;
mod present;
mod registry;
mod runtime;
mod startup;

pub use descriptor::*;
pub use present::*;
pub use registry::*;
pub use runtime::*;
pub use startup::*;

pub mod frame_profile {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::time::Instant;

    static ADVANCE_US: AtomicU64 = AtomicU64::new(0);
    static CALLS: AtomicU64 = AtomicU64::new(0);

    pub fn start() -> Option<Instant> {
        static ON: OnceLock<bool> = OnceLock::new();
        ON.get_or_init(|| std::env::var_os("SENTINEL_FRAME_CSV").is_some())
            .then(Instant::now)
    }

    pub fn advanced(start: Instant) {
        ADVANCE_US.fetch_add(start.elapsed().as_micros() as u64, Relaxed);
        CALLS.fetch_add(1, Relaxed);
    }

    pub fn take() -> (u64, u64) {
        (ADVANCE_US.swap(0, Relaxed), CALLS.swap(0, Relaxed))
    }
}

use std::sync::atomic::{AtomicBool, Ordering};

static PROCESS_ADMISSION_CLOSED: AtomicBool = AtomicBool::new(false);

/// Process-wide admission gate for CRT detach preamble.
/// Nonblocking; closes admission only. Does not invoke plugin code or drain.
pub fn close_process_admission() {
    PROCESS_ADMISSION_CLOSED.store(true, Ordering::SeqCst);
}

pub fn process_admission_closed() -> bool {
    PROCESS_ADMISSION_CLOSED.load(Ordering::SeqCst)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    InvalidArgument,
    AbiMismatch,
    Unsupported,
    NotReady,
    AccessDenied,
    BuildMismatch,
    Quiescing,
    NoSuchHandle,
    InFlight,
    Timeout,
    SelfUnregister,
    CallbackFault,
}
