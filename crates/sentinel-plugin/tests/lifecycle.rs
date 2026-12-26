use sentinel_pe::ImageInfo;
use sentinel_plugin::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Probe {
    loads: AtomicUsize,
    stops: AtomicUsize,
    events: Mutex<Vec<Event>>,
}

fn load(c: &PluginContext) -> Status {
    c.data::<Probe>().loads.fetch_add(1, Ordering::SeqCst);
    Status::Ok
}
fn notify(c: &PluginContext, e: &Event) -> Status {
    c.data::<Probe>().events.lock().unwrap().push(e.clone());
    Status::Ok
}
fn stop(c: &PluginContext, _: StopReason) -> Status {
    c.data::<Probe>().stops.fetch_add(1, Ordering::SeqCst);
    Status::Ok
}
fn api() -> PluginApi {
    PluginApi {
        version: 1,
        prefix_size: size_of::<PluginApi>() as u32,
        name: "synthetic logger",
        required: POST_PRESENT,
        optional: VERIFIED_TICK,
        on_load: Some(load),
        on_tick: Some(notify),
        on_present: Some(notify),
        on_unload: Some(stop),
    }
}

fn dispatcher() -> Arc<PresentDispatcher> {
    let p = Arc::new(PresentDispatcher::default());
    p.initialize_stats(|| {});
    p
}

fn title() -> TitleDescriptor {
    TitleDescriptor::new(
        std::env::current_dir()
            .unwrap()
            .join("synthetic-owned-fixture.exe"),
        [0x51; 32],
        ImageInfo {
            machine: 0x8664,
            characteristics: 0x22,
            timestamp: 0,
            subsystem: 3,
            dll_characteristics: 0x160,
            image_base: 0x180000000,
            size_of_image: 0x3000,
            entry_rva: 0x1000,
            stack_reserve: 0x100000,
            stack_commit: 0x1000,
            sections: vec![],
            imports: vec![],
            delay_imports: vec![],
            exports: vec![],
            tls: None,
            has_relocations: true,
            has_exception_table: false,
            has_load_config: false,
            codeview: None,
        },
    )
}

#[test]
fn descriptor_rejects_wrong_version_short_prefix_and_wrong_build() {
    let good = title();
    assert_eq!(good.validate(&[[0x51; 32]]), Status::Ok);
    let mut bad = good.clone();
    bad.version = 2;
    assert_eq!(bad.validate(&[[0x51; 32]]), Status::AbiMismatch);
    bad = good.clone();
    bad.prefix_size = 0;
    assert_eq!(bad.validate(&[[0x51; 32]]), Status::AbiMismatch);
    assert_eq!(good.validate(&[[0x52; 32]]), Status::BuildMismatch);
    assert_eq!(good.validate(&[]), Status::BuildMismatch);
}

#[test]
fn descriptor_rejects_invalid_identity_and_retained_metadata() {
    let mut bad = title();
    bad.image_id = 0;
    assert_eq!(bad.validate(&[[0x51; 32]]), Status::InvalidArgument);
    bad = title();
    std::sync::Arc::make_mut(&mut bad.metadata).entry_rva = 0x3000;
    assert_eq!(bad.validate(&[[0x51; 32]]), Status::InvalidArgument);
}

#[test]
fn api_rejection_has_no_plugin_entry_and_optional_services_stay_off() {
    for variant in 0..5 {
        let mut a = api();
        let expected = match variant {
            0 => {
                a.version = 2;
                Status::AbiMismatch
            }
            1 => {
                a.prefix_size = 0;
                Status::AbiMismatch
            }
            2 => {
                a.required |= 1 << 63;
                Status::Unsupported
            }
            3 => {
                a.on_load = None;
                Status::InvalidArgument
            }
            _ => {
                a.on_unload = None;
                Status::InvalidArgument
            }
        };
        let probe = Arc::new(Probe::default());
        assert_eq!(
            PluginRuntime::start(a, title(), &[[0x51; 32]], dispatcher(), probe.clone()).err(),
            Some(expected)
        );
        assert_eq!(probe.loads.load(Ordering::SeqCst), 0);
        assert_eq!(probe.stops.load(Ordering::SeqCst), 0);
    }
    let mut a = api();
    a.optional = u64::MAX;
    a.prefix_size += 64;
    let r = PluginRuntime::start(
        a,
        title(),
        &[[0x51; 32]],
        dispatcher(),
        Arc::new(Probe::default()),
    )
    .unwrap();
    assert_eq!(r.context().granted, POST_PRESENT | VERIFIED_TICK);
    assert_eq!(r.context().production_tick(), Status::NotReady);
    assert_eq!(r.unload(StopReason::UnloadRequest, WAIT), Status::Ok);
}

#[test]
fn ordered_synthetic_events_preserve_identity_and_stop_once() {
    let probe = Arc::new(Probe::default());
    let p = dispatcher();
    let r = PluginRuntime::start(api(), title(), &[[0x51; 32]], p.clone(), probe.clone()).unwrap();
    assert_eq!(probe.loads.load(Ordering::SeqCst), 1);
    for frame in 1..=10 {
        assert_eq!(r.synthetic_tick(frame), Status::Ok);
        assert_eq!(p.dispatch(frame, false, EventSource::Synthetic), Status::Ok);
    }
    let events = probe.events.lock().unwrap();
    assert_eq!(events.len(), 20);
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.owner_id, r.context().owner.id());
        assert_eq!(e.source, EventSource::Synthetic);
        assert_eq!(e.frame, i as u64 / 2 + 1);
        assert_eq!(e.occurrence_thread, std::thread::current().id());
        assert_eq!(e.dispatch_thread, e.occurrence_thread);
        assert!(!e.host_present_returned);
        assert_eq!(
            e.phase,
            if i % 2 == 0 {
                EventPhase::SyntheticTick
            } else {
                EventPhase::PostPresentNotification
            }
        );
    }
    assert_ne!(events[0].handle, events[1].handle);
    assert!(events.iter().step_by(2).map(|e| e.sequence).is_sorted());
    drop(events);
    assert_eq!(r.unload(StopReason::UnloadRequest, WAIT), Status::Ok);
    assert_eq!(r.unload(StopReason::UnloadRequest, WAIT), Status::Ok);
    for frame in 11..=20 {
        let _ = r.synthetic_tick(frame);
        let _ = p.dispatch(frame, true, EventSource::Synthetic);
    }
    assert_eq!(probe.events.lock().unwrap().len(), 20);
    assert_eq!(probe.stops.load(Ordering::SeqCst), 1);
}

#[test]
fn early_present_request_is_not_retained_and_stats_are_first_once() {
    static STATS: AtomicUsize = AtomicUsize::new(0);
    fn stats() {
        STATS.fetch_add(1, Ordering::SeqCst);
    }
    for hub_first in [false, true] {
        STATS.store(0, Ordering::SeqCst);
        let p = PresentDispatcher::default();
        let owner = Owner::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        assert_eq!(
            p.register(
                &owner,
                Arc::new(move |_| {
                    seen.fetch_add(1, Ordering::SeqCst);
                    Status::Ok
                })
            ),
            Err(Status::NotReady)
        );
        if hub_first {
            p.initialize_stats(stats);
        }
        p.initialize_stats(stats);
        p.initialize_stats(stats);
        let seen = calls.clone();
        p.register(
            &owner,
            Arc::new(move |e| {
                let prior = seen.fetch_add(1, Ordering::SeqCst);
                assert_eq!(STATS.load(Ordering::SeqCst), prior + 1);
                assert_eq!(e.frame, prior as u64 + 1);
                assert!(e.host_present_returned);
                Status::Ok
            }),
        )
        .unwrap();
        for frame in 1..=10 {
            assert_eq!(p.dispatch(frame, true, EventSource::Synthetic), Status::Ok);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 10);
        assert_eq!(STATS.load(Ordering::SeqCst), 10);
    }
}

#[test]
fn unregister_tombstones_then_waits_for_a_latched_callback() {
    let p = dispatcher();
    let owner = Owner::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let seen = calls.clone();
    let h = p
        .register(
            &owner,
            Arc::new(move |_| {
                seen.fetch_add(1, Ordering::SeqCst);
                entered_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv_timeout(WAIT).unwrap();
                Status::Ok
            }),
        )
        .unwrap();
    let other = p.clone();
    let running = std::thread::spawn(move || other.dispatch(1, false, EventSource::Synthetic));
    entered_rx.recv_timeout(WAIT).unwrap();
    assert_eq!(p.unregister(&owner, h, Duration::ZERO), Status::Timeout);
    for frame in 2..=11 {
        p.dispatch(frame, false, EventSource::Synthetic);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    release_tx.send(()).unwrap();
    assert_eq!(running.join().unwrap(), Status::Ok);
    assert_eq!(p.unregister(&owner, h, WAIT), Status::Ok);
    assert_eq!(p.unregister(&owner, h, WAIT), Status::NoSuchHandle);
}

#[test]
fn foreign_owner_and_stale_generation_cannot_unregister() {
    let p = dispatcher();
    let owner = Owner::new();
    let foreign = Owner::new();
    let h = p.register(&owner, Arc::new(|_| Status::Ok)).unwrap();
    assert_ne!(owner.id(), foreign.id());
    assert_eq!(p.unregister(&foreign, h, WAIT), Status::AccessDenied);
    assert_eq!(p.unregister(&owner, h, WAIT), Status::Ok);
    let newer = p.register(&owner, Arc::new(|_| Status::Ok)).unwrap();
    assert_ne!(h, newer);
    assert_eq!(p.unregister(&owner, h, WAIT), Status::NoSuchHandle);
}

#[test]
fn callback_can_unregister_itself_and_register_without_a_lock_or_reentry() {
    let p = dispatcher();
    let owner = Owner::new();
    let other_p = p.clone();
    let other_owner = owner.clone();
    let result = Arc::new(Mutex::new(None));
    let seen = result.clone();
    let h = p
        .register(
            &owner,
            Arc::new(move |e| {
                *seen.lock().unwrap() = Some(other_p.unregister(&other_owner, e.handle, WAIT));
                other_p
                    .register(&other_owner, Arc::new(|_| Status::Ok))
                    .unwrap();
                other_p.dispatch(2, false, EventSource::Synthetic);
                Status::Ok
            }),
        )
        .unwrap();
    p.dispatch(1, false, EventSource::Synthetic);
    assert_eq!(*result.lock().unwrap(), Some(Status::SelfUnregister));
    assert_eq!(p.unregister(&owner, h, WAIT), Status::Ok);
}

#[test]
fn panic_closes_only_faulting_owner_and_allows_external_drain() {
    let p = dispatcher();
    let bad = Owner::new();
    let good = Owner::new();
    p.register(
        &bad,
        Arc::new(|_| panic!("controlled synthetic callback panic")),
    )
    .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    p.register(
        &good,
        Arc::new(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            Status::Ok
        }),
    )
    .unwrap();
    assert_eq!(
        p.dispatch(1, false, EventSource::Synthetic),
        Status::CallbackFault
    );
    assert!(bad.is_closed());
    assert!(!good.is_closed());
    assert_eq!(bad.drain(WAIT), Status::Ok);
    assert_eq!(p.dispatch(2, false, EventSource::Synthetic), Status::Ok);
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[test]
fn partial_start_is_cleaned_and_self_stop_is_deferred() {
    fn partial(c: &PluginContext) -> Status {
        c.data::<Probe>().loads.fetch_add(1, Ordering::SeqCst);
        c.present
            .register(
                &c.owner,
                Arc::new(|_| panic!("partial registration must stay inactive")),
            )
            .unwrap();
        Status::InvalidArgument
    }
    let probe = Arc::new(Probe::default());
    let mut a = api();
    a.on_load = Some(partial);
    let p = dispatcher();
    assert_eq!(
        PluginRuntime::start(a, title(), &[[0x51; 32]], p.clone(), probe.clone()).err(),
        Some(Status::InvalidArgument)
    );
    assert_eq!(probe.stops.load(Ordering::SeqCst), 1);
    assert_eq!(p.dispatch(1, false, EventSource::Synthetic), Status::Ok);
    fn self_stop(c: &PluginContext, _: &Event) -> Status {
        c.request_self_unload()
    }
    let mut a = api();
    a.on_tick = Some(self_stop);
    let r = PluginRuntime::start(a, title(), &[[0x51; 32]], p.clone(), probe.clone()).unwrap();
    assert_eq!(r.synthetic_tick(1), Status::Ok);
    assert!(r.context().owner.is_closed());
    assert_eq!(probe.stops.load(Ordering::SeqCst), 1);
    assert_eq!(r.unload(StopReason::UnloadRequest, WAIT), Status::Ok);
    assert_eq!(probe.stops.load(Ordering::SeqCst), 2);
}

#[test]
fn unload_does_not_run_before_the_admitted_present_returns() {
    struct Latch {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
        stops: AtomicUsize,
    }
    fn block(c: &PluginContext, _: &Event) -> Status {
        let l = c.data::<Latch>();
        l.entered.send(()).unwrap();
        l.release.lock().unwrap().recv_timeout(WAIT).unwrap();
        Status::Ok
    }
    fn unloaded(c: &PluginContext, _: StopReason) -> Status {
        c.data::<Latch>().stops.fetch_add(1, Ordering::SeqCst);
        Status::Ok
    }
    let (et, er) = mpsc::channel();
    let (rt, rr) = mpsc::channel();
    let l = Arc::new(Latch {
        entered: et,
        release: Mutex::new(rr),
        stops: AtomicUsize::new(0),
    });
    let mut a = api();
    a.on_load = Some(|_| Status::Ok);
    a.on_present = Some(block);
    a.on_tick = None;
    a.on_unload = Some(unloaded);
    let p = dispatcher();
    let r = PluginRuntime::start(a, title(), &[[0x51; 32]], p.clone(), l.clone()).unwrap();
    let other = p.clone();
    let active = std::thread::spawn(move || other.dispatch(1, true, EventSource::Synthetic));
    er.recv_timeout(WAIT).unwrap();
    assert_eq!(
        r.unload(StopReason::UnloadRequest, Duration::ZERO),
        Status::Timeout
    );
    assert_eq!(l.stops.load(Ordering::SeqCst), 0);
    p.dispatch(2, true, EventSource::Synthetic);
    rt.send(()).unwrap();
    active.join().unwrap();
    assert_eq!(r.unload(StopReason::UnloadRequest, WAIT), Status::Ok);
    assert_eq!(l.stops.load(Ordering::SeqCst), 1);
    for frame in 3..=12 {
        p.dispatch(frame, true, EventSource::Synthetic);
    }
}

#[test]
fn shared_sequence_cleans_spawn_and_join_failures_and_skips_early_paths() {
    for scenario in 0..5 {
        let order = Mutex::new(vec!["imports bound"]);
        let result = run_after_binding(
            scenario != 0,
            || {
                order.lock().unwrap().push("setup");
                if scenario == 1 {
                    Err("setup failed")
                } else {
                    order.lock().unwrap().push("LateDlls registered");
                    Ok(())
                }
            },
            |_| {
                order.lock().unwrap().push("plugin load");
                Ok(())
            },
            |_| {
                order.lock().unwrap().push("spawn");
                if scenario == 2 {
                    return Err("spawn failed");
                }
                order.lock().unwrap().push("join");
                if scenario == 3 {
                    Err("join failed")
                } else {
                    Ok(7)
                }
            },
            |_| {
                order.lock().unwrap().push("plugin unload");
                Ok(())
            },
        );
        let expected = match scenario {
            0 => vec!["imports bound"],
            1 => vec!["imports bound", "setup"],
            2 => vec![
                "imports bound",
                "setup",
                "LateDlls registered",
                "plugin load",
                "spawn",
                "plugin unload",
            ],
            _ => vec![
                "imports bound",
                "setup",
                "LateDlls registered",
                "plugin load",
                "spawn",
                "join",
                "plugin unload",
            ],
        };
        assert_eq!(*order.lock().unwrap(), expected);
        match scenario {
            0 => assert_eq!(result.unwrap(), None),
            4 => assert_eq!(result.unwrap(), Some(7)),
            _ => assert!(result.is_err()),
        }
    }
}

#[test]
fn partial_start_cleanup_drains_before_unload_and_times_out() {
    // Deterministic mechanism test: callback is in flight, drain times out, no unload while in flight.
    let p = dispatcher();
    let owner = Owner::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let done = Arc::new(AtomicUsize::new(0));
    let done_cb = done.clone();
    p.register(
        &owner,
        Arc::new(move |_e| {
            entered_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(800));
            done_cb.store(1, Ordering::SeqCst);
            Status::Ok
        }),
    )
    .unwrap();
    let p2 = p.clone();
    std::thread::spawn(move || {
        let _ = p2.dispatch(1, false, EventSource::Synthetic);
    });
    entered_rx.recv_timeout(WAIT).unwrap();

    owner.close();
    let drain = p.drain_owner_entries(&owner, Duration::from_millis(50));
    assert_eq!(drain, Status::Timeout, "must timeout while callback is in flight");
    assert_eq!(done.load(Ordering::SeqCst), 0, "callback still in flight");

    while done.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(10));
    }
    let drain2 = p.drain_owner_entries(&owner, WAIT);
    assert_eq!(drain2, Status::Ok);
}
#[test]
fn dispatch_rechecks_tombstone_before_each_invocation() {
    let p = dispatcher();
    let owner = Owner::new();
    let second_calls = Arc::new(AtomicUsize::new(0));
    let second_calls_cb = second_calls.clone();
    let second_handle: Arc<Mutex<Option<RegistrationHandle>>> = Arc::new(Mutex::new(None));
    let second_handle_for_first = second_handle.clone();
    let p_for_first = p.clone();
    let owner_for_first = owner.clone();

    let _h1 = p
        .register(
            &owner,
            Arc::new(move |_e| {
                if let Some(h2) = *second_handle_for_first.lock().unwrap() {
                    let _ = p_for_first.unregister(&owner_for_first, h2, Duration::from_secs(0));
                }
                Status::Ok
            }),
        )
        .unwrap();

    let h2 = p
        .register(
            &owner,
            Arc::new(move |_e| {
                second_calls_cb.fetch_add(1, Ordering::SeqCst);
                Status::Ok
            }),
        )
        .unwrap();
    *second_handle.lock().unwrap() = Some(h2);

    assert_eq!(p.dispatch(1, false, EventSource::Synthetic), Status::Ok);
    assert_eq!(
        second_calls.load(Ordering::SeqCst),
        0,
        "tombstoned callback must not run in same dispatch"
    );
}

#[test]
fn service_grants_require_callback_availability() {
    // required present but callback missing
    let mut a = api();
    a.required = POST_PRESENT;
    a.on_present = None;
    let r = PluginRuntime::start(
        a,
        title(),
        &[[0x51; 32]],
        dispatcher(),
        Arc::new(Probe::default()),
    );
    assert_eq!(r.err(), Some(Status::InvalidArgument));

    // required tick but callback missing
    let mut a = api();
    a.required = VERIFIED_TICK;
    a.optional = 0;
    a.on_tick = None;
    let r = PluginRuntime::start(
        a,
        title(),
        &[[0x51; 32]],
        dispatcher(),
        Arc::new(Probe::default()),
    );
    assert_eq!(r.err(), Some(Status::InvalidArgument));

    // optional tick without callback is not granted
    let mut a = api();
    a.required = POST_PRESENT;
    a.optional = VERIFIED_TICK;
    a.on_tick = None;
    let rt = PluginRuntime::start(
        a,
        title(),
        &[[0x51; 32]],
        dispatcher(),
        Arc::new(Probe::default()),
    )
    .unwrap();
    assert_eq!(rt.context().granted & VERIFIED_TICK, 0);
    assert_eq!(rt.context().granted & POST_PRESENT, POST_PRESENT);
    assert_eq!(rt.synthetic_tick(1), Status::NotReady);
    assert_eq!(rt.context().production_tick(), Status::NotReady);
    assert_eq!(rt.unload(StopReason::UnloadRequest, WAIT), Status::Ok);
}




