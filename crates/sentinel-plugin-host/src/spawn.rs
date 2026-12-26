//! Generation-owned ticket transport. The observer and owned hits share a
//! serialized mailbox. Only owned hits can execute title work.

use std::num::NonZeroU64;
#[cfg(all(
    feature = "resident-spawn",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sentinel_plugin_abi::managed_native::NativeCallStatus as Status;
use sentinel_plugin_abi::{
    SPAWN_CANCEL_TICKET, SPAWN_DELETE_MAY_HAVE_STARTED, SPAWN_DELETE_REQUESTED,
    SPAWN_DELETE_RETAINED, SPAWN_ENTITY_GONE, SPAWN_MAX_OFFSET_METERS, SPAWN_MAX_TIMEOUT_MS,
    SPAWN_MAY_HAVE_STARTED, SPAWN_PLAYER_ENTITY_ID, SPAWN_POLL_PLAYER, SPAWN_POLL_TICKET,
    SPAWN_REQUEST_V1_SIZE, SPAWN_RETAINED, SPAWN_VALIDATE_PLAYER, SPAWN_VERSION_V1, SpawnRequestV1, SpawnResultV1,
    WorldEntityRefV1, WorldOwnerV1,
};

mod ffi;
mod persistence;
mod native;
#[cfg(test)]
mod tests;
pub(crate) use ffi::extend_host_api;

pub const MAX_SPAWN_OWNERS: usize = 128;
pub const MAX_SPAWN_TICKETS: usize = 128;
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const PLAYER_MAX_AGE: Duration = Duration::from_secs(1);
static NEXT_ID: AtomicU64 = AtomicU64::new(1 << 63);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnReadback {
    pub handle: [u64; 2],
    pub position: [f32; 3],
    pub health: i32,
    pub model: u64,
    pub heading_degrees: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpawnProgress {
    status: Status,
    may_have_started: bool,
    retained: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BackendReceipt {
    kind: u32,
    model: u64,
    spawn: SpawnProgress,
    entity: Option<SpawnReadback>,
    delete: Option<SpawnProgress>,
    pending: bool,
}

/// These nonblocking methods transfer copied requests and receipts only.
/// `Err(NotReady)` means no command was accepted. A delete receipt can report
/// `Ok` after native disappearance or `StaleRequest` after proven pre-entry absence.
trait SpawnBackend: Send + Sync + 'static {
    fn player_lane_available(&self) -> bool { true }
    fn submit(&self, request: SpawnRequestV1) -> Result<NonZeroU64, Status>;
    fn cancel_before_entry(&self, _ticket: NonZeroU64) -> Result<(), Status> { Ok(()) }
    fn poll(&self, ticket: NonZeroU64) -> Result<BackendReceipt, Status>;
    fn request_delete(&self, ticket: NonZeroU64, timeout_ms: u32) -> Result<(), Status>;
}

fn valid_readback(value: SpawnReadback) -> bool {
    value.handle[0] != 0
        && value.model != 0
        && value.health >= 0
        && value.position.into_iter().all(f32::is_finite)
        && value.heading_degrees.is_finite()
}

fn copy_readback(value: SpawnReadback, result: &mut SpawnResultV1) {
    result.handle = value.handle;
    result.position = value.position;
    result.health = value.health;
    result.heading_degrees = value.heading_degrees;
}

/// A failed relative spawn can carry an internal cleanup receipt without
/// publishing an entity. Require the native spawn to clear retention before
/// accepting proof of disappearance.
fn valid_internal_delete(
    spawn: SpawnProgress,
    delete: SpawnProgress,
    previous: Option<SpawnProgress>,
) -> bool {
    if matches!(spawn.status, Status::Ok | Status::NotReady) || !spawn.may_have_started {
        return false;
    }
    if let Some(previous) = previous
        && (previous.status != Status::NotReady
            || (previous.may_have_started && !delete.may_have_started))
    {
        return false;
    }
    match delete.status {
        Status::NotReady => !delete.retained && spawn.retained,
        Status::Ok => delete.may_have_started && !delete.retained && !spawn.retained,
        Status::StaleRequest => {
            !delete.may_have_started && !delete.retained && !spawn.retained
        }
        _ => delete.retained == delete.may_have_started && spawn.retained,
    }
}

fn valid_backend_pending(result: BackendReceipt) -> bool {
    match (result.spawn.status, result.delete) {
        (Status::NotReady, None) => result.pending,
        (Status::NotReady, Some(_)) => false,
        // A ready spawn can still have an independent refresh in flight.
        (Status::Ok, None) => true,
        (_, Some(delete)) => (delete.status == Status::NotReady) == result.pending,
        (_, None) => !result.pending || result.spawn.retained,
    }
}

struct Ticket {
    owner: WorldOwnerV1,
    request: SpawnRequestV1,
    receipt: SpawnResultV1,
    deadline: Instant,
    native: Option<NonZeroU64>,
    public_spawn_stop: Option<(Status, u32)>,
    delete_deadline: Option<Instant>,
    delete_status: Option<Status>,
    delete_sent: bool,
    delete_timed_out: bool,
    detached: bool,
    setup_counts: Option<(usize, usize)>,
    close_reason: Option<&'static str>,
    internal_delete: Option<SpawnProgress>,
    internal_drain: bool,
}

impl Ticket {
    fn new(owner: WorldOwnerV1, id: u64, request: SpawnRequestV1, now: Instant) -> Self {
        Self {
            owner,
            request,
            receipt: SpawnResultV1 {
                ticket: id,
                kind: request.kind,
                model: request.model,
                ..SpawnResultV1::default()
            },
            deadline: now + Duration::from_millis(request.timeout_ms.into()),
            native: None,
            public_spawn_stop: None,
            delete_deadline: None,
            delete_status: None,
            delete_sent: false,
            delete_timed_out: false,
            detached: false,
            setup_counts: None,
            close_reason: None,
            internal_delete: None,
            internal_drain: false,
        }
    }

    fn spawn_pending(&self) -> bool {
        self.receipt.status == Status::NotReady as i32
    }

    fn delete_pending(&self) -> bool {
        self.delete_status == Some(Status::NotReady)
    }

    fn native_work_pending(&self) -> bool {
        (self.spawn_pending() && self.native.is_some())
            || (self.delete_pending() && self.delete_sent)
            || self.internal_drain
    }

    fn set_delete_status(&mut self, status: Status) {
        self.delete_status = Some(status);
        self.receipt.delete_status = status as i32;
    }

    fn queue_delete(&mut self, deadline: Option<Instant>) {
        self.delete_deadline = deadline;
        self.receipt.flags |= SPAWN_DELETE_REQUESTED;
        self.set_delete_status(Status::NotReady);
    }

    fn stop_spawn(&mut self, status: Status) {
        if self.native.is_none() {
            self.receipt.status = status as i32;
        } else {
            let observed_start = self.receipt.flags & SPAWN_MAY_HAVE_STARTED;
            self.public_spawn_stop
                .get_or_insert((status, observed_start));
        }
    }

    fn cancel_before_entry(&self, backend: &dyn SpawnBackend) -> Result<(), Status> {
        if self.request.kind == 1 && self.spawn_pending()
            && (self.detached || self.public_spawn_stop.is_some())
            && let Some(native) = self.native
        {
            return backend.cancel_before_entry(native);
        }
        Ok(())
    }

    fn expire(&mut self, now: Instant) {
        if self.spawn_pending() && now >= self.deadline {
            self.stop_spawn(Status::TimedOut);
        }
        if self.delete_pending() && self.delete_deadline.is_some_and(|deadline| now >= deadline) {
            if self.delete_sent {
                self.delete_timed_out = true;
            } else {
                self.set_delete_status(Status::TimedOut);
            }
        }
    }

    fn observation(&self) -> SpawnResultV1 {
        if let Some((status, observed_start)) = self.public_spawn_stop {
            return SpawnResultV1 {
                ticket: self.receipt.ticket,
                kind: self.request.kind,
                model: self.request.model,
                status: status as i32,
                flags: observed_start | SPAWN_RETAINED,
                ..SpawnResultV1::default()
            };
        }
        let mut receipt = self.receipt;
        if self.delete_timed_out {
            receipt.delete_status = Status::TimedOut as i32;
            receipt.flags |= SPAWN_DELETE_MAY_HAVE_STARTED | SPAWN_DELETE_RETAINED;
        }
        receipt
    }

    fn detach(&mut self) {
        self.detached = true;
        if self.spawn_pending() && self.native.is_none() {
            self.receipt.status = Status::Cancelled as i32;
        }
        self.queue_cleanup();
    }

    fn queue_cleanup(&mut self) {
        if (self.detached || self.public_spawn_stop.is_some())
            && self.receipt.status == Status::Ok as i32
            && self.receipt.flags & SPAWN_DELETE_REQUESTED == 0
        {
            self.queue_delete(None);
        }
    }

    fn releasable(&self) -> bool {
        self.detached
            && !self.spawn_pending()
            && self.receipt.flags & SPAWN_RETAINED == 0
            && (self.receipt.status != Status::Ok as i32
                || self.receipt.flags & SPAWN_ENTITY_GONE != 0)
    }

    fn apply_spawn(&mut self, result: BackendReceipt) {
        if !self.spawn_pending() {
            return;
        }
        let progress = result.spawn;
        let entity = result
            .entity
            .filter(|e| valid_readback(*e) && e.model == self.request.model);
        if result.kind != self.request.kind
            || result.model != self.request.model
            || !valid_backend_pending(result)
            || result.delete.is_some_and(|delete| {
                !valid_internal_delete(progress, delete, self.internal_delete)
            })
            || (self.receipt.flags & SPAWN_MAY_HAVE_STARTED != 0 && !progress.may_have_started)
            || (progress.status == Status::NotReady && progress.retained)
            || (progress.status == Status::Ok
                && (!progress.may_have_started || progress.retained || entity.is_none()))
            || (progress.status != Status::Ok && result.entity.is_some())
        {
            self.fail_uncertain(false);
            return;
        }
        if progress.may_have_started {
            self.receipt.flags |= SPAWN_MAY_HAVE_STARTED;
            if let Some((_, observed_flags)) = &mut self.public_spawn_stop {
                *observed_flags |= SPAWN_MAY_HAVE_STARTED;
            }
        }
        self.receipt.status = progress.status as i32;
        self.update_spawn_retention(result);
        if let Some(entity) = entity {
            self.receipt.entity = entity_ref(self.owner, self.receipt.ticket);
            copy_readback(entity, &mut self.receipt);
        }
    }

    fn apply_internal_cleanup(&mut self, result: BackendReceipt) {
        let progress = result.spawn;
        let previous = self.internal_delete;
        let cleanup_valid = self.receipt.status == progress.status as i32
            && result.kind == self.request.kind
            && result.model == self.request.model
            && result.entity.is_none()
            && valid_backend_pending(result)
            && !(self.receipt.flags & SPAWN_MAY_HAVE_STARTED != 0
                && !progress.may_have_started)
            && match result.delete {
                Some(delete) => valid_internal_delete(progress, delete, previous),
                None => previous.is_none(),
            };
        if !cleanup_valid {
            self.fail_uncertain(false);
            return;
        }
        if progress.may_have_started {
            self.receipt.flags |= SPAWN_MAY_HAVE_STARTED;
            if let Some((_, observed_flags)) = &mut self.public_spawn_stop {
                *observed_flags |= SPAWN_MAY_HAVE_STARTED;
            }
        }
        self.update_spawn_retention(result);
    }

    fn update_spawn_retention(&mut self, result: BackendReceipt) {
        if result.spawn.retained {
            self.receipt.flags |= SPAWN_RETAINED;
        } else if result.delete.is_none()
            || result.delete.is_some_and(|delete| {
                matches!(delete.status, Status::Ok | Status::StaleRequest)
            })
        {
            self.receipt.flags &= !SPAWN_RETAINED;
        }
        self.internal_delete = result.delete;
        self.internal_drain = result.pending
            && !matches!(result.spawn.status, Status::NotReady | Status::Ok);
    }

    fn apply_delete(&mut self, result: BackendReceipt) {
        let Some(progress) = result.delete else {
            self.fail_uncertain(true);
            return;
        };
        let expected = SpawnReadback {
            handle: self.receipt.handle,
            model: self.receipt.model,
            position: self.receipt.position,
            health: self.receipt.health,
            heading_degrees: self.receipt.heading_degrees,
        };
        // Retirement can retain the entity even when deletion already failed.
        // The delete receipt retains storage only after possible native entry.
        let retained_delete_terminal_failure = matches!(
            progress.status,
            Status::Fault | Status::LimitExceeded | Status::SpawnBudgetExceeded | Status::StalledHit
        ) && progress.retained == progress.may_have_started;
        if result.kind != self.request.kind
            || result.model != self.request.model
            || !valid_backend_pending(result)
            || result.spawn.status != Status::Ok
            || !result.spawn.may_have_started
            || (result.spawn.retained && !retained_delete_terminal_failure)
            || result.entity != Some(expected)
            || (self.receipt.flags & SPAWN_DELETE_MAY_HAVE_STARTED != 0
                && !progress.may_have_started)
            || (progress.status == Status::NotReady && progress.retained)
            || (progress.status == Status::Ok && (!progress.may_have_started || progress.retained))
            || (matches!(progress.status, Status::StaleRequest | Status::StalledHit)
                && (progress.may_have_started || progress.retained))
        {
            self.fail_uncertain(true);
            return;
        }
        if progress.may_have_started {
            self.receipt.flags |= SPAWN_DELETE_MAY_HAVE_STARTED;
        }
        if progress.retained {
            self.receipt.flags |= SPAWN_DELETE_RETAINED;
        }
        if matches!(progress.status, Status::Ok | Status::StaleRequest) {
            self.receipt.flags |= SPAWN_ENTITY_GONE;
        }
        self.set_delete_status(progress.status);
    }

    fn fail_uncertain(&mut self, deleting: bool) {
        self.internal_drain = false;
        if deleting {
            self.set_delete_status(Status::BadState);
            self.receipt.flags |= SPAWN_DELETE_MAY_HAVE_STARTED | SPAWN_DELETE_RETAINED;
        } else {
            self.receipt.status = Status::BadState as i32;
            self.receipt.flags |= SPAWN_RETAINED;
        }
    }
}

struct State {
    sealed: bool,
    closes: Vec<persistence::Closed>,
    owners: [OwnerSlot; MAX_SPAWN_OWNERS],
    tickets: [Option<Ticket>; MAX_SPAWN_TICKETS],
    player: Option<PlayerSample>,
    // A failed or expired read must not make the last player eligible for NPC cleanup.
    protected_player: Option<[u64; 2]>,
}

#[derive(Clone, Copy, Default)]
struct OwnerSlot {
    owner: Option<WorldOwnerV1>,
    lookup: Option<PlayerLookup>,
}

#[derive(Clone, Copy)]
struct PlayerLookup {
    issuance: u64,
    sampled_at: Instant,
}

fn player_age(now: Instant, sampled_at: Instant) -> Result<Duration, Status> {
    let age = now.checked_duration_since(sampled_at).ok_or(Status::BadState)?;
    if age > PLAYER_MAX_AGE { return Err(Status::NotReady); }
    Ok(age)
}

#[derive(Clone, Copy)]
struct PlayerSample {
    sequence: u64,
    frame: u64,
    sampled_at: Instant,
    result: Result<PlayerObservation, Status>,
}

impl PlayerSample {
    fn current(self, now: Instant) -> Result<(PlayerObservation, Duration), Status> {
        let age = player_age(now, self.sampled_at)?;
        Ok((self.result?, age))
    }
}

#[derive(Clone, Copy)]
struct PlayerObservation {
    readback: SpawnReadback,
    issuance: u64,
}

pub struct SpawnService {
    state: Mutex<State>,
    backend: Box<dyn SpawnBackend>,
}

impl SpawnService {
    fn new(backend: impl SpawnBackend) -> Self {
        Self {
            state: Mutex::new(State {
                sealed: false,
                closes: Vec::with_capacity(MAX_SPAWN_TICKETS),
                owners: [OwnerSlot::default(); MAX_SPAWN_OWNERS],
                tickets: std::array::from_fn(|_| None),
                player: None,
                protected_player: None,
            }),
            backend: Box::new(backend),
        }
    }

    pub fn from_native_source() -> Option<Self> {
        native::available().then(|| Self::new(native::NativeSpawnBackend))
    }

    #[cfg(all(
        feature = "resident-spawn",
        windows,
        target_arch = "x86_64",
        target_env = "msvc"
    ))]
    pub fn register_owned_hits(
        self: &Arc<Self>,
    ) -> Result<(), sentinel_title_tick::world_source::InstallError> {
        let service = Arc::clone(self);
        sentinel_title_tick::world_source::register_spawn_transport(move || {
            service.advance(Instant::now())
        })
    }

    /// Publish the same attempt to the player facade and the V6 spawn callbacks.
    pub fn publish_player_observation(&self, sequence: u64, frame: u64,
        sampled_at: Instant, result: Result<SpawnReadback, Status>) {
        let Ok(mut state) = self.state.lock() else { return };
        let previous = state.player;
        if state.sealed || sequence == 0 || previous.is_some_and(|old| sequence <= old.sequence) {
            return;
        }
        let now = Instant::now();
        let invalid_clock = sampled_at > now || previous.is_some_and(|old| sampled_at < old.sampled_at);
        let result = match result {
            _ if invalid_clock || frame == 0 => Err(Status::BadState),
            Ok(readback) if valid_readback(readback) => {
                state.protected_player = Some(readback.handle);
                let continuing = previous
                    .filter(|old| old.sequence.checked_add(1) == Some(sequence))
                    .and_then(|old| old.current(sampled_at).ok())
                    .map(|(player, _)| player)
                    .filter(|player| player.readback.handle == readback.handle
                        && player.readback.model == readback.model);
                let issuance = continuing.map_or_else(next_id, |player| Ok(player.issuance));
                issuance.map(|issuance| PlayerObservation { readback, issuance })
            }
            Ok(_) | Err(Status::Ok) => Err(Status::BadState),
            Err(status) => Err(status),
        };
        // Never let a future timestamp prevent recovery on the next real observation.
        let sampled_at = if invalid_clock { previous.map_or(now, |old| old.sampled_at) } else { sampled_at };
        state.player = Some(PlayerSample { sequence, frame, sampled_at, result });
    }

    pub(crate) fn player_observation(&self, now: Instant) -> Result<[u64; 15], Status> {
        let state = self.state.lock().map_err(|_| Status::Fault)?;
        if state.sealed { return Err(Status::StaleRequest); }
        if !self.backend.player_lane_available() { return Err(Status::StaleRequest); }
        let sample = state.player.ok_or(Status::NotReady)?;
        let (player, age) = sample.current(now)?;
        let player = player.readback;
        Ok([1, sample.sequence, sample.frame, age.as_millis() as u64,
            player.model, u64::from(player.position[0].to_bits()),
            u64::from(player.position[1].to_bits()), u64::from(player.position[2].to_bits()),
            u64::from(player.heading_degrees.to_bits()), player.health as u64, 0, 0, 0, 0, 0])
    }

    fn open(&self) -> Result<WorldOwnerV1, Status> {
        let mut state = self.state.lock().map_err(|_| Status::Fault)?;
        if state.sealed {
            return Err(Status::BadState);
        }
        let slot = state
            .owners
            .iter_mut()
            .find(|slot| slot.owner.is_none())
            .ok_or(Status::LimitExceeded)?;
        let id = next_id()?;
        let owner = WorldOwnerV1 {
            id,
            generation: id,
            ..WorldOwnerV1::default()
        };
        *slot = OwnerSlot { owner: Some(owner), lookup: None };
        Ok(owner)
    }

    fn submit(
        &self,
        owner: WorldOwnerV1,
        request: SpawnRequestV1,
    ) -> Result<SpawnResultV1, Status> {
        self.submit_with_clock(owner, request, Instant::now)
    }

    fn submit_with_clock(
        &self,
        owner: WorldOwnerV1,
        request: SpawnRequestV1,
        clock: impl FnOnce() -> Instant,
    ) -> Result<SpawnResultV1, Status> {
        validate_request(request)?;
        let mut state = self.state.lock().map_err(|_| Status::Fault)?;
        let index = state.owner_index(owner)?;
        if !self.backend.player_lane_available() { return Err(Status::Fault); }
        let now = clock();
        state.validate_lookup(index, now)?;
        let slot = state
            .tickets
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(Status::LimitExceeded)?;
        let ticket = Ticket::new(owner, next_id()?, request, now);
        let receipt = ticket.receipt;
        *slot = Some(ticket);
        Ok(receipt)
    }

    fn poll(&self, owner: WorldOwnerV1, operation: u32, id: u64) -> Result<SpawnResultV1, Status> {
        self.poll_with_clock(owner, operation, id, Instant::now)
    }

    fn poll_with_clock(
        &self,
        owner: WorldOwnerV1,
        operation: u32,
        id: u64,
        clock: impl FnOnce() -> Instant,
    ) -> Result<SpawnResultV1, Status> {
        let mut state = self.state.lock().map_err(|_| Status::Fault)?;
        let index = state.owner_index(owner)?;
        match operation {
            SPAWN_POLL_PLAYER | SPAWN_VALIDATE_PLAYER => {
                let refresh = operation == SPAWN_POLL_PLAYER;
                if refresh != (id == 0) {
                    return Err(Status::InvalidArgument);
                }
                if refresh {
                    state.owners[index].lookup = None;
                }
                if !self.backend.player_lane_available() {
                    return Err(Status::Fault);
                }
                let now = clock();
                let player = if refresh {
                    let sample = state.player.ok_or(Status::NotReady)?;
                    let (player, _) = sample.current(now)?;
                    state.owners[index].lookup = Some(PlayerLookup {
                        issuance: player.issuance,
                        sampled_at: sample.sampled_at,
                    });
                    player
                } else {
                    let player = state.validate_lookup(index, now)?;
                    if player.issuance != id { return Err(Status::StaleRequest); }
                    player
                };
                let mut result = SpawnResultV1 {
                    status: Status::Ok as i32,
                    kind: 1,
                    model: player.readback.model,
                    entity: player.reference(owner),
                    ..SpawnResultV1::default()
                };
                copy_readback(player.readback, &mut result);
                Ok(result)
            }
            SPAWN_POLL_TICKET | SPAWN_CANCEL_TICKET if id != 0 => {
                let ticket = state.ticket_mut(owner, id)?;
                ticket.expire(clock());
                if operation == SPAWN_CANCEL_TICKET && ticket.spawn_pending() {
                    ticket.stop_spawn(Status::Cancelled);
                    let _ = ticket.cancel_before_entry(self.backend.as_ref());
                }
                Ok(ticket.observation())
            }
            _ => Err(Status::InvalidArgument),
        }
    }

    fn request_delete(
        &self,
        owner: WorldOwnerV1,
        entity: WorldEntityRefV1,
        timeout_ms: u32,
    ) -> Result<(), Status> {
        if entity.id == 0
            || entity.issuance == 0
            || entity.generation == 0
            || !valid_timeout(timeout_ms)
        {
            return Err(Status::InvalidArgument);
        }
        let mut state = self.state.lock().map_err(|_| Status::Fault)?;
        state.owner_index(owner)?;
        if entity.id == SPAWN_PLAYER_ENTITY_ID {
            return Err(if self.backend.player_lane_available()
                && state.player.is_some_and(|sample| sample.current(Instant::now())
                    .is_ok_and(|(player, _)| entity == player.reference(owner)))
            {
                Status::Unsupported
            } else {
                Status::StaleRequest
            });
        }
        let ticket = state.ticket_mut(owner, entity.id)?;
        if ticket.public_spawn_stop.is_some()
            || ticket.receipt.status != Status::Ok as i32
            || ticket.receipt.entity != entity
        {
            return Err(Status::StaleRequest);
        }
        let now = Instant::now();
        ticket.expire(now);
        if ticket.delete_timed_out {
            return Err(Status::TimedOut);
        }
        if ticket.receipt.flags & SPAWN_ENTITY_GONE != 0 {
            return Err(Status::StaleRequest);
        }
        if let Some(status) = ticket.delete_status {
            return Err(status);
        }
        ticket.close_reason = Some("delete");
        ticket.queue_delete(Some(now + Duration::from_millis(timeout_ms.into())));
        Err(Status::NotReady)
    }

    fn close(&self, owner: WorldOwnerV1) -> Result<(), Status> {
        let mut state = self.state.lock().map_err(|_| Status::Fault)?;
        let index = state.owner_index(owner)?;
        state.owners[index] = OwnerSlot::default();
        state.detach(Some(owner), self.backend.as_ref());
        Ok(())
    }

    pub(crate) fn close_all(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.sealed = true;
            state.owners.fill(OwnerSlot::default());
            state.detach(None, self.backend.as_ref());
        }
    }

    /// Keep admission and receipt delivery running between sparse title hits.
    pub fn pump_mailbox(&self) {
        self.advance(Instant::now());
    }

    pub fn mailbox_snapshot(&self) -> Option<Vec<(SpawnResultV1, Option<NonZeroU64>)>> {
        let state = self.state.try_lock().ok()?;
        Some(state.tickets.iter().flatten().map(|t| (t.observation(), t.native)).collect())
    }

    /// Receipt, title ticket and owner identity of every entry, copied under
    /// one claim so a row and its owner share the same epoch. A busy mailbox
    /// answers `None`, which is never evidence that a ticket was reaped.
    pub fn mailbox_snapshot_with_owners(
        &self,
    ) -> Option<Vec<(SpawnResultV1, Option<NonZeroU64>, (u64, u64))>> {
        let state = self.state.try_lock().ok()?;
        Some(
            state
                .tickets
                .iter()
                .flatten()
                .map(|t| (t.observation(), t.native, (t.owner.id, t.owner.generation)))
                .collect(),
        )
    }

    fn advance(&self, now: Instant) {
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        for ticket in state.tickets.iter_mut().flatten() {
            ticket.expire(now);
        }
        // Keep one native transaction in flight. A deletion already
        // admitted to the host takes precedence over new spawns.
        let selected = state.tickets.iter().position(|t| t.as_ref().is_some_and(Ticket::native_work_pending))
            .or_else(|| state.tickets.iter().position(|t| t.as_ref().is_some_and(Ticket::delete_pending)))
            .or_else(|| state.tickets.iter().position(|t| t.as_ref().is_some_and(Ticket::spawn_pending)));
        let player = state.protected_player;
        if let Some(ticket) = selected.and_then(|index| state.tickets[index].as_mut()) {
            let was_gone = ticket.receipt.flags & SPAWN_ENTITY_GONE != 0;
            self.advance_ticket(ticket, now, player);
            ticket.queue_cleanup();
            if !was_gone && let Some(closed) = persistence::Closed::confirmed(ticket)
                && state.closes.len() < MAX_SPAWN_TICKETS {
                state.closes.push(closed);
            }
        }
        state.reap();
    }

    fn advance_ticket(&self, ticket: &mut Ticket, now: Instant, player: Option<[u64; 2]>) {
        let Some(native) = ticket.native else {
            let mut request = ticket.request;
            request.timeout_ms = remaining_ms(ticket.deadline, now);
            match self.backend.submit(request) {
                Ok(native) => ticket.native = Some(native),
                Err(Status::NotReady) => {}
                Err(Status::Ok) => ticket.fail_uncertain(false),
                Err(status) => ticket.receipt.status = status as i32,
            }
            return;
        };
        if ticket.cancel_before_entry(self.backend.as_ref()) == Err(Status::NotReady) {
            return;
        }
        if ticket.delete_pending() && !ticket.delete_sent {
            if player == Some(ticket.receipt.handle) {
                ticket.set_delete_status(Status::Unsupported);
                return;
            }
            // Automatic cleanup is serialized. Charge only this ticket's turn.
            let deadline = *ticket.delete_deadline.get_or_insert(now + CLEANUP_TIMEOUT);
            match self
                .backend
                .request_delete(native, remaining_ms(deadline, now))
            {
                Ok(()) => ticket.delete_sent = true,
                Err(Status::NotReady) => {}
                Err(Status::Ok | Status::StaleRequest | Status::NotFound) => {
                    ticket.fail_uncertain(true)
                }
                Err(status) => ticket.set_delete_status(status),
            }
            return;
        }
        match self.backend.poll(native) {
            Ok(receipt) if ticket.delete_pending() => ticket.apply_delete(receipt),
            Ok(receipt) if ticket.internal_drain => ticket.apply_internal_cleanup(receipt),
            Ok(receipt) if receipt.entity.is_some_and(|entity| Some(entity.handle) == player) => {
                ticket.fail_uncertain(false);
            }
            Ok(receipt) => ticket.apply_spawn(receipt),
            Err(Status::NotReady) => {}
            Err(_) => ticket.fail_uncertain(ticket.delete_pending()),
        }
    }
}

impl State {
    // Check both ages: newer samples can move the same player without refreshing
    // the position this owner used to calculate its displacement.
    fn validate_lookup(&self, index: usize, now: Instant) -> Result<PlayerObservation, Status> {
        let (player, _) = self.player.ok_or(Status::NotReady)?.current(now)?;
        let lookup = self.owners[index].lookup.ok_or(Status::NotReady)?;
        if lookup.issuance != player.issuance { return Err(Status::StaleRequest); }
        player_age(now, lookup.sampled_at)?;
        Ok(player)
    }

    fn owner_index(&self, owner: WorldOwnerV1) -> Result<usize, Status> {
        if owner.id == 0 || owner.generation == 0 {
            return Err(Status::InvalidArgument);
        }
        self.owners.iter().position(|slot| slot.owner == Some(owner)).ok_or(Status::StaleRequest)
    }

    fn ticket_mut(&mut self, owner: WorldOwnerV1, id: u64) -> Result<&mut Ticket, Status> {
        self.tickets
            .iter_mut()
            .flatten()
            .find(|ticket| ticket.owner == owner && ticket.receipt.ticket == id)
            .ok_or(Status::StaleRequest)
    }

    fn detach(&mut self, owner: Option<WorldOwnerV1>, backend: &dyn SpawnBackend) {
        let setup = self.tickets.each_ref().map(|slot| {
            let t = slot.as_ref()?;
            (t.request.kind == 1 && !t.detached && t.public_spawn_stop.is_none()
                && t.delete_status.is_none()).then_some((t.owner, t.spawn_pending(), t.receipt.status))
        });
        for ticket in self.tickets.iter_mut().flatten() {
            if owner.is_none_or(|owner| ticket.owner == owner) {
                if !ticket.detached && ticket.receipt.flags & SPAWN_DELETE_REQUESTED == 0
                    && ticket.public_spawn_stop.is_none() {
                    let mut completed = 0;
                    let mut pending = 0;
                    for &(scope, waiting, status) in setup.iter().flatten() {
                        if scope == ticket.owner {
                            completed += usize::from(status == Status::Ok as i32);
                            pending += usize::from(waiting);
                        }
                    }
                    ticket.setup_counts = Some((completed, pending));
                    ticket.close_reason = Some(if pending > 0 {
                        "interrupted_setup"
                    } else { "unload" });
                }
                ticket.detach();
                let _ = ticket.cancel_before_entry(backend);
            }
        }
        self.reap();
    }

    fn reap(&mut self) {
        for slot in &mut self.tickets {
            if slot.as_ref().is_some_and(Ticket::releasable) {
                *slot = None;
            }
        }
    }
}

impl PlayerObservation {
    fn reference(self, owner: WorldOwnerV1) -> WorldEntityRefV1 {
        WorldEntityRefV1 { issuance: self.issuance, ..entity_ref(owner, SPAWN_PLAYER_ENTITY_ID) }
    }
}

fn entity_ref(owner: WorldOwnerV1, id: u64) -> WorldEntityRefV1 {
    WorldEntityRefV1 {
        id,
        generation: owner.generation,
        issuance: id,
        ..WorldEntityRefV1::default()
    }
}

fn next_id() -> Result<u64, Status> {
    NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| Status::LimitExceeded)
}

fn valid_timeout(timeout_ms: u32) -> bool {
    (1..=SPAWN_MAX_TIMEOUT_MS).contains(&timeout_ms)
}

fn remaining_ms(deadline: Instant, now: Instant) -> u32 {
    (deadline.saturating_duration_since(now).as_millis() as u32).max(1)
}

fn validate_request(request: SpawnRequestV1) -> Result<(), Status> {
    if request.version != SPAWN_VERSION_V1 || request.size != SPAWN_REQUEST_V1_SIZE {
        return Err(Status::BadVersion);
    }
    if !matches!(request.kind, 1 | 2)
        || request.model == 0
        || !valid_timeout(request.timeout_ms)
        || request.reserved != 0
        || request.offset.iter().any(|value| !value.is_finite())
    {
        return Err(Status::InvalidArgument);
    }
    let squared_distance: f32 = request.offset.into_iter().map(|x| x * x).sum();
    if squared_distance > SPAWN_MAX_OFFSET_METERS.powi(2) {
        return Err(Status::Bounds);
    }
    Ok(())
}
