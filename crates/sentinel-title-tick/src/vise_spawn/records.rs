use super::*;
use crate::world_source::ViseEntity;
use std::io::{self, Write};

pub fn write_nearby(
    out: &mut impl Write,
    source: &str,
    generation: u64,
    radius: f32,
    rows: &[ViseEntity],
    available: [bool; 3],
) -> io::Result<()> {
    let Some(player) = rows
        .first()
        .filter(|p| available[0] && p.kind == 1 && p.readable())
    else {
        return Ok(());
    };
    if generation == 0 || !radius.is_finite() || radius <= 0. {
        return Ok(());
    }
    let center = player.position;
    write!(
        out,
        r#"{{"kind":"nearby_query","source":"{source}","status":0,"hit_sequence":{generation},"generation":{generation},"radius":{radius},"center":{center:?},"player_handle":"{:016X}:{:016X}","previous_identity_status":null,"rows":["#,
        player.handle[1], player.handle[0]
    )?;
    let mut comma = "";
    for row in &rows[1..] {
        if !row.readable()
            || !available[row.kind as usize - 1]
            || row.handle == player.handle
            || rows.iter().filter(|r| r.handle == row.handle).count() != 1
        {
            continue;
        }
        let d2: f32 = row
            .position
            .iter()
            .zip(center)
            .map(|(x, y)| (x - y).powi(2))
            .sum();
        if d2 > radius * radius {
            continue;
        }
        write!(
            out,
            r#"{comma}{{"entity_kind":{},"generation":{generation},"handle_lo":"{:016X}","handle_hi":"{:016X}","model":"{:016X}","position":{:?}}}"#,
            row.kind, row.handle[0], row.handle[1], row.model, row.position
        )?;
        comma = ",";
    }
    writeln!(out, "]}}")
}

#[derive(Clone, Copy)]
pub(super) struct Movement {
    pub frame: u32,
    pub before: Option<[f32; 3]>,
    pub target: Option<[f32; 3]>,
    pub observed: Option<[f32; 3]>,
    pub status: WorldStatusV1,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Journal {
    calls: [Option<(Native, Option<Status>)>; 8],
    values: [u64; 8],
    count: usize,
    pub ready: bool,
    readiness_polls: u32,
    truncated: bool,
    pub owned: bool,
    pub movement: Option<Movement>,
    pub refresh: Option<Movement>,
    pub streamed: bool,
    pub elapsed: Option<u32>,
}
impl Journal {
    pub fn call(
        &mut self,
        native: Native,
        result: Result<[u64; 2], SpawnFailure>,
    ) -> Result<[u64; 2], SpawnFailure> {
        let value = result.map(|v| v[0]);
        if native == Native::HasModelLoaded {
            self.readiness_polls += 1;
            self.ready = value == Ok(1);
            if !self.ready {
                self.elapsed = None;
            }
        }
        // Collapse consecutive identical polls without losing a readiness transition.
        let error = value.err().map(|e| match e {
            SpawnFailure::Native { status, .. } => Some(status),
            _ => None,
        }).unwrap_or(Some(Status::Ok));
        if native != Native::HasModelLoaded
            || self.count == 0
            || self.calls[self.count - 1] != Some((native, error))
            || self.values[self.count - 1] != value.unwrap_or_default()
        {
            if let Some(slot) = self.calls.get_mut(self.count) {
                *slot = Some((native, error));
                self.values[self.count] = value.unwrap_or_default();
                self.count += 1;
            } else {
                self.truncated = true;
            }
        }
        result
    }
}

pub struct Records {
    pub(super) receipt: SpawnReceipt,
    pub(super) timeout: u128,
    pub(super) journal: Journal,
    pub(super) stream: bool,
}
impl Records {
    pub fn write(self, out: &mut impl Write, source: &str) -> io::Result<()> {
        let r = self.receipt;
        let ticket = r.ticket.get();
        let model = r.requested_model;
        let j = self.journal;
        for ((native, code), value) in j.calls.into_iter().flatten().zip(j.values) {
            let status = code.map_or_else(|| "Refused".to_owned(), |v| format!("{v:?}"));
            let ret = if code == Some(Status::Ok) {format!("\"{value:016X}\"")} else {"null".to_owned()};
            writeln!(
                out,
                r#"{{"kind":"model_native","source":"{source}","ticket":{ticket},"model":"{model:016X}","native":"{native:?}","status":"{status}","return_lo":{ret}}}"#
            )?;
        }
        if self.stream {
            let owner = if j.owned { "plugin" } else { "script" };
            let kind = match r.kind {
                SpawnKind::Ped => "ped",
                SpawnKind::Vehicle => "vehicle",
            };
            let cancelled = r.failure == Some(SpawnFailure::Cancelled);
            let result = if j.ready {
                "ready"
            } else {
                match r.failure {
                    Some(SpawnFailure::InvalidModel | SpawnFailure::WrongModelKind) => "invalid",
                    Some(SpawnFailure::DeadlineExpired) => "timeout",
                    Some(SpawnFailure::Cancelled) => "cancelled",
                    _ => "failed",
                }
            };
            writeln!(
                out,
                r#"{{"kind":"model_stream","source":"{source}","ticket":{ticket},"model":"{model:016X}","model_kind":"{kind}","timeout_ms":{},"elapsed_ms":{},"readiness_polls":{},"calls_truncated":{},"owner":"{owner}","result":"{result}","cancel_observed":{cancelled}}}"#,
                self.timeout,
                j.elapsed.unwrap(),
                j.readiness_polls,
                j.truncated
            )?;
        }
        if let Some(e) = r.entity {
            for (kind, event) in [
                ("vise_spawn_move", j.movement),
                ("vise_spawn_refresh", j.refresh),
            ] {
                let Some(m) = event else { continue };
                let pose =
                    |p: Option<[f32; 3]>| p.map_or_else(|| "null".into(), |v| format!("{v:?}"));
                writeln!(
                    out,
                    r#"{{"kind":"{kind}","source":"{source}","ticket":{ticket},"frame":{},"status":{},"entity_handle_lo":"{:016X}","entity_handle_hi":"{:016X}","entity_model":"{:016X}","before_position":{},"target_position":{},"entity_position":{}}}"#,
                    m.frame,
                    m.status as i32,
                    e.handle[0],
                    e.handle[1],
                    e.model,
                    pose(m.before),
                    pose(m.target),
                    pose(m.observed)
                )?;
            }
        }
        Ok(())
    }
}
