//! The submit path's zones in the profiler (builds that are its client,
//! `sentinel_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".
//!
//! Without the profiler, `SENTINEL_IDLE_CAUSES=1` sums the same places and
//! stages per frame, each without those entered inside it, and the host calls
//! inside them ([`line`]).

use sentinel_tracy::Zone;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// A place or stage that has a zone.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    /// The texture events' uploads: those not read yet read and detiled,
    /// the copies, the slots the events wrote.
    TextureSend,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
    // More stages of `Host::submit`.
    /// The first drain of the copy queue's sends, before the lists.
    FirstSend,
    /// The mip handles' copies ([`Place::TextureSend`]'s other part).
    TextureMips,
    /// Slots made again once what they show is copied.
    TextureSlots,
    /// Objects used under an open write lock.
    Objects,
    /// The textures and readback objects the lists wrote, looked for and
    /// copied behind them (`crate::copyback::behind`).
    Behind,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

const PLACES: [Place; 31] = [
    Place::Lock,
    Place::Plan,
    Place::Blocked,
    Place::Sweep,
    Place::Begin,
    Place::AskOnce,
    Place::Steps,
    Place::Preludes,
    Place::Flush,
    Place::Snapshots,
    Place::PiecesSend,
    Place::TextureSend,
    Place::SmallSend,
    Place::CardBefore,
    Place::Execute,
    Place::After,
    Place::Sync,
    Place::Queue,
    Place::Join,
    Place::Most,
    Place::Land,
    Place::Release,
    Place::Present,
    Place::Signal,
    Place::Wait,
    Place::FrameWait,
    Place::FirstSend,
    Place::TextureMips,
    Place::TextureSlots,
    Place::Objects,
    Place::Behind,
];

/// Nanoseconds in each place since the last line, and of those the ones in
/// host calls.
static SUMS: [AtomicU64; PLACES.len()] = [const { AtomicU64::new(0) }; PLACES.len()];
static HOST_SUMS: [AtomicU64; PLACES.len()] = [const { AtomicU64::new(0) }; PLACES.len()];
/// Host textures made inside a place of a submission: how many, and
/// nanoseconds.
static TEXTURES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

thread_local! {
    /// The place this thread is in and since when, with the sums on.
    static TIMED: Cell<Option<(Place, Instant)>> = const { Cell::new(None) };
}

/// This thread is in `next` from now on: where it was.
fn timed(next: Option<Place>) -> Option<Place> {
    let now = Instant::now();
    let was = TIMED.replace(next.map(|place| (place, now)));
    was.map(|(place, since)| {
        SUMS[place as usize].fetch_add(now.duration_since(since).as_nanos() as u64, Relaxed);
        place
    })
}

/// The report's line, per frame, the longest first.
pub(crate) fn line(frames: f64) {
    let ms = |sums: &[AtomicU64; PLACES.len()]| {
        sums.each_ref().map(|s| s.swap(0, Relaxed) as f64 / 1e6 / frames)
    };
    let listed = |ms: [f64; PLACES.len()]| {
        let mut places: Vec<(Place, f64)> = PLACES.into_iter().zip(ms).filter(|p| p.1 >= 0.0005).collect();
        places.sort_by(|a, b| b.1.total_cmp(&a.1));
        let places: Vec<String> = places.iter().map(|(p, ms)| format!("{p:?}={ms:.3}")).collect();
        places.join(" ")
    };
    let host = ms(&HOST_SUMS);
    let [touches, ordered] = crate::host::TOUCHES.each_ref().map(|t| t.swap(0, Relaxed) as f64 / frames);
    let [made, made_ns] = TEXTURES.each_ref().map(|t| t.swap(0, Relaxed) as f64 / frames);
    // Land's own thread waits for nothing of the frame's and is waited for
    // by none; the other places are the title's submitting thread's, but
    // for Release, which the layer's helper thread enters too, and Present,
    // Signal, Wait and FrameWait, on whichever thread calls.
    tracing::info!("submit stages, ms a frame: frames={frames:.0} {}", listed(ms(&SUMS)));
    tracing::info!(
        "submit stages, host calls inside them, ms a frame: frames={frames:.0} total={:.3} {} \
         textures_made={made:.2} textures_made_ms={:.3} touches={touches:.1} touches_ordered={ordered:.1}",
        host.iter().sum::<f64>(),
        listed(host),
        made_ns / 1e6,
    );
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
}

fn of(place: Place) -> Zone {
    use sentinel_tracy::location as at;
    if !sentinel_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
        Place::FirstSend => at!("submit: the first small_and_heap_send"),
        Place::TextureMips => at!("submit: mips_send"),
        Place::TextureSlots => at!("submit: slots made again"),
        Place::Objects => at!("submit: objects used under a lock"),
        Place::Behind => at!("submit: copies behind the lists"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
    /// With the sums on: the place it interrupts.
    timed: Option<Option<Place>>,
}

impl Opened {
    fn unprofiled(place: Place) -> Opened {
        Opened {
            zone: None,
            outer: None,
            timed: crate::perf_flags::idle_causes().then(|| timed(Some(place))),
        }
    }
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    if !sentinel_tracy::ON {
        return Opened::unprofiled(place);
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened {
        zone: Some(zone),
        outer,
        timed: None,
    }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    if !sentinel_tracy::ON {
        return Opened::unprofiled(Place::Lock);
    }
    let zone = sentinel_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened {
        zone: Some(zone),
        outer,
        timed: None,
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(outer) = self.timed {
            timed(outer);
        }
        if !sentinel_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    if !sentinel_tracy::ON {
        if TIMED.get().is_some() {
            timed(Some(place));
        }
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use sentinel_tracy::location as at;
    if !sentinel_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    let timed = TIMED.get().map(|(place, _)| (place, Instant::now()));
    let out = f();
    if let Some((place, since)) = timed {
        HOST_SUMS[place as usize].fetch_add(since.elapsed().as_nanos() as u64, Relaxed);
    }
    out
}

/// `f`, which makes a host texture.
pub(crate) fn making<R>(f: impl FnOnce() -> R) -> R {
    let since = TIMED.get().is_some().then(Instant::now);
    let out = f();
    if let Some(since) = since {
        TEXTURES[0].fetch_add(1, Relaxed);
        TEXTURES[1].fetch_add(since.elapsed().as_nanos() as u64, Relaxed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_listed_by_their_number() {
        for (i, place) in PLACES.into_iter().enumerate() {
            assert_eq!(place as usize, i, "{place:?}");
        }
    }

    /// Time inside an inner place is the inner place's alone, and the outer
    /// one goes on behind it.
    #[test]
    fn an_inner_place_interrupts_the_outer() {
        let (outer, inner) = (Place::Wait, Place::FrameWait);
        let of = |p: Place| SUMS[p as usize].load(Relaxed);
        let before = (of(outer), of(inner));
        let nap = || std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(timed(Some(outer)).is_none());
        let was = timed(Some(inner));
        nap();
        assert!(matches!(timed(was), Some(Place::FrameWait)));
        assert!(matches!(timed(None), Some(Place::Wait)));
        assert!(TIMED.get().is_none());
        assert!(of(inner) - before.1 >= 15_000_000);
        assert!(of(outer) - before.0 < 15_000_000);
    }
}
