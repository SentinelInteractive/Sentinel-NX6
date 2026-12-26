use std::time::{Duration, Instant};

use super::{
    SpawnDeleteReceipt, SpawnEntity, SpawnFailure, SpawnKind, SpawnObservation, SpawnPlayer,
    SpawnReceipt, SpawnTicket,
};
use crate::vise_native::CallResult;
use crate::vise_native::{Handle, Native, RetKind, Status, Vector};
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
use sentinel_plugin_abi::SPAWN_MAX_OFFSET_METERS;
use sentinel_plugin_abi::{SPAWN_MAX_TIMEOUT_MS, WorldStatusV1};

pub(super) type Cells = [u64; 2];
pub(super) type Result<T> = std::result::Result<T, SpawnFailure>;

const MAX_MODEL_POLLS: u16 = 300;
const MAX_TASK_POLLS: u16 = 300;
const MAX_RELATIVE_TASK_POLLS: u16 = 600;
const MAX_DELETE_POLLS: u8 = 60;
const MAX_PLACEMENT_ERROR_METERS: f32 = 10.0;
const MAX_TIMEOUT_MS: u32 = SPAWN_MAX_TIMEOUT_MS;
// The measured scalar calls took 290–641 µs. Allow about 3x the measured
// maximum for dispatch, and twice that allowance for creators and requests.
const NATIVE_ALLOWANCE_US: u64 = 2_000;
const MODEL_REQUEST_AND_CREATOR_ALLOWANCE_US: u64 = 4_000;
const SPAWN_HIT_CEILING_US: u64 = 16_000;
const MAX_NATIVE_CALLS_PER_HIT: u8 = 11;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
const MAX_RELATIVE_TIMEOUT_MS: u32 = 120_000;
const DRAIN_TIMEOUT: Duration = Duration::from_millis(MAX_TIMEOUT_MS as u64);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(2);

impl SpawnFailure {
    pub(crate) fn status(self) -> WorldStatusV1 {
        match self {
            Self::TaskProgramUnavailable | Self::TaskTokenUnavailable
            | Self::Native {
                status: Status::Disabled | Status::EntryRejected,
                ..
            } => WorldStatusV1::Unsupported,
            Self::InvalidModel | Self::WrongModelKind | Self::InvalidPlacement => {
                WorldStatusV1::InvalidArgument
            }
            Self::PlayerUnavailable | Self::EntityMissing => WorldStatusV1::NotFound,
            Self::DeadlineExpired | Self::ModelLoadLimit
            | Self::TaskCapacityUnavailable
            | Self::TaskPollLimit | Self::TaskWaitLimit | Self::DeleteVerificationLimit => WorldStatusV1::LimitExceeded,
            Self::SpawnBudgetExceeded { .. } | Self::HitBudgetExceeded { .. } => {
                WorldStatusV1::SpawnBudgetExceeded
            }
            Self::StalledHit { .. } => WorldStatusV1::StalledHit,
            Self::CollectorUnavailable => WorldStatusV1::NotReady,
            Self::Cancelled | Self::EntityNotOwned | Self::EntityOccupied | Self::ScriptOwnerChanged
            | Self::CollectorMismatch => {
                WorldStatusV1::BadState
            }
            _ => WorldStatusV1::Fault,
        }
    }

    pub(crate) fn retires_lane(self) -> bool {
        matches!(
            self,
            Self::LaneRetired
                | Self::PinFailed
                | Self::UnpinFailed
                | Self::NullTask
                | Self::InvalidTaskPointer
                | Self::TaskIdentityMismatch
                | Self::CollectorMismatch
                | Self::Native {
                    status: Status::Faulted | Status::InvalidReturn | Status::Retired,
                    ..
                }
        )
    }

    fn may_have_entered(self) -> bool {
        matches!(
            self,
            Self::Native {
                status: Status::Faulted | Status::InvalidReturn,
                ..
            }
        )
    }
}

pub(crate) struct SpawnHitBudget {
    calls: u8,
    started_at: Option<(u64, u64)>,
    clock_required: bool,
    failure: Option<SpawnFailure>,
}

#[cfg(test)]
impl Default for SpawnHitBudget {
    fn default() -> Self {
        Self::start(None, false)
    }
}

impl SpawnHitBudget {
    pub(super) fn begin_native_call(&mut self, native: Native) -> Result<()> {
        self.checkpoint()?;
        if self.calls >= MAX_NATIVE_CALLS_PER_HIT {
            return Err(SpawnFailure::SpawnBudgetExceeded { native, elapsed_us: None });
        }
        self.calls += 1;
        Ok(())
    }

    pub(crate) fn with_clock(started_at: Option<(u64, u64)>) -> Self {
        Self::start(started_at, true)
    }

    fn start(started_at: Option<(u64, u64)>, clock_required: bool) -> Self {
        Self {
            calls: 0,
            started_at,
            clock_required,
            failure: None,
        }
    }

    fn elapsed_since(&self, now: Option<(u64, u64)>) -> Option<u64> {
        self.started_at
            .zip(now)
            .and_then(|(start, end)| crate::world_source::elapsed_us(start, end))
    }

    pub(crate) fn checkpoint_at(&self, now: Option<(u64, u64)>) -> Result<()> {
        self.checkpoint_elapsed(self.elapsed_since(now))
    }

    pub(crate) fn invoke(
        &mut self,
        native: Native,
        mut clock: impl FnMut() -> Option<(u64, u64)>,
        call: impl FnOnce() -> CallResult,
    ) -> Result<Cells> {
        let start = clock().ok_or(SpawnFailure::ClockUnavailable)?;
        self.checkpoint_at(Some(start))?;
        self.begin_native_call(native)?;
        let result = call();
        let end = clock();
        let native_elapsed_us = end.and_then(|end| crate::world_source::elapsed_us(start, end));
        let budget = self.finish_native_call(native, native_elapsed_us, self.elapsed_since(end));
        match result.status {
            Status::Ok => budget.map(|()| result.ret),
            Status::Retired => Err(SpawnFailure::LaneRetired),
            status => Err(SpawnFailure::Native { native, status }),
        }
    }

    pub(super) fn finish_native_call(
        &mut self,
        native: Native,
        native_elapsed_us: Option<u64>,
        hit_elapsed_us: Option<u64>,
    ) -> Result<()> {
        let allowance_us = match native {
            Native::RequestModel | Native::CreatePedAsync | Native::CreateVehicle => {
                MODEL_REQUEST_AND_CREATOR_ALLOWANCE_US
            }
            _ => NATIVE_ALLOWANCE_US,
        };
        self.failure = match native_elapsed_us {
            Some(elapsed) if elapsed >= allowance_us => {
                Some(SpawnFailure::SpawnBudgetExceeded { native, elapsed_us: Some(elapsed) })
            }
            Some(_) => None,
            None => Some(SpawnFailure::ClockUnavailable),
        };
        // Let the transaction record an entered mutation and pin a returned
        // task before the next checkpoint reports the failure.
        if native.info().ret == RetKind::None
            || matches!(native, Native::CreatePedAsync | Native::CreateVehicle)
        {
            Ok(())
        } else {
            self.checkpoint_elapsed(hit_elapsed_us)
        }
    }

    pub(super) fn checkpoint(&self) -> Result<()> {
        self.failure.map_or(Ok(()), Err)
    }

    pub(super) fn checkpoint_elapsed(&self, elapsed_us: Option<u64>) -> Result<()> {
        self.checkpoint()?;
        if self.clock_required && elapsed_us.is_none() {
            return Err(SpawnFailure::ClockUnavailable);
        }
        if let Some(elapsed_us) = elapsed_us.filter(|elapsed| *elapsed > SPAWN_HIT_CEILING_US) {
            return Err(SpawnFailure::HitBudgetExceeded { elapsed_us });
        }
        Ok(())
    }

    pub(super) fn has_scan_time(&self, now: Option<(u64, u64)>) -> bool {
        self.elapsed_since(now).is_some_and(|us| us < 6_000)
    }

    pub(super) fn calls(&self) -> u8 {
        self.calls
    }
}

impl SpawnKind {
    fn model_check(self) -> Native {
        match self {
            Self::Ped => Native::IsModelAPed,
            Self::Vehicle => Native::IsModelAVehicle,
        }
    }

    fn entity_check(self) -> Native {
        match self {
            Self::Ped => Native::IsEntityAPed,
            Self::Vehicle => Native::IsEntityAVehicle,
        }
    }

    pub(super) fn task_type_hash(self) -> u64 {
        match self {
            Self::Ped => 0x50C4_00F3_3D4A_0D55,
            Self::Vehicle => 0xB160_382E_3F59_FF92,
        }
    }
}

/// The production ped path is the 14-cell variant.  The 13-cell direct
/// creator remains in the typed native table for ABI coverage, but its return
/// is not a pinned task object and is therefore never used by this lane.
pub(super) fn create_args(
    kind: SpawnKind,
    model: u64,
    position: Vector,
    heading: f32,
    token: u32,
) -> (Native, [u64; 14]) {
    let [xy, z] = position.to_cells();
    let heading = u64::from(heading.to_bits());
    let token = u64::from(token);
    match kind {
        SpawnKind::Ped => (
            Native::CreatePedAsync,
            [
                model,
                xy,
                z,
                heading,
                1,
                0,
                1,
                0,
                0,
                0xFF0F_0403,
                1,
                0,
                0,
                token,
            ],
        ),
        SpawnKind::Vehicle => (
            Native::CreateVehicle,
            [
                model,
                0,
                0,
                0xFFFF_FFFF_0000_0000,
                xy,
                z,
                heading,
                0x10100,
                0,
                0,
                0xBF80_0000_0000_0000,
                0,
                0,
                token,
            ],
        ),
    }
}

fn boolean(
    call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    native: Native,
    args: &[u64],
) -> Result<bool> {
    match call(native, args)?[0] as u32 {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(SpawnFailure::Native {
            native,
            status: Status::InvalidReturn,
        }),
    }
}

fn entity_exists(h: Cells, call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>) -> Result<bool> {
    if h == [0; 2] {
        return Err(SpawnFailure::InvalidHandle);
    }
    boolean(call, Native::DoesEntityExist, &h)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ModelHold {
    #[default]
    None,
    Acquired,
    Uncertain,
}

#[derive(Default)]
pub(super) struct ModelLoad {
    hold: ModelHold,
    polls: u16,
}

impl ModelLoad {
    fn request(
        &mut self,
        model: u64,
        call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    ) -> Result<()> {
        let result = call(Native::RequestModel, &[model]);
        self.hold = match result {
            Ok(_) => ModelHold::Acquired,
            Err(error) if error.may_have_entered() => ModelHold::Uncertain,
            Err(_) => ModelHold::None,
        };
        result.map(|_| ())
    }

    pub(super) fn observe(
        &mut self,
        model: u64,
        call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    ) -> Result<bool> {
        if self.polls >= MAX_MODEL_POLLS {
            return Err(SpawnFailure::ModelLoadLimit);
        }
        if boolean(call, Native::HasModelLoaded, &[model])? {
            return Ok(true);
        }
        self.polls += 1;
        if self.polls >= MAX_MODEL_POLLS {
            return Err(SpawnFailure::ModelLoadLimit);
        }
        Ok(false)
    }

    fn release(
        &mut self,
        model: u64,
        call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    ) -> Result<()> {
        if self.hold == ModelHold::Acquired {
            let result = call(Native::SetModelAsNoLongerNeeded, &[model]);
            self.hold = match result {
                Ok(_) => ModelHold::None,
                Err(error) if error.may_have_entered() => ModelHold::Uncertain,
                Err(_) => ModelHold::Acquired,
            };
            result?;
        }
        Ok(())
    }
}

pub(super) struct TaskCompletion {
    pub status: u8,
    pub error: u64,
    pub handle: Handle,
}

pub(super) trait Runtime {
    fn check_creator(&self, kind: SpawnKind) -> Result<()>;
    fn owns_streaming_requests(&self) -> bool;
    fn find_token(&mut self, kind: SpawnKind) -> Result<Option<u32>>;
    fn check_token(&mut self, kind: SpawnKind, token: u32) -> Result<()>;
    fn call(&mut self, native: Native, args: &[u64]) -> Result<Cells>;
    fn pin_task(&mut self, task: u64, holder: &mut [u64; 4]) -> Result<()>;
    fn task_result(&mut self, holder: &[u64; 4]) -> Result<Option<TaskCompletion>>;
    fn unpin_task(&mut self, holder: &mut [u64; 4]) -> Result<()>;
    fn set_entry_deadline(&mut self, deadline: Option<Instant>);
    fn checkpoint(&self) -> Result<()>;
}

#[derive(Clone, Copy)]
enum SpawnStep {
    ValidateModel,
    FindToken,
    RequestModel(u32),
    PollModel(u32),
    Create(u32),
    PollTask { polls: u16 },
    Readback,
    SetPedVisibility,
    VerifyPedVisibility,
    ReleaseModel,
    Done,
}

enum DeleteStep {
    Enter,
    ConfirmAbsence,
    Verify { polls: u8 },
}

#[derive(Clone, Copy)]
enum Refresh {
    Idle,
    Pending { deadline: Instant },
    Complete {
        deadline: Instant,
        result: std::result::Result<SpawnObservation, WorldStatusV1>,
    },
}

pub(super) struct Transaction {
    pub receipt: SpawnReceipt,
    pub(super) move_dx: Option<f32>,
    verify_move: Option<super::records::Movement>,
    journal: super::records::Journal,
    offset: Option<[f32; 3]>,
    timeout: Duration,
    deadline: Instant,
    drain_deadline: Option<Instant>,
    delete_deadline: Option<Instant>,
    spawn: SpawnStep,
    delete: DeleteStep,
    refresh: Refresh,
    refresh_epoch: u64,
    last_frame: Option<u32>,
    model: ModelLoad,
    entity_handle: Option<Handle>,
    uncertain_create: bool,
    delete_after_spawn: bool,
    holder: [u64; 4],
    delete_buffer: Handle,
}

pub(super) fn validate_request(
    model: u64,
    position: [f32; 3],
    heading_radians: f32,
    timeout_ms: u32,
) -> std::result::Result<(), WorldStatusV1> {
    if model == 0
        || !position.into_iter().all(f32::is_finite)
        || !(-std::f32::consts::TAU..=std::f32::consts::TAU).contains(&heading_radians)
        || !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms)
    {
        return Err(WorldStatusV1::InvalidArgument);
    }
    if !valid_world_position(position) {
        return Err(WorldStatusV1::Bounds);
    }
    Ok(())
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(super) fn validate_offset_request(
    model: u64,
    offset: [f32; 3],
    timeout_ms: u32,
) -> std::result::Result<(), WorldStatusV1> {
    let squared_distance: f32 = offset.into_iter().map(|component| component * component).sum();
    if model == 0 || !squared_distance.is_finite() || !(1..=MAX_RELATIVE_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(WorldStatusV1::InvalidArgument);
    }
    if squared_distance > SPAWN_MAX_OFFSET_METERS.powi(2) {
        return Err(WorldStatusV1::Bounds);
    }
    Ok(())
}

fn valid_world_position([x, y, z]: [f32; 3]) -> bool {
    x.abs() < 32_768.0 && y.abs() < 32_768.0 && (-200.0..2700.0).contains(&z)
}

impl Transaction {
    pub(super) fn trace_state(&self) -> (Option<u32>, &'static str) {
        let name = match self.spawn {
            SpawnStep::ValidateModel => "ValidateModel",
            SpawnStep::FindToken => "FindToken",
            SpawnStep::RequestModel(_) => "RequestModel",
            SpawnStep::PollModel(_) => "PollModel",
            SpawnStep::Create(_) => "Create",
            SpawnStep::PollTask { .. } => "PollTask",
            SpawnStep::Readback => "Readback",
            SpawnStep::SetPedVisibility => "SetPedVisibility",
            SpawnStep::VerifyPedVisibility => "VerifyPedVisibility",
            SpawnStep::ReleaseModel => "ReleaseModel",
            SpawnStep::Done => "Done",
        };
        (self.last_frame, name)
    }

    pub(super) fn new(
        ticket: SpawnTicket,
        kind: SpawnKind,
        model: u64,
        position: [f32; 3],
        heading_radians: f32,
        timeout_ms: u32,
        now: Instant,
    ) -> Self {
        let timeout = Duration::from_millis(u64::from(timeout_ms));
        Self {
            move_dx: None,
            verify_move: None,
            journal: Default::default(),
            receipt: SpawnReceipt {
                ticket,
                kind,
                requested_model: model,
                requested_position: position,
                requested_heading_radians: heading_radians,
                status: WorldStatusV1::NotReady,
                failure: None,
                may_have_started: false,
                retained: false,
                player: None,
                entity: None,
                delete: None,
            },
            offset: None,
            timeout,
            deadline: now + timeout,
            drain_deadline: None,
            delete_deadline: None,
            spawn: SpawnStep::ValidateModel,
            delete: DeleteStep::Enter,
            refresh: Refresh::Idle,
            refresh_epoch: 0,
            last_frame: None,
            model: ModelLoad::default(),
            entity_handle: None,
            uncertain_create: false,
            delete_after_spawn: false,
            holder: [0; 4],
            delete_buffer: Handle::default(),
        }
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    pub(super) fn new_relative(
        ticket: SpawnTicket,
        kind: SpawnKind,
        model: u64,
        offset: [f32; 3],
        timeout_ms: u32,
        now: Instant,
    ) -> Self {
        let mut transaction = Self::new(ticket, kind, model, [0.; 3], 0., timeout_ms, now);
        transaction.offset = Some(offset);
        transaction
    }

    pub(super) fn is_relative(&self) -> bool {
        self.offset.is_some()
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    pub(super) fn is_script_ped(&self) -> bool {
        self.is_relative() && self.receipt.kind == SpawnKind::Ped
    }

    pub(super) fn pending(&self) -> bool {
        !matches!(self.spawn, SpawnStep::Done)
            || self.delete_deadline.is_some()
            || matches!(self.refresh, Refresh::Pending { .. })
    }

    pub(super) fn entry_deadline(&self) -> Option<Instant> {
        if self.receipt.status == WorldStatusV1::NotReady {
            Some(self.deadline)
        } else {
            self.delete_deadline.or(self.drain_deadline).or(match self.refresh {
                Refresh::Pending { deadline } => Some(deadline),
                _ => None,
            })
        }
    }

    pub(super) fn expire(&mut self, now: Instant) {
        if self.receipt.status == WorldStatusV1::NotReady && now >= self.deadline {
            self.end_spawn(SpawnFailure::DeadlineExpired, now);
        }
        if self.drain_deadline.is_some_and(|deadline| now >= deadline) {
            self.finish_spawn();
        }
        if self.delete_deadline.is_some_and(|deadline| now >= deadline) {
            self.fail_delete(SpawnFailure::DeadlineExpired);
        }
        match self.refresh {
            Refresh::Pending { deadline } | Refresh::Complete { deadline, result: Ok(_) }
                if now >= deadline =>
            {
                self.refresh = Refresh::Complete {
                    deadline,
                    result: Err(WorldStatusV1::LimitExceeded),
                };
            }
            _ => {}
        }
        self.schedule_cleanup(now);
    }

    pub(super) fn cancel(&mut self, now: Instant) {
        self.expire(now);
        if self.receipt.status == WorldStatusV1::NotReady {
            self.end_spawn(SpawnFailure::Cancelled, now);
        }
        self.delete_after_spawn = true;
        self.schedule_cleanup(now);
    }

    pub(super) fn request_delete(&mut self, now: Instant) -> WorldStatusV1 {
        self.request_delete_with_timeout(now, self.timeout)
    }

    pub(super) fn request_delete_with_timeout(&mut self, now: Instant, timeout: Duration) -> WorldStatusV1 {
        self.expire(now);
        let retryable = self.receipt.delete.is_some_and(|delete| {
            !self.is_relative()
                && !delete.may_have_started
                && matches!(
                    delete.failure,
                    Some(SpawnFailure::EntityOccupied | SpawnFailure::DeadlineExpired)
                )
        });
        if let Some(status) = self.delete_result()
            && !retryable
        {
            return status;
        }
        if self.receipt.status == WorldStatusV1::NotReady
            || (self.receipt.may_have_started && !matches!(self.spawn, SpawnStep::Done))
        {
            return WorldStatusV1::NotReady;
        }
        if !self.can_delete() || (self.is_relative() && self.receipt.status != WorldStatusV1::Ok) {
            return WorldStatusV1::BadState;
        }
        self.begin_delete(now, timeout);
        WorldStatusV1::NotReady
    }

    pub(super) fn delete_result(&self) -> Option<WorldStatusV1> {
        self.receipt.delete.map(|delete| {
            // Confirmed absence satisfies cleanup. The receipt records how it was established.
            if !self.is_relative()
                && delete.failure == Some(SpawnFailure::EntityMissing)
                && self.entity_handle.is_none()
            {
                WorldStatusV1::Ok
            } else {
                delete.status
            }
        })
    }

    pub(super) fn release_status(&self) -> WorldStatusV1 {
        if self.pending() {
            WorldStatusV1::NotReady
        } else if self.receipt.retained
            || self.receipt.delete.is_some_and(|delete| delete.retained)
            || self.has_unresolved_resources()
        {
            WorldStatusV1::Fault
        } else if self.entity_handle.is_some() {
            WorldStatusV1::BadState
        } else {
            WorldStatusV1::Ok
        }
    }

    pub(super) fn request_refresh(&mut self, now: Instant) -> WorldStatusV1 {
        self.expire(now);
        if let Err(status) = self.check_refreshable() {
            return status;
        }
        match self.refresh {
            Refresh::Complete { .. } => WorldStatusV1::Ok,
            Refresh::Pending { .. } => WorldStatusV1::NotReady,
            Refresh::Idle => {
                let Some(epoch) = self.refresh_epoch.checked_add(1) else {
                    return WorldStatusV1::LimitExceeded;
                };
                self.refresh_epoch = epoch;
                self.refresh = Refresh::Pending { deadline: now + REFRESH_TIMEOUT };
                WorldStatusV1::NotReady
            }
        }
    }

    pub(super) fn poll_refresh(
        &mut self,
        now: Instant,
    ) -> std::result::Result<SpawnObservation, WorldStatusV1> {
        self.expire(now);
        self.check_refreshable()?;
        let Refresh::Complete { result, .. } = self.refresh else {
            return Err(WorldStatusV1::NotReady);
        };
        self.refresh = Refresh::Idle;
        result
    }

    fn check_refreshable(&self) -> std::result::Result<(), WorldStatusV1> {
        if self.receipt.status == WorldStatusV1::NotReady {
            return Err(WorldStatusV1::NotReady);
        }
        if self.receipt.status != WorldStatusV1::Ok
            || self.entity_handle.is_none()
            || self.receipt.delete.is_some()
            || self.receipt.retained
        {
            return Err(WorldStatusV1::BadState);
        }
        Ok(())
    }

    fn begin_delete(&mut self, now: Instant, timeout: Duration) {
        self.refresh = Refresh::Idle;
        self.delete = DeleteStep::Enter;
        self.delete_deadline = Some(now + timeout);
        self.receipt.delete = Some(SpawnDeleteReceipt {
            status: WorldStatusV1::NotReady,
            failure: None,
            may_have_started: false,
            retained: false,
        });
        self.update_retention();
    }

    fn schedule_cleanup(&mut self, now: Instant) {
        if self.delete_after_spawn
            && matches!(self.spawn, SpawnStep::Done)
            && self.can_delete()
            && self.receipt.delete.is_none()
        {
            self.begin_delete(now, self.timeout);
        }
    }

    fn can_delete(&self) -> bool {
        self.entity_handle.is_some() && !self.uncertain_create && self.holder == [0; 4]
    }

    fn update_retention(&mut self) {
        if self.is_relative() {
            if !matches!(self.receipt.status, WorldStatusV1::NotReady | WorldStatusV1::Ok) {
                self.receipt.retained =
                    self.has_unresolved_resources() || self.entity_handle.is_some();
            }
            return;
        }
        self.receipt.retained = self.has_unresolved_resources()
            || (self.entity_handle.is_some()
                && (self.receipt.status != WorldStatusV1::Ok || self.receipt.delete.is_some()));
    }

    fn has_unresolved_resources(&self) -> bool {
        self.uncertain_create || self.model.hold != ModelHold::None || self.holder != [0; 4]
    }

    fn end_spawn(&mut self, error: SpawnFailure, now: Instant) {
        if self.receipt.status == WorldStatusV1::NotReady {
            self.receipt.status = error.status();
            self.receipt.failure = Some(error);
            if self.is_relative() {
                self.delete_after_spawn = true;
                if self.holder != [0; 4] && error != SpawnFailure::TaskWaitLimit {
                    // A populated holder must drain without reentering the creator.
                    self.drain_deadline = Some(now + DRAIN_TIMEOUT);
                    if !matches!(self.spawn, SpawnStep::PollTask { .. }) {
                        self.spawn = SpawnStep::PollTask { polls: 0 };
                    }
                } else {
                    self.finish_spawn();
                }
                self.update_retention();
                return;
            }
            let drain_start = if error == SpawnFailure::DeadlineExpired {
                self.deadline
            } else {
                now
            };
            self.drain_deadline = Some(drain_start + DRAIN_TIMEOUT);
        }
        self.delete_after_spawn |= matches!(
            error,
            SpawnFailure::Cancelled
                | SpawnFailure::DeadlineExpired
                | SpawnFailure::SpawnBudgetExceeded { .. }
                | SpawnFailure::HitBudgetExceeded { .. }
                | SpawnFailure::StalledHit { .. }
        );
        match self.spawn {
            SpawnStep::PollTask { .. } | SpawnStep::Readback | SpawnStep::SetPedVisibility
            | SpawnStep::VerifyPedVisibility | SpawnStep::ReleaseModel => {}
            _ if self.model.hold == ModelHold::Acquired => self.spawn = SpawnStep::ReleaseModel,
            _ => self.finish_spawn(),
        }
        self.update_retention();
    }

    fn finish_spawn(&mut self) {
        self.spawn = SpawnStep::Done;
        self.drain_deadline = None;
    }

    fn fail_delete(&mut self, error: SpawnFailure) {
        if let Some(delete) = &mut self.receipt.delete
            && delete.status == WorldStatusV1::NotReady
        {
            delete.status = error.status();
            delete.failure = Some(error);
            delete.retained = delete.may_have_started;
        }
        self.delete_deadline = None;
        self.update_retention();
    }

    pub(super) fn stop(&mut self, error: SpawnFailure, now: Instant) {
        if self.receipt.status == WorldStatusV1::NotReady {
            self.end_spawn(error, now);
        }
        self.finish_spawn();
        self.fail_delete(error);
        self.refresh = Refresh::Idle;
        self.receipt.retained |= self.entity_handle.is_some();
    }

    pub(super) fn fail_hit(&mut self, error: SpawnFailure, now: Instant) {
        self.record_step_failure(self.spawn, error, now);
        if !error.retires_lane() {
            self.expire(now);
        }
    }

    fn record_step_failure(&mut self, step: SpawnStep, error: SpawnFailure, now: Instant) {
        let hit_stalled_before_entry = if matches!(step, SpawnStep::Done) && self.delete_deadline.is_some() {
            self.receipt.delete.is_some_and(|delete| !delete.may_have_started)
        } else {
            !self.receipt.may_have_started
        };
        let error = match error {
            SpawnFailure::HitBudgetExceeded { elapsed_us } if hit_stalled_before_entry => {
                SpawnFailure::StalledHit { elapsed_us }
            }
            error => error,
        };
        if error == SpawnFailure::CollectorUnavailable {
            return;
        }
        if error.retires_lane() {
            self.stop(error, now);
        } else if matches!(step, SpawnStep::Done) {
            if self.delete_deadline.is_some() {
                self.fail_delete(error);
            } else if let Refresh::Pending { deadline } = self.refresh {
                self.refresh = Refresh::Complete { deadline, result: Err(error.status()) };
            }
        } else {
            self.end_spawn(error, now);
            if matches!(step, SpawnStep::ReleaseModel) && self.model.hold == ModelHold::Acquired {
                self.spawn = SpawnStep::ReleaseModel;
                self.drain_deadline.get_or_insert(now + DRAIN_TIMEOUT);
                return;
            }
            if self.is_relative() {
                if matches!(step, SpawnStep::PollTask { .. })
                    && (self.holder == [0; 4] || error == SpawnFailure::TaskWaitLimit)
                {
                    self.finish_spawn();
                }
                return;
            }
            match (step, error) {
                (_, SpawnFailure::DeadlineExpired) => {}
                (SpawnStep::PollTask { .. }, SpawnFailure::SpawnBudgetExceeded { .. } | SpawnFailure::HitBudgetExceeded { .. }) => {}
                (SpawnStep::PollTask { .. } | SpawnStep::Readback, _) => {
                    self.spawn = SpawnStep::ReleaseModel;
                }
                (SpawnStep::ReleaseModel, _) => self.finish_spawn(),
                _ => {}
            }
        }
    }

    pub(super) fn first_request(&self) -> bool {
        (!self.is_relative() || self.receipt.kind == SpawnKind::Ped)
            && matches!(self.spawn, SpawnStep::ValidateModel)
    }

    pub(super) fn advance_owned(&mut self, frame: u32, now: Instant, runtime: &mut impl Runtime) -> Result<()> {
        if (self.is_relative() && self.receipt.kind != SpawnKind::Ped)
            || !matches!(self.spawn, SpawnStep::ValidateModel | SpawnStep::FindToken | SpawnStep::PollModel(_))
        {
            return self.advance(frame, now, runtime);
        }
        self.expire(now);
        if !self.pending() || self.last_frame == Some(frame) || self.receipt.status != WorldStatusV1::NotReady {
            return Ok(());
        }
        self.last_frame = Some(frame);
        runtime.set_entry_deadline(self.entry_deadline());
        let result = (|| {
            let model = self.receipt.requested_model;
            if self.first_request() {
                self.advance_spawn(now, runtime)?;
                // The registration belongs to the script. Never release its pre-existing hold.
                self.journal.call(Native::RequestModel, runtime.call(Native::RequestModel, &[model]))?;
                return runtime.checkpoint();
            }
            if matches!(self.spawn, SpawnStep::FindToken) {
                let Some(token) = runtime.find_token(self.receipt.kind)? else { return Ok(()) };
                self.spawn = SpawnStep::PollModel(token);
            }
            self.advance_spawn(now, runtime)?;
            if matches!(self.spawn, SpawnStep::Create(_)) {
                self.advance_spawn(now, runtime)?;
            }
            runtime.checkpoint()
        })();
        if let Err(error) = result {
            self.fail_hit(error, now);
        }
        self.update_retention();
        result
    }

    pub(super) fn advance(&mut self, frame: u32, now: Instant, runtime: &mut impl Runtime) -> Result<()> {
        self.expire(now);
        if !self.pending() || self.last_frame == Some(frame) {
            return Ok(());
        }
        runtime.set_entry_deadline(self.entry_deadline());
        self.last_frame = Some(frame);
        let step = self.spawn;
        let result = if matches!(step, SpawnStep::Done) {
            if self.delete_deadline.is_some() {
                self.advance_delete(runtime).and_then(|()| runtime.checkpoint())
            } else {
                self.advance_observation(frame, runtime)
            }
        } else {
            self.advance_spawn(now, runtime).and_then(|()| {
                if self.receipt.status == WorldStatusV1::NotReady {
                    runtime.checkpoint()
                } else {
                    Ok(())
                }
            })
        };
        if let Err(error) = result {
            self.record_step_failure(step, error, now);
        }
        if !result.is_err_and(SpawnFailure::retires_lane) {
            self.schedule_cleanup(now);
        }
        self.update_retention();
        result
    }

    fn advance_spawn(&mut self, now: Instant, runtime: &mut impl Runtime) -> Result<()> {
        let kind = self.receipt.kind;
        let model = self.receipt.requested_model;
        match self.spawn {
            SpawnStep::ValidateModel => {
                runtime.check_creator(kind)?;
                self.journal.owned = !self.is_relative() && runtime.owns_streaming_requests();
                {
                    let mut call = |native, args: &[u64]| self.journal.call(native, runtime.call(native, args));
                    if !boolean(&mut call, Native::IsModelInCdimage, &[model])?
                        || !boolean(&mut call, Native::IsModelValid, &[model])?
                    {
                        return Err(SpawnFailure::InvalidModel);
                    }
                    if !boolean(&mut call, kind.model_check(), &[model])? {
                        return Err(SpawnFailure::WrongModelKind);
                    }
                }
                self.spawn = SpawnStep::FindToken;
            }
            SpawnStep::FindToken => {
                if let Some(token) = runtime.find_token(kind)? {
                    self.spawn = SpawnStep::RequestModel(token);
                }
            }
            SpawnStep::RequestModel(token) => {
                if !self.is_relative() && runtime.owns_streaming_requests() {
                    self.model.request(model, &mut |native, args| self.journal.call(native, runtime.call(native, args)))?;
                }
                self.spawn = SpawnStep::PollModel(token);
            }
            SpawnStep::PollModel(token) => {
                let mut call = |native, args: &[u64]| self.journal.call(native, runtime.call(native, args));
                if self.model.observe(model, &mut call)? {
                    self.journal.elapsed.get_or_insert(now.saturating_duration_since(self.deadline - self.timeout).as_millis().try_into().unwrap_or(u32::MAX));
                    self.spawn = SpawnStep::Create(token);
                }
            }
            SpawnStep::Create(token) => {
                let player = {
                    let mut call = |native, args: &[u64]| runtime.call(native, args);
                    read_player(&mut call, self.is_relative())?
                };
                self.receipt.player = Some(player);
                if let Some(offset) = self.offset {
                    let position = std::array::from_fn(|index| player.position[index] + offset[index]);
                    if !valid_world_position(position) {
                        return Err(SpawnFailure::InvalidPlacement);
                    }
                    self.receipt.requested_position = position;
                    self.receipt.requested_heading_radians = player.heading_radians;
                }
                {
                    let mut call = |native, args: &[u64]| self.journal.call(native, runtime.call(native, args));
                    if !self.model.observe(model, &mut call)? {
                        self.spawn = SpawnStep::PollModel(token);
                        return Ok(());
                    }
                }
                runtime.check_token(kind, token)?;
                let [x, y, z] = self.receipt.requested_position;
                let (native, args) = create_args(
                    kind,
                    model,
                    Vector::new(x, y, z),
                    self.receipt.requested_heading_radians,
                    token,
                );
                let created = runtime.call(native, &args[..native.arg_cells() as usize]);
                self.receipt.may_have_started =
                    created.is_ok() || created.as_ref().is_err_and(|error| error.may_have_entered());
                self.uncertain_create = self.receipt.may_have_started;
                let [task, _] = created?;
                if task == 0 {
                    return Err(SpawnFailure::NullTask);
                }
                if task < 0x1_0000 || task % 8 != 0 {
                    return Err(SpawnFailure::InvalidTaskPointer);
                }
                // A task pointer can only be pinned on the hit that created it.
                runtime.pin_task(task, &mut self.holder).map_err(|error| match error {
                    SpawnFailure::CollectorUnavailable => SpawnFailure::PinFailed,
                    error => error,
                })?;
                self.spawn = SpawnStep::PollTask { polls: 0 };
            }
            SpawnStep::PollTask { polls } => {
                let Some(task) = runtime.task_result(&self.holder)? else {
                    if self.is_relative() && polls + 1 >= MAX_RELATIVE_TASK_POLLS {
                        return Err(SpawnFailure::TaskWaitLimit);
                    }
                    if !self.is_relative() && polls + 1 >= MAX_TASK_POLLS {
                        return Err(SpawnFailure::TaskPollLimit);
                    }
                    self.spawn = SpawnStep::PollTask { polls: polls + 1 };
                    return Ok(());
                };
                let task_succeeded = task.status == 5 && task.error == 0;
                let handle = task.handle.to_cells();
                // A handle rejected at readback must not become a cleanup capability.
                let invalid_ped = self.is_relative() && kind == SpawnKind::Ped
                    && (handle[0] == 0 || self.receipt.player.is_none_or(|p| p.handle == handle));
                if task_succeeded && task.handle.is_valid() && !invalid_ped {
                    self.entity_handle = Some(task.handle);
                }
                runtime.unpin_task(&mut self.holder)?;
                if !task_succeeded {
                    self.uncertain_create = task.handle.is_valid();
                    return Err(SpawnFailure::TaskRejected {
                        status: task.status,
                        error: task.error,
                    });
                }
                if self.entity_handle.is_none() {
                    return Err(SpawnFailure::InvalidHandle);
                }
                self.uncertain_create = false;
                self.spawn = if self.receipt.status != WorldStatusV1::NotReady {
                    SpawnStep::ReleaseModel
                } else {
                    SpawnStep::Readback
                };
            }
            SpawnStep::Readback => {
                let handle = self.entity_handle.ok_or(SpawnFailure::InvalidHandle)?;
                let entity = {
                    let mut call = |native, args: &[u64]| runtime.call(native, args);
                    self.read_entity(handle, &mut call)?
                };
                if self.is_relative() {
                    if !self.matches_placement(entity.position) {
                        return Err(SpawnFailure::PositionMismatch);
                    }
                    if kind == SpawnKind::Ped {
                        self.spawn = SpawnStep::SetPedVisibility;
                    } else {
                        self.finish_relative_spawn(entity, runtime)?;
                    }
                } else {
                    self.receipt.entity = Some(entity);
                    self.spawn = SpawnStep::ReleaseModel;
                    if !self.matches_placement(entity.position) {
                        self.end_spawn(SpawnFailure::PositionMismatch, now);
                    }
                }
            }
            SpawnStep::SetPedVisibility => {
                let h = self.entity_handle.ok_or(SpawnFailure::InvalidHandle)?.to_cells();
                let mut call = |native, args: &[u64]| runtime.call(native, args);
                if !entity_exists(h, &mut call)? {
                    return Err(SpawnFailure::EntityMissing);
                }
                self.check_entity_identity(h, &mut call)?;
                call(Native::SetEntityVisible, &[h[0], h[1], 1])?;
                call(Native::SetEntityAlpha, &[h[0], h[1], 255, 0])?;
                self.spawn = SpawnStep::VerifyPedVisibility;
            }
            SpawnStep::VerifyPedVisibility => {
                let handle = self.entity_handle.ok_or(SpawnFailure::InvalidHandle)?;
                let mut call = |native, args: &[u64]| runtime.call(native, args);
                let entity = self.read_entity(handle, &mut call)?;
                if !self.matches_placement(entity.position) {
                    return Err(SpawnFailure::PositionMismatch);
                }
                if !boolean(&mut call, Native::IsEntityVisible, &entity.handle)?
                    || call(Native::GetEntityAlpha, &entity.handle)?[0] != 255
                {
                    return Err(SpawnFailure::VisibilityMismatch);
                }
                self.finish_relative_spawn(entity, runtime)?;
            }
            SpawnStep::ReleaseModel => {
                self.model.release(model, &mut |native, args| self.journal.call(native, runtime.call(native, args)))?;
                self.finish_spawn();
                if self.receipt.status == WorldStatusV1::NotReady {
                    runtime.checkpoint()?;
                    self.receipt.status = WorldStatusV1::Ok;
                }
            }
            SpawnStep::Done => {}
        }
        Ok(())
    }

    fn finish_relative_spawn(&mut self, entity: SpawnEntity, runtime: &impl Runtime) -> Result<()> {
        runtime.checkpoint()?;
        self.receipt.entity = Some(entity);
        self.receipt.status = WorldStatusV1::Ok;
        self.finish_spawn();
        Ok(())
    }

    fn matches_placement(&self, position: [f32; 3]) -> bool {
        let squared_distance: f32 = position.into_iter()
            .zip(self.receipt.requested_position)
            .map(|(a, b)| (a - b).powi(2))
            .sum();
        squared_distance <= MAX_PLACEMENT_ERROR_METERS.powi(2)
    }

    fn read_entity(
        &self,
        handle: Handle,
        call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    ) -> Result<SpawnEntity> {
        let h = handle.to_cells();
        if (self.is_relative() && h[0] == 0) || self.receipt.player.is_some_and(|player| h == player.handle) {
            return Err(SpawnFailure::InvalidHandle);
        }
        if !entity_exists(h, call)? {
            return Err(SpawnFailure::EntityMissing);
        }
        self.check_entity_identity(h, call)?;
        let position = position(call(Native::GetEntityCoords, &[h[0], h[1], 1])?);
        if !position.into_iter().all(f32::is_finite) {
            return Err(SpawnFailure::PositionMismatch);
        }
        let heading_radians = read_heading(h, call)?;
        let health = call(Native::GetEntityHealth, &h)?[0] as i32;
        if health < 0 {
            return Err(SpawnFailure::InvalidHealth);
        }
        Ok(SpawnEntity {
            handle: h,
            position,
            heading_radians,
            health,
            model: self.receipt.requested_model,
        })
    }

    fn check_entity_identity(
        &self,
        h: Cells,
        call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    ) -> Result<()> {
        if !boolean(call, self.receipt.kind.entity_check(), &h)? {
            return Err(SpawnFailure::WrongEntityKind);
        }
        if call(Native::GetEntityModel, &h)?[0] != self.receipt.requested_model {
            return Err(SpawnFailure::ModelMismatch);
        }
        if !boolean(call, Native::DoesEntityBelongToThisScript, &h)? {
            return Err(SpawnFailure::EntityNotOwned);
        }
        Ok(())
    }

    fn advance_refresh(&mut self, runtime: &mut impl Runtime) -> Result<()> {
        let Refresh::Pending { deadline } = self.refresh else { return Ok(()) };
        let handle = self.entity_handle.ok_or(SpawnFailure::InvalidHandle)?;
        let entity = self.read_entity(handle, &mut |native, args| runtime.call(native, args))?;
        runtime.checkpoint()?;
        self.refresh = Refresh::Complete {
            deadline,
            result: Ok(SpawnObservation { epoch: self.refresh_epoch, entity }),
        };
        Ok(())
    }

    fn advance_delete(&mut self, runtime: &mut impl Runtime) -> Result<()> {
        let h = self
            .entity_handle
            .ok_or(SpawnFailure::InvalidHandle)?
            .to_cells();
        let mut call = |native, args: &[u64]| runtime.call(native, args);
        let Some(mut receipt) = self.receipt.delete else {
            return Ok(());
        };
        match self.delete {
            DeleteStep::Enter | DeleteStep::ConfirmAbsence => {
                if self.receipt.player.is_some_and(|player| player.handle == h) {
                    return Err(SpawnFailure::InvalidHandle);
                }
                let exists = entity_exists(h, &mut call)?;
                if exists {
                    self.delete = DeleteStep::Enter;
                    self.check_entity_identity(h, &mut call)?;
                }
                if !exists && self.is_relative() {
                    runtime.checkpoint()?;
                    self.confirm_absence(receipt);
                    return Ok(());
                }
                let player = call(Native::PlayerPedId, &[])?;
                if player == [0; 2] || (self.is_relative() && player[0] == 0) || h == player {
                    return Err(SpawnFailure::PlayerUnavailable);
                }
                if !exists {
                    runtime.checkpoint()?;
                    if matches!(self.delete, DeleteStep::ConfirmAbsence) {
                        self.confirm_absence(receipt);
                    } else {
                        self.delete = DeleteStep::ConfirmAbsence;
                    }
                    return Ok(());
                }
                let native = match self.receipt.kind {
                    SpawnKind::Ped => {
                        if boolean(&mut call, Native::IsPedInAnyVehicle, &[h[0], h[1], 0, 0, 0])? {
                            return Err(SpawnFailure::EntityOccupied);
                        }
                        Native::DeletePed
                    }
                    SpawnKind::Vehicle => {
                        if call(Native::GetVehicleNumberOfPassengers, &h)?[0] != 0
                            || call(Native::GetPedInVehicleSeat, &[h[0], h[1], u64::from(u32::MAX)])?
                                != [0; 2]
                        {
                            return Err(SpawnFailure::EntityOccupied);
                        }
                        Native::DeleteVehicle
                    }
                };
                self.delete_buffer = Handle::from_cells(h);
                let pointer = std::ptr::addr_of_mut!(self.delete_buffer) as u64;
                let result = call(native, &[pointer]);
                receipt.may_have_started =
                    result.is_ok() || result.as_ref().is_err_and(|error| error.may_have_entered());
                self.receipt.delete = Some(receipt);
                result?;
                runtime.checkpoint()?;
                if self.delete_buffer.is_valid() {
                    return Err(SpawnFailure::DeleteHandleNotCleared);
                }
                self.delete = DeleteStep::Verify { polls: 0 };
            }
            DeleteStep::Verify { polls } => {
                let exists = entity_exists(h, &mut call)?;
                runtime.checkpoint()?;
                if !exists {
                    receipt.status = WorldStatusV1::Ok;
                    self.finish_delete(receipt);
                } else if polls + 1 >= MAX_DELETE_POLLS {
                    return Err(SpawnFailure::DeleteVerificationLimit);
                } else {
                    self.delete = DeleteStep::Verify { polls: polls + 1 };
                }
            }
        }
        Ok(())
    }

    fn confirm_absence(&mut self, mut receipt: SpawnDeleteReceipt) {
        receipt.status = WorldStatusV1::NotFound;
        receipt.failure = Some(SpawnFailure::EntityMissing);
        self.finish_delete(receipt);
    }

    fn finish_delete(&mut self, receipt: SpawnDeleteReceipt) {
        self.receipt.delete = Some(receipt);
        self.entity_handle = None;
        self.delete_deadline = None;
    }
}

fn position(cells: Cells) -> [f32; 3] {
    let vector = Vector::from_cells(cells);
    [vector.x, vector.y, vector.z]
}

fn read_player(
    call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
    require_low_word: bool,
) -> Result<SpawnPlayer> {
    let h = call(Native::PlayerPedId, &[])?;
    if h == [0; 2] || (require_low_word && h[0] == 0) || !boolean(call, Native::DoesEntityExist, &h)? {
        return Err(SpawnFailure::PlayerUnavailable);
    }
    let position = position(call(Native::GetEntityCoords, &[h[0], h[1], 1])?);
    if !position.into_iter().all(f32::is_finite) {
        return Err(SpawnFailure::InvalidPlacement);
    }
    Ok(SpawnPlayer {
        handle: h,
        position,
        heading_radians: read_heading(h, call)?,
    })
}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn read_player_snapshot(
    call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>,
) -> Result<SpawnEntity> {
    let player = read_player(call, true)?;
    let health = call(Native::GetEntityHealth, &player.handle)?[0] as i32;
    if health < 0 {
        return Err(SpawnFailure::InvalidHealth);
    }
    let model = call(Native::GetEntityModel, &player.handle)?[0];
    if model == 0 {
        return Err(SpawnFailure::InvalidModel);
    }
    if call(Native::PlayerPedId, &[])? != player.handle {
        return Err(SpawnFailure::PlayerUnavailable);
    }
    Ok(SpawnEntity {
        handle: player.handle,
        position: player.position,
        heading_radians: player.heading_radians,
        health,
        model,
    })
}

fn read_heading(h: Cells, call: &mut impl FnMut(Native, &[u64]) -> Result<Cells>) -> Result<f32> {
    let heading = f32::from_bits(call(Native::GetEntityHeading, &h)?[0] as u32);
    if heading.is_finite() && heading.abs() <= std::f32::consts::TAU + 0.001 {
        Ok(heading)
    } else {
        Err(SpawnFailure::InvalidPlacement)
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;

    const ENTITY: Cells = [0, 120];

    fn spawning_with_entity(now: Instant) -> Transaction {
        let mut tx = Transaction::new(SpawnTicket::from_raw(1), SpawnKind::Vehicle, 1, [0.0; 3], 0.0, 1_000, now);
        tx.spawn = SpawnStep::Readback;
        tx.receipt.may_have_started = true;
        tx.entity_handle = Some(Handle::from_cells(ENTITY));
        tx
    }

    #[test]
    fn vise_spawn_late_expiry_schedules_cleanup_for_a_known_entity() {
        let now = Instant::now();
        let mut tx = spawning_with_entity(now);
        let after_drain = now + Duration::from_secs(1) + DRAIN_TIMEOUT;

        assert_eq!(tx.entry_deadline(), Some(now + Duration::from_secs(1)));
        tx.expire(after_drain);

        assert_eq!(tx.receipt.failure, Some(SpawnFailure::DeadlineExpired));
        assert_eq!(tx.receipt.delete.unwrap().status, WorldStatusV1::NotReady);
        assert!(tx.receipt.retained);
        assert_eq!(tx.release_status(), WorldStatusV1::NotReady);
        assert_eq!(tx.entry_deadline(), Some(after_drain + Duration::from_secs(1)));
    }

    #[test]
    fn vise_spawn_frame_lookup_timeout_does_not_restart_the_drain() {
        let now = Instant::now();
        let mut tx = spawning_with_entity(now);
        let after_drain = now + Duration::from_secs(1) + DRAIN_TIMEOUT;

        tx.fail_hit(SpawnFailure::DeadlineExpired, after_drain);

        assert_eq!(tx.receipt.failure, Some(SpawnFailure::DeadlineExpired));
        assert_eq!(tx.request_delete(after_drain), WorldStatusV1::NotReady);
        assert_eq!(tx.entry_deadline(), Some(after_drain + Duration::from_secs(1)));
    }

    #[test]
    fn vise_spawn_abandoned_pin_keeps_the_slot_and_blocks_delete() {
        let now = Instant::now();
        let mut tx = spawning_with_entity(now);
        tx.holder = [0x8000_0002, 0, 0, 0];
        tx.model.hold = ModelHold::Acquired;
        tx.uncertain_create = true;
        tx.cancel(now);
        let after_drain = now + DRAIN_TIMEOUT;
        tx.expire(after_drain);

        assert_eq!(tx.request_delete(after_drain), WorldStatusV1::BadState);
        assert_eq!(tx.release_status(), WorldStatusV1::Fault);
        assert_eq!(tx.holder[0], 0x8000_0002);
        assert!(tx.model.hold == ModelHold::Acquired);
        assert!(tx.receipt.delete.is_none());
    }

    struct DeleteRuntime {
        exists: bool,
        over_budget: bool,
        delete_calls: u8,
    }

    impl Runtime for DeleteRuntime {
        fn check_creator(&self, _: SpawnKind) -> Result<()> { unreachable!() }
        fn owns_streaming_requests(&self) -> bool { unreachable!() }
        fn find_token(&mut self, _: SpawnKind) -> Result<Option<u32>> { unreachable!() }
        fn check_token(&mut self, _: SpawnKind, _: u32) -> Result<()> { unreachable!() }
        fn pin_task(&mut self, _: u64, _: &mut [u64; 4]) -> Result<()> { unreachable!() }
        fn task_result(&mut self, _: &[u64; 4]) -> Result<Option<TaskCompletion>> { unreachable!() }
        fn unpin_task(&mut self, _: &mut [u64; 4]) -> Result<()> { unreachable!() }
        fn set_entry_deadline(&mut self, _: Option<Instant>) {}

        fn call(&mut self, native: Native, args: &[u64]) -> Result<Cells> {
            match native {
                Native::DoesEntityExist => {
                    assert_eq!(args, ENTITY);
                    Ok([self.exists.into(), 0])
                }
                Native::IsEntityAVehicle | Native::DoesEntityBelongToThisScript | Native::GetEntityModel => Ok([1, 0]),
                Native::PlayerPedId => Ok([8, 80]),
                Native::GetVehicleNumberOfPassengers | Native::GetPedInVehicleSeat => Ok([0; 2]),
                Native::DeleteVehicle => {
                    self.delete_calls += 1;
                    let buffer = args[0] as *mut Handle;
                    // SAFETY: the delete call borrows the transaction's handle buffer.
                    unsafe {
                        assert_eq!(buffer.read().to_cells(), ENTITY);
                        buffer.write(Handle::default());
                    }
                    Ok([0; 2])
                }
                _ => unreachable!("unexpected {native:?}"),
            }
        }

        fn checkpoint(&self) -> Result<()> {
            if self.over_budget {
                Err(SpawnFailure::SpawnBudgetExceeded {
                    native: Native::DoesEntityExist,
                    elapsed_us: Some(NATIVE_ALLOWANCE_US),
                })
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn vise_spawn_delete_does_not_accept_or_retry_over_budget_disappearance() {
        let now = Instant::now();
        let mut tx = spawning_with_entity(now);
        tx.finish_spawn();
        tx.receipt.status = WorldStatusV1::Ok;
        let mut runtime = DeleteRuntime { exists: true, over_budget: false, delete_calls: 0 };
        assert_eq!(tx.release_status(), WorldStatusV1::BadState);
        assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
        tx.advance(10, now, &mut runtime).unwrap();
        assert!(tx.receipt.delete.unwrap().may_have_started);

        runtime.exists = false;
        tx.advance(10, now, &mut runtime).unwrap();
        assert_eq!(tx.release_status(), WorldStatusV1::NotReady);

        runtime.over_budget = true;
        let error = tx.advance(11, now, &mut runtime).unwrap_err();
        assert_eq!(error.status(), WorldStatusV1::SpawnBudgetExceeded);
        assert_eq!(tx.receipt.delete.unwrap().failure, Some(error));
        assert_eq!(tx.release_status(), WorldStatusV1::Fault);

        runtime.over_budget = false;
        tx.advance(12, now, &mut runtime).unwrap();
        assert_eq!(tx.request_delete(now), WorldStatusV1::SpawnBudgetExceeded);
        assert_eq!(tx.release_status(), WorldStatusV1::Fault);
        assert_eq!(runtime.delete_calls, 1);
    }

    #[test]
    fn stalled_delete_hit_refuses_before_delete_entry() {
        let now = Instant::now();
        let mut tx = spawning_with_entity(now);
        tx.finish_spawn();
        tx.receipt.status = WorldStatusV1::Ok;
        assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);

        tx.fail_hit(SpawnFailure::HitBudgetExceeded { elapsed_us: 16_001 }, now);

        let delete = tx.receipt.delete.unwrap();
        assert_eq!(delete.status, WorldStatusV1::StalledHit);
        assert_eq!(delete.failure, Some(SpawnFailure::StalledHit { elapsed_us: 16_001 }));
        assert!(!delete.may_have_started);
        assert!(!delete.retained);
        assert!(tx.receipt.retained);
        assert!(!tx.pending());
        assert_eq!(tx.request_delete(now), WorldStatusV1::StalledHit);
        assert_eq!(tx.release_status(), WorldStatusV1::Fault);
    }

    #[test]
    fn frame_budget_refusal_does_not_strand_model_release() {
        let now = Instant::now();
        let mut tx = Transaction::new(
            SpawnTicket::from_raw(1),
            SpawnKind::Vehicle,
            1,
            [0.; 3],
            0.,
            1_000,
            now,
        );
        tx.spawn = SpawnStep::ReleaseModel;
        tx.model.hold = ModelHold::Acquired;
        tx.receipt.status = WorldStatusV1::SpawnBudgetExceeded;
        tx.receipt.failure = Some(SpawnFailure::SpawnBudgetExceeded {
            native: Native::CreateVehicle,
            elapsed_us: Some(4_001),
        });

        tx.fail_hit(
            SpawnFailure::SpawnBudgetExceeded {
                native: Native::GetFrameCount,
                elapsed_us: Some(2_001),
            },
            now,
        );

        assert!(tx.pending());
        assert_eq!(tx.release_status(), WorldStatusV1::NotReady);
        assert!(matches!(tx.model.hold, ModelHold::Acquired));
    }
}

impl Transaction {
    pub(super) fn take_records(&mut self, now: Instant) -> Option<super::Records> {
        let stream = !self.journal.streamed && matches!(self.spawn, SpawnStep::Done);
        if !stream && self.journal.movement.is_none() && self.journal.refresh.is_none() {
            return None;
        }
        self.journal.elapsed.get_or_insert(now.saturating_duration_since(self.deadline - self.timeout).as_millis().try_into().unwrap_or(u32::MAX));
        let journal = std::mem::take(&mut self.journal);
        self.journal.streamed = true;
        Some(super::Records { receipt: self.receipt, timeout: self.timeout.as_millis(), journal, stream })
    }

    fn advance_observation(&mut self, frame: u32, runtime: &mut impl Runtime) -> Result<()> {
        use super::records::Movement;
        if let Some(dx) = self.move_dx.take() {
            let mut event = Movement { frame, before: None, target: None, observed: None, status: WorldStatusV1::BadState };
            let result = self.move_once(dx, &mut event, runtime);
            event.status = result.map_or_else(SpawnFailure::status, |_| WorldStatusV1::Ok);
            self.journal.movement = Some(event);
            if result.is_ok() { self.verify_move = Some(event); }
            return result;
        }
        let Some(mut event) = self.verify_move.take() else { return self.advance_refresh(runtime) };
        event.frame = frame;
        event.observed = None;
        let result = self.advance_refresh(runtime).and_then(|()| {
            let Refresh::Complete { deadline, result: Ok(obs) } = self.refresh else { return Err(SpawnFailure::EntityMissing) };
            event.observed = Some(obs.entity.position);
            if !matches_target(&event) {
                self.refresh = Refresh::Complete { deadline, result: Err(SpawnFailure::PositionMismatch.status()) };
                return Err(SpawnFailure::PositionMismatch);
            }
            Ok(())
        });
        event.status = result.map_or_else(SpawnFailure::status, |_| WorldStatusV1::Ok);
        self.journal.refresh = Some(event);
        result
    }

    fn move_once(&self, dx: f32, event: &mut super::records::Movement, runtime: &mut impl Runtime) -> Result<()> {
        let h = self.entity_handle.ok_or(SpawnFailure::InvalidHandle)?.to_cells();
        if self.check_refreshable().is_err() || !self.can_delete() || self.delete_after_spawn
            || self.receipt.kind != SpawnKind::Ped || self.receipt.entity.is_none_or(|e| e.handle != h || e.model != self.receipt.requested_model)
            || self.receipt.player.is_none_or(|p| p.handle == h) || !matches!(self.refresh, Refresh::Pending { .. }) {
            return Err(SpawnFailure::InvalidHandle);
        }
        let mut call = |native, args: &[u64]| runtime.call(native, args);
        if !entity_exists(h, &mut call)? { return Err(SpawnFailure::EntityMissing); }
        self.check_entity_identity(h, &mut call)?;
        let player = call(Native::PlayerPedId, &[])?;
        if player == [0;2] || player == h || self.receipt.player.is_none_or(|p| p.handle != player) { return Err(SpawnFailure::PlayerUnavailable); }
        if boolean(&mut call, Native::IsPedInAnyVehicle, &[h[0],h[1],0,0,0])? { return Err(SpawnFailure::EntityOccupied); }
        let before = position(call(Native::GetEntityCoords, &[h[0],h[1],1])?);
        if !valid_world_position(before) { return Err(SpawnFailure::InvalidPlacement); }
        event.before = Some(before);
        let [x,y,z] = before;
        let target = [x+dx,y,z];
        if !valid_world_position(target) || !(0.75..=2.).contains(&dx.abs()) { return Err(SpawnFailure::InvalidPlacement); }
        event.target = Some(target);
        let [xy,z] = Vector::new(target[0],y,z).to_cells();
        call(Native::SetEntityCoords, &[h[0],h[1],xy,z,0,0,0,0,0])?;
        let after = position(call(Native::GetEntityCoords, &[h[0],h[1],1])?);
        runtime.checkpoint()?;
        if valid_world_position(after) { event.observed = Some(after); }
        if !matches_target(event) { return Err(SpawnFailure::PositionMismatch); }
        Ok(())
    }
}

fn matches_target(event: &super::records::Movement) -> bool {
    event.target.zip(event.observed).is_some_and(|(a,b)| {
        a.into_iter().zip(b).map(|(x,y)| (x-y).powi(2)).sum::<f32>() <= 0.25 * 0.25
    })
}
