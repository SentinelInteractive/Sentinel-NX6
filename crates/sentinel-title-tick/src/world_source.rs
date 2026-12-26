//! Bounded pool snapshots and an opt-in VISE native sample on owned hits.
//!
//! Parent wiring gates this module with `#[cfg(feature = "t3")]`. The core
//! types in this file compile without Windows: the only item tied to the
//! observer is `on_owned_hit(&VehOwnedHit)`, compiled solely where
//! `VehOwnedHit` exists (`t3` + `resident-t2` + Windows x86_64). Production
//! invocation of the sampling core happens only through that wrapper;
//! tests drive the same private common core with synthetic hits and a fake
//! reader.
//!
//! The default pool-reader table is EMPTY. The existing native scalar
//! 0-argument getters are proven as scalar getters only; they are not entity
//! pool readers and are deliberately not used here (no entity proof). The
//! default reader therefore returns `Unsupported` on every sampled hit
//! and never calls the title, a reader, or the clock. It never fabricates an
//! empty success: `Complete` is reachable only through a proven reader.
//!
//! # Buffer and ownership
//!
//! One preallocated page of [`MAX_RECORDS`] compact records lives behind an
//! `UnsafeCell<Box<[CompactEntity]>>`, allocated in `install` off-VEH
//! (4096 * 56 = 229,376 bytes; control/metadata in `WorldSource` brings the
//! total to <= 262,144 bytes, asserted at compile time). The hit path
//! allocates nothing and touches only one 56-byte stack temporary per slot.
//! Ownership is a `SeqCst` atomic state machine:
//! `EMPTY -> WRITING -> READY -> READING -> EMPTY`. Every sampled attempt —
//! complete, partial, unsupported, or aborted — publishes exactly one
//! terminal page in `READY`; `take_snapshot` (off-VEH only) claims it once
//! and copies it out. Aborted attempts publish metadata only (record count
//! 0), so a partial page is never observable. Polling `take_snapshot`
//! returns `None` when no new attempt has published (or while busy / not
//! installed); the `hit_sequence` carried by each page is the attempted-hit
//! counter value that produced it, so the app can log only new attempts.
//!
//! # Budget caveat
//!
//! The time budget is cooperative: QPC is checked before and after each
//! reader call and once more at publish. A single uninterruptible callback
//! or reader call cannot be preempted; an overrun is detected only after it
//! returns and the attempt then aborts as `BudgetExceeded`. With the empty
//! default table, no title call exists to overrun. VISE samples have a
//! separate one-shot page and a managed-requested heading transaction.
//! Dense VISE reads use one hit for the ped, a later hit for the vehicle,
//! then the owned object lifecycle. Vehicle reads reacquire the player,
//! check the full handle, existence and model, and refresh its position.
//! Each field hit has its own budget. A sparse readiness retry reads ped
//! and vehicle on that hit and exports immediately, with object capture
//! unsupported because later hits cannot be assumed. Nearest objects never
//! substitute for an object created by the owned lifecycle.
//!
//! # Ingestion rule
//!
//! Only `SnapshotOutcome::Complete` is ingestible. `Partial` pages retain
//! their records for diagnosis, but the downstream ABI (`WorldEntityV1`)
//! carries additional kind-specific fields with no validity mask, so partial
//! pages must be rejected. `CopiedSnapshot::to_world_entities` therefore
//! refuses any page whose ABI extra fields have no compact source, rather
//! than promoting missing values to zeros. Absent compact fields are never
//! defaulted to a proven value: flag accessors return `Option<bool>`.

#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::fmt;
use std::sync::OnceLock;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
use std::time::Duration;
use std::time::Instant;

use crate::vise_native::Native;
pub use crate::vise_spawn::{
    MAX_SPAWN_RECEIPTS, SpawnDeleteReceipt, SpawnEntity, SpawnEvidence, SpawnFailure, SpawnKind,
    SpawnObservation, SpawnPlayer, SpawnReceipt, SpawnTicket,
};
#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
use crate::vise_native::{CallResult, Status};
#[cfg(all(
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
use crate::vise_native::Vector;
use sentinel_plugin_abi::{WorldEntityV1, WorldKindV1, WorldStatusV1};

/// Maximum records in one snapshot page.
pub const MAX_RECORDS: usize = 4096;
/// Hard per-buffer ceiling, records plus control/metadata.
pub const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;
/// Default sampling frequency: one attempt per this many owned hits.
pub const DEFAULT_EVERY_HITS: u32 = 120;
/// Locally proven entity-pool readers in production. Structurally zero.
pub const PRODUCTION_PROVEN_ENTITY_READER_COUNT: usize = 0;
/// Exact reason a `player_ped` (and every entity field) is unsupported in
/// production: there is no locally proven entity-pool reader, only proven
/// scalar 0-argument getters with no entity proof.
pub const MISSING_ENTITY_PROOF_REASON: &str = "player_ped unsupported: no locally proven \
     entity-pool reader exists; only scalar 0-arg native getters are proven, \
     with no entity proof";

/// Compact entity record. Exactly 56 bytes, `Copy`, C layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactEntity {
    pub id: u32,
    pub incarnation: u32,
    pub kind: u8,
    pub flags: u8,
    /// Per-field validity mask (`FIELD_*` bits). A clear bit means the
    /// field value beside it is unproven and must not be consumed.
    pub known: u16,
    pub model: u64,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub heading: f32,
    pub health: f32,
}

/// `id` field is valid.
pub const FIELD_ID: u16 = 1 << 0;
/// `incarnation` field is valid.
pub const FIELD_INCARNATION: u16 = 1 << 1;
/// `kind` field is valid.
pub const FIELD_KIND: u16 = 1 << 2;
/// `flags` field (dead / in-vehicle / frozen) is valid.
pub const FIELD_FLAGS: u16 = 1 << 3;
/// `model` field is valid.
pub const FIELD_MODEL: u16 = 1 << 4;
/// `position` field is valid.
pub const FIELD_POSITION: u16 = 1 << 5;
/// `rotation` field is valid.
pub const FIELD_ROTATION: u16 = 1 << 6;
/// `heading` field is valid.
pub const FIELD_HEADING: u16 = 1 << 7;
/// `health` field is valid.
pub const FIELD_HEALTH: u16 = 1 << 8;
/// Every compact field is required for a complete record.
pub const REQUIRED_MASK: u16 = FIELD_ID
    | FIELD_INCARNATION
    | FIELD_KIND
    | FIELD_FLAGS
    | FIELD_MODEL
    | FIELD_POSITION
    | FIELD_ROTATION
    | FIELD_HEADING
    | FIELD_HEALTH;

/// Flags bit: entity is dead. Meaningful only when `FIELD_FLAGS` is known.
pub const FLAG_DEAD: u8 = 1 << 0;
/// Flags bit: entity is in a vehicle. Meaningful only when `FIELD_FLAGS` is known.
pub const FLAG_IN_VEHICLE: u8 = 1 << 1;
/// Flags bit: entity is frozen. Meaningful only when `FIELD_FLAGS` is known.
pub const FLAG_FROZEN: u8 = 1 << 2;
const KNOWN_FLAGS_MASK: u8 = FLAG_DEAD | FLAG_IN_VEHICLE | FLAG_FROZEN;

impl CompactEntity {
    /// All-zero record with `known == 0`: every field is unknown. This value
    /// proves nothing and must never be consumed as a real entity.
    pub const EMPTY: Self = Self {
        id: 0,
        incarnation: 0,
        kind: 0,
        flags: 0,
        known: 0,
        model: 0,
        position: [0.0; 3],
        rotation: [0.0; 3],
        heading: 0.0,
        health: 0.0,
    };

    /// Dead state, or `None` when the flags field is not known. An absent
    /// flags field is never reported as `Some(false)`.
    pub fn dead(&self) -> Option<bool> {
        self.flag(FLAG_DEAD)
    }

    /// In-vehicle state, or `None` when the flags field is not known.
    pub fn in_vehicle(&self) -> Option<bool> {
        self.flag(FLAG_IN_VEHICLE)
    }

    /// Frozen state, or `None` when the flags field is not known.
    pub fn frozen(&self) -> Option<bool> {
        self.flag(FLAG_FROZEN)
    }

    fn flag(&self, bit: u8) -> Option<bool> {
        if self.known & FIELD_FLAGS == 0 {
            None
        } else {
            Some(self.flags & bit != 0)
        }
    }

    /// True when every required field is known.
    pub const fn is_complete(&self) -> bool {
        self.known & REQUIRED_MASK == REQUIRED_MASK
    }

    /// Required fields missing from this record.
    pub const fn missing_mask(&self) -> u16 {
        REQUIRED_MASK & !self.known
    }
}

impl Default for CompactEntity {
    /// Same as [`CompactEntity::EMPTY`]: all zero, `known == 0`.
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Terminal outcome of one copied snapshot page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotOutcome {
    /// Proven page; `missing_fields == 0`. The only ingestible outcome.
    Complete,
    /// Page published but required compact fields are missing. Records are
    /// retained for diagnosis; ingestion must reject the page.
    Partial,
    /// No proven entity reader (production). `player_ped` is `None` for
    /// exactly [`MISSING_ENTITY_PROOF_REASON`].
    Unsupported,
    /// Pool count exceeded [`MAX_RECORDS`]; no slot was read.
    BoundsExceeded,
    /// Pool epoch changed during the attempt; the page was discarded.
    EpochChanged,
    /// A slot incarnation changed (or its record incarnation mismatched).
    IncarnationChanged,
    /// Cooperative QPC budget exceeded (checked before/after reader calls;
    /// a single call cannot be preempted).
    BudgetExceeded,
    /// Reader reported a fault or an inconsistent slot/player index.
    Fault,
    /// Clock unavailable or non-monotonic at a budget/epoch checkpoint.
    ClockUnavailable,
}

impl SnapshotOutcome {
    /// Exact refusal text for app logging, `None` only for `Complete`.
    pub const fn unsupported_reason(self) -> Option<&'static str> {
        match self {
            Self::Complete => None,
            Self::Partial => Some(
                "partial page: required compact fields missing (see missing_fields); \
                 ABI carries no validity mask, ingestion refused",
            ),
            Self::Unsupported => Some(MISSING_ENTITY_PROOF_REASON),
            Self::BoundsExceeded => {
                Some("bounds exceeded: pool count exceeds MAX_RECORDS, no slot read")
            }
            Self::EpochChanged => Some("epoch changed during sampling, partial page discarded"),
            Self::IncarnationChanged => {
                Some("slot incarnation changed during sampling, page discarded")
            }
            Self::BudgetExceeded => Some(
                "cooperative time budget exceeded (checked before/after reader calls; \
                 calls cannot be preempted)",
            ),
            Self::Fault => Some("reader fault or inconsistent slot, page discarded"),
            Self::ClockUnavailable => Some("QPC clock unavailable or non-monotonic"),
        }
    }

    const fn code(self) -> u8 {
        match self {
            Self::Complete => 1,
            Self::Partial => 2,
            Self::Unsupported => 3,
            Self::BoundsExceeded => 4,
            Self::EpochChanged => 5,
            Self::IncarnationChanged => 6,
            Self::BudgetExceeded => 7,
            Self::Fault => 8,
            Self::ClockUnavailable => 9,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Complete,
            2 => Self::Partial,
            3 => Self::Unsupported,
            4 => Self::BoundsExceeded,
            5 => Self::EpochChanged,
            6 => Self::IncarnationChanged,
            7 => Self::BudgetExceeded,
            9 => Self::ClockUnavailable,
            _ => Self::Fault,
        }
    }
}

/// Why a sampling attempt aborted. Published metadata pages and
/// `HitOutcome::Aborted` carry this so the app can distinguish the cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbortReason {
    BoundsExceeded,
    EpochChanged,
    IncarnationChanged,
    BudgetExceeded,
    Fault,
    ClockUnavailable,
}

impl AbortReason {
    const fn snapshot_outcome(self) -> SnapshotOutcome {
        match self {
            Self::BoundsExceeded => SnapshotOutcome::BoundsExceeded,
            Self::EpochChanged => SnapshotOutcome::EpochChanged,
            Self::IncarnationChanged => SnapshotOutcome::IncarnationChanged,
            Self::BudgetExceeded => SnapshotOutcome::BudgetExceeded,
            Self::Fault => SnapshotOutcome::Fault,
            Self::ClockUnavailable => SnapshotOutcome::ClockUnavailable,
        }
    }
}

/// ABI `WorldEntityV1` fields with no compact source, for every kind.
pub const ABI_EXTRA_FIELDS_ALL_KINDS: &[&str] = &["max_health"];
/// ABI extra fields for a ped not in a vehicle (vehicle fields are the
/// canonical zero irrelevant-kind encoding and are not listed).
pub const ABI_EXTRA_FIELDS_PED: &[&str] = &[
    "max_health",
    "ped_gender",
    "ped_is_human",
    "ped_weapon_hash",
    "ped_armor",
];
/// ABI extra fields for a ped in a vehicle, including the vehicle relation.
pub const ABI_EXTRA_FIELDS_PED_IN_VEHICLE: &[&str] = &[
    "max_health",
    "ped_gender",
    "ped_is_human",
    "ped_weapon_hash",
    "ped_armor",
    "vehicle_id",
    "vehicle_generation",
    "vehicle_issuance",
];
/// ABI extra fields for a vehicle.
pub const ABI_EXTRA_FIELDS_VEHICLE: &[&str] = &[
    "max_health",
    "vehicle_engine_running",
    "vehicle_is_plane",
    "vehicle_is_heli",
    "vehicle_is_bike",
    "vehicle_occupants",
    "vehicle_primary_color",
    "vehicle_secondary_color",
    "vehicle_speed",
];
/// ABI extra fields for an object.
pub const ABI_EXTRA_FIELDS_OBJECT: &[&str] =
    &["max_health", "object_is_fragment", "object_physics_active"];

/// Why [`CopiedSnapshot::to_world_entities`] refused. Conversion never
/// promotes a missing value to a zero and reports success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionRefusal {
    /// The page outcome is not `Complete` (includes `Unsupported` and
    /// `Partial`); the parent must handle the refusal, not ingest.
    OutcomeNotComplete(SnapshotOutcome),
    /// Required compact fields are missing (page or record level).
    MissingFields(u16),
    /// ABI extra fields for this record's kind have no compact source.
    /// `fields` names them exactly; see the `ABI_EXTRA_FIELDS_*` lists.
    MissingAbiExtraFields {
        index: usize,
        kind: u8,
        fields: &'static [&'static str],
    },
    /// Record `kind` is not 1 (ped), 2 (vehicle), or 3 (object).
    InvalidKind { index: usize, kind: u8 },
    /// Record carries flag bits outside dead/in-vehicle/frozen.
    InvalidFlags { index: usize, flags: u8 },
    /// Record id is zero or duplicated in the page.
    InvalidId { index: usize, id: u32 },
    /// Record position/rotation/heading/health is not finite.
    NonFiniteField { index: usize },
}

impl fmt::Display for ConversionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutcomeNotComplete(outcome) => {
                write!(f, "snapshot outcome {:?} is not Complete", outcome)
            }
            Self::MissingFields(mask) => {
                write!(f, "required compact fields missing: mask {:#05x}", mask)
            }
            Self::MissingAbiExtraFields {
                index,
                kind,
                fields,
            } => write!(
                f,
                "record {} (kind {}) has no compact source for ABI fields {:?}",
                index, kind, fields
            ),
            Self::InvalidKind { index, kind } => {
                write!(f, "record {} has invalid kind {}", index, kind)
            }
            Self::InvalidFlags { index, flags } => {
                write!(f, "record {} has unknown flag bits {:#04x}", index, flags)
            }
            Self::InvalidId { index, id } => {
                write!(f, "record {} has zero or duplicate id {}", index, id)
            }
            Self::NonFiniteField { index } => {
                write!(f, "record {} has a non-finite numeric field", index)
            }
        }
    }
}

impl std::error::Error for ConversionRefusal {}

/// One copied snapshot page, claimed exactly once by `take_snapshot`.
/// Non-`Complete` outcomes carry an empty `records` (unsupported/aborted)
/// or retained records (`Partial`); only `Complete` may be ingested.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedSnapshot {
    /// Terminal outcome of the attempt that produced this page.
    pub outcome: SnapshotOutcome,
    /// Publication sequence, monotonic per terminal attempt, starting at 1.
    pub sequence: u64,
    /// Attempted-hit counter value that produced this page. Compare across
    /// polls to log only new attempts (unsupported pages publish per sample).
    pub hit_sequence: u64,
    /// Pool epoch observed before sampling; 0 when no epoch was read
    /// (unsupported, or aborted before the epoch checkpoint).
    pub epoch: u64,
    /// The player record, only when the reader identified a player slot
    /// and that record is complete. `None` whenever unsupported.
    pub player_ped: Option<CompactEntity>,
    /// Index of the player record in `records`, when identified.
    pub player_index: Option<u32>,
    /// Copied compact records (retained on `Partial`, empty otherwise).
    pub records: Vec<CompactEntity>,
    /// Aggregate required-fields mask missing across the page;
    /// [`REQUIRED_MASK`] when nothing was proven.
    pub missing_fields: u16,
}

impl CopiedSnapshot {
    /// True only for a `Complete` page with no missing fields.
    pub fn is_complete_ingestible(&self) -> bool {
        self.outcome == SnapshotOutcome::Complete && self.missing_fields == 0
    }

    /// Exact refusal reason for app logging; `None` only when complete.
    /// For `Unsupported` this is [`MISSING_ENTITY_PROOF_REASON`], the exact
    /// `player_ped` unsupported reason.
    pub fn unsupported_reason(&self) -> Option<&'static str> {
        self.outcome.unsupported_reason()
    }

    /// Convert to ABI records off-VEH. Refuses — never zero-promotes — when
    /// the outcome is not `Complete`, fields are missing, a record is
    /// malformed, or (always, today) ABI extra fields for a record's kind
    /// have no compact source: `WorldEntityV1` carries kind-specific fields
    /// beyond the compact record and has no validity mask, so a partial or
    /// extra-field-missing page cannot be represented honestly. Irrelevant
    /// kind fields keep the ABI's canonical zero encoding. The generation
    /// field is the compact incarnation widened (the host re-stamps
    /// generation/issuance on import).
    pub fn to_world_entities(&self) -> Result<Vec<WorldEntityV1>, ConversionRefusal> {
        if self.outcome != SnapshotOutcome::Complete {
            return Err(ConversionRefusal::OutcomeNotComplete(self.outcome));
        }
        if self.missing_fields != 0 {
            return Err(ConversionRefusal::MissingFields(self.missing_fields));
        }
        let mut seen_ids: Vec<u64> = Vec::with_capacity(self.records.len());
        let mut mapped: Vec<WorldEntityV1> = Vec::with_capacity(self.records.len());
        for (index, record) in self.records.iter().enumerate() {
            if !record.is_complete() {
                return Err(ConversionRefusal::MissingFields(record.missing_mask()));
            }
            if record.flags & !KNOWN_FLAGS_MASK != 0 {
                return Err(ConversionRefusal::InvalidFlags {
                    index,
                    flags: record.flags,
                });
            }
            let kind = match record.kind {
                1 => WorldKindV1::Ped,
                2 => WorldKindV1::Vehicle,
                3 => WorldKindV1::Object,
                kind => return Err(ConversionRefusal::InvalidKind { index, kind }),
            };
            let id = u64::from(record.id);
            if record.id == 0 || seen_ids.contains(&id) {
                return Err(ConversionRefusal::InvalidId {
                    index,
                    id: record.id,
                });
            }
            seen_ids.push(id);
            let finite = record
                .position
                .iter()
                .chain(record.rotation.iter())
                .all(|value| value.is_finite())
                && record.heading.is_finite()
                && record.health.is_finite();
            if !finite {
                return Err(ConversionRefusal::NonFiniteField { index });
            }
            // Draft mapping only; discarded by the extra-fields refusal
            // below for every non-empty page. Nothing missing is promoted:
            // the draft is never returned while extras lack a source.
            let entity = WorldEntityV1 {
                size: sentinel_plugin_abi::WORLD_ENTITY_V1_SIZE,
                version: sentinel_plugin_abi::WORLD_VERSION_V1,
                id,
                generation: u64::from(record.incarnation),
                kind: kind as u32,
                model_hash: record.model,
                position: record.position,
                rotation: record.rotation,
                heading: record.heading,
                health: record.health,
                is_dead: u32::from(record.flags & FLAG_DEAD != 0),
                in_vehicle: u32::from(record.flags & FLAG_IN_VEHICLE != 0),
                frozen: u32::from(record.flags & FLAG_FROZEN != 0),
                ..WorldEntityV1::default()
            };
            mapped.push(entity);
        }
        if let Some(first) = self.records.first() {
            let fields = match first.kind {
                1 if first.flags & FLAG_IN_VEHICLE != 0 => ABI_EXTRA_FIELDS_PED_IN_VEHICLE,
                1 => ABI_EXTRA_FIELDS_PED,
                2 => ABI_EXTRA_FIELDS_VEHICLE,
                _ => ABI_EXTRA_FIELDS_OBJECT,
            };
            return Err(ConversionRefusal::MissingAbiExtraFields {
                index: 0,
                kind: first.kind,
                fields,
            });
        }
        Ok(mapped)
    }
}

/// Outcome of one `on_owned_hit` sampling decision. Observe it, or bind it
/// (`let _ = ...`) to acknowledge a throttled/busy hit explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitOutcome {
    /// A page published (complete or partial; see `missing_fields`).
    Published {
        sequence: u64,
        hit_sequence: u64,
        count: u32,
        missing_fields: u16,
    },
    /// Hit counter not aligned to the configured sampling frequency.
    Throttled,
    /// Previous page/metadata not yet taken; attempt skipped, none overwritten.
    Busy,
    /// Empty proven table: metadata published for this attempt, no records,
    /// and no title/reader/clock call was made.
    Unsupported { hit_sequence: u64 },
    /// Attempt aborted; metadata page published, partial records discarded.
    Aborted(AbortReason),
    /// No source installed (free-function path only).
    NotInstalled,
}

/// Why `install` refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallError {
    /// `every_hits == 0` (use [`DEFAULT_EVERY_HITS`]).
    InvalidEveryHits,
    /// `budget_micros == 0` (a zero budget would abort every attempt).
    InvalidBudgetMicros,
    /// A source is already installed process-wide.
    AlreadyInstalled,
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::InvalidEveryHits => "every_hits must be at least 1",
            Self::InvalidBudgetMicros => "budget_micros must be at least 1",
            Self::AlreadyInstalled => "world source already installed",
        };
        f.write_str(text)
    }
}

impl std::error::Error for InstallError {}

const PAGE_EMPTY: u8 = 0;
const PAGE_WRITING: u8 = 1;
const PAGE_READY: u8 = 2;
const PAGE_READING: u8 = 3;
const NO_PLAYER: u32 = u32::MAX;

/// Cooperative clock: `(counter, frequency)` ticks. Crate-private; the
/// production implementation is QPC where available, `None` elsewhere
/// (unreachable in production because the empty proven table returns first).
pub(crate) trait Clock {
    fn now(&self) -> Option<(u64, u64)>;
}

/// Entity-pool reader for a future locally proven table. Crate-private: no
/// public injection API exists, and no title address crosses this trait.
/// A proven implementation must fill `out.known` honestly per field.
pub(crate) trait PoolReader {
    /// False for the empty production table; the core then makes no calls.
    const PROVEN: bool;
    /// Pool epoch; must change whenever pool membership/incarnations churn.
    fn epoch(&self) -> u64;
    /// Number of slots; values above [`MAX_RECORDS`] abort before any read.
    fn slot_count(&self) -> u32;
    /// Current incarnation of `slot`, `None` if the slot is gone/invalid.
    fn slot_incarnation(&self, slot: u32) -> Option<u32>;
    /// Fill `out` for `slot`; `Fault` aborts the whole attempt.
    fn read_slot(&self, slot: u32, out: &mut CompactEntity) -> SlotRead;
    /// Slot index of the player entity, when the reader can identify it.
    fn player_slot(&self) -> Option<u32> {
        None
    }
}

/// Result of one slot read by a [`PoolReader`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotRead {
    Read,
    Fault,
}

/// Production reader: the proven table is empty. Every method is
/// unreachable — the core checks `PROVEN` before any call — and exists only
/// to satisfy the trait without fabricating pool data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NoProvenReaders;

impl PoolReader for NoProvenReaders {
    const PROVEN: bool = false;

    fn epoch(&self) -> u64 {
        0
    }
    fn slot_count(&self) -> u32 {
        0
    }
    fn slot_incarnation(&self, _slot: u32) -> Option<u32> {
        None
    }
    fn read_slot(&self, _slot: u32, _out: &mut CompactEntity) -> SlotRead {
        SlotRead::Fault
    }
}

/// QPC clock where the `resident-t2` Windows surface is compiled; `None`
/// elsewhere. Mirrors the evidence-clock policy in `native_service`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ProductionClock;

impl Clock for ProductionClock {
    fn now(&self) -> Option<(u64, u64)> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
        {
            use windows_sys::Win32::System::Performance::{
                QueryPerformanceCounter, QueryPerformanceFrequency,
            };
            let mut counter = 0i64;
            let mut frequency = 0i64;
            if unsafe { QueryPerformanceCounter(&mut counter) } == 0
                || unsafe { QueryPerformanceFrequency(&mut frequency) } == 0
                || counter <= 0
                || frequency <= 0
            {
                return None;
            }
            Some((counter as u64, frequency as u64))
        }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64")))]
        {
            None
        }
    }
}

/// Generic sampling core shared by the production source (empty proven
/// table) and, in tests, a fake proven reader with a fake clock. The VEH
/// hit path through this core allocates nothing, locks nothing, and logs
/// nothing; it touches the page only under `WRITING` ownership.
pub(crate) struct Core<R, C> {
    every_hits: u32,
    budget_micros: u32,
    state: AtomicU8,
    hit_counter: AtomicU64,
    sequence: AtomicU64,
    page_hit_sequence: AtomicU64,
    page_epoch: AtomicU64,
    page_count: AtomicU32,
    page_missing_fields: AtomicU32,
    page_outcome: AtomicU8,
    page_player_index: AtomicU32,
    records: UnsafeCell<Box<[CompactEntity]>>,
    reader: R,
    clock: C,
}

// SAFETY: `records` is dereferenced only by the `WRITING` owner (hit path)
// or the `READING` owner (take path), claimed by `SeqCst` CAS on `state`
// so exactly one owner exists at a time. All header metadata is atomic,
// the configuration is immutable after construction, and `R`/`C` are
// `Sync` so shared references cannot race inside the reader/clock.
unsafe impl<R: PoolReader + Sync, C: Clock + Sync> Sync for Core<R, C> {}

impl<R: PoolReader, C: Clock> Core<R, C> {
    /// Preallocate the fixed page heap buffer. Off-VEH construction only:
    /// this is the single large allocation of the source's lifetime.
    fn new(reader: R, clock: C, every_hits: u32, budget_micros: u32) -> Self {
        debug_assert!(every_hits > 0 && budget_micros > 0);
        Self {
            every_hits,
            budget_micros,
            state: AtomicU8::new(PAGE_EMPTY),
            hit_counter: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
            page_hit_sequence: AtomicU64::new(0),
            page_epoch: AtomicU64::new(0),
            page_count: AtomicU32::new(0),
            page_missing_fields: AtomicU32::new(0),
            page_outcome: AtomicU8::new(0),
            page_player_index: AtomicU32::new(NO_PLAYER),
            records: UnsafeCell::new(vec![CompactEntity::EMPTY; MAX_RECORDS].into_boxed_slice()),
            reader,
            clock,
        }
    }

    fn claim_writing(&self) -> bool {
        self.state
            .compare_exchange(PAGE_EMPTY, PAGE_WRITING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Publish the terminal page for the owned `WRITING` phase. Returns the
    /// new sequence, or `None` on sequence exhaustion (page back to EMPTY).
    fn publish_page(
        &self,
        outcome: SnapshotOutcome,
        count: u32,
        missing_fields: u16,
        epoch: u64,
        hit_sequence: u64,
        player_index: u32,
    ) -> Option<u64> {
        let sequence =
            match self
                .sequence
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
                    value.checked_add(1)
                }) {
                Ok(previous) => previous + 1,
                Err(_) => {
                    self.state.store(PAGE_EMPTY, Ordering::SeqCst);
                    return None;
                }
            };
        self.page_outcome.store(outcome.code(), Ordering::SeqCst);
        self.page_count.store(count, Ordering::SeqCst);
        self.page_missing_fields
            .store(u32::from(missing_fields), Ordering::SeqCst);
        self.page_epoch.store(epoch, Ordering::SeqCst);
        self.page_hit_sequence.store(hit_sequence, Ordering::SeqCst);
        self.page_player_index.store(player_index, Ordering::SeqCst);
        self.state.store(PAGE_READY, Ordering::SeqCst);
        Some(sequence)
    }

    /// Abort the owned attempt: publish metadata only (count 0), discarding
    /// any partially filled records. The page is claimable exactly once.
    fn abort(&self, reason: AbortReason, epoch: u64, hit_sequence: u64) -> HitOutcome {
        let _ = self.publish_page(
            reason.snapshot_outcome(),
            0,
            REQUIRED_MASK,
            epoch,
            hit_sequence,
            NO_PLAYER,
        );
        HitOutcome::Aborted(reason)
    }

    fn checked_clock_start(&self) -> Result<(u64, u64), AbortReason> {
        match self.clock.now() {
            Some((counter, frequency)) if frequency != 0 => Ok((counter, frequency)),
            _ => Err(AbortReason::ClockUnavailable),
        }
    }

    /// Cooperative budget checkpoint. Never preempts an in-flight call; an
    /// overrun visible at this checkpoint aborts the attempt.
    fn budget_check(&self, start: (u64, u64)) -> Result<(), AbortReason> {
        let (now, _) = self.checked_clock_start()?;
        let elapsed_ticks = now
            .checked_sub(start.0)
            .ok_or(AbortReason::ClockUnavailable)?;
        let elapsed_micros = (u128::from(elapsed_ticks) * 1_000_000) / u128::from(start.1);
        if elapsed_micros > u128::from(self.budget_micros) {
            Err(AbortReason::BudgetExceeded)
        } else {
            Ok(())
        }
    }

    /// Common sampling core. Production reaches this only via
    /// `on_owned_hit(&VehOwnedHit)`; tests call it directly as a synthetic
    /// hit. No allocation, locking, logging, or panic path.
    fn on_hit_common(&self) -> HitOutcome {
        let hit_sequence = self
            .hit_counter
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let every = u64::from(self.every_hits.max(1));
        if hit_sequence % every != 0 {
            return HitOutcome::Throttled;
        }
        // Empty proven table (production): publish per-attempt metadata so
        // pollers log each new attempt once, but make no reader/clock call
        // and fabricate no record. Never a Complete empty success.
        if !R::PROVEN {
            if !self.claim_writing() {
                return HitOutcome::Busy;
            }
            let _ = self.publish_page(
                SnapshotOutcome::Unsupported,
                0,
                REQUIRED_MASK,
                0,
                hit_sequence,
                NO_PLAYER,
            );
            return HitOutcome::Unsupported { hit_sequence };
        }
        if !self.claim_writing() {
            return HitOutcome::Busy;
        }
        // WRITING owned below: every exit publishes a terminal page.
        let start = match self.checked_clock_start() {
            Ok(start) => start,
            Err(reason) => return self.abort(reason, 0, hit_sequence),
        };
        let epoch_before = self.reader.epoch();
        let count = self.reader.slot_count();
        if count > MAX_RECORDS as u32 {
            return self.abort(AbortReason::BoundsExceeded, epoch_before, hit_sequence);
        }
        let player_index = self.reader.player_slot();
        if player_index.is_some_and(|index| index >= count) {
            return self.abort(AbortReason::Fault, epoch_before, hit_sequence);
        }
        let mut missing_fields: u16 = 0;
        for slot in 0..count {
            if let Err(reason) = self.budget_check(start) {
                return self.abort(reason, epoch_before, hit_sequence);
            }
            let incarnation_before = match self.reader.slot_incarnation(slot) {
                Some(incarnation) => incarnation,
                None => return self.abort(AbortReason::Fault, epoch_before, hit_sequence),
            };
            let mut record = CompactEntity::EMPTY;
            if self.reader.read_slot(slot, &mut record) == SlotRead::Fault {
                return self.abort(AbortReason::Fault, epoch_before, hit_sequence);
            }
            if let Err(reason) = self.budget_check(start) {
                return self.abort(reason, epoch_before, hit_sequence);
            }
            if self.reader.slot_incarnation(slot) != Some(incarnation_before) {
                return self.abort(AbortReason::IncarnationChanged, epoch_before, hit_sequence);
            }
            if record.known & FIELD_INCARNATION != 0 && record.incarnation != incarnation_before {
                return self.abort(AbortReason::IncarnationChanged, epoch_before, hit_sequence);
            }
            // SAFETY: the writer owns PAGE_WRITING; `slot < count <=
            // MAX_RECORDS == buffer length`, rechecked via `get_mut`.
            let buffer = unsafe { &mut *self.records.get() };
            match buffer.get_mut(slot as usize) {
                Some(dst) => *dst = record,
                None => return self.abort(AbortReason::BoundsExceeded, epoch_before, hit_sequence),
            }
            missing_fields |= REQUIRED_MASK & !record.known;
        }
        if self.reader.epoch() != epoch_before {
            return self.abort(AbortReason::EpochChanged, epoch_before, hit_sequence);
        }
        if let Err(reason) = self.budget_check(start) {
            return self.abort(reason, epoch_before, hit_sequence);
        }
        let outcome = if missing_fields == 0 {
            SnapshotOutcome::Complete
        } else {
            SnapshotOutcome::Partial
        };
        match self.publish_page(
            outcome,
            count,
            missing_fields,
            epoch_before,
            hit_sequence,
            player_index.unwrap_or(NO_PLAYER),
        ) {
            Some(sequence) => HitOutcome::Published {
                sequence,
                hit_sequence,
                count,
                missing_fields,
            },
            None => HitOutcome::Aborted(AbortReason::Fault),
        }
    }

    /// Claim and copy the READY page once, off-VEH. `None` when no new
    /// attempt has published, while writing/reading, or already taken.
    fn take_snapshot(&self) -> Option<CopiedSnapshot> {
        if self.state.load(Ordering::SeqCst) != PAGE_READY {
            return None;
        }
        if self
            .state
            .compare_exchange(PAGE_READY, PAGE_READING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        // READING owned: header atomics are stable, buffer is exclusively ours.
        let mut outcome = SnapshotOutcome::from_code(self.page_outcome.load(Ordering::SeqCst));
        let count = self.page_count.load(Ordering::SeqCst);
        let mut missing_fields =
            u16::try_from(self.page_missing_fields.load(Ordering::SeqCst)).unwrap_or(REQUIRED_MASK);
        let epoch = self.page_epoch.load(Ordering::SeqCst);
        let hit_sequence = self.page_hit_sequence.load(Ordering::SeqCst);
        let sequence = self.sequence.load(Ordering::SeqCst);
        let player_header = self.page_player_index.load(Ordering::SeqCst);
        let records: Vec<CompactEntity> = if count <= MAX_RECORDS as u32 {
            // SAFETY: READING ownership excludes the writer.
            let buffer = unsafe { &*self.records.get() };
            buffer
                .get(..count as usize)
                .map_or_else(Vec::new, |slice| slice.to_vec())
        } else {
            // Unreachable defensive path: a corrupt count never copies out.
            outcome = SnapshotOutcome::BoundsExceeded;
            missing_fields = REQUIRED_MASK;
            Vec::new()
        };
        let (player_index, player_ped) = match usize::try_from(player_header) {
            Ok(index) if index < records.len() => {
                let record = records[index];
                // An incomplete player record is retained in `records` but
                // never promoted to `player_ped`.
                let ped = if record.is_complete() && record.kind == WorldKindV1::Ped as u8 {
                    Some(record)
                } else {
                    None
                };
                (Some(player_header), ped)
            }
            _ => (None, None),
        };
        self.state.store(PAGE_EMPTY, Ordering::SeqCst);
        Some(CopiedSnapshot {
            outcome,
            sequence,
            hit_sequence,
            epoch,
            player_ped,
            player_index,
            records,
            missing_fields,
        })
    }
}

const VISE_STORAGE_READY: u8 = 0;
#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
const VISE_STORAGE_BUSY: u8 = 1;
#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
const VISE_STORAGE_RETIRED: u8 = 2;

struct ViseCallStorage {
    state: AtomicU8,
    buffer: UnsafeCell<Box<crate::vise_native::CallStorage>>,
}

// SAFETY: Only a ViseCallClaim can borrow the boxed buffer, and it is held
// exclusively until drop. A retired buffer stays allocated in the source.
unsafe impl Sync for ViseCallStorage {}

impl ViseCallStorage {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(VISE_STORAGE_READY),
            buffer: UnsafeCell::new(Box::new(crate::vise_native::CallStorage::new())),
        }
    }
}

#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
impl ViseCallStorage {
    fn claim(&self) -> Option<ViseCallClaim<'_>> {
        self.state
            .compare_exchange(VISE_STORAGE_READY, VISE_STORAGE_BUSY, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        Some(ViseCallClaim(self))
    }

    fn retired(&self) -> bool {
        self.state.load(Ordering::Acquire) == VISE_STORAGE_RETIRED
    }
}

#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
pub(crate) struct ViseCallClaim<'a>(&'a ViseCallStorage);

#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
impl ViseCallClaim<'_> {
    pub(crate) fn invoke(
        &mut self,
        call: impl FnOnce(&mut crate::vise_native::CallStorage) -> CallResult,
    ) -> CallResult {
        if self.0.retired() {
            return CallResult { status: Status::Retired, ret: [0; 2] };
        }
        // SAFETY: The mutable guard owns the sole claim while call runs.
        let result = call(unsafe { &mut **self.0.buffer.get() });
        if matches!(result.status, Status::Faulted | Status::InvalidReturn | Status::Retired) {
            self.0.state.store(VISE_STORAGE_RETIRED, Ordering::Release);
        }
        result
    }
}

#[cfg(any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
impl Drop for ViseCallClaim<'_> {
    fn drop(&mut self) {
        let _ = self.0.state.compare_exchange(
            VISE_STORAGE_BUSY, VISE_STORAGE_READY, Ordering::Release, Ordering::Relaxed,
        );
    }
}

/// Production world snapshot source: empty proven reader table plus the
/// QPC clock. Constructed only by [`install`], off-VEH.
pub struct WorldSource {
    ped_only: bool,
    script_ped: bool,
    core: Core<NoProvenReaders, ProductionClock>,
    vise_state: AtomicU8,
    vise_capture: UnsafeCell<Box<ViseCapture>>,
    call_storage: ViseCallStorage,
    probe_state: AtomicU8,
    probe_deadline: AtomicU64,
    probe_result: UnsafeCell<Box<HeadingProbe>>,
    readiness_attempts: AtomicU32,
    next_player_check: AtomicU64,
    sparse_player_check: AtomicU64,
    player_deadline: AtomicU64,
    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    object_task: UnsafeCell<Box<crate::vise_object::ObjectTask>>,
    #[cfg(all(
        feature = "t3",
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    spawn_queue: Box<crate::vise_spawn::SpawnQueue>,
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    spawn_player: Box<Mutex<SpawnPlayerSamples>>,
}

// State 1 exclusively owns the page. State 4 parks it between task steps.
// State 5 parks a successful empty lookup for either a retry or timed export.
// State 6 parks a dense snapshot before the vehicle read on a later hit.
// States 2 (ready) and 3 (exported) are immutable.
// SAFETY: The state transitions above serialize access to the capture and
// object task. The probe result is immutable once finished.
unsafe impl Sync for WorldSource {}

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
#[derive(Default)]
struct SpawnPlayerSamples {
    next: Option<Instant>,
    latest: Option<Result<SpawnEntity, WorldStatusV1>>,
    sequence: u64,
    sampled_at: Option<Instant>,
}

/// One bounded sampler attempt, including failures and unchanged poses.
#[derive(Clone, Copy, Debug)]
pub struct SpawnPlayerSample {
    pub sequence: u64,
    pub sampled_at: Instant,
    pub result: Result<SpawnEntity, WorldStatusV1>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViseEntity {
    pub handle: [u64; 2],
    pub kind: u8,
    pub known: u16,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub heading: f32,
    pub health: i32,
    pub model: u64,
    pub speed: f32,
    pub speed_known: bool,
}

impl ViseEntity {
    pub const EMPTY: Self = Self {
        handle: [0; 2],
        kind: 0,
        known: 0,
        position: [0.0; 3],
        rotation: [0.0; 3],
        heading: 0.0,
        health: 0,
        model: 0,
        speed: 0.0,
        speed_known: false,
    };

    pub fn readable(&self) -> bool {
        const BASE: u16 = FIELD_KIND
            | FIELD_MODEL
            | FIELD_POSITION
            | FIELD_ROTATION
            | FIELD_HEADING
            | FIELD_HEALTH;
        self.known & BASE == BASE
            && (1..=3).contains(&self.kind)
            && self.handle != [0; 2]
            && self.model != 0
            && self.speed_known
            && self.speed.is_finite()
            && self.speed >= 0.0
            && self
                .position
                .iter()
                .chain(&self.rotation)
                .all(|x| x.is_finite())
            && self.heading.is_finite()
            && self.health >= 0
            && self.health <= 16_777_216
    }
}

/// Diagnostic copy of the bounded native transaction. Missing V4 fields keep
/// this separate from a complete WorldEntityV1; no unknown boolean is guessed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViseCapture {
    pub sampled_unix_ms: u64,
    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    pub object_status: Option<crate::vise_object::ObjectStatus>,
    pub object_steps: u32,
    pub object_unsupported_reason: Option<&'static str>,
    pub snapshot_refusal_reason: Option<&'static str>,
    pub hit_sequence: u64,
    pub records: [ViseEntity; 3],
    pub available: [bool; 3],
    pub attempts: u32,
    pub count: u32,
    pub last_native: crate::vise_native::Native,
    pub last_status: crate::vise_native::Status,
    pub last_return: [u64; 2],
    pub engine_health: Option<f32>,
    pub budget_exceeded: bool,
    pub clock_unavailable: bool,
    pub calls: [ViseCall; 32],
    pub call_count: u32,
    pub preamble_us: u64,
    /// Longest field-read interval on a single hit.
    pub fields_us: u64,
}

pub const VISE_SPARSE_OBJECT_REASON: &str = "vise_object_insufficient_hit_cadence";
pub const VISE_PLAYER_REVALIDATION_REASON: &str = "vise_player_revalidation_failed";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViseCall {
    pub elapsed_us: Option<u64>,
    pub native: crate::vise_native::Native,
    pub status: crate::vise_native::Status,
    pub ret: [u64; 2],
}

impl Default for ViseCall {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl ViseCall {
    const EMPTY: Self = Self {
        elapsed_us: None,
        native: crate::vise_native::Native::PlayerPedId,
        status: crate::vise_native::Status::Disabled,
        ret: [0; 2],
    };
}

pub(crate) fn elapsed_us(start: (u64, u64), end: (u64, u64)) -> Option<u64> {
    if start.1 == 0 || start.1 != end.1 {
        return None;
    }
    let ticks = end.0.checked_sub(start.0)?;
    u64::try_from(u128::from(ticks) * 1_000_000 / u128::from(start.1)).ok()
}

impl ViseCapture {
    /// Off-handler summary. Invalid pages and unqueried kinds have no count.
    pub fn write_summary(
        &self,
        out: &mut impl std::io::Write,
        status: WorldStatusV1,
    ) -> std::io::Result<[String; 3]> {
        let valid = !self.budget_exceeded
            && !self.clock_unavailable
            && self.last_status == crate::vise_native::Status::Ok
            && self.snapshot_refusal_reason.is_none();
        let mut copied = 0;
        let counts = [0, 1, 2].map(|i| {
            if !valid || !self.available[i] {
                return "null".to_owned();
            }
            let count = self
                .records
                .iter()
                .take(self.count as usize)
                .filter(|row| row.kind as usize == i + 1 && row.readable())
                .count();
            copied += count;
            count.to_string()
        });
        let missing = if self.clock_unavailable {
            "snapshot_clock_unavailable"
        } else if self.budget_exceeded {
            "snapshot_refused_budget"
        } else if !valid {
            self.snapshot_refusal_reason
                .unwrap_or("snapshot_native_failed")
        } else if status != WorldStatusV1::Ok {
            "snapshot_publish_failed"
        } else {
            "none"
        };
        let outcome = if valid && status == WorldStatusV1::Ok {
            "Captured"
        } else {
            "Refused"
        };
        // A whole burst can fall between observer polls. Freeze the terminal
        // sample at the page's hit, not a later hit on the closed source.
        writeln!(
            out,
            "{{\"kind\":\"vise_progress\",\"hits\":{},\"attempts\":{},\"state\":3,\"retry_qpc\":0}}",
            self.hit_sequence, self.attempts
        )?;
        if valid && self.available[0] && self.records[0].readable() {
            writeln!(out, "{{\"kind\":\"vise_player_sample\",\"timestamp_unix_ms\":{},\"hit\":{}}}", self.sampled_unix_ms, self.hit_sequence)?;
        }
        let object_reason = self
            .object_unsupported_reason
            .map_or("null".to_owned(), |reason| format!("\"{reason}\""));
        writeln!(
            out,
            "{{\"kind\":\"world_source\",\"mode\":\"vise\",\"outcome\":\"{outcome}\",\"missing\":\"{missing}\",\"hit_sequence\":{},\"attempts\":{},\"status\":{},\"copied_entities\":{},\"ped_count\":{},\"vehicle_count\":{},\"object_count\":{},\"object_unsupported_reason\":{object_reason}}}",
            self.hit_sequence,
            self.attempts,
            status as i32,
            copied,
            counts[0],
            counts[1],
            counts[2]
        )?;
        Ok(counts)
    }

    const EMPTY: Self = Self {
        sampled_unix_ms: 0,
        #[cfg(all(
            feature = "resident-t2",
            windows,
            target_arch = "x86_64",
            target_env = "msvc"
        ))]
        object_status: None,
        object_steps: 0,
        object_unsupported_reason: None,
        snapshot_refusal_reason: None,
        hit_sequence: 0,
        records: [ViseEntity::EMPTY; 3],
        available: [false; 3],
        attempts: 0,
        count: 0,
        last_native: crate::vise_native::Native::PlayerPedId,
        last_status: crate::vise_native::Status::Disabled,
        last_return: [0; 2],
        engine_health: None,
        budget_exceeded: false,
        clock_unavailable: false,
        calls: [ViseCall::EMPTY; 32],
        call_count: 0,
        preamble_us: 0,
        fields_us: 0,
    };
}

#[cfg(all(
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
fn read_vise_entity(
    kind: u8,
    handle: [u64; 2],
    call: &mut impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
) -> ViseEntity {
    let mut entity = ViseEntity {
        handle,
        kind,
        known: FIELD_KIND,
        ..ViseEntity::EMPTY
    };
    let h = handle;
    let Some(v) = call(Native::GetEntityCoords, &[h[0], h[1], 1]) else {
        return entity;
    };
    let v = Vector::from_cells(v);
    entity.position = [v.x, v.y, v.z];
    entity.known |= FIELD_POSITION;
    let Some(v) = call(Native::GetEntityRotation, &[h[0], h[1], 2]) else {
        return entity;
    };
    let v = Vector::from_cells(v);
    entity.rotation = [v.x, v.y, v.z];
    entity.known |= FIELD_ROTATION;
    let Some(v) = call(Native::GetEntityHeading, &h) else {
        return entity;
    };
    entity.heading = f32::from_bits(v[0] as u32);
    entity.known |= FIELD_HEADING;
    let Some(v) = call(Native::GetEntityHealth, &h) else {
        return entity;
    };
    entity.health = v[0] as i32;
    entity.known |= FIELD_HEALTH;
    let Some(v) = call(Native::GetEntityModel, &h) else {
        return entity;
    };
    entity.model = v[0];
    entity.known |= FIELD_MODEL;
    if let Some(v) = call(Native::GetEntitySpeed, &h) {
        entity.speed = f32::from_bits(v[0] as u32);
        entity.speed_known = true;
    }
    entity
}

#[cfg(all(
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
fn closest_vise_vehicle(
    ped: &ViseEntity,
    call: &mut impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
) -> Option<(Option<ViseEntity>, bool, Option<f32>)> {
    if !ped.readable() {
        return Some((None, false, None));
    }
    let [xy, z] = Vector::new(ped.position[0], ped.position[1], ped.position[2]).to_cells();
    let radius = u64::from(80f32.to_bits());
    let found = call(Native::GetClosestVehicle, &[xy, z, radius, 0, 0])?;
    if found == [0; 2] {
        return Some((None, true, None));
    }
    if found == ped.handle {
        return Some((None, false, None));
    }
    if call(Native::DoesEntityExist, &found).map(|v| v[0] as u32) != Some(1) {
        return Some((None, false, None));
    }
    let entity = read_vise_entity(2, found, call);
    let engine_health =
        call(Native::GetVehicleEngineHealth, &found).map(|v| f32::from_bits(v[0] as u32));
    Some((Some(entity), entity.readable(), engine_health))
}

const PROBE_IDLE: u8 = 0;
const PROBE_REQUESTED: u8 = 1;
const PROBE_RUNNING: u8 = 2;
const PROBE_FINISHED: u8 = 3;
const PROBE_EXPORTED: u8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProbeStep {
    #[default]
    NotStarted,
    Entered,
    Mismatch,
    Verified,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HeadingProbe {
    pub calls: [ViseCall; 12],
    pub call_count: usize,
    pub original: Option<f32>,
    pub target: Option<f32>,
    pub after_set: Option<f32>,
    pub after_restore: Option<f32>,
    pub mutation: ProbeStep,
    pub restore: ProbeStep,
    pub failure: Option<(Native, crate::vise_native::Status)>,
    pub budget_exceeded: bool,
    pub clock_unavailable: bool,
}

impl HeadingProbe {
    pub fn status(&self) -> WorldStatusV1 {
        if self.failure.is_some() || self.budget_exceeded || self.clock_unavailable {
            WorldStatusV1::Fault
        } else if self.mutation == ProbeStep::Verified && self.restore == ProbeStep::Verified {
            WorldStatusV1::Ok
        } else if self.mutation == ProbeStep::NotStarted {
            WorldStatusV1::Unsupported
        } else {
            WorldStatusV1::Fault
        }
    }
}

fn heading_round_trip(
    ped: &ViseEntity,
    mut call: impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
) -> HeadingProbe {
    let mut result = HeadingProbe::default();
    let h = ped.handle;
    if !ped.readable()
        || ped.kind != 1
        || call(Native::PlayerPedId, &[]) != Some(h)
        || call(Native::DoesEntityExist, &h).map(|v| v[0] as u32) != Some(1)
        || call(Native::GetEntityModel, &h).map(|v| v[0]) != Some(ped.model)
        || call(Native::IsPedInAnyVehicle, &[h[0], h[1], 0, 0, 0]).map(|v| v[0] as u32) != Some(0)
        || !call(Native::GetEntityHealth, &h).is_some_and(|v| v[0] as i32 > 0)
    {
        return result;
    }
    let read = |v: [u64; 2]| f32::from_bits(v[0] as u32);
    let Some(original) = call(Native::GetEntityHeading, &h)
        .map(read)
        .filter(|v| v.abs() <= std::f32::consts::TAU + 0.001)
    else {
        return result;
    };
    // Scarlett returns radians. Turn toward zero to avoid crossing the wrap.
    let target = if original.abs() < 0.05 {
        0.075
    } else {
        original - 0.05 * original.signum()
    };
    result.original = Some(original);
    result.target = Some(target);
    result.mutation = ProbeStep::Entered;
    let args = |value: f32| [h[0], h[1], u64::from(value.to_bits())];
    if call(Native::SetEntityHeading, &args(target)).is_none() {
        return result;
    }
    result.after_set = call(Native::GetEntityHeading, &h).map(read);
    let matches = |a: f32, b: f32| {
        let d = (a - b).abs();
        d < 0.001 || (d - std::f32::consts::TAU).abs() < 0.001
    };
    result.mutation = if result.after_set.is_some_and(|after| matches(after, target)) {
        ProbeStep::Verified
    } else {
        ProbeStep::Mismatch
    };
    // No intervening tick or unrelated game operation. Even a clamped write
    // needs restoration. A native fault always stops the callback chain.
    result.restore = ProbeStep::Entered;
    if call(Native::SetEntityHeading, &args(original)).is_none() {
        return result;
    }
    if let Some(restored) = call(Native::GetEntityHeading, &h).map(read) {
        result.after_restore = Some(restored);
        result.restore = if matches(restored, original) {
            ProbeStep::Verified
        } else {
            ProbeStep::Mismatch
        };
    }
    result
}

/// Managed calls only schedule or inspect the single title-thread transaction.
pub fn request_heading_probe() -> WorldStatusV1 {
    let Some(source) = installed_source() else {
        return WorldStatusV1::Unsupported;
    };
    if !crate::vise_native::enabled()
        || source.vise_state.load(Ordering::Acquire) != 3
        || !source.vise_storage_available()
    {
        return WorldStatusV1::Unsupported;
    }
    // The published page stays immutable. A failed capture permanently
    // retires its call storage, including for direct in-process requests.
    let page = unsafe { &**source.vise_capture.get() };
    if !page.available[0]
        || page.count == 0
        || page.budget_exceeded
        || page.clock_unavailable
        || page.last_status != crate::vise_native::Status::Ok
    {
        return WorldStatusV1::Unsupported;
    }
    if matches!(
        source.probe_state.load(Ordering::Acquire),
        PROBE_IDLE | PROBE_REQUESTED
    ) {
        let Ok((now, hz)) = source.core.checked_clock_start() else {
            return WorldStatusV1::Fault;
        };
        // The managed owner polls once a second with the same issued ped.
        // Renew only on a validated poll, not on unrelated observer hits.
        // Allow one interval of jitter; the hit rechecks identity and model.
        renew_probe_lease(&source.probe_deadline, now, hz);
    }
    match source.probe_state.compare_exchange(
        PROBE_IDLE,
        PROBE_REQUESTED,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Err(PROBE_FINISHED | PROBE_EXPORTED) => unsafe { (*source.probe_result.get()).status() },
        _ => WorldStatusV1::NotReady,
    }
}

fn renew_probe_lease(deadline: &AtomicU64, now: u64, hz: u64) {
    deadline.fetch_max(now.saturating_add(hz.saturating_mul(2)), Ordering::AcqRel);
}

impl WorldSource {
    fn new(every_hits: u32, budget_micros: u32) -> Self {
        Self {
            ped_only: false,
            script_ped: false,
            core: Core::new(NoProvenReaders, ProductionClock, every_hits, budget_micros),
            vise_state: AtomicU8::new(0),
            vise_capture: UnsafeCell::new(Box::new(ViseCapture::EMPTY)),
            call_storage: ViseCallStorage::new(),
            probe_state: AtomicU8::new(PROBE_IDLE),
            probe_deadline: AtomicU64::new(0),
            probe_result: UnsafeCell::new(Box::default()),
            readiness_attempts: AtomicU32::new(0),
            next_player_check: AtomicU64::new(0),
            sparse_player_check: AtomicU64::new(0),
            player_deadline: AtomicU64::new(0),
            #[cfg(all(
                feature = "resident-t2",
                windows,
                target_arch = "x86_64",
                target_env = "msvc"
            ))]
            object_task: UnsafeCell::new(Box::default()),
            #[cfg(all(
                feature = "t3",
                feature = "resident-t2",
                windows,
                target_arch = "x86_64",
                target_env = "msvc"
            ))]
            spawn_queue: Box::new(crate::vise_spawn::SpawnQueue::new()),
            #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
            spawn_player: Box::default(),
        }
    }

    fn vise_storage_available(&self) -> bool {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { !self.call_storage.retired() && !self.spawn_queue.retired() }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { false }
    }

    /// Whether the installed runtime is accepting native spawn requests.
    pub fn spawn_available(&self) -> bool {
        crate::vise_native::enabled() && self.vise_storage_available()
    }

    /// Queue an absolute position and heading in radians for an owned hit.
    pub fn submit_spawn_at(
        &self,
        kind: SpawnKind,
        model: u64,
        position: [f32; 3],
        heading_radians: f32,
        timeout_ms: u32,
    ) -> Result<SpawnTicket, WorldStatusV1> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        {
            if !crate::vise_native::enabled() {
                return Err(WorldStatusV1::Unsupported);
            }
            if self.call_storage.retired() || crate::vise_native::faulted() {
                self.spawn_queue.retire();
                return Err(WorldStatusV1::Fault);
            }
            self.spawn_queue.submit_at(kind, model, position, heading_radians, timeout_ms)
        }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        {
            let _ = (kind, model, position, heading_radians, timeout_ms);
            Err(WorldStatusV1::Unsupported)
        }
    }

    pub fn poll_spawn(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
        self.poll_spawn_with_pending(ticket).map(|(receipt, _)| receipt)
    }

    fn poll_spawn_with_pending(&self, ticket: SpawnTicket) -> Result<(SpawnReceipt, bool), WorldStatusV1> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.poll(ticket) }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { let _ = ticket; Err(WorldStatusV1::Unsupported) }
    }

    pub fn cancel_spawn(&self, ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.cancel(ticket) }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { let _ = ticket; Err(WorldStatusV1::Unsupported) }
    }

    pub fn request_spawn_delete(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.request_delete(ticket) }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { let _ = ticket; WorldStatusV1::Unsupported }
    }

    pub fn release_spawn(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.release(ticket) }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { let _ = ticket; WorldStatusV1::Unsupported }
    }

    pub fn request_spawn_refresh(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.request_refresh(ticket) }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { let _ = ticket; WorldStatusV1::Unsupported }
    }

    pub fn poll_spawn_refresh(&self, ticket: SpawnTicket) -> Result<SpawnObservation, WorldStatusV1> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.poll_refresh(ticket) }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { let _ = ticket; Err(WorldStatusV1::Unsupported) }
    }

    pub fn take_spawn_traces(&self) -> Option<crate::vise_spawn::SpawnTraces> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.take_traces() }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { None }
    }

    pub fn take_observation_batch(&self) -> Option<crate::vise_spawn::ObservationBatch> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.take_batch() }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { None }
    }

    /// Off-handler copy of new terminal receipts and later cleanup updates.
    pub fn take_spawn_evidence(&self) -> Option<SpawnEvidence> {
        #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
        { self.spawn_queue.take_evidence() }
        #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
        { None }
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    fn with_vise_storage(
        &self,
        action: impl FnOnce(&mut ViseCallClaim<'_>) -> HitOutcome,
    ) -> HitOutcome {
        if self.spawn_queue.retired() {
            self.spawn_queue.retire();
            return HitOutcome::Busy;
        }
        let Some(mut claim) = self.call_storage.claim() else {
            return HitOutcome::Busy;
        };
        if self.spawn_queue.retired() {
            self.spawn_queue.retire();
            return HitOutcome::Busy;
        }
        let outcome = action(&mut claim);
        if self.call_storage.retired() || crate::vise_native::faulted() {
            self.spawn_queue.retire();
        }
        outcome
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    fn copy_spawn_player(&self) -> Option<Result<SpawnEntity, WorldStatusV1>> {
        let latest = self.spawn_player.try_lock().ok()?.latest;
        if self.vise_storage_available() {
            latest
        } else {
            Some(Err(WorldStatusV1::Fault))
        }
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    fn copy_spawn_player_sample(&self) -> Option<SpawnPlayerSample> {
        let samples = self.spawn_player.try_lock().ok()?;
        Some(SpawnPlayerSample {
            sequence: samples.sequence,
            sampled_at: samples.sampled_at?,
            result: if self.vise_storage_available() { samples.latest? }
                else { Err(WorldStatusV1::Fault) },
        })
    }

    /// Configured sampling frequency in owned hits.
    pub fn every_hits(&self) -> u32 {
        self.core.every_hits
    }

    /// Configured cooperative budget in microseconds.
    pub fn budget_micros(&self) -> u32 {
        self.core.budget_micros
    }

    /// Claim and copy the latest published attempt, off-VEH. `None` when no
    /// new attempt has published since the last take. In production the
    /// claimed page is always `Unsupported` metadata (see
    /// [`CopiedSnapshot::unsupported_reason`]); it is published once per
    /// sampled attempt and carries the attempt's `hit_sequence`.
    pub fn take_snapshot(&self) -> Option<CopiedSnapshot> {
        self.core.take_snapshot()
    }

    /// Sole production sampling entry: called from the VEH only with the
    /// observer-minted owned-hit authority. Allocates nothing.
    #[must_use = "observe the sampling outcome, or bind it to acknowledge the hit"]
    #[cfg(all(
        feature = "t3",
        feature = "resident-t2",
        windows,
        target_arch = "x86_64"
    ))]
    pub fn on_owned_hit(&self, hit: &crate::native_observer::VehOwnedHit<'_>) -> HitOutcome {
        #[cfg(target_env = "msvc")]
        if crate::vise_native::enabled() {
            let transport = SPAWN_TRANSPORT.get();
            let outcome = self.with_vise_storage(|storage| {
                if (!self.script_ped && self.spawn_queue.advance(&crate::native_observer::script_probe::SpawnHit::main(hit), storage))
                    || (transport.is_some() && self.sample_spawn_player(
                        hit,
                        storage,
                        Instant::now(),
                        crate::native_service::qpc_clock,
                        crate::vise_native::invoke,
                    ))
                {
                    return HitOutcome::Busy;
                }
                self.capture_vise_locked(hit, storage, crate::vise_native::invoke)
            });
            if let Some(advance) = transport {
                advance();
            }
            return outcome;
        }
        let _ = hit;
        self.core.on_hit_common()
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    fn script_ped_work(&self, now: Instant, transport: bool, available: bool) -> Result<(), &'static str> {
        if !self.script_ped || !self.ped_only { return Err("disabled"); }
        if !transport { return Err("transport"); }
        if !available { return Err("unavailable"); }
        if self.vise_state.load(Ordering::Acquire) != 3 { return Err("startup"); }
        let reason = match self.spawn_player.try_lock() {
            Err(_) => "sample_busy",
            Ok(s) if s.sampled_at.is_none() || s.next.is_none() => "unseeded",
            Ok(s) if s.next.is_some_and(|next| now >= next) => return Ok(()),
            Ok(_) => "not_due",
        };
        if self.spawn_queue.needs_script_ped() { Ok(()) } else { Err(reason) }
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn script_ped_ready(&self) -> Result<(), &'static str> {
        self.script_ped_work(Instant::now(), SPAWN_TRANSPORT.get().is_some(), self.spawn_available())
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    pub(crate) fn on_script_ped(&self, hit: &crate::native_observer::script_probe::SpawnHit<'_>) -> Option<&'static str> {
        if hit.worker.is_none() { return Some("dispatch"); }
        if let Err(reason) = self.script_ped_ready() { return Some(reason); }
        let mut action = Some("storage_busy");
        let _ = self.with_vise_storage(|storage| {
            // Give the sampler its own hit budget even while a model is streaming.
            if self.sample_spawn_player(hit, storage, Instant::now(), crate::native_service::qpc_clock,
                crate::vise_native::invoke_spawn) {
                action = Some("sample");
            } else if self.spawn_queue.advance(hit, storage) {
                action = Some("queue");
            } else {
                action = Some("idle");
            }
            HitOutcome::Busy
        });
        action
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    fn sample_spawn_player<H>(
        &self,
        hit: &H,
        storage: &mut ViseCallClaim<'_>,
        now: Instant,
        mut clock: impl FnMut() -> Option<(u64, u64)>,
        mut invoke: impl FnMut(
            &H,
            Native,
            &[u64],
            &mut crate::vise_native::CallStorage,
        ) -> CallResult,
    ) -> bool {
        let Ok(mut samples) = self.spawn_player.try_lock() else { return false };
        if samples.next.is_some_and(|next| now < next) {
            return false;
        }
        samples.next = Some(now + Duration::from_millis(250));
        samples.sequence = samples.sequence.saturating_add(1);
        samples.sampled_at = Some(now);
        let Some(hit_started_at) = clock() else {
            samples.latest = Some(Err(WorldStatusV1::Fault));
            return false;
        };
        let mut budget = crate::vise_spawn::SpawnHitBudget::with_clock(Some(hit_started_at));
        let snapshot = crate::vise_spawn::read_player_snapshot(&mut |native, args| {
            budget.invoke(native, &mut clock, || {
                storage.invoke(|buffer| invoke(hit, native, args, buffer))
            })
        });
        if snapshot.is_err_and(SpawnFailure::retires_lane) {
            self.spawn_queue.retire();
        }
        samples.latest = Some(snapshot.map_err(SpawnFailure::status));
        true
    }

    /// Sample only atomics: the handler may still own the mutable page.
    pub fn vise_progress(&self) -> (u64, u32, u8, u64) {
        (
            self.core.hit_counter.load(Ordering::Acquire),
            self.readiness_attempts.load(Ordering::Acquire),
            self.vise_state.load(Ordering::Acquire),
            self.next_player_check.load(Ordering::Acquire),
        )
    }

    pub fn take_vise_capture(&self) -> Option<ViseCapture> {
        let state = self.vise_state.load(Ordering::Acquire);
        if state == 5 {
            let (now, _) = self.core.checked_clock_start().ok()?;
            if now < self.player_deadline.load(Ordering::Acquire) {
                return None;
            }
        } else if state != 2 {
            return None;
        }
        if self
            .vise_state
            .compare_exchange(state, 3, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return None;
        }
        Some(unsafe { **self.vise_capture.get() })
    }

    pub fn take_heading_probe(&self) -> Option<HeadingProbe> {
        self.probe_state
            .compare_exchange(
                PROBE_FINISHED,
                PROBE_EXPORTED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .ok()?;
        Some(unsafe { **self.probe_result.get() })
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    fn run_heading_probe(
        &self,
        hit: &crate::native_observer::VehOwnedHit<'_>,
        storage: &mut ViseCallClaim<'_>,
    ) {
        use crate::vise_native::Status;
        let page = unsafe { &**self.vise_capture.get() };
        let start = self.core.checked_clock_start();
        let mut failure = None;
        let mut abort = start.err();
        let mut writing = false;
        let mut calls = [ViseCall::EMPTY; 12];
        let mut call_count = 0;
        let mut result = heading_round_trip(&page.records[0], |native, args| {
            let begin = start.ok()?;
            if matches!(failure, Some((_, Status::Faulted | Status::Retired)))
                || begin.0 > self.probe_deadline.load(Ordering::Acquire)
            {
                return None;
            }
            // Treat set, readback, restore, readback as one critical section.
            // A budget expiry must never strand a successful write.
            if !writing {
                abort = self.core.budget_check(begin).err();
                if abort.is_some() {
                    return None;
                }
            }
            writing |= native == Native::SetEntityHeading;
            let before = self.core.checked_clock_start().ok();
            let r = storage.invoke(|buffer| crate::vise_native::invoke(hit, native, args, buffer));
            let after = self.core.checked_clock_start().ok();
            if let Some(slot) = calls.get_mut(call_count) {
                *slot = ViseCall {
                    native,
                    status: r.status,
                    ret: r.ret,
                    elapsed_us: before.zip(after).and_then(|(a, b)| elapsed_us(a, b)),
                };
                call_count += 1;
            }
            if r.status != Status::Ok {
                failure = Some((native, r.status));
                return None;
            }
            Some(r.ret)
        });
        if let Ok(begin) = start {
            abort = abort.or_else(|| self.core.budget_check(begin).err());
        }
        result.failure = failure;
        result.calls = calls;
        result.call_count = call_count;
        result.budget_exceeded = abort == Some(AbortReason::BudgetExceeded);
        result.clock_unavailable = abort == Some(AbortReason::ClockUnavailable);
        unsafe {
            **self.probe_result.get() = result;
        }
        self.probe_state.store(PROBE_FINISHED, Ordering::Release);
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[cfg(test)]
    fn capture_vise_with(
        &self,
        hit: &crate::native_observer::VehOwnedHit<'_>,
        invoke: impl FnMut(
            &crate::native_observer::VehOwnedHit<'_>,
            Native,
            &[u64],
            &mut crate::vise_native::CallStorage,
        ) -> crate::vise_native::CallResult,
    ) -> HitOutcome {
        self.with_vise_storage(|storage| self.capture_vise_locked(hit, storage, invoke))
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    fn capture_vise_locked(
        &self,
        hit: &crate::native_observer::VehOwnedHit<'_>,
        storage: &mut ViseCallClaim<'_>,
        mut invoke: impl FnMut(
            &crate::native_observer::VehOwnedHit<'_>,
            Native,
            &[u64],
            &mut crate::vise_native::CallStorage,
        ) -> crate::vise_native::CallResult,
    ) -> HitOutcome {
        use crate::vise_native::Status;
        if self
            .probe_state
            .compare_exchange(
                PROBE_REQUESTED,
                PROBE_RUNNING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.run_heading_probe(hit, storage);
            return HitOutcome::Busy;
        }
        let hit_sequence = self
            .core
            .hit_counter
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let state = self.vise_state.load(Ordering::Acquire);
        let now = hit.observation().captured_qpc;
        let sparse = state == 5 && now >= self.sparse_player_check.load(Ordering::Relaxed);
        match state {
            0 | 4 | 6 => {}
            5 if now >= self.next_player_check.load(Ordering::Relaxed)
                && (sparse || hit_sequence % u64::from(self.core.every_hits) == 0) => {}
            5 => return HitOutcome::Throttled,
            _ => return HitOutcome::Busy,
        }
        // Only a successful empty player lookup may return to readiness.
        // Refusals, faults, and budget overruns permanently close this path.
        if self
            .vise_state
            .compare_exchange(state, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return HitOutcome::Busy;
        }
        if state == 4 {
            return self.advance_object(hit, storage, hit_sequence);
        }
        if state == 6 {
            return self.resume_vise_vehicle(hit, storage, hit_sequence, invoke);
        }
        let mut page = ViseCapture::EMPTY;
        page.sampled_unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        page.hit_sequence = hit_sequence;
        page.attempts = self.readiness_attempts.fetch_add(1, Ordering::Relaxed) + 1;
        let start = self.core.checked_clock_start();
        page.clock_unavailable = start.is_err();
        let mut fields_start = None;
        let mut stopped = false;
        let mut call = |native, args: &[u64]| {
            if stopped {
                return None;
            }
            let (Ok(begin), Ok(before)) = (start, self.core.checked_clock_start()) else {
                page.clock_unavailable = true;
                stopped = true;
                return None;
            };
            // Only the first player lookup and its existence check are free.
            // Later DoesEntityExist calls belong to the bounded field page.
            if fields_start.is_none() && native == Native::GetEntityCoords {
                fields_start = Some(before);
            }
            let Some(used) = elapsed_us(fields_start.unwrap_or(begin), before) else {
                page.clock_unavailable = true;
                stopped = true;
                return None;
            };
            if fields_start.is_some() && used > u64::from(self.core.budget_micros) {
                page.fields_us = used;
                page.budget_exceeded = true;
                stopped = true;
                return None;
            }
            let result = storage.invoke(|buffer| invoke(hit, native, args, buffer));
            let after = self.core.checked_clock_start().ok();
            let duration = after.and_then(|end| elapsed_us(before, end));
            page.last_native = native;
            page.last_status = result.status;
            page.last_return = result.ret;
            if let Some(dst) = page.calls.get_mut(page.call_count as usize) {
                *dst = ViseCall {
                    elapsed_us: duration,
                    native,
                    status: result.status,
                    ret: result.ret,
                };
                page.call_count += 1;
            }
            if result.status != Status::Ok {
                stopped = true;
            }
            if duration.is_none() {
                page.clock_unavailable = true;
                stopped = true;
            }
            if let Some(total) =
                after.and_then(|end| elapsed_us(fields_start.unwrap_or(begin), end))
            {
                if fields_start.is_some() {
                    page.fields_us = total;
                    page.budget_exceeded = total > u64::from(self.core.budget_micros);
                    stopped |= page.budget_exceeded;
                } else {
                    page.preamble_us = total;
                }
            }
            (!stopped).then_some(result.ret)
        };
        let mut records = [ViseEntity::EMPTY; 3];
        let mut count = 0u32;
        let mut engine_health = None;
        let mut available = [false; 3];
        if let Some(ped) = call(Native::PlayerPedId, &[]) {
            let exists = if ped == [0; 2] {
                Some(0)
            } else {
                call(Native::DoesEntityExist, &ped).map(|v| v[0] as u32)
            };
            match exists {
                Some(0) => available[0] = true,
                Some(1) => {
                    let entity = read_vise_entity(1, ped, &mut call);
                    if entity.readable() {
                        available[0] = true;
                        records[0] = entity;
                        count = 1;
                    }
                }
                _ => {}
            }
        }
        let sparse_vehicle = if !self.ped_only && sparse && count > 0 && available[0] {
            // A sparse retry has no safe promise of another owned hit. Read
            // only the nearby vehicle now; object creation remains exclusively
            // in `advance_object`. The closure itself refuses further native
            // calls if the ped read already stopped or exceeded its budget.
            closest_vise_vehicle(&records[0], &mut call)
        } else {
            None
        };
        drop(call);
        if let Some(begin) = fields_start {
            match self
                .core
                .checked_clock_start()
                .ok()
                .and_then(|end| elapsed_us(begin, end))
            {
                Some(total) => {
                    page.fields_us = page.fields_us.max(total);
                    page.budget_exceeded |= page.fields_us > u64::from(self.core.budget_micros);
                }
                None => page.clock_unavailable = true,
            }
        }
        let valid = !stopped && !page.budget_exceeded && !page.clock_unavailable;
        if valid && self.ped_only && count > 0 {
            page.object_unsupported_reason = Some("ped-only capture");
        } else if valid && sparse && count > 0 && available[0] {
            page.object_unsupported_reason = Some(VISE_SPARSE_OBJECT_REASON);
            match sparse_vehicle {
                Some((Some(vehicle), true, health)) => {
                    records[1] = vehicle;
                    count = 2;
                    available[1] = true;
                    engine_health = health;
                }
                Some((None, vehicle_available, _)) => {
                    // A successful zero handle makes the vehicle query empty.
                    available[1] = vehicle_available;
                }
                _ => {}
            }
        }
        if valid && available[0] && count == 0 && page.attempts < 4096 {
            if let Ok((counter, frequency)) = start {
                // The old 4096 x 100 ms minimum exceeded both fixture and guard.
                // Only a successful empty lookup may close readiness as empty.
                if page.attempts == 1 {
                    self.player_deadline.store(
                        counter.saturating_add(frequency.saturating_mul(120)),
                        Ordering::Relaxed,
                    );
                }
                if counter < self.player_deadline.load(Ordering::Relaxed) {
                    self.next_player_check
                        .store(counter.saturating_add(frequency / 10), Ordering::Release);
                    self.sparse_player_check
                        .store(counter.saturating_add(frequency), Ordering::Relaxed);
                    page.available = available;
                    unsafe { **self.vise_capture.get() = page };
                    self.vise_state.store(5, Ordering::Release);
                    return HitOutcome::Throttled;
                }
            }
        }
        if valid {
            page.available = available;
            page.engine_health = engine_health;
            page.records = records;
            page.count = count;
        }
        unsafe {
            **self.vise_capture.get() = page;
        }
        if !self.ped_only && !sparse && page.count > 0 {
            self.vise_state.store(6, Ordering::Release);
            return HitOutcome::Busy;
        }
        self.vise_state.store(2, Ordering::SeqCst);
        HitOutcome::Published {
            sequence: 1,
            hit_sequence,
            count: page.count,
            missing_fields: REQUIRED_MASK,
        }
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    fn resume_vise_vehicle(
        &self,
        hit: &crate::native_observer::VehOwnedHit<'_>,
        storage: &mut ViseCallClaim<'_>,
        hit_sequence: u64,
        mut invoke: impl FnMut(
            &crate::native_observer::VehOwnedHit<'_>,
            Native,
            &[u64],
            &mut crate::vise_native::CallStorage,
        ) -> crate::vise_native::CallResult,
    ) -> HitOutcome {
        use crate::vise_native::Status;

        let page = unsafe { &mut **self.vise_capture.get() };
        page.hit_sequence = hit_sequence;
        let start = self.core.checked_clock_start();
        let mut stopped = false;
        let expected = page.records[0];
        let mut refreshed_ped = None;
        let mut vehicle_result = None;
        let mut fields_us = 0;
        page.clock_unavailable = start.is_err();
        // The readiness preamble ran on the first hit. All work on this
        // hit, including player revalidation, spends its own field budget.
        let budget_us = u64::from(self.core.budget_micros);
        let mut call = |native, args: &[u64]| {
            if stopped {
                return None;
            }
            let (Ok(begin), Ok(before)) = (start, self.core.checked_clock_start()) else {
                page.clock_unavailable = true;
                stopped = true;
                return None;
            };
            let Some(used) = elapsed_us(begin, before) else {
                page.clock_unavailable = true;
                stopped = true;
                return None;
            };
            if used > budget_us {
                fields_us = used;
                page.budget_exceeded = true;
                stopped = true;
                return None;
            }
            let result = storage.invoke(|buffer| invoke(hit, native, args, buffer));
            let after = self.core.checked_clock_start().ok();
            let duration = after.and_then(|end| elapsed_us(before, end));
            page.last_native = native;
            page.last_status = result.status;
            page.last_return = result.ret;
            if let Some(dst) = page.calls.get_mut(page.call_count as usize) {
                *dst = ViseCall {
                    elapsed_us: duration,
                    native,
                    status: result.status,
                    ret: result.ret,
                };
                page.call_count += 1;
            }
            if let Some(total) = after.and_then(|end| elapsed_us(begin, end)) {
                fields_us = total;
                page.budget_exceeded = total > budget_us;
            } else {
                page.clock_unavailable = true;
            }
            page.clock_unavailable |= duration.is_none();
            stopped = result.status != Status::Ok || page.clock_unavailable || page.budget_exceeded;
            (!stopped).then_some(result.ret)
        };

        if let Some(current) = call(Native::PlayerPedId, &[])
            && current == expected.handle
            && call(Native::DoesEntityExist, &current).map(|v| v[0] as u32) == Some(1)
            && call(Native::GetEntityModel, &current).map(|v| v[0]) == Some(expected.model)
            && let Some(position) = call(Native::GetEntityCoords, &[current[0], current[1], 1])
        {
            let position = Vector::from_cells(position);
            if [position.x, position.y, position.z]
                .iter()
                .all(|value| value.is_finite())
            {
                let ped = ViseEntity {
                    position: [position.x, position.y, position.z],
                    ..expected
                };
                refreshed_ped = Some(ped);
                vehicle_result = closest_vise_vehicle(&ped, &mut call);
            }
        }
        drop(call);

        if let Ok(begin) = start {
            match self
                .core
                .checked_clock_start()
                .ok()
                .and_then(|end| elapsed_us(begin, end))
            {
                Some(total) => {
                    fields_us = fields_us.max(total);
                    page.budget_exceeded |= fields_us > budget_us;
                }
                None => page.clock_unavailable = true,
            }
        }
        page.fields_us = page.fields_us.max(fields_us);

        if stopped || page.budget_exceeded || page.clock_unavailable || refreshed_ped.is_none() {
            if !stopped && !page.budget_exceeded && !page.clock_unavailable {
                page.snapshot_refusal_reason = Some(VISE_PLAYER_REVALIDATION_REASON);
            }
            page.records = [ViseEntity::EMPTY; 3];
            page.available = [false; 3];
            page.count = 0;
        } else if let Some(ped) = refreshed_ped {
            page.records[0] = ped;
            page.available[0] = true;
            page.records[1] = ViseEntity::EMPTY;
            page.available[1] = false;
            page.count = 1;
            if let Some((Some(vehicle), true, health)) = vehicle_result {
                page.records[1] = vehicle;
                page.available[1] = true;
                page.engine_health = health;
                page.count = 2;
            } else if let Some((None, true, _)) = vehicle_result {
                page.available[1] = true;
            }
            self.vise_state.store(4, Ordering::Release);
            return HitOutcome::Busy;
        }
        self.vise_state.store(2, Ordering::Release);
        HitOutcome::Published {
            sequence: 1,
            hit_sequence,
            count: 0,
            missing_fields: REQUIRED_MASK,
        }
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    fn advance_object(
        &self,
        hit: &crate::native_observer::VehOwnedHit<'_>,
        storage: &mut ViseCallClaim<'_>,
        hit_sequence: u64,
    ) -> HitOutcome {
        use crate::vise_native::Status;
        use crate::vise_object::ObjectStatus;
        // The caller has exclusively reclaimed the parked page. The task and
        // holder never move, even when a native faults or a pin times out.
        let page = unsafe { &mut **self.vise_capture.get() };
        let task = unsafe { &mut *self.object_task.get() };
        let start = self.core.checked_clock_start();
        page.object_steps += 1;
        let mut call = |native, args: &[u64]| {
            if page.last_status != Status::Ok || start.is_err() {
                return None;
            }
            let before = self.core.checked_clock_start().ok();
            let result = storage.invoke(|buffer| crate::vise_native::invoke(hit, native, args, buffer));
            let after = self.core.checked_clock_start().ok();
            page.last_native = native;
            page.last_status = result.status;
            page.last_return = result.ret;
            if native != Native::GetFrameCount || result.status != Status::Ok {
                let index = (page.call_count as usize).min(page.calls.len() - 1);
                page.calls[index] = ViseCall {
                    elapsed_us: before.zip(after).and_then(|(a, b)| elapsed_us(a, b)),
                    native,
                    status: result.status,
                    ret: result.ret,
                };
                page.call_count = index as u32 + 1;
            }
            let mut ret = result.ret;
            if native.info().ret == crate::vise_native::RetKind::Bool {
                ret[0] &= 0xffff_ffff;
            }
            (result.status == Status::Ok).then_some(ret)
        };
        let (status, _) = task.advance(hit, &mut call, page.records[0].position);
        // The task validates ownership and existence on the hit that creates the copy.
        if status == ObjectStatus::SnapshotReady && page.object_status != Some(status) {
            if let Some(snapshot) = task
                .snapshot()
                .filter(|snapshot| snapshot.hit_sequence == hit.observation().sequence)
            {
                let h = snapshot.handle.to_cells();
                let mut row = ViseEntity {
                    handle: h,
                    kind: 3,
                    model: snapshot.model,
                    position: snapshot.position,
                    known: FIELD_KIND | FIELD_MODEL | FIELD_POSITION,
                    ..ViseEntity::EMPTY
                };
                if let Some(v) = call(Native::GetEntityRotation, &[h[0], h[1], 2]) {
                    let r = Vector::from_cells(v);
                    row.rotation = [r.x, r.y, r.z];
                    row.known |= FIELD_ROTATION;
                }
                if let Some(v) = call(Native::GetEntityHeading, &h) {
                    row.heading = f32::from_bits(v[0] as u32);
                    row.known |= FIELD_HEADING;
                }
                if let Some(v) = call(Native::GetEntityHealth, &h) {
                    row.health = v[0] as i32;
                    row.known |= FIELD_HEALTH;
                }
                if let Some(v) = call(Native::GetEntitySpeed, &h) {
                    row.speed = f32::from_bits(v[0] as u32);
                    row.speed_known = true;
                }
                let index = page.records[..page.count as usize]
                    .iter()
                    .position(|record| record.kind == 3)
                    .unwrap_or(page.count as usize);
                page.records[index] = row;
                page.count = index as u32 + 1;
                page.available[2] = row.readable();
            }
        }
        page.object_status = Some(status);
        if let Err(reason) = start.and_then(|s| self.core.budget_check(s)) {
            page.budget_exceeded |= reason == AbortReason::BudgetExceeded;
            page.clock_unavailable |= reason == AbortReason::ClockUnavailable;
        }
        if !status.is_terminal()
            && page.last_status == Status::Ok
            && !page.clock_unavailable
            && page.object_steps < 500_000
        {
            self.vise_state.store(4, Ordering::Release);
            return HitOutcome::Busy;
        }
        page.hit_sequence = hit_sequence;
        let count = page.count;
        self.vise_state.store(2, Ordering::Release);
        HitOutcome::Published {
            sequence: 1,
            hit_sequence,
            count,
            missing_fields: REQUIRED_MASK,
        }
    }
}

#[cfg(all(
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
const TASK_BYTES: usize = size_of::<crate::vise_object::ObjectTask>();
#[cfg(not(all(
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
)))]
const TASK_BYTES: usize = 0;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
const SPAWN_QUEUE_BYTES: usize = size_of::<crate::vise_spawn::SpawnQueue>();
#[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
const SPAWN_QUEUE_BYTES: usize = 0;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
const PLAYER_SAMPLE_BYTES: usize = size_of::<Mutex<SpawnPlayerSamples>>();
#[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
const PLAYER_SAMPLE_BYTES: usize = 0;
const WORLD_SOURCE_BYTES: usize = MAX_RECORDS * size_of::<CompactEntity>()
    + size_of::<WorldSource>()
    + size_of::<ViseCapture>()
    + size_of::<crate::vise_native::CallStorage>()
    + size_of::<HeadingProbe>()
    + TASK_BYTES
    + SPAWN_QUEUE_BYTES
    + PLAYER_SAMPLE_BYTES;
const _: () = assert!(size_of::<CompactEntity>() == 56);
const _: () = assert!(size_of::<CompactEntity>() <= 64);
const _: () = assert!(WORLD_SOURCE_BYTES <= MAX_SNAPSHOT_BYTES);

static WORLD_SOURCE: OnceLock<WorldSource> = OnceLock::new();

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
static SPAWN_TRANSPORT: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Register a bounded, nonblocking mailbox pump that receives no title authority.
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub fn register_spawn_transport(
    advance: impl Fn() + Send + Sync + 'static,
) -> Result<(), InstallError> {
    SPAWN_TRANSPORT.set(Box::new(advance)).map_err(|_| InstallError::AlreadyInstalled)
}

/// Install the process-wide production source off-VEH. Allocates the fixed
/// page buffer once. Validation runs before the once-cell is claimed, so a
/// rejected call does not consume the single install.
pub fn install(every_hits: u32, budget_micros: u32) -> Result<(), InstallError> {
    if every_hits == 0 {
        return Err(InstallError::InvalidEveryHits);
    }
    if budget_micros == 0 {
        return Err(InstallError::InvalidBudgetMicros);
    }
    let mut source = WorldSource::new(every_hits, budget_micros);
    source.ped_only = std::env::var("SENTINEL_TRAINER_PED_ONLY").as_deref() == Ok("1")
        && std::env::var("SENTINEL_WORLD_SPAWN").as_deref() == Ok("1");
    source.script_ped = source.ped_only && std::env::var("SENTINEL_RPH6_SCRIPT_PED").as_deref() == Ok("1")
        && std::env::var("SENTINEL_TRAINER_CONSOLE").as_deref() == Ok("1")
        && std::env::var_os("SENTINEL_RPH6_SCRIPT_PROBE").is_none();
    WORLD_SOURCE
        .set(source)
        .map_err(|_| InstallError::AlreadyInstalled)
}

/// The installed production source, if `install` has succeeded.
pub fn installed_source() -> Option<&'static WorldSource> {
    WORLD_SOURCE.get()
}

pub fn spawn_available() -> bool {
    installed_source().is_some_and(WorldSource::spawn_available)
}

/// Submit a world-axis offset applied to the player pose on the creation hit.
pub fn submit_spawn(
    kind: SpawnKind,
    model: u64,
    offset: [f32; 3],
    timeout_ms: u32,
) -> (Option<SpawnTicket>, WorldStatusV1) {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    if crate::vise_native::enabled() && let Some(source) = installed_source() {
        if source.call_storage.retired() || crate::vise_native::faulted() {
            source.spawn_queue.retire();
        }
        return match source.spawn_queue.submit_relative(kind, model, offset, timeout_ms) {
            Ok(ticket) => (Some(ticket), WorldStatusV1::NotReady),
            Err(status) => (None, status),
        };
    }
    let _ = (kind, model, offset, timeout_ms);
    (None, WorldStatusV1::Unsupported)
}

pub fn submit_spawn_at(
    kind: SpawnKind,
    model: u64,
    position: [f32; 3],
    heading_radians: f32,
    timeout_ms: u32,
) -> Result<SpawnTicket, WorldStatusV1> {
    installed_source()
        .ok_or(WorldStatusV1::Unsupported)?
        .submit_spawn_at(kind, model, position, heading_radians, timeout_ms)
}

pub fn poll_spawn(ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
    installed_source()
        .ok_or(WorldStatusV1::Unsupported)?
        .poll_spawn(ticket)
}

/// Copy the receipt and whether its transaction still has owned-hit work in one claim.
pub fn poll_spawn_with_pending(ticket: SpawnTicket) -> Result<(SpawnReceipt, bool), WorldStatusV1> {
    installed_source()
        .ok_or(WorldStatusV1::Unsupported)?
        .poll_spawn_with_pending(ticket)
}

pub fn cancel_spawn(ticket: SpawnTicket) -> Result<SpawnReceipt, WorldStatusV1> {
    installed_source()
        .ok_or(WorldStatusV1::Unsupported)?
        .cancel_spawn(ticket)
}

pub fn request_spawn_delete(ticket: SpawnTicket) -> WorldStatusV1 {
    installed_source().map_or(WorldStatusV1::Unsupported, |source| {
        source.request_spawn_delete(ticket)
    })
}

/// Acknowledge deletion once the ticket has a delete receipt.
pub fn request_spawn_delete_with_timeout(
    ticket: SpawnTicket,
    timeout_ms: u32,
) -> Result<(), WorldStatusV1> {
    if !(1..=sentinel_plugin_abi::SPAWN_MAX_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(WorldStatusV1::InvalidArgument);
    }
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    if crate::vise_native::enabled() && let Some(source) = installed_source() {
        return source.spawn_queue.request_delete_with_timeout(ticket, Duration::from_millis(timeout_ms.into()));
    }
    let _ = ticket;
    Err(WorldStatusV1::Unsupported)
}

/// Copy offset-transport receipts without consuming diagnostic evidence.
pub fn copy_spawn_receipts() -> Option<[Option<SpawnReceipt>; MAX_SPAWN_RECEIPTS]> {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    if let Some(source) = installed_source() {
        return source.spawn_queue.copy_receipts();
    }
    None
}

/// Copy the latest result of the transport's bounded player sampler.
pub fn copy_spawn_player() -> Option<Result<SpawnEntity, WorldStatusV1>> {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    if let Some(source) = installed_source() {
        return source.copy_spawn_player();
    }
    None
}

/// Stop an admitted V6 request without taking cleanup away from the host after entry.
pub fn cancel_ped_before_entry(ticket: SpawnTicket) -> Result<(), WorldStatusV1> {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    {
        installed_source().ok_or(WorldStatusV1::Unsupported)?.spawn_queue.cancel_ped_before_entry(ticket)
    }
    #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
    { let _ = ticket; Err(WorldStatusV1::Unsupported) }
}

/// Copy metadata and fields from the same sampler attempt without consuming it.
pub fn copy_spawn_player_sample() -> Option<SpawnPlayerSample> {
    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    if let Some(source) = installed_source() {
        return source.copy_spawn_player_sample();
    }
    None
}

pub fn release_spawn(ticket: SpawnTicket) -> WorldStatusV1 {
    installed_source().map_or(WorldStatusV1::Unsupported, |source| source.release_spawn(ticket))
}

pub fn request_spawn_refresh(ticket: SpawnTicket) -> WorldStatusV1 {
    installed_source().map_or(WorldStatusV1::Unsupported, |source| source.request_spawn_refresh(ticket))
}

pub fn poll_spawn_refresh(ticket: SpawnTicket) -> Result<SpawnObservation, WorldStatusV1> {
    installed_source()
        .ok_or(WorldStatusV1::Unsupported)?
        .poll_spawn_refresh(ticket)
}

pub fn take_spawn_evidence() -> Option<SpawnEvidence> {
    installed_source().and_then(WorldSource::take_spawn_evidence)
}

/// Claim the latest published attempt from the installed source, off-VEH.
/// `None` when not installed or no new attempt has published.
pub fn take_snapshot() -> Option<CopiedSnapshot> {
    WORLD_SOURCE.get().and_then(WorldSource::take_snapshot)
}

/// Sole production sampling entry: forwards the observer-minted owned-hit
/// authority to the installed source. Allocates nothing. `NotInstalled`
/// when `install` has not run.
#[must_use = "observe the sampling outcome, or bind it to acknowledge the hit"]
#[cfg(all(
    feature = "t3",
    feature = "resident-t2",
    windows,
    target_arch = "x86_64"
))]
pub fn on_owned_hit(hit: &crate::native_observer::VehOwnedHit<'_>) -> HitOutcome {
    match WORLD_SOURCE.get() {
        Some(source) => source.on_owned_hit(hit),
        None => HitOutcome::NotInstalled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    const FAKE_FREQ: u64 = 10_000_000; // 10 ticks per microsecond

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn script_ped_readiness_distinguishes_startup_and_cadence_from_disabled_dispatch() {
        let mut source = WorldSource::new(120, 16_000);
        let now = Instant::now();
        assert_eq!(source.script_ped_work(now, true, true), Err("disabled"));
        source.ped_only = true;
        source.script_ped = true;
        assert_eq!(source.script_ped_work(now, false, true), Err("transport"));
        assert_eq!(source.script_ped_work(now, true, false), Err("unavailable"));
        assert_eq!(source.script_ped_work(now, true, true), Err("startup"));
        source.vise_state.store(3, Ordering::Release);
        assert_eq!(source.script_ped_work(now, true, true), Err("unseeded"));
        {
            let mut s = source.spawn_player.lock().unwrap();
            s.sampled_at = Some(now);
            s.next = Some(now + Duration::from_millis(250));
            assert_eq!(source.script_ped_work(now, true, true), Err("sample_busy"));
        }
        assert_eq!(source.script_ped_work(now, true, true), Err("not_due"));
        assert_eq!(source.script_ped_work(now + Duration::from_millis(250), true, true), Ok(()));
        source.spawn_queue.submit_relative(SpawnKind::Ped, 1, [-2., 0., 0.], 60_000).unwrap();
        assert_eq!(source.script_ped_work(now, true, true), Ok(()));
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn owned_player_sampling_rechecks_identity_and_recovers_at_its_cadence() {
        use crate::native_observer::VehOwnedHit;

        let source = WorldSource::new(120, 500);
        let hit = VehOwnedHit::synthetic(1, 1);
        let start = Instant::now();
        let mut claim = source.call_storage.claim().unwrap();
        let mut sample = |time, x, player, after| {
            let mut handles = [player, after].into_iter();
            let mut ticks = FAKE_FREQ;
            source.sample_spawn_player(
                &hit,
                &mut claim,
                time,
                || {
                    ticks += 6_410;
                    Some((ticks, FAKE_FREQ))
                },
                |_, native, _, _| CallResult {
                    status: Status::Ok,
                    ret: match native {
                        Native::PlayerPedId => handles.next().unwrap(),
                        Native::DoesEntityExist => [1, 0],
                        Native::GetEntityCoords => Vector::new(x, 8.0, 9.0).to_cells(),
                        Native::GetEntityHeading => [u64::from(0.5f32.to_bits()), 0],
                        Native::GetEntityHealth => [201, 0],
                        Native::GetEntityModel => [0xFEDC_BA98_7654_3210, 0],
                        _ => panic!("unexpected sample native {native:?}"),
                    },
                },
            )
        };
        assert!(sample(start, 1.0, [11, 22], [11, 23]));
        assert_eq!(source.spawn_player.lock().unwrap().latest, Some(Err(WorldStatusV1::NotFound)));
        assert!(!sample(start + Duration::from_millis(10), 2.0, [11, 22], [11, 22]));
        assert!(sample(start + Duration::from_millis(250), 3.0, [11, 22], [11, 22]));
        assert_eq!(source.spawn_player.lock().unwrap().latest, Some(Ok(SpawnEntity {
            handle: [11, 22], position: [3.0, 8.0, 9.0], model: 0xFEDC_BA98_7654_3210,
            health: 201, heading_radians: 0.5,
        })));
        let stamped = source.copy_spawn_player_sample().unwrap();
        assert_eq!(stamped.sequence, 2);
        assert_eq!(stamped.sampled_at, start + Duration::from_millis(250));
        assert!(sample(start + Duration::from_millis(500), 3.0, [11, 22], [11, 22]));
        let stationary = source.copy_spawn_player_sample().unwrap();
        assert_eq!(stationary.sequence, 3);
        assert_eq!(stationary.result, stamped.result);
        assert_eq!(stationary.sampled_at, start + Duration::from_millis(500));
    }

    #[test]
    fn vise_sparse_heading_lease_needs_a_recent_poll() {
        let deadline = AtomicU64::new(0);
        renew_probe_lease(&deadline, 0, FAKE_FREQ);
        let sparse_hit = 5 * FAKE_FREQ;
        assert!(deadline.load(Ordering::Acquire) < sparse_hit);
        for poll in 1..=4 {
            renew_probe_lease(&deadline, poll * FAKE_FREQ, FAKE_FREQ);
        }
        renew_probe_lease(&deadline, FAKE_FREQ, FAKE_FREQ);
        let renewed = deadline.load(Ordering::Acquire);
        assert!(renewed > sparse_hit);
        assert!(renewed < 7 * FAKE_FREQ);
        renew_probe_lease(&deadline, u64::MAX - 1, FAKE_FREQ);
        assert_eq!(deadline.load(Ordering::Acquire), u64::MAX);
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_empty_player_deadline_exports_only_observed_zero() {
        use crate::native_observer::VehOwnedHit;
        use crate::vise_native::{CallResult, Status};
        let source = WorldSource::new(1, 1000);
        let empty =
            |_: &VehOwnedHit<'_>, native, _: &[u64], _: &mut crate::vise_native::CallStorage| {
                assert_eq!(native, Native::PlayerPedId);
                CallResult {
                    status: Status::Ok,
                    ret: [0; 2],
                }
            };
        source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), empty);
        assert!(source.take_vise_capture().is_none());
        assert!(source.player_deadline.load(Ordering::Acquire) > 0);
        source.player_deadline.store(1, Ordering::Release);
        let page = source.take_vise_capture().unwrap();
        assert_eq!(
            (page.attempts, page.count, page.available),
            (1, 0, [true, false, false])
        );
        assert!(source.take_vise_capture().is_none());
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_first_hit_and_empty_retry_reach_export() {
        use crate::native_observer::VehOwnedHit;
        use crate::vise_native::{CallResult, Status};
        let source = WorldSource::new(120, 1000);
        let hit = VehOwnedHit::synthetic(1, 1);
        let mut calls = 0;
        source.capture_vise_with(&hit, |native_hit, native, _, _| {
            assert_eq!(native_hit.loaded_base(), 0);
            assert_eq!(native, Native::PlayerPedId);
            calls += 1;
            CallResult {
                status: Status::Ok,
                ret: [0; 2],
            }
        });
        assert_eq!(calls, 1, "an empty first lookup must be observable");
        assert!(source.take_vise_capture().is_none());
        for sequence in 2..=91 {
            source.capture_vise_with(&VehOwnedHit::synthetic(sequence, 2), |_, _, _, _| {
                panic!("burst must respect the player readiness backoff")
            });
        }
        source.capture_vise_with(&VehOwnedHit::synthetic(92, u64::MAX), |_, native, _, _| {
            CallResult {
                status: Status::Ok,
                ret: match native {
                    Native::PlayerPedId => {
                        let (hits, attempts, state, retry) = source.vise_progress();
                        assert_eq!((hits, attempts, state), (92, 2, 1));
                        assert_ne!(retry, 0);
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        [11, 0]
                    }
                    Native::GetClosestVehicle => [22, 0],
                    Native::GetClosestObjectOfType | Native::CreateObject => {
                        panic!("sparse capture must not start object work")
                    }
                    _ => [1, 0],
                },
            }
        });
        let page = source
            .take_vise_capture()
            .expect("sparse retry must not need hit 120");
        assert_eq!((page.attempts, page.hit_sequence, page.count), (2, 92, 2));
        assert_eq!(page.available, [true, true, false]);
        assert_eq!(
            page.object_unsupported_reason,
            Some("vise_object_insufficient_hit_cadence")
        );
        assert_eq!((page.object_status, page.object_steps), (None, 0));
        assert!(page.calls[0].elapsed_us.unwrap() > 1000);
        assert!(page.calls[1].elapsed_us.is_some());
        assert!(!page.budget_exceeded);
        eprintln!(
            "synthetic preamble_us={} fields_us={} calls={:?}",
            page.preamble_us,
            page.fields_us,
            &page.calls[..2]
        );
        assert!(
            page.records[..page.count as usize]
                .iter()
                .all(ViseEntity::readable)
        );
        for sequence in 93..=94 {
            assert_eq!(
                source.capture_vise_with(
                    &VehOwnedHit::synthetic(sequence, u64::MAX),
                    |_, _, _, _| { panic!("an exported sparse page must stay immutable") }
                ),
                HitOutcome::Busy
            );
        }
        assert_eq!(source.vise_progress().0, 94);
        assert!(source.take_vise_capture().is_none());
        let mut out = Vec::new();
        page.write_summary(&mut out, WorldStatusV1::Ok).unwrap();
        let record = String::from_utf8(out).unwrap();
        assert!(record.contains("\"kind\":\"world_source\""));
        assert!(record.contains("\"kind\":\"vise_progress\",\"hits\":92,\"attempts\":2,"));
        assert!(record.contains("\"hit_sequence\":92,\"attempts\":2,"));
        assert!(record.contains("\"ped_count\":1,\"vehicle_count\":1,\"object_count\":null"));
        assert!(
            record
                .contains("\"object_unsupported_reason\":\"vise_object_insufficient_hit_cadence\"")
        );
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    fn vise_snapshot_reply(native: Native) -> crate::vise_native::CallResult {
        use crate::vise_native::{CallResult, Status};
        let ret = match native {
            Native::PlayerPedId => [11, 71],
            Native::GetClosestVehicle => [22, 72],
            Native::GetEntityCoords => Vector::new(1.0, 2.0, 3.0).to_cells(),
            Native::GetEntityRotation => Vector::new(0.0, 0.0, 0.5).to_cells(),
            Native::GetEntityModel => [0xACDE_0123_4567_89AB, 0],
            Native::GetEntityHealth => [99, 0],
            Native::GetEntityHeading | Native::GetEntitySpeed | Native::GetVehicleEngineHealth => {
                [1.0f32.to_bits().into(), 0]
            }
            Native::DoesEntityExist => [1, 0],
            _ => panic!("unexpected snapshot native {native:?}"),
        };
        CallResult {
            status: Status::Ok,
            ret,
        }
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_dense_snapshot_resumes_in_order_before_the_owned_object_path() {
        use crate::native_observer::VehOwnedHit;

        let source = WorldSource::new(120, 16_000);
        let mut first = Vec::new();
        assert_eq!(
            source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
                first.push(native);
                vise_snapshot_reply(native)
            }),
            HitOutcome::Busy
        );
        assert_eq!(source.vise_progress(), (1, 1, 6, 0));
        assert!(
            source.take_vise_capture().is_none(),
            "partial page remains private"
        );
        assert_eq!(
            first,
            [
                Native::PlayerPedId,
                Native::DoesEntityExist,
                Native::GetEntityCoords,
                Native::GetEntityRotation,
                Native::GetEntityHeading,
                Native::GetEntityHealth,
                Native::GetEntityModel,
                Native::GetEntitySpeed,
            ]
        );

        let [xy, z] = Vector::new(1.0, 2.0, 3.0).to_cells();
        let mut second = Vec::new();
        assert_eq!(
            source.capture_vise_with(&VehOwnedHit::synthetic(2, 2), |_, native, args, _| {
                second.push(native);
                match native {
                    Native::PlayerPedId => assert!(args.is_empty()),
                    Native::DoesEntityExist | Native::GetEntityModel => {
                        assert!(args == [11, 71] || args == [22, 72]);
                    }
                    Native::GetClosestVehicle => {
                        assert_eq!(args, [xy, z, 80f32.to_bits().into(), 0, 0]);
                    }
                    Native::GetEntityCoords => {
                        assert!(args == [11, 71, 1] || args == [22, 72, 1]);
                    }
                    Native::GetEntityRotation => assert_eq!(args, [22, 72, 2]),
                    Native::GetEntityHeading
                    | Native::GetEntityHealth
                    | Native::GetEntitySpeed
                    | Native::GetVehicleEngineHealth => assert_eq!(args, [22, 72]),
                    _ => panic!("unexpected dense resume native {native:?}"),
                }
                vise_snapshot_reply(native)
            }),
            HitOutcome::Busy
        );
        assert_eq!(source.vise_progress(), (2, 1, 4, 0));
        assert_eq!(
            second,
            [
                Native::PlayerPedId,
                Native::DoesEntityExist,
                Native::GetEntityModel,
                Native::GetEntityCoords,
                Native::GetClosestVehicle,
                Native::DoesEntityExist,
                Native::GetEntityCoords,
                Native::GetEntityRotation,
                Native::GetEntityHeading,
                Native::GetEntityHealth,
                Native::GetEntityModel,
                Native::GetEntitySpeed,
                Native::GetVehicleEngineHealth,
            ]
        );
        assert!(
            source.take_vise_capture().is_none(),
            "object phase retains dense page"
        );
        // Nothing in the snapshot path dispatches a nearest-object query; only
        // the existing owned lifecycle can populate the object row.
        assert!(!second.contains(&Native::GetClosestObjectOfType));
        assert_eq!(
            source.capture_vise_with(&VehOwnedHit::synthetic(3, 3), |_, native, _, _| {
                panic!("unowned synthetic context must not reach {native:?}")
            }),
            HitOutcome::Busy
        );
        let parked = unsafe { **source.vise_capture.get() };
        assert_eq!(parked.object_steps, 1);
        assert_eq!(
            parked.object_status,
            Some(crate::vise_object::ObjectStatus::WaitingForScript)
        );
        assert!(source.take_vise_capture().is_none());
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_dense_resume_never_uses_a_replaced_or_invalid_player_handle() {
        use crate::native_observer::VehOwnedHit;

        for changed in [
            Native::PlayerPedId,
            Native::DoesEntityExist,
            Native::GetEntityModel,
        ] {
            let source = WorldSource::new(120, 16_000);
            source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
                vise_snapshot_reply(native)
            });
            let mut calls = Vec::new();
            source.capture_vise_with(&VehOwnedHit::synthetic(2, 2), |_, native, args, _| {
                calls.push(native);
                match native {
                    Native::PlayerPedId => assert!(args.is_empty()),
                    _ => assert_eq!(args, [11, 71]),
                }
                let mut reply = vise_snapshot_reply(native);
                if native == changed {
                    match native {
                        Native::PlayerPedId => reply.ret[1] += 1,
                        Native::DoesEntityExist => reply.ret[0] = 0,
                        Native::GetEntityModel => reply.ret[0] ^= 1,
                        _ => unreachable!(),
                    }
                }
                reply
            });
            let expected_calls = match changed {
                Native::PlayerPedId => 1,
                Native::DoesEntityExist => 2,
                Native::GetEntityModel => 3,
                _ => unreachable!(),
            };
            assert_eq!(calls.len(), expected_calls);
            assert_eq!(calls.last(), Some(&changed));
            let page = source
                .take_vise_capture()
                .expect("invalid player ends the page");
            assert_eq!((page.hit_sequence, page.attempts, page.count), (2, 1, 0));
            assert_eq!(page.available, [false; 3]);
            assert_eq!(page.records, [ViseEntity::EMPTY; 3]);
            assert_eq!(page.object_steps, 0);
            assert_eq!(
                page.snapshot_refusal_reason,
                Some(VISE_PLAYER_REVALIDATION_REASON)
            );
            let mut out = Vec::new();
            page.write_summary(&mut out, WorldStatusV1::Unsupported)
                .unwrap();
            let summary = String::from_utf8(out).unwrap();
            assert!(summary.contains("\"outcome\":\"Refused\""));
            assert!(summary.contains("\"missing\":\"vise_player_revalidation_failed\""));
        }
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_dense_resume_fault_does_not_reuse_native_storage() {
        use crate::native_observer::VehOwnedHit;
        use crate::vise_native::{CallResult, Status};

        let source = WorldSource::new(120, 16_000);
        source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
            vise_snapshot_reply(native)
        });
        source.capture_vise_with(&VehOwnedHit::synthetic(2, 2), |_, native, _, _| {
            if native == Native::GetClosestVehicle {
                CallResult {
                    status: Status::Faulted,
                    ret: [0; 2],
                }
            } else {
                vise_snapshot_reply(native)
            }
        });
        let page = source.take_vise_capture().unwrap();
        assert_eq!(
            (page.last_native, page.last_status),
            (Native::GetClosestVehicle, Status::Faulted)
        );
        assert_eq!((page.count, page.available), (0, [false; 3]));
        assert_eq!(
            source.capture_vise_with(&VehOwnedHit::synthetic(3, 3), |_, _, _, _| panic!(
                "faulted native storage must not be retried"
            )),
            HitOutcome::Busy
        );
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_dense_resume_charges_player_revalidation_to_its_budget() {
        use crate::native_observer::VehOwnedHit;

        let budget = 16_000;
        let source = WorldSource::new(120, budget);
        assert_eq!(
            source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
                vise_snapshot_reply(native)
            }),
            HitOutcome::Busy
        );
        let hit = VehOwnedHit::synthetic(2, 2);
        let mut calls = Vec::new();
        source.capture_vise_with(&hit, |_, native, _, _| {
            calls.push(native);
            if native == Native::DoesEntityExist {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            vise_snapshot_reply(native)
        });
        assert_eq!(calls, [Native::PlayerPedId, Native::DoesEntityExist]);
        let page = source.take_vise_capture().expect("resumed budget refusal");
        assert!(page.budget_exceeded && page.fields_us > u64::from(budget));
        assert_eq!((page.hit_sequence, page.attempts, page.count), (2, 1, 0));
        assert_eq!(page.available, [false; 3]);
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn ped_only_skips_nearby_queries_on_first_hit_and_sparse_retry() {
        use crate::native_observer::VehOwnedHit;
        for sparse in [false, true] {
            let mut source = WorldSource::new(120, 16_000);
            source.ped_only = true;
            if sparse {
                source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
                    let mut reply = vise_snapshot_reply(native);
                    reply.ret = [0; 2];
                    reply
                });
            }
            source.capture_vise_with(&VehOwnedHit::synthetic(2, u64::MAX), |_, native, _, _| {
                assert_ne!(native, Native::GetClosestVehicle);
                vise_snapshot_reply(native)
            });
            let page = source.take_vise_capture().expect("player page");
            assert_eq!(page.available, [true, false, false]);
            assert_eq!(page.count, 1);
            assert_eq!(page.object_steps, 0);
        }
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn sparse_retry_retirement_invalidates_the_previous_player_sample() {
        use crate::native_observer::VehOwnedHit;

        for failure in [Status::Faulted, Status::InvalidReturn, Status::Retired] {
            let source = WorldSource::new(120, 16_000);
            let hit = VehOwnedHit::synthetic(1, 1);
            assert_eq!(source.copy_spawn_player(), None);
            source.capture_vise_with(&hit, |_, native, _, _| {
                assert_eq!(native, Native::PlayerPedId);
                CallResult { status: Status::Ok, ret: [0; 2] }
            });
            for index in 2..=90 {
                assert_eq!(source.capture_vise_with(&VehOwnedHit::synthetic(index, 2),
                    |_, _, _, _| panic!("premature retry")), HitOutcome::Throttled);
            }
            let ticket = source.spawn_queue.submit_at(
                SpawnKind::Ped, 1, [1.0, 2.0, 3.0], 0.0, 15_000,
            ).unwrap();
            let cancelled = source.cancel_spawn(ticket).unwrap();
            assert_eq!(cancelled.failure, Some(SpawnFailure::Cancelled));
            assert!(!cancelled.may_have_started);
            let now = Instant::now();
            for (ms, handle) in [(0, [0, 0]), (250, [11, 71])] {
                let mut claim = source.call_storage.claim().unwrap();
                assert!(source.sample_spawn_player(
                    &hit, &mut claim, now + Duration::from_millis(ms), || Some((1, FAKE_FREQ)),
                    |_, native, _, _| match native {
                        Native::PlayerPedId => CallResult { status: Status::Ok, ret: handle },
                        _ => vise_snapshot_reply(native),
                    },
                ));
                if ms == 0 {
                    assert_eq!(source.copy_spawn_player(), Some(Err(WorldStatusV1::NotFound)));
                }
            }
            assert_eq!(source.copy_spawn_player().unwrap().unwrap().handle, [11, 71]);
            source.capture_vise_with(&VehOwnedHit::synthetic(91, u64::MAX), |_, native, _, _| {
                if native == Native::GetClosestVehicle {
                    CallResult { status: failure, ret: [22, 72] }
                } else {
                    vise_snapshot_reply(native)
                }
            });
            let page = source.take_vise_capture().unwrap();
            assert_eq!((page.hit_sequence, page.attempts, page.call_count), (91, 2, 9));
            assert_eq!((page.last_status, page.count, page.available), (failure, 0, [false; 3]));
            assert_eq!(source.poll_spawn(ticket).unwrap().failure, Some(SpawnFailure::Cancelled));
            assert!(source.spawn_queue.retired());
            assert_eq!(source.copy_spawn_player(), Some(Err(WorldStatusV1::Fault)));
        }
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn vise_sparse_vehicle_fault_retires_storage_and_pending_lane() {
        use crate::native_observer::VehOwnedHit;
        use crate::vise_native::{CallResult, Status};

        let source = WorldSource::new(120, 16_000);
        source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
            assert_eq!(native, Native::PlayerPedId);
            CallResult { status: Status::Ok, ret: [0; 2] }
        });
        let ticket = source.spawn_queue.submit_at(
            SpawnKind::Ped, 1, [1.0, 2.0, 3.0], 0.0, 15_000,
        ).unwrap();
        source.capture_vise_with(&VehOwnedHit::synthetic(2, u64::MAX), |_, native, _, _| {
            if native == Native::GetClosestVehicle {
                CallResult { status: Status::Faulted, ret: [0; 2] }
            } else {
                vise_snapshot_reply(native)
            }
        });
        let page = source.take_vise_capture().unwrap();
        assert_eq!((page.attempts, page.last_status, page.count), (2, Status::Faulted, 0));
        assert_eq!(page.last_native, Native::GetClosestVehicle);
        assert_eq!(page.available, [false; 3]);
        assert!(source.call_storage.claim().is_none());
        assert!(source.spawn_queue.retired());
        let receipt = source.poll_spawn(ticket).unwrap();
        assert_eq!(receipt.failure, Some(SpawnFailure::LaneRetired));
        assert!(!receipt.may_have_started);
        assert_eq!(source.capture_vise_with(&VehOwnedHit::synthetic(3, u64::MAX),
            |_, _, _, _| panic!("faulted sparse capture retried")), HitOutcome::Busy);
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn vise_sparse_vehicle_overrun_discards_the_completed_ped() {
        use crate::native_observer::VehOwnedHit;
        use crate::vise_native::{CallResult, Status};

        let budget = 16_000;
        let source = WorldSource::new(120, budget);
        source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
            assert_eq!(native, Native::PlayerPedId);
            CallResult {
                status: Status::Ok,
                ret: [0; 2],
            }
        });
        source.capture_vise_with(&VehOwnedHit::synthetic(2, u64::MAX), |_, native, _, _| {
            if native == Native::GetVehicleEngineHealth {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            vise_snapshot_reply(native)
        });

        let page = source.take_vise_capture().expect("sparse budget refusal");
        assert_eq!(page.last_native, Native::GetVehicleEngineHealth);
        assert!(page.budget_exceeded && page.fields_us > u64::from(budget));
        assert_eq!((page.hit_sequence, page.attempts, page.count), (2, 2, 0));
        assert_eq!(page.records, [ViseEntity::EMPTY; 3]);
        assert_eq!(page.available, [false; 3]);
        assert_eq!(page.engine_health, None);
        assert_eq!(page.object_steps, 0);
    }

    #[cfg(all(
        feature = "resident-t2",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    #[test]
    fn vise_slow_field_still_refuses_the_page() {
        use crate::native_observer::VehOwnedHit;
        use crate::vise_native::{CallResult, Status};
        let source = WorldSource::new(120, 1000);
        source.capture_vise_with(&VehOwnedHit::synthetic(1, 1), |_, native, _, _| {
            if native == Native::GetEntityCoords {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            CallResult {
                status: Status::Ok,
                ret: [1, 0],
            }
        });
        let page = source.take_vise_capture().unwrap();
        assert!(page.budget_exceeded && page.fields_us > 1000);
        assert_eq!(page.call_count, 3);
        let mut out = Vec::new();
        page.write_summary(&mut out, WorldStatusV1::Ok).unwrap();
        let record = String::from_utf8(out).unwrap();
        assert!(record.contains("\"missing\":\"snapshot_refused_budget\""));
        assert!(record.contains("\"copied_entities\":0"));
    }

    #[test]
    fn heading_requires_both_readbacks_and_the_original_player() {
        let ped = ViseEntity {
            handle: [17, 22],
            model: u64::MAX,
            kind: 1,
            known: REQUIRED_MASK,
            speed_known: true,
            ..ViseEntity::EMPTY
        };
        for scenario in 0..5 {
            let mut writes = 0;
            let mut angle = 1.5f32;
            let result = heading_round_trip(&ped, |native, args| {
                match native {
                    Native::PlayerPedId => {
                        return Some(if scenario == 1 { [17, 99] } else { ped.handle });
                    }
                    Native::GetEntityModel => return Some([ped.model, 0]),
                    Native::DoesEntityExist | Native::GetEntityHealth => return Some([1, 0]),
                    Native::IsPedInAnyVehicle => return Some([0, 0]),
                    Native::GetEntityHeading => return Some([angle.to_bits().into(), 0]),
                    Native::SetEntityHeading => {
                        assert_eq!(args[..2], ped.handle);
                        writes += 1;
                        if scenario == 4 {
                            return None;
                        }
                        if (writes, scenario) != (1, 2) && (writes, scenario) != (2, 3) {
                            angle = f32::from_bits(args[2] as u32);
                        }
                    }
                    _ => panic!("unexpected call {native:?}"),
                }
                Some([0, 0])
            });
            assert_eq!(result.status() == WorldStatusV1::Ok, scenario == 0);
            assert_eq!(writes, [2, 0, 2, 2, 1][scenario]);
            if scenario == 0 {
                assert_eq!(result.after_restore, Some(1.5));
            }
        }
    }

    #[derive(Clone)]
    struct FakeTime {
        ticks: Cell<u64>,
    }

    impl FakeTime {
        fn new() -> Self {
            Self {
                ticks: Cell::new(0),
            }
        }
        fn advance(&self, by: u64) {
            self.ticks.set(self.ticks.get().saturating_add(by));
        }
    }

    struct FakeClock {
        time: Rc<FakeTime>,
    }

    impl Clock for FakeClock {
        fn now(&self) -> Option<(u64, u64)> {
            Some((self.time.ticks.get(), FAKE_FREQ))
        }
    }

    struct FakeReader {
        time: Rc<FakeTime>,
        epoch: u64,
        epoch_after: u64,
        epoch_calls: Cell<u32>,
        count: u32,
        count_calls: Cell<u32>,
        records: Vec<CompactEntity>,
        incarnations: RefCell<Vec<u32>>,
        incarnation_calls: Cell<u32>,
        read_calls: Cell<u32>,
        player_calls: Cell<u32>,
        player_slot: Option<u32>,
        fault_slot: Option<u32>,
        advance_per_read: u64,
        shift_incarnation_after_read: Option<u32>,
        shift_done: Cell<bool>,
    }

    impl FakeReader {
        fn new(time: Rc<FakeTime>, records: Vec<CompactEntity>) -> Self {
            let incarnations = records.iter().map(|record| record.incarnation).collect();
            let count = records.len() as u32;
            Self {
                time,
                epoch: 7,
                epoch_after: 7,
                epoch_calls: Cell::new(0),
                count,
                count_calls: Cell::new(0),
                records,
                incarnations: RefCell::new(incarnations),
                incarnation_calls: Cell::new(0),
                read_calls: Cell::new(0),
                player_calls: Cell::new(0),
                player_slot: None,
                fault_slot: None,
                advance_per_read: 0,
                shift_incarnation_after_read: None,
                shift_done: Cell::new(false),
            }
        }
    }

    impl PoolReader for FakeReader {
        const PROVEN: bool = true;

        fn epoch(&self) -> u64 {
            let call = self.epoch_calls.get();
            self.epoch_calls.set(call + 1);
            if call == 0 {
                self.epoch
            } else {
                self.epoch_after
            }
        }
        fn slot_count(&self) -> u32 {
            self.count_calls.set(self.count_calls.get() + 1);
            self.count
        }
        fn slot_incarnation(&self, slot: u32) -> Option<u32> {
            self.incarnation_calls.set(self.incarnation_calls.get() + 1);
            self.incarnations.borrow().get(slot as usize).copied()
        }
        fn read_slot(&self, slot: u32, out: &mut CompactEntity) -> SlotRead {
            self.read_calls.set(self.read_calls.get() + 1);
            let Some(record) = self.records.get(slot as usize).copied() else {
                return SlotRead::Fault;
            };
            if self.fault_slot == Some(slot) {
                return SlotRead::Fault;
            }
            *out = record;
            self.time.advance(self.advance_per_read);
            if self.shift_incarnation_after_read == Some(slot) && !self.shift_done.get() {
                self.shift_done.set(true);
                let mut incarnations = self.incarnations.borrow_mut();
                if let Some(value) = incarnations.get_mut(slot as usize) {
                    *value = value.wrapping_add(1);
                }
            }
            SlotRead::Read
        }
        fn player_slot(&self) -> Option<u32> {
            self.player_calls.set(self.player_calls.get() + 1);
            self.player_slot
        }
    }

    struct CountingUnprovenReader {
        epoch_calls: Cell<u32>,
        count_calls: Cell<u32>,
        incarnation_calls: Cell<u32>,
        read_calls: Cell<u32>,
        player_calls: Cell<u32>,
    }

    impl CountingUnprovenReader {
        fn new() -> Self {
            Self {
                epoch_calls: Cell::new(0),
                count_calls: Cell::new(0),
                incarnation_calls: Cell::new(0),
                read_calls: Cell::new(0),
                player_calls: Cell::new(0),
            }
        }
        fn total_calls(&self) -> u32 {
            self.epoch_calls.get()
                + self.count_calls.get()
                + self.incarnation_calls.get()
                + self.read_calls.get()
                + self.player_calls.get()
        }
    }

    impl PoolReader for CountingUnprovenReader {
        const PROVEN: bool = false;

        fn epoch(&self) -> u64 {
            self.epoch_calls.set(self.epoch_calls.get() + 1);
            0
        }
        fn slot_count(&self) -> u32 {
            self.count_calls.set(self.count_calls.get() + 1);
            0
        }
        fn slot_incarnation(&self, _slot: u32) -> Option<u32> {
            self.incarnation_calls.set(self.incarnation_calls.get() + 1);
            None
        }
        fn read_slot(&self, _slot: u32, _out: &mut CompactEntity) -> SlotRead {
            self.read_calls.set(self.read_calls.get() + 1);
            SlotRead::Fault
        }
        fn player_slot(&self) -> Option<u32> {
            self.player_calls.set(self.player_calls.get() + 1);
            None
        }
    }

    fn full_record(id: u32, incarnation: u32) -> CompactEntity {
        CompactEntity {
            id,
            incarnation,
            kind: 1,
            flags: FLAG_DEAD | FLAG_FROZEN,
            known: REQUIRED_MASK,
            model: 0x0123_4567_89AB_CDEF,
            position: [1.5, -2.5, 3.25],
            rotation: [0.0, 90.0, 180.0],
            heading: 270.0,
            health: 85.5,
        }
    }

    fn partial_record(id: u32, incarnation: u32) -> CompactEntity {
        let mut record = full_record(id, incarnation);
        record.known &= !(FIELD_HEALTH | FIELD_FLAGS);
        record.flags = 0;
        record.health = 0.0;
        record
    }

    fn core_with(
        reader: FakeReader,
        time: &Rc<FakeTime>,
        every_hits: u32,
        budget_micros: u32,
    ) -> Core<FakeReader, FakeClock> {
        Core::new(
            reader,
            FakeClock {
                time: Rc::clone(time),
            },
            every_hits,
            budget_micros,
        )
    }

    #[test]
    fn compact_sizes_fit_the_per_buffer_ceiling() {
        assert_eq!(size_of::<CompactEntity>(), 56);
        assert!(size_of::<CompactEntity>() <= 64);
        assert_eq!(align_of::<CompactEntity>(), 8);
        assert_eq!(MAX_RECORDS * size_of::<CompactEntity>(), 229_376);
        assert!(size_of::<WorldSource>() <= 256);
        assert!(
            MAX_RECORDS * size_of::<CompactEntity>() + size_of::<WorldSource>()
                <= MAX_SNAPSHOT_BYTES
        );
        assert_eq!(PRODUCTION_PROVEN_ENTITY_READER_COUNT, 0);
        assert_eq!(REQUIRED_MASK, 0x01FF);
    }

    #[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
    #[test]
    fn vise_spawn_storage_is_counted_within_the_snapshot_cap() {
        let queue = size_of::<crate::vise_spawn::SpawnQueue>();
        let total = WORLD_SOURCE_BYTES;
        assert_eq!(SPAWN_QUEUE_BYTES, queue);
        assert_eq!(MAX_SNAPSHOT_BYTES, 262_144);
        assert!(total <= MAX_SNAPSHOT_BYTES);
        println!("spawn_queue_bytes={queue} world_source_bytes={total} cap={MAX_SNAPSHOT_BYTES}");
    }

    #[test]
    fn vise_spawn_call_storage_excludes_reentry_and_retires_after_a_fault() {
        use crate::vise_native::{CallResult, Status};

        let source = WorldSource::new(120, 16_000);
        let mut claim = source.call_storage.claim().unwrap();
        assert_eq!(
            claim.invoke(|_| {
                assert!(source.call_storage.claim().is_none());
                CallResult { status: Status::Ok, ret: [1, 2] }
            }).ret,
            [1, 2],
        );
        drop(claim);

        let mut claim = source.call_storage.claim().unwrap();
        assert_eq!(
            claim.invoke(|_| CallResult { status: Status::Faulted, ret: [0; 2] }).status,
            Status::Faulted,
        );
        assert_eq!(
            claim.invoke(|_| panic!("faulted storage was borrowed again")).status,
            Status::Retired,
        );
        drop(claim);
        assert!(source.call_storage.claim().is_none());
    }

    #[cfg(not(all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc")))]
    #[test]
    fn vise_spawn_host_entrypoints_refuse_without_a_resident_runtime() {
        use crate::vise_spawn::{SpawnKind, SpawnTicket};

        let ticket = SpawnTicket::from_raw(1);
        assert!(!spawn_available());
        assert_eq!(submit_spawn_at(SpawnKind::Ped, 1, [0.0; 3], 0.0, 1000), Err(WorldStatusV1::Unsupported));
        assert_eq!(poll_spawn(ticket), Err(WorldStatusV1::Unsupported));
        assert_eq!(cancel_spawn(ticket), Err(WorldStatusV1::Unsupported));
        assert_eq!(request_spawn_delete(ticket), WorldStatusV1::Unsupported);
        assert_eq!(release_spawn(ticket), WorldStatusV1::Unsupported);
        assert!(take_spawn_evidence().is_none());
    }

    #[test]
    fn flags_are_option_and_absent_flags_are_never_false() {
        let full = full_record(1, 11);
        assert_eq!(full.dead(), Some(true));
        assert_eq!(full.in_vehicle(), Some(false));
        assert_eq!(full.frozen(), Some(true));
        assert!(full.is_complete());
        assert_eq!(full.missing_mask(), 0);

        let partial = partial_record(2, 12);
        assert_eq!(partial.dead(), None);
        assert_eq!(partial.in_vehicle(), None);
        assert_eq!(partial.frozen(), None);
        assert!(!partial.is_complete());
        assert_eq!(partial.missing_mask(), FIELD_HEALTH | FIELD_FLAGS);

        let empty = CompactEntity::EMPTY;
        assert_eq!(empty.known, 0);
        assert_eq!(empty.dead(), None);
        assert_eq!(empty.missing_mask(), REQUIRED_MASK);
        assert_eq!(CompactEntity::default(), empty);
    }

    #[test]
    fn publication_copies_records_and_player_via_synthetic_hit_core() {
        let time = Rc::new(FakeTime::new());
        let mut records = vec![
            full_record(10, 11),
            full_record(20, 12),
            full_record(30, 13),
        ];
        records[1].kind = WorldKindV1::Vehicle as u8;
        records[2].kind = WorldKindV1::Object as u8;
        let mut reader = FakeReader::new(Rc::clone(&time), records.clone());
        reader.player_slot = Some(0);
        let core = core_with(reader, &time, 1, 5_000);

        assert_eq!(core.take_snapshot(), None);
        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Published {
                sequence: 1,
                hit_sequence: 1,
                count: 3,
                missing_fields: 0,
            }
        );
        // READY page cannot be overwritten by the next sampled hit.
        assert_eq!(core.on_hit_common(), HitOutcome::Busy);

        let taken = core.take_snapshot().expect("published page");
        assert_eq!(taken.outcome, SnapshotOutcome::Complete);
        assert!(taken.is_complete_ingestible());
        assert_eq!(taken.unsupported_reason(), None);
        assert_eq!(taken.sequence, 1);
        assert_eq!(taken.hit_sequence, 1);
        assert_eq!(taken.epoch, 7);
        assert_eq!(taken.missing_fields, 0);
        assert_eq!(taken.records, records);
        assert_eq!(taken.player_index, Some(0));
        assert_eq!(taken.player_ped, Some(records[0]));
        // Claimed exactly once.
        assert_eq!(core.take_snapshot(), None);
    }

    #[test]
    fn zero_count_proven_pool_is_complete_and_converts_to_empty() {
        let time = Rc::new(FakeTime::new());
        let reader = FakeReader::new(Rc::clone(&time), Vec::new());
        let core = core_with(reader, &time, 1, 5_000);
        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Published {
                sequence: 1,
                hit_sequence: 1,
                count: 0,
                missing_fields: 0,
            }
        );
        let taken = core.take_snapshot().expect("published page");
        assert_eq!(taken.outcome, SnapshotOutcome::Complete);
        assert!(taken.records.is_empty());
        assert_eq!(taken.player_ped, None);
        assert_eq!(taken.to_world_entities(), Ok(Vec::new()));
    }

    #[test]
    fn bounds_over_max_records_aborts_without_reading_slots() {
        let time = Rc::new(FakeTime::new());
        let mut reader = FakeReader::new(Rc::clone(&time), vec![full_record(1, 11)]);
        reader.count = MAX_RECORDS as u32 + 1;
        let core = core_with(reader, &time, 1, 5_000);

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Aborted(AbortReason::BoundsExceeded)
        );
        assert_eq!(core.reader.read_calls.get(), 0);
        let taken = core.take_snapshot().expect("abort metadata");
        assert_eq!(taken.outcome, SnapshotOutcome::BoundsExceeded);
        assert_eq!(
            taken.unsupported_reason(),
            taken.outcome.unsupported_reason()
        );
        assert_eq!(taken.sequence, 1);
        assert_eq!(taken.hit_sequence, 1);
        assert_eq!(taken.epoch, 7);
        assert_eq!(taken.missing_fields, REQUIRED_MASK);
        assert!(taken.records.is_empty());
        assert_eq!(taken.player_ped, None);
        assert_eq!(
            taken.to_world_entities(),
            Err(ConversionRefusal::OutcomeNotComplete(
                SnapshotOutcome::BoundsExceeded
            ))
        );
        assert_eq!(core.take_snapshot(), None);
    }

    #[test]
    fn epoch_change_aborts_and_discards_partial_page() {
        let time = Rc::new(FakeTime::new());
        let mut reader = FakeReader::new(
            Rc::clone(&time),
            vec![full_record(1, 11), full_record(2, 12)],
        );
        reader.epoch_after = 8;
        let core = core_with(reader, &time, 1, 5_000);

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Aborted(AbortReason::EpochChanged)
        );
        assert_eq!(core.reader.read_calls.get(), 2);
        let taken = core.take_snapshot().expect("abort metadata");
        assert_eq!(taken.outcome, SnapshotOutcome::EpochChanged);
        assert_eq!(taken.epoch, 7);
        assert!(taken.records.is_empty());
        assert_eq!(core.take_snapshot(), None);
    }

    #[test]
    fn incarnation_change_after_read_aborts() {
        let time = Rc::new(FakeTime::new());
        let mut reader = FakeReader::new(Rc::clone(&time), vec![full_record(1, 11)]);
        reader.shift_incarnation_after_read = Some(0);
        let core = core_with(reader, &time, 1, 5_000);

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Aborted(AbortReason::IncarnationChanged)
        );
        let taken = core.take_snapshot().expect("abort metadata");
        assert_eq!(taken.outcome, SnapshotOutcome::IncarnationChanged);
        assert!(taken.records.is_empty());
    }

    #[test]
    fn record_incarnation_mismatch_aborts() {
        let time = Rc::new(FakeTime::new());
        let mut reader = FakeReader::new(Rc::clone(&time), vec![full_record(1, 99)]);
        reader.incarnations.borrow_mut()[0] = 7;
        let core = core_with(reader, &time, 1, 5_000);

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Aborted(AbortReason::IncarnationChanged)
        );
        assert_eq!(
            core.take_snapshot().expect("abort metadata").outcome,
            SnapshotOutcome::IncarnationChanged
        );
    }

    #[test]
    fn reader_fault_aborts_without_accepting_partial_page() {
        let time = Rc::new(FakeTime::new());
        let mut reader = FakeReader::new(
            Rc::clone(&time),
            vec![full_record(1, 11), full_record(2, 12)],
        );
        reader.fault_slot = Some(1);
        let core = core_with(reader, &time, 1, 5_000);

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Aborted(AbortReason::Fault)
        );
        let taken = core.take_snapshot().expect("abort metadata");
        assert_eq!(taken.outcome, SnapshotOutcome::Fault);
        assert!(taken.records.is_empty());
    }

    #[test]
    fn partial_mask_is_retained_but_rejected_and_player_not_promoted() {
        let time = Rc::new(FakeTime::new());
        let records = vec![full_record(10, 11), partial_record(20, 12)];
        let mut reader = FakeReader::new(Rc::clone(&time), records.clone());
        reader.player_slot = Some(1);
        let core = core_with(reader, &time, 1, 5_000);

        let missing = FIELD_HEALTH | FIELD_FLAGS;
        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Published {
                sequence: 1,
                hit_sequence: 1,
                count: 2,
                missing_fields: missing,
            }
        );
        let taken = core.take_snapshot().expect("partial page");
        assert_eq!(taken.outcome, SnapshotOutcome::Partial);
        assert!(!taken.is_complete_ingestible());
        assert_eq!(taken.missing_fields, missing);
        assert_eq!(taken.records, records);
        assert_eq!(taken.records[1].dead(), None);
        assert_eq!(taken.player_index, Some(1));
        assert_eq!(taken.player_ped, None);
        assert_eq!(
            taken.to_world_entities(),
            Err(ConversionRefusal::OutcomeNotComplete(
                SnapshotOutcome::Partial
            ))
        );
        assert_eq!(core.take_snapshot(), None);
    }

    #[test]
    fn throttling_samples_only_every_nth_hit() {
        let time = Rc::new(FakeTime::new());
        let reader = FakeReader::new(Rc::clone(&time), vec![full_record(1, 11)]);
        let core = core_with(reader, &time, 3, 5_000);

        assert_eq!(core.on_hit_common(), HitOutcome::Throttled);
        assert_eq!(core.take_snapshot(), None);
        assert_eq!(core.on_hit_common(), HitOutcome::Throttled);
        assert_eq!(core.take_snapshot(), None);
        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Published {
                sequence: 1,
                hit_sequence: 3,
                count: 1,
                missing_fields: 0,
            }
        );
        let taken = core.take_snapshot().expect("published page");
        assert_eq!(taken.hit_sequence, 3);
        assert_eq!(core.on_hit_common(), HitOutcome::Throttled);
    }

    #[test]
    fn cooperative_time_cap_aborts_after_reader_returns() {
        let time = Rc::new(FakeTime::new());
        let mut reader = FakeReader::new(
            Rc::clone(&time),
            vec![full_record(1, 11), full_record(2, 12)],
        );
        // 20_000 ticks at 10 MHz = 2 ms per read; budget is 1 ms. The first
        // read cannot be preempted; the after-call checkpoint aborts.
        reader.advance_per_read = 20_000;
        let core = core_with(reader, &time, 1, 1_000);

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Aborted(AbortReason::BudgetExceeded)
        );
        assert_eq!(core.reader.read_calls.get(), 1);
        let taken = core.take_snapshot().expect("abort metadata");
        assert_eq!(taken.outcome, SnapshotOutcome::BudgetExceeded);
        assert!(taken.records.is_empty());
        assert_eq!(core.take_snapshot(), None);
    }

    #[test]
    fn unproven_reader_is_never_called_and_publishes_unsupported_metadata() {
        let time = Rc::new(FakeTime::new());
        let core = Core::new(
            CountingUnprovenReader::new(),
            FakeClock {
                time: Rc::clone(&time),
            },
            1,
            5_000,
        );

        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Unsupported { hit_sequence: 1 }
        );
        assert_eq!(core.reader.total_calls(), 0);

        // Unclaimed metadata blocks the next sample as Busy, never overwrites.
        assert_eq!(core.on_hit_common(), HitOutcome::Busy);
        let taken = core.take_snapshot().expect("unsupported metadata");
        assert_eq!(taken.outcome, SnapshotOutcome::Unsupported);
        assert_eq!(
            taken.unsupported_reason(),
            Some(MISSING_ENTITY_PROOF_REASON)
        );
        assert_eq!(taken.sequence, 1);
        assert_eq!(taken.hit_sequence, 1);
        assert_eq!(taken.epoch, 0);
        assert_eq!(taken.missing_fields, REQUIRED_MASK);
        assert!(taken.records.is_empty());
        assert_eq!(taken.player_ped, None);
        assert_eq!(taken.player_index, None);
        assert!(!taken.is_complete_ingestible());
        assert_eq!(
            taken.to_world_entities(),
            Err(ConversionRefusal::OutcomeNotComplete(
                SnapshotOutcome::Unsupported
            ))
        );
        // Polling without a new attempt yields nothing (no log spam beyond
        // the per-attempt page); the next attempt carries a new hit_sequence.
        assert_eq!(core.take_snapshot(), None);
        assert_eq!(
            core.on_hit_common(),
            HitOutcome::Unsupported { hit_sequence: 3 }
        );
        let next = core.take_snapshot().expect("next unsupported metadata");
        assert_eq!(next.hit_sequence, 3);
        assert_eq!(next.sequence, 2);
        assert_eq!(core.reader.total_calls(), 0);
    }

    #[test]
    fn production_no_proven_readers_core_is_unsupported_every_sample() {
        let core = Core::new(NoProvenReaders, ProductionClock, 1, 5_000);
        for expected_hit in 1..=2u64 {
            assert_eq!(
                core.on_hit_common(),
                HitOutcome::Unsupported {
                    hit_sequence: expected_hit
                }
            );
            let taken = core.take_snapshot().expect("unsupported metadata");
            assert_eq!(taken.outcome, SnapshotOutcome::Unsupported);
            assert_eq!(taken.hit_sequence, expected_hit);
            assert_eq!(taken.sequence, expected_hit);
            assert_eq!(taken.player_ped, None);
            assert!(taken.records.is_empty());
        }
        assert_eq!(core.take_snapshot(), None);
    }

    #[test]
    fn conversion_refuses_abi_extra_fields_instead_of_zero_promoting() {
        let ped = CopiedSnapshot {
            outcome: SnapshotOutcome::Complete,
            sequence: 1,
            hit_sequence: 1,
            epoch: 7,
            player_ped: None,
            player_index: None,
            records: vec![full_record(1, 11)],
            missing_fields: 0,
        };
        assert_eq!(
            ped.to_world_entities(),
            Err(ConversionRefusal::MissingAbiExtraFields {
                index: 0,
                kind: 1,
                fields: ABI_EXTRA_FIELDS_PED,
            })
        );

        let mut vehicle_record = full_record(2, 12);
        vehicle_record.kind = 2;
        vehicle_record.flags = 0;
        let vehicle = CopiedSnapshot {
            records: vec![vehicle_record],
            ..ped.clone()
        };
        assert_eq!(
            vehicle.to_world_entities(),
            Err(ConversionRefusal::MissingAbiExtraFields {
                index: 0,
                kind: 2,
                fields: ABI_EXTRA_FIELDS_VEHICLE,
            })
        );

        let mut object_record = full_record(3, 13);
        object_record.kind = 3;
        let object = CopiedSnapshot {
            records: vec![object_record],
            ..ped.clone()
        };
        assert_eq!(
            object.to_world_entities(),
            Err(ConversionRefusal::MissingAbiExtraFields {
                index: 0,
                kind: 3,
                fields: ABI_EXTRA_FIELDS_OBJECT,
            })
        );
    }

    #[test]
    fn conversion_rejects_malformed_complete_records() {
        let base = CopiedSnapshot {
            outcome: SnapshotOutcome::Complete,
            sequence: 1,
            hit_sequence: 1,
            epoch: 7,
            player_ped: None,
            player_index: None,
            records: vec![full_record(1, 11)],
            missing_fields: 0,
        };

        let mut unknown_kind = base.clone();
        unknown_kind.records[0].kind = 9;
        assert_eq!(
            unknown_kind.to_world_entities(),
            Err(ConversionRefusal::InvalidKind { index: 0, kind: 9 })
        );

        let mut unknown_flags = base.clone();
        unknown_flags.records[0].flags |= 0x80;
        assert_eq!(
            unknown_flags.to_world_entities(),
            Err(ConversionRefusal::InvalidFlags {
                index: 0,
                flags: FLAG_DEAD | FLAG_FROZEN | 0x80,
            })
        );

        let mut zero_id = base.clone();
        zero_id.records[0].id = 0;
        assert_eq!(
            zero_id.to_world_entities(),
            Err(ConversionRefusal::InvalidId { index: 0, id: 0 })
        );

        let mut nonfinite = base.clone();
        nonfinite.records[0].health = f32::NAN;
        assert_eq!(
            nonfinite.to_world_entities(),
            Err(ConversionRefusal::NonFiniteField { index: 0 })
        );

        let mut masked = base;
        masked.missing_fields = FIELD_HEALTH;
        assert_eq!(
            masked.to_world_entities(),
            Err(ConversionRefusal::MissingFields(FIELD_HEALTH))
        );
    }

    #[test]
    fn global_install_validates_before_claiming_once_cell() {
        assert_eq!(install(0, 1_000), Err(InstallError::InvalidEveryHits));
        assert_eq!(install(1, 0), Err(InstallError::InvalidBudgetMicros));
        assert_eq!(install(DEFAULT_EVERY_HITS, 1_000), Ok(()));
        let source = installed_source().expect("installed source");
        assert_eq!(source.every_hits(), DEFAULT_EVERY_HITS);
        assert_eq!(source.budget_micros(), 1_000);
        // No sampled attempt yet: polling yields None, not fabricated success.
        assert_eq!(take_snapshot(), None);
        assert_eq!(install(1, 1_000), Err(InstallError::AlreadyInstalled));
    }
}
