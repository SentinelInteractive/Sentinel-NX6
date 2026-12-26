use sentinel_plugin::{
    Event, EventPhase, EventSource, Notify, Owner, PresentDispatcher, RegistrationHandle, Status,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(3);

fn recording_notify(records: Arc<Mutex<Vec<Event>>>) -> Notify {
    Arc::new(move |event| {
        records.lock().unwrap().push(event.clone());
        Status::Ok
    })
}

fn ready_dispatcher() -> PresentDispatcher {
    let dispatcher = PresentDispatcher::default();
    dispatcher.initialize_stats(|| {});
    dispatcher
}

#[test]
fn p_disp_rejects_early_and_foreign_registration_then_preserves_owner_identity() {
    let dispatcher = PresentDispatcher::default();
    let owner = Owner::new();
    let foreign = Owner::new();
    let records = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(
        dispatcher.register(&owner, Arc::new(|_| panic!("early callback retained"))),
        Err(Status::NotReady)
    );
    dispatcher.initialize_stats(|| {});
    let seen = records.clone();
    let first = dispatcher
        .register(
            &owner,
            Arc::new(move |event| {
                seen.lock().unwrap().push(event.clone());
                Status::Ok
            }),
        )
        .unwrap();
    assert_eq!(
        dispatcher.unregister(&foreign, first, Duration::ZERO),
        Status::AccessDenied
    );
    assert_eq!(
        dispatcher.dispatch(7, false, EventSource::Synthetic),
        Status::Ok
    );
    let events = records.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].owner_id, owner.id());
    assert_eq!(events[0].handle, first);
    assert_eq!(events[0].source, EventSource::Synthetic);
    assert_eq!(events[0].phase, EventPhase::PostPresentNotification);
    assert_eq!(events[0].occurrence_thread, std::thread::current().id());
    assert_eq!(events[0].dispatch_thread, events[0].occurrence_thread);
    drop(events);
    assert_eq!(
        dispatcher.unregister(&owner, first, Duration::ZERO),
        Status::Ok
    );
    let second = dispatcher
        .register(&owner, recording_notify(records.clone()))
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(
        dispatcher.unregister(&owner, first, Duration::ZERO),
        Status::NoSuchHandle
    );
    owner.close();
    assert_eq!(
        dispatcher.register(&owner, Arc::new(|_| Status::Ok)),
        Err(Status::Quiescing)
    );
    assert_eq!(
        dispatcher.dispatch(8, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(records.lock().unwrap().len(), 1);
    assert_eq!(
        dispatcher.unregister(&owner, second, Duration::ZERO),
        Status::Ok
    );
    assert_eq!(owner.drain(Duration::ZERO), Status::Ok);
}

#[test]
fn p_disp_wrong_dispatcher_is_invisible_despite_ok_dispatch() {
    // A different dispatcher returns Ok without delivering this registration.
    let attached = Arc::new(ready_dispatcher());
    let unrelated = Arc::new(ready_dispatcher());
    let owner = Owner::new();
    let records = Arc::new(Mutex::new(Vec::new()));
    let handle = attached
        .register(&owner, recording_notify(records.clone()))
        .unwrap();

    assert_eq!(
        unrelated.dispatch(1, true, EventSource::Synthetic),
        Status::Ok
    );
    assert!(records.lock().unwrap().is_empty());

    let same_instance = attached.clone();
    assert_eq!(
        same_instance.dispatch(1, true, EventSource::Synthetic),
        Status::Ok
    );
    let events = records.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].handle, handle);
    assert_eq!(events[0].owner_id, owner.id());
    assert_eq!(events[0].frame, 1);
    assert!(events[0].host_present_returned);
    drop(events);

    assert_eq!(attached.unregister(&owner, handle, WAIT), Status::Ok);
}

#[test]
fn p_disp_stats_init_is_first_wins() {
    // Statics are function-scoped: no other test can observe or reset them.
    static FIRST_CALLS: AtomicUsize = AtomicUsize::new(0);
    static SECOND_CALLS: AtomicUsize = AtomicUsize::new(0);
    fn first_stats() {
        FIRST_CALLS.fetch_add(1, Ordering::SeqCst);
    }
    fn second_stats() {
        SECOND_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    let dispatcher = PresentDispatcher::default();
    let owner = Owner::new();
    let records = Arc::new(Mutex::new(Vec::new()));

    dispatcher.initialize_stats(first_stats);
    dispatcher.initialize_stats(second_stats);
    dispatcher.initialize_stats(second_stats);

    let seen = records.clone();
    let handle = dispatcher
        .register(
            &owner,
            Arc::new(move |event| {
                seen.lock()
                    .unwrap()
                    .push((event.frame, FIRST_CALLS.load(Ordering::SeqCst)));
                Status::Ok
            }),
        )
        .unwrap();
    for frame in 1..=3 {
        assert_eq!(
            dispatcher.dispatch(frame, true, EventSource::Synthetic),
            Status::Ok
        );
    }
    assert_eq!(FIRST_CALLS.load(Ordering::SeqCst), 3);
    assert_eq!(SECOND_CALLS.load(Ordering::SeqCst), 0);
    assert_eq!(*records.lock().unwrap(), vec![(1, 1), (2, 2), (3, 3)]);
    assert_eq!(dispatcher.unregister(&owner, handle, WAIT), Status::Ok);
}

#[test]
fn p_disp_stats_panic_faults_dispatch_without_invoking_entries_then_recovers() {
    // Statics are function-scoped: no other test can observe or reset them.
    static STATS_CALLS: AtomicUsize = AtomicUsize::new(0);
    fn flaky_stats() {
        if STATS_CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("controlled synthetic stats panic");
        }
    }

    let dispatcher = PresentDispatcher::default();
    dispatcher.initialize_stats(flaky_stats);
    let owner = Owner::new();
    let records = Arc::new(Mutex::new(Vec::new()));
    let handle = dispatcher
        .register(&owner, recording_notify(records.clone()))
        .unwrap();

    assert_eq!(
        dispatcher.dispatch(1, true, EventSource::Synthetic),
        Status::CallbackFault
    );
    assert!(records.lock().unwrap().is_empty());

    assert_eq!(
        dispatcher.dispatch(2, true, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(
        dispatcher.dispatch(3, true, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(STATS_CALLS.load(Ordering::SeqCst), 3);
    let frames: Vec<u64> = records
        .lock()
        .unwrap()
        .iter()
        .map(|event| event.frame)
        .collect();
    assert_eq!(frames, vec![2, 3]);
    assert_eq!(dispatcher.unregister(&owner, handle, WAIT), Status::Ok);
}

#[test]
fn p_disp_owner_clone_is_same_owner_new_owner_is_foreign() {
    let dispatcher = ready_dispatcher();
    let owner = Owner::new();
    let owner_clone = owner.clone();
    let foreign = Owner::new();
    let records = Arc::new(Mutex::new(Vec::new()));

    assert_eq!(owner.id(), owner_clone.id());
    assert_ne!(owner.id(), foreign.id());

    let first = dispatcher
        .register(&owner, recording_notify(records.clone()))
        .unwrap();
    assert_eq!(
        dispatcher.unregister(&foreign, first, WAIT),
        Status::AccessDenied
    );
    // AccessDenied must be inert: the entry still fires.
    assert_eq!(
        dispatcher.dispatch(1, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(records.lock().unwrap().len(), 1);

    // The clone shares the inner owner, so it may unregister.
    assert_eq!(dispatcher.unregister(&owner_clone, first, WAIT), Status::Ok);
    assert_eq!(
        dispatcher.dispatch(2, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(records.lock().unwrap().len(), 1);

    let second = dispatcher
        .register(&owner_clone, recording_notify(records.clone()))
        .unwrap();

    // Closing through one handle closes the shared inner owner for clones,
    // but not for an unrelated owner.
    owner.close();
    assert!(owner_clone.is_closed());
    assert!(!foreign.is_closed());
    assert_eq!(
        dispatcher.register(&owner_clone, recording_notify(records.clone())),
        Err(Status::Quiescing)
    );
    assert_eq!(
        dispatcher.dispatch(3, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(records.lock().unwrap().len(), 1);
    assert_eq!(
        dispatcher.unregister(&owner_clone, second, WAIT),
        Status::Ok
    );
    assert_eq!(owner.drain(WAIT), Status::Ok);
    assert_eq!(foreign.drain(WAIT), Status::Ok);
}

#[test]
fn p_disp_dispatch_preserves_registration_order_and_monotonic_sequences() {
    let dispatcher = ready_dispatcher();
    // Register owner B's entry before owner A's: dispatch order must follow
    // registration order, not owner-id order.
    let owner_a = Owner::new();
    let owner_b = Owner::new();
    let order = Arc::new(Mutex::new(Vec::new()));
    let sequences = Arc::new(Mutex::new(Vec::new()));

    let mut handles = Vec::new();
    for (label, owner) in [("b", &owner_b), ("a", &owner_a)] {
        let order_seen = order.clone();
        let seq_seen = sequences.clone();
        let label: &'static str = label;
        handles.push(
            dispatcher
                .register(
                    owner,
                    Arc::new(move |event| {
                        order_seen.lock().unwrap().push(label);
                        seq_seen.lock().unwrap().push((
                            label,
                            event.sequence,
                            event.handle,
                            event.owner_id,
                            event.frame,
                            event.host_present_returned,
                        ));
                        Status::Ok
                    }),
                )
                .unwrap(),
        );
    }
    assert_ne!(handles[0], handles[1]);

    for frame in 1..=3 {
        assert_eq!(
            dispatcher.dispatch(frame, frame % 2 == 1, EventSource::Synthetic),
            Status::Ok
        );
    }

    assert_eq!(*order.lock().unwrap(), vec!["b", "a", "b", "a", "b", "a"]);
    let seen = sequences.lock().unwrap();
    let seq_values: Vec<u64> = seen.iter().map(|entry| entry.1).collect();
    assert!(seq_values.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(seq_values[0], 1);
    for (index, entry) in seen.iter().enumerate() {
        let expected_owner = if index % 2 == 0 { &owner_b } else { &owner_a };
        let expected_handle = if index % 2 == 0 {
            handles[0]
        } else {
            handles[1]
        };
        assert_eq!(entry.2, expected_handle);
        assert_eq!(entry.3, expected_owner.id());
        assert_eq!(entry.4, (index / 2 + 1) as u64);
        assert_eq!(entry.5, entry.4 % 2 == 1);
    }
    drop(seen);

    assert_eq!(
        dispatcher.unregister(&owner_b, handles[0], WAIT),
        Status::Ok
    );
    assert_eq!(
        dispatcher.unregister(&owner_a, handles[1], WAIT),
        Status::Ok
    );
}

#[test]
fn p_disp_registration_during_dispatch_is_delayed_to_next_dispatch() {
    let dispatcher = Arc::new(ready_dispatcher());
    let owner = Owner::new();
    let records_a = Arc::new(Mutex::new(Vec::new()));
    let records_b = Arc::new(Mutex::new(Vec::new()));
    let registered_once = Arc::new(AtomicBool::new(false));
    let handle_b_slot: Arc<Mutex<Option<RegistrationHandle>>> = Arc::new(Mutex::new(None));

    let records_a_cb = records_a.clone();
    let records_b_cb = records_b.clone();
    let dispatcher_cb = dispatcher.clone();
    let owner_cb = owner.clone();
    let handle_b_slot_cb = handle_b_slot.clone();
    let handle_a = dispatcher
        .register(
            &owner,
            Arc::new(move |event| {
                records_a_cb.lock().unwrap().push(event.clone());
                if !registered_once.swap(true, Ordering::SeqCst) {
                    let new_records = records_b_cb.clone();
                    let notify_b: Notify = Arc::new(move |event_b| {
                        new_records.lock().unwrap().push(event_b.clone());
                        Status::Ok
                    });
                    let handle_b = dispatcher_cb.register(&owner_cb, notify_b).unwrap();
                    *handle_b_slot_cb.lock().unwrap() = Some(handle_b);
                }
                Status::Ok
            }),
        )
        .unwrap();

    assert_eq!(
        dispatcher.dispatch(1, true, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(records_a.lock().unwrap().len(), 1);
    assert!(
        records_b.lock().unwrap().is_empty(),
        "callback registered mid-dispatch must not fire in the same dispatch"
    );
    let handle_b = handle_b_slot
        .lock()
        .unwrap()
        .expect("b registered during dispatch");

    assert_eq!(
        dispatcher.dispatch(2, true, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(records_a.lock().unwrap().len(), 2);
    let events_b = records_b.lock().unwrap();
    assert_eq!(events_b.len(), 1);
    assert_eq!(events_b[0].frame, 2);
    assert_eq!(events_b[0].handle, handle_b);
    assert_eq!(events_b[0].owner_id, owner.id());
    drop(events_b);

    assert_eq!(dispatcher.unregister(&owner, handle_a, WAIT), Status::Ok);
    assert_eq!(dispatcher.unregister(&owner, handle_b, WAIT), Status::Ok);
}

#[test]
fn p_disp_self_unregister_tombstones_without_deadlock_or_reentry() {
    let dispatcher = Arc::new(ready_dispatcher());
    let owner = Owner::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let result: Arc<Mutex<Option<Status>>> = Arc::new(Mutex::new(None));
    let handle_slot: Arc<Mutex<Option<RegistrationHandle>>> = Arc::new(Mutex::new(None));

    let calls_cb = calls.clone();
    let result_cb = result.clone();
    let handle_slot_cb = handle_slot.clone();
    let dispatcher_cb = dispatcher.clone();
    let owner_cb = owner.clone();
    let handle = dispatcher
        .register(
            &owner,
            Arc::new(move |_event| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                if let Some(handle) = *handle_slot_cb.lock().unwrap() {
                    let status = dispatcher_cb.unregister(&owner_cb, handle, WAIT);
                    *result_cb.lock().unwrap() = Some(status);
                }
                Status::Ok
            }),
        )
        .unwrap();
    *handle_slot.lock().unwrap() = Some(handle);

    assert_eq!(
        dispatcher.dispatch(1, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(*result.lock().unwrap(), Some(Status::SelfUnregister));

    // Tombstone is already effective; no re-entry on the next dispatch.
    assert_eq!(
        dispatcher.dispatch(2, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // External unregister completes removal; a second one is NoSuchHandle.
    assert_eq!(dispatcher.unregister(&owner, handle, WAIT), Status::Ok);
    assert_eq!(
        dispatcher.unregister(&owner, handle, WAIT),
        Status::NoSuchHandle
    );
    assert_eq!(
        dispatcher.dispatch(3, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn p_disp_callback_panic_closes_only_faulting_owner() {
    let dispatcher = ready_dispatcher();
    let bad_owner = Owner::new();
    let good_owner = Owner::new();
    let bad_attempts = Arc::new(AtomicUsize::new(0));
    let good_records = Arc::new(Mutex::new(Vec::new()));

    let bad_attempts_cb = bad_attempts.clone();
    let bad_handle = dispatcher
        .register(
            &bad_owner,
            Arc::new(move |_event| {
                bad_attempts_cb.fetch_add(1, Ordering::SeqCst);
                panic!("controlled synthetic callback panic");
            }),
        )
        .unwrap();
    let good_handle = dispatcher
        .register(&good_owner, recording_notify(good_records.clone()))
        .unwrap();

    assert_eq!(
        dispatcher.dispatch(1, false, EventSource::Synthetic),
        Status::CallbackFault
    );
    assert_eq!(bad_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(
        good_records.lock().unwrap().len(),
        1,
        "later owners in the same dispatch must still fire"
    );
    assert!(bad_owner.is_closed());
    assert!(!good_owner.is_closed());
    assert_eq!(bad_owner.drain(WAIT), Status::Ok);

    assert_eq!(
        dispatcher.dispatch(2, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(bad_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(good_records.lock().unwrap().len(), 2);

    assert_eq!(
        dispatcher.unregister(&bad_owner, bad_handle, WAIT),
        Status::Ok
    );
    assert_eq!(
        dispatcher.unregister(&good_owner, good_handle, WAIT),
        Status::Ok
    );
}

#[test]
fn p_disp_non_ok_status_is_first_wins_but_all_callbacks_still_fire() {
    for (statuses, expected) in [
        (
            [Status::InvalidArgument, Status::AccessDenied, Status::Ok],
            Status::InvalidArgument,
        ),
        (
            [Status::Ok, Status::AccessDenied, Status::InvalidArgument],
            Status::AccessDenied,
        ),
        (
            [Status::AccessDenied, Status::InvalidArgument, Status::Ok],
            Status::AccessDenied,
        ),
        ([Status::Ok; 3], Status::Ok),
    ] {
        let dispatcher = ready_dispatcher();
        let labels = Arc::new(Mutex::new(Vec::new()));
        let mut owners = Vec::new();
        let mut handles = Vec::new();
        for (label, status) in ["first", "second", "third"].into_iter().zip(statuses) {
            let owner = Owner::new();
            let labels_cb = labels.clone();
            handles.push(
                dispatcher
                    .register(
                        &owner,
                        Arc::new(move |_event| {
                            labels_cb.lock().unwrap().push(label);
                            status
                        }),
                    )
                    .unwrap(),
            );
            owners.push(owner);
        }

        for frame in 1..=2 {
            assert_eq!(
                dispatcher.dispatch(frame, false, EventSource::Synthetic),
                expected,
                "first non-Ok status wins for {statuses:?}"
            );
        }
        assert_eq!(
            *labels.lock().unwrap(),
            vec!["first", "second", "third", "first", "second", "third"]
        );
        assert!(owners.iter().all(|owner| !owner.is_closed()));

        for (owner, handle) in owners.iter().zip(handles.iter()) {
            assert_eq!(dispatcher.unregister(owner, *handle, WAIT), Status::Ok);
        }
    }
}

#[test]
fn p_disp_unregister_and_owner_drain_timeout_until_the_admitted_callback_returns() {
    let dispatcher = Arc::new(ready_dispatcher());
    let owner = Owner::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let calls_cb = calls.clone();
    let handle = dispatcher
        .register(
            &owner,
            Arc::new(move |_| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                entered_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv_timeout(WAIT).unwrap();
                Status::Ok
            }),
        )
        .unwrap();
    let dispatching = dispatcher.clone();
    let worker = std::thread::spawn(move || dispatching.dispatch(1, false, EventSource::Synthetic));
    entered_rx.recv_timeout(WAIT).unwrap();
    assert_eq!(
        dispatcher.unregister(&owner, handle, Duration::ZERO),
        Status::Timeout
    );
    assert_eq!(owner.drain(Duration::ZERO), Status::Timeout);
    owner.close();
    assert_eq!(
        dispatcher.register(&owner, Arc::new(|_| Status::Ok)),
        Err(Status::Quiescing)
    );
    release_tx.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), Status::Ok);
    assert_eq!(dispatcher.unregister(&owner, handle, WAIT), Status::Ok);
    assert_eq!(owner.drain(Duration::ZERO), Status::Ok);
    assert_eq!(
        dispatcher.dispatch(2, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
