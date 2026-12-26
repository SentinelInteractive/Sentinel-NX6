//! The real CLR and V6 transport run in a child. Only the title and input are simulated.
use super::*;
use crate::managed::clr_fixture;
use sentinel_plugin::facade;
use sentinel_plugin_dotnet_host::{STATUS_OK, STATUS_STALE_TOKEN, STATUS_UNLOADED, STEP_STATUS_COMPLETED, TickV1};

#[test]
fn trainer_rejects_stale_player_then_spawns_and_deletes_once() {
    const TEST: &str = "spawn::tests::trainer_clr::trainer_rejects_stale_player_then_spawns_and_deletes_once";
    const PASS: &str = "PASS trainer_clr expired=1 failed=1 submitted=1 readback=1 deleted=1 live=false";
    let Some(directory) = clr_fixture::isolated(TEST, "trainer-clr-test.exe", PASS, |cmd| {
        for name in ["SENTINEL_TRAINER_DEMO_AUTORUN", "SENTINEL_TRAINER_DEMO_TRIGGER_VK",
            "SENTINEL_TRAINER_DEMO_VEHICLE_MODEL", "SENTINEL_TRAINER_SIGNAL_ID",
            "SENTINEL_TRAINER_VEHICLE_MODEL", "SENTINEL_TRAINER_VEHICLE_ONLY",
            "SENTINEL_WORLD_ENTITY_NATIVES", "SENTINEL_PLAYER_OBSERVATIONS"] {
            cmd.env_remove(name);
        }
        cmd.env("SENTINEL_TRAINER_PED_ONLY", "1")
            .env("SENTINEL_TRAINER_PED_MODEL", "0xFEDCBA9876543210");
    }) else { return };

    let title = FixtureBackend::default();
    let service = Arc::new(SpawnService::new(title.clone()));
    let clr = clr_fixture::Host::start(directory, Some(service.clone()));
    let request = clr.request("Sentinel.Managed.TrainerDemo.dll", "Sentinel.Managed.TrainerDemo.TrainerDemoPlugin");
    let token = clr.backend.load(&request).unwrap();
    let tick = |frame, down, expected| {
        facade::observe_key(0x7a, down);
        facade::advance_frame();
        let (code, step) = clr.backend.advance(token, TickV1::new(frame, 0.016, 0));
        assert_eq!((code, step.status, step.tick_count), (STATUS_OK, expected, frame));
    };
    facade::observe_window(1, true);
    tick(1, false, STATUS_OK);
    let player = SpawnReadback { position: [15., 24., 30.], heading_degrees: 0., ..PLAYER };
    let expired = Instant::now() - Duration::from_secs(2);
    service.publish_player_observation(1, 1, expired, Ok(player));
    tick(2, true, STATUS_OK);
    assert!(clr.logged("player_unavailable kind=Ped status=NotReady"));
    assert!(service.mailbox_snapshot().unwrap().is_empty());
    tick(3, false, STATUS_OK);
    service.publish_player_observation(2, 3, Instant::now(), Err(Status::NotFound));
    tick(4, true, STATUS_OK);
    assert!(clr.logged("player_unavailable kind=Ped status=NotFound"));
    assert!(service.mailbox_snapshot().unwrap().is_empty());
    assert!(title.0.lock().unwrap().submissions.is_empty());

    tick(5, false, STATUS_OK);
    service.publish_player_observation(3, 5, Instant::now(), Ok(player));
    tick(6, true, STATUS_OK);
    let pending = service.mailbox_snapshot().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0.status, Status::NotReady as i32);
    let native = pending[0].1.unwrap();
    let ped = BackendReceipt { kind: 1, ..ready() };
    {
        let mut mailbox = title.0.lock().unwrap();
        assert_eq!(mailbox.submissions.len(), 1);
        let sent = mailbox.submissions[0];
        assert_eq!((sent.kind, sent.model, sent.offset), (1, MODEL, [-2., 0., 0.]));
        mailbox.receipt = Some(ped);
    }
    service.pump_mailbox();
    tick(7, false, STATUS_OK);
    assert!(clr.logged("readback kind=Ped status=Ok handle=(0x80378E08930AD740,0x000200016B1E96DE)"));

    // Losing the player must not prevent cleanup of a previously issued ped.
    service.publish_player_observation(4, 7, Instant::now(), Err(Status::NotFound));
    tick(8, true, STATUS_OK);
    assert!(clr.logged("delete_pending kind=Ped status=NotReady"));
    service.pump_mailbox();
    tick(9, true, STATUS_OK);
    assert!(!clr.logged("delete kind=Ped status=Ok"));
    title.0.lock().unwrap().receipt = Some(BackendReceipt {
        delete: Some(progress(Status::Ok, true, false)), ..ped
    });
    service.pump_mailbox();
    tick(10, false, STEP_STATUS_COMPLETED);
    assert!(clr.logged("delete kind=Ped status=Ok confirmed=True"));
    let done = service.mailbox_snapshot().unwrap();
    assert_eq!(done[0].0.ticket, pending[0].0.ticket);
    assert_ne!(done[0].0.flags & SPAWN_ENTITY_GONE, 0);
    assert_eq!(clr.backend.unload(token, 5000), STATUS_UNLOADED);
    assert!(clr.logged("unload pending_requests=False ped_outstanding=False vehicle_outstanding=False"));
    assert_eq!(clr.backend.advance(token, TickV1::new(11, 0.016, 0)).0, STATUS_STALE_TOKEN);
    service.pump_mailbox();
    assert!(service.mailbox_snapshot().unwrap().is_empty());
    let mailbox = title.0.lock().unwrap();
    assert_eq!(mailbox.submissions.len(), 1);
    assert_eq!(mailbox.deletes.len(), 1);
    assert_eq!(mailbox.deletes[0].0, native);
    println!("{PASS}");
}
