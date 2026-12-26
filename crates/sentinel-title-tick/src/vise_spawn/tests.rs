#![allow(unsafe_code)]

use super::transaction::{
    Cells, ModelLoad, Result, Runtime, SpawnHitBudget,
    TaskCompletion, Transaction, create_args, validate_request,
};
use super::*;
use crate::vise_native::{CallResult, Handle, Native, Status, Vector};
use std::time::{Duration, Instant};

#[test]
fn creator_cells_match_verified_task_wrappers() {
    let position = Vector::new(1.0, -2.0, 3.5);
    let model = 0xFEDC_BA98_7654_3210;
    let (ped, cells) = create_args(SpawnKind::Ped, model, position, -1.5, 43_802);
    assert_eq!(ped, Native::CreatePedAsync);
    assert_eq!(ped.hash(), 0x84FA_C91E_D5FE_7B56);
    assert_eq!(ped.arg_cells(), 14);
    assert_eq!(ped.ret_cells(), 1);
    assert_eq!(
        cells,
        [
            model,
            0xC000_0000_3F80_0000,
            0x4060_0000,
            0xBFC0_0000,
            1,
            0,
            1,
            0,
            0,
            0xFF0F_0403,
            1,
            0,
            0,
            43_802,
        ]
    );
    let (vehicle, cells) = create_args(SpawnKind::Vehicle, model, position, -1.5, 214);
    assert_eq!(vehicle, Native::CreateVehicle);
    assert_eq!(vehicle.hash(), 0xE964_9529_58DE_F7B3);
    assert_eq!(vehicle.arg_cells(), 14);
    assert_eq!(vehicle.ret_cells(), 1);
    assert_eq!(
        cells,
        [
            model,
            0,
            0,
            0xFFFF_FFFF_0000_0000,
            0xC000_0000_3F80_0000,
            0x4060_0000,
            0xBFC0_0000,
            0x10100,
            0,
            0,
            0xBF80_0000_0000_0000,
            0,
            0,
            214,
        ]
    );
}

#[test]
fn absolute_request_validation_checks_model_pose_and_timeout() {
    let position = [1240.0, -512.0, 47.0];
    let tau = std::f32::consts::TAU;
    for (model, position, heading, timeout) in [
        (0, position, 0.0, 1000),
        (1, [f32::NAN, 2.0, 3.0], 0.0, 1000),
        (1, [1.0, 2.0, f32::INFINITY], 0.0, 1000),
        (1, position, f32::NAN, 1000),
        (1, position, f32::NEG_INFINITY, 1000),
        (1, position, tau + 0.01, 1000),
        (1, position, -tau - 0.01, 1000),
        (1, position, 0.0, 0),
        (1, position, 0.0, 60_001),
    ] {
        assert_eq!(validate_request(model, position, heading, timeout), Err(WorldStatusV1::InvalidArgument));
    }
    assert_eq!(validate_request(1, position, -tau, 1), Ok(()));
    assert_eq!(validate_request(u64::MAX, position, tau, 60_000), Ok(()));
}

#[test]
fn unloaded_model_observation_is_bounded_and_never_submits_a_create() {
    let model = 0xFEDC_BA98_7654_3210;
    let mut calls = 0;
    let call = &mut |native, args: &[u64]| {
        assert_eq!(native, Native::HasModelLoaded);
        assert_eq!(args, [model]);
        calls += 1;
        Ok([0, 0])
    };
    let mut load = ModelLoad::default();
    for _ in 0..299 {
        assert_eq!(load.observe(model, call), Ok(false));
    }
    assert_eq!(load.observe(model, call), Err(SpawnFailure::ModelLoadLimit));
    assert_eq!(calls, 300);
}

#[test]
fn native_failure_status_is_precise_and_lane_retirement_is_sticky() {
    let entry = SpawnFailure::Native {
        native: Native::CreateVehicle,
        status: Status::Faulted,
    };
    assert_eq!(entry.status(), WorldStatusV1::Fault);
    assert!(entry.retires_lane());
    assert!(!SpawnFailure::PlayerUnavailable.retires_lane());
}

pub(super) const MODEL: u64 = 0xFEDC_BA98_7654_3210;
pub(super) const TARGET: [f32; 3] = [1024.0, -512.0, 32.0];
pub(super) const HEADING: f32 = -1.5;
const PLAYER: Cells = [8, 80];
const ENTITY: Cells = [12, 120];

pub(super) struct TestRuntime {
    create_cells: Option<[u64; 14]>,
    creator: Option<Native>,
    model_polls: u16,
    model_requests: u16,
    model_not_ready_polls: u16,
    owns_streaming: bool,
    release_calls: u8,
    pin_calls: u8,
    pin_failure: Option<SpawnFailure>,
    unpin_calls: u8,
    delete_calls: u8,
    task_polls: u16,
    task_done: bool,
    task_status: u8,
    task_error: u64,
    exists: bool,
    disowned: bool,
    occupied: bool,
    delete_clears_handle: bool,
    player_handle: Cells,
    entity_handle: Cells,
    entity_model: u64,
    position: [f32; 3],
    health: i32,
    visible: bool,
    alpha: u64,
    failure: Option<(Native, Status)>,
    overrun_after: Option<Native>,
    hit_overran: Option<Native>,
    enforce_spawn_budget: bool,
    spawn_budget: SpawnHitBudget,
    native_elapsed_us: u64,
    slow_native: Option<(Native, u64)>,
    entered_natives: Vec<Native>,
    expire_after: Option<Native>,
    now: Option<Instant>,
    deadline: Option<Instant>,
}

impl Default for TestRuntime {
    fn default() -> Self {
        Self {
            create_cells: None,
            creator: None,
            model_polls: 0,
            model_requests: 0,
            model_not_ready_polls: 0,
            owns_streaming: true,
            release_calls: 0,
            pin_calls: 0,
            pin_failure: None,
            unpin_calls: 0,
            delete_calls: 0,
            task_polls: 0,
            task_done: true,
            task_status: 5,
            task_error: 0,
            exists: true,
            disowned: false,
            occupied: false,
            delete_clears_handle: true,
            player_handle: PLAYER,
            entity_handle: ENTITY,
            entity_model: MODEL,
            position: TARGET,
            health: 99,
            visible: false,
            alpha: 0,
            failure: None,
            overrun_after: None,
            hit_overran: None,
            enforce_spawn_budget: false,
            spawn_budget: SpawnHitBudget::default(),
            native_elapsed_us: 0,
            slow_native: None,
            entered_natives: Vec::new(),
            expire_after: None,
            now: None,
            deadline: None,
        }
    }
}

impl TestRuntime {
    fn begin_hit(&mut self) {
        if self.enforce_spawn_budget {
            self.spawn_budget = SpawnHitBudget::default();
            self.spawn_budget.begin_native_call(Native::GetFrameCount).unwrap();
            self.spawn_budget
                .finish_native_call(Native::GetFrameCount, Some(self.native_elapsed_us), None)
                .unwrap();
        }
    }

    fn call_native(&mut self, native: Native, args: &[u64]) -> Result<Cells> {
        if self.overrun_after == Some(native) {
            self.overrun_after = None;
            self.hit_overran = Some(native);
        }
        let entity = args.starts_with(&self.entity_handle);
        if self.failure.is_some_and(|(entry, _)| entry == native) {
            let (_, status) = self.failure.take().unwrap();
            return Err(SpawnFailure::Native { native, status });
        }
        match native {
            Native::IsModelInCdimage | Native::IsModelValid | Native::IsModelAPed | Native::IsModelAVehicle => {
                assert_eq!(args, [MODEL]);
                Ok([1, 0])
            }
            Native::RequestModel => {
                assert_eq!(args, [MODEL]);
                self.model_requests += 1;
                Ok([0; 2])
            }
            Native::HasModelLoaded => {
                assert_eq!(args, [MODEL]);
                self.model_polls += 1;
                Ok([u64::from(self.model_polls > self.model_not_ready_polls), 0])
            }
            Native::SetModelAsNoLongerNeeded => {
                assert_eq!(args, [MODEL]);
                self.release_calls += 1;
                Ok([0; 2])
            }
            Native::CreatePedAsync | Native::CreateVehicle => {
                assert!(self.creator.replace(native).is_none());
                self.create_cells = Some(args.try_into().unwrap());
                Ok([0x20000, 0])
            }
            Native::PlayerPedId => Ok(self.player_handle),
            Native::DoesEntityExist => {
                assert_eq!(args.len(), 2);
                Ok([u64::from(args == self.player_handle || (entity && self.exists)), 0])
            }
            Native::GetEntityCoords => {
                let [x, y, z] = if entity { self.position } else { [14., 15., 16.] };
                Ok(Vector::new(x, y, z).to_cells())
            }
            Native::GetEntityRotation => Ok(Vector::new(0.0, 0.25, HEADING).to_cells()),
            Native::GetEntityHeading => Ok([if entity { HEADING } else { 0.25 }.to_bits().into(), 0]),
            Native::GetEntitySpeed => Ok([1.0f32.to_bits().into(), 0]),
            Native::DoesEntityBelongToThisScript if self.disowned => Ok([0; 2]),
            Native::IsEntityAPed | Native::IsEntityAVehicle | Native::DoesEntityBelongToThisScript => {
                assert!(entity);
                Ok([1, 0])
            }
            Native::GetEntityModel => {
                assert_eq!(args, self.entity_handle);
                Ok([self.entity_model, 0])
            }
            Native::GetEntityHealth => {
                assert_eq!(args, self.entity_handle);
                Ok([u64::from(self.health as u32), 0])
            }
            Native::SetEntityCoords => {
                assert!(entity && args.len() == 9);
                let v = Vector::from_cells([args[2], args[3]]);
                self.position = [v.x,v.y,v.z];
                Ok([0;2])
            }
            Native::SetEntityVisible => {
                assert!(entity && args[2..] == [1]);
                self.visible = true;
                Ok([0; 2])
            }
            Native::SetEntityAlpha => {
                assert!(entity && args[2..] == [255, 0]);
                self.alpha = args[2];
                Ok([0; 2])
            }
            Native::IsEntityVisible => Ok([self.visible.into(), 0]),
            Native::GetEntityAlpha => Ok([self.alpha, 0]),
            Native::IsPedInAnyVehicle | Native::GetVehicleNumberOfPassengers => {
                Ok([self.occupied.into(), 0])
            }
            Native::GetPedInVehicleSeat => Ok([0; 2]),
            Native::DeletePed | Native::DeleteVehicle => {
                self.delete_calls += 1;
                // A valid handler may clear the argument before disappearance.
                let pointer = args[0] as *mut Handle;
                unsafe {
                    assert_eq!((*pointer).to_cells(), self.entity_handle);
                    if self.delete_clears_handle {
                        pointer.write(Handle::default());
                    }
                }
                Ok([0; 2])
            }
            _ => panic!("Unexpected native {native:?}"),
        }
    }
}

impl Runtime for TestRuntime {
    fn check_creator(&self, _: SpawnKind) -> Result<()> {
        Ok(())
    }

    fn owns_streaming_requests(&self) -> bool {
        self.owns_streaming
    }

    fn find_token(&mut self, _: SpawnKind) -> Result<Option<u32>> {
        Ok(Some(43802))
    }

    fn check_token(&mut self, _: SpawnKind, token: u32) -> Result<()> {
        assert_eq!(token, 43802);
        Ok(())
    }

    fn call(&mut self, native: Native, args: &[u64]) -> Result<Cells> {
        self.checkpoint()?;
        if self.enforce_spawn_budget {
            self.spawn_budget.begin_native_call(native)?;
        }
        self.entered_natives.push(native);
        let result = self.call_native(native, args);
        if self.expire_after == Some(native) {
            self.expire_after = None;
            self.now = self.deadline;
        }
        let result = result?;
        if self.enforce_spawn_budget {
            let elapsed_us = self
                .slow_native
                .filter(|(slow, _)| *slow == native)
                .map_or(self.native_elapsed_us, |(_, elapsed)| elapsed);
            self.spawn_budget.finish_native_call(native, Some(elapsed_us), None)?;
        }
        Ok(result)
    }

    fn pin_task(&mut self, task: u64, holder: &mut [u64; 4]) -> Result<()> {
        assert_eq!(task, 0x20000);
        self.pin_calls += 1;
        holder[0] = 0x8000_0002;
        if let Some(error) = self.pin_failure.take() {
            return Err(error);
        }
        Ok(())
    }

    fn task_result(&mut self, holder: &[u64; 4]) -> Result<Option<TaskCompletion>> {
        if holder[0] != 0x8000_0002 {
            return Err(SpawnFailure::TaskIdentityMismatch);
        }
        self.task_polls += 1;
        Ok(self.task_done.then_some(TaskCompletion {
            status: self.task_status,
            error: self.task_error,
            handle: Handle::from_cells(self.entity_handle),
        }))
    }

    fn unpin_task(&mut self, holder: &mut [u64; 4]) -> Result<()> {
        assert_ne!(holder[0], 0);
        self.unpin_calls += 1;
        *holder = [0; 4];
        Ok(())
    }

    fn set_entry_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    fn checkpoint(&self) -> Result<()> {
        if let Some(native) = self.hit_overran {
            Err(over_budget(native))
        } else if let Err(error) = self.spawn_budget.checkpoint() {
            Err(error)
        } else if self.now.zip(self.deadline).is_some_and(|(now, deadline)| now >= deadline) {
            Err(SpawnFailure::DeadlineExpired)
        } else {
            Ok(())
        }
    }
}

fn transaction(kind: SpawnKind, now: Instant) -> Transaction {
    Transaction::new(SpawnTicket::from_raw(1), kind, MODEL, TARGET, HEADING, 1_000, now)
}

fn over_budget(native: Native) -> SpawnFailure {
    SpawnFailure::SpawnBudgetExceeded { native, elapsed_us: Some(4_001) }
}

pub(super) fn advance(transaction: &mut Transaction, runtime: &mut TestRuntime, now: Instant, frames: std::ops::Range<u32>) {
    for frame in frames {
        runtime.begin_hit();
        transaction.advance(frame, now, runtime).unwrap();
    }
}

fn advance_hit(
    transaction: &mut Transaction,
    runtime: &mut TestRuntime,
    frame: u32,
    now: Instant,
) -> Result<()> {
    runtime.begin_hit();
    transaction.advance(frame, now, runtime)
}

fn advance_to_create(transaction: &mut Transaction, runtime: &mut TestRuntime, now: Instant) {
    advance(transaction, runtime, now, 1..5);
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn paired_models_share_one_budget_then_create_on_separate_frames() {
    let now = Instant::now();
    let mut ped = transaction(SpawnKind::Ped, now);
    let mut vehicle = transaction(SpawnKind::Vehicle, now);
    let mut rt = TestRuntime { enforce_spawn_budget: true, native_elapsed_us: 641, ..Default::default() };
    rt.begin_hit();
    ped.advance_owned(1, now, &mut rt).unwrap();
    vehicle.advance_owned(1, now, &mut rt).unwrap();
    assert_eq!((rt.model_requests, rt.spawn_budget.calls(), rt.creator), (2, 9, None));
    ped.advance_owned(1, now, &mut rt).unwrap();
    assert_eq!(rt.creator, None);
    rt.begin_hit();
    ped.advance_owned(2, now, &mut rt).unwrap();
    assert_eq!(rt.creator.take(), Some(Native::CreatePedAsync));
    rt.begin_hit();
    vehicle.advance_owned(3, now, &mut rt).unwrap();
    assert_eq!(rt.creator, Some(Native::CreateVehicle));
    assert!(ped.receipt.entity.is_none() && vehicle.receipt.entity.is_none());
}

#[test]
fn transaction_places_both_creators_at_the_requested_pose() {
    for (kind, creator, coordinate_cell) in [
        (SpawnKind::Ped, Native::CreatePedAsync, 1),
        (SpawnKind::Vehicle, Native::CreateVehicle, 4),
    ] {
        let now = Instant::now();
        let mut transaction = transaction(kind, now);
        let mut runtime = TestRuntime::default();
        advance(&mut transaction, &mut runtime, now, 1..10);

        assert_eq!(runtime.creator, Some(creator));
        let cells = runtime.create_cells.unwrap();
        assert_eq!(&cells[coordinate_cell..coordinate_cell + 3], &[0xC400_0000_4480_0000, 0x4200_0000, 0xBFC0_0000]);
        assert_eq!(transaction.receipt.status, WorldStatusV1::Ok);
        let player = transaction.receipt.player.unwrap();
        assert_eq!(player.position, [14., 15., 16.]);
        assert_eq!(player.heading_radians, 0.25);
        let entity = transaction.receipt.entity.unwrap();
        assert_eq!((entity.position, entity.heading_radians), (TARGET, HEADING));
        assert_eq!((runtime.pin_calls, runtime.unpin_calls, runtime.release_calls), (1, 1, 1));
    }
}

#[test]
fn creator_enters_on_its_first_spawn_hit_with_a_fresh_native_allowance() {
    for (kind, creator) in [(SpawnKind::Ped, Native::CreatePedAsync), (SpawnKind::Vehicle, Native::CreateVehicle)] {
        let now = Instant::now();
        let mut tx = transaction(kind, now);
        let mut runtime = TestRuntime {
            enforce_spawn_budget: true,
            native_elapsed_us: 641,
            slow_native: Some((creator, 3_500)),
            ..TestRuntime::default()
        };
        advance_to_create(&mut tx, &mut runtime, now);

        assert_eq!(advance_hit(&mut tx, &mut runtime, 5, now), Ok(()));

        assert_eq!(runtime.creator, Some(creator));
        assert_eq!(runtime.pin_calls, 1);
        assert!(tx.receipt.may_have_started);
        assert_eq!(runtime.spawn_budget.calls(), 7);
    }
}

#[test]
fn model_request_is_charged_once_while_readiness_spans_multiple_hits() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut runtime = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        model_not_ready_polls: 3,
        slow_native: Some((Native::RequestModel, 3_500)),
        ..TestRuntime::default()
    };

    advance(&mut tx, &mut runtime, now, 1..4);
    assert_eq!((runtime.model_requests, runtime.model_polls), (1, 0));
    for frame in 4..8 {
        advance_hit(&mut tx, &mut runtime, frame, now).unwrap();
        assert_eq!(runtime.model_requests, 1);
        assert_eq!(runtime.model_polls, (frame - 3) as u16);
        assert_eq!(runtime.spawn_budget.calls(), 2);
        assert!(runtime.creator.is_none());
    }
    advance(&mut tx, &mut runtime, now, 8..12);

    assert_eq!(runtime.model_requests, 1);
    assert_eq!(runtime.model_polls, 5);
    assert_eq!(runtime.creator, Some(Native::CreateVehicle));
    assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
}

#[test]
fn stationary_vehicle_refresh_and_removal_balance_only_acquired_holds() {
    for owns_streaming in [false, true] {
        let now = Instant::now();
        let mut tx = transaction(SpawnKind::Vehicle, now);
        let mut world = TestRuntime { owns_streaming, ..Default::default() };
        advance(&mut tx, &mut world, now, 1..10);
        assert_eq!(world.creator, Some(Native::CreateVehicle));
        assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
        for frame in 10..12 {
            let at = now + Duration::from_millis(u64::from(frame) * 20);
            assert_eq!(tx.request_refresh(at), WorldStatusV1::NotReady);
            let start = world.entered_natives.len();
            advance_hit(&mut tx, &mut world, frame, at).unwrap();
            let reads = &world.entered_natives[start..];
            for call in [Native::DoesEntityExist, Native::GetEntityModel, Native::GetEntityCoords] {
                assert!(reads.contains(&call), "missing {call:?} in {reads:?}");
            }
            let sample = tx.poll_refresh(at).unwrap();
            assert_eq!(sample.epoch, u64::from(frame - 9));
            assert_eq!((sample.entity.handle, sample.entity.model, sample.entity.position), (ENTITY, MODEL, TARGET));
        }
        let end = now + Duration::from_millis(250);
        assert_eq!(tx.request_delete(end), WorldStatusV1::NotReady);
        advance(&mut tx, &mut world, end, 12..14);
        assert_eq!(tx.request_delete(end), WorldStatusV1::NotReady);
        assert!(tx.receipt.retained);
        world.exists = false;
        let start = world.entered_natives.len();
        advance(&mut tx, &mut world, end, 14..16);
        assert!(world.entered_natives[start..].contains(&Native::DoesEntityExist));
        assert_eq!(tx.request_delete(end), WorldStatusV1::Ok);
        assert!(!tx.receipt.retained);
        assert_eq!(world.delete_calls, 1);
        assert_eq!(world.model_requests, u16::from(owns_streaming));
        assert_eq!(world.release_calls, u8::from(owns_streaming));
    }
}

#[test]
fn vehicle_readiness_loss_before_unload_or_timeout_clears_ready() {
    for owns_streaming in [false, true] {
        for cancel in [false, true] {
            let now = Instant::now();
            let mut tx = transaction(SpawnKind::Vehicle, now);
            let mut world = TestRuntime { owns_streaming, ..Default::default() };
            advance_to_create(&mut tx, &mut world, now);
            world.model_not_ready_polls = 20;
            advance(&mut tx, &mut world, now, 5..7);
            let end = now + Duration::from_millis(if cancel { 300 } else { 1000 });
            if cancel {
                tx.cancel(end);
                tx.cancel(end);
            } else {
                tx.expire(end);
            }
            advance(&mut tx, &mut world, end, 7..11);
            assert_eq!(world.creator, None);
            assert_eq!(world.release_calls, u8::from(owns_streaming));
            assert_eq!(tx.release_status(), WorldStatusV1::Ok);
            let mut out = Vec::new();
            tx.take_records(end).unwrap().write(&mut out, "mock").unwrap();
            let log = String::from_utf8(out).unwrap();
            let result = if cancel { "cancelled" } else { "timeout" };
            assert!(log.contains(&format!(r#""result":"{result}""#)), "{log}");
            assert!(log.contains(if cancel { r#""elapsed_ms":300,"# } else { r#""elapsed_ms":1000,"# }));
            assert!(log.contains(r#""readiness_polls":3,"#));
            assert!(tx.take_records(end).is_none());
        }
    }
}

#[test]
fn borrowed_model_readiness_never_requests_or_releases_the_script_hold() {
    for never_ready in [false, true] {
        let now = Instant::now();
        let mut tx = transaction(SpawnKind::Vehicle, now);
        let mut runtime = TestRuntime {
            owns_streaming: false,
            model_not_ready_polls: if never_ready { u16::MAX } else { 3 },
            enforce_spawn_budget: true,
            native_elapsed_us: 641,
            ..TestRuntime::default()
        };
        for frame in 1..310 {
            let result = advance_hit(&mut tx, &mut runtime, frame, now);
            if let Err(error) = result {
                assert!(never_ready);
                assert_eq!(error, SpawnFailure::ModelLoadLimit);
            }
        }
        assert_eq!((runtime.model_requests, runtime.release_calls), (0, 0));
        if never_ready {
            assert_eq!(runtime.model_polls, 300);
            assert_eq!(runtime.creator, None);
            assert!(!tx.receipt.may_have_started);
        } else {
            assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
            assert_eq!(runtime.model_polls, 5);
        }
    }
}

#[test]
fn slow_native_refuses_with_the_distinct_spawn_budget_status() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut runtime = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        ..TestRuntime::default()
    };
    advance_to_create(&mut tx, &mut runtime, now);
    runtime.slow_native = Some((Native::HasModelLoaded, 2_000));
    let refusal = SpawnFailure::SpawnBudgetExceeded {
        native: Native::HasModelLoaded,
        elapsed_us: Some(2_000),
    };

    assert_eq!(
        advance_hit(&mut tx, &mut runtime, 5, now),
        Err(refusal),
    );

    assert_eq!(tx.receipt.failure, Some(refusal));
    assert_eq!(tx.receipt.status, WorldStatusV1::SpawnBudgetExceeded);
    assert!(!runtime.entered_natives.contains(&Native::CreatePedAsync));
}

#[test]
fn slow_native_qpc_delta_is_attributed_to_the_invoked_native() {
    use std::cell::Cell;

    let ticks = Cell::new(1_000);
    let mut budget = SpawnHitBudget::with_clock(Some((1_000, 1_000_000)));
    let error = budget.invoke(
        Native::HasModelLoaded,
        || Some((ticks.get(), 1_000_000)),
        || {
            ticks.set(3_000);
            CallResult { status: Status::Ok, ret: [1, 0] }
        },
    ).unwrap_err();

    assert_eq!(error, SpawnFailure::SpawnBudgetExceeded {
        native: Native::HasModelLoaded,
        elapsed_us: Some(2_000),
    });
    assert_eq!(budget.calls(), 1);
}

#[test]
fn cumulative_hit_ceiling_does_not_charge_the_last_native() {
    let mut budget = SpawnHitBudget::with_clock(Some((0, 1_000_000)));
    let mut elapsed = 0;

    for native_elapsed in [1_999; 8] {
        budget.begin_native_call(Native::HasModelLoaded).unwrap();
        elapsed += native_elapsed;
        budget
            .finish_native_call(Native::HasModelLoaded, Some(native_elapsed), Some(elapsed))
            .unwrap();
    }

    budget.begin_native_call(Native::HasModelLoaded).unwrap();
    elapsed += 9;
    assert_eq!(
        budget.finish_native_call(Native::HasModelLoaded, Some(9), Some(elapsed)),
        Err(SpawnFailure::HitBudgetExceeded { elapsed_us: 16_001 })
    );
}

#[test]
fn stalled_hit_before_dispatch_never_claims_creator_entry() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut budget = SpawnHitBudget::with_clock(Some((1, 1_000_000)));
    let error = budget.invoke(
        Native::GetFrameCount,
        || Some((66_476, 1_000_000)),
        || panic!("frame lookup entered on an expired hit"),
    ).unwrap_err();
    assert_eq!(error, SpawnFailure::HitBudgetExceeded { elapsed_us: 66_475 });
    assert_eq!(budget.calls(), 0);
    tx.fail_hit(error, now);

    assert_eq!(tx.receipt.status, WorldStatusV1::StalledHit);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::StalledHit { elapsed_us: 66_475 }));
    assert!(!tx.receipt.may_have_started);
    assert!(!tx.receipt.retained);
    assert!(!tx.pending());
}

#[test]
fn hit_wall_clock_ceiling_includes_non_native_work_without_native_attribution() {
    let mut budget = SpawnHitBudget::with_clock(Some((0, 1_000_000)));
    budget.begin_native_call(Native::GetEntityHealth).unwrap();

    assert_eq!(
        budget.finish_native_call(Native::GetEntityHealth, Some(641), Some(16_001)),
        Err(SpawnFailure::HitBudgetExceeded { elapsed_us: 16_001 })
    );
}

#[test]
fn call_ceiling_refuses_before_creator_entry_and_keeps_started_false() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut runtime = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        ..TestRuntime::default()
    };
    advance_to_create(&mut tx, &mut runtime, now);
    runtime.begin_hit();
    for _ in 0..5 {
        runtime.spawn_budget.begin_native_call(Native::GetFrameCount).unwrap();
    }
    let refusal = SpawnFailure::SpawnBudgetExceeded { native: Native::CreatePedAsync, elapsed_us: None };

    assert_eq!(
        tx.advance(5, now, &mut runtime),
        Err(refusal),
    );

    assert_eq!(tx.receipt.failure, Some(refusal));
    assert_eq!(tx.receipt.status, WorldStatusV1::SpawnBudgetExceeded);
    assert!(!tx.receipt.may_have_started);
    assert!(!runtime.entered_natives.contains(&Native::CreatePedAsync));
}

#[test]
fn dispatch_ceiling_allows_eleven_fast_calls_then_refuses_before_the_twelfth() {
    let mut budget = SpawnHitBudget::with_clock(Some((1, 1_000_000)));
    for index in 1..=11 {
        budget.begin_native_call(Native::HasModelLoaded).unwrap();
        budget.finish_native_call(Native::HasModelLoaded, Some(100), Some(index * 100)).unwrap();
    }
    assert_eq!(budget.calls(), 11);
    assert_eq!(budget.begin_native_call(Native::CreateVehicle), Err(SpawnFailure::SpawnBudgetExceeded {
        native: Native::CreateVehicle, elapsed_us: None,
    }));
    assert_eq!(budget.calls(), 11);
}

#[test]
fn fresh_hit_ignores_the_wait_between_hits() {
    use std::cell::Cell;

    let mut previous = SpawnHitBudget::with_clock(Some((1, 1_000_000)));
    let ticks = Cell::new(1_000);
    let clock = || Some((ticks.get(), 1_000_000));
    let call = || {
        ticks.set(ticks.get() + 641);
        CallResult { status: Status::Ok, ret: [42, 0] }
    };
    assert_eq!(previous.invoke(Native::GetFrameCount, clock, call), Ok([42, 0]));

    let mut next = SpawnHitBudget::with_clock(Some((5_000_001, 1_000_000)));
    ticks.set(5_000_101);
    assert_eq!(next.invoke(Native::GetFrameCount, clock, call), Ok([42, 0]));
    assert_eq!(next.calls(), 1);
}

#[test]
fn readback_budget_refusal_does_not_retry_the_native_on_a_later_hit() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut runtime = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut runtime, now, 1..7);
    runtime.slow_native = Some((Native::DoesEntityExist, 4_001));
    let refusal = over_budget(Native::DoesEntityExist);

    assert_eq!(
        advance_hit(&mut tx, &mut runtime, 7, now),
        Err(refusal),
    );
    let entered_before_later_hit = runtime
        .entered_natives
        .iter()
        .filter(|&&native| native == Native::DoesEntityExist)
        .count();
    runtime.slow_native = None;

    advance_hit(&mut tx, &mut runtime, 8, now).unwrap();

    let entered_after_later_hit = runtime
        .entered_natives
        .iter()
        .filter(|&&native| native == Native::DoesEntityExist)
        .count();
    assert_eq!(entered_after_later_hit, entered_before_later_hit);
    assert_eq!(tx.receipt.failure, Some(refusal));
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn relative_timeout_or_cancel_drain_never_publishes_a_late_success() {
    for cancel in [false, true] {
        let now = Instant::now();
        let mut tx = Transaction::new_relative(
            SpawnTicket::from_raw(1),
            SpawnKind::Vehicle,
            MODEL,
            [0.; 3],
            2_000,
            now,
        );
        let mut runtime = TestRuntime { task_done: false, ..TestRuntime::default() };
        advance(&mut tx, &mut runtime, now, 1..7);
        assert!(tx.receipt.may_have_started);

        let stopped_at = now + if cancel {
            Duration::from_millis(1)
        } else {
            Duration::from_secs(3)
        };
        if cancel {
            tx.cancel(stopped_at);
        } else {
            tx.expire(stopped_at);
        }
        let stopped_status = tx.receipt.status;
        assert_ne!(stopped_status, WorldStatusV1::NotReady);
        let player_coordinate_reads = runtime
            .entered_natives
            .iter()
            .filter(|&&native| native == Native::GetEntityCoords)
            .count();

        runtime.task_done = true;
        assert_eq!(advance_hit(&mut tx, &mut runtime, 7, stopped_at), Ok(()));
        assert_eq!(tx.receipt.status, stopped_status);
        assert!(tx.receipt.entity.is_none());
        assert_eq!(tx.receipt.delete, None);
        assert_eq!(
            runtime
                .entered_natives
                .iter()
                .filter(|&&native| native == Native::GetEntityCoords)
                .count(),
            player_coordinate_reads,
            "a terminal task drain must not start entity readback"
        );
    }
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn relative_budget_drain_does_not_repoll_a_task_after_rejection() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(
        SpawnTicket::from_raw(1),
        SpawnKind::Vehicle,
        MODEL,
        [0.; 3],
        2_000,
        now,
    );
    let mut runtime = TestRuntime {
        task_done: false,
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        slow_native: Some((Native::CreateVehicle, 4_001)),
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut runtime, now, 1..5);
    let refusal = over_budget(Native::CreateVehicle);
    assert_eq!(advance_hit(&mut tx, &mut runtime, 5, now), Err(refusal));
    assert!(tx.receipt.may_have_started && tx.receipt.retained);

    runtime.slow_native = None;
    runtime.task_done = true;
    runtime.task_status = 6;
    runtime.task_error = 1;
    assert_eq!(
        advance_hit(&mut tx, &mut runtime, 6, now),
        Err(SpawnFailure::TaskRejected { status: 6, error: 1 })
    );
    assert_eq!(tx.receipt.status, WorldStatusV1::SpawnBudgetExceeded);
    assert!(tx.receipt.retained);
    assert!(tx.receipt.entity.is_none());
    assert!(!tx.pending());

    let task_polls = runtime.task_polls;
    assert_eq!(advance_hit(&mut tx, &mut runtime, 7, now), Ok(()));
    assert_eq!(runtime.task_polls, task_polls);
    assert_eq!(tx.receipt.status, WorldStatusV1::SpawnBudgetExceeded);
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn relative_task_poll_cap_includes_the_observations_before_cancellation() {
    for cancel in [false, true] {
        let now = Instant::now();
        let mut tx = Transaction::new_relative(
            SpawnTicket::from_raw(1), SpawnKind::Vehicle, MODEL, [0.; 3], 2_000, now,
        );
        let mut runtime = TestRuntime { task_done: false, ..TestRuntime::default() };
        advance(&mut tx, &mut runtime, now, 1..605);
        assert_eq!(runtime.task_polls, 599);
        if cancel {
            tx.cancel(now);
        }

        assert_eq!(tx.advance(605, now, &mut runtime), Err(SpawnFailure::TaskWaitLimit));
        assert_eq!(tx.receipt.failure, Some(if cancel {
            SpawnFailure::Cancelled
        } else {
            SpawnFailure::TaskWaitLimit
        }));
        advance(&mut tx, &mut runtime, now, 606..609);
        assert_eq!((runtime.task_polls, runtime.pin_calls, runtime.unpin_calls), (600, 1, 0));
        assert!(tx.receipt.may_have_started && tx.receipt.retained);
        assert!(!tx.pending());
    }
}

#[test]
fn over_budget_delete_keeps_its_status_when_the_handle_is_not_cleared() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut runtime = TestRuntime {
        delete_clears_handle: false,
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        slow_native: Some((Native::DeleteVehicle, 2_000)),
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut runtime, now, 1..9);
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    let refusal = SpawnFailure::SpawnBudgetExceeded {
        native: Native::DeleteVehicle,
        elapsed_us: Some(2_000),
    };

    assert_eq!(advance_hit(&mut tx, &mut runtime, 9, now), Err(refusal));
    let delete = tx.receipt.delete.unwrap();
    assert_eq!(delete.failure, Some(refusal));
    assert!(delete.may_have_started && delete.retained);
    assert_eq!(tx.request_delete(now), WorldStatusV1::SpawnBudgetExceeded);
    advance(&mut tx, &mut runtime, now, 10..12);
    assert_eq!(runtime.delete_calls, 1);
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn f11_invalid_or_player_task_handle_never_authorizes_cleanup() {
    for handle in [[0, 0], [0, 120], PLAYER] {
        let now = Instant::now();
        let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Ped, MODEL, [-2., 0., 0.], 60_000, now);
        let mut rt = TestRuntime { entity_handle: handle, owns_streaming: false, ..Default::default() };
        for frame in 1..=10 {
            let _ = tx.advance_owned(frame, now, &mut rt);
        }
        assert_eq!(tx.receipt.failure, Some(SpawnFailure::InvalidHandle));
        assert!(tx.receipt.entity.is_none() && tx.receipt.retained);
        assert_eq!((rt.pin_calls, rt.unpin_calls, rt.delete_calls), (1, 1, 0));
    }
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn f11_owned_ped_requests_once_and_waits_for_independent_readback() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Ped, MODEL, [-2., 0., 0.], 60_000, now);
    let mut rt = TestRuntime {
        owns_streaming: false, model_not_ready_polls: 1, task_done: false,
        position: [12.25, 15., 16.], enforce_spawn_budget: true, native_elapsed_us: 641,
        ..Default::default()
    };
    for frame in [1, 1, 2, 3, 3, 4, 5, 6, 7, 8] {
        rt.begin_hit();
        rt.task_done = frame >= 5;
        tx.advance_owned(frame, now, &mut rt).unwrap();
        assert_eq!(rt.model_requests, 1, "missing or repeated streaming request");
        assert_eq!(rt.pin_calls, u8::from(frame >= 3));
        assert_eq!(rt.unpin_calls, u8::from(frame >= 5));
        assert_eq!(tx.receipt.entity.is_some(), frame == 8);
    }
    assert_eq!(rt.creator, Some(Native::CreatePedAsync));
    assert_eq!(tx.receipt.requested_position, [12., 15., 16.]);
    let entity = tx.receipt.entity.unwrap();
    assert_eq!((entity.handle, entity.position, entity.model), (ENTITY, [12.25, 15., 16.], MODEL));
    assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    for frame in 9..=11 {
        rt.begin_hit();
        rt.exists = frame < 11;
        tx.advance_owned(frame, now, &mut rt).unwrap();
        assert_eq!(tx.receipt.delete.unwrap().status == WorldStatusV1::Ok, frame == 11);
    }
    assert_eq!((rt.delete_calls, rt.release_calls, rt.unpin_calls), (1, 0, 1));
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn offset_spawn_publishes_the_creation_hit_pose_and_verifies_ped_visibility() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Ped, MODEL, [1., -2., 3.], 2_000, now);
    let mut runtime = TestRuntime {
        position: [15., 13., 19.],
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut runtime, now, 1..8);
    assert_eq!(tx.receipt.status, WorldStatusV1::NotReady);
    assert!(tx.receipt.entity.is_none() && !tx.receipt.retained);

    advance(&mut tx, &mut runtime, now, 8..9);
    assert!(runtime.visible && runtime.alpha == 255);
    assert!(tx.receipt.entity.is_none());
    advance(&mut tx, &mut runtime, now, 9..10);
    assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
    assert_eq!(tx.receipt.entity.unwrap().position, [15., 13., 19.]);
    assert_eq!(tx.receipt.requested_position, [15., 13., 19.]);
    assert_eq!(tx.receipt.requested_heading_radians, 0.25);
    assert_eq!(&runtime.create_cells.unwrap()[1..4], &[0x4150_0000_4170_0000, 0x4198_0000, 0x3E80_0000]);
    assert_eq!(runtime.spawn_budget.calls(), 10);
    assert_eq!((runtime.model_requests, runtime.release_calls), (0, 0));
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn offset_spawn_budget_failure_keeps_unpublished_entity_and_finishes() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Vehicle, MODEL, [0.; 3], 2_000, now);
    let mut runtime = TestRuntime { position: [14., 15., 16.], ..TestRuntime::default() };
    advance(&mut tx, &mut runtime, now, 1..7);
    runtime.overrun_after = Some(Native::GetEntityHealth);

    assert_eq!(tx.advance(7, now, &mut runtime), Err(over_budget(Native::GetEntityHealth)));
    assert!(tx.receipt.may_have_started && tx.receipt.retained);
    assert!(tx.receipt.entity.is_none());
    assert_eq!(tx.receipt.delete.unwrap().status, WorldStatusV1::NotReady);
    assert!(tx.pending());
    assert_eq!(tx.release_status(), WorldStatusV1::NotReady);
    assert_eq!(runtime.delete_calls, 0);
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn retirement_marks_a_completed_offset_spawn_with_a_live_entity_retained() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Vehicle, MODEL, [0.; 3], 2_000, now);
    let mut runtime = TestRuntime { position: [14., 15., 16.], ..TestRuntime::default() };
    advance(&mut tx, &mut runtime, now, 1..8);
    let completed = tx.receipt;
    assert_eq!(completed.status, WorldStatusV1::Ok);
    assert!(!completed.retained);
    assert_eq!(tx.release_status(), WorldStatusV1::BadState);

    tx.stop(SpawnFailure::LaneRetired, now);

    assert_eq!(tx.receipt, SpawnReceipt { retained: true, ..completed });
    assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    assert_eq!(runtime.delete_calls, 0);
}

#[test]
fn high_word_only_player_and_entity_handles_survive_readback_and_delete() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime {
        player_handle: [0, 80],
        entity_handle: [0, 120],
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut native, now, 1..10);
    assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
    assert_eq!(tx.receipt.player.unwrap().handle, [0, 80]);
    assert_eq!(tx.receipt.entity.unwrap().handle, [0, 120]);
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    advance(&mut tx, &mut native, now, 10..11);
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    native.exists = false;
    advance(&mut tx, &mut native, now, 11..12);
    assert_eq!(tx.request_delete(now), WorldStatusV1::Ok);
}

#[test]
fn refresh_reads_movement_and_health_on_a_later_frame() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..9);
    let creation = tx.receipt.entity.unwrap();

    assert_eq!(tx.poll_refresh(now), Err(WorldStatusV1::NotReady));
    assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
    tx.advance(8, now, &mut native).unwrap();
    assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
    assert_eq!(tx.poll_refresh(now), Err(WorldStatusV1::NotReady));

    native.position = [1050.0, -485.0, 34.0];
    native.health = 47;
    tx.advance(9, now, &mut native).unwrap();
    assert_eq!(tx.request_refresh(now), WorldStatusV1::Ok);
    assert_eq!(
        tx.poll_refresh(now),
        Ok(SpawnObservation {
            epoch: 1,
            entity: SpawnEntity {
                handle: ENTITY,
                position: [1050.0, -485.0, 34.0],
                heading_radians: HEADING,
                health: 47,
                model: MODEL,
            },
        }),
    );
    assert_eq!(tx.receipt.entity, Some(creation));
    assert_eq!(tx.poll_refresh(now), Err(WorldStatusV1::NotReady));
}

#[test]
fn refresh_rejects_replaced_or_missing_entities_without_replaying_the_last_result() {
    for (handle, model, exists, failure, status) in [
        (
            [ENTITY[0], ENTITY[1] + 1],
            MODEL,
            true,
            SpawnFailure::EntityMissing,
            WorldStatusV1::NotFound,
        ),
        (
            ENTITY,
            MODEL ^ (1 << 32),
            true,
            SpawnFailure::ModelMismatch,
            WorldStatusV1::Fault,
        ),
        (
            ENTITY,
            MODEL,
            false,
            SpawnFailure::EntityMissing,
            WorldStatusV1::NotFound,
        ),
    ] {
        let now = Instant::now();
        let mut tx = transaction(SpawnKind::Ped, now);
        let mut native = TestRuntime::default();
        advance(&mut tx, &mut native, now, 1..9);

        assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
        tx.advance(9, now, &mut native).unwrap();
        assert_eq!(tx.poll_refresh(now).unwrap().entity.handle, ENTITY);

        native.entity_handle = handle;
        native.entity_model = model;
        native.exists = exists;
        assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
        assert_eq!(tx.poll_refresh(now), Err(WorldStatusV1::NotReady));
        assert_eq!(tx.advance(10, now, &mut native), Err(failure));
        assert_eq!(tx.poll_refresh(now), Err(status));
        assert_eq!(tx.poll_refresh(now), Err(WorldStatusV1::NotReady));
    }
}

#[test]
fn cancel_before_create_releases_model_and_is_idempotent() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..4);
    tx.cancel(now);
    tx.cancel(now);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::Cancelled));
    assert!(!tx.receipt.may_have_started);
    assert_eq!(tx.request_delete(now), WorldStatusV1::BadState);
    advance(&mut tx, &mut native, now, 4..10);
    assert_eq!(native.creator, None);
    assert_eq!(native.release_calls, 1);
    assert!(!tx.receipt.retained);
}

#[test]
fn late_cancel_drains_the_pinned_task_and_verifies_delete_once() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..6);
    tx.cancel(now);
    tx.cancel(now);
    assert!(tx.receipt.may_have_started && tx.receipt.retained);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::Cancelled));
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    advance(&mut tx, &mut native, now, 6..12);
    assert_eq!((native.unpin_calls, native.release_calls, native.delete_calls), (1, 1, 1));
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    native.exists = false;
    advance(&mut tx, &mut native, now, 12..13);
    assert_eq!(tx.request_delete(now), WorldStatusV1::Ok);
    tx.cancel(now);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::Cancelled));
    assert_eq!(native.delete_calls, 1);
    assert!(!tx.receipt.retained);
}

#[test]
fn ownership_late_task_failure_releases_only_proven_resources() {
    for handle in [[0, 0], ENTITY] {
        let now = Instant::now();
        let mut tx = transaction(SpawnKind::Vehicle, now);
        let mut native = TestRuntime { task_done: false, ..TestRuntime::default() };
        advance(&mut tx, &mut native, now, 1..6);
        tx.cancel(now);
        native.task_done = true;
        native.task_status = 4;
        native.task_error = 1;
        native.entity_handle = handle;
        assert_eq!(advance_hit(&mut tx, &mut native, 6, now),
            Err(SpawnFailure::TaskRejected { status: 4, error: 1 }));
        advance(&mut tx, &mut native, now, 7..15);
        tx.cancel(now);
        assert_eq!(tx.receipt.failure, Some(SpawnFailure::Cancelled));
        assert_eq!((native.pin_calls, native.unpin_calls, native.release_calls), (1, 1, 1));
        assert_eq!(native.delete_calls, 0, "failed tasks provide no independent owned identity");
        assert!(tx.receipt.entity.is_none());
        assert_eq!(tx.receipt.retained, handle != [0, 0]);
        assert_eq!(tx.release_status(), if handle == [0, 0] { WorldStatusV1::Ok } else { WorldStatusV1::Fault });
    }
}

#[test]
fn ownership_cancel_late_success_preserves_borrowed_model_hold() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime { owns_streaming: false, task_done: false, ..TestRuntime::default() };
    advance(&mut tx, &mut native, now, 1..6);
    tx.cancel(now);
    native.task_done = true;
    advance(&mut tx, &mut native, now, 6..15);
    native.exists = false;
    advance(&mut tx, &mut native, now, 15..18);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::Cancelled));
    assert_eq!((native.model_requests, native.release_calls), (0, 0));
    assert_eq!((native.pin_calls, native.unpin_calls, native.delete_calls), (1, 1, 1));
    assert_eq!(tx.release_status(), WorldStatusV1::Ok);
}

#[test]
fn ownership_retirement_before_completion_keeps_pinned_task_unknown() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime { task_done: false, ..TestRuntime::default() };
    advance(&mut tx, &mut native, now, 1..6);
    tx.stop(SpawnFailure::LaneRetired, now);
    tx.stop(SpawnFailure::LaneRetired, now);
    native.task_done = true;
    advance(&mut tx, &mut native, now, 6..15);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::LaneRetired));
    assert!(tx.receipt.retained && tx.receipt.may_have_started);
    assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    assert_eq!((native.pin_calls, native.unpin_calls, native.release_calls, native.delete_calls), (1, 0, 0, 0));
}

#[test]
fn occupied_delete_can_be_retried_on_a_later_frame() {
    for kind in [SpawnKind::Ped, SpawnKind::Vehicle] {
        let now = Instant::now();
        let mut tx = transaction(kind, now);
        let mut native = TestRuntime { occupied: true, ..TestRuntime::default() };
        advance(&mut tx, &mut native, now, 1..9);

        assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
        assert_eq!(tx.advance(9, now, &mut native), Err(SpawnFailure::EntityOccupied));
        let refusal = tx.receipt.delete.unwrap();
        assert_eq!(refusal.failure, Some(SpawnFailure::EntityOccupied));
        assert!(!refusal.may_have_started);
        assert_eq!(tx.release_status(), WorldStatusV1::Fault);
        assert_eq!(native.delete_calls, 0);

        native.occupied = false;
        assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
        advance(&mut tx, &mut native, now, 9..10);
        assert_eq!(native.delete_calls, 0);
        advance(&mut tx, &mut native, now, 10..11);
        assert_eq!(native.delete_calls, 1);
        assert_eq!(tx.release_status(), WorldStatusV1::NotReady);

        native.exists = false;
        advance(&mut tx, &mut native, now, 11..12);
        assert_eq!(tx.request_delete(now), WorldStatusV1::Ok);
        assert_eq!(tx.release_status(), WorldStatusV1::Ok);
        assert!(tx.receipt.delete.unwrap().may_have_started);
        assert_eq!(native.delete_calls, 1);
    }
}

#[test]
fn over_budget_delete_check_refuses_without_starting_or_retrying() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..9);
    let creation = tx.receipt.entity;
    native.exists = false;

    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    native.overrun_after = Some(Native::DoesEntityExist);
    let refusal = over_budget(Native::DoesEntityExist);
    assert_eq!(tx.advance(9, now, &mut native), Err(refusal));
    native.hit_overran = None;

    let delete = tx.receipt.delete.unwrap();
    assert_eq!(delete.status, WorldStatusV1::SpawnBudgetExceeded);
    assert_eq!(delete.failure, Some(refusal));
    assert!(!delete.may_have_started);
    let calls = native.entered_natives.len();
    tx.advance(10, now, &mut native).unwrap();
    assert_eq!(native.entered_natives.len(), calls);
    assert_eq!(tx.receipt.entity, creation);
    assert_eq!(tx.request_delete(now), WorldStatusV1::SpawnBudgetExceeded);
    assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    assert_eq!(native.delete_calls, 0);
}

#[test]
fn delete_rechecks_identity_if_an_absent_handle_reappears() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..9);

    native.exists = false;
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    tx.advance(9, now, &mut native).unwrap();

    native.exists = true;
    native.entity_model = MODEL ^ (1 << 32);
    assert_eq!(tx.advance(10, now, &mut native), Err(SpawnFailure::ModelMismatch));
    assert_eq!(tx.request_delete(now), WorldStatusV1::Fault);
    assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    assert_eq!(native.delete_calls, 0);
}

#[test]
fn delete_timeout_cannot_retry_a_started_native() {
    let now = Instant::now();
    let expired = now + Duration::from_secs(1);
    for started in [false, true] {
        let mut tx = transaction(SpawnKind::Vehicle, now);
        let mut native = TestRuntime::default();
        advance(&mut tx, &mut native, now, 1..9);
        assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
        if started {
            tx.advance(9, now, &mut native).unwrap();
        }

        tx.expire(expired);
        assert_eq!(tx.release_status(), WorldStatusV1::Fault);
        let retry = tx.request_delete(expired);
        if started {
            assert_eq!(retry, WorldStatusV1::LimitExceeded);
        } else {
            assert_eq!(retry, WorldStatusV1::NotReady);
        }
        tx.advance(10, expired, &mut native).unwrap();
        assert_eq!(native.delete_calls, 1);
        assert_ne!(tx.release_status(), WorldStatusV1::Ok);
    }
}

#[test]
fn possibly_entered_delete_fault_keeps_the_handle_retained() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..9);

    let error = SpawnFailure::Native { native: Native::DeleteVehicle, status: Status::Faulted };
    native.failure = Some((Native::DeleteVehicle, Status::Faulted));
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    assert_eq!(tx.advance(9, now, &mut native), Err(error));
    let receipt = tx.receipt.delete.unwrap();
    assert_eq!(receipt.failure, Some(error));
    assert!(receipt.may_have_started);

    native.exists = false;
    assert_eq!(tx.request_delete(now), WorldStatusV1::Fault);
    tx.advance(10, now, &mut native).unwrap();
    assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    assert_eq!(tx.receipt.delete, Some(receipt));
}

#[test]
fn a_frame_returning_at_drain_expiry_uses_the_fresh_delete_deadline() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime::default();
    advance(&mut tx, &mut native, now, 1..7);
    tx.cancel(now);
    let drain_deadline = tx.entry_deadline().unwrap();

    // GetFrameCount entered before the drain deadline and returned a new frame at expiry.
    native.deadline = Some(drain_deadline);
    native.now = Some(drain_deadline);
    assert_eq!(tx.advance(7, drain_deadline, &mut native), Ok(()));
    assert_eq!(native.deadline, Some(drain_deadline + Duration::from_secs(1)));
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::Cancelled));
    assert_eq!(native.delete_calls, 1);
    assert_eq!(tx.release_status(), WorldStatusV1::NotReady);

    native.exists = false;
    tx.advance(8, drain_deadline, &mut native).unwrap();
    assert_eq!(tx.request_delete(drain_deadline), WorldStatusV1::Ok);
    assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    assert_eq!(native.release_calls, 0);
}

#[test]
fn placement_mismatch_preserves_readback_and_allows_verified_cleanup() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut native = TestRuntime { position: [1024., -488., 32.], ..TestRuntime::default() };
    advance(&mut tx, &mut native, now, 1..10);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::PositionMismatch));
    assert_eq!(tx.receipt.entity.unwrap().position, native.position);
    assert_eq!(native.release_calls, 1);
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    advance(&mut tx, &mut native, now, 10..12);
    assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
    native.exists = false;
    advance(&mut tx, &mut native, now, 12..13);
    assert_eq!(tx.request_delete(now), WorldStatusV1::Ok);
    assert_eq!(native.delete_calls, 1);
}

#[test]
fn advance_expires_unpolled_requests_and_preserves_unresolved_creates() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime { task_done: false, ..TestRuntime::default() };
    advance(&mut tx, &mut native, now, 1..6);
    let expired = now + Duration::from_secs(1);
    advance(&mut tx, &mut native, expired, 6..7);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::DeadlineExpired));
    assert!(tx.receipt.may_have_started && tx.receipt.retained);
    for frame in 7..310 {
        let _ = tx.advance(frame, expired, &mut native);
    }
    assert!(!tx.pending());
    assert!(tx.receipt.retained);
    assert_eq!(tx.request_delete(expired), WorldStatusV1::BadState);
    assert_eq!(native.unpin_calls, 0);
    assert_eq!(native.release_calls, 1);
    assert_eq!(native.task_polls, 300);
}

#[test]
fn successful_creator_overrun_still_pins_the_task_on_that_hit() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut native = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        slow_native: Some((Native::CreatePedAsync, 4_001)),
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut native, now, 1..5);
    let refusal = over_budget(Native::CreatePedAsync);
    assert_eq!(advance_hit(&mut tx, &mut native, 5, now), Err(refusal));
    assert_eq!(native.pin_calls, 1);
    assert!(tx.receipt.may_have_started && tx.receipt.retained);
    assert_eq!(tx.receipt.failure, Some(refusal));

    tx.cancel(now);
    advance(&mut tx, &mut native, now, 6..12);
    assert_eq!((native.unpin_calls, native.release_calls, native.delete_calls), (1, 1, 1));
    native.exists = false;
    advance(&mut tx, &mut native, now, 12..13);
    assert_eq!(tx.request_delete(now), WorldStatusV1::Ok);
}

#[test]
fn post_entry_hit_overrun_preserves_the_pinned_task_for_drain() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut native = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        task_done: false,
        ..TestRuntime::default()
    };
    advance_to_create(&mut tx, &mut native, now);
    advance_hit(&mut tx, &mut native, 5, now).unwrap();
    assert_eq!(native.creator, Some(Native::CreatePedAsync));
    assert!(tx.receipt.may_have_started && tx.receipt.retained);

    let overrun = SpawnFailure::HitBudgetExceeded { elapsed_us: 16_001 };
    tx.fail_hit(overrun, now);
    assert_eq!(tx.receipt.status, WorldStatusV1::SpawnBudgetExceeded);
    assert_eq!(tx.receipt.failure, Some(overrun));
    assert!(tx.pending());

    native.task_done = true;
    advance_hit(&mut tx, &mut native, 6, now).unwrap();
    assert_eq!(native.unpin_calls, 1);
    assert_eq!(
        native.entered_natives.iter().filter(|&&call| call == Native::CreatePedAsync).count(),
        1,
    );
    assert!(tx.receipt.may_have_started);
}

#[test]
fn creator_budget_refusal_is_not_masked_by_the_deadline() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime {
        enforce_spawn_budget: true,
        native_elapsed_us: 641,
        slow_native: Some((Native::CreateVehicle, 4_001)),
        expire_after: Some(Native::CreateVehicle),
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut native, now, 1..5);
    let refusal = over_budget(Native::CreateVehicle);

    assert_eq!(advance_hit(&mut tx, &mut native, 5, now), Err(refusal));
    assert_eq!(tx.receipt.failure, Some(refusal));
    assert!(tx.receipt.may_have_started);
    assert_eq!(native.pin_calls, 1);
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn relative_pin_failure_after_entry_never_reenters_the_creator() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(
        SpawnTicket::from_raw(1), SpawnKind::Vehicle, MODEL, [0.; 3], 1_000, now,
    );
    let mut native = TestRuntime {
        pin_failure: Some(SpawnFailure::ScriptOwnerChanged),
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut native, now, 1..5);

    assert_eq!(tx.advance(5, now, &mut native), Err(SpawnFailure::ScriptOwnerChanged));
    assert!(tx.receipt.may_have_started);
    advance(&mut tx, &mut native, now, 6..10);

    assert_eq!(native.pin_calls, 1);
    assert_eq!(native.unpin_calls, 1);
    assert_eq!(native.delete_calls, 1);
    assert_eq!(tx.receipt.failure, Some(SpawnFailure::ScriptOwnerChanged));
    assert!(tx.receipt.entity.is_none());
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[test]
fn late_relative_task_preserves_the_original_deadline_failure() {
    let now = Instant::now();
    let mut tx = Transaction::new_relative(
        SpawnTicket::from_raw(1), SpawnKind::Vehicle, MODEL, [0.; 3], 1_000, now,
    );
    let mut native = TestRuntime { task_done: false, ..TestRuntime::default() };
    advance(&mut tx, &mut native, now, 1..6);
    let expired = now + Duration::from_secs(1);
    advance(&mut tx, &mut native, expired, 6..7);
    native.task_done = true;
    advance(&mut tx, &mut native, expired, 7..12);

    assert_eq!(tx.receipt.failure, Some(SpawnFailure::DeadlineExpired));
    assert_eq!(tx.receipt.status, WorldStatusV1::LimitExceeded);
    assert!(tx.receipt.may_have_started);
    assert!(tx.receipt.entity.is_none());
    assert_eq!((native.pin_calls, native.unpin_calls, native.delete_calls), (1, 1, 1));
}

#[test]
fn ambiguous_native_creation_keeps_receipt_and_refuses_delete() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Vehicle, now);
    let mut native = TestRuntime {
        failure: Some((Native::CreateVehicle, Status::Faulted)),
        ..TestRuntime::default()
    };
    advance(&mut tx, &mut native, now, 1..5);
    let failure = tx.advance(5, now, &mut native).unwrap_err();
    assert!(failure.retires_lane());
    assert_eq!(tx.receipt.failure, Some(failure));
    assert!(tx.receipt.may_have_started && tx.receipt.retained);
    assert!(tx.receipt.entity.is_none());
    assert_eq!(tx.request_delete(now), WorldStatusV1::BadState);
    assert_eq!((native.delete_calls, native.release_calls), (0, 0));
}

#[test]
fn producer_mock_world() {
    let now = Instant::now();
    let mut out = Vec::new();
    for i in 1..=2u64 {
        let mut world = TestRuntime::default();
        world.entity_handle[1] += i;
        world.position[0] += i as f32;
        world.model_not_ready_polls = i as u16;
        let mut tx = Transaction::new(SpawnTicket::from_raw(i), SpawnKind::Ped, MODEL, world.position, HEADING, 1000, now);
        tx.move_dx = Some(i as f32);
        advance(&mut tx, &mut world, now, 1..16);
        tx.take_records(now).unwrap().write(&mut out, "mock").unwrap();
        assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
        advance(&mut tx, &mut world, now, 16..17);
        tx.take_records(now).unwrap().write(&mut out, "mock").unwrap();
        assert_eq!(tx.poll_refresh(now), Err(WorldStatusV1::NotReady));
        let moved = world.position;
        if i == 2 { world.position[1] += 2.; }
        let result = advance_hit(&mut tx, &mut world, 17, now);
        assert_eq!(result, if i == 1 { Ok(()) } else { Err(SpawnFailure::PositionMismatch) });
        if i == 1 { assert_eq!(tx.poll_refresh(now).unwrap().entity.position, moved); }
        else { assert!(tx.poll_refresh(now).is_err()); }
        tx.take_records(now).unwrap().write(&mut out, "mock").unwrap();
        assert!(tx.take_records(now).is_none());
        let player = crate::world_source::ViseEntity { kind: 1, handle: PLAYER, known: u16::MAX, model: MODEL, position: moved, speed_known: true, ..crate::world_source::ViseEntity::EMPTY };
        let row = crate::world_source::ViseEntity { kind: 2, handle: world.entity_handle, position: world.position, ..player };
        let far = crate::world_source::ViseEntity { handle: [7,8], position: [0.;3], ..row };
        write_nearby(&mut out, "mock", i, 10. * i as f32, &[player,row,far,player], [true;3]).unwrap();
    }
    let mut cancelled = Transaction::new(SpawnTicket::from_raw(3), SpawnKind::Vehicle, MODEL, TARGET, HEADING, 500, now);
    let mut world = TestRuntime::default();
    advance(&mut cancelled, &mut world, now, 1..4);
    let later = now + Duration::from_millis(33);
    cancelled.cancel(later);
    advance(&mut cancelled, &mut world, later, 4..8);
    cancelled.take_records(later).unwrap().write(&mut out, "mock").unwrap();
    let text = String::from_utf8(out).unwrap();
    for name in ["nearby_query","model_stream","model_native","vise_spawn_move","vise_spawn_refresh"] {
        assert!(text.contains(name), "missing {name}");
    }
    if let Some(path) = std::env::var_os("PRODUCER_MOCK_OUTPUT") { std::fs::write(path,text).unwrap(); }
}

#[test]
fn producer_rejection_is_recorded_once() {
    for cause in 0..5 {
        let now = Instant::now();
        let mut tx = transaction(SpawnKind::Ped, now);
        let mut world = TestRuntime::default();
        advance(&mut tx, &mut world, now, 1..10);
        tx.move_dx = Some(1.);
        assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
        match cause {
            0 => world.exists = false,
            1 => world.entity_model += 1,
            2 => world.player_handle = ENTITY,
            3 => world.occupied = true,
            _ => world.disowned = true,
        }
        assert!(advance_hit(&mut tx, &mut world, 10, now).is_err());
        assert!(tx.poll_refresh(now).is_err());
        advance(&mut tx, &mut world, now, 11..14);
        assert!(!world.entered_natives.contains(&Native::SetEntityCoords));
        let event = tx.take_records(now).unwrap().journal.movement.unwrap();
        assert_ne!(event.status, WorldStatusV1::Ok);
        assert!(event.observed.is_none());
        assert!(tx.take_records(now).is_none());
    }
}

#[test]
fn producer_cancel_and_unload_drain_once() {
    let now = Instant::now();
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut world = TestRuntime::default();
    advance(&mut tx, &mut world, now, 1..4);
    tx.cancel(now);
    advance(&mut tx, &mut world, now, 4..8);
    assert_eq!(world.release_calls, 1);
    let mut out = Vec::new();
    tx.take_records(now).unwrap().write(&mut out, "mock").unwrap();
    assert!(String::from_utf8(out).unwrap().contains("\"result\":\"cancelled\""));
    let mut tx = transaction(SpawnKind::Ped, now);
    let mut world = TestRuntime::default();
    advance(&mut tx, &mut world, now, 1..10);
    tx.move_dx = Some(1.);
    assert_eq!(tx.request_refresh(now), WorldStatusV1::NotReady);
    tx.cancel(now);
    advance(&mut tx, &mut world, now, 10..11);
    world.exists = false;
    advance(&mut tx, &mut world, now, 11..14);
    assert_eq!(world.delete_calls, 1);
    assert_eq!(tx.release_status(), WorldStatusV1::Ok);
    assert!(!world.entered_natives.contains(&Native::SetEntityCoords));
}
