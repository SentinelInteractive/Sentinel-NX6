//! Thread-safe bounded world snapshot service behind the `HostApiV4` tail.
//!
//! The service has three modes, plus a live flavour of the pending and
//! snapshot modes. The default mode is disabled and every call refuses
//! with `Unsupported`. A pending-host service is enabled transport with
//! no proven source: owners can be opened and closed, but reads and
//! mutations refuse with `NotReady`. A snapshot service holds validated
//! template records; each owner opened from it receives an independent
//! copy stamped with that owner's fresh generation and fresh per-entity
//! issuances. A writable snapshot is the synthetic fixture source and is
//! the only source that accepts general mutations (against that owner's copy).
//!
//! A live-host service ([`WorldService::live_host`]) starts pending, but
//! refuses reads and mutations with `Unsupported` rather than `NotReady`:
//! until the host producer proves a local entity mapping there is no
//! supported live source to read from. Sequenced live ingestion via
//! [`WorldService::replace_live_snapshot`] (or the unsequenced
//! [`WorldService::replace_snapshot`]) turns it into a readable snapshot
//! source whose owners receive the same freshly stamped copies; its
//! V1 mutations still refuse with `Unsupported`. The precise per-operation
//! refusal is named by [`live_mutation_refusal_reason`].
//!
//! A pending live host can instead enable VISE and publish one base-field
//! snapshot. Its V2 queries wait with `NotReady` until that publication,
//! which includes owners opened while pending. V2 mutations can schedule
//! or poll the fixed player-heading probe with an issued ped reference.
//!
//! Status precedence is deliberate. Disabled refuses first. Header shape
//! refuses with `BadVersion` before an owner or entity lookup. A foreign or
//! stale owner, a source epoch replaced since the owner opened, and a
//! foreign or stale entity reference refuse with `StaleReference` before any
//! entity lookup result is published. Oversized offsets, capacities, page
//! bytes, and callback buffers refuse with `Bounds` without truncating the
//! requested page. Mutations against a read-only snapshot refuse with
//! `BadState`; a well-formed mutation of the wrong entity kind refuses with
//! `InvalidArgument`. Live V1 mutations refuse with `Unsupported` only after
//! the header, owner, source-epoch, and entity-reference checks above have
//! passed, so stale precedence is retained. No failed operation publishes
//! a payload or mutates a stored record.
//!
//! `close_all` seals the service: live owners are invalidated, opening a new
//! owner refuses with `BadState`, and later owner-bearing calls treat the
//! previously issued owner as stale. Replacing the snapshot increments the
//! source epoch, which invalidates issuances held by owners opened from the
//! previous source while still letting those owners close normally.
//!
//! The service stores only owned records and counters. It never stores a
//! caller pointer; callback contexts are the retained `Arc` allocation the
//! publisher chooses to keep alive (the managed publisher leaks its `Arc`).

use sentinel_plugin_abi::{
    HOST_API_V4_SIZE, HostApiV3, HostApiV4, WORLD_ENTITY_REF_V1_SIZE, WORLD_ENTITY_V1_SIZE,
    WORLD_MAX_CALL_BYTES, WORLD_MAX_ENTITIES, WORLD_MUTATION_V1_SIZE, WORLD_OWNER_V1_SIZE,
    WORLD_QUERY_PAGE_CAPACITY_V1, WORLD_QUERY_V1_SIZE, WORLD_VERSION_V1, WORLD_VERSION_V2,
    WORLD_VISE_BASE_FIELDS_V2, WORLD_VISE_HEADING_PROBE_V2, WorldEntityRefV1, WorldEntityV1,
    WorldKindV1, WorldMutationOperationV1, WorldMutationV1, WorldOwnerV1, WorldQueryV1,
    WorldStatusV1, host_api_v4_prefix,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

// Generation identity spans service instances, so reopening a service cannot
// resurrect references from an earlier instance with the same template ids.
static NEXT_WORLD_GENERATION: AtomicU64 = AtomicU64::new(1);

fn allocate_generation(counter: &AtomicU64) -> Result<u64, WorldStatusV1> {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            if next == 0 { None } else { next.checked_add(1) }
        })
        .map_err(|_| WorldStatusV1::LimitExceeded)
}

/// Maximum simultaneously live owners. Opening beyond this cap refuses with
/// `LimitExceeded` and consumes no identifier counter.
pub const WORLD_MAX_OWNERS: usize = 256;

/// One page returned by [`WorldService::world_entities`]. `total` is the
/// full filtered source population for the owner, not the page length.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldPage {
    pub entities: Vec<WorldEntityV1>,
    pub total: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceMode {
    Disabled,
    PendingHost,
    Snapshot,
}

/// How one validated snapshot installation should be recorded. The live
/// variant carries the producer sequence that the installation accepted,
/// so replay/stale detection and the install itself happen atomically
/// under the same lock acquisition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapshotInstall {
    Plain,
    LiveSequence(u64),
}

struct OwnerState {
    generation: u64,
    source_epoch: u64,
    entities: BTreeMap<u64, WorldEntityV1>,
}

#[derive(Clone, Copy)]
struct ViseSource {
    probe: fn() -> WorldStatusV1,
    available: Option<[bool; 3]>,
    budget_refused: bool,
}

struct Inner {
    mode: SourceMode,
    /// Live-host flavour: starts pending with `Unsupported` reads, accepts
    /// sequenced ingestion and refuses V1 mutations.
    live: bool,
    /// Last accepted live producer sequence; `None` until the first
    /// successful [`WorldService::replace_live_snapshot`].
    live_sequence: Option<u64>,
    vise: Option<ViseSource>,
    sealed: bool,
    writable: bool,
    template: Vec<WorldEntityV1>,
    owners: BTreeMap<u64, OwnerState>,
    next_owner_id: u64,
    next_issuance: u64,
    source_epoch: u64,
}

/// Bounded, thread-safe world snapshot/synthetic source.
///
/// All methods recover a poisoned lock by taking the inner value, matching
/// the other host services: a panic caught at a callback boundary therefore
/// reports `Fault` without wedging later well-formed calls.
pub struct WorldService {
    inner: Mutex<Inner>,
}

impl Default for WorldService {
    fn default() -> Self {
        Self::new(SourceMode::Disabled, false, Vec::new(), false)
    }
}

impl WorldService {
    fn new(mode: SourceMode, writable: bool, template: Vec<WorldEntityV1>, live: bool) -> Self {
        Self {
            inner: Mutex::new(Inner {
                mode,
                live,
                live_sequence: None,
                vise: None,
                sealed: false,
                writable,
                template,
                owners: BTreeMap::new(),
                next_owner_id: 1,
                next_issuance: 1,
                source_epoch: 1,
            }),
        }
    }

    /// Enabled transport with no proven live source. Owners open and close;
    /// snapshots, enumerations, and mutations refuse with `NotReady`.
    pub fn pending_host() -> Self {
        Self::new(SourceMode::PendingHost, false, Vec::new(), false)
    }

    /// Enabled live-host transport with no locally proven entity mapping.
    ///
    /// Owners open and close normally. While pending, reads and mutations
    /// refuse with `Unsupported` (not `NotReady`): there is no supported
    /// live source to read yet, and no proven write-back path exists. The
    /// exact refusal for each mutation operation is available from
    /// [`live_mutation_refusal_reason`]. Once the producer ingests a
    /// snapshot (see [`WorldService::replace_live_snapshot`]), reads serve
    /// freshly stamped owner copies from it while V1 mutations keep refusing
    /// with `Unsupported`. [`WorldService::enable_vise`] opts into the V2
    /// source instead while the live host is still pending.
    pub fn live_host() -> Self {
        Self::new(SourceMode::PendingHost, false, Vec::new(), true)
    }

    /// Alias for [`WorldService::live_host`]: the live-host transport in
    /// its initial pending state, before any live snapshot is ingested.
    pub fn live_host_pending() -> Self {
        Self::live_host()
    }

    /// Enable one VISE capture on a live host that is still pending. The
    /// probe must return promptly and handle concurrent calls idempotently.
    pub fn enable_vise(&self, probe: fn() -> WorldStatusV1) -> WorldStatusV1 {
        let mut inner = self.lock();
        if !inner.live {
            return WorldStatusV1::Unsupported;
        }
        if inner.sealed || inner.mode != SourceMode::PendingHost || inner.vise.is_some() {
            return WorldStatusV1::BadState;
        }
        inner.vise = Some(ViseSource {
            probe,
            available: None,
            budget_refused: false,
        });
        WorldStatusV1::Ok
    }

    /// Install the single VISE capture, including for owners that are already
    /// open. Each row uses the V2 base-fields marker and its kind as its id.
    /// Availability is indexed by kind minus one. An available kind can be
    /// empty. Invalid rows or exhausted issuances leave the capture pending.
    pub fn publish_vise(&self, rows: Vec<WorldEntityV1>, available: [bool; 3]) -> WorldStatusV1 {
        self.finish_vise(rows, available, false)
    }

    /// End pending V2 queries without issuing any references.
    pub fn refuse_vise_budget(&self) -> WorldStatusV1 {
        self.finish_vise(Vec::new(), [false; 3], true)
    }

    fn finish_vise(&self, rows: Vec<WorldEntityV1>, available: [bool; 3], budget_refused: bool) -> WorldStatusV1 {
        let mut inner = self.lock();
        if !inner.live {
            return WorldStatusV1::Unsupported;
        }
        if inner.sealed || inner.mode != SourceMode::PendingHost {
            return WorldStatusV1::BadState;
        }
        let Some(mut vise) = inner.vise else {
            return WorldStatusV1::BadState;
        };
        if let Err(status) = validate_vise_rows(&rows, &available) {
            return status;
        }

        let needed = (rows.len() * inner.owners.len()) as u64;
        let mut issuance = inner.next_issuance;
        if needed != 0 && (issuance == 0 || issuance.checked_add(needed).is_none()) {
            return WorldStatusV1::LimitExceeded;
        }

        // Pending owners have no issued entities, so they keep their epochs
        // and generations. Reserve all issuances before changing any owner.
        for owner in inner.owners.values_mut() {
            owner.entities = rows
                .iter()
                .map(|row| {
                    let entity = WorldEntityV1 {
                        generation: owner.generation,
                        issuance,
                        ..*row
                    };
                    issuance += 1;
                    (entity.id, entity)
                })
                .collect();
        }
        inner.next_issuance = issuance;
        inner.template = rows;
        inner.mode = SourceMode::Snapshot;
        vise.available = Some(available);
        vise.budget_refused = budget_refused;
        inner.vise = Some(vise);
        WorldStatusV1::Ok
    }

    /// Precise refusal reason for one mutation operation against a live
    /// source. Delegates to the free [`live_mutation_refusal_reason`].
    pub fn live_mutation_refusal_reason(operation: WorldMutationOperationV1) -> &'static str {
        live_mutation_refusal_reason(operation)
    }

    /// Build a snapshot source from validated template records.
    ///
    /// Template generation and issuance fields are placeholders: importing
    /// an owner stamps its own generation and a fresh issuance on every
    /// record, and remaps a ped's vehicle relationship to the stamped
    /// vehicle record of that same owner. More than
    /// [`WORLD_MAX_ENTITIES`] templates refuse with `LimitExceeded`; a
    /// malformed record refuses with `BadVersion` for its header or
    /// `InvalidArgument` for its payload. `writable` selects the synthetic
    /// fixture source that accepts mutations.
    pub fn from_snapshot(
        entities: Vec<WorldEntityV1>,
        writable: bool,
    ) -> Result<Self, WorldStatusV1> {
        if entities.len() > WORLD_MAX_ENTITIES as usize {
            return Err(WorldStatusV1::LimitExceeded);
        }
        validate_template(&entities)?;
        Ok(Self::new(SourceMode::Snapshot, writable, entities, false))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Open a new owner capability and import a fresh stamped copy of the
    /// current source. Owner identifiers, owner generations, and entity
    /// issuances are monotonic and never reused; exhaustion of any counter
    /// refuses with `LimitExceeded` without registering the owner.
    pub fn open_owner(&self) -> Result<WorldOwnerV1, WorldStatusV1> {
        let mut inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return Err(WorldStatusV1::Unsupported);
        }
        if inner.sealed {
            return Err(WorldStatusV1::BadState);
        }
        if inner.owners.len() >= WORLD_MAX_OWNERS {
            return Err(WorldStatusV1::LimitExceeded);
        }
        let owner_id = inner.next_owner_id;
        if owner_id == 0 {
            return Err(WorldStatusV1::LimitExceeded);
        }
        let next_owner_id = owner_id
            .checked_add(1)
            .ok_or(WorldStatusV1::LimitExceeded)?;

        let template_len = if matches!(inner.mode, SourceMode::PendingHost) {
            0
        } else {
            inner.template.len()
        };
        let first_issuance = inner.next_issuance;
        if template_len > 0 {
            if first_issuance == 0 {
                return Err(WorldStatusV1::LimitExceeded);
            }
            first_issuance
                .checked_add(template_len as u64)
                .ok_or(WorldStatusV1::LimitExceeded)?;
        }

        let generation = allocate_generation(&NEXT_WORLD_GENERATION)?;
        let mut issuance_by_id: BTreeMap<u64, u64> = BTreeMap::new();
        if template_len > 0 {
            for (index, entity) in inner.template.iter().enumerate() {
                issuance_by_id.insert(entity.id, first_issuance + index as u64);
            }
        }

        let mut entities: BTreeMap<u64, WorldEntityV1> = BTreeMap::new();
        if template_len > 0 {
            for template in &inner.template {
                let issuance = match issuance_by_id.get(&template.id) {
                    Some(value) => *value,
                    None => return Err(WorldStatusV1::InvalidArgument),
                };
                let mut stamped = *template;
                stamped.generation = generation;
                stamped.issuance = issuance;
                if stamped.vehicle_id != 0 {
                    let vehicle_issuance = match issuance_by_id.get(&stamped.vehicle_id) {
                        Some(value) => *value,
                        None => return Err(WorldStatusV1::InvalidArgument),
                    };
                    stamped.vehicle_generation = generation;
                    stamped.vehicle_issuance = vehicle_issuance;
                }
                entities.insert(stamped.id, stamped);
            }
        }

        inner.next_owner_id = next_owner_id;
        if template_len > 0 {
            inner.next_issuance = first_issuance + template_len as u64;
        }
        let owner = WorldOwnerV1 {
            size: WORLD_OWNER_V1_SIZE,
            version: WORLD_VERSION_V1,
            id: owner_id,
            generation,
        };
        let source_epoch = inner.source_epoch;
        inner.owners.insert(
            owner_id,
            OwnerState {
                generation,
                source_epoch,
                entities,
            },
        );
        Ok(owner)
    }

    /// Close and permanently invalidate one owner. Closing a foreign,
    /// already-closed, or generation-mismatched owner refuses with
    /// `StaleReference`.
    pub fn close_owner(&self, owner: &WorldOwnerV1) -> WorldStatusV1 {
        let mut inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return WorldStatusV1::Unsupported;
        }
        if let Err(status) = validate_owner_header(owner) {
            return status;
        }
        let valid = matches!(
            inner.owners.get(&owner.id),
            Some(state) if state.generation == owner.generation
        );
        if !valid {
            return WorldStatusV1::StaleReference;
        }
        let _ = inner.owners.remove(&owner.id);
        WorldStatusV1::Ok
    }

    /// Seal the service and invalidate every live owner. Later opens refuse
    /// with `BadState`; later calls carrying a formerly issued owner refuse
    /// with `StaleReference`. Idempotent.
    pub fn close_all(&self) {
        let mut inner = self.lock();
        inner.sealed = true;
        inner.owners.clear();
    }

    /// Replace the snapshot template and invalidate issuances held by
    /// owners opened from the previous source. Validation completes before
    /// any state changes, so a refused replacement leaves the old source and
    /// its owners untouched. A pending-host service gains a read-only
    /// snapshot. A writable snapshot keeps its writable flag.
    ///
    /// On a live-host service this is the unsequenced ingestion path: it
    /// installs the same validated template with a fresh source epoch, so
    /// owners opened afterwards receive freshly stamped copies and owners
    /// opened before it go stale. It does not advance the live producer
    /// sequence tracked by [`WorldService::replace_live_snapshot`], and
    /// live mutations remain `Unsupported`.
    pub fn replace_snapshot(&self, entities: Vec<WorldEntityV1>) -> WorldStatusV1 {
        let mut inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return WorldStatusV1::Unsupported;
        }
        if inner.sealed || inner.vise.is_some() {
            return WorldStatusV1::BadState;
        }
        Self::install_snapshot_locked(&mut inner, entities, SnapshotInstall::Plain)
    }

    /// Atomically ingest one sequenced live snapshot on a live-host
    /// service.
    ///
    /// The whole check-and-install runs under the single service lock:
    /// disabled and sealed gates first, then the live-mode gate, then the
    /// sequence gate, then template validation. Only after every check
    /// passes are the template, source epoch, mode, and accepted sequence
    /// updated together, so a refused call changes no state and does not
    /// consume its sequence.
    ///
    /// `sequence` must be strictly greater than the last accepted live
    /// sequence. The first successful call establishes a nonzero baseline.
    /// Zero, a replayed sequence (equal to the last accepted
    /// value) or a stale sequence (lower) refuses with `StaleReference`
    /// without replacing the source or invalidating owners that are valid
    /// under the current epoch. A successful call advances the source
    /// epoch, which invalidates issuances held by owners opened from the
    /// previous source while still letting those owners close normally.
    ///
    /// Calling this on a non-live service refuses with `Unsupported`.
    ///
    /// Ingestion contract: `entities` must be complete, fully proven
    /// records for a live source. The service stores them verbatim apart
    /// from the generation/issuance stamping each owner receives on open;
    /// it never fabricates missing fields. Producers must therefore not
    /// zero-fill unproven fields to make a partial record pass shape
    /// validation — a zero field is published to readers as a proven
    /// zero.
    pub fn replace_live_snapshot(
        &self,
        sequence: u64,
        entities: Vec<WorldEntityV1>,
    ) -> WorldStatusV1 {
        let mut inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return WorldStatusV1::Unsupported;
        }
        if inner.sealed || inner.vise.is_some() {
            return WorldStatusV1::BadState;
        }
        if !inner.live {
            return WorldStatusV1::Unsupported;
        }
        if sequence == 0 {
            return WorldStatusV1::StaleReference;
        }
        if let Some(last_accepted) = inner.live_sequence {
            if sequence <= last_accepted {
                return WorldStatusV1::StaleReference;
            }
        }
        Self::install_snapshot_locked(
            &mut inner,
            entities,
            SnapshotInstall::LiveSequence(sequence),
        )
    }

    /// Validate and install a snapshot template into an already-locked
    /// inner state. All validation completes before any field changes, so
    /// a refusal leaves the template, epoch, mode, writable flag, and live
    /// sequence exactly as they were.
    fn install_snapshot_locked(
        inner: &mut Inner,
        entities: Vec<WorldEntityV1>,
        install: SnapshotInstall,
    ) -> WorldStatusV1 {
        if entities.len() > WORLD_MAX_ENTITIES as usize {
            return WorldStatusV1::LimitExceeded;
        }
        if let Err(status) = validate_template(&entities) {
            return status;
        }
        let next_epoch = match inner.source_epoch.checked_add(1) {
            Some(value) => value,
            None => return WorldStatusV1::LimitExceeded,
        };
        let was_pending = matches!(inner.mode, SourceMode::PendingHost);
        inner.template = entities;
        inner.source_epoch = next_epoch;
        if was_pending {
            inner.mode = SourceMode::Snapshot;
        }
        if was_pending || inner.live {
            inner.writable = false;
        }
        if let SnapshotInstall::LiveSequence(sequence) = install {
            inner.live_sequence = Some(sequence);
        }
        WorldStatusV1::Ok
    }

    /// Read one entity snapshot after exact owner and reference checks.
    pub fn world_snapshot(
        &self,
        owner: &WorldOwnerV1,
        entity_ref: &WorldEntityRefV1,
    ) -> Result<WorldEntityV1, WorldStatusV1> {
        self.snapshot_for_version(owner, entity_ref, WORLD_VERSION_V1)
    }

    fn snapshot_for_version(
        &self,
        owner: &WorldOwnerV1,
        entity_ref: &WorldEntityRefV1,
        output_version: u32,
    ) -> Result<WorldEntityV1, WorldStatusV1> {
        let inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return Err(WorldStatusV1::Unsupported);
        }
        validate_owner_header(owner)?;
        validate_entity_ref_header(entity_ref)?;
        if output_version == WORLD_VERSION_V2 && inner.vise.is_none() {
            return Err(WorldStatusV1::BadVersion);
        }
        let owner_state = lookup_owner(&inner, owner)?;
        if matches!(inner.mode, SourceMode::PendingHost) {
            return Err(if inner.vise.is_some() || !inner.live {
                WorldStatusV1::NotReady
            } else {
                WorldStatusV1::Unsupported
            });
        }
        if owner_state.source_epoch != inner.source_epoch {
            return Err(WorldStatusV1::StaleReference);
        }
        Ok(*lookup_entity(owner_state, entity_ref)?)
    }

    /// Enumerate one ascending-id page for a live owner. `offset` and
    /// `capacity` above [`WORLD_MAX_ENTITIES`], and any capacity whose
    /// entity bytes exceed [`WORLD_MAX_CALL_BYTES`], refuse with `Bounds`;
    /// the requested capacity is never silently truncated.
    pub fn world_entities(
        &self,
        owner: &WorldOwnerV1,
        query: &WorldQueryV1,
    ) -> Result<WorldPage, WorldStatusV1> {
        let inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return Err(WorldStatusV1::Unsupported);
        }
        validate_owner_header(owner)?;
        let kind = validate_query(query, inner.vise.is_some())?;
        let owner_state = lookup_owner(&inner, owner)?;
        if let Some(vise) = &inner.vise {
            if query.version == WORLD_VERSION_V1 {
                return Err(WorldStatusV1::Unsupported);
            }
            let available = vise.available.ok_or(WorldStatusV1::NotReady)?;
            if vise.budget_refused {
                return Err(WorldStatusV1::LimitExceeded);
            }
            let supported = match kind {
                WorldKindV1::All => available.into_iter().all(|supported| supported),
                _ => available[kind as usize - 1],
            };
            if !supported {
                return Err(WorldStatusV1::Unsupported);
            }
        } else if matches!(inner.mode, SourceMode::PendingHost) {
            return Err(if inner.live {
                WorldStatusV1::Unsupported
            } else {
                WorldStatusV1::NotReady
            });
        }
        if owner_state.source_epoch != inner.source_epoch {
            return Err(WorldStatusV1::StaleReference);
        }
        let filtered = owner_state
            .entities
            .values()
            .filter(|entity| kind == WorldKindV1::All || entity.kind == query.kind);
        let total = filtered.clone().count() as u32;
        let entities = filtered
            .skip(query.offset as usize)
            .take(query.capacity as usize)
            .copied()
            .collect();
        Ok(WorldPage { entities, total })
    }

    /// Apply one mutation to a writable synthetic source. Every refusal —
    /// disabled, pending, sealed-source epoch, stale reference, read-only
    /// source, wrong kind, or malformed values — leaves stored records
    /// unchanged. Deleting a vehicle also clears the vehicle relationship
    /// of peds in the same owner that referenced it, keeping every stored
    /// relationship coherent.
    ///
    /// A live source refuses V1 mutations: after the header, mutation
    /// shape, owner, source-epoch, and entity-reference checks pass, every
    /// operation refuses with `Unsupported`. The precise reason for one
    /// operation is named by [`live_mutation_refusal_reason`]. VISE accepts
    /// only its dedicated V2 probe request. Probe execution happens outside
    /// the service lock after the request has been admitted.
    pub fn mutate(&self, owner: &WorldOwnerV1, mutation: &WorldMutationV1) -> WorldStatusV1 {
        let mut inner = self.lock();
        if matches!(inner.mode, SourceMode::Disabled) {
            return WorldStatusV1::Unsupported;
        }
        if let Err(status) = validate_owner_header(owner) {
            return status;
        }
        if mutation.version == WORLD_VERSION_V2 {
            let probe = match validate_vise_probe(&inner, owner, mutation) {
                Ok(probe) => probe,
                Err(status) => return status,
            };
            drop(inner);
            return probe();
        }
        let operation = match validate_mutation_shape(mutation) {
            Ok(operation) => operation,
            Err(status) => return status,
        };
        let source_epoch = match inner.owners.get(&owner.id) {
            Some(state) if state.generation == owner.generation => state.source_epoch,
            _ => return WorldStatusV1::StaleReference,
        };
        if matches!(inner.mode, SourceMode::PendingHost) {
            return if inner.live {
                WorldStatusV1::Unsupported
            } else {
                WorldStatusV1::NotReady
            };
        }
        if source_epoch != inner.source_epoch {
            return WorldStatusV1::StaleReference;
        }
        let entity_kind = {
            let owner_state = match inner.owners.get(&owner.id) {
                Some(state) => state,
                None => return WorldStatusV1::StaleReference,
            };
            match lookup_entity(owner_state, &mutation.entity) {
                Ok(entity) => entity.kind,
                Err(status) => return status,
            }
        };
        if inner.live {
            return WorldStatusV1::Unsupported;
        }
        if !inner.writable {
            return WorldStatusV1::BadState;
        }
        let kind_matches = match operation {
            WorldMutationOperationV1::SetEngineRunning | WorldMutationOperationV1::SetColors => {
                entity_kind == WorldKindV1::Vehicle as u32
            }
            WorldMutationOperationV1::SetPhysicsActive => entity_kind == WorldKindV1::Object as u32,
            _ => true,
        };
        if !kind_matches {
            return WorldStatusV1::InvalidArgument;
        }

        let target_id = mutation.entity.id;
        let owner_state = match inner.owners.get_mut(&owner.id) {
            Some(state) => state,
            None => return WorldStatusV1::StaleReference,
        };
        if operation == WorldMutationOperationV1::Delete {
            let removed = owner_state.entities.remove(&target_id);
            if let Some(removed) = removed {
                if removed.kind == WorldKindV1::Vehicle as u32 {
                    for entity in owner_state.entities.values_mut() {
                        if entity.kind == WorldKindV1::Ped as u32 && entity.vehicle_id == target_id
                        {
                            entity.in_vehicle = 0;
                            entity.vehicle_id = 0;
                            entity.vehicle_generation = 0;
                            entity.vehicle_issuance = 0;
                        }
                    }
                }
            }
            return WorldStatusV1::Ok;
        }
        let entity = match owner_state.entities.get_mut(&target_id) {
            Some(entity) => entity,
            None => return WorldStatusV1::StaleReference,
        };
        let values = mutation.values;
        match operation {
            WorldMutationOperationV1::SetPosition => {
                entity.position = [
                    f32::from_bits(values[0]),
                    f32::from_bits(values[1]),
                    f32::from_bits(values[2]),
                ];
            }
            WorldMutationOperationV1::SetRotation => {
                entity.rotation = [
                    f32::from_bits(values[0]),
                    f32::from_bits(values[1]),
                    f32::from_bits(values[2]),
                ];
            }
            WorldMutationOperationV1::SetHealth => {
                entity.health = f32::from_bits(values[0]);
            }
            WorldMutationOperationV1::SetModel => {
                entity.model_hash = u64::from(values[0]) | (u64::from(values[1]) << 32);
            }
            WorldMutationOperationV1::SetEngineRunning => {
                entity.vehicle_engine_running = values[0];
            }
            WorldMutationOperationV1::SetColors => {
                entity.vehicle_primary_color = values[0];
                entity.vehicle_secondary_color = values[1];
            }
            WorldMutationOperationV1::SetPhysicsActive => {
                entity.object_physics_active = values[0];
            }
            WorldMutationOperationV1::Delete => {}
        }
        WorldStatusV1::Ok
    }

    /// Publish the world tail over an existing complete `HostApiV3` table.
    /// The copied V1 prefix advertises the full 264-byte table; the native
    /// (168) and console (208) sizes are retained exactly. The context is
    /// `Arc::as_ptr(self)`: ownership stays with the caller, which must
    /// retain or leak this exact `Arc` for as long as any copy of the table
    /// or its callbacks can be invoked.
    ///
    /// # Safety
    /// Keep this exact service allocation, the callback code, and every
    /// pointee of the copied V3 table valid for all uses of the returned
    /// table or any copied world entry. A process-resident consumer
    /// requires process-lifetime retention of the `Arc`.
    pub unsafe fn host_api(self: &Arc<Self>, mut v3: HostApiV3) -> HostApiV4 {
        v3.v2.v1.prefix_size = host_api_v4_prefix();
        HostApiV4 {
            v3,
            world_version: WORLD_VERSION_V1,
            world_size: host_api_v4_prefix(),
            world_ctx: Arc::as_ptr(self).cast_mut().cast::<c_void>(),
            world_open: Some(world_open_cb),
            world_snapshot: Some(world_snapshot_cb),
            world_entities: Some(world_entities_cb),
            world_mutate: Some(world_mutate_cb),
            world_close: Some(world_close_cb),
        }
    }
}

/// Precise refusal reason for one mutation operation against a live
/// world source. For V1 callers live entities are read-only: no
/// operation has a proven write-back path, so each of the eight
/// operations refuses with `Unsupported` and names the missing proof
/// here. This is a function of the operation only; header, owner,
/// source-epoch, and entity-reference failures still refuse earlier with
/// their own statuses (see [`WorldService::mutate`]).
pub fn live_mutation_refusal_reason(operation: WorldMutationOperationV1) -> &'static str {
    match operation {
        WorldMutationOperationV1::SetPosition => {
            "live world mutation refused: SetPosition unsupported; the live source is read-only and has no proven position write-back"
        }
        WorldMutationOperationV1::SetRotation => {
            "live world mutation refused: SetRotation unsupported; the live source is read-only and has no proven rotation write-back"
        }
        WorldMutationOperationV1::SetHealth => {
            "live world mutation refused: SetHealth unsupported; the live source is read-only and has no proven health write-back"
        }
        WorldMutationOperationV1::SetModel => {
            "live world mutation refused: SetModel unsupported; the live source is read-only and has no proven model write-back"
        }
        WorldMutationOperationV1::SetEngineRunning => {
            "live world mutation refused: SetEngineRunning unsupported; the live source is read-only and has no proven vehicle engine write-back"
        }
        WorldMutationOperationV1::SetColors => {
            "live world mutation refused: SetColors unsupported; the live source is read-only and has no proven vehicle color write-back"
        }
        WorldMutationOperationV1::SetPhysicsActive => {
            "live world mutation refused: SetPhysicsActive unsupported; the live source is read-only and has no proven object physics write-back"
        }
        WorldMutationOperationV1::Delete => {
            "live world mutation refused: Delete unsupported; the live source is read-only and cannot delete live entities"
        }
    }
}

fn validate_owner_header(owner: &WorldOwnerV1) -> Result<(), WorldStatusV1> {
    if owner.size != WORLD_OWNER_V1_SIZE || owner.version != WORLD_VERSION_V1 {
        return Err(WorldStatusV1::BadVersion);
    }
    Ok(())
}

fn validate_entity_ref_header(reference: &WorldEntityRefV1) -> Result<(), WorldStatusV1> {
    if reference.size != WORLD_ENTITY_REF_V1_SIZE || reference.version != WORLD_VERSION_V1 {
        return Err(WorldStatusV1::BadVersion);
    }
    Ok(())
}

fn validate_query(query: &WorldQueryV1, allow_vise: bool) -> Result<WorldKindV1, WorldStatusV1> {
    if query.size != WORLD_QUERY_V1_SIZE || !valid_record_version(query.version, allow_vise) {
        return Err(WorldStatusV1::BadVersion);
    }
    if query.reserved != 0 {
        return Err(WorldStatusV1::InvalidArgument);
    }
    let kind = WorldKindV1::from_raw(query.kind).ok_or(WorldStatusV1::InvalidArgument)?;
    if query.offset > WORLD_MAX_ENTITIES || query.capacity > WORLD_MAX_ENTITIES {
        return Err(WorldStatusV1::Bounds);
    }
    let page_bytes = (query.capacity as usize)
        .checked_mul(WORLD_ENTITY_V1_SIZE as usize)
        .ok_or(WorldStatusV1::Bounds)?;
    if page_bytes > WORLD_MAX_CALL_BYTES as usize {
        return Err(WorldStatusV1::Bounds);
    }
    Ok(kind)
}

fn bool01(value: u32) -> bool {
    value == 0 || value == 1
}

fn f32_zero_bits(value: f32) -> bool {
    value.to_bits() == 0
}

fn validate_vise_rows(rows: &[WorldEntityV1], available: &[bool; 3]) -> Result<(), WorldStatusV1> {
    if rows.len() > WORLD_MAX_ENTITIES as usize {
        return Err(WorldStatusV1::LimitExceeded);
    }
    let mut seen = [false; 3];
    for row in rows {
        if row.size != WORLD_ENTITY_V1_SIZE || row.version != WORLD_VERSION_V2 {
            return Err(WorldStatusV1::BadVersion);
        }
        let kind = WorldKindV1::from_raw(row.kind).ok_or(WorldStatusV1::InvalidArgument)?;
        if kind == WorldKindV1::All || row.id != u64::from(row.kind) {
            return Err(WorldStatusV1::InvalidArgument);
        }
        let index = kind as usize - 1;
        if seen[index] || !available[index] {
            return Err(WorldStatusV1::InvalidArgument);
        }
        seen[index] = true;

        if row.model_hash == 0
            || !row
                .position
                .iter()
                .chain(&row.rotation)
                .all(|v| v.is_finite())
            || !row.heading.is_finite()
            || !row.health.is_finite()
            || row.health < 0.0
            || f64::from(row.health) > f64::from(i32::MAX)
            || row.health.fract() != 0.0
            || !row.vehicle_speed.is_finite()
            || row.vehicle_speed < 0.0
        {
            return Err(WorldStatusV1::InvalidArgument);
        }

        let base = WorldEntityV1 {
            version: WORLD_VERSION_V2,
            reserved: WORLD_VISE_BASE_FIELDS_V2,
            id: row.id,
            generation: row.generation,
            issuance: row.issuance,
            kind: row.kind,
            model_hash: row.model_hash,
            position: row.position,
            rotation: row.rotation,
            heading: row.heading,
            health: row.health,
            vehicle_speed: row.vehicle_speed,
            ..WorldEntityV1::default()
        };
        if *row != base || !f32_zero_bits(row.max_health) || !f32_zero_bits(row.ped_armor) {
            return Err(WorldStatusV1::InvalidArgument);
        }
    }
    Ok(())
}

/// Validate fixture/template records before any of them can be imported.
/// Pure shape checks run first; ped vehicle relationships are then checked
/// against the whole template set by entity id.
fn validate_template(entities: &[WorldEntityV1]) -> Result<(), WorldStatusV1> {
    let mut index_by_id: BTreeMap<u64, usize> = BTreeMap::new();
    for (index, entity) in entities.iter().enumerate() {
        if entity.size != WORLD_ENTITY_V1_SIZE || entity.version != WORLD_VERSION_V1 {
            return Err(WorldStatusV1::BadVersion);
        }
        if entity.id == 0 {
            return Err(WorldStatusV1::InvalidArgument);
        }
        if index_by_id.insert(entity.id, index).is_some() {
            return Err(WorldStatusV1::InvalidArgument);
        }
        if WorldKindV1::from_raw(entity.kind).is_none() || entity.kind == WorldKindV1::All as u32 {
            return Err(WorldStatusV1::InvalidArgument);
        }
        if entity.status != WorldStatusV1::Ok as i32 {
            return Err(WorldStatusV1::InvalidArgument);
        }
        if entity.reserved != 0 {
            return Err(WorldStatusV1::InvalidArgument);
        }
        let finite = entity.position.iter().all(|value| value.is_finite())
            && entity.rotation.iter().all(|value| value.is_finite())
            && entity.heading.is_finite()
            && entity.health.is_finite()
            && entity.max_health.is_finite()
            && entity.ped_armor.is_finite()
            && entity.vehicle_speed.is_finite();
        if !finite {
            return Err(WorldStatusV1::InvalidArgument);
        }
        let booleans = [
            entity.is_dead,
            entity.in_vehicle,
            entity.frozen,
            entity.ped_is_human,
            entity.vehicle_engine_running,
            entity.vehicle_is_plane,
            entity.vehicle_is_heli,
            entity.vehicle_is_bike,
            entity.object_is_fragment,
            entity.object_physics_active,
        ];
        if booleans.iter().any(|value| !bool01(*value)) {
            return Err(WorldStatusV1::InvalidArgument);
        }
        if entity.ped_gender > 2 {
            return Err(WorldStatusV1::InvalidArgument);
        }

        let ped_fields_zero = entity.ped_gender == 0
            && entity.ped_is_human == 0
            && entity.ped_weapon_hash == 0
            && f32_zero_bits(entity.ped_armor);
        let vehicle_fields_zero = entity.vehicle_engine_running == 0
            && entity.vehicle_is_plane == 0
            && entity.vehicle_is_heli == 0
            && entity.vehicle_is_bike == 0
            && entity.vehicle_occupants == 0
            && entity.vehicle_primary_color == 0
            && entity.vehicle_secondary_color == 0
            && f32_zero_bits(entity.vehicle_speed);
        let object_fields_zero =
            entity.object_is_fragment == 0 && entity.object_physics_active == 0;
        let relationship_zero = entity.vehicle_id == 0
            && entity.vehicle_generation == 0
            && entity.vehicle_issuance == 0;
        if entity.kind == WorldKindV1::Ped as u32 {
            if !vehicle_fields_zero || !object_fields_zero {
                return Err(WorldStatusV1::InvalidArgument);
            }
        } else if entity.kind == WorldKindV1::Vehicle as u32 {
            if !ped_fields_zero
                || !object_fields_zero
                || !relationship_zero
                || entity.in_vehicle != 0
            {
                return Err(WorldStatusV1::InvalidArgument);
            }
        } else if entity.kind == WorldKindV1::Object as u32 {
            if !ped_fields_zero
                || !vehicle_fields_zero
                || !relationship_zero
                || entity.in_vehicle != 0
            {
                return Err(WorldStatusV1::InvalidArgument);
            }
        } else {
            return Err(WorldStatusV1::InvalidArgument);
        }
    }

    for entity in entities {
        if entity.kind != WorldKindV1::Ped as u32 {
            continue;
        }
        if entity.in_vehicle == 1 {
            if entity.vehicle_id == 0 {
                return Err(WorldStatusV1::InvalidArgument);
            }
        } else if entity.vehicle_id != 0
            || entity.vehicle_generation != 0
            || entity.vehicle_issuance != 0
        {
            return Err(WorldStatusV1::InvalidArgument);
        }
        if entity.vehicle_id != 0 {
            if entity.vehicle_id == entity.id {
                return Err(WorldStatusV1::InvalidArgument);
            }
            let target_index = match index_by_id.get(&entity.vehicle_id) {
                Some(index) => *index,
                None => return Err(WorldStatusV1::InvalidArgument),
            };
            if entities[target_index].kind != WorldKindV1::Vehicle as u32 {
                return Err(WorldStatusV1::InvalidArgument);
            }
        }
    }
    Ok(())
}

fn validate_mutation_shape(
    mutation: &WorldMutationV1,
) -> Result<WorldMutationOperationV1, WorldStatusV1> {
    if mutation.size != WORLD_MUTATION_V1_SIZE || mutation.version != WORLD_VERSION_V1 {
        return Err(WorldStatusV1::BadVersion);
    }
    validate_entity_ref_header(&mutation.entity)?;
    if mutation.reserved != 0 {
        return Err(WorldStatusV1::InvalidArgument);
    }
    let operation = WorldMutationOperationV1::from_raw(mutation.operation)
        .ok_or(WorldStatusV1::InvalidArgument)?;
    let values = mutation.values;
    let shape_ok = match operation {
        WorldMutationOperationV1::SetPosition | WorldMutationOperationV1::SetRotation => {
            values[3] == 0
                && values[..3]
                    .iter()
                    .all(|bits| f32::from_bits(*bits).is_finite())
        }
        WorldMutationOperationV1::SetHealth => {
            let health = f32::from_bits(values[0]);
            health.is_finite()
                && health >= 0.0
                && values[1] == 0
                && values[2] == 0
                && values[3] == 0
        }
        WorldMutationOperationV1::SetModel => {
            let model = u64::from(values[0]) | (u64::from(values[1]) << 32);
            model != 0 && values[2] == 0 && values[3] == 0
        }
        WorldMutationOperationV1::SetEngineRunning | WorldMutationOperationV1::SetPhysicsActive => {
            bool01(values[0]) && values[1] == 0 && values[2] == 0 && values[3] == 0
        }
        WorldMutationOperationV1::SetColors => values[2] == 0 && values[3] == 0,
        WorldMutationOperationV1::Delete => values.iter().all(|value| *value == 0),
    };
    if !shape_ok {
        return Err(WorldStatusV1::InvalidArgument);
    }
    Ok(operation)
}

fn validate_vise_probe(
    inner: &Inner,
    owner: &WorldOwnerV1,
    mutation: &WorldMutationV1,
) -> Result<fn() -> WorldStatusV1, WorldStatusV1> {
    let vise = inner.vise.as_ref().ok_or(WorldStatusV1::BadVersion)?;
    if mutation.size != WORLD_MUTATION_V1_SIZE {
        return Err(WorldStatusV1::BadVersion);
    }
    validate_entity_ref_header(&mutation.entity)?;
    if mutation.operation != WORLD_VISE_HEADING_PROBE_V2
        || mutation.reserved != 0
        || mutation.values != [0; 4]
    {
        return Err(WorldStatusV1::InvalidArgument);
    }
    let state = lookup_owner(inner, owner)?;
    if state.source_epoch != inner.source_epoch {
        return Err(WorldStatusV1::StaleReference);
    }
    if vise.available.is_none() {
        return Err(WorldStatusV1::NotReady);
    }
    let entity = lookup_entity(state, &mutation.entity)?;
    if entity.kind != WorldKindV1::Ped as u32 {
        return Err(WorldStatusV1::InvalidArgument);
    }
    Ok(vise.probe)
}

fn lookup_owner<'a>(
    inner: &'a Inner,
    owner: &WorldOwnerV1,
) -> Result<&'a OwnerState, WorldStatusV1> {
    let state = inner
        .owners
        .get(&owner.id)
        .ok_or(WorldStatusV1::StaleReference)?;
    if state.generation != owner.generation {
        return Err(WorldStatusV1::StaleReference);
    }
    Ok(state)
}

fn lookup_entity<'a>(
    owner_state: &'a OwnerState,
    reference: &WorldEntityRefV1,
) -> Result<&'a WorldEntityV1, WorldStatusV1> {
    if reference.generation != owner_state.generation {
        return Err(WorldStatusV1::StaleReference);
    }
    let entity = owner_state
        .entities
        .get(&reference.id)
        .ok_or(WorldStatusV1::StaleReference)?;
    if entity.generation != reference.generation || entity.issuance != reference.issuance {
        return Err(WorldStatusV1::StaleReference);
    }
    Ok(entity)
}

// ---------------------------------------------------------------------------
// Callback boundary.
//
// Every callback validates null pointers and the eight-byte headers of all
// records it will read or write before reading a full input struct. Output
// buffers therefore carry a valid size/version header (for example from
// `Default`) before the call. On any refusal no payload byte of an output
// buffer, total, or written count is published. A caught panic reports
// `Fault`.
// ---------------------------------------------------------------------------

fn valid_record_version(version: u32, allow_vise: bool) -> bool {
    version == WORLD_VERSION_V1 || (allow_vise && version == WORLD_VERSION_V2)
}

unsafe fn check_record_header(
    ptr: *const u8,
    expected_size: u32,
    allow_vise: bool,
) -> Result<u32, WorldStatusV1> {
    if ptr.is_null() {
        return Err(WorldStatusV1::InvalidArgument);
    }
    let size = unsafe { ptr.cast::<u32>().read_unaligned() };
    let version = unsafe { ptr.add(4).cast::<u32>().read_unaligned() };
    if size != expected_size || !valid_record_version(version, allow_vise) {
        return Err(WorldStatusV1::BadVersion);
    }
    Ok(version)
}

fn ranges_disjoint(ranges: &[(usize, usize)]) -> bool {
    for (index, &(start, len)) in ranges.iter().enumerate() {
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        for &(other_start, other_len) in &ranges[index + 1..] {
            let Some(other_end) = other_start.checked_add(other_len) else {
                return false;
            };
            if end > other_start && other_end > start {
                return false;
            }
        }
    }
    true
}

/// # Safety
/// `ctx` must be a non-null retained `WorldService` allocation (see
/// [`WorldService::host_api`]); the caller must have checked it for null.
unsafe fn service_from_ctx<'a>(ctx: *mut c_void) -> &'a WorldService {
    unsafe { &*ctx.cast::<WorldService>() }
}

unsafe fn world_open_inner(ctx: *mut c_void, out_owner: *mut WorldOwnerV1) -> WorldStatusV1 {
    if ctx.is_null() || out_owner.is_null() {
        return WorldStatusV1::InvalidArgument;
    }
    if let Err(status) =
        unsafe { check_record_header(out_owner.cast::<u8>(), WORLD_OWNER_V1_SIZE, false) }
    {
        return status;
    }
    if !ranges_disjoint(&[
        (ctx as usize, std::mem::size_of::<WorldService>()),
        (out_owner as usize, WORLD_OWNER_V1_SIZE as usize),
    ]) {
        return WorldStatusV1::InvalidArgument;
    }
    let service = unsafe { service_from_ctx(ctx) };
    match service.open_owner() {
        Ok(owner) => {
            unsafe { out_owner.write_unaligned(owner) };
            WorldStatusV1::Ok
        }
        Err(status) => status,
    }
}

unsafe fn world_snapshot_inner(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    entity_ref: *const WorldEntityRefV1,
    out: *mut WorldEntityV1,
) -> WorldStatusV1 {
    if ctx.is_null() || owner.is_null() || entity_ref.is_null() || out.is_null() {
        return WorldStatusV1::InvalidArgument;
    }
    if let Err(status) =
        unsafe { check_record_header(owner.cast::<u8>(), WORLD_OWNER_V1_SIZE, false) }
    {
        return status;
    }
    if let Err(status) =
        unsafe { check_record_header(entity_ref.cast::<u8>(), WORLD_ENTITY_REF_V1_SIZE, false) }
    {
        return status;
    }
    let output_version =
        match unsafe { check_record_header(out.cast::<u8>(), WORLD_ENTITY_V1_SIZE, true) } {
            Ok(version) => version,
            Err(status) => return status,
        };
    if !ranges_disjoint(&[
        (ctx as usize, std::mem::size_of::<WorldService>()),
        (owner as usize, WORLD_OWNER_V1_SIZE as usize),
        (entity_ref as usize, WORLD_ENTITY_REF_V1_SIZE as usize),
        (out as usize, WORLD_ENTITY_V1_SIZE as usize),
    ]) {
        return WorldStatusV1::InvalidArgument;
    }
    let owner_copy = unsafe { owner.read_unaligned() };
    let entity_ref_copy = unsafe { entity_ref.read_unaligned() };
    let service = unsafe { service_from_ctx(ctx) };
    match service.snapshot_for_version(&owner_copy, &entity_ref_copy, output_version) {
        Ok(entity) => {
            unsafe { out.write_unaligned(entity) };
            WorldStatusV1::Ok
        }
        Err(status) => status,
    }
}

unsafe fn world_entities_inner(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    query: *const WorldQueryV1,
    out: *mut WorldEntityV1,
    buffer_bytes: u32,
    out_total: *mut u32,
    out_written: *mut u32,
) -> WorldStatusV1 {
    if ctx.is_null()
        || owner.is_null()
        || query.is_null()
        || out_total.is_null()
        || out_written.is_null()
    {
        return WorldStatusV1::InvalidArgument;
    }
    if let Err(status) =
        unsafe { check_record_header(owner.cast::<u8>(), WORLD_OWNER_V1_SIZE, false) }
    {
        return status;
    }
    if let Err(status) =
        unsafe { check_record_header(query.cast::<u8>(), WORLD_QUERY_V1_SIZE, true) }
    {
        return status;
    }
    let query_copy = unsafe { query.read_unaligned() };
    if let Err(status) = validate_query(&query_copy, true) {
        return status;
    }
    if buffer_bytes > WORLD_MAX_CALL_BYTES
        || buffer_bytes < query_copy.capacity * WORLD_ENTITY_V1_SIZE
    {
        return WorldStatusV1::Bounds;
    }
    if query_copy.capacity > 0 {
        if out.is_null() {
            return WorldStatusV1::InvalidArgument;
        }
        let allow_vise = query_copy.version == WORLD_VERSION_V2;
        if let Err(status) =
            unsafe { check_record_header(out.cast::<u8>(), WORLD_ENTITY_V1_SIZE, allow_vise) }
        {
            return status;
        }
    }
    let out_len = if out.is_null() {
        0
    } else {
        buffer_bytes as usize
    };
    if !ranges_disjoint(&[
        (ctx as usize, std::mem::size_of::<WorldService>()),
        (owner as usize, WORLD_OWNER_V1_SIZE as usize),
        (query as usize, WORLD_QUERY_V1_SIZE as usize),
        (out as usize, out_len),
        (out_total as usize, std::mem::size_of::<u32>()),
        (out_written as usize, std::mem::size_of::<u32>()),
    ]) {
        return WorldStatusV1::InvalidArgument;
    }
    let owner_copy = unsafe { owner.read_unaligned() };
    let service = unsafe { service_from_ctx(ctx) };
    match service.world_entities(&owner_copy, &query_copy) {
        Err(status) => status,
        Ok(page) => {
            if buffer_bytes as usize > WORLD_MAX_CALL_BYTES as usize {
                return WorldStatusV1::Bounds;
            }
            let needed_bytes = match page
                .entities
                .len()
                .checked_mul(WORLD_ENTITY_V1_SIZE as usize)
            {
                Some(value) => value,
                None => return WorldStatusV1::Bounds,
            };
            if (buffer_bytes as usize) < needed_bytes {
                return WorldStatusV1::Bounds;
            }
            if !page.entities.is_empty() && out.is_null() {
                return WorldStatusV1::InvalidArgument;
            }
            for (index, entity) in page.entities.iter().enumerate() {
                unsafe { out.add(index).write_unaligned(*entity) };
            }
            unsafe { out_total.write_unaligned(page.total) };
            unsafe { out_written.write_unaligned(page.entities.len() as u32) };
            WorldStatusV1::Ok
        }
    }
}

unsafe fn world_mutate_inner(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    mutation: *const WorldMutationV1,
) -> WorldStatusV1 {
    if ctx.is_null() || owner.is_null() || mutation.is_null() {
        return WorldStatusV1::InvalidArgument;
    }
    if let Err(status) =
        unsafe { check_record_header(owner.cast::<u8>(), WORLD_OWNER_V1_SIZE, false) }
    {
        return status;
    }
    if let Err(status) =
        unsafe { check_record_header(mutation.cast::<u8>(), WORLD_MUTATION_V1_SIZE, true) }
    {
        return status;
    }
    if !ranges_disjoint(&[
        (ctx as usize, std::mem::size_of::<WorldService>()),
        (owner as usize, WORLD_OWNER_V1_SIZE as usize),
        (mutation as usize, WORLD_MUTATION_V1_SIZE as usize),
    ]) {
        return WorldStatusV1::InvalidArgument;
    }
    let owner_copy = unsafe { owner.read_unaligned() };
    let mutation_copy = unsafe { mutation.read_unaligned() };
    let service = unsafe { service_from_ctx(ctx) };
    service.mutate(&owner_copy, &mutation_copy)
}

unsafe fn world_close_inner(ctx: *mut c_void, owner: *const WorldOwnerV1) -> WorldStatusV1 {
    if ctx.is_null() || owner.is_null() {
        return WorldStatusV1::InvalidArgument;
    }
    if let Err(status) =
        unsafe { check_record_header(owner.cast::<u8>(), WORLD_OWNER_V1_SIZE, false) }
    {
        return status;
    }
    if !ranges_disjoint(&[
        (ctx as usize, std::mem::size_of::<WorldService>()),
        (owner as usize, WORLD_OWNER_V1_SIZE as usize),
    ]) {
        return WorldStatusV1::InvalidArgument;
    }
    let owner_copy = unsafe { owner.read_unaligned() };
    let service = unsafe { service_from_ctx(ctx) };
    service.close_owner(&owner_copy)
}

/// # Safety
/// `ctx` must be a retained `WorldService` and `out_owner` a complete,
/// initialized, exclusively owned `WorldOwnerV1` buffer carrying a valid
/// size/version header, disjoint from `ctx`.
pub unsafe extern "system" fn world_open_cb(ctx: *mut c_void, out_owner: *mut WorldOwnerV1) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        world_open_inner(ctx, out_owner)
    })) {
        Ok(status) => status as i32,
        Err(_) => WorldStatusV1::Fault as i32,
    }
}

/// # Safety
/// `ctx` must be a retained `WorldService`; `owner`, `entity_ref`, and
/// `out` must be complete, initialized, exclusively owned buffers with
/// valid size/version headers, pairwise disjoint and disjoint from `ctx`.
pub unsafe extern "system" fn world_snapshot_cb(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    entity_ref: *const WorldEntityRefV1,
    out: *mut WorldEntityV1,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        world_snapshot_inner(ctx, owner, entity_ref, out)
    })) {
        Ok(status) => status as i32,
        Err(_) => WorldStatusV1::Fault as i32,
    }
}

/// # Safety
/// `ctx` must be a retained `WorldService`; `owner`, `query`,
/// `out_total`, and `out_written` must be complete and disjoint, and when
/// the requested capacity is nonzero `out` must address `buffer_bytes`
/// initialized entity slots whose first header is valid.
pub unsafe extern "system" fn world_entities_cb(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    query: *const WorldQueryV1,
    out: *mut WorldEntityV1,
    buffer_bytes: u32,
    out_total: *mut u32,
    out_written: *mut u32,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        world_entities_inner(ctx, owner, query, out, buffer_bytes, out_total, out_written)
    })) {
        Ok(status) => status as i32,
        Err(_) => WorldStatusV1::Fault as i32,
    }
}

/// # Safety
/// `ctx` must be a retained `WorldService`; `owner` and `mutation` must be
/// complete, initialized, exclusively owned buffers with valid headers,
/// disjoint from each other and from `ctx`.
pub unsafe extern "system" fn world_mutate_cb(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    mutation: *const WorldMutationV1,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        world_mutate_inner(ctx, owner, mutation)
    })) {
        Ok(status) => status as i32,
        Err(_) => WorldStatusV1::Fault as i32,
    }
}

/// # Safety
/// `ctx` must be a retained `WorldService` and `owner` a complete,
/// initialized, exclusively owned `WorldOwnerV1` buffer with a valid
/// header, disjoint from `ctx`.
pub unsafe extern "system" fn world_close_cb(ctx: *mut c_void, owner: *const WorldOwnerV1) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        world_close_inner(ctx, owner)
    })) {
        Ok(status) => status as i32,
        Err(_) => WorldStatusV1::Fault as i32,
    }
}

const _: () = {
    assert!(WORLD_ENTITY_V1_SIZE as usize == std::mem::size_of::<WorldEntityV1>());
    assert!(WORLD_OWNER_V1_SIZE as usize == std::mem::size_of::<WorldOwnerV1>());
    assert!(WORLD_ENTITY_REF_V1_SIZE as usize == std::mem::size_of::<WorldEntityRefV1>());
    assert!(WORLD_QUERY_V1_SIZE as usize == std::mem::size_of::<WorldQueryV1>());
    assert!(WORLD_MUTATION_V1_SIZE as usize == std::mem::size_of::<WorldMutationV1>());
    assert!(HOST_API_V4_SIZE == std::mem::size_of::<HostApiV4>());
    assert!(
        WORLD_QUERY_PAGE_CAPACITY_V1 as usize
            == (WORLD_MAX_CALL_BYTES as usize) / (WORLD_ENTITY_V1_SIZE as usize)
    );
};

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_plugin_abi::{
        ABI_VERSION_V1, CONSOLE_HOST_EXTENSION_VERSION_V1, HostApiV1, HostApiV2,
        NATIVE_HOST_EXTENSION_VERSION_V1, host_api_v2_prefix, host_api_v3_prefix,
    };

    fn ped(id: u64, vehicle_id: u64) -> WorldEntityV1 {
        WorldEntityV1 {
            id,
            kind: WorldKindV1::Ped as u32,
            model_hash: 0x1111_2222_3333_4444,
            position: [1.0, 2.0, 3.0],
            rotation: [0.25, 0.5, 0.75],
            heading: 0.5,
            health: 80.0,
            max_health: 100.0,
            in_vehicle: if vehicle_id == 0 { 0 } else { 1 },
            vehicle_id,
            ped_gender: 1,
            ped_is_human: 1,
            ped_weapon_hash: 0x5555_6666,
            ped_armor: 10.0,
            ..WorldEntityV1::default()
        }
    }

    fn vehicle(id: u64) -> WorldEntityV1 {
        WorldEntityV1 {
            id,
            kind: WorldKindV1::Vehicle as u32,
            model_hash: 0x7777_8888_9999_aaaa,
            position: [4.0, 5.0, 6.0],
            health: 500.0,
            max_health: 1000.0,
            vehicle_is_bike: 1,
            vehicle_occupants: 2,
            vehicle_primary_color: 7,
            vehicle_secondary_color: 9,
            vehicle_speed: 12.5,
            ..WorldEntityV1::default()
        }
    }

    fn object(id: u64) -> WorldEntityV1 {
        WorldEntityV1 {
            id,
            kind: WorldKindV1::Object as u32,
            model_hash: 0xbbbb_cccc,
            position: [7.0, 8.0, 9.0],
            health: 10.0,
            max_health: 10.0,
            object_is_fragment: 1,
            ..WorldEntityV1::default()
        }
    }

    fn template() -> Vec<WorldEntityV1> {
        vec![ped(10, 20), vehicle(20), object(30)]
    }

    fn unsorted_template() -> Vec<WorldEntityV1> {
        vec![object(30), ped(10, 20), vehicle(20)]
    }

    fn query(kind: u32, offset: u32, capacity: u32) -> WorldQueryV1 {
        WorldQueryV1 {
            kind,
            offset,
            capacity,
            ..WorldQueryV1::default()
        }
    }

    fn entity_ref(entity: &WorldEntityV1) -> WorldEntityRefV1 {
        WorldEntityRefV1 {
            id: entity.id,
            generation: entity.generation,
            issuance: entity.issuance,
            ..WorldEntityRefV1::default()
        }
    }

    fn mutation(
        reference: WorldEntityRefV1,
        operation: WorldMutationOperationV1,
        values: [u32; 4],
    ) -> WorldMutationV1 {
        WorldMutationV1 {
            entity: reference,
            operation: operation as u32,
            values,
            ..WorldMutationV1::default()
        }
    }

    fn stamped(service: &WorldService, owner: &WorldOwnerV1) -> Vec<WorldEntityV1> {
        service
            .world_entities(
                owner,
                &query(WorldKindV1::All as u32, 0, WORLD_QUERY_PAGE_CAPACITY_V1),
            )
            .unwrap()
            .entities
    }

    fn find<'a>(entities: &'a [WorldEntityV1], id: u64) -> &'a WorldEntityV1 {
        entities
            .iter()
            .find(|entity| entity.id == id)
            .expect("fixture entity present")
    }

    fn entity_bytes(entity: &WorldEntityV1) -> Vec<u8> {
        unsafe {
            std::slice::from_raw_parts(
                (entity as *const WorldEntityV1).cast::<u8>(),
                std::mem::size_of::<WorldEntityV1>(),
            )
        }
        .to_vec()
    }

    fn snapshot_err(entities: Vec<WorldEntityV1>) -> WorldStatusV1 {
        WorldService::from_snapshot(entities, false)
            .err()
            .expect("template must be rejected")
    }

    fn minimal_v3() -> HostApiV3 {
        HostApiV3 {
            v2: HostApiV2 {
                v1: HostApiV1 {
                    version: ABI_VERSION_V1,
                    prefix_size: host_api_v3_prefix(),
                    log: None,
                    ctx: std::ptr::null_mut(),
                    title_base: 0,
                    title_path_ptr: std::ptr::null(),
                    title_path_len: 0,
                    original_hash: [0; 32],
                    native_call_readonly: None,
                    register_command: None,
                    unregister_command: None,
                    execute_command: None,
                    invoke_native: None,
                    drain_native_invokes: None,
                },
                native_version: NATIVE_HOST_EXTENSION_VERSION_V1,
                native_size: host_api_v2_prefix(),
                native_ctx: std::ptr::null_mut(),
                call_native: None,
                poll_native: None,
                cancel_native: None,
            },
            console_version: CONSOLE_HOST_EXTENSION_VERSION_V1,
            console_size: host_api_v3_prefix(),
            console_ctx: std::ptr::null_mut(),
            console_print: None,
            console_is_open: None,
            console_request_open: None,
        }
    }

    #[test]
    fn status_numeric_mapping_and_record_defaults() {
        let cases = [
            (WorldStatusV1::Ok, 0),
            (WorldStatusV1::InvalidArgument, -1),
            (WorldStatusV1::NotFound, -2),
            (WorldStatusV1::Bounds, -4),
            (WorldStatusV1::Fault, -5),
            (WorldStatusV1::Unsupported, -6),
            (WorldStatusV1::BadState, -7),
            (WorldStatusV1::BadVersion, -15),
            (WorldStatusV1::StaleReference, -17),
            (WorldStatusV1::NotReady, -18),
            (WorldStatusV1::LimitExceeded, -19),
        ];
        for (status, raw) in cases {
            assert_eq!(status as i32, raw);
        }

        let owner = WorldOwnerV1::default();
        assert_eq!((owner.size, owner.version), (WORLD_OWNER_V1_SIZE, 1));
        assert_eq!((owner.id, owner.generation), (0, 0));

        let entity = WorldEntityV1::default();
        assert_eq!((entity.size, entity.version), (WORLD_ENTITY_V1_SIZE, 1));
        assert_eq!(entity.status, WorldStatusV1::Ok as i32);

        let page_query = WorldQueryV1::default();
        assert_eq!(page_query.capacity, WORLD_QUERY_PAGE_CAPACITY_V1);
        assert_eq!(page_query.kind, WorldKindV1::All as u32);

        let entry = WorldMutationV1::default();
        assert_eq!((entry.size, entry.version), (WORLD_MUTATION_V1_SIZE, 1));
        assert_eq!(entry.operation, 0);
    }

    #[test]
    fn disabled_default_refuses_every_operation() {
        let service = WorldService::default();
        let owner = WorldOwnerV1::default();
        let reference = WorldEntityRefV1::default();
        let entry = mutation(
            reference,
            WorldMutationOperationV1::SetPosition,
            [0, 0, 0, 0],
        );
        assert_eq!(service.open_owner().err(), Some(WorldStatusV1::Unsupported));
        assert_eq!(service.close_owner(&owner), WorldStatusV1::Unsupported);
        assert_eq!(
            service.world_snapshot(&owner, &entry.entity).err(),
            Some(WorldStatusV1::Unsupported)
        );
        assert_eq!(
            service
                .world_entities(&owner, &WorldQueryV1::default())
                .err(),
            Some(WorldStatusV1::Unsupported)
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Unsupported);
        assert_eq!(
            service.replace_snapshot(template()),
            WorldStatusV1::Unsupported
        );
        service.close_all();
        assert_eq!(service.open_owner().err(), Some(WorldStatusV1::Unsupported));
    }

    #[test]
    fn pending_host_opens_and_closes_but_data_is_not_ready() {
        let service = WorldService::pending_host();
        let owner = service.open_owner().unwrap();
        assert_eq!((owner.size, owner.version), (WORLD_OWNER_V1_SIZE, 1));
        assert_ne!(owner.id, 0);
        assert_ne!(owner.generation, 0);

        let reference = WorldEntityRefV1 {
            id: 1,
            generation: owner.generation,
            issuance: 1,
            ..WorldEntityRefV1::default()
        };
        assert_eq!(
            service.world_snapshot(&owner, &reference).err(),
            Some(WorldStatusV1::NotReady)
        );
        assert_eq!(
            service
                .world_entities(&owner, &query(WorldKindV1::All as u32, 0, 1),)
                .err(),
            Some(WorldStatusV1::NotReady)
        );
        let entry = mutation(
            reference,
            WorldMutationOperationV1::SetPosition,
            [1.0f32.to_bits(), 2.0f32.to_bits(), 3.0f32.to_bits(), 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::NotReady);
        assert_eq!(service.close_owner(&owner), WorldStatusV1::Ok);
        assert_eq!(service.close_owner(&owner), WorldStatusV1::StaleReference);
    }

    #[test]
    fn snapshot_import_stamps_owner_and_orders_by_id() {
        let service = WorldService::from_snapshot(unsorted_template(), false).unwrap();
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        assert_eq!(
            entities.iter().map(|entity| entity.id).collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
        for entity in &entities {
            assert_eq!(entity.generation, owner.generation);
            assert_ne!(entity.issuance, 0);
            assert_eq!(entity.size, WORLD_ENTITY_V1_SIZE);
            assert_eq!(entity.version, WORLD_VERSION_V1);
        }
        assert_ne!(find(&entities, 10).issuance, find(&entities, 20).issuance);

        let ped = find(&entities, 10);
        let vehicle_entity = find(&entities, 20);
        assert_eq!(ped.vehicle_id, vehicle_entity.id);
        assert_eq!(ped.vehicle_generation, vehicle_entity.generation);
        assert_eq!(ped.vehicle_issuance, vehicle_entity.issuance);
        assert_eq!(ped.in_vehicle, 1);

        for entity in &entities {
            let read = service.world_snapshot(&owner, &entity_ref(entity)).unwrap();
            assert_eq!(entity_bytes(&read), entity_bytes(entity));
        }
    }

    #[test]
    fn per_owner_copies_are_independent_with_fresh_issuance() {
        let service = WorldService::from_snapshot(template(), true).unwrap();
        let owner_a = service.open_owner().unwrap();
        let owner_b = service.open_owner().unwrap();
        assert_ne!(owner_a.id, owner_b.id);
        assert_ne!(owner_a.generation, owner_b.generation);

        let entities_a = stamped(&service, &owner_a);
        let entities_b = stamped(&service, &owner_b);
        assert_ne!(
            find(&entities_a, 10).issuance,
            find(&entities_b, 10).issuance
        );
        assert_ne!(
            find(&entities_a, 10).vehicle_issuance,
            find(&entities_b, 10).vehicle_issuance
        );

        let entry = mutation(
            entity_ref(find(&entities_a, 10)),
            WorldMutationOperationV1::SetPosition,
            [9.0f32.to_bits(), 9.0f32.to_bits(), 9.0f32.to_bits(), 0],
        );
        assert_eq!(service.mutate(&owner_a, &entry), WorldStatusV1::Ok);
        let ped_b = service
            .world_snapshot(&owner_b, &entity_ref(find(&entities_b, 10)))
            .unwrap();
        assert_eq!(ped_b.position, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn template_validation_rejects_malformed_records() {
        assert!(WorldService::from_snapshot(template(), false).is_ok());

        let mut duplicate = template();
        duplicate.push(vehicle(20));
        assert_eq!(snapshot_err(duplicate), WorldStatusV1::InvalidArgument);

        let mut zero_id = template();
        zero_id[1].id = 0;
        assert_eq!(snapshot_err(zero_id), WorldStatusV1::InvalidArgument);

        let too_many: Vec<WorldEntityV1> =
            (1..=WORLD_MAX_ENTITIES as u64 + 1).map(object).collect();
        assert_eq!(snapshot_err(too_many), WorldStatusV1::LimitExceeded);

        let mut bad_size = template();
        bad_size[0].size = 1;
        assert_eq!(snapshot_err(bad_size), WorldStatusV1::BadVersion);
        let mut bad_version = template();
        bad_version[0].version = 2;
        assert_eq!(snapshot_err(bad_version), WorldStatusV1::BadVersion);

        let mut cases: Vec<Vec<WorldEntityV1>> = Vec::new();
        let mut with = |f: &dyn Fn(&mut Vec<WorldEntityV1>)| {
            let mut entities = template();
            f(&mut entities);
            cases.push(entities);
        };
        with(&|entities| entities[0].kind = 0);
        with(&|entities| entities[0].kind = 4);
        with(&|entities| entities[0].status = -1);
        with(&|entities| entities[0].reserved = 1);
        with(&|entities| entities[0].position[0] = f32::NAN);
        with(&|entities| entities[0].rotation[1] = f32::INFINITY);
        with(&|entities| entities[0].heading = f32::NAN);
        with(&|entities| entities[0].health = f32::INFINITY);
        with(&|entities| entities[0].max_health = f32::NAN);
        with(&|entities| entities[0].ped_armor = f32::INFINITY);
        with(&|entities| entities[1].vehicle_speed = f32::NAN);
        with(&|entities| entities[0].is_dead = 2);
        with(&|entities| entities[1].frozen = 2);
        with(&|entities| entities[0].ped_is_human = 3);
        with(&|entities| entities[1].vehicle_engine_running = 2);
        with(&|entities| entities[2].object_is_fragment = 2);
        with(&|entities| entities[0].ped_gender = 3);
        with(&|entities| entities[0].vehicle_engine_running = 1);
        with(&|entities| entities[0].vehicle_speed = 1.0);
        with(&|entities| entities[1].ped_is_human = 1);
        with(&|entities| entities[1].ped_armor = 1.0);
        with(&|entities| entities[1].object_physics_active = 1);
        with(&|entities| entities[2].ped_weapon_hash = 1);
        with(&|entities| entities[2].vehicle_occupants = 1);
        with(&|entities| entities[1].vehicle_id = 99);
        with(&|entities| entities[0].in_vehicle = 0);
        for entities in cases {
            assert_eq!(snapshot_err(entities), WorldStatusV1::InvalidArgument);
        }

        assert_eq!(
            snapshot_err(vec![ped(10, 999), vehicle(20), object(30)]),
            WorldStatusV1::InvalidArgument
        );
        assert_eq!(
            snapshot_err(vec![ped(10, 30), vehicle(20), object(30)]),
            WorldStatusV1::InvalidArgument
        );
        assert_eq!(
            snapshot_err(vec![ped(10, 10), vehicle(20), object(30)]),
            WorldStatusV1::InvalidArgument
        );
        let mut in_vehicle_without_vehicle = ped(10, 0);
        in_vehicle_without_vehicle.in_vehicle = 1;
        assert_eq!(
            snapshot_err(vec![in_vehicle_without_vehicle, vehicle(20)]),
            WorldStatusV1::InvalidArgument
        );
    }

    #[test]
    fn query_bounds_filtering_and_pagination() {
        let service = WorldService::from_snapshot(unsorted_template(), false).unwrap();
        let owner = service.open_owner().unwrap();

        let page = service
            .world_entities(&owner, &query(WorldKindV1::All as u32, 1, 1))
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(
            page.entities
                .iter()
                .map(|entity| entity.id)
                .collect::<Vec<_>>(),
            vec![20]
        );

        let vehicles = service
            .world_entities(&owner, &query(WorldKindV1::Vehicle as u32, 0, 356))
            .unwrap();
        assert_eq!(vehicles.total, 1);
        assert_eq!(vehicles.entities[0].id, 20);

        let empty = service
            .world_entities(&owner, &query(WorldKindV1::All as u32, 3, 0))
            .unwrap();
        assert_eq!((empty.total, empty.entities.len()), (3, 0));
        let past_end = service
            .world_entities(&owner, &query(WorldKindV1::All as u32, 4096, 1))
            .unwrap();
        assert_eq!((past_end.total, past_end.entities.len()), (3, 0));

        for bad in [
            query(WorldKindV1::All as u32, 4097, 1),
            query(WorldKindV1::All as u32, 0, 4097),
            query(WorldKindV1::All as u32, 0, 357),
            query(WorldKindV1::All as u32, 0, 4096),
        ] {
            assert_eq!(
                service.world_entities(&owner, &bad).err(),
                Some(WorldStatusV1::Bounds)
            );
        }

        let mut wrong_kind = query(4, 0, 1);
        assert_eq!(
            service.world_entities(&owner, &wrong_kind).err(),
            Some(WorldStatusV1::InvalidArgument)
        );
        wrong_kind.kind = WorldKindV1::All as u32;
        wrong_kind.reserved = 1;
        assert_eq!(
            service.world_entities(&owner, &wrong_kind).err(),
            Some(WorldStatusV1::InvalidArgument)
        );
        wrong_kind.reserved = 0;
        wrong_kind.version = 2;
        assert_eq!(
            service.world_entities(&owner, &wrong_kind).err(),
            Some(WorldStatusV1::BadVersion)
        );
    }

    #[test]
    fn stale_and_foreign_refs_refuse_before_lookup() {
        let service = WorldService::from_snapshot(template(), true).unwrap();
        let owner = service.open_owner().unwrap();
        let other_owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        let ped = find(&entities, 10).clone();
        let good = entity_ref(&ped);

        let mut wrong_generation = good;
        wrong_generation.generation += 1;
        let mut wrong_issuance = good;
        wrong_issuance.issuance += 1;
        let mut wrong_id = good;
        wrong_id.id = 999;
        let mut zero_id = good;
        zero_id.id = 0;
        let mut zero_issuance = good;
        zero_issuance.issuance = 0;
        let other_owner_ref = entity_ref(find(&stamped(&service, &other_owner), 10));
        for reference in [
            wrong_generation,
            wrong_issuance,
            wrong_id,
            zero_id,
            zero_issuance,
            other_owner_ref,
        ] {
            assert_eq!(
                service.world_snapshot(&owner, &reference).err(),
                Some(WorldStatusV1::StaleReference)
            );
            let entry = mutation(reference, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
            assert_eq!(
                service.mutate(&owner, &entry),
                WorldStatusV1::StaleReference
            );
        }

        let foreign_owner = WorldOwnerV1 {
            id: owner.id,
            generation: owner.generation + 5,
            ..WorldOwnerV1::default()
        };
        assert_eq!(
            service.world_snapshot(&foreign_owner, &good).err(),
            Some(WorldStatusV1::StaleReference)
        );

        let mut bad_header = good;
        bad_header.version = 2;
        assert_eq!(
            service.world_snapshot(&owner, &bad_header).err(),
            Some(WorldStatusV1::BadVersion)
        );
        let mut bad_owner_header = owner;
        bad_owner_header.size = 1;
        assert_eq!(
            service.world_snapshot(&bad_owner_header, &good).err(),
            Some(WorldStatusV1::BadVersion)
        );

        assert_eq!(service.close_owner(&owner), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &bad_header),
            Err(WorldStatusV1::BadVersion)
        );
        let bad_query = WorldQueryV1 {
            version: 2,
            ..WorldQueryV1::default()
        };
        assert_eq!(
            service.world_entities(&owner, &bad_query),
            Err(WorldStatusV1::BadVersion)
        );
        assert_eq!(
            service.world_snapshot(&owner, &good).err(),
            Some(WorldStatusV1::StaleReference)
        );
    }

    #[test]
    fn close_owner_invalidates_and_fresh_generation_differs() {
        let service = WorldService::from_snapshot(template(), false).unwrap();
        let first = service.open_owner().unwrap();
        let first_entities = stamped(&service, &first);
        let first_ref = entity_ref(find(&first_entities, 10));
        assert_eq!(service.close_owner(&first), WorldStatusV1::Ok);
        assert_eq!(service.close_owner(&first), WorldStatusV1::StaleReference);

        let second = service.open_owner().unwrap();
        assert_ne!(first.id, second.id);
        assert_ne!(first.generation, second.generation);
        assert_eq!(
            service.world_snapshot(&second, &first_ref).err(),
            Some(WorldStatusV1::StaleReference)
        );
        let second_entities = stamped(&service, &second);
        assert_ne!(
            find(&second_entities, 10).issuance,
            find(&first_entities, 10).issuance
        );
        assert!(
            service
                .world_snapshot(&second, &entity_ref(find(&second_entities, 10)))
                .is_ok()
        );
    }

    #[test]
    fn owner_cap_and_counter_exhaustion_are_bounded() {
        let service = WorldService::pending_host();
        let mut owners = Vec::new();
        for _ in 0..WORLD_MAX_OWNERS {
            owners.push(service.open_owner().unwrap());
        }
        assert_eq!(
            service.open_owner().err(),
            Some(WorldStatusV1::LimitExceeded)
        );
        let removed = owners.remove(0);
        assert_eq!(service.close_owner(&removed), WorldStatusV1::Ok);
        let reopened = service.open_owner().unwrap();
        assert_ne!(reopened.id, removed.id);
        assert_ne!(reopened.generation, removed.generation);

        let exhausted_id = WorldService::from_snapshot(template(), false).unwrap();
        exhausted_id.lock().next_owner_id = u64::MAX;
        assert_eq!(
            exhausted_id.open_owner().err(),
            Some(WorldStatusV1::LimitExceeded)
        );
        assert!(exhausted_id.lock().owners.is_empty());

        let exhausted_generation = AtomicU64::new(u64::MAX);
        assert_eq!(
            allocate_generation(&exhausted_generation).err(),
            Some(WorldStatusV1::LimitExceeded)
        );
        assert_eq!(exhausted_generation.load(Ordering::Relaxed), u64::MAX);

        let exhausted_issuance = WorldService::from_snapshot(template(), false).unwrap();
        exhausted_issuance.lock().next_issuance = u64::MAX;
        assert_eq!(
            exhausted_issuance.open_owner().err(),
            Some(WorldStatusV1::LimitExceeded)
        );
        assert!(exhausted_issuance.lock().owners.is_empty());
    }

    #[test]
    fn references_and_owners_are_foreign_across_service_instances() {
        let first = WorldService::from_snapshot(template(), true).unwrap();
        let second = WorldService::from_snapshot(template(), true).unwrap();
        let first_owner = first.open_owner().unwrap();
        let second_owner = second.open_owner().unwrap();
        let first_entity = stamped(&first, &first_owner)[0];
        let first_ref = entity_ref(&first_entity);
        assert_ne!(first_owner.generation, second_owner.generation);
        for owner in [first_owner, second_owner] {
            assert_eq!(
                second.world_snapshot(&owner, &first_ref),
                Err(WorldStatusV1::StaleReference)
            );
            assert_eq!(
                second.mutate(
                    &owner,
                    &mutation(first_ref, WorldMutationOperationV1::Delete, [0; 4])
                ),
                WorldStatusV1::StaleReference
            );
        }
        assert_eq!(
            second.close_owner(&first_owner),
            WorldStatusV1::StaleReference
        );
        assert_eq!(stamped(&second, &second_owner).len(), 3);
    }

    #[test]
    fn synthetic_mutations_apply_all_operations() {
        let service = WorldService::from_snapshot(template(), true).unwrap();
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        let ped_ref = entity_ref(find(&entities, 10));
        let vehicle_ref = entity_ref(find(&entities, 20));
        let object_ref = entity_ref(find(&entities, 30));

        let entry = mutation(
            ped_ref,
            WorldMutationOperationV1::SetPosition,
            [4.0f32.to_bits(), 5.0f32.to_bits(), 6.0f32.to_bits(), 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &ped_ref).unwrap().position,
            [4.0, 5.0, 6.0]
        );

        let entry = mutation(
            ped_ref,
            WorldMutationOperationV1::SetRotation,
            [0.0f32.to_bits(), 1.0f32.to_bits(), 2.0f32.to_bits(), 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &ped_ref).unwrap().rotation,
            [0.0, 1.0, 2.0]
        );

        let entry = mutation(
            ped_ref,
            WorldMutationOperationV1::SetHealth,
            [0.0f32.to_bits(), 0, 0, 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &ped_ref).unwrap().health,
            0.0
        );

        let entry = mutation(
            ped_ref,
            WorldMutationOperationV1::SetModel,
            [0x1122_3344, 0x5566_7788, 0, 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &ped_ref).unwrap().model_hash,
            0x5566_7788_1122_3344
        );

        let entry = mutation(
            vehicle_ref,
            WorldMutationOperationV1::SetEngineRunning,
            [1, 0, 0, 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service
                .world_snapshot(&owner, &vehicle_ref)
                .unwrap()
                .vehicle_engine_running,
            1
        );

        let entry = mutation(
            vehicle_ref,
            WorldMutationOperationV1::SetColors,
            [42, 43, 0, 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        let vehicle_entity = service.world_snapshot(&owner, &vehicle_ref).unwrap();
        assert_eq!(vehicle_entity.vehicle_primary_color, 42);
        assert_eq!(vehicle_entity.vehicle_secondary_color, 43);

        let entry = mutation(
            object_ref,
            WorldMutationOperationV1::SetPhysicsActive,
            [1, 0, 0, 0],
        );
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service
                .world_snapshot(&owner, &object_ref)
                .unwrap()
                .object_physics_active,
            1
        );

        let entry = mutation(object_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &object_ref).err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(stamped(&service, &owner).len(), 2);
    }

    #[test]
    fn mutation_refusals_have_zero_side_effects() {
        // Read-only snapshot: every well-formed write refuses with BadState.
        let readonly = WorldService::from_snapshot(template(), false).unwrap();
        let readonly_owner = readonly.open_owner().unwrap();
        let readonly_entities = stamped(&readonly, &readonly_owner);
        let readonly_ped = entity_ref(find(&readonly_entities, 10));
        let readonly_before = entity_bytes(find(&readonly_entities, 10));
        let entry = mutation(
            readonly_ped,
            WorldMutationOperationV1::SetPosition,
            [9.0f32.to_bits(), 9.0f32.to_bits(), 9.0f32.to_bits(), 0],
        );
        assert_eq!(
            readonly.mutate(&readonly_owner, &entry),
            WorldStatusV1::BadState
        );
        assert_eq!(
            entity_bytes(
                &readonly
                    .world_snapshot(&readonly_owner, &readonly_ped)
                    .unwrap()
            ),
            readonly_before
        );

        let service = WorldService::from_snapshot(template(), true).unwrap();
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        let ped_ref = entity_ref(find(&entities, 10));
        let vehicle_ref = entity_ref(find(&entities, 20));
        let object_ref = entity_ref(find(&entities, 30));
        let vehicle_before = entity_bytes(find(&entities, 20));

        let refusals: Vec<(WorldMutationV1, WorldStatusV1)> = vec![
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetEngineRunning,
                    [1, 0, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    object_ref,
                    WorldMutationOperationV1::SetColors,
                    [1, 2, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    vehicle_ref,
                    WorldMutationOperationV1::SetPhysicsActive,
                    [1, 0, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetPosition,
                    [f32::NAN.to_bits(), 0, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetPosition,
                    [f32::INFINITY.to_bits(), 0, 0, 1],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetRotation,
                    [0, f32::NAN.to_bits(), 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetHealth,
                    [(-1.0f32).to_bits(), 0, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetHealth,
                    [1.0f32.to_bits(), 1, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(ped_ref, WorldMutationOperationV1::SetModel, [0, 0, 0, 0]),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(ped_ref, WorldMutationOperationV1::SetModel, [1, 0, 1, 0]),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    vehicle_ref,
                    WorldMutationOperationV1::SetEngineRunning,
                    [2, 0, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    vehicle_ref,
                    WorldMutationOperationV1::SetColors,
                    [1, 2, 3, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(
                    object_ref,
                    WorldMutationOperationV1::SetPhysicsActive,
                    [2, 0, 0, 0],
                ),
                WorldStatusV1::InvalidArgument,
            ),
            (
                mutation(ped_ref, WorldMutationOperationV1::Delete, [1, 0, 0, 0]),
                WorldStatusV1::InvalidArgument,
            ),
        ];
        for (entry, expected) in refusals {
            assert_eq!(service.mutate(&owner, &entry), expected);
        }

        let mut unknown_operation =
            mutation(ped_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        unknown_operation.operation = 9;
        assert_eq!(
            service.mutate(&owner, &unknown_operation),
            WorldStatusV1::InvalidArgument
        );
        let mut zero_operation = unknown_operation;
        zero_operation.operation = 0;
        assert_eq!(
            service.mutate(&owner, &zero_operation),
            WorldStatusV1::InvalidArgument
        );
        let mut reserved = mutation(ped_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        reserved.reserved = 1;
        assert_eq!(
            service.mutate(&owner, &reserved),
            WorldStatusV1::InvalidArgument
        );
        let mut bad_version = mutation(ped_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        bad_version.version = 2;
        assert_eq!(
            service.mutate(&owner, &bad_version),
            WorldStatusV1::BadVersion
        );
        let mut bad_ref_header = mutation(ped_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        bad_ref_header.entity.size = 1;
        assert_eq!(
            service.mutate(&owner, &bad_ref_header),
            WorldStatusV1::BadVersion
        );

        assert_eq!(
            entity_bytes(&service.world_snapshot(&owner, &vehicle_ref).unwrap()),
            vehicle_before
        );
        assert_eq!(stamped(&service, &owner).len(), 3);
    }

    #[test]
    fn delete_removes_id_and_clears_vehicle_relationships() {
        let service = WorldService::from_snapshot(template(), true).unwrap();
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        let ped_ref = entity_ref(find(&entities, 10));
        let vehicle_ref = entity_ref(find(&entities, 20));

        let entry = mutation(vehicle_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Ok);
        assert_eq!(
            service.world_snapshot(&owner, &vehicle_ref).err(),
            Some(WorldStatusV1::StaleReference)
        );
        let ped = service.world_snapshot(&owner, &ped_ref).unwrap();
        assert_eq!(ped.in_vehicle, 0);
        assert_eq!(ped.vehicle_id, 0);
        assert_eq!(ped.vehicle_generation, 0);
        assert_eq!(ped.vehicle_issuance, 0);

        let delete_ped = mutation(ped_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        assert_eq!(service.mutate(&owner, &delete_ped), WorldStatusV1::Ok);
        assert_eq!(
            service.mutate(&owner, &delete_ped),
            WorldStatusV1::StaleReference
        );
        assert_eq!(
            service.world_snapshot(&owner, &ped_ref).err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(stamped(&service, &owner).len(), 1);
    }

    #[test]
    fn replace_snapshot_invalidates_old_issuances() {
        let service = WorldService::from_snapshot(template(), false).unwrap();
        let old_owner = service.open_owner().unwrap();
        let old_entities = stamped(&service, &old_owner);
        let old_ref = entity_ref(find(&old_entities, 10));

        // A refused replacement leaves the old source untouched.
        let mut invalid = template();
        invalid[0].reserved = 1;
        assert_eq!(
            service.replace_snapshot(invalid),
            WorldStatusV1::InvalidArgument
        );
        assert!(service.world_snapshot(&old_owner, &old_ref).is_ok());

        assert_eq!(
            service.replace_snapshot(vec![object(40), vehicle(50)]),
            WorldStatusV1::Ok
        );
        assert_eq!(
            service.world_snapshot(&old_owner, &old_ref).err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(
            service
                .world_entities(&old_owner, &query(WorldKindV1::All as u32, 0, 1),)
                .err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(service.close_owner(&old_owner), WorldStatusV1::Ok);

        let new_owner = service.open_owner().unwrap();
        let new_entities = stamped(&service, &new_owner);
        assert_eq!(
            new_entities
                .iter()
                .map(|entity| entity.id)
                .collect::<Vec<_>>(),
            vec![40, 50]
        );
    }

    #[test]
    fn close_all_seals_service() {
        let service = WorldService::from_snapshot(template(), true).unwrap();
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        let reference = entity_ref(find(&entities, 10));
        service.close_all();

        assert_eq!(service.open_owner().err(), Some(WorldStatusV1::BadState));
        assert_eq!(
            service.world_snapshot(&owner, &reference).err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(
            service
                .world_entities(&owner, &query(WorldKindV1::All as u32, 0, 1),)
                .err(),
            Some(WorldStatusV1::StaleReference)
        );
        let entry = mutation(reference, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        assert_eq!(
            service.mutate(&owner, &entry),
            WorldStatusV1::StaleReference
        );
        assert_eq!(service.close_owner(&owner), WorldStatusV1::StaleReference);
        assert_eq!(
            service.replace_snapshot(template()),
            WorldStatusV1::BadState
        );
    }

    #[test]
    fn concurrent_owners_read_independently() {
        let service = Arc::new(WorldService::from_snapshot(template(), false).unwrap());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let worker = Arc::clone(&service);
            handles.push(std::thread::spawn(move || {
                let owner = worker.open_owner().unwrap();
                let entities = stamped(&worker, &owner);
                assert_eq!(entities.len(), 3);
                let ped = worker
                    .world_snapshot(&owner, &entity_ref(find(&entities, 10)))
                    .unwrap();
                assert_eq!(ped.id, 10);
                assert_eq!(worker.close_owner(&owner), WorldStatusV1::Ok);
                ped.id
            }));
        }
        for handle in handles {
            assert_eq!(handle.join().unwrap(), 10);
        }
    }

    fn canary_owner() -> WorldOwnerV1 {
        WorldOwnerV1 {
            id: 0xaaaa,
            generation: 0xbbbb,
            ..WorldOwnerV1::default()
        }
    }

    fn canary_entity() -> WorldEntityV1 {
        WorldEntityV1 {
            id: 0xcccc,
            generation: 0xdddd,
            issuance: 0xeeee,
            model_hash: 0x1111_2222,
            position: [9.0, 9.0, 9.0],
            ..WorldEntityV1::default()
        }
    }

    #[test]
    fn host_api_tail_and_disabled_callbacks_preserve_outputs() {
        let service = Arc::new(WorldService::default());
        let api = unsafe { service.host_api(minimal_v3()) };
        assert_eq!(api.world_version, WORLD_VERSION_V1);
        assert_eq!(api.world_size, HOST_API_V4_SIZE as u32);
        assert_eq!(api.v3.v2.v1.prefix_size, host_api_v4_prefix());
        assert_eq!(api.v3.v2.native_size, host_api_v2_prefix());
        assert_eq!(api.v3.console_size, host_api_v3_prefix());
        assert_eq!(
            api.world_ctx,
            Arc::as_ptr(&service).cast_mut().cast::<c_void>()
        );
        assert!(api.world_open.is_some());
        assert!(api.world_snapshot.is_some());
        assert!(api.world_entities.is_some());
        assert!(api.world_mutate.is_some());
        assert!(api.world_close.is_some());

        let mut out = canary_owner();
        let code = unsafe { api.world_open.unwrap()(api.world_ctx, &mut out) };
        assert_eq!(code, WorldStatusV1::Unsupported as i32);
        assert_eq!((out.id, out.generation), (0xaaaa, 0xbbbb));
    }

    #[test]
    fn callbacks_round_trip_and_preserve_payloads_on_failure() {
        let service = Arc::new(WorldService::from_snapshot(template(), true).unwrap());
        let api = unsafe { service.host_api(minimal_v3()) };
        let ctx = api.world_ctx;

        // Null and bad-header refusals write nothing.
        let mut out_owner = canary_owner();
        assert_eq!(
            unsafe { api.world_open.unwrap()(std::ptr::null_mut(), &mut out_owner) },
            WorldStatusV1::InvalidArgument as i32
        );
        assert_eq!((out_owner.id, out_owner.generation), (0xaaaa, 0xbbbb));
        let mut bad_header_owner = canary_owner();
        bad_header_owner.version = 2;
        assert_eq!(
            unsafe { api.world_open.unwrap()(ctx, &mut bad_header_owner) },
            WorldStatusV1::BadVersion as i32
        );
        assert_eq!(
            (bad_header_owner.id, bad_header_owner.generation),
            (0xaaaa, 0xbbbb)
        );

        // Open through the callback.
        let mut owner_out = WorldOwnerV1::default();
        assert_eq!(
            unsafe { api.world_open.unwrap()(ctx, &mut owner_out) },
            WorldStatusV1::Ok as i32
        );
        assert_ne!(owner_out.id, 0);
        let owner = owner_out;

        // Snapshot through the callback.
        let entities = stamped(&service, &owner);
        let ped_ref = entity_ref(find(&entities, 10));
        let mut entity_out = canary_entity();
        assert_eq!(
            unsafe { api.world_snapshot.unwrap()(ctx, &owner, &ped_ref, &mut entity_out) },
            WorldStatusV1::Ok as i32
        );
        assert_eq!(entity_out.id, 10);
        assert_eq!(entity_out.position, [1.0, 2.0, 3.0]);

        // A stale snapshot preserves the canary.
        let mut stale_ref = ped_ref;
        stale_ref.issuance += 1;
        let mut stale_out = canary_entity();
        let stale_before = entity_bytes(&stale_out);
        assert_eq!(
            unsafe { api.world_snapshot.unwrap()(ctx, &owner, &stale_ref, &mut stale_out) },
            WorldStatusV1::StaleReference as i32
        );
        assert_eq!(entity_bytes(&stale_out), stale_before);

        // Mutate through the callback, then read the change back.
        let entry = mutation(
            ped_ref,
            WorldMutationOperationV1::SetPosition,
            [8.0f32.to_bits(), 8.0f32.to_bits(), 8.0f32.to_bits(), 0],
        );
        assert_eq!(
            unsafe { api.world_mutate.unwrap()(ctx, &owner, &entry) },
            WorldStatusV1::Ok as i32
        );
        let mut after = canary_entity();
        assert_eq!(
            unsafe { api.world_snapshot.unwrap()(ctx, &owner, &ped_ref, &mut after) },
            WorldStatusV1::Ok as i32
        );
        assert_eq!(after.position, [8.0, 8.0, 8.0]);

        // Entities page through the callback, including totals.
        let page_query = query(WorldKindV1::All as u32, 0, 3);
        let mut page_out = [canary_entity(), canary_entity(), canary_entity()];
        let mut total = 999u32;
        let mut written = 999u32;
        assert_eq!(
            unsafe {
                api.world_entities.unwrap()(
                    ctx,
                    &owner,
                    &page_query,
                    page_out.as_mut_ptr(),
                    (3 * WORLD_ENTITY_V1_SIZE) as u32,
                    &mut total,
                    &mut written,
                )
            },
            WorldStatusV1::Ok as i32
        );
        assert_eq!((total, written), (3, 3));
        assert_eq!(
            page_out.iter().map(|entity| entity.id).collect::<Vec<_>>(),
            vec![10, 20, 30]
        );

        // An undersized callback buffer refuses with Bounds and preserves
        // the array and both totals.
        let page_before: Vec<Vec<u8>> = page_out.iter().map(entity_bytes).collect();
        let mut small_total = 999u32;
        let mut small_written = 999u32;
        assert_eq!(
            unsafe {
                api.world_entities.unwrap()(
                    ctx,
                    &owner,
                    &page_query,
                    page_out.as_mut_ptr(),
                    100,
                    &mut small_total,
                    &mut small_written,
                )
            },
            WorldStatusV1::Bounds as i32
        );
        assert_eq!((small_total, small_written), (999, 999));
        for (entity, before) in page_out.iter().zip(page_before.iter()) {
            assert_eq!(&entity_bytes(entity), before);
        }

        // Bounds must precede even inspecting an output header outside the
        // advertised byte range. Invalid header bytes make the order visible.
        let mut short_out = canary_entity();
        short_out.size = 0;
        let short_before = entity_bytes(&short_out);
        let short_query = query(WorldKindV1::All as u32, 0, 1);
        assert_eq!(
            unsafe {
                api.world_entities.unwrap()(
                    ctx,
                    &owner,
                    &short_query,
                    &mut short_out,
                    0,
                    &mut small_total,
                    &mut small_written,
                )
            },
            WorldStatusV1::Bounds as i32
        );
        assert_eq!(entity_bytes(&short_out), short_before);
        assert_eq!((small_total, small_written), (999, 999));

        // An oversized requested capacity is Bounds, never a truncated page.
        let oversized = query(WorldKindV1::All as u32, 0, 357);
        assert_eq!(
            unsafe {
                api.world_entities.unwrap()(
                    ctx,
                    &owner,
                    &oversized,
                    page_out.as_mut_ptr(),
                    (3 * WORLD_ENTITY_V1_SIZE) as u32,
                    &mut small_total,
                    &mut small_written,
                )
            },
            WorldStatusV1::Bounds as i32
        );
        assert_eq!((small_total, small_written), (999, 999));

        // Close through the callback, then a second close is stale.
        assert_eq!(
            unsafe { api.world_close.unwrap()(ctx, &owner) },
            WorldStatusV1::Ok as i32
        );
        assert_eq!(
            unsafe { api.world_close.unwrap()(ctx, &owner) },
            WorldStatusV1::StaleReference as i32
        );
    }

    #[test]
    fn pending_callbacks_report_not_ready_without_writes() {
        let service = Arc::new(WorldService::pending_host());
        let api = unsafe { service.host_api(minimal_v3()) };
        let ctx = api.world_ctx;

        let mut owner_out = WorldOwnerV1::default();
        assert_eq!(
            unsafe { api.world_open.unwrap()(ctx, &mut owner_out) },
            WorldStatusV1::Ok as i32
        );
        let owner = owner_out;

        let reference = WorldEntityRefV1 {
            id: 1,
            generation: owner.generation,
            issuance: 1,
            ..WorldEntityRefV1::default()
        };
        let mut entity_out = canary_entity();
        let before = entity_bytes(&entity_out);
        assert_eq!(
            unsafe { api.world_snapshot.unwrap()(ctx, &owner, &reference, &mut entity_out) },
            WorldStatusV1::NotReady as i32
        );
        assert_eq!(entity_bytes(&entity_out), before);

        let page_query = query(WorldKindV1::All as u32, 0, 2);
        let mut page_out = [canary_entity(), canary_entity()];
        let page_before: Vec<Vec<u8>> = page_out.iter().map(entity_bytes).collect();
        let mut total = 999u32;
        let mut written = 999u32;
        assert_eq!(
            unsafe {
                api.world_entities.unwrap()(
                    ctx,
                    &owner,
                    &page_query,
                    page_out.as_mut_ptr(),
                    (2 * WORLD_ENTITY_V1_SIZE) as u32,
                    &mut total,
                    &mut written,
                )
            },
            WorldStatusV1::NotReady as i32
        );
        assert_eq!((total, written), (999, 999));
        for (entity, before) in page_out.iter().zip(page_before.iter()) {
            assert_eq!(&entity_bytes(entity), before);
        }

        assert_eq!(
            unsafe { api.world_close.unwrap()(ctx, &owner) },
            WorldStatusV1::Ok as i32
        );
    }

    #[test]
    fn live_pending_reads_and_mutations_are_unsupported_not_not_ready() {
        for service in [WorldService::live_host(), WorldService::live_host_pending()] {
            let owner = service.open_owner().unwrap();
            assert_eq!((owner.size, owner.version), (WORLD_OWNER_V1_SIZE, 1));
            assert_ne!(owner.id, 0);
            assert_ne!(owner.generation, 0);

            let reference = WorldEntityRefV1 {
                id: 1,
                generation: owner.generation,
                issuance: 1,
                ..WorldEntityRefV1::default()
            };
            assert_eq!(
                service.world_snapshot(&owner, &reference).err(),
                Some(WorldStatusV1::Unsupported)
            );
            assert_eq!(
                service
                    .world_entities(&owner, &query(WorldKindV1::All as u32, 0, 1),)
                    .err(),
                Some(WorldStatusV1::Unsupported)
            );
            let entry = mutation(
                reference,
                WorldMutationOperationV1::SetPosition,
                [1.0f32.to_bits(), 2.0f32.to_bits(), 3.0f32.to_bits(), 0],
            );
            assert_eq!(service.mutate(&owner, &entry), WorldStatusV1::Unsupported);

            // Header shape and foreign-owner checks still precede the
            // live refusal, exactly as they precede `NotReady` on a
            // pending-host service.
            let mut bad_header_owner = owner;
            bad_header_owner.version = 2;
            assert_eq!(
                service.world_snapshot(&bad_header_owner, &reference).err(),
                Some(WorldStatusV1::BadVersion)
            );
            let foreign_owner = WorldOwnerV1 {
                id: owner.id,
                generation: owner.generation + 1,
                ..WorldOwnerV1::default()
            };
            assert_eq!(
                service.world_snapshot(&foreign_owner, &reference).err(),
                Some(WorldStatusV1::StaleReference)
            );
            assert_eq!(
                service.mutate(&foreign_owner, &entry),
                WorldStatusV1::StaleReference
            );

            assert_eq!(service.close_owner(&owner), WorldStatusV1::Ok);
            assert_eq!(service.close_owner(&owner), WorldStatusV1::StaleReference);
        }
    }

    #[test]
    fn live_mutation_refusal_reason_names_each_operation() {
        let cases = [
            (WorldMutationOperationV1::SetPosition, "SetPosition"),
            (WorldMutationOperationV1::SetRotation, "SetRotation"),
            (WorldMutationOperationV1::SetHealth, "SetHealth"),
            (WorldMutationOperationV1::SetModel, "SetModel"),
            (
                WorldMutationOperationV1::SetEngineRunning,
                "SetEngineRunning",
            ),
            (WorldMutationOperationV1::SetColors, "SetColors"),
            (
                WorldMutationOperationV1::SetPhysicsActive,
                "SetPhysicsActive",
            ),
            (WorldMutationOperationV1::Delete, "Delete"),
        ];
        let mut seen = std::collections::BTreeSet::new();
        for (operation, name) in cases {
            let reason = live_mutation_refusal_reason(operation);
            assert!(reason.contains(name), "{reason} must name {name}");
            assert!(reason.contains("unsupported"), "{reason} must refuse");
            assert!(
                reason.contains("live"),
                "{reason} must name the live source"
            );
            assert_eq!(
                WorldService::live_mutation_refusal_reason(operation),
                reason
            );
            assert!(
                seen.insert(reason),
                "each operation needs a distinct reason"
            );
        }
        assert_eq!(seen.len(), 8);
    }

    #[test]
    fn live_ingestion_stamps_owners_and_mutations_stay_unsupported() {
        let service = WorldService::live_host();
        let pending_owner = service.open_owner().unwrap();

        // The existing unsequenced ingestion path supplies the live
        // source; the pending owner goes stale by source epoch.
        assert_eq!(service.replace_snapshot(template()), WorldStatusV1::Ok);
        let stale_reference = WorldEntityRefV1 {
            id: 10,
            generation: pending_owner.generation,
            issuance: 1,
            ..WorldEntityRefV1::default()
        };
        assert_eq!(
            service
                .world_snapshot(&pending_owner, &stale_reference)
                .err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(
            service
                .world_entities(&pending_owner, &query(WorldKindV1::All as u32, 0, 1),)
                .err(),
            Some(WorldStatusV1::StaleReference)
        );
        let stale_entry = mutation(
            stale_reference,
            WorldMutationOperationV1::SetPosition,
            [1.0f32.to_bits(), 2.0f32.to_bits(), 3.0f32.to_bits(), 0],
        );
        assert_eq!(
            service.mutate(&pending_owner, &stale_entry),
            WorldStatusV1::StaleReference
        );
        assert_eq!(service.close_owner(&pending_owner), WorldStatusV1::Ok);

        // Owners opened from the live source receive freshly stamped
        // copies, including the remapped ped-to-vehicle relationship.
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        assert_eq!(
            entities.iter().map(|entity| entity.id).collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
        for entity in &entities {
            assert_eq!(entity.generation, owner.generation);
            assert_ne!(entity.issuance, 0);
        }
        assert_ne!(find(&entities, 10).issuance, find(&entities, 20).issuance);
        let ped = find(&entities, 10);
        let vehicle_entity = find(&entities, 20);
        assert_eq!(ped.vehicle_generation, vehicle_entity.generation);
        assert_eq!(ped.vehicle_issuance, vehicle_entity.issuance);

        let ped_ref = entity_ref(find(&entities, 10));
        let vehicle_ref = entity_ref(find(&entities, 20));
        let object_ref = entity_ref(find(&entities, 30));
        let ped_before = entity_bytes(find(&entities, 10));
        let vehicle_before = entity_bytes(find(&entities, 20));

        // Every operation refuses with Unsupported (not the read-only
        // snapshot BadState, and never Ok) and changes nothing.
        let refusals: Vec<(WorldMutationV1, WorldMutationOperationV1)> = vec![
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetPosition,
                    [9.0f32.to_bits(), 9.0f32.to_bits(), 9.0f32.to_bits(), 0],
                ),
                WorldMutationOperationV1::SetPosition,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetRotation,
                    [0.0f32.to_bits(), 1.0f32.to_bits(), 2.0f32.to_bits(), 0],
                ),
                WorldMutationOperationV1::SetRotation,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetHealth,
                    [50.0f32.to_bits(), 0, 0, 0],
                ),
                WorldMutationOperationV1::SetHealth,
            ),
            (
                mutation(
                    ped_ref,
                    WorldMutationOperationV1::SetModel,
                    [0x1122_3344, 0x5566_7788, 0, 0],
                ),
                WorldMutationOperationV1::SetModel,
            ),
            (
                mutation(
                    vehicle_ref,
                    WorldMutationOperationV1::SetEngineRunning,
                    [1, 0, 0, 0],
                ),
                WorldMutationOperationV1::SetEngineRunning,
            ),
            (
                mutation(
                    vehicle_ref,
                    WorldMutationOperationV1::SetColors,
                    [42, 43, 0, 0],
                ),
                WorldMutationOperationV1::SetColors,
            ),
            (
                mutation(
                    object_ref,
                    WorldMutationOperationV1::SetPhysicsActive,
                    [1, 0, 0, 0],
                ),
                WorldMutationOperationV1::SetPhysicsActive,
            ),
            (
                mutation(object_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]),
                WorldMutationOperationV1::Delete,
            ),
        ];
        for (entry, operation) in &refusals {
            assert_eq!(service.mutate(&owner, entry), WorldStatusV1::Unsupported);
            assert!(
                live_mutation_refusal_reason(*operation).contains(&format!("{operation:?}")),
                "live refusal must name {operation:?}"
            );
        }
        assert_eq!(
            entity_bytes(&service.world_snapshot(&owner, &ped_ref).unwrap()),
            ped_before
        );
        assert_eq!(
            entity_bytes(&service.world_snapshot(&owner, &vehicle_ref).unwrap()),
            vehicle_before
        );
        assert_eq!(stamped(&service, &owner).len(), 3);

        // Entity-stale and bad-version checks still precede the live
        // Unsupported refusal.
        let mut stale_ref = ped_ref;
        stale_ref.issuance += 1;
        assert_eq!(
            service.mutate(
                &owner,
                &mutation(stale_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0])
            ),
            WorldStatusV1::StaleReference
        );
        let mut bad_version = mutation(ped_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0]);
        bad_version.version = 2;
        assert_eq!(
            service.mutate(&owner, &bad_version),
            WorldStatusV1::BadVersion
        );
    }

    #[test]
    fn replace_live_snapshot_rejects_replay_and_stale_without_invalidating_owners() {
        let service = WorldService::live_host();
        assert_eq!(
            service.replace_live_snapshot(0, template()),
            WorldStatusV1::StaleReference
        );
        assert_eq!(
            service.replace_live_snapshot(10, template()),
            WorldStatusV1::Ok
        );
        let owner = service.open_owner().unwrap();
        let entities = stamped(&service, &owner);
        assert_eq!(
            entities.iter().map(|entity| entity.id).collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
        let good_ref = entity_ref(find(&entities, 10));
        assert!(service.world_snapshot(&owner, &good_ref).is_ok());

        // Replayed (10), stale (9), and stale-zero (0) sequences refuse
        // without replacing the source or invalidating the valid owner.
        for sequence in [10, 9, 0] {
            assert_eq!(
                service.replace_live_snapshot(sequence, vec![object(40)]),
                WorldStatusV1::StaleReference
            );
        }
        assert!(service.world_snapshot(&owner, &good_ref).is_ok());
        assert_eq!(
            stamped(&service, &owner)
                .iter()
                .map(|entity| entity.id)
                .collect::<Vec<_>>(),
            vec![10, 20, 30]
        );

        // A malformed template refuses without consuming its sequence,
        // so the same sequence succeeds once the records are valid.
        let mut invalid = template();
        invalid[0].reserved = 1;
        assert_eq!(
            service.replace_live_snapshot(11, invalid),
            WorldStatusV1::InvalidArgument
        );
        assert!(service.world_snapshot(&owner, &good_ref).is_ok());
        assert_eq!(
            service.replace_live_snapshot(11, vec![object(40), vehicle(50)]),
            WorldStatusV1::Ok
        );

        // The accepted replacement advances the source epoch: the old
        // owner is stale for reads and still closes normally.
        assert_eq!(
            service.world_snapshot(&owner, &good_ref).err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(
            service
                .world_entities(&owner, &query(WorldKindV1::All as u32, 0, 1),)
                .err(),
            Some(WorldStatusV1::StaleReference)
        );
        assert_eq!(service.close_owner(&owner), WorldStatusV1::Ok);

        // A new owner is stamped from the replacement source.
        let next_owner = service.open_owner().unwrap();
        let next_entities = stamped(&service, &next_owner);
        assert_eq!(
            next_entities
                .iter()
                .map(|entity| entity.id)
                .collect::<Vec<_>>(),
            vec![40, 50]
        );
        for entity in &next_entities {
            assert_eq!(entity.generation, next_owner.generation);
            assert_ne!(entity.issuance, 0);
        }
        let object_ref = entity_ref(find(&next_entities, 40));

        // Replaying the new accepted sequence, or an older stale one,
        // leaves this owner valid; a live mutation still refuses with
        // Unsupported and leaves the record readable.
        assert_eq!(
            service.replace_live_snapshot(11, template()),
            WorldStatusV1::StaleReference
        );
        assert_eq!(
            service.replace_live_snapshot(1, template()),
            WorldStatusV1::StaleReference
        );
        assert!(service.world_snapshot(&next_owner, &object_ref).is_ok());
        assert_eq!(
            service.mutate(
                &next_owner,
                &mutation(object_ref, WorldMutationOperationV1::Delete, [0, 0, 0, 0])
            ),
            WorldStatusV1::Unsupported
        );
        assert!(service.world_snapshot(&next_owner, &object_ref).is_ok());
    }

    #[test]
    fn replace_live_snapshot_requires_a_live_host_service() {
        assert_eq!(
            WorldService::default().replace_live_snapshot(1, template()),
            WorldStatusV1::Unsupported
        );

        // A plain pending host stays pending (NotReady), untouched.
        let pending = WorldService::pending_host();
        assert_eq!(
            pending.replace_live_snapshot(1, template()),
            WorldStatusV1::Unsupported
        );
        let pending_owner = pending.open_owner().unwrap();
        assert_eq!(
            pending
                .world_entities(&pending_owner, &query(WorldKindV1::All as u32, 0, 1),)
                .err(),
            Some(WorldStatusV1::NotReady)
        );

        // A read-only snapshot is not replaced or disturbed.
        let readonly = WorldService::from_snapshot(template(), false).unwrap();
        assert_eq!(
            readonly.replace_live_snapshot(1, vec![object(40)]),
            WorldStatusV1::Unsupported
        );
        let readonly_owner = readonly.open_owner().unwrap();
        assert_eq!(stamped(&readonly, &readonly_owner).len(), 3);

        // A writable synthetic source stays writable: live ingestion
        // must not silently convert it to a read-only live source.
        let synthetic = WorldService::from_snapshot(template(), true).unwrap();
        assert_eq!(
            synthetic.replace_live_snapshot(1, vec![object(40)]),
            WorldStatusV1::Unsupported
        );
        let synthetic_owner = synthetic.open_owner().unwrap();
        let synthetic_entities = stamped(&synthetic, &synthetic_owner);
        let entry = mutation(
            entity_ref(find(&synthetic_entities, 10)),
            WorldMutationOperationV1::SetPosition,
            [9.0f32.to_bits(), 9.0f32.to_bits(), 9.0f32.to_bits(), 0],
        );
        assert_eq!(
            synthetic.mutate(&synthetic_owner, &entry),
            WorldStatusV1::Ok
        );

        // A sealed live service refuses with BadState, like
        // replace_snapshot on a sealed service.
        let sealed_live = WorldService::live_host();
        sealed_live.close_all();
        assert_eq!(
            sealed_live.replace_live_snapshot(1, template()),
            WorldStatusV1::BadState
        );
        assert_eq!(
            sealed_live.open_owner().err(),
            Some(WorldStatusV1::BadState)
        );
    }

    #[test]
    fn live_pending_callbacks_report_unsupported_without_writes() {
        let service = Arc::new(WorldService::live_host());
        let api = unsafe { service.host_api(minimal_v3()) };
        let ctx = api.world_ctx;

        let mut owner_out = WorldOwnerV1::default();
        assert_eq!(
            unsafe { api.world_open.unwrap()(ctx, &mut owner_out) },
            WorldStatusV1::Ok as i32
        );
        let owner = owner_out;

        let reference = WorldEntityRefV1 {
            id: 1,
            generation: owner.generation,
            issuance: 1,
            ..WorldEntityRefV1::default()
        };
        let mut entity_out = canary_entity();
        let before = entity_bytes(&entity_out);
        assert_eq!(
            unsafe { api.world_snapshot.unwrap()(ctx, &owner, &reference, &mut entity_out) },
            WorldStatusV1::Unsupported as i32
        );
        assert_eq!(entity_bytes(&entity_out), before);

        let page_query = query(WorldKindV1::All as u32, 0, 2);
        let mut page_out = [canary_entity(), canary_entity()];
        let page_before: Vec<Vec<u8>> = page_out.iter().map(entity_bytes).collect();
        let mut total = 999u32;
        let mut written = 999u32;
        assert_eq!(
            unsafe {
                api.world_entities.unwrap()(
                    ctx,
                    &owner,
                    &page_query,
                    page_out.as_mut_ptr(),
                    (2 * WORLD_ENTITY_V1_SIZE) as u32,
                    &mut total,
                    &mut written,
                )
            },
            WorldStatusV1::Unsupported as i32
        );
        assert_eq!((total, written), (999, 999));
        for (entity, before) in page_out.iter().zip(page_before.iter()) {
            assert_eq!(&entity_bytes(entity), before);
        }

        let entry = mutation(
            reference,
            WorldMutationOperationV1::SetPosition,
            [1.0f32.to_bits(), 2.0f32.to_bits(), 3.0f32.to_bits(), 0],
        );
        assert_eq!(
            unsafe { api.world_mutate.unwrap()(ctx, &owner, &entry) },
            WorldStatusV1::Unsupported as i32
        );

        assert_eq!(
            unsafe { api.world_close.unwrap()(ctx, &owner) },
            WorldStatusV1::Ok as i32
        );
        assert_eq!(
            unsafe { api.world_close.unwrap()(ctx, &owner) },
            WorldStatusV1::StaleReference as i32
        );
    }

    fn vise_row(kind: WorldKindV1, speed: f32) -> WorldEntityV1 {
        WorldEntityV1 {
            version: 2,
            id: kind as u64,
            kind: kind as u32,
            model_hash: 0x1234_5678_9abc_def0,
            position: [2.0, 3.0, 4.0],
            rotation: [5.0, 6.0, 7.0],
            heading: 45.0,
            health: 87.0,
            vehicle_speed: speed,
            reserved: 1,
            ..WorldEntityV1::default()
        }
    }

    fn vise_query(kind: WorldKindV1, capacity: u32) -> WorldQueryV1 {
        WorldQueryV1 {
            version: 2,
            ..query(kind as u32, 0, capacity)
        }
    }

    #[test]
    fn vise_publication_stamps_pending_and_later_owners_without_serving_v1_queries() {
        let service = Arc::new(WorldService::live_host());
        let api = unsafe { service.host_api(minimal_v3()) };
        let ctx = api.world_ctx;
        let mut early = WorldOwnerV1::default();
        assert_eq!(unsafe { api.world_open.unwrap()(ctx, &mut early) }, 0);
        assert_eq!(early.version, 1);
        assert_eq!(api.world_version, 1);
        assert_eq!(
            service.enable_vise(|| WorldStatusV1::Fault),
            WorldStatusV1::Ok
        );
        let waiting = service.open_owner().unwrap();
        let request = vise_query(WorldKindV1::All, 3);
        let enumerate = api.world_entities.unwrap();
        let canary = canary_entity();
        let mut out_snapshot = canary;
        assert_eq!(
            unsafe {
                api.world_snapshot.unwrap()(
                    ctx,
                    &early,
                    &WorldEntityRefV1::default(),
                    &mut out_snapshot,
                )
            },
            -18
        );
        assert_eq!(out_snapshot, canary);
        let mut out = [canary; 3];
        let mut total = 999;
        let mut written = 999;
        assert_eq!(
            unsafe {
                enumerate(
                    ctx,
                    &early,
                    &request,
                    out.as_mut_ptr(),
                    552,
                    &mut total,
                    &mut written,
                )
            },
            -18
        );
        assert_eq!((out, total, written), ([canary; 3], 999, 999));

        let ped = vise_row(WorldKindV1::Ped, 3.5);
        let vehicle = vise_row(WorldKindV1::Vehicle, 26.0);
        let object = vise_row(WorldKindV1::Object, 0.25);
        assert_eq!(
            service.publish_vise(vec![object, ped, vehicle], [true; 3]),
            WorldStatusV1::Ok
        );
        assert_eq!(
            service.publish_vise(Vec::new(), [true; 3]),
            WorldStatusV1::BadState
        );
        let later = service.open_owner().unwrap();
        let v1 = query(WorldKindV1::All as u32, 0, 3);
        assert_eq!(
            unsafe {
                enumerate(
                    ctx,
                    &early,
                    &v1,
                    out.as_mut_ptr(),
                    552,
                    &mut total,
                    &mut written,
                )
            },
            -6
        );
        assert_eq!((out, total, written), ([canary; 3], 999, 999));

        let mut issuances = std::collections::BTreeSet::new();
        for owner in [early, waiting, later] {
            assert_eq!(
                unsafe {
                    enumerate(
                        ctx,
                        &owner,
                        &request,
                        out.as_mut_ptr(),
                        552,
                        &mut total,
                        &mut written,
                    )
                },
                0
            );
            assert_eq!((total, written), (3, 3));
            for (entity, template) in out.iter().zip([ped, vehicle, object]) {
                assert_eq!((entity.size, entity.version, entity.reserved), (184, 2, 1));
                assert_eq!(entity.generation, owner.generation);
                assert_ne!(entity.issuance, 0);
                assert!(issuances.insert(entity.issuance));
                assert_eq!(
                    WorldEntityV1 {
                        generation: 0,
                        issuance: 0,
                        ..*entity
                    },
                    template
                );
                let reference = entity_ref(entity);
                assert_eq!(reference.version, 1);
                let mut snapshot = canary;
                assert_eq!(
                    unsafe { api.world_snapshot.unwrap()(ctx, &owner, &reference, &mut snapshot) },
                    0
                );
                assert_eq!(snapshot, *entity);
            }
        }
    }

    #[test]
    fn vise_budget_refusal_ends_pending_queries_without_issuing_rows() {
        let service = WorldService::live_host();
        let owner = service.open_owner().unwrap();
        assert_eq!(service.enable_vise(|| WorldStatusV1::Fault), WorldStatusV1::Ok);
        let query = vise_query(WorldKindV1::Ped, 1);
        assert_eq!(service.world_entities(&owner, &query).err(), Some(WorldStatusV1::NotReady));
        assert_eq!(service.refuse_vise_budget(), WorldStatusV1::Ok);
        assert_eq!(service.world_entities(&owner, &query).err(), Some(WorldStatusV1::LimitExceeded));
    }

    #[test]
    fn vise_query_distinguishes_unavailable_kinds_from_empty_pages() {
        let service = Arc::new(WorldService::live_host());
        let owner = service.open_owner().unwrap();
        assert_eq!(
            service.enable_vise(|| WorldStatusV1::Fault),
            WorldStatusV1::Ok
        );
        assert_eq!(
            service.publish_vise(vec![vise_row(WorldKindV1::Ped, 2.0)], [true, false, true]),
            WorldStatusV1::Ok
        );
        let api = unsafe { service.host_api(minimal_v3()) };
        let enumerate = api.world_entities.unwrap();
        let canary = WorldEntityV1 {
            version: 2,
            ..canary_entity()
        };
        let request = vise_query(WorldKindV1::Ped, 1);
        for (query, bytes, want) in [
            (vise_query(WorldKindV1::Vehicle, 1), 184, -6),
            (vise_query(WorldKindV1::All, 1), 184, -6),
            (
                WorldQueryV1 {
                    size: 23,
                    ..request
                },
                184,
                -15,
            ),
            (
                WorldQueryV1 {
                    version: 3,
                    ..request
                },
                184,
                -15,
            ),
            (
                WorldQueryV1 {
                    reserved: 1,
                    ..request
                },
                184,
                -1,
            ),
            (WorldQueryV1 { kind: 4, ..request }, 184, -1),
            (request, 183, -4),
        ] {
            let mut out = canary;
            let mut total = 99;
            let mut written = 98;
            assert_eq!(
                unsafe {
                    enumerate(
                        api.world_ctx,
                        &owner,
                        &query,
                        &mut out,
                        bytes,
                        &mut total,
                        &mut written,
                    )
                },
                want
            );
            assert_eq!((out, total, written), (canary, 99, 98));
        }

        for (query, expected_total) in [
            (vise_query(WorldKindV1::Object, 1), 0),
            (
                WorldQueryV1 {
                    offset: 1,
                    ..request
                },
                1,
            ),
            (vise_query(WorldKindV1::Ped, 0), 1),
        ] {
            let page = service.world_entities(&owner, &query).unwrap();
            assert_eq!(page.total, expected_total);
            assert!(page.entities.is_empty());
        }
    }

    #[test]
    fn vise_publication_validation_keeps_the_source_pending_until_success() {
        let service = WorldService::live_host();
        let owner = service.open_owner().unwrap();
        let ped = vise_row(WorldKindV1::Ped, 1.0);
        let query = vise_query(WorldKindV1::Ped, 1);
        assert_eq!(
            service.world_entities(&owner, &query),
            Err(WorldStatusV1::BadVersion)
        );
        assert_eq!(
            service.publish_vise(vec![ped], [true; 3]),
            WorldStatusV1::BadState
        );
        for other in [WorldService::pending_host(), WorldService::default()] {
            assert_eq!(
                other.enable_vise(|| WorldStatusV1::Fault),
                WorldStatusV1::Unsupported
            );
            assert_eq!(
                other.publish_vise(vec![ped], [true; 3]),
                WorldStatusV1::Unsupported
            );
        }
        assert_eq!(
            service.enable_vise(|| WorldStatusV1::Fault),
            WorldStatusV1::Ok
        );
        assert_eq!(
            service.enable_vise(|| WorldStatusV1::Ok),
            WorldStatusV1::BadState
        );
        assert_eq!(
            service.replace_live_snapshot(1, template()),
            WorldStatusV1::BadState
        );
        assert_eq!(
            service.replace_snapshot(template()),
            WorldStatusV1::BadState
        );
        for (row, want) in [
            (
                WorldEntityV1 { version: 1, ..ped },
                WorldStatusV1::BadVersion,
            ),
            (
                WorldEntityV1 { size: 183, ..ped },
                WorldStatusV1::BadVersion,
            ),
            (
                WorldEntityV1 { id: 2, ..ped },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 { reserved: 3, ..ped },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 { status: -6, ..ped },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 { kind: 0, ..ped },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 {
                    vehicle_speed: f32::NAN,
                    ..ped
                },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 {
                    vehicle_speed: -1.0,
                    ..ped
                },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 {
                    health: 12.5,
                    ..ped
                },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 {
                    max_health: 100.0,
                    ..ped
                },
                WorldStatusV1::InvalidArgument,
            ),
            (
                WorldEntityV1 {
                    vehicle_id: 2,
                    ..ped
                },
                WorldStatusV1::InvalidArgument,
            ),
        ] {
            assert_eq!(service.publish_vise(vec![row], [true; 3]), want);
            assert_eq!(
                service.world_entities(&owner, &query),
                Err(WorldStatusV1::NotReady)
            );
        }
        assert_eq!(
            service.publish_vise(vec![ped, ped], [true; 3]),
            WorldStatusV1::InvalidArgument
        );
        assert_eq!(
            service.publish_vise(vec![ped], [false; 3]),
            WorldStatusV1::InvalidArgument
        );
        let other = service.open_owner().unwrap();
        service.lock().next_issuance = u64::MAX - 1;
        assert_eq!(
            service.publish_vise(vec![ped], [true; 3]),
            WorldStatusV1::LimitExceeded
        );
        assert_eq!(
            service.world_entities(&owner, &query),
            Err(WorldStatusV1::NotReady)
        );
        assert_eq!(
            service.world_entities(&other, &query),
            Err(WorldStatusV1::NotReady)
        );
        assert_eq!(service.lock().next_issuance, u64::MAX - 1);
        service.lock().next_issuance = 1;
        assert_eq!(
            service.publish_vise(vec![ped], [true; 3]),
            WorldStatusV1::Ok
        );
        assert_eq!(
            service.world_entities(&owner, &query).unwrap().entities[0].id,
            1
        );
    }

    #[test]
    fn vise_probe_callback_requires_an_exact_version_two_request_and_an_issued_ped() {
        static PROBE_CALLS: AtomicU64 = AtomicU64::new(0);
        fn probe() -> WorldStatusV1 {
            match PROBE_CALLS.fetch_add(1, Ordering::Relaxed) {
                0 => WorldStatusV1::NotReady,
                1 => WorldStatusV1::Ok,
                _ => WorldStatusV1::Fault,
            }
        }

        let service = Arc::new(WorldService::live_host());
        let owner = service.open_owner().unwrap();
        let other = service.open_owner().unwrap();
        assert_eq!(service.enable_vise(probe), WorldStatusV1::Ok);
        assert_eq!(
            service.publish_vise(
                vec![
                    vise_row(WorldKindV1::Ped, 1.0),
                    vise_row(WorldKindV1::Vehicle, 8.0)
                ],
                [true, true, false]
            ),
            WorldStatusV1::Ok
        );
        let query = vise_query(WorldKindV1::Ped, 1);
        let ped = service.world_entities(&owner, &query).unwrap().entities[0];
        let foreign_ped = service.world_entities(&other, &query).unwrap().entities[0];
        let vehicle = service
            .world_entities(&owner, &vise_query(WorldKindV1::Vehicle, 1))
            .unwrap()
            .entities[0];
        let entry = WorldMutationV1 {
            version: 2,
            operation: 9,
            entity: entity_ref(&ped),
            ..WorldMutationV1::default()
        };
        let api = unsafe { service.host_api(minimal_v3()) };
        let mutate = api.world_mutate.unwrap();
        let forged = WorldEntityRefV1 {
            issuance: 0,
            ..entry.entity
        };
        let bad_ref = WorldEntityRefV1 {
            version: 2,
            ..entry.entity
        };
        for (request, want) in [
            (
                WorldMutationV1 {
                    entity: forged,
                    ..entry
                },
                -17,
            ),
            (
                WorldMutationV1 {
                    entity: entity_ref(&foreign_ped),
                    ..entry
                },
                -17,
            ),
            (
                WorldMutationV1 {
                    entity: entity_ref(&vehicle),
                    ..entry
                },
                -1,
            ),
            (
                WorldMutationV1 {
                    entity: bad_ref,
                    ..entry
                },
                -15,
            ),
            (WorldMutationV1 { size: 63, ..entry }, -15),
            (
                WorldMutationV1 {
                    values: [0, 0, 0, 1],
                    ..entry
                },
                -1,
            ),
            (
                WorldMutationV1 {
                    reserved: 1,
                    ..entry
                },
                -1,
            ),
            (
                WorldMutationV1 {
                    operation: 8,
                    ..entry
                },
                -1,
            ),
            (
                WorldMutationV1 {
                    version: 1,
                    ..entry
                },
                -1,
            ),
            (
                WorldMutationV1 {
                    version: 1,
                    operation: 8,
                    ..entry
                },
                -6,
            ),
        ] {
            assert_eq!(unsafe { mutate(api.world_ctx, &owner, &request) }, want);
        }
        assert_eq!(unsafe { mutate(api.world_ctx, &other, &entry) }, -17);
        assert_eq!(PROBE_CALLS.load(Ordering::Relaxed), 0);
        assert_eq!(unsafe { mutate(api.world_ctx, &owner, &entry) }, -18);
        assert_eq!(unsafe { mutate(api.world_ctx, &owner, &entry) }, 0);
        assert_eq!(unsafe { mutate(api.world_ctx, &owner, &entry) }, -5);
        assert_eq!(service.world_snapshot(&owner, &entry.entity), Ok(ped));
        assert_eq!(service.close_owner(&owner), WorldStatusV1::Ok);
        assert_eq!(unsafe { mutate(api.world_ctx, &owner, &entry) }, -17);
        assert_eq!(PROBE_CALLS.load(Ordering::Relaxed), 3);
    }
}
