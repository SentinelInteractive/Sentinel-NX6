//! Owned-hit ped and vehicle spawn transaction.
//!
//! The portable part of this module owns the request state machine and its
//! failure policy.  The Windows implementation supplies the authenticated
//! program/type-table and task-handle runtime. Receipts contain copied entity
//! handles for the internal host and keep task pointers private.

use sentinel_plugin_abi::WorldStatusV1;

use crate::vise_native::{Native, Status};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnKind {
    Ped,
    Vehicle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnTicket(u64);

impl SpawnTicket {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnPlayer {
    pub handle: [u64; 2],
    pub position: [f32; 3],
    pub heading_radians: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnEntity {
    pub handle: [u64; 2],
    pub position: [f32; 3],
    pub heading_radians: f32,
    pub health: i32,
    pub model: u64,
}

/// One requested readback of a still-owned Ready entity on a later hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnObservation {
    pub epoch: u64,
    pub entity: SpawnEntity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnFailure {
    PlayerUnavailable,
    InvalidPlacement,
    InvalidModel,
    WrongModelKind,
    ModelLoadLimit,
    TaskPollLimit,
    TaskWaitLimit,
    Cancelled,
    DeadlineExpired,
    ClockUnavailable,
    HitBudgetExceeded { elapsed_us: u64 },
    StalledHit { elapsed_us: u64 },
    SpawnBudgetExceeded { native: Native, elapsed_us: Option<u64> },
    LaneRetired,
    ScriptOwnerChanged,
    CollectorMismatch,
    CollectorUnavailable,
    TaskProgramUnavailable,
    TaskTokenUnavailable,
    TaskCapacityUnavailable,
    TaskIdentityMismatch,
    NullTask,
    InvalidTaskPointer,
    PinFailed,
    UnpinFailed,
    TaskRejected { status: u8, error: u64 },
    InvalidHandle,
    EntityMissing,
    WrongEntityKind,
    ModelMismatch,
    PositionMismatch,
    InvalidHealth,
    VisibilityMismatch,
    EntityNotOwned,
    EntityOccupied,
    DeleteHandleNotCleared,
    DeleteVerificationLimit,
    Native { native: Native, status: Status },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnDeleteReceipt {
    pub status: WorldStatusV1,
    pub failure: Option<SpawnFailure>,
    pub may_have_started: bool,
    pub retained: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnReceipt {
    pub ticket: SpawnTicket,
    pub kind: SpawnKind,
    pub requested_model: u64,
    pub requested_position: [f32; 3],
    pub requested_heading_radians: f32,
    pub status: WorldStatusV1,
    pub failure: Option<SpawnFailure>,
    pub may_have_started: bool,
    pub retained: bool,
    pub player: Option<SpawnPlayer>,
    pub entity: Option<SpawnEntity>,
    pub delete: Option<SpawnDeleteReceipt>,
}

pub const MAX_SPAWN_RECEIPTS: usize = 16;
pub(crate) const SPAWN_CAPACITY: usize = 4;
pub(crate) const SPAWN_SLOT_COUNT: usize = SPAWN_CAPACITY + MAX_SPAWN_RECEIPTS;

/// New or updated spawn receipts copied off the title thread.
pub type SpawnEvidence = [Option<SpawnReceipt>; SPAWN_SLOT_COUNT];

// Keep the frame and step journal inside the fixed world snapshot allocation.
pub const TRACE_CAPACITY: usize = 32;
pub type SpawnTraces = [Option<SpawnHitTrace>; TRACE_CAPACITY];

#[derive(Clone, Copy, Default)]
pub struct SpawnHitTrace {
    pub pending_ticket: u64,
    pub frame: Option<u32>,
    pub previous_frame: Option<u32>,
    pub step_before: Option<&'static str>,
    pub step_after: Option<&'static str>,
    pub remaining_ms: Option<u32>,
    pub owner_us: Option<u16>,
    pub collector_us: Option<u16>,
    pub stalled: bool,
    pub thread_sample: Option<(u32, u32)>,
    pub owner_ready: Option<bool>,
    pub owner_failure: Option<&'static str>,
    pub collector_ready: Option<bool>,
    pub index: u64,
    pub qpc: u64,
    pub delta_us: Option<u64>,
    pub work_us: Option<u64>,
    pub calls: u8,
    pub ticket: u64,
    pub paired_ticket: u64,
    pub creator_entered: bool,
    pub requests: u8,
}

#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
mod transaction;

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
mod owned_hit;

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use owned_hit::{SpawnQueue, inspect_dispatch};

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) use transaction::{SpawnHitBudget, read_player_snapshot};

#[cfg(test)]
mod tests;

mod records;
pub use records::{Records, write_nearby};
#[derive(Clone, Copy, Default)]
pub struct CallbackCounts {
    pub arrivals: u32,
    pub omitted: u32,
    pub stalled: u32,
    pub state5: u32,
    pub state6: u32,
    pub state_other: u32,
    pub owner_other: u32,
    pub collector: u32,
    pub selected: u32,
    pub skipped: u32,
    pub expired: u32,
    pub overflow: bool,
}

pub type ObservationBatch = (
    SpawnEvidence,
    [Option<Records>; SPAWN_SLOT_COUNT],
    [Option<(u64, CallbackCounts)>; SPAWN_SLOT_COUNT],
);
