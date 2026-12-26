use super::*;
#[test]
fn persistence_page_rejects_unknown_and_misowned_entities() {
    let f = Fixture::new();
    let owner = f.open();
    let id = f
        .service
        .submit(
            owner,
            SpawnRequestV1 {
                kind: 1,
                ..request()
            },
        )
        .unwrap()
        .ticket;
    f.backend.0.lock().unwrap().receipt = Some(BackendReceipt { kind: 1, ..ready() });
    f.service.pump_mailbox();
    f.service.pump_mailbox();
    let ped = persistence_ped(READBACK);
    let player = persistence_ped(SpawnReadback {
        handle: [8, 9],
        ..READBACK
    });
    let mut output = Vec::new();
    for (generation, rows) in [
        (0, vec![player, ped]),
        (1, vec![player, ped, ped]),
        (
            2,
            vec![player, sentinel_title_tick::world_source::ViseEntity::EMPTY],
        ),
    ] {
        f.service
            .write_persistence_page(&mut output, "mock", generation, &rows, true)
            .unwrap();
    }
    assert!(output.is_empty());
    let other = f.open();
    let entity = f.poll(&owner, id).entity;
    assert!(f.service.request_delete(other, entity, 500).is_err());
    f.service
        .state
        .lock()
        .unwrap()
        .ticket_mut(owner, id)
        .unwrap()
        .receipt
        .entity
        .generation = other.generation;
    f.service
        .write_persistence_page(&mut output, "mock", 3, &[player, ped], true)
        .unwrap();
    assert!(output.is_empty());
}

fn persistence_ped(e: SpawnReadback) -> sentinel_title_tick::world_source::ViseEntity {
    use sentinel_title_tick::world_source::ViseEntity;
    ViseEntity {
        kind: 1,
        known: u16::MAX,
        speed_known: true,
        handle: e.handle,
        model: e.model,
        position: e.position,
        ..ViseEntity::EMPTY
    }
}

#[test]
fn persistence_explicit_delete_and_pre_entry_absence_are_drained_once() {
    for status in [Status::Ok, Status::StaleRequest] {
        let f = Fixture::new();
        let owner = f.open();
        let id = f
            .service
            .submit(
                owner,
                SpawnRequestV1 {
                    kind: 1,
                    ..request()
                },
            )
            .unwrap()
            .ticket;
        let mut receipt = BackendReceipt { kind: 1, ..ready() };
        f.backend.0.lock().unwrap().receipt = Some(receipt);
        f.service.pump_mailbox();
        f.service.pump_mailbox();
        let entity = f.poll(&owner, id).entity;
        assert_eq!(
            f.service.request_delete(owner, entity, 500),
            Err(Status::NotReady)
        );
        f.service.pump_mailbox();
        let mut out = Vec::new();
        f.service
            .write_persistence_closes(&mut out, "mock")
            .unwrap();
        assert!(out.is_empty());
        receipt.delete = Some(progress(status, status == Status::Ok, false));
        f.backend.0.lock().unwrap().receipt = Some(receipt);
        f.service.pump_mailbox();
        for _ in 0..2 {
            f.service
                .write_persistence_closes(&mut out, "mock")
                .unwrap();
        }
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains(r#""reason":"delete""#));
        assert!(text.contains(if status == Status::Ok {
            r#""outcome":"deleted""#
        } else {
            r#""outcome":"absent""#
        }));
    }
}

use std::io::Write;

#[derive(Clone, Default)]
struct PageBackend(Arc<Mutex<Vec<BackendReceipt>>>);
impl SpawnBackend for PageBackend {
    fn submit(&self, request: SpawnRequestV1) -> Result<NonZeroU64, Status> {
        let mut entries = self.0.lock().unwrap();
        let ticket = entries.len() as u64 + 31;
        entries.push(BackendReceipt {
            kind: request.kind,
            model: request.model,
            entity: Some(SpawnReadback {
                handle: [ticket + 100, ticket + 200],
                model: request.model,
                position: [ticket as f32, 24., 30.],
                ..READBACK
            }),
            ..ready()
        });
        Ok(NonZeroU64::new(ticket).unwrap())
    }
    fn poll(&self, ticket: NonZeroU64) -> Result<BackendReceipt, Status> {
        Ok(self.0.lock().unwrap()[ticket.get() as usize - 31])
    }
    fn request_delete(&self, ticket: NonZeroU64, _: u32) -> Result<(), Status> {
        self.0.lock().unwrap()[ticket.get() as usize - 31].delete =
            Some(progress(Status::Ok, true, false));
        Ok(())
    }
}

// Native page and receipt inputs are independent of the host's ownership journal.
fn native_receipt(out: &mut Vec<u8>, ticket: u64, r: BackendReceipt) {
    let e = r.entity.unwrap();
    let deletion = if let Some(d) = r.delete {
        format!(
            r#"{{"status":{},"retained":{},"failure":null,"confirmed_disappearance":{}}}"#,
            d.status as i32,
            d.retained,
            d.status == Status::Ok
        )
    } else {
        "null".into()
    };
    writeln!(out,r#"{{"kind":"vise_spawn","ticket":{ticket},"spawn_kind":"Ped","requested_model":"{:016X}","entity_model":"{:016X}","entity_handle_lo":"{:016X}","entity_handle_hi":"{:016X}","status":{},"failure":null,"may_have_started":{},"retained":{},"delete":{deletion}}}"#,r.model,e.model,e.handle[0],e.handle[1],r.spawn.status as i32,r.spawn.may_have_started,r.spawn.retained).unwrap();
}

#[test]
fn persistence_departure_return_unload_and_interrupted_setup() {
    let backend = PageBackend::default();
    let service = SpawnService::new(backend.clone());
    let mut out = Vec::new();
    let mut owner = service.open().unwrap();
    observe_player(&service, owner, READBACK);
    let player = persistence_ped(READBACK);
    let ambient = persistence_ped(SpawnReadback {
        handle: [8, 9],
        model: 99,
        ..READBACK
    });
    for phase in 0..8 {
        if phase == 1 || phase == 6 {
            if phase == 6 {
                owner = service.open().unwrap();
                observe_player(&service, owner, READBACK);
            }
            for _ in 0..if phase == 1 { 3 } else { 1 } {
                let model = MODEL - backend.0.lock().unwrap().len() as u64 - 1;
                let id = service
                    .submit(
                        owner,
                        SpawnRequestV1 {
                            kind: 1,
                            model,
                            ..request()
                        },
                    )
                    .unwrap()
                    .ticket;
                service.pump_mailbox();
                service.pump_mailbox();
                let entries = backend.0.lock().unwrap();
                let ticket = entries.len() as u64 + 30;
                native_receipt(&mut out, ticket, *entries.last().unwrap());
                writeln!(out,r#"{{"kind":"mock_issuance","ticket":{ticket},"host_ticket":{id},"owner":{},"owner_generation":{}}}"#,owner.id,owner.generation).unwrap();
            }
        }
        if phase == 5 || phase == 7 {
            if phase == 7 {
                service
                    .submit(
                        owner,
                        SpawnRequestV1 {
                            kind: 1,
                            ..request()
                        },
                    )
                    .unwrap();
            }
            service.close(owner).unwrap();
            for index in if phase == 5 { 0..3 } else { 3..4 } {
                service.pump_mailbox();
                service.pump_mailbox();
                let r = backend.0.lock().unwrap()[index];
                assert!(r.delete.is_some());
                native_receipt(&mut out, index as u64 + 31, r);
                service.write_persistence_closes(&mut out, "mock").unwrap();
            }
        }
        let mut rows = vec![player, ambient];
        if phase == 2 {
            rows[0].position[0] += 350.;
        } else {
            for r in backend
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.delete.is_none())
            {
                rows.push(persistence_ped(r.entity.unwrap()));
            }
        }
        if phase == 4 {
            rows[2].position[0] += 2.;
            let e = rows[2];
            writeln!(out,r#"{{"kind":"vise_spawn_move","status":0,"ticket":31,"target_position":{:?},"entity_handle_lo":"{:016X}","entity_handle_hi":"{:016X}"}}"#,e.position,e.handle[0],e.handle[1]).unwrap();
        }
        let generation = 101 + phase * 7;
        writeln!(out,r#"{{"kind":"vise_world","hit_sequence":{generation},"native_status":"Ok","world_service_status":0,"ped_count":{}}}"#,rows.len()).unwrap();
        for e in &rows {
            writeln!(out,r#"{{"kind":"vise_entity","entity_kind":{},"handle_lo":"{:016X}","handle_hi":"{:016X}","model":"{:016X}","position":{:?}}}"#,e.kind,e.handle[0],e.handle[1],e.model,e.position).unwrap();
        }
        service
            .write_persistence_page(&mut out, "mock", generation, &rows, true)
            .unwrap();
    }
    let text = String::from_utf8(out).unwrap();
    for (kind, count) in [
        ("persistence_query", 8),
        ("persistence_owned", 13),
        ("persistence_close", 4),
    ] {
        assert_eq!(text.matches(kind).count(), count);
    }
    assert_eq!(text.matches(r#""reason":"unload""#).count(), 3);
    assert_eq!(text.matches(r#""reason":"interrupted_setup""#).count(), 1);
    if let Some(path) = std::env::var_os("PERSISTENCE_MOCK_OUTPUT") {
        std::fs::write(path, text).unwrap();
    }
}
