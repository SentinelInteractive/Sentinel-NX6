use crate::Status;
use crate::registry::{Entry, Event, EventPhase, EventSource, Notify, Owner, RegistrationHandle};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct DispatcherState {
    stats: Option<fn()>,
    next_handle: u64,
    next_sequence: u64,
    entries: Vec<Arc<Entry>>,
}

pub struct PresentDispatcher {
    state: Mutex<DispatcherState>,
    stats_initialized: AtomicBool,
}

impl Default for PresentDispatcher {
    fn default() -> Self {
        Self {
            state: Mutex::new(DispatcherState {
                stats: None,
                next_handle: 1,
                next_sequence: 1,
                entries: Vec::new(),
            }),
            stats_initialized: AtomicBool::new(false),
        }
    }
}

impl PresentDispatcher {
    pub fn initialize_stats(&self, stats: fn()) {
        if self.stats_initialized.load(Ordering::SeqCst) {
            return;
        }
        let mut st = self.state.lock().unwrap();
        if st.stats.is_none() {
            st.stats = Some(stats);
            self.stats_initialized.store(true, Ordering::SeqCst);
        }
    }

    fn stats_ready(&self) -> bool {
        self.stats_initialized.load(Ordering::SeqCst)
    }

    pub fn register(&self, owner: &Owner, notify: Notify) -> Result<RegistrationHandle, Status> {
        if crate::process_admission_closed() {
            return Err(Status::Quiescing);
        }
        if !self.stats_ready() {
            return Err(Status::NotReady);
        }
        if owner.is_closed() {
            return Err(Status::Quiescing);
        }
        let mut st = self.state.lock().unwrap();
        if !self.stats_initialized.load(Ordering::SeqCst) || st.stats.is_none() {
            return Err(Status::NotReady);
        }
        let handle = RegistrationHandle(st.next_handle);
        st.next_handle += 1;
        st.entries.push(Arc::new(Entry {
            handle,
            owner: owner.inner().clone(),
            notify,
            tombstone: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            calling_thread: Mutex::new(None),
        }));
        Ok(handle)
    }

    pub fn unregister(
        &self,
        owner: &Owner,
        handle: RegistrationHandle,
        timeout: Duration,
    ) -> Status {
        let entry = {
            let st = self.state.lock().unwrap();
            st.entries.iter().find(|e| e.handle == handle).cloned()
        };
        let Some(entry) = entry else {
            return Status::NoSuchHandle;
        };
        if entry.owner.id != owner.id() {
            return Status::AccessDenied;
        }
        let cur = thread::current().id();
        let calling = *entry.calling_thread.lock().unwrap();
        if calling == Some(cur) {
            entry.tombstone.store(true, Ordering::SeqCst);
            return Status::SelfUnregister;
        }

        entry.tombstone.store(true, Ordering::SeqCst);

        let deadline = Instant::now() + timeout;
        loop {
            let inflight = entry.in_flight.load(Ordering::SeqCst);
            if inflight == 0 {
                let mut st = self.state.lock().unwrap();
                // Recheck under lock to avoid racing with admission.
                if entry.in_flight.load(Ordering::SeqCst) == 0 {
                    if let Some(pos) = st
                        .entries
                        .iter()
                        .position(|e| e.handle == handle && Arc::ptr_eq(e, &entry))
                    {
                        st.entries.remove(pos);
                    }
                    return Status::Ok;
                }
            }
            if Instant::now() >= deadline {
                return Status::Timeout;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn dispatch(&self, frame: u64, host_present_returned: bool, source: EventSource) -> Status {
        crate::facade::advance_frame();
        let stats_fn = {
            let st = self.state.lock().unwrap();
            st.stats
        };
        let Some(stats) = stats_fn else {
            return Status::Ok;
        };
        let stats_result = catch_unwind(AssertUnwindSafe(stats));
        if stats_result.is_err() {
            return Status::CallbackFault;
        }
        if crate::process_admission_closed() {
            return Status::Quiescing;
        }

        struct Admitted {
            entry: Arc<Entry>,
            sequence: u64,
        }
        let admitted: Vec<Admitted> = {
            let mut st = self.state.lock().unwrap();
            let mut out = Vec::new();
            let entries: Vec<Arc<Entry>> = st.entries.iter().cloned().collect();
            for e in entries {
                if !e.is_active() {
                    continue;
                }
                // Bump entry in-flight first to avoid unregister/drain observing zero early.
                e.in_flight.fetch_add(1, Ordering::SeqCst);
                if !e.owner.enter() {
                    e.in_flight.fetch_sub(1, Ordering::SeqCst);
                    continue;
                }
                let seq = st.next_sequence;
                st.next_sequence += 1;
                out.push(Admitted {
                    entry: e,
                    sequence: seq,
                });
            }
            out
        };

        let mut result = Status::Ok;
        for a in admitted {
            // Recheck before each invocation: a previous callback may have tombstoned/closed.
            if !a.entry.is_active() {
                a.entry.in_flight.fetch_sub(1, Ordering::SeqCst);
                a.entry.owner.leave();
                continue;
            }

            let event = Event {
                handle: a.entry.handle,
                owner_id: a.entry.owner.id,
                sequence: a.sequence,
                phase: EventPhase::PostPresentNotification,
                source,
                occurrence_thread: thread::current().id(),
                dispatch_thread: thread::current().id(),
                frame,
                host_present_returned,
            };
            {
                let mut ct = a.entry.calling_thread.lock().unwrap();
                *ct = Some(thread::current().id());
            }
            let call_result = catch_unwind(AssertUnwindSafe(|| (a.entry.notify)(&event)));
            {
                let mut ct = a.entry.calling_thread.lock().unwrap();
                *ct = None;
            }

            match call_result {
                Ok(Status::Ok) => {}
                Ok(s) => {
                    if result == Status::Ok {
                        result = s;
                    }
                }
                Err(_payload) => {
                    a.entry.owner.close();
                    a.entry.tombstone.store(true, Ordering::SeqCst);
                    a.entry.in_flight.fetch_sub(1, Ordering::SeqCst);
                    a.entry.owner.leave();
                    result = Status::CallbackFault;
                    continue;
                }
            }

            a.entry.in_flight.fetch_sub(1, Ordering::SeqCst);
            a.entry.owner.leave();
        }

        result
    }

    pub fn drain_owner(&self, owner: &Owner, timeout: Duration) -> Status {
        owner.drain(timeout)
    }

    /// Tombstone and drain all entries belonging to `owner`. Used for partial-start cleanup.
    pub fn drain_owner_entries(&self, owner: &Owner, timeout: Duration) -> Status {
        let entries: Vec<Arc<Entry>> = {
            let st = self.state.lock().unwrap();
            st.entries
                .iter()
                .filter(|e| e.owner.id == owner.id())
                .cloned()
                .collect()
        };
        for e in &entries {
            e.tombstone.store(true, Ordering::SeqCst);
        }
        let deadline = Instant::now() + timeout;
        for e in &entries {
            loop {
                if e.in_flight.load(Ordering::SeqCst) == 0 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Status::Timeout;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
        let mut st = self.state.lock().unwrap();
        st.entries
            .retain(|e| !(e.owner.id == owner.id() && e.in_flight.load(Ordering::SeqCst) == 0));
        Status::Ok
    }
}
