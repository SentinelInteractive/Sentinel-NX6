use super::*;

#[test]
fn ownership_historical_ticket_replay_does_not_invent_cleanup_authority() {
    let trace = include_str!("../../../../managed/tests/fixtures/night-ownership-history.ndjson");
    let lines: Vec<_> = trace.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("\"failure\":\"LaneRetired\",\"may_have_started\":false,\"retained\":false"));
    assert!(lines[0].contains("\"entity_handle_lo\":null,\"entity_handle_hi\":null"));
    let fields: std::collections::HashMap<_, _> = lines[1].trim_matches(['{', '}'])
        .split(',').map(|field| field.split_once(':').unwrap()).collect();
    let native_ticket = fields["\"ticket\""].parse::<u64>().unwrap();
    let historical_host_ticket = fields["\"host_ticket\""].parse::<u64>().unwrap();
    let model = u64::from_str_radix(fields["\"model\""].trim_matches('"'), 16).unwrap();
    let status_raw = fields["\"status\""].parse::<i32>().unwrap();
    assert_eq!(status_raw, Status::Fault as i32);
    let status = Status::Fault;
    let flags = fields["\"flags\""].parse::<u32>().unwrap();
    assert_eq!((native_ticket, historical_host_ticket, flags), (1, 9_223_372_036_854_775_811, 0));
    assert_eq!(status, Status::Fault);
    let fixture = Fixture::new();
    let owner = fixture.open();
    let accepted = fixture.service.submit(owner, SpawnRequestV1 { kind: 1, model, ..request() }).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(BackendReceipt {
        kind: 1, model, spawn: progress(status, false, false), entity: None, delete: None, pending: false,
    });
    fixture.service.advance(now);
    let result = fixture.poll(&owner, accepted.ticket);
    assert_eq!((result.status, result.flags, result.handle), (status as i32, flags, [0, 0]));
    fixture.service.close(owner).unwrap();
    assert!(fixture.service.mailbox_snapshot().unwrap().is_empty());
    assert!(fixture.backend.0.lock().unwrap().deletes.is_empty());
    println!("OWNERSHIP_REPLAY native_ticket={native_ticket} historical_host_ticket={historical_host_ticket} status=-5 flags=0 delete_calls=0 live=false");
}

#[test]
fn ownership_cancel_late_failure_and_retirement_keep_unknown_until_close() {
    for started in [false, true] {
        for retained in [false, true] {
            let fixture = Fixture::new();
            let owner = fixture.open();
            let accepted = fixture.service.submit(owner, request()).unwrap();
            let now = Instant::now();
            fixture.service.advance(now);
            let cancelled = fixture.poll_operation(&owner, SPAWN_CANCEL_TICKET, accepted.ticket);
            assert_eq!(cancelled.status, Status::Cancelled as i32);
            assert_eq!(cancelled.flags, SPAWN_RETAINED);
            fixture.backend.0.lock().unwrap().receipt = Some(failed_receipt(
                progress(Status::Fault, started, retained), None, false,
            ));
            fixture.service.advance(now);
            let late = fixture.poll(&owner, accepted.ticket);
            assert_eq!(late.status, cancelled.status);
            assert_eq!(late.flags, SPAWN_RETAINED | if started { SPAWN_MAY_HAVE_STARTED } else { 0 });
            fixture.service.close(owner).unwrap();
            assert_eq!(fixture.service.close(owner), Err(Status::StaleRequest));
            let remaining = fixture.service.mailbox_snapshot().unwrap();
            assert_eq!(remaining.len(), usize::from(retained));
            let mailbox = fixture.backend.0.lock().unwrap();
            assert_eq!(mailbox.submissions.len(), 1);
            assert!(mailbox.deletes.is_empty(), "failure has no owned entity identity");
        }
    }
}

#[test]
fn ownership_close_during_each_transport_stage_drains_late_success_once() {
    for stage in 0..4 {
        let fixture = Fixture::new();
        let owner = fixture.open();
        let accepted = fixture.service.submit(owner, request()).unwrap();
        let now = Instant::now();
        if stage > 0 { fixture.service.advance(now); }
        if stage > 1 {
            fixture.backend.0.lock().unwrap().receipt = Some(ready());
            fixture.service.advance(now);
        }
        if stage > 2 {
            let acquired = fixture.poll(&owner, accepted.ticket);
            assert_eq!(fixture.service.request_delete(owner, acquired.entity, 500), Err(Status::NotReady));
            fixture.service.advance(now);
        }
        fixture.service.close(owner).unwrap();
        assert_eq!(fixture.service.close(owner), Err(Status::StaleRequest));
        if stage == 0 {
            fixture.service.advance(now);
            assert!(fixture.backend.0.lock().unwrap().submissions.is_empty());
        } else {
            let mut late = ready();
            if stage >= 2 {
                late.delete = Some(progress(Status::NotReady, false, false));
                late.pending = true;
            }
            fixture.backend.0.lock().unwrap().receipt = Some(late);
            fixture.service.advance(now);
            fixture.service.advance(now);
            let mut deleted = ready();
            deleted.delete = Some(progress(Status::Ok, true, false));
            fixture.backend.0.lock().unwrap().receipt = Some(deleted);
            for _ in 0..4 { fixture.service.advance(now); }
            assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 1);
        }
        assert!(fixture.service.mailbox_snapshot().unwrap().is_empty(), "stage {stage}");
    }
}

#[test]
fn ownership_reused_handle_does_not_authorize_an_old_generation() {
    let fixture = Fixture::new();
    let first = fixture.open();
    let old = fixture.service.submit(first, request()).unwrap();
    let now = Instant::now();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(ready());
    fixture.service.advance(now);
    let acquired = fixture.poll(&first, old.ticket);
    fixture.service.close(first).unwrap();
    fixture.service.advance(now);
    let mut deleted = ready();
    deleted.delete = Some(progress(Status::Ok, true, false));
    fixture.backend.0.lock().unwrap().receipt = Some(deleted);
    fixture.service.advance(now);
    assert!(fixture.service.mailbox_snapshot().unwrap().is_empty());

    let second = fixture.open();
    let next = fixture.service.submit(second, request()).unwrap();
    fixture.service.advance(now);
    fixture.backend.0.lock().unwrap().receipt = Some(ready());
    fixture.service.advance(now);
    let replacement = fixture.poll(&second, next.ticket);
    assert_eq!(replacement.handle, acquired.handle);
    assert_ne!(second.generation, first.generation);
    assert_ne!(replacement.entity.issuance, acquired.entity.issuance);
    assert_eq!(fixture.service.request_delete(first, acquired.entity, 500), Err(Status::StaleRequest));
    assert_eq!(fixture.service.request_delete(second, acquired.entity, 500), Err(Status::StaleRequest));
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 1);
    assert_eq!(fixture.service.request_delete(second, replacement.entity, 500), Err(Status::NotReady));
    fixture.service.advance(now);
    assert_eq!(fixture.backend.0.lock().unwrap().deletes.len(), 2);
}
