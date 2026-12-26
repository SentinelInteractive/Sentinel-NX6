use std::cell::UnsafeCell;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

fn thread_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    thread_local! { static ID: u64 = NEXT.fetch_add(1, Ordering::Relaxed); }
    ID.with(|id| *id)
}

pub(crate) struct Recording<T> {
    value: UnsafeCell<T>,
    closed: Mutex<()>,
    borrowed: AtomicBool,
    owner: AtomicU64,
}

// SAFETY: every projection exclusively claims borrowed before accessing value.
unsafe impl<T: Send> Sync for Recording<T> {}

impl<T> Recording<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
            closed: Mutex::new(()),
            borrowed: AtomicBool::new(false),
            owner: AtomicU64::new(0),
        }
    }

    pub(crate) fn lock(&self) -> Guard<'_, T> {
        assert_ne!(
            self.owner.load(Ordering::Acquire),
            thread_id(),
            "closed-list callback reentered its active borrow"
        );
        let closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(mut guard) = self.try_record() {
                guard.closed = Some(closed);
                return guard;
            }
            std::thread::yield_now();
        }
    }

    #[cfg(test)]
    pub(crate) fn get_mut(&mut self) -> &mut T {
        self.value.get_mut()
    }

    /// The title permits one recorder and no submit/reset while recording.
    /// There is no asynchronous translator in this runtime: calls complete
    /// synchronously before the recording projection is returned.
    pub(crate) fn try_record(&self) -> Option<Guard<'_, T>> {
        self.borrowed
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| {
                self.owner.store(thread_id(), Ordering::Release);
                Guard {
                    owner: self,
                    closed: None,
                    _thread: std::marker::PhantomData,
                }
            })
    }
}

pub(crate) struct Guard<'a, T> {
    owner: &'a Recording<T>,
    closed: Option<MutexGuard<'a, ()>>,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl<T> std::ops::Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.owner.value.get() }
    }
}

impl<T> std::ops::DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.owner.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.owner.owner.store(0, Ordering::Release);
        self.owner.borrowed.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn exclusive_recording_and_closed_mutation_share_one_domain() {
        let mut recording = Recording::new(vec![1]);
        recording.get_mut().push(2);
        let recording = Arc::new(recording);
        std::thread::scope(|scope| {
            for n in 0..8 {
                let recording = &recording;
                scope.spawn(move || recording.lock().push(n));
            }
        });
        assert_eq!(recording.lock().len(), 10);
    }

    #[test]
    fn replacing_closed_data_keeps_borrowed_allocation_alive() {
        let old = Arc::new(vec![7]);
        let recording = Recording::new(old.clone());
        let pinned = recording.lock().clone();
        *recording.lock() = Arc::new(vec![9]);
        drop(old);
        assert_eq!(&**pinned, &[7]);
        assert_eq!(&**recording.lock(), &[9]);
    }

    #[test]
    fn callback_cannot_alias_active_recording_and_unwind_releases_it() {
        let recording = Recording::new(vec![1]);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut guard = recording.try_record().unwrap();
            guard.push(2);
            assert!(recording.try_record().is_none());
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recording.lock()))
                    .is_err()
            );
            panic!("callback unwound");
        }));
        assert!(result.is_err());
        assert_eq!(&*recording.lock(), &[1, 2]);
        assert!(recording.try_record().is_some());
    }

    #[test]
    fn closed_pin_excludes_detach_until_its_borrow_ends() {
        let recording = Recording::new(vec![7]);
        let pin = recording.lock();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let detached = std::mem::take(&mut *recording.lock());
                sender.send(detached).unwrap();
            });
            assert!(recording.try_record().is_none());
            assert!(receiver.try_recv().is_err());
            assert_eq!(&*pin, &[7]);
            drop(pin);
            assert_eq!(receiver.recv().unwrap(), [7]);
        });
        assert!(recording.lock().is_empty());
    }
}
