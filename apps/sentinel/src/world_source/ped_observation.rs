//! One later-frame, read-only observation of a pedestrian this run created.
//!
//! The player-only snapshot proves the player, never a created ped, and an
//! empty nearby page proves nothing at all. After the host mailbox reports a
//! successful creation, this module asks the title transport for one
//! independent readback on a strictly later owned hit and records it.
//!
//! Requests and polls are nonblocking copies: the title side owns the clock,
//! rechecks existence, kind, model and script ownership on that hit, and
//! expires an unanswered request after two seconds. Nothing here calls a
//! native directly, writes title state, or schedules deletion.
//!
//! `request_spawn_refresh` answers `NotReady` both for "armed and pending" and
//! for "the claim was busy and nothing was armed", so it is re-issued on every
//! eligible pass. An `Ok` answer means a completed refresh is waiting
//! (`vise_spawn/transaction.rs`), and it is consumed on that same pass; a
//! `Pending` poll means another consumer took the copy, so the next pass
//! re-issues. Deadlines are absolute from the sighting, so repeated `NotReady`
//! never extends them and a frame counter that stops advancing still ends the
//! attempt.

use sentinel_plugin_abi::managed_native::NativeCallStatus;
use sentinel_plugin_abi::{
    SPAWN_DELETE_MAY_HAVE_STARTED, SPAWN_DELETE_REQUESTED, SPAWN_DELETE_RETAINED,
    SPAWN_ENTITY_GONE, SPAWN_MAY_HAVE_STARTED, SPAWN_PLAYER_ENTITY_ID, SPAWN_RETAINED,
    SpawnResultV1, WorldKindV1, WorldStatusV1,
};
use std::io::Write;
use std::time::{Duration, Instant};

/// Time allowed between seeing a creation and arming the request.
const REQUEST_WINDOW: Duration = Duration::from_secs(2);
/// Time allowed from the sighting to the accepted sample.
const OBSERVATION_WINDOW: Duration = Duration::from_secs(3);
/// Poll cap so a stalled observer loop cannot keep the state machine alive.
const MAX_POLLS: u32 = 400;
/// Retention or retirement bits that end a tracked sighting.
const INVALIDATED_FLAGS: u32 =
    SPAWN_RETAINED | SPAWN_DELETE_MAY_HAVE_STARTED | SPAWN_DELETE_RETAINED | SPAWN_ENTITY_GONE;

/// One copied readback of the still-owned entity, from a later owned hit.
pub(crate) struct Sample {
    pub(crate) epoch: u64,
    pub(crate) handle: [u64; 2],
    pub(crate) model: u64,
    pub(crate) position: [f32; 3],
    pub(crate) health: i32,
    pub(crate) heading_radians: f32,
}

impl Sample {
    /// The same fields a host readback must carry, on a later pass.
    fn valid(&self, frame: u64, created_frame: u64) -> bool {
        self.epoch != 0
            && frame > created_frame
            && self.health >= 0
            && self.position.iter().all(|value| value.is_finite())
            && self.heading_radians.is_finite()
    }
}

/// Answer to one nonblocking poll of the title transport.
pub(crate) enum Poll {
    Pending,
    Observed(Sample),
    Failed(i32),
}

/// The two title-transport copies this state machine needs. Tests replace it.
pub(crate) trait Refresh {
    /// Queue one readback; returns a `WorldStatusV1` value as an integer.
    fn request(&mut self, ticket: u64) -> i32;
    /// Copy a queued readback without blocking.
    fn poll(&mut self, ticket: u64) -> Poll;
}

/// Why a sighting ended without a sample. None of these is an observation.
#[derive(Clone, Copy)]
enum Cancel {
    Deleted,
    Invalidated,
    Reaped,
    IdentityMismatch,
}

impl Cancel {
    fn status(self) -> i32 {
        WorldStatusV1::StaleReference as i32
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Deleted => "ticket_deleted",
            Self::Invalidated => "ticket_invalidated",
            Self::Reaped => "ticket_reaped",
            Self::IdentityMismatch => "identity_mismatch",
        }
    }
}

/// Identities copied from the creation receipt, before any later read.
struct Target {
    host_ticket: u64,
    ticket: u64,
    owner: u64,
    owner_generation: u64,
    handle: [u64; 2],
    model: u64,
}

enum Outcome {
    Wait,
    Sample(Sample),
    Fail(i32, &'static str),
}

/// At most one independent later-frame readback for the first creation seen.
pub(crate) struct PedObservation {
    enabled: bool,
    request_window: Duration,
    observation_window: Duration,
    target: Option<Target>,
    created_frame: u64,
    seen_at: Option<Instant>,
    polls: u32,
    cancelled: Option<Cancel>,
    done: bool,
}

impl Default for PedObservation {
    fn default() -> Self {
        Self::new(
            std::env::var("SENTINEL_TRAINER_CONSOLE").as_deref() == Ok("1")
                && std::env::var("SENTINEL_TRAINER_PED_ONLY").as_deref() == Ok("1"),
        )
    }
}

impl PedObservation {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            request_window: REQUEST_WINDOW,
            observation_window: OBSERVATION_WINDOW,
            target: None,
            created_frame: 0,
            seen_at: None,
            polls: 0,
            cancelled: None,
            done: false,
        }
    }

    #[cfg(test)]
    fn with_windows(mut self, request: Duration, observation: Duration) -> Self {
        self.request_window = request;
        self.observation_window = observation;
        self
    }

    /// Note one mailbox row: its receipt, its title ticket and its owner all
    /// come from the same nonblocking snapshot, so the epoch is consistent.
    /// A completed ped creation starts the one observation; a later row for
    /// that ticket ends it if deletion, invalidation or another identity
    /// appears.
    pub(crate) fn note(
        &mut self,
        receipt: &SpawnResultV1,
        native_ticket: u64,
        owner: (u64, u64),
        frame: u64,
    ) {
        if !self.enabled || self.done || self.cancelled.is_some() {
            return;
        }
        match &self.target {
            None => {}
            Some(target) if target.host_ticket != receipt.ticket => return,
            Some(target) => {
                let reason = if receipt.flags & SPAWN_DELETE_REQUESTED != 0 {
                    Some(Cancel::Deleted)
                } else if receipt.status != NativeCallStatus::Ok as i32
                    || receipt.flags & INVALIDATED_FLAGS != 0
                {
                    Some(Cancel::Invalidated)
                } else if native_ticket != target.ticket
                    || owner != (target.owner, target.owner_generation)
                    || receipt.handle != target.handle
                    || receipt.model != target.model
                {
                    Some(Cancel::IdentityMismatch)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    self.cancelled = Some(reason);
                }
                return;
            }
        }
        if owner.0 == 0 || owner.1 == 0 || !is_creation(receipt, native_ticket, owner) {
            return;
        }
        self.target = Some(Target {
            host_ticket: receipt.ticket,
            ticket: native_ticket,
            owner: owner.0,
            owner_generation: owner.1,
            handle: receipt.handle,
            model: receipt.model,
        });
        self.created_frame = frame;
        self.seen_at = Some(Instant::now());
        self.polls = 0;
    }

    /// A non-busy snapshot that no longer holds the sighted ticket.
    pub(crate) fn presence(&mut self, present: bool) {
        if !self.enabled || self.done || present || self.cancelled.is_some() {
            return;
        }
        if self.target.is_some() {
            self.cancelled = Some(Cancel::Reaped);
        }
    }

    pub(crate) fn active_ticket(&self) -> Option<u64> {
        self.target.as_ref().map(|target| target.host_ticket)
    }

    /// Drive the copies through the installed title transport.
    pub(crate) fn step(
        &mut self,
        frame: u64,
        timestamp_unix_ms: u64,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        self.step_with(&mut LiveRefresh, frame, timestamp_unix_ms, out)
    }

    pub(crate) fn step_with(
        &mut self,
        refresh: &mut impl Refresh,
        frame: u64,
        timestamp_unix_ms: u64,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        if !self.enabled || self.done {
            return Ok(());
        }
        if let Some(reason) = self.cancelled.take() {
            self.done = true;
            let Some(target) = self.target.as_ref() else {
                return Ok(());
            };
            return write_record(
                out,
                target,
                None,
                reason.status(),
                "creation",
                frame,
                timestamp_unix_ms,
                reason.reason(),
            );
        }
        match self.advance(refresh, frame) {
            Outcome::Wait => Ok(()),
            Outcome::Sample(sample) => {
                self.done = true;
                let Some(target) = self.target.as_ref() else {
                    return Ok(());
                };
                write_record(
                    out,
                    target,
                    Some(&sample),
                    WorldStatusV1::Ok as i32,
                    "observed",
                    frame,
                    timestamp_unix_ms,
                    "observed",
                )
            }
            Outcome::Fail(status, reason) => {
                self.done = true;
                let Some(target) = self.target.as_ref() else {
                    return Ok(());
                };
                write_record(
                    out,
                    target,
                    None,
                    status,
                    "creation",
                    frame,
                    timestamp_unix_ms,
                    reason,
                )
            }
        }
    }

    fn advance(&mut self, refresh: &mut impl Refresh, frame: u64) -> Outcome {
        let Some((ticket, handle, model)) = self
            .target
            .as_ref()
            .map(|target| (target.ticket, target.handle, target.model))
        else {
            return Outcome::Wait;
        };
        let elapsed = self.seen_at.map_or(Duration::ZERO, |seen| seen.elapsed());
        // Absolute deadline first: a frame counter that never advances must
        // still end the attempt.
        if elapsed > self.request_window {
            return Outcome::Fail(WorldStatusV1::LimitExceeded as i32, "request_window");
        }
        // The creation pass is never the observation pass.
        if frame <= self.created_frame {
            return Outcome::Wait;
        }
        match refresh.request(ticket) {
            status if status == WorldStatusV1::Ok as i32 => {}
            // Busy claim or pending request: re-issue on the next pass.
            status if status == WorldStatusV1::NotReady as i32 => return Outcome::Wait,
            status => return Outcome::Fail(status, "request_refused"),
        }
        // `Ok` means a completed refresh is waiting; consume it now, because a
        // later pass could find it taken by another consumer.
        self.polls = self.polls.saturating_add(1);
        let polled = refresh.poll(ticket);
        // An overdue poll fails even when it carries an otherwise valid sample.
        if elapsed > self.observation_window || self.polls >= MAX_POLLS {
            return Outcome::Fail(WorldStatusV1::LimitExceeded as i32, "observation_timeout");
        }
        match polled {
            // Taken by another consumer: the next pass re-issues.
            Poll::Pending => Outcome::Wait,
            Poll::Failed(status) => Outcome::Fail(status, "refresh_failed"),
            Poll::Observed(sample) if sample.handle != handle => {
                Outcome::Fail(WorldStatusV1::BadState as i32, "handle_mismatch")
            }
            Poll::Observed(sample) if sample.model != model => {
                Outcome::Fail(WorldStatusV1::BadState as i32, "model_mismatch")
            }
            Poll::Observed(sample) if !sample.valid(frame, self.created_frame) => {
                Outcome::Fail(WorldStatusV1::Fault as i32, "invalid_sample")
            }
            Poll::Observed(sample) => Outcome::Sample(sample),
        }
    }
}

/// A creation must satisfy the host readback: a completed owned ped with the
/// creation's own reference, no deletion and no retention.
fn is_creation(receipt: &SpawnResultV1, native_ticket: u64, owner: (u64, u64)) -> bool {
    receipt.kind == WorldKindV1::Ped as u32
        && receipt.status == NativeCallStatus::Ok as i32
        && receipt.flags & SPAWN_MAY_HAVE_STARTED != 0
        && receipt.flags & (INVALIDATED_FLAGS | SPAWN_DELETE_REQUESTED) == 0
        && native_ticket != 0
        && receipt.entity.id != 0
        && receipt.entity.id != SPAWN_PLAYER_ENTITY_ID
        && receipt.entity.id == receipt.ticket
        && receipt.entity.issuance == receipt.ticket
        && receipt.entity.generation == owner.1
        && receipt.model != 0
        && receipt.handle[0] != 0
        && receipt.handle[1] != 0
}

#[allow(clippy::too_many_arguments)]
fn write_record(
    out: &mut impl Write,
    target: &Target,
    sample: Option<&Sample>,
    status: i32,
    identity: &str,
    frame: u64,
    timestamp_unix_ms: u64,
    reason: &str,
) -> std::io::Result<()> {
    let handle = sample.map_or(target.handle, |sample| sample.handle);
    let model = sample.map_or(target.model, |sample| sample.model);
    let epoch = sample.map_or(0, |sample| sample.epoch);
    let position = sample.map_or_else(
        || "null".to_owned(),
        |sample| {
            format!(
                "[{},{},{}]",
                super::finite(Some(sample.position[0])),
                super::finite(Some(sample.position[1])),
                super::finite(Some(sample.position[2]))
            )
        },
    );
    let health = sample.map_or_else(|| "null".to_owned(), |sample| sample.health.to_string());
    let heading = sample.map_or_else(
        || "null".to_owned(),
        |sample| super::finite(Some(sample.heading_radians)),
    );
    writeln!(
        out,
        "{{\"kind\":\"rph6_ped_observation\",\"source\":\"live\",\"host_ticket\":{},\"ticket\":{},\"owner\":{},\"owner_generation\":{},\"status\":{status},\"epoch\":{epoch},\"frame\":{frame},\"timestamp_unix_ms\":{timestamp_unix_ms},\"handle_lo\":\"{:016X}\",\"handle_hi\":\"{:016X}\",\"model\":\"{:016X}\",\"position\":{position},\"identity\":\"{identity}\",\"health\":{health},\"heading_radians\":{heading},\"reason\":\"{reason}\"}}",
        target.host_ticket,
        target.ticket,
        target.owner,
        target.owner_generation,
        handle[0],
        handle[1],
        model,
    )
}

/// The installed title transport: one queued readback copy, no direct call.
struct LiveRefresh;

impl Refresh for LiveRefresh {
    fn request(&mut self, ticket: u64) -> i32 {
        sentinel_title_tick::world_source::request_spawn_refresh(
            sentinel_title_tick::vise_spawn::SpawnTicket::from_raw(ticket),
        ) as i32
    }

    fn poll(&mut self, ticket: u64) -> Poll {
        match sentinel_title_tick::world_source::poll_spawn_refresh(
            sentinel_title_tick::vise_spawn::SpawnTicket::from_raw(ticket),
        ) {
            Ok(observation) => Poll::Observed(Sample {
                epoch: observation.epoch,
                handle: observation.entity.handle,
                model: observation.entity.model,
                position: observation.entity.position,
                health: observation.entity.health,
                heading_radians: observation.entity.heading_radians,
            }),
            Err(WorldStatusV1::NotReady) => Poll::Pending,
            Err(status) => Poll::Failed(status as i32),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sentinel_plugin_abi::WorldEntityRefV1;
    use std::collections::VecDeque;

    const OWNER: u64 = 0x8000_0000_0000_0001;
    const TICKET: u64 = 5;

    fn make_receipt(ticket: u64) -> SpawnResultV1 {
        SpawnResultV1 {
            ticket,
            status: NativeCallStatus::Ok as i32,
            kind: 1,
            flags: SPAWN_MAY_HAVE_STARTED,
            model: 0x0000_0000_1234_ABCD,
            entity: WorldEntityRefV1 {
                id: ticket,
                generation: OWNER,
                issuance: ticket,
                ..WorldEntityRefV1::default()
            },
            handle: [0x0000_0182_0000_0023, 0x0000_0000_0000_0002],
            position: [12.0, 20.5, 33.25],
            health: 200,
            heading_degrees: 90.0,
            ..SpawnResultV1::default()
        }
    }

    fn make_sample() -> Sample {
        Sample {
            epoch: 1,
            handle: [0x0000_0182_0000_0023, 0x0000_0000_0000_0002],
            model: 0x0000_0000_1234_ABCD,
            position: [13.5, 21.0, 33.25],
            health: 199,
            heading_radians: 1.5,
        }
    }

    struct FakeRefresh {
        request_answers: VecDeque<i32>,
        default_answer: i32,
        requests: Vec<u64>,
        polls: Vec<u64>,
        answers: VecDeque<Poll>,
    }

    impl FakeRefresh {
        fn new(default_answer: i32) -> Self {
            Self {
                request_answers: VecDeque::new(),
                default_answer,
                requests: Vec::new(),
                polls: Vec::new(),
                answers: VecDeque::new(),
            }
        }

        fn scripted(answers: impl IntoIterator<Item = i32>) -> Self {
            Self {
                request_answers: answers.into_iter().collect(),
                default_answer: WorldStatusV1::NotReady as i32,
                requests: Vec::new(),
                polls: Vec::new(),
                answers: VecDeque::new(),
            }
        }
    }

    impl Refresh for FakeRefresh {
        fn request(&mut self, ticket: u64) -> i32 {
            self.requests.push(ticket);
            self.request_answers
                .pop_front()
                .unwrap_or(self.default_answer)
        }

        fn poll(&mut self, ticket: u64) -> Poll {
            self.polls.push(ticket);
            self.answers.pop_front().unwrap_or(Poll::Pending)
        }
    }

    fn make_tracker() -> PedObservation {
        PedObservation::new(true)
    }

    fn note(tracker: &mut PedObservation, receipt: &SpawnResultV1, ticket: u64, frame: u64) {
        tracker.note(receipt, ticket, (OWNER, OWNER), frame);
    }

    fn line_of(out: &[u8]) -> String {
        let text = String::from_utf8(out.to_vec()).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        text.trim_end().to_owned()
    }

    // The fake receipt must carry exactly the host's successful readback.
    #[test]
    fn creation_receipt_must_match_the_host_readback() {
        let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
        let mutators: [fn(&mut SpawnResultV1); 11] = [
            |receipt| receipt.status = WorldStatusV1::Fault as i32,
            |receipt| receipt.flags = 0,
            |receipt| receipt.flags |= SPAWN_RETAINED,
            |receipt| receipt.flags |= SPAWN_DELETE_REQUESTED,
            |receipt| receipt.flags |= SPAWN_ENTITY_GONE,
            |receipt| receipt.kind = WorldKindV1::Vehicle as u32,
            |receipt| receipt.model = 0,
            |receipt| receipt.handle = [0; 2],
            |receipt| receipt.entity.id = 7,
            |receipt| receipt.entity.issuance = 7,
            |receipt| receipt.entity.generation = OWNER + 1,
        ];
        for mutate in mutators {
            let mut receipt = make_receipt(TICKET);
            mutate(&mut receipt);
            let mut tracker = make_tracker();
            note(&mut tracker, &receipt, TICKET, 40);
            tracker.step_with(&mut refresh, 41, 1, &mut Vec::new()).unwrap();
            assert!(refresh.requests.is_empty());
        }
        // A player reservation, a zero title ticket and a zero owner are not
        // creations either.
        let mut player = make_receipt(SPAWN_PLAYER_ENTITY_ID);
        player.entity.id = SPAWN_PLAYER_ENTITY_ID;
        player.entity.issuance = SPAWN_PLAYER_ENTITY_ID;
        let mut tracker = make_tracker();
        note(&mut tracker, &player, TICKET, 40);
        note(&mut tracker, &make_receipt(TICKET), 0, 40);
        tracker.note(&make_receipt(TICKET), TICKET, (0, 0), 40);
        tracker.step_with(&mut refresh, 41, 2, &mut Vec::new()).unwrap();
        assert!(refresh.requests.is_empty());

        // The exact readback does start the observation.
        let mut tracker = make_tracker();
        note(&mut tracker, &make_receipt(TICKET), TICKET, 40);
        tracker.step_with(&mut refresh, 41, 3, &mut Vec::new()).unwrap();
        assert_eq!(refresh.requests, [TICKET]);
    }

    #[test]
    fn busy_then_pending_then_ready_records_one_later_sample() {
        let mut tracker = make_tracker();
        // Pass 1: claim busy, nothing armed. Pass 2: armed and pending. Pass 3:
        // a completed refresh is waiting, consumed on that same pass. Pass 4:
        // the next request is complete again and carries the sample.
        let mut refresh = FakeRefresh::scripted([
            WorldStatusV1::NotReady as i32,
            WorldStatusV1::NotReady as i32,
            WorldStatusV1::Ok as i32,
            WorldStatusV1::Ok as i32,
        ]);
        refresh.answers.push_back(Poll::Pending);
        refresh.answers.push_back(Poll::Observed(make_sample()));
        note(&mut tracker, &make_receipt(9), TICKET, 40);

        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 40, 1_000, &mut out).unwrap();
        assert!(refresh.requests.is_empty(), "the creation pass must not request");
        assert!(refresh.polls.is_empty());
        assert!(out.is_empty());

        tracker.step_with(&mut refresh, 41, 1_010, &mut out).unwrap();
        assert_eq!(refresh.requests, [TICKET]);
        assert!(refresh.polls.is_empty(), "a busy claim or pending request is not polled");

        tracker.step_with(&mut refresh, 42, 1_020, &mut out).unwrap();
        assert_eq!(refresh.requests, [TICKET, TICKET]);
        assert!(refresh.polls.is_empty());

        tracker.step_with(&mut refresh, 43, 1_030, &mut out).unwrap();
        assert_eq!(refresh.requests, [TICKET, TICKET, TICKET]);
        assert_eq!(refresh.polls, [TICKET], "an Ok request is polled immediately");
        assert!(out.is_empty(), "a pending poll is not an observation");

        tracker.step_with(&mut refresh, 44, 1_040, &mut out).unwrap();
        let line = line_of(&out);
        assert!(line.contains(r#""kind":"rph6_ped_observation""#), "{line}");
        assert!(line.contains(r#""source":"live""#), "{line}");
        assert!(line.contains(r#""host_ticket":9"#), "{line}");
        assert!(line.contains(r#""ticket":5"#), "{line}");
        assert!(line.contains(&format!(r#""owner":{OWNER}"#)), "{line}");
        assert!(line.contains(r#""owner_generation":9223372036854775809"#), "{line}");
        assert!(line.contains(r#""status":0"#), "{line}");
        assert!(line.contains(r#""epoch":1"#), "{line}");
        assert!(line.contains(r#""frame":44"#), "{line}");
        assert!(line.contains(r#""timestamp_unix_ms":1040"#), "{line}");
        assert!(line.contains(r#""identity":"observed""#), "{line}");
        assert!(line.contains(r#""handle_lo":"0000018200000023""#), "{line}");
        assert!(line.contains(r#""handle_hi":"0000000000000002""#), "{line}");
        assert!(line.contains(r#""model":"000000001234ABCD""#), "{line}");
        assert!(line.contains(r#""position":[13.5,21,33.25]"#), "{line}");
        assert!(line.contains(r#""health":199"#), "{line}");
        assert!(line.contains(r#""reason":"observed""#), "{line}");
    }

    #[test]
    fn one_creation_earns_one_observation() {
        let mut tracker = make_tracker();
        let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
        refresh.answers.push_back(Poll::Observed(make_sample()));
        let receipt = make_receipt(9);
        note(&mut tracker, &receipt, TICKET, 40);
        note(&mut tracker, &receipt, TICKET, 41);

        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 1, &mut out).unwrap();
        assert_eq!((refresh.requests.len(), refresh.polls.len()), (1, 1));
        note(&mut tracker, &receipt, TICKET, 60);
        tracker.step_with(&mut refresh, 61, 2, &mut out).unwrap();
        assert_eq!(refresh.requests, [TICKET], "a delivered creation is never refreshed twice");
        assert_eq!(line_of(&out).matches("rph6_ped_observation").count(), 1);
    }

    #[test]
    fn a_later_snapshot_ends_tracking_on_deletion_status_model_or_retention() {
        let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
        let cases: [(fn(&mut SpawnResultV1), &str); 4] = [
            (|receipt| receipt.flags |= SPAWN_DELETE_REQUESTED, "ticket_deleted"),
            (|receipt| receipt.status = WorldStatusV1::Fault as i32, "ticket_invalidated"),
            (|receipt| receipt.flags |= SPAWN_DELETE_RETAINED, "ticket_invalidated"),
            (|receipt| receipt.model = 0x0000_0000_00C0_FFEE, "identity_mismatch"),
        ];
        for (mutate, reason) in cases {
            let mut tracker = make_tracker();
            let receipt = make_receipt(15);
            note(&mut tracker, &receipt, TICKET, 40);
            let mut changed = receipt;
            mutate(&mut changed);
            note(&mut tracker, &changed, TICKET, 41);
            let mut out = Vec::new();
            tracker.step_with(&mut refresh, 42, 20, &mut out).unwrap();
            let line = line_of(&out);
            assert!(line.contains(&format!(r#""reason":"{reason}""#)), "{line}");
            assert!(line.contains(r#""status":-17"#), "{line}");
            assert!(line.contains(r#""position":null"#), "{line}");
        }
        // A changed owner or title ticket is an identity mismatch too.
        let mut tracker = make_tracker();
        note(&mut tracker, &make_receipt(16), TICKET, 40);
        tracker.note(&make_receipt(16), TICKET, (OWNER, OWNER + 1), 41);
        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 42, 21, &mut out).unwrap();
        assert!(line_of(&out).contains(r#""reason":"identity_mismatch""#));
        assert!(refresh.requests.is_empty(), "a cancelled sighting sends no request");
    }

    #[test]
    fn a_refused_request_records_its_status_without_polling() {
        let mut tracker = make_tracker();
        let mut refresh = FakeRefresh::new(WorldStatusV1::Unsupported as i32);
        note(&mut tracker, &make_receipt(12), TICKET, 40);

        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
        let line = line_of(&out);
        assert!(line.contains(r#""status":-6"#), "{line}");
        assert!(line.contains(r#""reason":"request_refused""#), "{line}");
        assert!(line.contains(r#""identity":"creation""#), "{line}");
        assert!(line.contains(r#""position":null"#), "{line}");
        assert!(refresh.polls.is_empty());
    }

    #[test]
    fn a_failed_poll_is_recorded_once_and_stops() {
        for (status, expected) in [
            (WorldStatusV1::StaleReference, "-17"),
            (WorldStatusV1::BadState, "-7"),
            (WorldStatusV1::NotFound, "-2"),
        ] {
            let mut tracker = make_tracker();
            let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
            refresh.answers.push_back(Poll::Failed(status as i32));
            note(&mut tracker, &make_receipt(11), TICKET, 40);

            let mut out = Vec::new();
            tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
            tracker.step_with(&mut refresh, 42, 20, &mut out).unwrap();
            let line = line_of(&out);
            assert!(line.contains(&format!(r#""status":{expected}"#)), "{line}");
            assert!(line.contains(r#""identity":"creation""#), "{line}");
            assert!(line.contains(r#""epoch":0"#), "{line}");
            assert!(line.contains(r#""position":null"#), "{line}");
            assert!(line.contains(r#""reason":"refresh_failed""#), "{line}");
            assert!(!line.contains("confirmed"), "{line}");
            assert_eq!((refresh.requests.len(), refresh.polls.len()), (1, 1));
        }
    }

    #[test]
    fn an_overdue_poll_rejects_an_otherwise_valid_sample() {
        let mut tracker =
            make_tracker().with_windows(Duration::from_secs(1), Duration::from_nanos(1));
        let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
        refresh.answers.push_back(Poll::Observed(make_sample()));
        note(&mut tracker, &make_receipt(13), TICKET, 40);
        std::thread::sleep(Duration::from_millis(2));

        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
        let line = line_of(&out);
        assert!(line.contains(r#""status":-19"#), "{line}");
        assert!(line.contains(r#""reason":"observation_timeout""#), "{line}");
        assert!(line.contains(r#""position":null"#), "{line}");
        assert!(line.contains(r#""epoch":0"#), "{line}");
        assert_eq!(refresh.polls, [TICKET], "the sample was copied but not certified");
    }

    #[test]
    fn an_invalid_sample_is_never_certified() {
        let invalid: [(fn(&mut Sample), &'static str); 4] = [
            (|sample| sample.epoch = 0, "epoch"),
            (|sample| sample.position[2] = f32::NAN, "position"),
            (|sample| sample.heading_radians = f32::INFINITY, "heading"),
            (|sample| sample.health = -1, "health"),
        ];
        for (mutate, field) in invalid {
            let mut tracker = make_tracker();
            let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
            let mut sample = make_sample();
            mutate(&mut sample);
            refresh.answers.push_back(Poll::Observed(sample));
            note(&mut tracker, &make_receipt(14), TICKET, 40);
            let mut out = Vec::new();
            tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
            let line = line_of(&out);
            assert!(line.contains(r#""status":-5"#), "{field}: {line}");
            assert!(line.contains(r#""reason":"invalid_sample""#), "{field}: {line}");
            assert!(line.contains(r#""position":null"#), "{field}: {line}");
        }
        // A poll can never be certified on its own creation frame.
        let mut sample = make_sample();
        assert!(sample.valid(41, 40));
        assert!(!sample.valid(40, 40));
        assert!(!sample.valid(39, 40));
    }

    #[test]
    fn a_reused_handle_or_changed_model_is_a_mismatch_not_an_observation() {
        for (make, reason) in [
            (
                (|| {
                    let mut sample = make_sample();
                    sample.handle = [0x99, 0xAA];
                    sample
                }) as fn() -> Sample,
                "handle_mismatch",
            ),
            (
                (|| {
                    let mut sample = make_sample();
                    sample.model = 0x0000_0000_00C0_FFEE;
                    sample
                }) as fn() -> Sample,
                "model_mismatch",
            ),
        ] {
            let mut tracker = make_tracker();
            let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
            refresh.answers.push_back(Poll::Observed(make()));
            note(&mut tracker, &make_receipt(22), TICKET, 40);
            let mut out = Vec::new();
            tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
            let line = line_of(&out);
            assert!(line.contains(r#""status":-7"#), "{line}");
            assert!(line.contains(&format!(r#""reason":"{reason}""#)), "{line}");
            assert!(line.contains(r#""position":null"#), "{line}");
            assert!(line.contains(r#""epoch":0"#), "{line}");
        }
    }

    #[test]
    fn a_reaped_ticket_cancels_but_a_busy_read_does_not() {
        // A busy mailbox read is not evidence of a reaped ticket: presence is
        // only called for a snapshot that was actually copied.
        let mut tracker = make_tracker();
        let mut refresh = FakeRefresh::new(WorldStatusV1::NotReady as i32);
        note(&mut tracker, &make_receipt(17), TICKET, 40);
        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
        assert_eq!(refresh.requests, [TICKET]);
        assert!(out.is_empty());

        tracker.presence(false);
        tracker.step_with(&mut refresh, 42, 20, &mut out).unwrap();
        let line = line_of(&out);
        assert!(line.contains(r#""reason":"ticket_reaped""#), "{line}");
        assert!(line.contains(r#""status":-17"#), "{line}");

        let mut tracker = make_tracker();
        note(&mut tracker, &make_receipt(18), TICKET, 40);
        tracker.presence(true);
        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 30, &mut out).unwrap();
        assert_eq!(refresh.requests, [TICKET, TICKET]);
        assert!(out.is_empty());
    }

    #[test]
    fn elapsed_time_rejects_even_when_the_frame_never_advances() {
        let mut tracker =
            make_tracker().with_windows(Duration::from_nanos(1), Duration::from_secs(1));
        let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
        note(&mut tracker, &make_receipt(19), TICKET, 40);
        std::thread::sleep(Duration::from_millis(2));

        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 40, 10, &mut out).unwrap();
        let line = line_of(&out);
        assert!(line.contains(r#""reason":"request_window""#), "{line}");
        assert!(line.contains(r#""status":-19"#), "{line}");
        assert!(refresh.requests.is_empty(), "an expired sighting sends no request");
    }

    #[test]
    fn repeated_not_ready_never_extends_the_deadline() {
        let mut tracker =
            make_tracker().with_windows(Duration::from_millis(200), Duration::from_secs(1));
        let mut refresh = FakeRefresh::new(WorldStatusV1::NotReady as i32);
        note(&mut tracker, &make_receipt(21), TICKET, 40);

        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 10, &mut out).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        tracker.step_with(&mut refresh, 42, 20, &mut out).unwrap();
        assert!(out.is_empty());
        std::thread::sleep(Duration::from_millis(250));
        tracker.step_with(&mut refresh, 43, 30, &mut out).unwrap();
        let line = line_of(&out);
        assert!(line.contains(r#""reason":"request_window""#), "{line}");
        assert_eq!(
            refresh.requests,
            [TICKET, TICKET],
            "the third pass was past the original deadline, not one restarted by NotReady"
        );
    }

    #[test]
    fn a_disabled_tracker_records_nothing() {
        let mut refresh = FakeRefresh::new(WorldStatusV1::Ok as i32);
        let mut tracker = PedObservation::new(false);
        note(&mut tracker, &make_receipt(19), TICKET, 40);
        let mut out = Vec::new();
        tracker.step_with(&mut refresh, 41, 30, &mut out).unwrap();
        assert!(refresh.requests.is_empty());
        assert!(out.is_empty());
    }
}
