use crate::Status;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegistrationHandle(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventSource {
    Production,
    Synthetic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventPhase {
    PostPresentNotification,
    SyntheticTick,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub handle: RegistrationHandle,
    pub owner_id: u64,
    pub sequence: u64,
    pub phase: EventPhase,
    pub source: EventSource,
    pub occurrence_thread: ThreadId,
    pub dispatch_thread: ThreadId,
    pub frame: u64,
    pub host_present_returned: bool,
}

pub type Notify = Arc<dyn Fn(&Event) -> Status + Send + Sync>;

pub(crate) struct OwnerInner {
    pub(crate) id: u64,
    closed: AtomicBool,
    in_flight: Mutex<usize>,
    in_flight_cv: Condvar,
}

impl OwnerInner {
    pub(crate) fn enter(&self) -> bool {
        let mut guard = self.in_flight.lock().unwrap();
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        *guard += 1;
        true
    }

    pub(crate) fn leave(&self) {
        let mut guard = self.in_flight.lock().unwrap();
        *guard = guard.saturating_sub(1);
        if *guard == 0 {
            self.in_flight_cv.notify_all();
        }
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // Wake drain waiters so they can observe closed + zero.
        self.in_flight_cv.notify_all();
    }

    fn drain(&self, timeout: Duration) -> Status {
        let deadline = Instant::now() + timeout;
        let mut guard = self.in_flight.lock().unwrap();
        loop {
            if *guard == 0 {
                return Status::Ok;
            }
            let now = Instant::now();
            if now >= deadline {
                return Status::Timeout;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (g, res) = self.in_flight_cv.wait_timeout(guard, remaining).unwrap();
            guard = g;
            if *guard == 0 {
                return Status::Ok;
            }
            if res.timed_out() {
                return Status::Timeout;
            }
        }
    }
}

static NEXT_OWNER_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct Owner {
    inner: Arc<OwnerInner>,
}

impl Default for Owner {
    fn default() -> Self {
        Self::new()
    }
}

impl Owner {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(OwnerInner {
                id: NEXT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
                closed: AtomicBool::new(false),
                in_flight: Mutex::new(0),
                in_flight_cv: Condvar::new(),
            }),
        }
    }

    pub fn id(&self) -> u64 {
        self.inner.id
    }

    pub fn close(&self) {
        self.inner.close();
    }

    pub fn drain(&self, timeout: Duration) -> Status {
        self.inner.drain(timeout)
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Enter an in-flight callback guard. Returns false if owner is already closed.
    pub fn enter(&self) -> bool {
        self.inner.enter()
    }

    /// Leave an in-flight callback guard previously acquired by `enter()`.
    pub fn leave(&self) {
        self.inner.leave();
    }

    pub(crate) fn inner(&self) -> &Arc<OwnerInner> {
        &self.inner
    }
}

pub(crate) struct Entry {
    pub handle: RegistrationHandle,
    pub owner: Arc<OwnerInner>,
    pub notify: Notify,
    pub tombstone: AtomicBool,
    pub in_flight: AtomicUsize,
    pub calling_thread: Mutex<Option<ThreadId>>,
}

impl Entry {
    pub(crate) fn is_active(&self) -> bool {
        !self.tombstone.load(Ordering::SeqCst) && !self.owner.closed.load(Ordering::SeqCst)
    }
}
