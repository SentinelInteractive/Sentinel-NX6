use std::num::NonZeroU64;

use sentinel_plugin_abi::SpawnRequestV1;
use sentinel_plugin_abi::WorldStatusV1;
use sentinel_title_tick::vise_native;
use sentinel_title_tick::world_source::{self, SpawnFailure, SpawnKind, SpawnTicket};

use super::{BackendReceipt, SpawnBackend, SpawnProgress, SpawnReadback, Status};

pub(super) struct NativeSpawnBackend;

pub(super) fn available() -> bool {
    cfg!(all(
        feature = "resident-spawn",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    )) && vise_native::enabled()
        && world_source::installed_source().is_some()
}

impl SpawnBackend for NativeSpawnBackend {
    fn player_lane_available(&self) -> bool {
        world_source::spawn_available()
    }

    fn submit(&self, request: SpawnRequestV1) -> Result<NonZeroU64, Status> {
        let kind = match request.kind {
            1 => SpawnKind::Ped,
            2 => SpawnKind::Vehicle,
            _ => return Err(Status::InvalidArgument),
        };
        let (ticket, status) =
            world_source::submit_spawn(kind, request.model, request.offset, request.timeout_ms);
        match (ticket, status) {
            (Some(ticket), WorldStatusV1::NotReady) => {
                NonZeroU64::new(ticket.get()).ok_or(Status::BadState)
            }
            (None, WorldStatusV1::Ok) | (Some(_), _) => Err(Status::BadState),
            (None, error) => Err(map_status(error)),
        }
    }

    fn cancel_before_entry(&self, ticket: NonZeroU64) -> Result<(), Status> {
        world_source::cancel_ped_before_entry(SpawnTicket::from_raw(ticket.get())).map_err(map_status)
    }

    fn poll(&self, ticket: NonZeroU64) -> Result<BackendReceipt, Status> {
        let (receipt, pending) =
            world_source::poll_spawn_with_pending(SpawnTicket::from_raw(ticket.get()))
                .map_err(map_status)?;
        if receipt.ticket.get() != ticket.get() {
            return Err(Status::BadState);
        }
        Ok(BackendReceipt {
            pending,
            kind: match receipt.kind {
                SpawnKind::Ped => 1,
                SpawnKind::Vehicle => 2,
            },
            model: receipt.requested_model,
            spawn: progress(
                receipt.status,
                receipt.failure,
                receipt.may_have_started,
                receipt.retained,
            ),
            entity: receipt.entity.map(|entity| SpawnReadback {
                handle: entity.handle,
                position: entity.position,
                health: entity.health,
                model: entity.model,
                heading_degrees: entity.heading_radians.to_degrees(),
            }),
            delete: receipt.delete.map(|delete| {
                let mut result = progress(
                    delete.status,
                    delete.failure,
                    delete.may_have_started,
                    delete.retained,
                );
                if delete.failure == Some(SpawnFailure::EntityMissing)
                    && !delete.may_have_started
                    && !delete.retained
                {
                    result.status = Status::StaleRequest;
                }
                result
            }),
        })
    }

    fn request_delete(&self, ticket: NonZeroU64, timeout_ms: u32) -> Result<(), Status> {
        world_source::request_spawn_delete_with_timeout(
            SpawnTicket::from_raw(ticket.get()),
            timeout_ms,
        )
        .map_err(map_status)
    }
}

fn progress(
    status: WorldStatusV1,
    failure: Option<SpawnFailure>,
    started: bool,
    retained: bool,
) -> SpawnProgress {
    let status = if failure == Some(SpawnFailure::DeadlineExpired) {
        Status::TimedOut
    } else {
        map_status(status)
    };
    SpawnProgress {
        status,
        may_have_started: started,
        retained,
    }
}

fn map_status(status: WorldStatusV1) -> Status {
    match status {
        WorldStatusV1::Ok => Status::Ok,
        WorldStatusV1::InvalidArgument => Status::InvalidArgument,
        WorldStatusV1::NotFound => Status::NotFound,
        WorldStatusV1::Bounds => Status::Bounds,
        WorldStatusV1::Fault => Status::Fault,
        WorldStatusV1::Unsupported => Status::Unsupported,
        WorldStatusV1::BadState => Status::BadState,
        WorldStatusV1::BadVersion => Status::BadVersion,
        WorldStatusV1::StaleReference => Status::StaleRequest,
        WorldStatusV1::NotReady => Status::NotReady,
        WorldStatusV1::LimitExceeded => Status::LimitExceeded,
        WorldStatusV1::SpawnBudgetExceeded => Status::SpawnBudgetExceeded,
        WorldStatusV1::StalledHit => Status::StalledHit,
    }
}
