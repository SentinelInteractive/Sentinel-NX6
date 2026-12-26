use sentinel_plugin::{
    API_VERSION, EventPhase, EventSource, POST_PRESENT, PluginApi, Status, StopReason,
    TitleDescriptor,
};
use sentinel_plugin_fixture::{
    FixtureError, FixtureOutput, FixturePlan, ImportCase, Trace, TraceEvent,
};
use std::path::PathBuf;

#[test]
fn g0_rejects_truncated_typed_prefixes_before_mapping_or_plugin_entry() {
    for prefix in [0, 7, 8, size_of::<PluginApi>() as u32 - 1] {
        let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
        plan.api.prefix_size = prefix;
        let trace = Trace::default();
        assert!(matches!(
            plan.install(trace.clone()),
            Err(FixtureError::Abi)
        ));
        assert!(trace.events().is_empty());
    }
    for prefix in [0, 7, 8, size_of::<TitleDescriptor>() as u32 - 1] {
        let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
        plan.title.prefix_size = prefix;
        let trace = Trace::default();
        assert!(matches!(
            plan.install(trace.clone()),
            Err(FixtureError::Abi)
        ));
        assert!(trace.events().is_empty());
    }
}

#[test]
fn g0_rejects_identity_capability_and_callback_failures_before_mapping() {
    for case in 0..8 {
        let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
        match case {
            0 => plan.title.version = API_VERSION + 1,
            1 => plan.title.image_id = 0,
            2 => plan.title.core_id = 0,
            3 => plan.title.original_hash = [0; 32],
            4 => plan.api.version = API_VERSION + 1,
            5 => plan.api.required |= 1 << 63,
            6 => plan.api.on_load = None,
            _ => plan.api.on_present = None,
        }
        let trace = Trace::default();
        assert!(plan.install(trace.clone()).is_err(), "case {case}");
        assert!(trace.events().is_empty(), "case {case}");
    }
}

#[test]
fn g0_rejects_changed_metadata_and_output_paths() {
    let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
    std::sync::Arc::make_mut(&mut plan.title.metadata).entry_rva = 0;
    assert!(matches!(plan.validate(), Err(FixtureError::Descriptor(_))));

    let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
    plan.allowed_hashes.clear();
    assert!(matches!(
        plan.validate(),
        Err(FixtureError::Descriptor(Status::BuildMismatch))
    ));

    for path in [
        "fixture.log",
        "../fixture.log",
        "C:\\runtime\\fixture.log",
        "",
    ] {
        let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
        plan.output = FixtureOutput::Filesystem(PathBuf::from(path));
        let trace = Trace::default();
        assert!(matches!(
            plan.install(trace.clone()),
            Err(FixtureError::OutputPolicy)
        ));
        assert!(trace.events().is_empty());
    }
}

#[test]
fn g0_grants_only_declared_available_fixture_services() {
    let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
    plan.api.optional = u64::MAX;
    plan.api.on_tick = None;
    plan.api.prefix_size += 64;
    plan.title.prefix_size += 64;
    assert_eq!(plan.validate().unwrap(), POST_PRESENT);
}

#[test]
fn g0_rejects_arbitrary_callbacks_and_substituted_valid_metadata() {
    fn foreign_load(_: &sentinel_plugin::PluginContext) -> Status {
        panic!("untrusted callback must not be entered");
    }
    let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
    plan.api.on_load = Some(foreign_load);
    let trace = Trace::default();
    assert!(matches!(
        plan.install(trace.clone()),
        Err(FixtureError::Capability(Status::InvalidArgument))
    ));
    assert!(trace.events().is_empty());

    let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
    std::sync::Arc::make_mut(&mut plan.title.metadata).entry_rva += 1;
    let trace = Trace::default();
    assert!(matches!(
        plan.install(trace.clone()),
        Err(FixtureError::Descriptor(Status::InvalidArgument))
    ));
    assert!(trace.events().is_empty());
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn g2_maps_binds_executes_attaches_and_detaches_one_synthetic_image() {
    let trace = Trace::default();
    let mut fixture = FixturePlan::synthetic(ImportCase::Supported)
        .unwrap()
        .install(trace.clone())
        .unwrap();
    let owner = fixture.owner_id();
    assert_ne!(owner, 0);
    assert_eq!(fixture.entry_result(), Some(0x4732_5359_4e54_4831));
    assert_eq!(fixture.production_tick(), Status::NotReady);
    assert_eq!(fixture.synthetic_tick(11), Status::Ok);
    assert_eq!(fixture.dispatch(11), Status::Ok);
    assert_eq!(fixture.synthetic_tick(12), Status::Ok);
    assert_eq!(fixture.dispatch(12), Status::Ok);
    let before_stop = trace.events();
    assert_eq!(before_stop.len(), 12);
    assert!(matches!(before_stop[0], TraceEvent::Validated));
    assert!(matches!(before_stop[1], TraceEvent::Mapped));
    assert!(matches!(before_stop[2], TraceEvent::Bound { imports: 1 }));
    assert!(matches!(before_stop[3], TraceEvent::StatisticsReady));
    assert!(matches!(
        before_stop[4],
        TraceEvent::EntryReturned {
            value: 0x4732_5359_4e54_4831
        }
    ));
    assert!(matches!(before_stop[5], TraceEvent::Attached { owner_id } if owner_id == owner));
    for (offset, frame) in [(6, 11), (9, 12)] {
        assert!(matches!(
            &before_stop[offset],
            TraceEvent::Notification(event)
                if event.phase == EventPhase::SyntheticTick && event.frame == frame
        ));
        assert!(matches!(before_stop[offset + 1], TraceEvent::Statistics));
        assert!(matches!(
            &before_stop[offset + 2],
            TraceEvent::Notification(event)
                if event.phase == EventPhase::PostPresentNotification && event.frame == frame
        ));
    }
    let events = before_stop
        .iter()
        .filter_map(|record| match record {
            TraceEvent::Notification(event) => Some(event),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].frame, 11);
    assert_eq!(events[1].frame, 11);
    assert_eq!(events[2].frame, 12);
    assert_eq!(events[3].frame, 12);
    assert_ne!(events[0].handle, events[1].handle);
    assert_eq!(events[0].handle, events[2].handle);
    assert_eq!(events[1].handle, events[3].handle);
    assert!(events[0].sequence < events[2].sequence);
    assert!(events[1].sequence < events[3].sequence);
    assert_eq!(events[0].phase, EventPhase::SyntheticTick);
    assert_eq!(events[1].phase, EventPhase::PostPresentNotification);
    for event in events {
        assert_eq!(event.owner_id, owner);
        assert_eq!(event.source, EventSource::Synthetic);
        assert!(!event.host_present_returned);
        assert_eq!(event.occurrence_thread, std::thread::current().id());
        assert_eq!(event.dispatch_thread, event.occurrence_thread);
    }
    assert_eq!(
        before_stop
            .iter()
            .filter(|event| matches!(event, TraceEvent::Statistics))
            .count(),
        2
    );

    assert_eq!(fixture.detach(), Status::Ok);
    assert_eq!(fixture.detach(), Status::Ok);
    assert_eq!(fixture.dispatch(13), Status::Quiescing);
    assert_eq!(fixture.synthetic_tick(13), Status::Quiescing);
    let stopped = trace.events();
    assert_eq!(stopped.len(), before_stop.len() + 2);
    assert!(matches!(
        stopped[before_stop.len()],
        TraceEvent::Detached {
            owner_id,
            reason: StopReason::UnloadRequest,
        } if owner_id == owner
    ));
    assert!(matches!(stopped.last(), Some(TraceEvent::Unmapped)));
    assert_eq!(
        stopped
            .iter()
            .filter(|event| matches!(event, TraceEvent::Detached { .. }))
            .count(),
        1
    );
    assert_eq!(
        stopped
            .iter()
            .filter(|event| matches!(event, TraceEvent::Unmapped))
            .count(),
        1
    );
    assert_eq!(
        stopped
            .iter()
            .filter(|event| matches!(event, TraceEvent::Notification(_)))
            .count(),
        4
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn g2_wrong_bound_answer_fails_attachment_and_unmaps_after_start_failed_cleanup() {
    let trace = Trace::default();
    let result = FixturePlan::synthetic(ImportCase::WrongAnswer)
        .unwrap()
        .install(trace.clone());
    assert!(matches!(
        result,
        Err(FixtureError::Attachment(Status::CallbackFault))
    ));
    let events = trace.events();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TraceEvent::EntryReturned { value: 0 }))
    );
    assert!(matches!(
        events[events.len() - 2],
        TraceEvent::Detached {
            reason: StopReason::StartFailed,
            ..
        }
    ));
    assert!(matches!(events.last(), Some(TraceEvent::Unmapped)));
    assert!(!events.iter().any(|event| matches!(
        event,
        TraceEvent::Attached { .. } | TraceEvent::Notification(_)
    )));
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn g2_rejects_unresolved_fixture_import_before_entry_or_attachment() {
    let trace = Trace::default();
    let result = FixturePlan::synthetic(ImportCase::Unresolved)
        .unwrap()
        .install(trace.clone());
    assert!(matches!(result, Err(FixtureError::Bind(_))));
    assert!(
        trace
            .events()
            .iter()
            .any(|event| matches!(event, TraceEvent::Mapped))
    );
    assert!(!trace.events().iter().any(|event| matches!(
        event,
        TraceEvent::EntryReturned { .. } | TraceEvent::Attached { .. }
    )));
    assert!(matches!(trace.events().last(), Some(TraceEvent::Unmapped)));
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn dropping_an_attachment_stops_callbacks_before_unmapping() {
    let trace = Trace::default();
    {
        let fixture = FixturePlan::synthetic(ImportCase::Supported)
            .unwrap()
            .install(trace.clone())
            .unwrap();
        assert_eq!(fixture.dispatch(1), Status::Ok);
    }
    let events = trace.events();
    assert!(matches!(
        events[events.len() - 2],
        TraceEvent::Detached { .. }
    ));
    assert!(matches!(events.last(), Some(TraceEvent::Unmapped)));
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn g2_callbacks_without_requested_services_receive_no_events() {
    let mut plan = FixturePlan::synthetic(ImportCase::Supported).unwrap();
    plan.api.required = 0;
    plan.api.optional = 0;
    let trace = Trace::default();
    let mut fixture = plan.install(trace.clone()).unwrap();
    assert_eq!(fixture.entry_result(), Some(0x4732_5359_4e54_4831));
    assert_eq!(fixture.dispatch(1), Status::Ok);
    assert_eq!(fixture.synthetic_tick(1), Status::NotReady);
    assert!(
        !trace
            .events()
            .iter()
            .any(|event| matches!(event, TraceEvent::Notification(_)))
    );
    assert_eq!(fixture.detach(), Status::Ok);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn g2_external_dispatcher_remains_silent_after_detach_and_reinstall_has_a_new_owner() {
    let trace = Trace::default();
    let mut first = FixturePlan::synthetic(ImportCase::Supported)
        .unwrap()
        .install(trace.clone())
        .unwrap();
    let first_owner = first.owner_id();
    let dispatcher = first.dispatcher().clone();
    assert_eq!(first.dispatch(1), Status::Ok);
    assert_eq!(first.detach(), Status::Ok);
    assert_eq!(
        dispatcher.dispatch(2, false, EventSource::Synthetic),
        Status::Ok
    );
    assert_eq!(
        trace
            .events()
            .iter()
            .filter(|event| matches!(event, TraceEvent::Notification(_)))
            .count(),
        1
    );

    let mut second = FixturePlan::synthetic(ImportCase::Supported)
        .unwrap()
        .install(trace.clone())
        .unwrap();
    assert_ne!(second.owner_id(), first_owner);
    assert_eq!(second.dispatch(3), Status::Ok);
    assert_eq!(second.detach(), Status::Ok);
    assert_eq!(
        trace
            .events()
            .iter()
            .filter(|event| matches!(event, TraceEvent::Unmapped))
            .count(),
        2
    );
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn g2_rejects_production_labels_from_an_escaped_dispatcher() {
    let trace = Trace::default();
    let mut fixture = FixturePlan::synthetic(ImportCase::Supported)
        .unwrap()
        .install(trace.clone())
        .unwrap();
    assert_eq!(
        fixture
            .dispatcher()
            .dispatch(17, true, EventSource::Production),
        Status::InvalidArgument
    );
    assert!(
        !trace
            .events()
            .iter()
            .any(|event| matches!(event, TraceEvent::Notification(_)))
    );

    assert_eq!(fixture.dispatch(18), Status::Ok);
    let events = trace.events();
    let notifications = events
        .iter()
        .filter_map(|record| match record {
            TraceEvent::Notification(event) => Some(event),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0].source, EventSource::Synthetic);
    assert_eq!(notifications[0].frame, 18);
    assert!(!notifications[0].host_present_returned);
    assert_eq!(fixture.detach(), Status::Ok);
}
