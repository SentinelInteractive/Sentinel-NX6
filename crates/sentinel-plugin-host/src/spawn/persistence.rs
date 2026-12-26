use super::*;
use sentinel_title_tick::world_source::ViseEntity;
use std::io::{self, Write};

#[derive(Clone, Copy)]
struct Identity {
    owner: WorldOwnerV1,
    host: u64,
    native: NonZeroU64,
    handle: [u64; 2],
    model: u64,
}

impl Identity {
    fn issued(t: &Ticket) -> Option<Self> {
        let r = t.receipt;
        if t.owner.id == 0
            || t.owner.generation == 0
            || r.ticket == 0
            || r.entity != entity_ref(t.owner, r.ticket)
            || r.kind != 1
            || t.request.kind != r.kind
            || r.model == 0
            || r.model != t.request.model
            || r.handle == [0; 2]
            || r.status != Status::Ok as i32
            || r.flags & (SPAWN_MAY_HAVE_STARTED | SPAWN_RETAINED) != SPAWN_MAY_HAVE_STARTED
        {
            return None;
        }
        Some(Self {
            owner: t.owner,
            host: r.ticket,
            native: t.native?,
            handle: r.handle,
            model: r.model,
        })
    }

    fn fields(self) -> String {
        format!(
            r#""owner":{},"owner_generation":{},"host_ticket":{},"ticket":{},"handle_lo":"{:016X}","handle_hi":"{:016X}","model":"{:016X}""#,
            self.owner.id,
            self.owner.generation,
            self.host,
            self.native,
            self.handle[0],
            self.handle[1],
            self.model
        )
    }
}

pub(super) struct Closed {
    identity: Identity,
    setup_counts: Option<(usize, usize)>,
    reason: &'static str,
    outcome: &'static str,
    status: Status,
}

impl Closed {
    pub(super) fn confirmed(t: &Ticket) -> Option<Self> {
        let status = t.delete_status?;
        if t.receipt.flags & (SPAWN_ENTITY_GONE | SPAWN_DELETE_RETAINED) != SPAWN_ENTITY_GONE
            || t.delete_timed_out
        {
            return None;
        }
        let outcome = match status {
            Status::Ok => "deleted",
            Status::StaleRequest => "absent",
            _ => return None,
        };
        Some(Self {
            identity: Identity::issued(t)?,
            setup_counts: t.setup_counts,
            reason: t.close_reason?,
            outcome,
            status,
        })
    }
}

impl SpawnService {
    pub fn write_persistence_closes(&self, out: &mut impl Write, source: &str) -> io::Result<()> {
        let closed = {
            let Ok(mut state) = self.state.try_lock() else {
                return Ok(());
            };
            if state.closes.is_empty() {
                return Ok(());
            }
            state.closes.drain(..).collect::<Vec<_>>()
        };
        for event in closed {
            let counts = event
                .setup_counts
                .map_or_else(String::new, |(completed, pending)| {
                    format!(r#", "completed_count":{completed},"pending_count":{pending}"#)
                });
            writeln!(
                out,
                r#"{{"kind":"persistence_close","source":"{source}",{},"reason":"{}","outcome":"{}","status":{}{counts}}}"#,
                event.identity.fields(),
                event.reason,
                event.outcome,
                event.status as i32
            )?;
        }
        Ok(())
    }

    pub fn write_persistence_page(
        &self,
        out: &mut impl Write,
        source: &str,
        generation: u64,
        rows: &[ViseEntity],
        complete: bool,
    ) -> io::Result<()> {
        let Some(player) = rows.first().filter(|r| r.kind == 1) else {
            return Ok(());
        };
        if generation == 0
            || rows
                .iter()
                .any(|r| !r.readable() || rows.iter().filter(|p| p.handle == r.handle).count() != 1)
        {
            return Ok(());
        }
        let mut owned = Vec::new();
        {
            let Ok(state) = self.state.try_lock() else {
                return Ok(());
            };
            for t in state.tickets.iter().flatten().filter(|t| {
                t.request.kind == 1
                    && t.receipt.status == Status::Ok as i32
                    && t.receipt.flags & SPAWN_ENTITY_GONE == 0
            }) {
                let Some(id) = Identity::issued(t) else {
                    return Ok(());
                };
                if t.detached
                    || t.public_spawn_stop.is_some()
                    || t.delete_status.is_some()
                    || state.owner_index(id.owner).is_err()
                    || id.handle == player.handle
                    || owned
                        .iter()
                        .any(|p: &Identity| p.handle == id.handle || p.native == id.native)
                    || rows
                        .iter()
                        .any(|r| r.handle == id.handle && (r.kind != 1 || r.model != id.model))
                {
                    return Ok(());
                }
                owned.push(id);
            }
        }
        // An issued reference is a mailbox fact. Only a matching native row proves visibility.
        let mut identities = Vec::new();
        for id in owned {
            let fields = id.fields();
            let present = rows.iter().any(|r| r.handle == id.handle);
            let visibility = if present {
                "true"
            } else if complete {
                "false"
            } else {
                "null"
            };
            writeln!(
                out,
                r#"{{"kind":"persistence_owned","source":"{source}","generation":{generation},{fields},"state":"issued","visible":{visibility}}}"#
            )?;
            identities.push(format!(
                r#"{{"generation":{generation},{fields},"visible":{visibility}}}"#
            ));
        }
        writeln!(
            out,
            r#"{{"kind":"persistence_query","source":"{source}","status":0,"complete":{complete},"hit_sequence":{generation},"generation":{generation},"player_handle":"{:016X}:{:016X}","center":{:?},"ped_count":{},"rows":[{}]}}"#,
            player.handle[1],
            player.handle[0],
            player.position,
            rows.iter().filter(|r| r.kind == 1).count(),
            identities.join(",")
        )
    }
}
