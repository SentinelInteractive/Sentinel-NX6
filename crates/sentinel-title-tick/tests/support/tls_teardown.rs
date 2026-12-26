use super::{INPUTS, WAIT, config, field, kind, rows, tid, tls};
use sentinel_title_tick::SyntheticClock;
use sentinel_title_tick::t2::{
    T2CallOutcome, T2FakeProbePlan, T2FakeWrapper, T2Observation, T2StopReason, T2UninstallOutcome,
    replace_t2_fake_tls,
};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

struct CallOnDrop {
    wrapper: T2FakeWrapper,
    originals: Arc<AtomicUsize>,
    completed: mpsc::Sender<T2CallOutcome>,
}

impl Drop for CallOnDrop {
    fn drop(&mut self) {
        let outcome = self
            .wrapper
            .call(tid(71), INPUTS, T2FakeProbePlan::default(), |received| {
                self.originals.fetch_add(1, Ordering::SeqCst);
                if received == INPUTS { u64::MAX } else { 0 }
            });
        let _sent = self.completed.send(outcome);
    }
}

thread_local! {
    static CALL_ON_DROP: RefCell<Option<CallOnDrop>> = const { RefCell::new(None) };
}

pub(super) fn assert_tls_teardown_call_runs_original_once() {
    let wrapper = T2FakeWrapper::with_clock(config(), SyntheticClock::default()).unwrap();
    wrapper.install().unwrap();
    let originals = Arc::new(AtomicUsize::new(0));
    let (completed_tx, completed_rx) = mpsc::channel();
    let thread_wrapper = wrapper.clone();
    let thread_originals = Arc::clone(&originals);
    let worker = std::thread::spawn(move || {
        // Register the wrapper caller first so the fixture TLS is destroyed
        // before CallOnDrop invokes it on this fresh thread.
        CALL_ON_DROP.with(|slot| {
            *slot.borrow_mut() = Some(CallOnDrop {
                wrapper: thread_wrapper,
                originals: thread_originals,
                completed: completed_tx,
            });
        });
        let _previous = replace_t2_fake_tls(tls());
    });

    // Never join a deadlocked worker: the external observer must fail within
    // WAIT even when teardown is stuck reacquiring the wrapper's state mutex.
    let outcome = completed_rx.recv_timeout(WAIT).unwrap_or_else(|error| {
        panic!(
            "TLS teardown call did not complete: {error}; original count={}",
            originals.load(Ordering::SeqCst)
        )
    });
    worker.join().unwrap();
    assert_eq!(originals.load(Ordering::SeqCst), 1);
    assert_eq!(outcome.return_value, u64::MAX);
    assert!(outcome.source_entered);
    assert_eq!(outcome.activation_id, None);
    assert_eq!(outcome.nesting, 1);
    assert_eq!(
        outcome.observation,
        T2Observation::Stopped(T2StopReason::SamplingFault)
    );
    let snapshot = wrapper.snapshot();
    assert_eq!(snapshot.source_active, 0);
    assert_eq!(snapshot.observation_active, 0);
    assert_eq!(snapshot.entry_count, 0);
    assert_eq!(snapshot.return_count, 0);
    assert_eq!(snapshot.stop_reason, Some(T2StopReason::SamplingFault));
    assert!(!snapshot.permanently_retained);
    assert_eq!(
        wrapper.uninstall(Duration::ZERO),
        T2UninstallOutcome::Removed
    );
    assert_eq!(rows(&wrapper).len(), 4);
    assert_eq!(
        field(&kind(&wrapper, "admission_close"), "reason"),
        "sampling_fault"
    );
    let footer = kind(&wrapper, "footer");
    assert_eq!(field(&footer, "stop_reason"), "sampling_fault");
    assert_eq!(field(&footer, "failure_reason"), "sampling_fault");
    assert_eq!(field(&footer, "trace_complete"), "false");
}
