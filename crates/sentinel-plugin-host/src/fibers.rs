//! Cooperative Rust continuations owned by a single plugin generation.
use sentinel_plugin::Status;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

pub enum Step {
    Yield,
    Sleep(Duration),
    Done,
}
struct Task {
    id: u64,
    wake: Option<Instant>,
    resume: Box<dyn FnMut() -> Step + Send>,
}
#[derive(Default)]
struct State {
    tasks: VecDeque<Task>,
    next: u64,
    active: Option<u64>,
    lane: Option<ThreadId>,
    frame: Option<u64>,
    running: bool,
    closed: bool,
}
#[derive(Default)]
pub struct Scheduler(Mutex<State>);
impl Scheduler {
    /// Returns a scheduler-local handle. Admission is capped at 256 live tasks.
    pub fn spawn(&self, resume: impl FnMut() -> Step + Send + 'static) -> Option<u64> {
        let mut s = self.0.lock().unwrap();
        if s.closed || s.tasks.len() + usize::from(s.active.is_some()) >= 256 {
            return None;
        }
        let id = s.next.checked_add(1)?;
        s.next = id;
        s.tasks.push_back(Task {
            id,
            wake: None,
            resume: Box::new(resume),
        });
        Some(id)
    }
    pub fn cancel(&self, id: u64) -> bool {
        let mut s = self.0.lock().unwrap();
        if s.active == Some(id) {
            s.active = None;
            return true;
        }
        let Some(index) = s.tasks.iter().position(|t| t.id == id) else {
            return false;
        };
        let removed = s.tasks.remove(index);
        drop(s);
        removed.is_some()
    }
    pub(crate) fn close(&self) {
        let mut s = self.0.lock().unwrap();
        s.closed = true;
        s.active = None;
        let pending = std::mem::take(&mut s.tasks);
        drop(s);
        drop(pending);
    }
    pub(crate) fn dispatch(&self, frame: u64, now: Instant) -> Result<usize, Status> {
        let mut s = self.0.lock().unwrap();
        if s.closed {
            return Err(Status::Quiescing);
        }
        if s.tasks.is_empty() && !s.running {
            return Ok(0);
        }
        if s.running || *s.lane.get_or_insert(thread::current().id()) != thread::current().id() {
            return Err(Status::AccessDenied);
        }
        if s.frame.is_some_and(|last| frame <= last) {
            return Ok(0);
        }
        s.frame = Some(frame);
        s.running = true;
        // Seal the grant list before callbacks can spawn or cancel peers.
        let grants: Vec<_> = s
            .tasks
            .iter()
            .filter(|t| t.wake.is_none_or(|at| at <= now))
            .take(16)
            .map(|t| t.id)
            .collect();
        drop(s);
        let mut count = 0;
        let mut fault = false;
        for id in grants {
            let mut s = self.0.lock().unwrap();
            let Some(index) = s.tasks.iter().position(|t| t.id == id) else {
                continue;
            };
            let mut task = s.tasks.remove(index).unwrap();
            s.active = Some(id);
            drop(s);
            count += 1;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut task.resume));
            let mut s = self.0.lock().unwrap();
            if s.active.take() != Some(id) {
                continue;
            }
            task.wake = match result {
                Ok(Step::Done) => continue,
                Ok(Step::Yield) => None,
                Ok(Step::Sleep(delay)) => match now.checked_add(delay) {
                    Some(at) => Some(at),
                    None => {
                        fault = true;
                        continue;
                    }
                },
                Err(_) => {
                    fault = true;
                    continue;
                }
            };
            s.tasks.push_back(task);
        }
        self.0.lock().unwrap().running = false;
        if fault {
            Err(Status::CallbackFault)
        } else {
            Ok(count)
        }
    }
}
