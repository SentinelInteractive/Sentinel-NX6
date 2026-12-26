use super::*;
use crate::managed::ManagedHostState;
use sentinel_plugin_abi::{
    AbiError, FACADE_HOST_EXTENSION_VERSION_V1, HostApiV4, HostApiV5, HostApiV6, WORLD_VERSION_V1,
    host_api_v4_prefix, host_api_v5_prefix, read_host_api_v3, read_host_api_v5, read_host_api_v6,
};
use sentinel_plugin_dotnet_host::mock::MockHost;
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

#[path = "ownership_tests.rs"]
mod ownership;
#[cfg(windows)]
#[path = "trainer_clr.rs"]
mod trainer_clr;

const MODEL: u64 = 0xFEDC_BA98_7654_3210;
const READBACK: SpawnReadback = SpawnReadback {
    handle: [0x8037_8E08_930A_D740, 0x0002_0001_6B1E_96DE],
    position: [13.0, 24.0, 30.0],
    health: 250,
    model: MODEL,
    heading_degrees: 54.0,
};

// Ticket fixtures observe a player distinct from the entity returned by ready().
const PLAYER: SpawnReadback = SpawnReadback { handle: [8, 9], ..READBACK };

fn observe_player(service: &SpawnService, owner: WorldOwnerV1, player: SpawnReadback) {
    service.publish_player_observation(1, 1, Instant::now(), Ok(player));
    let observed = service.poll(owner, SPAWN_POLL_PLAYER, 0).unwrap();
    assert_eq!(observed.handle, player.handle);
}

#[test]
fn fresh_player_observation_copies_one_attempt_and_rejects_late_publication() {
    let fixture = Fixture::new();
    let now = Instant::now();
    assert_eq!(fixture.service.player_observation(now), Err(Status::NotReady));
    fixture.service.publish_player_observation(2, 77, now, Ok(READBACK));
    let sample = fixture.service.player_observation(now + Duration::from_millis(23)).unwrap();
    assert_eq!(&sample[..5], &[1, 2, 77, 23, MODEL]);
    assert_eq!(sample[5], READBACK.position[0].to_bits() as u64);
    assert_eq!(sample[8], READBACK.heading_degrees.to_bits() as u64);
    assert_eq!(sample[9], 250);
    fixture.service.publish_player_observation(1, 1, now, Err(Status::Fault));
    assert_eq!(fixture.service.player_observation(now).unwrap()[1], 2);
    fixture.service.publish_player_observation(2, 2, now, Err(Status::NotFound));
    assert_eq!(fixture.service.player_observation(now).unwrap()[2], 77);
    fixture.service.publish_player_observation(3, 78, now, Err(Status::NotFound));
    assert_eq!(fixture.service.player_observation(now), Err(Status::NotFound));
    fixture.service.publish_player_observation(4, 79, now, Err(Status::NotReady));
    assert_eq!(fixture.service.player_observation(now), Err(Status::NotReady));
    fixture.service.publish_player_observation(5, 80, now, Ok(READBACK));
    assert!(fixture.service.player_observation(now + Duration::from_millis(1000)).is_ok());
    assert_eq!(fixture.service.player_observation(now + Duration::from_millis(1001)), Err(Status::NotReady));
    assert_eq!(fixture.service.player_observation(now - Duration::from_millis(1)), Err(Status::BadState));
    fixture.backend.0.lock().unwrap().retired = true;
    assert_eq!(fixture.service.player_observation(now), Err(Status::StaleRequest));
    fixture.service.close_all();
    fixture.service.publish_player_observation(6, 81, now, Ok(READBACK));
    assert_eq!(fixture.service.player_observation(now), Err(Status::StaleRequest));
}

#[test]
fn fresh_player_observation_rejects_malformed_and_failed_attempts_after_success() {
    let fixture = Fixture::new();
    let now = Instant::now();
    fixture.service.publish_player_observation(1, 11, now, Ok(READBACK));
    for (index, sample) in [Ok(SpawnReadback { model: 0, ..READBACK }),
        Ok(SpawnReadback { position: [f32::NAN, 0.0, 0.0], ..READBACK }),
        Ok(SpawnReadback { health: -1, ..READBACK }), Err(Status::Ok), Err(Status::Fault)]
        .into_iter().enumerate()
    {
        fixture.service.publish_player_observation(index as u64 + 2, 12, now, sample);
        assert_eq!(fixture.service.player_observation(now),
            Err(if sample == Err(Status::Fault) { Status::Fault } else { Status::BadState }));
    }
}

#[test]
fn fresh_player_facade_matches_three_exports_and_refuses_closed_owner() {
    if std::env::var("SENTINEL_NIGHT_PLAYER_CHILD").as_deref() != Ok("1") {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "spawn::tests::fresh_player_facade_matches_three_exports_and_refuses_closed_owner", "--nocapture"])
            .env("SENTINEL_FACADE_SERVICES", "1").env("SENTINEL_NIGHT_PLAYER_CHILD", "1")
            .output().unwrap();
        assert!(output.status.success(), "{} {}", String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("PASS offline_player_exports matched=3 no_live_claim=true"));
        println!("PASS offline_player_exports matched=3 no_live_claim=true");
        return;
    }
    let fixture = Fixture::new();
    let owner = next_id().unwrap();
    sentinel_plugin::facade::open_owner(owner).unwrap();
    let call = |words: &mut [u64; 16], payload_len| unsafe {
        crate::managed::managed_facade_call(fixture.ctx(), 40,
            words.as_mut_ptr(), 16, std::ptr::null(), payload_len)
    };
    let mut words = [0; 16];
    words[15] = owner;
    assert_eq!(call(&mut words, 0), Status::NotReady as i32);
    for sequence in 1..=3 {
        let now = Instant::now();
        let readback = SpawnReadback { position: [sequence as f32, 24.0, 30.0], ..READBACK };
        fixture.service.publish_player_observation(sequence, 90 + sequence, now, Ok(readback));
        words = [0; 16]; words[15] = owner;
        assert_eq!(call(&mut words, 0), 0);
        assert_eq!(&words[..3], &[1, sequence, 90 + sequence]);
        assert_eq!(words[4], MODEL);
        assert_eq!(words[5], u64::from(readback.position[0].to_bits()));
        assert_eq!(words[9], 250);
        assert_eq!(&words[10..15], &[0; 5]);
        assert_eq!(words[15], owner);
    }
    words = [0; 16]; words[15] = owner;
    let input = words;
    assert_eq!(call(&mut words, 1), Status::InvalidArgument as i32);
    assert_eq!(words, input);
    fixture.service.publish_player_observation(4, 94, Instant::now(), Err(Status::NotFound));
    assert_eq!(call(&mut words, 0), Status::NotFound as i32);
    assert_eq!(words, input);
    sentinel_plugin::facade::close_owner(owner);
    assert!(!sentinel_plugin::facade::owner_is_open(owner));
    assert_eq!(call(&mut words, 0), Status::StaleRequest as i32);
    assert_eq!(words, input);
    println!("PASS offline_player_exports matched=3 no_live_claim=true");
}

#[test]
fn trainer_poll_refuses_expired_native_pose_without_writing_output() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let old = Instant::now() - Duration::from_secs(2);
    f.service.publish_player_observation(1, 70, old, Ok(READBACK));
    assert_eq!(f.service.player_observation(Instant::now()), Err(Status::NotReady));
    f.assert_player_refused(&owner, Status::NotReady);
}

#[test]
fn trainer_poll_propagates_failed_sample_and_recovers_with_a_new_reference() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    f.service.publish_player_observation(1, 70, Instant::now(), Ok(READBACK));
    let first = f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    f.service.publish_player_observation(2, 71, Instant::now(), Err(Status::NotFound));
    f.assert_player_refused(&owner, Status::NotFound);
    f.service.publish_player_observation(3, 72, Instant::now(), Ok(READBACK));
    let recovered = f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    assert_eq!(recovered.handle, first.handle);
    assert_ne!(recovered.entity.issuance, first.entity.issuance);
    assert_eq!(f.service.request_delete(owner, first.entity, 500), Err(Status::StaleRequest));
}

#[test]
fn trainer_poll_uses_one_sequenced_publication_for_pose_and_identity() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let newer = SpawnReadback {
        handle: [READBACK.handle[0], READBACK.handle[1] + 1],
        position: [70., 71., 72.],
        ..READBACK
    };
    f.service.publish_player_observation(3, 72, Instant::now(), Ok(newer));
    let active = f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    assert_eq!((active.handle, active.position), (newer.handle, newer.position));
    for sequence in [0, 2, 3] {
        f.service.publish_player_observation(sequence, 73, Instant::now(), Ok(READBACK));
        assert_eq!(f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0), active);
    }
    let broken = SpawnReadback { position: [f32::NAN, 1., 2.], ..newer };
    f.service.publish_player_observation(4, 74, Instant::now(), Ok(broken));
    f.assert_player_refused(&owner, Status::BadState);
}

#[test]
fn trainer_submit_checks_the_polling_owner_after_a_character_change() {
    let f = Fixture::new();
    let a = f.open_unobserved();
    let b = f.open_unobserved();
    let next = SpawnReadback { handle: [READBACK.handle[0], 9], ..READBACK };
    let submit = f.api.spawn_submit.unwrap();
    let ped = SpawnRequestV1 { kind: 1, ..request() };
    let canary = SpawnResultV1 { ticket: 0xCAFE, ..SpawnResultV1::default() };
    let mut out = canary;
    f.service.publish_player_observation(1, 70, Instant::now(), Ok(READBACK));
    let first = f.poll_operation(&a, SPAWN_POLL_PLAYER, 0);
    f.service.publish_player_observation(2, 71, Instant::now(), Ok(next));
    let second = f.poll_operation(&b, SPAWN_POLL_PLAYER, 0);
    assert_ne!(first.entity.issuance, second.entity.issuance);
    assert_eq!(unsafe { submit(f.ctx(), &a, &ped, &mut out) }, Status::StaleRequest as i32);
    assert_eq!(out, canary);
    assert!(f.service.mailbox_snapshot().unwrap().is_empty());
    assert!(f.backend.0.lock().unwrap().submissions.is_empty());
    assert_eq!(unsafe { submit(f.ctx(), &b, &ped, &mut out) }, 0);
    assert_ne!(out.ticket, 0);
    assert_eq!(f.backend.0.lock().unwrap().submissions.len(), 1);
}

#[test]
fn trainer_submit_refuses_failure_or_retirement_after_poll_without_losing_tickets() {
    for retired in [false, true] {
        let f = Fixture::new();
        let owner = f.open_unobserved();
        f.service.publish_player_observation(1, 70, Instant::now(), Ok(READBACK));
        f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
        let ticket = f.service.submit(owner, request()).unwrap();
        let expected = if retired {
            f.backend.0.lock().unwrap().retired = true;
            Status::Fault
        } else {
            f.service.publish_player_observation(2, 71, Instant::now(), Err(Status::NotFound));
            Status::NotFound
        };
        let mut out = SpawnResultV1::default();
        assert_eq!(unsafe { f.api.spawn_submit.unwrap()(f.ctx(), &owner, &request(), &mut out) }, expected as i32);
        assert_eq!(out, SpawnResultV1::default());
        assert_eq!(f.poll(&owner, ticket.ticket), ticket);
        assert_eq!(f.poll_operation(&owner, SPAWN_CANCEL_TICKET, ticket.ticket).status, Status::Cancelled as i32);
        assert!(f.backend.0.lock().unwrap().submissions.is_empty());
    }
}

#[test]
fn trainer_submit_needs_its_own_lookup_and_owner_reuse_drops_the_lookup() {
    let f = Fixture::new();
    let a = f.open_unobserved();
    let b = f.open_unobserved();
    f.service.publish_player_observation(1, 70, Instant::now(), Ok(READBACK));
    f.poll_operation(&a, SPAWN_POLL_PLAYER, 0);
    assert_eq!(f.service.submit(b, request()), Err(Status::NotReady));
    f.service.close(a).unwrap();
    let replacement = f.open_unobserved();
    assert_eq!(f.service.submit(replacement, request()), Err(Status::NotReady));
    f.poll_operation(&replacement, SPAWN_POLL_PLAYER, 0);
    f.service.publish_player_observation(2, 71, Instant::now(), Ok(SpawnReadback {
        position: [7., 8., 9.], ..READBACK
    }));
    assert!(f.service.submit(replacement, request()).is_ok());
}

#[test]
fn trainer_submit_cannot_use_an_expired_lookup_after_a_pose_refresh() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let now = Instant::now();
    f.service.publish_player_observation(1, 70, now - Duration::from_millis(500), Ok(READBACK));
    f.service.poll_with_clock(owner, SPAWN_POLL_PLAYER, 0, || now).unwrap();
    f.service.publish_player_observation(2, 71, now, Ok(READBACK));
    assert_eq!(f.service.submit_with_clock(owner, request(), || now + Duration::from_millis(501)), Err(Status::NotReady));
    assert!(f.service.mailbox_snapshot().unwrap().is_empty());
}

#[test]
fn trainer_validation_does_not_renew_the_pose_used_for_placement() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let now = Instant::now();
    let old = now - Duration::from_millis(750);
    f.service.publish_player_observation(1, 70, old, Ok(PLAYER));
    let previous = f.service.poll_with_clock(owner, SPAWN_POLL_PLAYER, 0, || old).unwrap();
    let id = previous.entity.issuance;
    let moved = SpawnReadback { position: [31., 41., 59.], ..PLAYER };
    f.service.publish_player_observation(2, 71, now, Ok(moved));
    let validate = |ms| f.service.poll_with_clock(owner, SPAWN_VALIDATE_PLAYER, id,
        || now + Duration::from_millis(ms));
    assert_eq!(validate(250).unwrap().entity, previous.entity);
    assert_eq!(validate(251), Err(Status::NotReady));
    let later = now + Duration::from_millis(251);
    assert_eq!(f.service.submit_with_clock(owner, request(), || later), Err(Status::NotReady));
    assert!(f.service.mailbox_snapshot().unwrap().is_empty());
    let fresh = f.service.poll_with_clock(owner, SPAWN_POLL_PLAYER, 0, || later).unwrap();
    assert_eq!(fresh.position, moved.position);
    assert!(f.service.submit_with_clock(owner, request(), || later).is_ok());
}

#[test]
fn trainer_validation_requires_the_callers_existing_issuance() {
    let f = Fixture::new();
    let owner = f.open();
    let other = f.open_unobserved();
    let player = f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    let id = player.entity.issuance;
    let canary = SpawnResultV1 { ticket: 0xCAFE, ..SpawnResultV1::default() };
    let check = |who: &WorldOwnerV1, issuance, expected: Status| {
        let mut out = canary;
        let code = unsafe {
            f.api.spawn_poll.unwrap()(f.ctx(), who, SPAWN_VALIDATE_PLAYER, issuance, &mut out)
        };
        assert_eq!(code, expected as i32);
        if expected == Status::Ok { assert_eq!(out, player); } else { assert_eq!(out, canary); }
    };
    check(&owner, 0, Status::InvalidArgument);
    check(&other, id, Status::NotReady);
    assert_eq!(f.service.submit(other, request()), Err(Status::NotReady));
    check(&owner, id ^ 1, Status::StaleRequest);
    check(&owner, id, Status::Ok);
    f.service.publish_player_observation(2, 2, Instant::now(), Ok(READBACK));
    check(&owner, id, Status::StaleRequest);
    f.service.close(owner).unwrap();
    check(&owner, id, Status::StaleRequest);
}

#[test]
fn trainer_submit_before_the_first_player_sample_does_not_stage_a_ped() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let ped = SpawnRequestV1 { kind: 1, ..request() };
    let mut out = SpawnResultV1::default();
    let submit = f.api.spawn_submit.unwrap();
    assert_eq!(unsafe { submit(f.ctx(), &owner, &ped, &mut out) }, Status::NotReady as i32);
    assert_eq!(out, SpawnResultV1::default());
    assert!(f.service.mailbox_snapshot().unwrap().is_empty());
    assert!(f.backend.0.lock().unwrap().submissions.is_empty());
}

#[test]
fn trainer_poll_rejects_an_invalid_sample_clock() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let now = Instant::now();
    f.service.publish_player_observation(1, 70, now, Ok(READBACK));
    f.service.publish_player_observation(2, 71, now - Duration::from_millis(50), Ok(READBACK));
    f.assert_player_refused(&owner, Status::BadState);
    f.service.publish_player_observation(3, 72, now + Duration::from_secs(60), Ok(READBACK));
    f.assert_player_refused(&owner, Status::BadState);
    f.service.publish_player_observation(4, 73, Instant::now(), Ok(READBACK));
    assert_eq!(f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0).handle, READBACK.handle);
}

#[test]
fn trainer_poll_cannot_revive_an_old_reference_after_a_sampling_gap() {
    let f = Fixture::new();
    let owner = f.open_unobserved();
    let old = Instant::now() - Duration::from_secs(2);
    f.service.publish_player_observation(1, 70, old, Ok(READBACK));
    let initial = f.service.poll_with_clock(owner, SPAWN_POLL_PLAYER, 0, || old).unwrap();
    f.assert_player_refused(&owner, Status::NotReady);
    f.service.publish_player_observation(2, 71, Instant::now(), Ok(READBACK));
    let current = f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    assert_ne!(initial.entity.issuance, current.entity.issuance);
    let changed = SpawnReadback { model: MODEL - 1, ..READBACK };
    f.service.publish_player_observation(3, 72, Instant::now(), Ok(changed));
    let replacement = f.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    assert_eq!(replacement.model, MODEL - 1);
    assert_ne!(current.entity.issuance, replacement.entity.issuance);
}

#[test]
fn trainer_expiry_or_failure_never_permits_player_cleanup() {
    for failed in [false, true] {
        let f = Fixture::new();
        let owner = f.open_unobserved();
        let old = Instant::now() - Duration::from_secs(2);
        f.service.publish_player_observation(1, 69, old, Ok(PLAYER));
        f.service.poll_with_clock(owner, SPAWN_POLL_PLAYER, 0, || old).unwrap();
        let ped = SpawnRequestV1 { kind: 1, ..request() };
        let ticket = f.service.submit_with_clock(owner, ped, || old).unwrap();
        f.service.pump_mailbox();
        f.backend.0.lock().unwrap().receipt = Some(BackendReceipt { kind: 1, ..ready() });
        f.service.pump_mailbox();
        let entity = f.poll(&owner, ticket.ticket).entity;
        assert_ne!(entity.id, 0);
        f.service.publish_player_observation(2, 70, old + Duration::from_millis(250), Ok(READBACK));
        if failed {
            f.service.publish_player_observation(3, 71, Instant::now(), Err(Status::NotFound));
        }
        f.assert_player_refused(&owner, if failed { Status::NotFound } else { Status::NotReady });
        assert_eq!(f.service.request_delete(owner, entity, 500), Err(Status::NotReady));
        f.service.pump_mailbox();
        assert_eq!(f.poll(&owner, ticket.ticket).delete_status, Status::Unsupported as i32);
        f.service.close(owner).unwrap();
        f.service.pump_mailbox();
        assert!(f.backend.0.lock().unwrap().deletes.is_empty());
    }
}

#[test]
fn player_recovers_after_an_unavailable_sample() {
    let fixture = Fixture::new();
    let owner = fixture.open_unobserved();
    let player = || fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0);
    assert_eq!(player(), Err(Status::NotReady));
    fixture.service.publish_player_observation(1, 1, Instant::now(), Err(Status::Unsupported));
    assert_eq!(player(), Err(Status::Unsupported));
    fixture.service.publish_player_observation(2, 2, Instant::now(), Err(Status::NotFound));
    assert_eq!(player(), Err(Status::NotFound));
    fixture.service.publish_player_observation(3, 3, Instant::now(), Ok(READBACK));
    let sample = player().unwrap();
    assert_eq!(sample.entity.generation, owner.generation);
    assert_eq!(
        (sample.handle, sample.position, sample.health),
        (READBACK.handle, [13.0, 24.0, 30.0], 250)
    );
}

#[test]
fn player_refresh_preserves_identity_until_a_new_refusal() {
    let fixture = Fixture::new();
    let owner = fixture.open_unobserved();
    fixture.service.publish_player_observation(1, 1, Instant::now(), Ok(READBACK));
    let initial = fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0).unwrap();
    let next = SpawnReadback {
        position: [-10.0, 50.0, 80.0],
        heading_degrees: 270.0,
        ..READBACK
    };
    fixture.service.publish_player_observation(2, 2, Instant::now(), Ok(next));
    let latest = fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0).unwrap();
    assert_eq!(latest.entity, initial.entity);
    assert_eq!(
        (latest.position, latest.heading_degrees),
        ([-10.0, 50.0, 80.0], 270.0)
    );
    for (sequence, failed, status) in [
        (3, Err(Status::NotFound), Status::NotFound),
        (4, Err(Status::Unsupported), Status::Unsupported),
        (5, Ok(SpawnReadback { heading_degrees: f32::NAN, ..next }), Status::BadState),
    ] {
        fixture.service.publish_player_observation(sequence, sequence, Instant::now(), failed);
        fixture.assert_player_refused(&owner, status);
    }
}

#[test]
fn a_replaced_player_gets_a_fresh_issuance_and_old_reference_is_stale() {
    let fixture = Fixture::new();
    let owner = fixture.open_unobserved();
    fixture.service.publish_player_observation(1, 1, Instant::now(), Ok(READBACK));
    let first = fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0).unwrap();
    fixture.service.publish_player_observation(2, 2, Instant::now(), Ok(SpawnReadback {
        handle: [44, 55],
        ..READBACK
    }));
    let next = fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0).unwrap();
    assert_eq!(first.entity.id, next.entity.id);
    assert_ne!(first.entity.issuance, next.entity.issuance);
    assert_eq!(
        fixture.service.request_delete(owner, first.entity, 500),
        Err(Status::StaleRequest)
    );
    assert_eq!(
        fixture.service.request_delete(owner, next.entity, 500),
        Err(Status::Unsupported)
    );
}

#[derive(Default)]
struct Mailbox {
    retired: bool,
    submissions: Vec<SpawnRequestV1>,
    deletes: Vec<(NonZeroU64, u32)>,
    polls: usize,
    receipt: Option<BackendReceipt>,
}

#[derive(Clone, Default)]
struct FixtureBackend(Arc<Mutex<Mailbox>>);

impl SpawnBackend for FixtureBackend {
    fn player_lane_available(&self) -> bool {
        !self.0.lock().unwrap().retired
    }

    fn submit(&self, request: SpawnRequestV1) -> Result<NonZeroU64, Status> {
        self.0.lock().unwrap().submissions.push(request);
        Ok(NonZeroU64::MIN)
    }

    fn poll(&self, ticket: NonZeroU64) -> Result<BackendReceipt, Status> {
        assert_eq!(ticket, NonZeroU64::MIN);
        let mut mailbox = self.0.lock().unwrap();
        mailbox.polls += 1;
        mailbox.receipt.ok_or(Status::NotReady)
    }

    fn request_delete(&self, ticket: NonZeroU64, timeout_ms: u32) -> Result<(), Status> {
        self.0.lock().unwrap().deletes.push((ticket, timeout_ms));
        Ok(())
    }
}

fn request() -> SpawnRequestV1 {
    SpawnRequestV1 {
        kind: 2,
        timeout_ms: 5_000,
        model: MODEL,
        offset: [3.0, 4.0, 0.0],
        ..SpawnRequestV1::default()
    }
}

fn progress(status: Status, may_have_started: bool, retained: bool) -> SpawnProgress {
    SpawnProgress {
        status,
        may_have_started,
        retained,
    }
}

fn ready() -> BackendReceipt {
    BackendReceipt {
        kind: 2,
        model: MODEL,
        spawn: progress(Status::Ok, true, false),
        entity: Some(READBACK),
        delete: None,
        pending: false,
    }
}

fn failed_receipt(
    spawn: SpawnProgress,
    delete: Option<SpawnProgress>,
    pending: bool,
) -> BackendReceipt {
    BackendReceipt {
        spawn,
        entity: None,
        delete,
        pending,
        ..ready()
    }
}

struct Fixture {
    api: HostApiV6,
    context: Box<ManagedHostState>,
    service: Arc<SpawnService>,
    backend: FixtureBackend,
}

impl Fixture {
    fn new() -> Self {
        let backend = FixtureBackend::default();
        let service = Arc::new(SpawnService::new(backend.clone()));
        let mut context = Box::<ManagedHostState>::default();
        context.spawn_service = Some(service.clone());
        let mock = MockHost::with_console();
        let mut v3 = unsafe { read_host_api_v3(mock.api()) }.unwrap();
        v3.v2.v1.ctx = (&mut *context as *mut ManagedHostState).cast();
        let api = extend_host_api(HostApiV5 {
            v4: HostApiV4 {
                v3,
                world_version: WORLD_VERSION_V1,
                world_size: host_api_v4_prefix(),
                world_ctx: ptr::null_mut(),
                world_open: None,
                world_snapshot: None,
                world_entities: None,
                world_mutate: None,
                world_close: None,
            },
            facade_version: FACADE_HOST_EXTENSION_VERSION_V1,
            facade_size: host_api_v5_prefix(),
            facade_ctx: ptr::null_mut(),
            facade_call: None,
        });
        Self {
            api,
            context,
            service,
            backend,
        }
    }

    fn ctx(&self) -> *mut c_void {
        (&*self.context as *const ManagedHostState)
            .cast_mut()
            .cast()
    }

    fn open(&self) -> WorldOwnerV1 {
        let owner = self.open_unobserved();
        observe_player(&self.service, owner, PLAYER);
        owner
    }

    fn open_unobserved(&self) -> WorldOwnerV1 {
        let mut owner = WorldOwnerV1::default();
        assert_eq!(
            unsafe { self.api.spawn_open.unwrap()(self.ctx(), &mut owner) },
            0
        );
        owner
    }

    fn poll(&self, owner: &WorldOwnerV1, id: u64) -> SpawnResultV1 {
        self.poll_operation(owner, SPAWN_POLL_TICKET, id)
    }

    fn assert_player_refused(&self, owner: &WorldOwnerV1, status: Status) {
        let canary = SpawnResultV1 { ticket: 0xCAFE, ..SpawnResultV1::default() };
        let mut out = canary;
        let code = unsafe {
            self.api.spawn_poll.unwrap()(self.ctx(), owner, SPAWN_POLL_PLAYER, 0, &mut out)
        };
        assert_eq!(code, status as i32);
        assert_eq!(out, canary);
    }

    fn poll_operation(&self, owner: &WorldOwnerV1, operation: u32, id: u64) -> SpawnResultV1 {
        let mut result = SpawnResultV1::default();
        assert_eq!(
            unsafe { self.api.spawn_poll.unwrap()(self.ctx(), owner, operation, id, &mut result) },
            0
        );
        result
    }
}

#[test]
fn retired_player_lane_refuses_cached_pose_and_preserves_cancelled_ticket() {
    let fixture = Fixture::new();
    let owner = fixture.open_unobserved();
    fixture.service.publish_player_observation(1, 1, Instant::now(), Ok(READBACK));
    let player = fixture.poll_operation(&owner, SPAWN_POLL_PLAYER, 0);
    let id = fixture.service.submit(owner, request()).unwrap().ticket;
    let cancelled = fixture.poll_operation(&owner, SPAWN_CANCEL_TICKET, id);
    assert_eq!(cancelled.status, Status::Cancelled as i32);
    fixture.backend.0.lock().unwrap().retired = true;
    for (sequence, sample) in [(2, Err(Status::Fault)), (3, Ok(READBACK))] {
        fixture.service.publish_player_observation(sequence, sequence, Instant::now(), sample);
        assert_eq!(fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0), Err(Status::Fault));
        assert_eq!(fixture.service.request_delete(owner, player.entity, 500), Err(Status::StaleRequest));
        assert_eq!(fixture.poll(&owner, id), cancelled);
    }
    fixture.service.close(owner).unwrap();
    assert_eq!(fixture.service.poll(owner, SPAWN_POLL_PLAYER, 0), Err(Status::StaleRequest));
}

#[test]
fn npc_spawn_never_adopts_or_cleans_up_the_player() {
    for cancelled in [false, true] {
        let fixture = Fixture::new();
        let owner = fixture.open_unobserved();
        observe_player(&fixture.service, owner, READBACK);
        let request = SpawnRequestV1 { kind: 1, ..request() };
        let id = fixture.service.submit(owner, request).unwrap().ticket;
        fixture.service.advance(Instant::now());
        if cancelled {
            fixture.poll_operation(&owner, SPAWN_CANCEL_TICKET, id);
        }
        fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt { kind: 1, ..ready() });
        fixture.service.advance(Instant::now());
        let result = fixture.poll(&owner, id);
        let expected = if cancelled { Status::Cancelled } else { Status::BadState };
        assert_eq!(result.status, expected as i32);
        assert_eq!(result.handle, [0, 0]);
        assert_eq!(result.entity.id, 0);
        fixture.service.close(owner).unwrap();
        fixture.service.advance(Instant::now());
        assert!(fixture.backend.0.lock().unwrap().deletes.is_empty());
    }
}

#[test]
fn npc_spawn_accepts_same_model_with_distinct_full_handle() {
    let fixture = Fixture::new();
    let owner = fixture.open_unobserved();
    let mut player = READBACK;
    player.handle[1] ^= 1;
    observe_player(&fixture.service, owner, player);
    let request = SpawnRequestV1 { kind: 1, ..request() };
    let id = fixture.service.submit(owner, request).unwrap().ticket;
    fixture.service.advance(Instant::now());
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt { kind: 1, ..ready() });
    fixture.service.advance(Instant::now());
    let result = fixture.poll(&owner, id);
    assert_eq!(result.status, Status::Ok as i32);
    assert_eq!(result.handle, READBACK.handle);
    assert_eq!(result.entity.id, id);
    assert_eq!(
        fixture.service.request_delete(owner, result.entity, 500),
        Err(Status::NotReady)
    );
    fixture.service.publish_player_observation(2, 2, Instant::now(), Ok(READBACK));
    fixture.service.advance(Instant::now());
    assert_eq!(fixture.poll(&owner, id).delete_status, Status::Unsupported as i32);
    assert!(fixture.backend.0.lock().unwrap().deletes.is_empty());
}

#[test]
fn v6_capture_validates_all_callbacks_and_keeps_the_v5_gate_independent() {
    let fixture = Fixture::new();
    let read = |api: &HostApiV6| unsafe { read_host_api_v6(&api.v5.v4.v3.v2.v1) }.err();
    assert_eq!(read(&fixture.api), None);
    assert_eq!(
        unsafe { read_host_api_v5(&fixture.api.v5.v4.v3.v2.v1) }.err(),
        Some(AbiError::MissingRequired)
    );
    for missing in 0..5 {
        let mut api = fixture.api;
        match missing {
            0 => api.spawn_open = None,
            1 => api.spawn_submit = None,
            2 => api.spawn_poll = None,
            3 => api.spawn_delete = None,
            _ => api.spawn_close = None,
        }
        assert_eq!(read(&api), Some(AbiError::MissingRequired));
    }
    let mut api = fixture.api;
    api.v5.v4.v3.v2.v1.ctx = ptr::null_mut();
    assert_eq!(read(&api), Some(AbiError::MissingRequired));
    api = fixture.api;
    api.spawn_version = 2;
    assert_eq!(read(&api), Some(AbiError::BadVersion(2)));
    api = fixture.api;
    api.spawn_size = 335;
    assert_eq!(
        read(&api),
        Some(AbiError::PrefixTooSmall {
            got: 335,
            need: 336
        })
    );
    api.spawn_size = 344;
    assert_eq!(
        read(&api),
        Some(AbiError::PrefixTooSmall {
            got: 336,
            need: 344
        })
    );
}

#[test]
fn callbacks_reject_malformed_buffers_without_writes_or_admission() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let request = request();
    let canary = SpawnResultV1 {
        ticket: 0xCAFE,
        flags: u32::MAX,
        ..SpawnResultV1::default()
    };
    let mut result = canary;
    let submit = fixture.api.spawn_submit.unwrap();
    for (bad, status) in [
        (
            SpawnRequestV1 {
                version: 2,
                ..request
            },
            Status::BadVersion,
        ),
        (
            SpawnRequestV1 { kind: 3, ..request },
            Status::InvalidArgument,
        ),
        (
            SpawnRequestV1 {
                model: 0,
                ..request
            },
            Status::InvalidArgument,
        ),
        (
            SpawnRequestV1 {
                reserved: 1,
                ..request
            },
            Status::InvalidArgument,
        ),
        (
            SpawnRequestV1 {
                timeout_ms: 60_001,
                ..request
            },
            Status::InvalidArgument,
        ),
        (
            SpawnRequestV1 {
                offset: [0.0, f32::NAN, 0.0],
                ..request
            },
            Status::InvalidArgument,
        ),
        (
            SpawnRequestV1 {
                offset: [30.0, 40.0, 1.0],
                ..request
            },
            Status::Bounds,
        ),
    ] {
        assert_eq!(
            unsafe { submit(fixture.ctx(), &owner, &bad, &mut result) },
            status as i32
        );
        assert_eq!(result, canary);
    }
    let bad_header = [8u32, 1];
    assert_eq!(
        unsafe {
            submit(
                fixture.ctx(),
                &owner,
                bad_header.as_ptr().cast(),
                &mut result,
            )
        },
        -15
    );
    assert_eq!(
        unsafe { submit(ptr::null_mut(), &owner, &request, &mut result) },
        -1
    );
    assert_eq!(
        unsafe { submit(fixture.ctx(), &owner, ptr::null(), &mut result) },
        -1
    );
    assert_eq!(
        unsafe { submit(fixture.ctx(), &owner, &request, ptr::null_mut()) },
        -1
    );
    let mut overlapping = [0u64; 16];
    let input = overlapping.as_mut_ptr();
    let output = unsafe { input.add(1) };
    unsafe {
        input.cast::<[u32; 2]>().write([40, 1]);
        output.cast::<[u32; 2]>().write([112, 1]);
    }
    let overlapping_canary = overlapping;
    assert_eq!(
        unsafe { submit(fixture.ctx(), &owner, input.cast(), output.cast()) },
        -1
    );
    assert_eq!(overlapping, overlapping_canary);
    assert_eq!(
        unsafe { fixture.api.spawn_poll.unwrap()(fixture.ctx(), &owner, 99, 1, &mut result) },
        -1
    );
    let mut owner_canary = WorldOwnerV1 {
        size: 8,
        id: 0xA11,
        ..WorldOwnerV1::default()
    };
    assert_eq!(
        unsafe { fixture.api.spawn_open.unwrap()(fixture.ctx(), &mut owner_canary) },
        -15
    );
    assert_eq!(owner_canary.id, 0xA11);
    assert_eq!(result, canary);
    fixture.service.advance(Instant::now());
    assert!(fixture.backend.0.lock().unwrap().submissions.is_empty());
}

#[test]
fn callbacks_copy_full_width_readback_and_confirm_delete_once() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let foreign = fixture.open();
    let mut source = request();
    let mut pending = SpawnResultV1::default();
    assert_eq!(
        unsafe { fixture.api.spawn_submit.unwrap()(fixture.ctx(), &owner, &source, &mut pending) },
        0
    );
    source.model = 1;
    source.offset = [0.0; 3];
    assert!(fixture.backend.0.lock().unwrap().submissions.is_empty());
    assert_eq!(pending.status, -18);
    assert_eq!(fixture.poll(&owner, pending.ticket), pending);
    let mut untouched = pending;
    assert_eq!(
        unsafe {
            fixture.api.spawn_poll.unwrap()(
                fixture.ctx(),
                &foreign,
                SPAWN_POLL_TICKET,
                pending.ticket,
                &mut untouched,
            )
        },
        -17
    );
    assert_eq!(untouched, pending);

    fixture.service.advance(Instant::now());
    let copied = fixture.backend.0.lock().unwrap().submissions[0];
    assert_ne!(copied.model, source.model);
    assert_eq!((copied.model, copied.offset), (MODEL, [3.0, 4.0, 0.0]));
    fixture.backend.0.lock().unwrap().receipt = Some(ready());
    fixture.service.advance(Instant::now());
    let spawned = fixture.poll(&owner, pending.ticket);
    assert_eq!(
        (
            spawned.status,
            spawned.model,
            spawned.handle,
            spawned.position,
            spawned.health,
            spawned.heading_degrees
        ),
        (0, MODEL, READBACK.handle, READBACK.position, 250, 54.0)
    );
    assert_eq!(spawned.entity, entity_ref(owner, pending.ticket));

    let delete = fixture.api.spawn_delete.unwrap();
    let forged = WorldEntityRefV1 {
        issuance: spawned.entity.issuance ^ 1,
        ..spawned.entity
    };
    assert_eq!(unsafe { delete(fixture.ctx(), &owner, &forged, 500) }, -17);
    assert_eq!(
        unsafe { delete(fixture.ctx(), &foreign, &spawned.entity, 500) },
        -17
    );
    assert_eq!(
        unsafe { delete(fixture.ctx(), &owner, &spawned.entity, 500) },
        -18
    );
    assert_eq!(
        unsafe { delete(fixture.ctx(), &owner, &spawned.entity, 5_000) },
        -18
    );
    let requested = fixture.poll(&owner, pending.ticket);
    assert_eq!(
        (requested.status, requested.delete_status, requested.flags),
        (0, -18, 5)
    );
    fixture.service.advance(Instant::now());
    {
        let mut mailbox = fixture.backend.0.lock().unwrap();
        assert_eq!(mailbox.deletes.len(), 1);
        assert!((1..=500).contains(&mailbox.deletes[0].1));
        mailbox.receipt = Some(BackendReceipt {
            delete: Some(progress(Status::NotReady, true, false)),
            pending: true,
            ..ready()
        });
    }
    fixture.service.advance(Instant::now());
    assert_eq!(fixture.poll(&owner, pending.ticket).delete_status, -18);
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
        delete: Some(progress(Status::Ok, true, false)),
        pending: false,
        ..ready()
    });
    fixture.service.advance(Instant::now());
    let deleted = fixture.poll(&owner, pending.ticket);
    assert_eq!(
        (deleted.status, deleted.delete_status, deleted.flags),
        (0, 0, 45)
    );
    assert_eq!(deleted.handle, spawned.handle);
    assert_eq!(
        unsafe { delete(fixture.ctx(), &owner, &spawned.entity, 500) },
        -17
    );
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 1);
    assert_eq!(
        unsafe { fixture.api.spawn_close.unwrap()(fixture.ctx(), &owner) },
        0
    );
    assert_eq!(
        unsafe { fixture.api.spawn_close.unwrap()(fixture.ctx(), &owner) },
        -17
    );
    assert_eq!(
        fixture.service.submit(owner, request()),
        Err(Status::StaleRequest)
    );
}

#[test]
fn successful_spawn_accepts_an_independent_pending_refresh() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
        pending: true,
        ..ready()
    });

    fixture.service.advance(now);

    let result = fixture.poll(&owner, pending.ticket);
    assert_eq!(result.status, Status::Ok as i32);
    assert_ne!(result.entity.id, 0);
    assert_eq!(result.handle, READBACK.handle);
    assert_eq!(result.flags & SPAWN_RETAINED, 0);
}

#[test]
fn retained_spawn_delete_receipt_distinguishes_fault_from_disappearance() {
    let started_and_retained = SPAWN_DELETE_MAY_HAVE_STARTED | SPAWN_DELETE_RETAINED;
    for (delete_progress, expected_status, expected_delete_flags) in [
        (progress(Status::Fault, false, false), Status::Fault, 0),
        (
            progress(Status::Fault, true, true),
            Status::Fault,
            started_and_retained,
        ),
        (
            progress(Status::SpawnBudgetExceeded, false, false),
            Status::SpawnBudgetExceeded,
            0,
        ),
        (
            progress(Status::SpawnBudgetExceeded, true, true),
            Status::SpawnBudgetExceeded,
            started_and_retained,
        ),
        (
            progress(Status::StalledHit, false, false),
            Status::StalledHit,
            0,
        ),
        (
            progress(Status::LimitExceeded, true, true),
            Status::LimitExceeded,
            started_and_retained,
        ),
        (
            progress(Status::StalledHit, true, true),
            Status::BadState,
            started_and_retained,
        ),
        (
            progress(Status::SpawnBudgetExceeded, false, true),
            Status::BadState,
            started_and_retained,
        ),
        (
            progress(Status::SpawnBudgetExceeded, true, false),
            Status::BadState,
            started_and_retained,
        ),
        (
            progress(Status::Fault, false, true),
            Status::BadState,
            started_and_retained,
        ),
        (
            progress(Status::Fault, true, false),
            Status::BadState,
            started_and_retained,
        ),
        (
            progress(Status::Ok, true, false),
            Status::BadState,
            started_and_retained,
        ),
        (
            progress(Status::StaleRequest, false, false),
            Status::BadState,
            started_and_retained,
        ),
    ] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        fixture.service.advance(Instant::now());
        fixture.backend.0.lock().unwrap().receipt = Some(ready());
        fixture.service.advance(Instant::now());
        let spawned = fixture.poll(&owner, pending.ticket);
        let delete = fixture.api.spawn_delete.unwrap();
        assert_eq!(
            unsafe { delete(fixture.ctx(), &owner, &spawned.entity, 500) },
            Status::NotReady as i32
        );
        fixture.service.advance(Instant::now());

        fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
            spawn: progress(Status::Ok, true, true),
            delete: Some(delete_progress),
            pending: false,
            ..ready()
        });
        fixture.service.advance(Instant::now());
        let receipt = fixture.poll(&owner, pending.ticket);
        assert_eq!(receipt.status, Status::Ok as i32);
        assert_eq!(
            receipt.delete_status, expected_status as i32,
            "{delete_progress:?}"
        );
        assert_eq!(
            receipt.flags,
            SPAWN_MAY_HAVE_STARTED | SPAWN_DELETE_REQUESTED | expected_delete_flags,
            "{delete_progress:?}"
        );
        assert_eq!(receipt.entity, spawned.entity);
        assert_eq!(
            unsafe { delete(fixture.ctx(), &owner, &spawned.entity, 500) },
            expected_status as i32
        );
    }
}

#[test]
fn f11_submit_stages_one_ped_before_the_first_owned_hit() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let ped = SpawnRequestV1 { kind: 1, ..request() };
    let mut pending = SpawnResultV1::default();
    let submit = fixture.api.spawn_submit.unwrap();
    assert_eq!(unsafe { submit(fixture.ctx(), &owner, &ped, &mut pending) }, 0);
    assert_eq!(pending.status, Status::NotReady as i32);
    assert_eq!(fixture.service.mailbox_snapshot().unwrap(), vec![(pending, Some(NonZeroU64::MIN))]);
    for _ in 0..3 { fixture.service.pump_mailbox(); }
    assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
    assert_eq!(fixture.poll(&owner, pending.ticket), pending);
}

#[test]
fn observer_transfers_one_ticket_without_waiting_for_a_title_hit() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    for _ in 0..3 {
        fixture.service.pump_mailbox();
    }
    assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
    let snapshot = fixture.service.mailbox_snapshot().unwrap();
    assert_eq!(snapshot.len(), 1);
    assert_eq!((snapshot[0].0.ticket, snapshot[0].1), (pending.ticket, Some(NonZeroU64::MIN)));
    assert_eq!(fixture.poll(&owner, pending.ticket).status, Status::NotReady as i32);
    fixture.backend.0.lock().unwrap().receipt = Some(ready());
    fixture.service.pump_mailbox();
    let result = fixture.poll(&owner, pending.ticket);
    assert_eq!(result.status, Status::Ok as i32);
    assert_eq!(result.ticket, pending.ticket);
    assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
}

#[test]
fn cancellation_before_native_admission_does_not_retain_work() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let unsubmitted = fixture.service.submit(owner, request()).unwrap();
    let cancelled = fixture.poll_operation(&owner, SPAWN_CANCEL_TICKET, unsubmitted.ticket);
    assert_eq!((cancelled.status, cancelled.flags), (-11, 0));
    fixture.service.advance(Instant::now());
    assert!(fixture.backend.0.lock().unwrap().submissions.is_empty());
}

#[test]
fn deadline_and_cancellation_report_creator_entry_observed_after_stop() {
    for status in [Status::TimedOut, Status::Cancelled] {
        for (started, flags) in [
            (false, SPAWN_RETAINED),
            (true, SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED),
        ] {
            let fixture = Fixture::new();
            let owner = fixture.open();
            let pending = fixture.service.submit(owner, request()).unwrap();
            let now = Instant::now();
            fixture.service.advance(now);
            fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
                spawn: progress(Status::NotReady, started, false),
                entity: None,
                pending: true,
                ..ready()
            });
            fixture.service.advance(now);

            let after_deadline = now + Duration::from_secs(6);
            let stopped = if status == Status::Cancelled {
                fixture.poll_operation(&owner, SPAWN_CANCEL_TICKET, pending.ticket)
            } else {
                fixture.service.advance(after_deadline);
                fixture.poll(&owner, pending.ticket)
            };
            assert_eq!(
                stopped,
                SpawnResultV1 {
                    status: status as i32,
                    flags,
                    ..pending
                },
                "{status:?}, creator started = {started}"
            );

            fixture.backend.0.lock().unwrap().receipt = Some(ready());
            fixture.service.advance(after_deadline);
            fixture.service.advance(after_deadline);
            assert_eq!(
                fixture.backend.0.lock().unwrap().deletes.len(),
                1,
                "late spawn entered cleanup"
            );
            let after_late_entry = fixture.poll(&owner, pending.ticket);
            assert_eq!(after_late_entry.status, stopped.status);
            assert_eq!(
                after_late_entry.flags,
                stopped.flags | SPAWN_MAY_HAVE_STARTED
            );
        }
    }
}

#[test]
fn budget_and_stalled_hit_refusals_reach_v6_without_creator_start() {
    for (status, wire_status) in [(Status::SpawnBudgetExceeded, -20), (Status::StalledHit, -21)] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(status, false, false), None, false,
        ));
        fixture.service.advance(now);
        let expected = SpawnResultV1 { status: wire_status, flags: 0, ..pending };
        assert_eq!(fixture.poll(&owner, pending.ticket), expected);
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), expected);
        assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
        assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
    }
}

#[test]
fn entered_spawn_budget_refusal_drains_internal_cleanup_without_publishing_entity() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    let retained = SpawnResultV1 {
        status: -20,
        flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
        ..pending
    };
    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, true),
        Some(progress(Status::NotReady, false, false)),
        true,
    ));
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), retained);

    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, true),
        Some(progress(Status::NotReady, true, false)),
        true,
    ));
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), retained);

    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, false),
        Some(progress(Status::Ok, true, false)),
        false,
    ));
    fixture.service.advance(now);
    let cleared = SpawnResultV1 {
        status: -20,
        flags: SPAWN_MAY_HAVE_STARTED,
        ..pending
    };
    assert_eq!(fixture.poll(&owner, pending.ticket), cleared);
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), cleared);
    assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
}

#[test]
fn spawn_budget_refusal_with_completed_cleanup_does_not_retain() {
    for delete_progress in [
        progress(Status::Ok, true, false),
        progress(Status::StaleRequest, false, false),
    ] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, false),
            Some(delete_progress),
            false,
        ));
        fixture.service.advance(now);
        let expected = SpawnResultV1 {
            status: -20,
            flags: SPAWN_MAY_HAVE_STARTED,
            ..pending
        };
        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            expected,
            "{delete_progress:?}"
        );
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), expected);
        assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
        assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
    }
}

#[test]
fn spawn_budget_refusal_waits_for_internal_cleanup_then_confirms_absence() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    let retained = SpawnResultV1 {
        status: -20,
        flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
        ..pending
    };
    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, true),
        None,
        true,
    ));
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), retained);
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), retained);

    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, true),
        Some(progress(Status::NotReady, false, false)),
        true,
    ));
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), retained);

    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, false),
        Some(progress(Status::StaleRequest, false, false)),
        false,
    ));
    fixture.service.advance(now);
    let cleared = SpawnResultV1 {
        status: -20,
        flags: SPAWN_MAY_HAVE_STARTED,
        ..pending
    };
    assert_eq!(fixture.poll(&owner, pending.ticket), cleared);
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), cleared);
    assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
}

#[test]
fn retained_spawn_budget_refusal_stops_polling_when_native_work_is_finished() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, true),
        None,
        false,
    ));
    fixture.service.advance(now);
    let polls = fixture.backend.0.lock().unwrap().polls;

    fixture.service.advance(now);

    let receipt = fixture.poll(&owner, pending.ticket);
    assert_eq!(receipt.status, Status::SpawnBudgetExceeded as i32);
    assert_eq!(receipt.flags, SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED);
    {
        let mailbox = fixture.backend.0.lock().unwrap();
        assert_eq!(mailbox.polls, polls);
        assert_eq!(mailbox.submissions.len(), 1);
        assert!(mailbox.deletes.is_empty());
    }

    let second = fixture.service.submit(owner, request()).unwrap();
    fixture.service.advance(now);
    let mailbox = fixture.backend.0.lock().unwrap();
    assert_eq!(mailbox.submissions.len(), 2);
    assert_eq!(mailbox.polls, polls);
    assert!(mailbox.deletes.is_empty());
    drop(mailbox);
    assert_eq!(fixture.poll(&owner, second.ticket).status, Status::NotReady as i32);
}

#[test]
fn internal_cleanup_preserves_non_budget_spawn_failures() {
    for status in [Status::Fault, Status::BadState, Status::TimedOut] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);

        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(status, true, true),
            Some(progress(Status::NotReady, false, false)),
            true,
        ));
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), SpawnResultV1 {
            status: status as i32,
            flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
            ..pending
        });

        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(status, true, false),
            Some(progress(Status::StaleRequest, false, false)),
            false,
        ));
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), SpawnResultV1 {
            status: status as i32,
            flags: SPAWN_MAY_HAVE_STARTED,
            ..pending
        });
        assert!(fixture.backend.0.lock().unwrap().deletes.is_empty());
    }
}

#[test]
fn terminal_internal_cleanup_failure_preserves_spawn_budget_status() {
    for delete_progress in [
        progress(Status::Fault, false, false),
        progress(Status::Fault, true, true),
        progress(Status::SpawnBudgetExceeded, false, false),
        progress(Status::SpawnBudgetExceeded, true, true),
    ] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(delete_progress),
            false,
        ));
        fixture.service.advance(now);
        let expected = SpawnResultV1 {
            status: -20,
            flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
            ..pending
        };
        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            expected,
            "{delete_progress:?}"
        );
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), expected);
        assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
        assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
    }
}

#[test]
fn terminal_internal_cleanup_failure_preserves_non_budget_status_and_retention() {
    for status in [Status::Fault, Status::BadState, Status::TimedOut] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(status, true, true),
            Some(progress(Status::NotReady, false, false)),
            true,
        ));
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(status, true, true),
            Some(progress(Status::Fault, true, true)),
            false,
        ));
        fixture.service.advance(now);

        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            SpawnResultV1 {
                status: status as i32,
                flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
                ..pending
            },
            "{status:?}"
        );
        let polls = fixture.backend.0.lock().unwrap().polls;
        fixture.service.advance(now);
        assert_eq!(fixture.backend.0.lock().unwrap().polls, polls);
        assert!(fixture.backend.0.lock().unwrap().deletes.is_empty());
    }
}

#[test]
fn malformed_spawn_budget_cleanup_receipts_fail_closed() {
    for malformed in [
        BackendReceipt {
            spawn: progress(Status::SpawnBudgetExceeded, true, true),
            entity: Some(READBACK),
            delete: Some(progress(Status::NotReady, false, false)),
            pending: true,
            ..ready()
        },
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, false, true),
            Some(progress(Status::NotReady, false, false)),
            true,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, false),
            Some(progress(Status::Ok, false, false)),
            false,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(progress(Status::Ok, true, false)),
            false,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(progress(Status::NotReady, true, true)),
            true,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, false),
            Some(progress(Status::StaleRequest, true, false)),
            false,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(progress(Status::Fault, true, false)),
            false,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(progress(Status::SpawnBudgetExceeded, false, true)),
            false,
        ),
        failed_receipt(
            progress(Status::NotReady, true, false),
            Some(progress(Status::NotReady, false, false)),
            true,
        ),
        failed_receipt(
            progress(Status::Fault, true, true),
            Some(progress(Status::NotReady, false, false)),
            false,
        ),
        failed_receipt(
            progress(Status::TimedOut, true, true),
            Some(progress(Status::Fault, true, true)),
            true,
        ),
        failed_receipt(progress(Status::BadState, true, false), None, true),
        BackendReceipt {
            model: MODEL ^ 1,
            spawn: progress(Status::SpawnBudgetExceeded, true, true),
            entity: None,
            delete: Some(progress(Status::NotReady, false, false)),
            pending: true,
            ..ready()
        },
    ] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(malformed);
        fixture.service.advance(now);
        let expected = SpawnResultV1 {
            status: Status::BadState as i32,
            flags: SPAWN_RETAINED,
            ..pending
        };
        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            expected,
            "{malformed:?}"
        );
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), expected);
        assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
        assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
    }
}

#[test]
fn regressed_spawn_budget_cleanup_receipts_fail_closed() {
    for regressed in [
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, false, true),
            Some(progress(Status::NotReady, true, false)),
            true,
        ),
        failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(progress(Status::NotReady, false, false)),
            true,
        ),
        failed_receipt(progress(Status::SpawnBudgetExceeded, true, true), None, true),
        failed_receipt(progress(Status::Ok, true, false), None, false),
    ] {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let pending = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        fixture.service.advance(now);
        fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
            progress(Status::SpawnBudgetExceeded, true, true),
            Some(progress(Status::NotReady, true, false)),
            true,
        ));
        fixture.service.advance(now);
        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            SpawnResultV1 {
                status: -20,
                flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
                ..pending
            }
        );
        fixture.backend.0.lock().unwrap().receipt = Some(regressed);
        fixture.service.advance(now);
        let expected = SpawnResultV1 {
            status: Status::BadState as i32,
            flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
            ..pending
        };
        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            expected,
            "{regressed:?}"
        );
        fixture.service.advance(now);
        assert_eq!(fixture.poll(&owner, pending.ticket), expected);
        assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
        assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
    }
}

#[test]
fn cancelled_spawn_budget_refusal_preserves_stop_and_reports_late_start() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::NotReady, false, false),
        None,
        true,
    ));
    fixture.service.advance(now);
    assert_eq!(
        fixture.poll_operation(&owner, SPAWN_CANCEL_TICKET, pending.ticket),
        SpawnResultV1 {
            status: Status::Cancelled as i32,
            flags: SPAWN_RETAINED,
            ..pending
        }
    );

    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, true),
        Some(progress(Status::NotReady, false, false)),
        true,
    ));
    fixture.service.advance(now);
    let stopped = SpawnResultV1 {
        status: Status::Cancelled as i32,
        flags: SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED,
        ..pending
    };
    assert_eq!(fixture.poll(&owner, pending.ticket), stopped);

    fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
        progress(Status::SpawnBudgetExceeded, true, false),
        Some(progress(Status::Ok, true, false)),
        false,
    ));
    fixture.service.advance(now);
    assert_eq!(fixture.poll(&owner, pending.ticket), stopped);
    assert_eq!(fixture.backend.0.lock().unwrap().submissions.len(), 1);
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 0);
}

#[test]
fn late_delete_proof_marks_the_entity_gone_without_replacing_timeout() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(ready());
    fixture.service.advance(now);
    let spawned = fixture.poll(&owner, pending.ticket);
    assert_eq!(
        fixture.service.request_delete(owner, spawned.entity, 500),
        Err(Status::NotReady)
    );
    fixture.service.advance(Instant::now());
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
        delete: Some(progress(Status::Ok, true, false)),
        pending: false,
        ..ready()
    });
    fixture
        .service
        .advance(Instant::now() + Duration::from_secs(1));
    let timed_out = fixture.poll(&owner, pending.ticket);
    assert_eq!((timed_out.status, timed_out.delete_status), (0, -10));
    assert_ne!(timed_out.flags & SPAWN_ENTITY_GONE, 0);
    assert_eq!(
        fixture.service.request_delete(owner, spawned.entity, 5_000),
        Err(Status::TimedOut)
    );
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 1);
}

#[test]
fn malformed_or_regressed_backend_receipts_fail_closed() {
    let fixture = Fixture::new();
    let owner = fixture.open();
    let pending = fixture.service.submit(owner, request()).unwrap();
    fixture.service.advance(Instant::now());
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
        spawn: progress(Status::NotReady, true, false),
        entity: None,
        pending: true,
        ..ready()
    });
    fixture.service.advance(Instant::now());
    assert_eq!(fixture.poll(&owner, pending.ticket).flags, 1);
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
        spawn: progress(Status::NotReady, false, false),
        entity: None,
        pending: true,
        ..ready()
    });
    fixture.service.advance(Instant::now());
    let failed = fixture.poll(&owner, pending.ticket);
    assert_eq!((failed.status, failed.flags), (-7, 3));
    fixture.backend.0.lock().unwrap().receipt = Some(ready());
    fixture.service.advance(Instant::now());
    assert_eq!(fixture.poll(&owner, pending.ticket), failed);

    for malformed in [
        BackendReceipt {
            spawn: progress(Status::NotReady, false, true),
            entity: None,
            pending: true,
            ..ready()
        },
        BackendReceipt {
            entity: Some(SpawnReadback {
                model: MODEL ^ (1 << 63),
                ..READBACK
            }),
            pending: false,
            ..ready()
        },
    ] {
        let pending = fixture.service.submit(owner, request()).unwrap();
        fixture.service.advance(Instant::now());
        fixture.backend.0.lock().unwrap().receipt = Some(malformed);
        fixture.service.advance(Instant::now());
        assert_eq!(
            fixture.poll(&owner, pending.ticket),
            SpawnResultV1 {
                status: -7,
                flags: SPAWN_RETAINED,
                ..pending
            },
            "{malformed:?}"
        );
    }
}

#[test]
fn owner_and_ticket_caps_are_global_and_close_rejects_stale_identity() {
    let fixture = Fixture::new();
    let owners: Vec<_> = (0..MAX_SPAWN_OWNERS).map(|_| fixture.open()).collect();
    assert_eq!(fixture.service.open(), Err(Status::LimitExceeded));
    let owner = owners[0];
    for _ in 0..MAX_SPAWN_TICKETS {
        fixture.service.submit(owner, request()).unwrap();
    }
    assert_eq!(
        fixture.service.submit(owners[1], request()),
        Err(Status::LimitExceeded)
    );
    assert_eq!(fixture.service.close(owner), Ok(()));
    let next = fixture.open();
    assert_ne!(next.generation, owner.generation);
    assert!(fixture.service.submit(next, request()).is_ok());
    fixture.service.close_all();
    assert_eq!(fixture.service.open(), Err(Status::BadState));
    assert_eq!(
        fixture.service.submit(next, request()),
        Err(Status::StaleRequest)
    );
    fixture.service.advance(Instant::now());
    assert!(fixture.backend.0.lock().unwrap().submissions.is_empty());
}

#[cfg(all(
    feature = "resident-spawn",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
#[test]
fn native_source_binding_admits_through_the_real_copied_mailbox() {
    use sentinel_title_tick::{vise_native, world_source};

    // No owned hit is constructed here. Mailbox admission cannot enter native code.
    assert!(SpawnService::from_native_source().is_none());
    world_source::install(120, 16_000).unwrap();
    assert!(SpawnService::from_native_source().is_none());
    vise_native::set_enabled(true);
    let service = SpawnService::from_native_source().unwrap();
    let owner = service.open().unwrap();
    observe_player(&service, owner, PLAYER);
    let accepted = service.submit(owner, SpawnRequestV1 { kind: 1, ..request() }).unwrap();
    assert!(
        world_source::copy_spawn_receipts()
            .unwrap()
            .iter()
            .all(Option::is_none)
    );
    service.advance(Instant::now());
    let native = world_source::copy_spawn_receipts().unwrap()[0].unwrap();
    assert_eq!(native.ticket.get(), 1);
    assert_eq!(native.requested_model, MODEL);
    assert_eq!(native.status as i32, -18);
    assert!(!native.may_have_started && native.entity.is_none());
    service.advance(Instant::now());
    assert_eq!(
        service.poll(owner, SPAWN_POLL_TICKET, accepted.ticket),
        Ok(accepted)
    );
    assert_eq!(
        native::NativeSpawnBackend.request_delete(NonZeroU64::MIN, 500),
        Err(Status::NotReady)
    );
    assert_eq!(
        world_source::copy_spawn_receipts().unwrap()[0]
            .unwrap()
            .delete,
        None
    );
    for close in [false, true] {
        let ped = if close {
            service.submit(owner, SpawnRequestV1 { kind: 1, ..request() }).unwrap()
        } else {
            accepted
        };
        service.pump_mailbox();
        let snapshot = service.mailbox_snapshot().unwrap();
        let id = snapshot.iter().find(|(r, _)| r.ticket == ped.ticket).unwrap().1.unwrap();
        if close {
            service.close(owner).unwrap();
        } else {
            let result = service.poll(owner, SPAWN_CANCEL_TICKET, ped.ticket).unwrap();
            assert_eq!(result.status, Status::Cancelled as i32);
        }
        let (receipt, pending) = world_source::poll_spawn_with_pending(
            world_source::SpawnTicket::from_raw(id.get())).unwrap();
        assert!(!pending && !receipt.may_have_started && receipt.entity.is_none());
        assert_eq!(receipt.failure, Some(world_source::SpawnFailure::Cancelled));
        service.pump_mailbox();
    }
    vise_native::set_enabled(false);
}

#[test]
fn queued_cleanup_gets_its_own_time_budget() {
    struct PedBackend(Arc<Mutex<Vec<(u64, u32)>>>);
    impl SpawnBackend for PedBackend {
        fn submit(&self, _: SpawnRequestV1) -> Result<NonZeroU64, Status> {
            panic!("interrupted setup must discard unsubmitted requests")
        }

        fn poll(&self, ticket: NonZeroU64) -> Result<BackendReceipt, Status> {
            let id = ticket.get();
            let deleting = self.0.lock().unwrap().iter().any(|entry| entry.0 == id);
            Ok(BackendReceipt {
                kind: 1,
                entity: Some(SpawnReadback { handle: [id, 9], ..READBACK }),
                delete: deleting.then(|| progress(Status::Ok, true, false)),
                ..ready()
            })
        }

        fn request_delete(&self, ticket: NonZeroU64, timeout: u32) -> Result<(), Status> {
            self.0.lock().unwrap().push((ticket.get(), timeout));
            Ok(())
        }
    }

    for interrupted in [false, true] {
        let deletes = Arc::new(Mutex::new(Vec::new()));
        let service = SpawnService::new(PedBackend(deletes.clone()));
        let owner = service.open().unwrap();
        observe_player(&service, owner, PLAYER);
        let other = service.open().unwrap();
        let now = Instant::now();
        let ped = SpawnRequestV1 { kind: 1, ..request() };
        for index in 1..=4 {
            let who = if index == 4 { other } else { owner };
            let mut ticket = Ticket::new(who, index, ped, now);
            ticket.native = NonZeroU64::new(index);
            if index != 3 || !interrupted {
                ticket.apply_spawn(service.backend.poll(ticket.native.unwrap()).unwrap());
            }
            service.state.lock().unwrap().tickets[index as usize] = Some(ticket);
        }
        if interrupted {
            service.submit(owner, ped).unwrap();
        }
        let unrelated = service.poll(other, SPAWN_POLL_TICKET, 4).unwrap();
        service.close(owner).unwrap();
        if interrupted {
            service.advance(now); // Late completion of the third create.
        }
        for turn in 0..3 {
            let start = now + Duration::from_secs(6 * turn);
            service.advance(start);
            service.advance(start + Duration::from_secs(6));
        }
        assert_eq!(*deletes.lock().unwrap(), [(1, 5000), (2, 5000), (3, 5000)]);
        assert_eq!(service.mailbox_snapshot().unwrap().len(), 1);
        assert_eq!(service.poll(other, SPAWN_POLL_TICKET, 4), Ok(unrelated));
    }
}

#[path = "persistence_tests.rs"]
mod persistence_tests;
