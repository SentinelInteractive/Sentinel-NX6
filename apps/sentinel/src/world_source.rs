//! Off-VEH snapshot ingestion and evidence. Unknown fields never become ABI zeroes.

mod ped_observation;

use anyhow::{Result, bail};
use sentinel_plugin_abi::managed_native::NativeCallStatus;
use sentinel_plugin_abi::{
    WORLD_VERSION_V2, WORLD_VISE_BASE_FIELDS_V2, WorldEntityV1, WorldStatusV1,
};
use sentinel_plugin_host::spawn::{SpawnReadback, SpawnService};
use sentinel_plugin_host::world::WorldService;
use sentinel_title_tick::vise_spawn::{SpawnEntity, SpawnFailure};
use sentinel_title_tick::world_source::{self, CopiedSnapshot};
use std::fs::File;
use std::io::Write;
use std::sync::Arc;

pub(crate) fn install_spawn_from_env(world_enabled: bool) -> Result<Option<Arc<SpawnService>>> {
    match std::env::var("SENTINEL_WORLD_SPAWN") {
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Ok(value) if value == "0" => return Ok(None),
        Ok(value) if value == "1" => {}
        _ => bail!("SENTINEL_WORLD_SPAWN must be unset, 0, or 1"),
    }
    if !world_enabled || !sentinel_title_tick::vise_native::enabled() {
        bail!("SENTINEL_WORLD_SPAWN=1 requires SENTINEL_WORLD_SERVICE=1 and SENTINEL_WORLD_ENTITY_NATIVES=1");
    }
    #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
    {
        let service = Arc::new(SpawnService::from_native_source().ok_or_else(|| {
            anyhow::anyhow!("SENTINEL_WORLD_SPAWN=1 requires an installed VISE world source")
        })?);
        service.register_owned_hits()?;
        Ok(Some(service))
    }
    #[cfg(not(all(windows, target_arch = "x86_64", target_env = "msvc")))]
    bail!("SENTINEL_WORLD_SPAWN=1 requires Windows x64 MSVC")
}

fn bounded_option(name: &str, raw: Option<&str>, default: u32, max: u32) -> Result<u32> {
    match raw {
        None => Ok(default),
        Some(value) => match value.parse::<u32>() {
            Ok(number) if number > 0 && number <= max && number.to_string() == value => Ok(number),
            _ => bail!("{name} must be a canonical integer in 1..={max}"),
        },
    }
}

fn world_budget(raw: Option<&str>, vise: bool) -> Result<u32> {
    // At most 24 field calls. The slowest observed native cost 641 us;
    // round 24 * 641 up to the next millisecond for the opt-in V2 run.
    bounded_option("SENTINEL_WORLD_BUDGET_US", raw, 500, if vise { 16_000 } else { 1_000 })
}

pub(crate) fn install_from_env(service: &WorldService) -> Result<()> {
    fn env_value(name: &str) -> Result<Option<String>> {
        match std::env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(error) => bail!("{name} is not valid Unicode: {error}"),
        }
    }
    let every = bounded_option(
        "SENTINEL_WORLD_EVERY_HITS",
        env_value("SENTINEL_WORLD_EVERY_HITS")?.as_deref(),
        120,
        1_000_000,
    )?;
    let entity_gate = env_value("SENTINEL_WORLD_ENTITY_NATIVES")?;
    let enabled = match entity_gate.as_deref() {
        None | Some("0") => false,
        Some("1") => true,
        _ => bail!("SENTINEL_WORLD_ENTITY_NATIVES must be unset, 0, or 1"),
    };
    let budget = world_budget(env_value("SENTINEL_WORLD_BUDGET_US")?.as_deref(), enabled)?;
    sentinel_title_tick::vise_native::set_enabled(enabled);
    world_source::install(every, budget)
        .map_err(|error| anyhow::anyhow!("world source install refused: {error:?}"))?;
    if enabled {
        let status = service.enable_vise(world_source::request_heading_probe);
        if status != WorldStatusV1::Ok {
            bail!("VISE service registration failed: {status:?}");
        }
        eprintln!("world-source mode=vise every_hits={every} budget_us={budget} query_version=2");
        return Ok(());
    }
    eprintln!(
        "world-source every_hits={every} budget_us={budget} proven_entity_readers=0 status=Unsupported reason={}",
        world_source::MISSING_ENTITY_PROOF_REASON
    );
    for operation in 1..=8 {
        if let Some(operation) = sentinel_plugin_abi::WorldMutationOperationV1::from_raw(operation)
        {
            eprintln!(
                "world-writer operation={operation:?} status=Unsupported reason={}",
                sentinel_plugin_host::world::live_mutation_refusal_reason(operation)
            );
        }
    }
    Ok(())
}

/// The current V4 record has no missing-field mask. A compact entity cannot
/// supply max_health, kind-specific fields, or the ped's vehicle relationship.
/// Keep that conversion closed until their exact title semantics are proven.
fn records_for_v4(snapshot: &CopiedSnapshot) -> Result<Vec<WorldEntityV1>, String> {
    if let Some(reason) = snapshot.unsupported_reason() {
        return Err(reason.to_owned());
    }
    snapshot
        .to_world_entities()
        .map_err(|error| error.to_string())
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn vise_row(record: &world_source::ViseEntity) -> Option<WorldEntityV1> {
    if !record.readable() {
        return None;
    }
    Some(WorldEntityV1 {
        version: WORLD_VERSION_V2,
        reserved: WORLD_VISE_BASE_FIELDS_V2,
        id: record.kind.into(),
        kind: record.kind.into(),
        position: record.position,
        // Managed snapshots expose degrees. Keep raw radians in NDJSON.
        rotation: record.rotation.map(f32::to_degrees),
        heading: record.heading.to_degrees(),
        health: record.health as f32,
        model_hash: record.model,
        vehicle_speed: record.speed,
        ..WorldEntityV1::default()
    })
}

fn finite(value: Option<f32>) -> String {
    value
        .filter(|x| x.is_finite())
        .map_or_else(|| "null".to_owned(), |x| x.to_string())
}

/// Stamp a record so it can be placed against the run's key times.
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn write_spawn_receipt(
    out: &mut impl Write,
    receipt: sentinel_title_tick::vise_spawn::SpawnReceipt,
) -> std::io::Result<()> {
    let player = receipt.player;
    let entity = receipt.entity;
    let delete_status = receipt
        .delete
        .map_or_else(|| "null".to_owned(), |delete| (delete.status as i32).to_string());
    let failure_json = |failure: Option<SpawnFailure>| {
        failure.map_or_else(
            || "null".to_owned(),
            |failure| json_string(&format!("{failure:?}")),
        )
    };
    write!(
        out,
        "{{\"kind\":\"vise_spawn\",\"ticket\":{},\"spawn_kind\":{},\"requested_model\":\"{:016X}\",\"requested_position\":[{},{},{}],\"requested_heading_radians\":{},\"status\":{},\"failure\":{},\"may_have_started\":{},\"retained\":{},\"player_handle_lo\":{},\"player_handle_hi\":{},\"player_position\":{},\"player_heading_radians\":{},\"entity_handle_lo\":{},\"entity_handle_hi\":{},\"entity_position\":{},\"entity_heading_radians\":{},\"health\":{},\"entity_model\":{},\"delete_status\":{},\"delete\":",
        receipt.ticket.get(),
        json_string(&format!("{:?}", receipt.kind)),
        receipt.requested_model,
        finite(Some(receipt.requested_position[0])),
        finite(Some(receipt.requested_position[1])),
        finite(Some(receipt.requested_position[2])),
        finite(Some(receipt.requested_heading_radians)),
        receipt.status as i32,
        failure_json(receipt.failure),
        receipt.may_have_started,
        receipt.retained,
        player.map_or_else(|| "null".to_owned(), |p| format!("\"{:016X}\"", p.handle[0])),
        player.map_or_else(|| "null".to_owned(), |p| format!("\"{:016X}\"", p.handle[1])),
        player.map_or_else(|| "null".to_owned(), |p| format!(
            "[{},{},{}]",
            finite(Some(p.position[0])),
            finite(Some(p.position[1])),
            finite(Some(p.position[2]))
        )),
        player.map_or_else(|| "null".to_owned(), |p| finite(Some(p.heading_radians))),
        entity.map_or_else(|| "null".to_owned(), |e| format!("\"{:016X}\"", e.handle[0])),
        entity.map_or_else(|| "null".to_owned(), |e| format!("\"{:016X}\"", e.handle[1])),
        entity.map_or_else(|| "null".to_owned(), |e| format!(
            "[{},{},{}]",
            finite(Some(e.position[0])),
            finite(Some(e.position[1])),
            finite(Some(e.position[2]))
        )),
        entity.map_or_else(|| "null".to_owned(), |e| finite(Some(e.heading_radians))),
        entity.map_or_else(|| "null".to_owned(), |e| e.health.to_string()),
        entity.map_or_else(|| "null".to_owned(), |e| format!("\"{:016X}\"", e.model)),
        delete_status,
    )?;
    if let Some(delete) = receipt.delete {
        // The transaction records EntityMissing on a delete after confirming absence before native entry.
        let confirmed_disappearance = delete.status == WorldStatusV1::Ok
            || (delete.status == WorldStatusV1::NotFound
                && delete.failure == Some(SpawnFailure::EntityMissing)
                && !delete.may_have_started
                && !delete.retained);
        write!(
            out,
            "{{\"status\":{},\"failure\":{},\"may_have_started\":{},\"retained\":{},\"confirmed_disappearance\":{}}}",
            delete.status as i32,
            failure_json(delete.failure),
            delete.may_have_started,
            delete.retained,
            confirmed_disappearance,
        )?;
    } else {
        write!(out, "null")?;
    }
    // Key-time stamps: a reader can line these up with frames and clocks.
    writeln!(
        out,
        ",\"timestamp_unix_ms\":{},\"frame\":{}}}",
        unix_ms(),
        sentinel_gpu::frame::current()
    )
}

pub(crate) fn ingest_available(
    service: &WorldService,
    spawn: Option<&SpawnService>,
    out: &mut impl Write,
) -> std::io::Result<()> {
    sentinel_title_tick::vise_native::write_fault(out)?;
    if let Some(traces) = world_source::installed_source().and_then(|source| source.take_spawn_traces()) {
        for t in traces.into_iter().flatten() {
            let micros = |v: Option<u64>| v.map_or_else(|| "null".to_owned(), |n| n.to_string());
            let checked = |value| match value { Some(true) => "true", Some(false) => "false", None => "null" };
            let failure = t.owner_failure.map_or_else(|| "null".to_owned(), |name| format!("\"{name}\""));
            let step = |s: Option<&str>| s.map_or_else(|| "null".to_owned(), |s| format!("\"{s}\""));
            writeln!(out, "{{\"kind\":\"spawn_step\",\"index\":{},\"qpc\":{},\"pending_ticket\":{},\"remaining_ms\":{},\"previous_frame\":{},\"frame\":{},\"before\":{},\"after\":{}}}",
                t.index, t.qpc, t.pending_ticket, micros(t.remaining_ms.map(u64::from)), micros(t.previous_frame.map(u64::from)),
                micros(t.frame.map(u64::from)), step(t.step_before), step(t.step_after))?;
            writeln!(out, "{{\"kind\":\"vise_spawn_hit\",\"index\":{},\"qpc\":{},\"delta_us\":{},\"work_us\":{},\"calls\":{},\"ticket\":{},\"paired_ticket\":{},\"requests\":{},\"creator_entered\":{},\"stalled\":{},\"owner_ready\":{},\"collector_ready\":{},\"owner_failure\":{},\"word_344\":{},\"script_id\":{},\"owner_us\":{},\"collector_us\":{}}}",
                t.index, t.qpc, micros(t.delta_us), micros(t.work_us), t.calls, t.ticket, t.paired_ticket, t.requests, t.creator_entered,
                t.stalled, checked(t.owner_ready), checked(t.collector_ready), failure,
                micros(t.thread_sample.map(|v| u64::from(v.0))), micros(t.thread_sample.map(|v| u64::from(v.1))),
                micros(t.owner_us.map(u64::from)), micros(t.collector_us.map(u64::from)))?;
        }
        out.flush()?;
    }
    if let Some((evidence, records, counts)) = world_source::installed_source().and_then(|source| source.take_observation_batch()) {
        for (ticket, c) in counts.into_iter().flatten() {
            writeln!(out, "{{\"kind\":\"spawn_callback_totals\",\"ticket\":{ticket},\"arrivals\":{},\"omitted\":{},\"stalled\":{},\"state5\":{},\"state6\":{},\"state_other\":{},\"owner_other\":{},\"collector\":{},\"selected\":{},\"skipped\":{},\"expired\":{},\"overflow\":{}}}",
                c.arrivals, c.omitted, c.stalled, c.state5, c.state6, c.state_other, c.owner_other,
                c.collector, c.selected, c.skipped, c.expired, c.overflow)?;
        }
        for (receipt, records) in evidence.into_iter().zip(records) {
            if let Some(r) = receipt.filter(|r| r.delete.is_none()) {
                write_spawn_receipt(out, r)?;
            }
            if let Some(records) = records {
                records.write(out, "live")?;
            }
            if let Some(r) = receipt.filter(|r| r.delete.is_some()) {
                write_spawn_receipt(out, r)?;
            }
        }
        out.flush()?;
    }
    if let Some(probe) = world_source::installed_source().and_then(|s| s.take_heading_probe()) {
        for call in &probe.calls[..probe.call_count] {
            writeln!(out, "{{\"kind\":\"vise_heading_native\",\"native\":\"{:?}\",\"status\":\"{:?}\",\"elapsed_us\":{}}}",
                call.native, call.status, call.elapsed_us.map_or_else(|| "null".into(), |v| v.to_string()))?;
        }
        writeln!(
            out,
            "{{\"kind\":\"vise_mutation\",\"operation\":\"player_heading_radians\",\"original\":{},\"target\":{},\"after_set\":{},\"after_restore\":{},\"mutation\":\"{:?}\",\"restore\":\"{:?}\",\"status\":{},\"failure\":\"{:?}\",\"budget_exceeded\":{},\"clock_unavailable\":{}}}",
            finite(probe.original),
            finite(probe.target),
            finite(probe.after_set),
            finite(probe.after_restore),
            probe.mutation,
            probe.restore,
            probe.status() as i32,
            probe.failure,
            probe.budget_exceeded,
            probe.clock_unavailable
        )?;
        out.flush()?;
    }
    if let Some(page) = world_source::installed_source().and_then(|s| s.take_vise_capture()) {
        let valid = !page.budget_exceeded
            && !page.clock_unavailable
            && page.last_status == sentinel_title_tick::vise_native::Status::Ok;
        let available = if valid { page.available } else { [false; 3] };
        let rows: Vec<_> = page
            .records
            .iter()
            .take(page.count as usize)
            .filter(|r| valid && available[r.kind as usize - 1])
            .filter_map(vise_row)
            .collect();
        let status = if page.budget_exceeded && !page.clock_unavailable {
            service.refuse_vise_budget()
        } else {
            service.publish_vise(rows, available)
        };
        let counts = page.write_summary(out, status)?;
        #[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
        writeln!(
            out,
            "{{\"kind\":\"vise_object\",\"status\":\"{:?}\",\"steps\":{}}}",
            page.object_status, page.object_steps
        )?;
        for call in page.calls.iter().take(page.call_count as usize) {
            writeln!(
                out,
                "{{\"kind\":\"vise_native\",\"native\":\"{:?}\",\"status\":\"{:?}\",\"return_lo\":\"{:016X}\",\"return_hi\":\"{:016X}\",\"elapsed_us\":{}}}",
                call.native, call.status, call.ret[0], call.ret[1],
                call.elapsed_us.map_or_else(|| "null".into(), |v| v.to_string())
            )?;
        }
        writeln!(
            out,
            "{{\"kind\":\"vise_budget\",\"exceeded\":{},\"clock_unavailable\":{},\"call_count\":{},\"preamble_us\":{},\"fields_us\":{}}}",
            page.budget_exceeded, page.clock_unavailable, page.call_count, page.preamble_us, page.fields_us
        )?;
        writeln!(
            out,
            "{{\"kind\":\"vise_world\",\"hit_sequence\":{},\"attempts\":{},\"ped_count\":{},\"vehicle_count\":{},\"object_count\":{},\"last_native\":\"{:?}\",\"native_status\":\"{:?}\",\"return_lo\":\"{:016X}\",\"return_hi\":\"{:016X}\",\"engine_health\":{},\"world_service_status\":{},\"object_scope\":\"owned pre-delete snapshot or nearest catalog prop within 80\"}}",
            page.hit_sequence,
            page.attempts,
            counts[0],
            counts[1],
            counts[2],
            page.last_native,
            page.last_status,
            page.last_return[0],
            page.last_return[1],
            finite(page.engine_health),
            status as i32
        )?;
        for record in page.records.iter().take(page.count as usize) {
            // Encode non-finite fields as null; exact raw native returns remain
            // in the terminal record rather than producing invalid JSON.
            let known = |field| record.known & field != 0;
            let vec3 = |field, v: [f32; 3]| {
                if known(field) {
                    format!(
                        "[{},{},{}]",
                        finite(Some(v[0])),
                        finite(Some(v[1])),
                        finite(Some(v[2]))
                    )
                } else {
                    "null".to_string()
                }
            };
            writeln!(
                out,
                "{{\"kind\":\"vise_entity\",\"entity_kind\":{},\"handle_lo\":\"{:016X}\",\"handle_hi\":\"{:016X}\",\"known\":{},\"position\":{},\"rotation\":{},\"heading\":{},\"health\":{},\"model\":{},\"speed\":{}}}",
                record.kind,
                record.handle[0],
                record.handle[1],
                record.known,
                vec3(world_source::FIELD_POSITION, record.position),
                vec3(world_source::FIELD_ROTATION, record.rotation),
                finite(known(world_source::FIELD_HEADING).then_some(record.heading)),
                if known(world_source::FIELD_HEALTH) {
                    record.health.to_string()
                } else {
                    "null".to_owned()
                },
                if known(world_source::FIELD_MODEL) {
                    format!("\"{:016X}\"", record.model)
                } else {
                    "null".to_owned()
                },
                finite(record.speed_known.then_some(record.speed))
            )?;
        }
        if valid && status == WorldStatusV1::Ok && page.snapshot_refusal_reason.is_none() {
            if available[0] && let Some(spawn) = spawn {
                // Only the player is sampled by the current native ped capture.
                spawn.write_persistence_page(out, "live", page.hit_sequence,
                    &page.records[..page.count as usize], false)?;
            }
            sentinel_title_tick::vise_spawn::write_nearby(
                out, "live", page.hit_sequence, 80.0,
                &page.records[..page.count as usize], available,
            )?;
        }
        out.flush()?;
    }
    let Some(snapshot) = world_source::take_snapshot() else {
        return Ok(());
    };
    let (status, reason) = match records_for_v4(&snapshot) {
        Ok(records) => (
            service.replace_live_snapshot(snapshot.sequence, records),
            "copied_snapshot".to_owned(),
        ),
        Err(reason) => (WorldStatusV1::Unsupported, reason),
    };
    writeln!(
        out,
        "{{\"kind\":\"world_source\",\"sequence\":{},\"hit_sequence\":{},\"source_epoch\":{},\"outcome\":\"{:?}\",\"status\":{},\"copied_entities\":{},\"missing_mask\":{},\"reason\":{},\"live_entity_claim\":false}}",
        snapshot.sequence,
        snapshot.hit_sequence,
        snapshot.epoch,
        snapshot.outcome,
        status as i32,
        snapshot.records.len(),
        snapshot.missing_fields,
        json_string(&reason)
    )?;
    out.flush()
}

/// Publishes new player samples to the host after writing them to the log.
#[derive(Default)]
pub(crate) struct SpawnEvidence {
    player_sequence: u64,
    player_error: Option<WorldStatusV1>,
    tickets: Vec<(u64, u64, i32, i32, u32)>,
    ped_observation: ped_observation::PedObservation,
}

impl SpawnEvidence {
    fn new_player_sample(&self, sample: &world_source::SpawnPlayerSample) -> bool {
        // Retirement invalidates the last result without advancing the sampler.
        sample.sequence != self.player_sequence || sample.result.err() != self.player_error
    }

    fn record_player_sample(&mut self, sample: &world_source::SpawnPlayerSample) {
        self.player_sequence = sample.sequence;
        self.player_error = sample.result.err();
    }

    pub(crate) fn export(&mut self, service: &SpawnService, log: &mut File, counters: (u64, u64, u64)) -> std::io::Result<()> {
        let frame = sentinel_gpu::frame::current();
        service.write_persistence_closes(log, "live")?;
        // Receipt, title ticket and owner come from one nonblocking snapshot,
        // so a row and its owner share the same epoch.
        if let Some(snapshot) = service.mailbox_snapshot_with_owners() {
            for (receipt, native, owner) in &snapshot {
                let (receipt, native, owner) = (*receipt, (*native).map_or(0, |t| t.get()), *owner);
                let id = receipt.ticket;
                // Every pass reports the current row, so an update that starts
                // a deletion or changes an identity can end an observation
                // that is already in flight.
                self.ped_observation.note(&receipt, native, owner, frame);
                let row = (id, native, receipt.status, receipt.delete_status, receipt.flags);
                if self.tickets.contains(&row) { continue; }
                self.tickets.retain(|previous| previous.0 != id);
                self.tickets.push(row);
                writeln!(log, "{{\"kind\":\"spawn_sample\",\"host_ticket\":{id},\"ticket\":{native},\"owned_before_pump\":{},\"owned_after_pump\":{},\"timestamp_unix_ms\":{}}}", counters.0, counters.1, counters.2)?;
                writeln!(log, "{{\"kind\":\"spawn_transport\",\"host_ticket\":{id},\"ticket\":{native},\"status\":{},\"delete_status\":{},\"flags\":{},\"model\":\"{:016X}\",\"owner\":{},\"owner_generation\":{},\"entity_handle_lo\":\"{:016X}\",\"entity_handle_hi\":\"{:016X}\",\"position\":[{},{},{}],\"health\":{},\"timestamp_unix_ms\":{},\"frame\":{}}}",
                    row.2, row.3, row.4, receipt.model, owner.0, owner.1,
                    receipt.handle[0], receipt.handle[1],
                    finite(Some(receipt.position[0])), finite(Some(receipt.position[1])),
                    finite(Some(receipt.position[2])), receipt.health,
                    counters.2, frame)?;
            }
            // A busy mailbox is no evidence that a sighted ticket was reaped.
            if let Some(ticket) = self.ped_observation.active_ticket() {
                let present = snapshot.iter().any(|(receipt, _, _)| receipt.ticket == ticket);
                self.ped_observation.presence(present);
            }
        }
        log.flush()?;
        // One independent later-frame readback of the ped the mailbox reports
        // as created. Nonblocking copies only; bounded and terminal.
        self.ped_observation.step(frame, unix_ms(), &mut *log)?;
        log.flush()?;
        let Some(observation) = world_source::copy_spawn_player_sample()
            .filter(|sample| self.new_player_sample(sample))
        else {
            return Ok(());
        };
        let sample = observation.result;
        let age = observation.sampled_at.elapsed().as_millis();
        // Stamp the sample so a reader can place it against other evidence.
        let sampled_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis().saturating_sub(age as u128));
        let status = sample.as_ref().err().copied().unwrap_or(WorldStatusV1::Ok) as i32;
        write!(log, "{{\"kind\":\"native_spawn_player\",\"status\":{status},\"player\":")?;
        write_spawn_entity(log, sample.ok())?;
        writeln!(log, ",\"frame\":{frame},\"source_sequence\":{},\"sample_age_ms\":{},\"sampled_at_utc_ms\":{}}}", observation.sequence, age, sampled_at_ms)?;
        log.sync_data()?;
        self.record_player_sample(&observation);
        let readback = sample.map(|entity| SpawnReadback {
            handle: entity.handle,
            position: entity.position,
            health: entity.health,
            model: entity.model,
            heading_degrees: entity.heading_radians.to_degrees(),
        }).map_err(|status| match status {
            WorldStatusV1::NotFound => NativeCallStatus::NotFound,
            WorldStatusV1::LimitExceeded => NativeCallStatus::LimitExceeded,
            WorldStatusV1::Unsupported => NativeCallStatus::Unsupported,
            _ => NativeCallStatus::Fault,
        });
        service.publish_player_observation(observation.sequence, frame, observation.sampled_at, readback);
        Ok(())
    }
}

fn write_spawn_entity(out: &mut impl Write, entity: Option<SpawnEntity>) -> std::io::Result<()> {
    let Some(entity) = entity else { return write!(out, "null") };
    write_spawn_pose(out, entity.handle, entity.position, entity.heading_radians)?;
    write!(out, ",\"health\":{},\"model\":\"{:016X}\"}}", entity.health, entity.model)
}

fn write_spawn_pose(
    out: &mut impl Write,
    [low, high]: [u64; 2],
    [x, y, z]: [f32; 3],
    heading: f32,
) -> std::io::Result<()> {
    write!(out,
        "{{\"handle_lo\":\"{low:016X}\",\"handle_hi\":\"{high:016X}\",\"position\":[{},{},{}],\"heading_radians\":{}",
        finite(Some(x)), finite(Some(y)), finite(Some(z)), finite(Some(heading)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vise_requires_all_base_fields_and_keeps_full_model() {
        let mut record = world_source::ViseEntity {
            kind: 1,
            handle: [7, 23],
            model: 0xACDE_0123_4567_89AB,
            known: world_source::REQUIRED_MASK,
            health: 99,
            ..world_source::ViseEntity::EMPTY
        };
        assert!(vise_row(&record).is_none());
        record.speed_known = true;
        record.heading = std::f32::consts::FRAC_PI_2;
        record.rotation[2] = std::f32::consts::PI;
        let row = vise_row(&record).unwrap();
        assert_eq!((row.heading, row.rotation[2]), (90.0, 180.0));
        assert_eq!(
            (row.version, row.reserved, row.model_hash),
            (2, 1, record.model)
        );
        assert_eq!(row.health, 99.0);
        record.known &= !world_source::FIELD_HEALTH;
        assert!(vise_row(&record).is_none());
        assert_eq!(finite(Some(f32::NAN)), "null");
    }

    #[test]
    fn repeated_failed_samples_do_not_mask_retirement_or_cause_extra_writes() {
        let mut evidence = SpawnEvidence::default();
        let mut sample = world_source::SpawnPlayerSample {
            sequence: 3,
            sampled_at: std::time::Instant::now(),
            result: Err(WorldStatusV1::NotFound),
        };
        assert!(evidence.new_player_sample(&sample));
        evidence.record_player_sample(&sample);
        assert!(!evidence.new_player_sample(&sample));
        sample.result = Err(WorldStatusV1::Fault);
        assert!(evidence.new_player_sample(&sample), "retirement changes a cached result");
        evidence.record_player_sample(&sample);
        assert!(!evidence.new_player_sample(&sample));
        sample.sequence += 1;
        assert!(evidence.new_player_sample(&sample));
    }

    #[test]
    fn spawn_receipt_evidence_preserves_both_handle_words_and_delete_status() {
        let receipt = sentinel_title_tick::vise_spawn::SpawnReceipt {
            ticket: sentinel_title_tick::vise_spawn::SpawnTicket::from_raw(17),
            kind: sentinel_title_tick::vise_spawn::SpawnKind::Vehicle,
            requested_model: 0xFEDC_BA98_7654_3210,
            requested_position: [12.0, 20.0, 30.0],
            requested_heading_radians: 0.5,
            status: WorldStatusV1::Ok,
            failure: None,
            may_have_started: true,
            retained: false,
            player: Some(sentinel_title_tick::vise_spawn::SpawnPlayer {
                handle: [0x1111_2222_3333_4444, 0xAAAA_BBBB_CCCC_DDDD],
                position: [10.0, 20.0, 30.0],
                heading_radians: 0.25,
            }),
            entity: Some(sentinel_title_tick::vise_spawn::SpawnEntity {
                handle: [0xFEDC_BA98_7654_3210, 0x8123_4567_89AB_CDEF],
                position: [12.0, 20.0, 30.0],
                health: 99,
                model: 0xFEDC_BA98_7654_3210,
                heading_radians: 0.5,
            }),
            delete: Some(sentinel_title_tick::vise_spawn::SpawnDeleteReceipt {
                status: WorldStatusV1::Ok,
                failure: None,
                may_have_started: true,
                retained: false,
            }),
        };
        let mut line = Vec::new();
        write_spawn_receipt(&mut line, receipt).unwrap();
        let line = String::from_utf8(line).unwrap();
        assert!(line.contains("\"entity_handle_lo\":\"FEDCBA9876543210\""));
        assert!(line.contains("\"entity_handle_hi\":\"8123456789ABCDEF\""));
        assert!(line.contains("\"delete_status\":0"));
        assert!(line.contains(r#""delete":{"status":0,"failure":null,"may_have_started":true,"retained":false,"confirmed_disappearance":true}"#));
        assert!(line.contains("\"status\":0"));
        assert!(line.contains("\"requested_position\":[12,20,30]"));
        assert!(line.contains("\"requested_heading_radians\":0.5"));
    }

    #[test]
    fn cadence_receipt_preserves_stall_units_and_terminal_reason() {
        use sentinel_title_tick::vise_spawn::{SpawnFailure, SpawnKind, SpawnReceipt, SpawnTicket};
        for (failure, status, expected) in [
            (SpawnFailure::StalledHit { elapsed_us: 500_000 }, WorldStatusV1::StalledHit, "StalledHit { elapsed_us: 500000 }"),
            (SpawnFailure::LaneRetired, WorldStatusV1::Fault, "LaneRetired"),
            (SpawnFailure::DeadlineExpired, WorldStatusV1::LimitExceeded, "DeadlineExpired"),
        ] {
            let mut out = Vec::new();
            write_spawn_receipt(&mut out, SpawnReceipt {
                ticket: SpawnTicket::from_raw(1), kind: SpawnKind::Ped, requested_model: 1,
                requested_position: [0.; 3], requested_heading_radians: 0., status,
                failure: Some(failure), may_have_started: false, retained: false,
                player: None, entity: None, delete: None,
            }).unwrap();
            let line = String::from_utf8(out).unwrap();
            assert!(line.contains(&format!(r#""failure":"{expected}","may_have_started":false"#)));
        }
    }

    #[test]
    fn spawn_receipt_evidence_quotes_spawn_and_delete_failures() {
        use sentinel_title_tick::vise_native::{Native, Status};
        use sentinel_title_tick::vise_spawn::{
            SpawnDeleteReceipt, SpawnFailure, SpawnKind, SpawnReceipt, SpawnTicket,
        };

        let receipt = SpawnReceipt {
            ticket: SpawnTicket::from_raw(19),
            kind: SpawnKind::Vehicle,
            requested_model: 1,
            requested_position: [0.0; 3],
            requested_heading_radians: 0.0,
            status: WorldStatusV1::BadState,
            failure: Some(SpawnFailure::Cancelled),
            may_have_started: true,
            retained: true,
            player: None,
            entity: None,
            delete: Some(SpawnDeleteReceipt {
                status: WorldStatusV1::Fault,
                failure: Some(SpawnFailure::Native {
                    native: Native::DeleteVehicle,
                    status: Status::Faulted,
                }),
                may_have_started: true,
                retained: true,
            }),
        };

        let mut line = Vec::new();
        write_spawn_receipt(&mut line, receipt).unwrap();
        let line = String::from_utf8(line).unwrap();
        assert!(line.contains(r#""failure":"Cancelled""#), "{line}");
        assert!(
            line.contains(concat!(
                r#""delete":{"status":-5,"failure":"Native { native: DeleteVehicle, status: Faulted }","#,
                r#""may_have_started":true,"retained":true,"confirmed_disappearance":false}"#,
            )),
            "{line}"
        );
    }

    #[test]
    fn spawn_receipt_evidence_confirms_only_proven_pre_entry_absence() {
        use sentinel_title_tick::vise_spawn::{
            SpawnDeleteReceipt, SpawnFailure, SpawnKind, SpawnReceipt, SpawnTicket,
        };

        for (failure, may_have_started, retained, confirmed) in [
            (SpawnFailure::EntityMissing, false, false, true),
            (SpawnFailure::PlayerUnavailable, false, false, false),
            (SpawnFailure::EntityMissing, true, false, false),
            (SpawnFailure::EntityMissing, false, true, false),
        ] {
            let receipt = SpawnReceipt {
                ticket: SpawnTicket::from_raw(20),
                kind: SpawnKind::Vehicle,
                requested_model: 1,
                requested_position: [0.0; 3],
                requested_heading_radians: 0.0,
                status: WorldStatusV1::Ok,
                failure: None,
                may_have_started: true,
                retained: !confirmed,
                player: None,
                entity: Some(SpawnEntity {
                    handle: [1, 2],
                    position: [0.0; 3],
                    health: 99,
                    model: 1,
                    heading_radians: 0.0,
                }),
                delete: Some(SpawnDeleteReceipt {
                    status: WorldStatusV1::NotFound,
                    failure: Some(failure),
                    may_have_started,
                    retained,
                }),
            };

            let mut line = Vec::new();
            write_spawn_receipt(&mut line, receipt).unwrap();
            let line = String::from_utf8(line).unwrap();
            assert!(line.contains(r#""delete_status":-2"#), "{line}");
            assert!(
                line.contains(&format!(
                    r#""may_have_started":{may_have_started},"retained":{retained},"confirmed_disappearance":{confirmed}"#,
                )),
                "{line}"
            );
        }
    }

    #[test]
    fn spawn_receipt_evidence_encodes_nonfinite_player_values_as_null() {
        let receipt = sentinel_title_tick::vise_spawn::SpawnReceipt {
            ticket: sentinel_title_tick::vise_spawn::SpawnTicket::from_raw(18),
            kind: sentinel_title_tick::vise_spawn::SpawnKind::Ped,
            requested_model: 1,
            requested_position: [f32::NAN, 2.0, f32::INFINITY],
            requested_heading_radians: f32::NEG_INFINITY,
            status: WorldStatusV1::Fault,
            failure: Some(sentinel_title_tick::vise_spawn::SpawnFailure::InvalidPlacement),
            may_have_started: false,
            retained: false,
            player: Some(sentinel_title_tick::vise_spawn::SpawnPlayer {
                handle: [1, 2],
                position: [f32::NAN, 2.0, f32::INFINITY],
                heading_radians: f32::NEG_INFINITY,
            }),
            entity: None,
            delete: None,
        };
        let mut line = Vec::new();
        write_spawn_receipt(&mut line, receipt).unwrap();
        let line = String::from_utf8(line).unwrap();
        assert!(line.contains("\"player_position\":[null,2,null]"));
        assert!(line.contains("\"player_heading_radians\":null"));
        assert!(line.contains("\"requested_position\":[null,2,null]"));
        assert!(line.contains("\"requested_heading_radians\":null"));
        assert!(!line.contains("NaN"));
        assert!(!line.contains("Infinity"));
    }

    #[test]
    fn world_budget_options_reject_unbounded_and_ambiguous_values() {
        assert!(world_budget(Some("16000"), false).is_err());
        assert!(world_budget(Some("16001"), true).is_err());
        let configured = world_budget(Some("16000"), true).unwrap();
        assert!(configured >= 24 * 641);
        assert_eq!(world_budget(None, true).unwrap(), 500);
        assert_eq!(bounded_option("test", None, 120, 1000).unwrap(), 120);
        assert_eq!(bounded_option("test", Some("1"), 120, 1000).unwrap(), 1);
        for value in ["0", "1001", "-1", "+1", "01", " 1", "1 ", "", "NaN"] {
            assert!(
                bounded_option("test", Some(value), 120, 1000).is_err(),
                "{value}"
            );
        }
        assert_eq!(
            json_string("field \"max_health\" \\\n\u{1}"),
            r#""field \"max_health\" \\\n\u0001""#,
        );
    }

    #[test]
    fn spawn_player_evidence_keeps_both_handle_cells_health_and_model() {
        let entity = SpawnEntity {
            handle: [0x8037_8E08_930A_D740, 0x0002_0001_6B1E_96DE],
            position: [4.0, 8.0, 9.0],
            heading_radians: 0.5,
            health: 250,
            model: 0xFEDC_BA98_7654_3210,
        };
        let mut bytes = Vec::new();
        write_spawn_entity(&mut bytes, Some(entity)).unwrap();
        let record = String::from_utf8(bytes).unwrap();
        assert_eq!(
            record,
            "{\"handle_lo\":\"80378E08930AD740\",\"handle_hi\":\"000200016B1E96DE\",\"position\":[4,8,9],\"heading_radians\":0.5,\"health\":250,\"model\":\"FEDCBA9876543210\"}"
        );
        let mut bytes = Vec::new();
        write_spawn_entity(&mut bytes, None).unwrap();
        assert_eq!(bytes, b"null");
    }

    #[test]
    fn partial_and_compact_only_records_never_publish_missing_v4_fields_as_zero() {
        let mut snapshot = CopiedSnapshot {
            outcome: world_source::SnapshotOutcome::Partial,
            sequence: 1,
            hit_sequence: 1,
            epoch: 1,
            missing_fields: world_source::REQUIRED_MASK,
            player_ped: None,
            player_index: None,
            records: vec![world_source::CompactEntity::EMPTY],
        };
        assert!(records_for_v4(&snapshot).is_err());
        snapshot.outcome = world_source::SnapshotOutcome::Complete;
        snapshot.missing_fields = 0;
        snapshot.records[0].known = world_source::REQUIRED_MASK;
        snapshot.records[0].id = 1;
        snapshot.records[0].kind = 3;
        assert!(
            records_for_v4(&snapshot)
                .unwrap_err()
                .contains("max_health")
        );
    }
}
