//! Tests 1-6 and 9 from `rph-integration/t3-native-on-tick-plan.md`:
//! signature/target, sign-extension, lease/TLS admission, the
//! experiment-global one-shot permit, and post-call TLS/canary audit.
//! Mocks are safe Rust closures only; invocation pointers and the fake
//! script-context token are compared (null/equality), never dereferenced.

use super::*;
use std::cell::Cell;
use std::thread::{self, ThreadId};
use std::time::Duration;

#[test]
fn t3_native_rdx_context_is_distinct_from_tls_wrapper_object() {
    let (experiment, mut env, _clock) = fixture();
    env.observed.tls.as_mut().unwrap().plus_1478 = 0x1478_0000_0000_0007;
    let live = Cell::new(true);
    let lease = env.lease(&live);
    let mut request = Request::getter();
    assert_ne!(lease.tls.plus_1478, lease.binding.script_context);
    assert_eq!(
        invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            assert_eq!(call.script_context_rdx as u64, 0x5C12_0000_0000_0007);
            write_low(call, env);
        }),
        NativeCallStatus::Ok
    );
    assert!(request.started);
    assert_eq!(experiment.snapshot().native_entries, 1);
}

fn assert_duplicate(
    experiment: &Experiment,
    request: &Request,
    calls: usize,
    permit: Permit,
    native_entries: u64,
) {
    assert_eq!(request.status, NativeCallStatus::Duplicate);
    assert!(!request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls, 0);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, permit);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, native_entries);
    if permit == Permit::FaultedOrUnknown {
        // Faulted debt is retained: native debt tracks entries (1 after an
        // entered fault, 0 after a post-commit fault with no entry), while
        // source/callback debt is 1 in both cases and nothing is released.
        assert_eq!(snapshot.active_native, native_entries as usize);
        assert_eq!(snapshot.active_source, 1);
        assert_eq!(snapshot.active_callback, 1);
        assert!(snapshot.storage_retained);
        assert!(snapshot.root_retained);
        assert_eq!(snapshot.release_commits, 0);
        assert_eq!(snapshot.completions, 0);
    } else {
        assert_eq!(permit, Permit::FinishedClean);
        assert_eq!(snapshot.active_native, 0);
    }
}

fn assert_fault_after_entry(experiment: &Experiment, request: &Request, calls: usize) {
    assert_eq!(request.status, NativeCallStatus::Fault);
    assert!(request.started);
    assert_eq!(request.returns, PAYLOAD_CANARIES);
    assert_eq!(calls, 1);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    // Retained fault debt: never cleaned up by the fault itself.
    assert_eq!(snapshot.active_source, 1);
    assert_eq!(snapshot.active_callback, 1);
    assert_eq!(snapshot.active_native, 1);
    assert!(snapshot.storage_retained);
    assert!(snapshot.root_retained);
    assert_eq!(snapshot.release_commits, 0);
    assert_eq!(snapshot.completions, 0);
}

#[test]
fn t3_scalar_getter_signature_and_target_are_fixed() {
    // Success: the mock observes exactly the fixed private action.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let mut seen_rva = 0u64;
        let mut seen_target = 0u64;
        let mut seen_global = 0u64;
        let mut seen_rdx = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            seen_rva = call.target_rva;
            seen_target = call.target;
            seen_global = call.global_address;
            seen_rdx = call.script_context_rdx as usize;
            assert_eq!(call.target_rva, GETTER_RVA);
            assert_eq!(call.target_rva, 0x03E8_5810);
            assert_eq!(call.target, BASE + GETTER_RVA);
            assert_ne!(call.target, 0x0000_0001_43E8_5810);
            assert_eq!(call.global_address, BASE + GLOBAL_RVA);
            assert_eq!(call.global_address, BASE + 0x0ABB_EF40);
            assert!(call.native_ctx.args.is_null());
            assert_eq!(call.native_ctx.arg_count, 0);
            assert_eq!(call.native_ctx.ret_count, 1);
            assert!(!call.native_ctx.ret.is_null());
            assert_eq!(call.native_ctx.ret, call.returns.value.as_mut_ptr());
            assert!(!call.script_context_rdx.is_null());
            assert_eq!(
                call.script_context_rdx as usize,
                env.observed.binding.script_context as usize
            );
            assert_eq!(call.returns.left, LEFT_CANARY);
            assert_eq!(call.returns.value[0], RET_SENTINEL);
            assert_eq!(call.returns.right, RIGHT_CANARY);
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert_eq!(request.status, NativeCallStatus::Ok);
        assert!(request.started);
        assert_eq!(request.action, Action::ScalarGetter);
        assert_eq!(request.argument_count, 0);
        assert_eq!(request.return_count, 1);
        assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
        assert!(request.returns[1..].iter().all(|&slot| slot == 0));
        assert_eq!(calls, 1);
        assert_eq!(seen_rva, GETTER_RVA);
        assert_eq!(seen_target, BASE + GETTER_RVA);
        assert_eq!(seen_global, BASE + GLOBAL_RVA);
        assert_eq!(seen_rdx, 0x5C12_0000_0000_0007usize);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.commitments, 1);
        assert_eq!(snapshot.native_entries, 1);
        assert_eq!(snapshot.normal_returns, 1);
        assert_eq!(snapshot.active_native, 0);
    }

    // Unknown operation is not a callable shape.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        request.action = Action::Unknown;
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::InvalidArgument);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::InvalidArgument,
        );
    }

    // A caller RVA field is rejected even when it names the fixed RVA.
    for raw_rva in [GETTER_RVA, 0x0318_2920] {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        request.action = Action::RawRva(raw_rva);
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::InvalidArgument);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::InvalidArgument,
        );
    }

    // A caller-supplied context token is never accepted.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        request.action = Action::CallerContext(0x5C12_0000_0000_0007);
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::InvalidArgument);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::InvalidArgument,
        );
    }

    // Fixed 0/1 counts: 1 argument and 0 or 2 returns are BadSignature.
    for (argument_count, return_count) in [(1, 1), (0, 0), (0, 2)] {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        request.argument_count = argument_count;
        request.return_count = return_count;
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::BadSignature);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::BadSignature);
    }

    // Wrong original-image identity.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.original_sha256 = TitleSha256::from_bytes([0u8; 32]);
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::BuildMismatch);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::BuildMismatch,
        );
    }

    // Mapped-original identity differing from the original identity.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.mapped_original_sha256 = TitleSha256::from_bytes([0u8; 32]);
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::BuildMismatch);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::BuildMismatch,
        );
    }

    // Site identity does not match the claimed target site.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        env.observed.site_matches = false;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::BuildMismatch);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::BuildMismatch,
        );
    }

    // A relocated/wrong title base is not the designated base.
    for title_base in [BASE + 0x1000, 0] {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.title_base = title_base;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::BuildMismatch);
        assert_rejected(
            &experiment,
            &request,
            calls,
            NativeCallStatus::BuildMismatch,
        );
    }

    // Checked-add overflow: designated and observed bases agree at
    // u64::MAX, so only target resolution can reject (NotReady).
    {
        let (_experiment_base, mut env, clock) = fixture();
        let mut binding_max = env.observed.binding;
        binding_max.title_base = u64::MAX;
        let experiment = Experiment::new(binding_max, clock.clone());
        env.observed.binding = binding_max;
        env.observed.executable_start = u64::MAX;
        env.observed.executable_end = u64::MAX;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.binding.title_base, u64::MAX);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Unresolved native base in the designated binding.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.native_base = None;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Target outside the observed executable range (both edges).
    for (start, end) in [
        (BASE + GETTER_RVA, BASE + GETTER_RVA),
        (BASE + GETTER_RVA + 1, BASE + GETTER_RVA + 32),
    ] {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        env.observed.executable_start = start;
        env.observed.executable_end = end;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // No enabled production candidate is this RVA, and no public ID exists.
    for row in sentinel_plugin_abi::managed_native::GTA6_1_0_2_1_CANDIDATES {
        assert!(!row.production_enabled);
        assert_ne!(row.candidate_offset, GETTER_RVA as u32);
    }
    assert_eq!(GETTER_RVA, 0x03E8_5810);
    assert_eq!(
        sentinel_plugin_abi::managed_native::NativeId::from_raw(10),
        None
    );
}

#[test]
fn t3_getter_returns_sign_extended_global_value() {
    let (experiment, mut env, _clock) = fixture();
    assert_eq!(env.observed.global_dword, Some(0x1234_5678));
    let live = Cell::new(true);
    let lease = env.lease(&live);
    let mut request = Request::getter();
    let mut calls = 0usize;
    let mut left_seen = 0u64;
    let mut right_seen = 0u64;
    let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
        calls += 1;
        left_seen = call.returns.left;
        right_seen = call.returns.right;
        assert_eq!(call.returns.value[0], RET_SENTINEL);
        write_low(call, env);
        assert_eq!(call.returns.left, LEFT_CANARY);
        assert_eq!(call.returns.right, RIGHT_CANARY);
    });
    assert_eq!(returned, NativeCallStatus::Ok);
    assert_eq!(request.status, NativeCallStatus::Ok);
    assert!(request.started);
    assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
    assert!(request.returns[1..].iter().all(|&slot| slot == 0));
    assert_eq!(calls, 1);
    assert_eq!(left_seen, LEFT_CANARY);
    assert_eq!(right_seen, RIGHT_CANARY);
    let snapshot = experiment.snapshot();
    assert_eq!(snapshot.permit, Permit::FinishedClean);
    assert_eq!(snapshot.commitments, 1);
    assert_eq!(snapshot.native_entries, 1);
    assert_eq!(snapshot.normal_returns, 1);
    assert_eq!(snapshot.completions, 1);
    assert_eq!(snapshot.active_native, 0);
}

#[test]
fn t3_getter_sign_extends_high_bit() {
    // Exact sign-extension, never zero-extension.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.global_dword = Some(0x8000_002A);
        let before_observed = env.observed;
        let before_host = env.host;
        let before_restore_fails = env.restore_fails;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let mut left_seen = 0u64;
        let mut right_seen = 0u64;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, _env| {
            calls += 1;
            left_seen = call.returns.left;
            right_seen = call.returns.right;
            assert_eq!(call.returns.left, LEFT_CANARY);
            assert_eq!(call.returns.value[0], RET_SENTINEL);
            assert_eq!(call.returns.right, RIGHT_CANARY);
            call.returns.value[0] = 0xFFFF_FFFF_8000_002A;
            assert_eq!(call.returns.left, LEFT_CANARY);
            assert_eq!(call.returns.right, RIGHT_CANARY);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert_eq!(request.status, NativeCallStatus::Ok);
        assert!(request.started);
        assert_eq!(request.returns[0], 0xFFFF_FFFF_8000_002A);
        assert_ne!(request.returns[0], 0x0000_0000_8000_002A);
        assert!(request.returns[1..].iter().all(|&slot| slot == 0));
        assert_eq!(calls, 1);
        assert_eq!(left_seen, LEFT_CANARY);
        assert_eq!(right_seen, RIGHT_CANARY);
        // Full non-return environment unchanged by the successful call.
        assert_eq!(env.observed, before_observed);
        assert_eq!(env.host, before_host);
        assert_eq!(env.restore_fails, before_restore_fails);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.native_entries, 1);
        assert_eq!(snapshot.active_native, 0);
    }

    // A zero-extended mock result for a high-bit dword is an audit fault:
    // entered once, never published, permit spent.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.global_dword = Some(0x8000_002A);
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, _env| {
            calls += 1;
            call.returns.value[0] = 0x0000_0000_8000_002A;
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        // The spent permit is not reusable with a corrected mock.
        let mut retry = Request::getter();
        let mut retry_calls = 0usize;
        let retry_returned = invoke(&experiment, &lease, &mut env, &mut retry, |call, _env| {
            retry_calls += 1;
            call.returns.value[0] = 0xFFFF_FFFF_8000_002A;
        });
        assert_eq!(retry_returned, NativeCallStatus::Duplicate);
        assert_duplicate(
            &experiment,
            &retry,
            retry_calls,
            Permit::FaultedOrUnknown,
            1,
        );
    }

    // Unstable global: the mock changes the observed dword during the call.
    // Equal-looking result for the new value still faults (expected value is
    // derived from the pre-call sample), and nothing is published.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.global_dword = Some(0x8000_002A);
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            env.observed.global_dword = Some(0x8000_002B);
            call.returns.value[0] = 0xFFFF_FFFF_8000_002B;
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
    }

    // Post-start unreadable global: the post-call sample cannot be read,
    // so the correct-looking result is still an uncertain fault and the
    // unreadable observation is left as-is (never restored/fabricated).
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.global_dword = Some(0x1234_5678);
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            env.observed.global_dword = None;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        assert_eq!(env.observed.global_dword, None);
    }

    // Missing pre-call global sample rejects before entry.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        env.observed.global_dword = None;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }
}

#[test]
fn t3_rejects_wrong_thread_phase_stale_or_closed_lease() {
    // Captured host-thread binding mismatch: lease created on this thread,
    // then its captured ThreadId replaced by a foreign scoped thread's id.
    {
        let foreign: ThreadId =
            thread::scope(|scope| scope.spawn(|| thread::current().id()).join().unwrap());
        assert_ne!(foreign, thread::current().id());
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let mut lease = env.lease(&live);
        lease.thread = foreign;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::WrongThread);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::WrongThread);
    }

    // Actual Rust thread mismatch: the lease is created inside the scoped
    // worker (leases are !Send, so the owner's ThreadId is passed in as a
    // scalar and stamped onto the worker-created lease). Admission compares
    // the current thread with the issuing lease thread only; there is no
    // experiment-constructor thread restriction. Synthetic fixture only:
    // no OS TID measurement is involved.
    {
        let owner_tid: ThreadId = thread::current().id();
        let (experiment, _env, _clock) = fixture();
        let (returned, request, calls) = thread::scope(|scope| {
            let designated = &experiment;
            scope
                .spawn(move || {
                    let (_discarded, mut env, _clock2) = fixture();
                    let live = Cell::new(true);
                    let mut lease = env.lease(&live);
                    lease.thread = owner_tid;
                    assert_ne!(lease.thread, thread::current().id());
                    let mut request = Request::getter();
                    let mut calls = 0usize;
                    let returned =
                        invoke(designated, &lease, &mut env, &mut request, |call, env| {
                            calls += 1;
                            write_low(call, env);
                        });
                    (returned, request, calls)
                })
                .join()
                .unwrap()
        });
        assert_eq!(returned, NativeCallStatus::WrongThread);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::WrongThread);
    }

    // Positive counterpart: a lease created on the scoped worker, left
    // stamped with that worker thread, is valid there -- admission does
    // not pin the thread that constructed the experiment. Synthetic
    // fixture only: the Rust ThreadId equality above is the sole thread
    // check; the binding `tid` field (fixture token 17) is not a measured
    // OS thread id and is not used here as thread proof.
    {
        let (experiment, _env, _clock) = fixture();
        let (returned, request, calls) = thread::scope(|scope| {
            let designated = &experiment;
            scope
                .spawn(move || {
                    let (_discarded, mut env, _clock2) = fixture();
                    let live = Cell::new(true);
                    let lease = env.lease(&live);
                    assert_eq!(lease.thread, thread::current().id());
                    let mut request = Request::getter();
                    let mut calls = 0usize;
                    let returned =
                        invoke(designated, &lease, &mut env, &mut request, |call, env| {
                            calls += 1;
                            write_low(call, env);
                        });
                    (returned, request, calls)
                })
                .join()
                .unwrap()
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert!(request.started);
        assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
        assert_eq!(calls, 1);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.commitments, 1);
        assert_eq!(snapshot.native_entries, 1);
        assert_eq!(snapshot.active_native, 0);
    }

    // Designated OS-TID claim differs from the fixture designation.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.tid = 18;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::WrongThread);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::WrongThread);
    }

    // Wrong phase token.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.phase = 0xBB;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Stale session / callback identities.
    for mutate in [
        (|b: &mut Binding| b.session = 12) as fn(&mut Binding),
        (|b: &mut Binding| b.callback = 10) as fn(&mut Binding),
    ] {
        let (experiment, mut env, _clock) = fixture();
        mutate(&mut env.observed.binding);
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    }

    // Old and non-designated generations.
    for generation in [4u64, 6] {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.generation = generation;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    }

    // Old and non-designated activations (before any commitment).
    for activation in [6u64, 8] {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.activation = activation;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    }

    // Lease already expired (live cell cleared before admission).
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(false);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    }

    // Lifetime window: not yet valid, and already ended.
    for (valid_from, valid_until) in [
        (Duration::from_secs(61), Duration::from_secs(120)),
        (Duration::ZERO, Duration::ZERO),
    ] {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let mut lease = env.lease(&live);
        lease.valid_from = valid_from;
        lease.valid_until = valid_until;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    }

    // Nested/reentrant lease shape.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let mut lease = env.lease(&live);
        lease.nested = true;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Closed experiment admission.
    {
        let (experiment, mut env, _clock) = fixture();
        experiment.close();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::StaleRequest);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::StaleRequest);
    }
}

#[test]
fn t3_rejects_tls_index_and_snapshot_mismatches() {
    // Missing saved index (None) is distinct from a saved zero below.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.saved_index = None;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Reserved sentinel index.
    {
        let (experiment, mut env, _clock) = fixture();
        env.observed.binding.saved_index = Some(SavedTlsIndex(u32::MAX));
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Observed TLS snapshot absent at admission.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        env.observed.tls = None;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Both-agree-invalid table: each mutation is applied to the observed
    // TLS *before* lease capture, so lease and observed snapshots agree
    // exactly (asserted per case) and snapshot equality alone cannot
    // reject. Each case isolates one qualified-field predicate and must
    // still reject pre-entry with NotReady, zero calls, canaries intact.
    let both_agree_invalid: [fn(&mut TlsSnapshot); 9] = [
        |tls| tls.block = 0,
        |tls| tls.initialized_08 = None,
        |tls| tls.initialized_08 = Some(0),
        |tls| tls.plus_1470 = 0,
        |tls| tls.object_3988 = None,
        |tls| tls.counter = None,
        |tls| {
            tls.counter.as_mut().expect("counter").writable = false;
        },
        |tls| {
            let counter = tls.counter.as_mut().expect("counter");
            counter.index = 4;
        },
        |tls| tls.plus_1478 = 0,
    ];
    for mutate in both_agree_invalid {
        let (experiment, mut env, _clock) = fixture();
        mutate(env.observed.tls.as_mut().expect("fixture TLS"));
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(env.observed.tls, Some(lease.tls));
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Each qualified field, mutated in the observed snapshot after the
    // lease captured its snapshot, rejects before entry with NotReady.
    let mutations: [fn(&mut TlsSnapshot); 10] = [
        |tls| tls.block ^= 1,
        |tls| tls.initialized_08 = None,
        |tls| tls.initialized_08 = Some(0),
        |tls| tls.plus_1470 = 0,
        |tls| tls.object_3988 = None,
        |tls| tls.plus_1478 ^= 1,
        |tls| tls.counter = None,
        |tls| {
            tls.counter.as_mut().expect("counter").writable = false;
        },
        |tls| tls.depth = None,
        |tls| tls.pc_b2c = None,
    ];
    for mutate in mutations {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        mutate(env.observed.tls.as_mut().expect("fixture TLS"));
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Context-oracle identity differs from the lease capture.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        env.observed.context_oracle ^= 1;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // A copied TLS snapshot cannot replace the observer's captured object.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let mut lease = env.lease(&live);
        lease.tls.plus_1478 = 0;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Positive control: an explicitly saved, provenanced index of zero
    // passes the presence gate (and is not itself context proof).
    {
        let (_experiment7, mut env, clock) = fixture();
        let mut binding0 = env.observed.binding;
        binding0.saved_index = Some(SavedTlsIndex(0));
        let experiment = Experiment::new(binding0, clock.clone());
        env.observed.binding = binding0;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.binding.saved_index, Some(SavedTlsIndex(0)));
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            assert_eq!(env.observed.binding.saved_index, Some(SavedTlsIndex(0)));
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert!(request.started);
        assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
        assert_eq!(calls, 1);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.native_entries, 1);
    }

    // Depth/PC absent in both lease and observed snapshots is a valid
    // synthetic admission: those fields are optional/unqualified in the
    // plan and no presence requirement is fabricated for them.
    {
        let (experiment, mut env, _clock) = fixture();
        {
            let tls = env.observed.tls.as_mut().expect("fixture TLS");
            tls.depth = None;
            tls.pc_b2c = None;
        }
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.tls.depth, None);
        assert_eq!(lease.tls.pc_b2c, None);
        assert_eq!(env.observed.tls, Some(lease.tls));
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert!(request.started);
        assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
        assert_eq!(calls, 1);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.native_entries, 1);
        assert_eq!(snapshot.active_native, 0);
    }

    // Saved index zero passes presence, but an unavailable context oracle
    // still rejects before entry (slot zero is not context proof).
    {
        let (_experiment7, mut env, clock) = fixture();
        let mut binding0 = env.observed.binding;
        binding0.saved_index = Some(SavedTlsIndex(0));
        let experiment = Experiment::new(binding0, clock.clone());
        env.observed.binding = binding0;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.binding.saved_index, Some(SavedTlsIndex(0)));
        env.observed.context_oracle = 0;
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }

    // Zero script-context token is a pre-entry rejection even when the
    // designated binding, oracle and +0x1478 all agree on zero.
    {
        let (_experiment7, mut env, clock) = fixture();
        let mut binding_zero = env.observed.binding;
        binding_zero.script_context = 0;
        let experiment = Experiment::new(binding_zero, clock.clone());
        env.observed.binding = binding_zero;
        env.observed.context_oracle = 0;
        env.observed.tls.as_mut().expect("fixture TLS").plus_1478 = 0;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.binding.script_context, 0);
        assert_eq!(lease.tls.plus_1478, 0);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::NotReady);
        assert_rejected(&experiment, &request, calls, NativeCallStatus::NotReady);
    }
}

#[test]
fn t3_experiment_global_one_shot_across_activations() {
    // Same activation, second attempt after a clean success: Duplicate,
    // never a second entry or publication.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut first = Request::getter();
        let mut first_calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut first, |call, env| {
            first_calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert_eq!(first_calls, 1);
        assert_eq!(first.returns[0], 0x0000_0000_1234_5678);

        let mut second = Request::getter();
        let mut second_calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut second, |call, env| {
            second_calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Duplicate);
        assert_duplicate(&experiment, &second, second_calls, Permit::FinishedClean, 1);
        assert_eq!(first.returns[0], 0x0000_0000_1234_5678);
    }

    // Later activation after commitment: Duplicate is checked globally
    // before designation, so a new activation/binding is never re-admitted.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut first = Request::getter();
        assert_eq!(
            invoke(&experiment, &lease, &mut env, &mut first, write_low),
            NativeCallStatus::Ok
        );

        let (_other_experiment, mut later_env, _clock2) = fixture();
        later_env.observed.binding.activation = 8;
        let later_live = Cell::new(true);
        let later_lease = later_env.lease(&later_live);
        let mut later = Request::getter();
        let mut later_calls = 0usize;
        let returned = invoke(
            &experiment,
            &later_lease,
            &mut later_env,
            &mut later,
            |call, env| {
                later_calls += 1;
                write_low(call, env);
            },
        );
        assert_eq!(returned, NativeCallStatus::Duplicate);
        assert_duplicate(&experiment, &later, later_calls, Permit::FinishedClean, 1);
    }

    // Competing TID/designation after commitment: Duplicate wins over
    // designation checks; entries stay at exactly one.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut first = Request::getter();
        assert_eq!(
            invoke(&experiment, &lease, &mut env, &mut first, write_low),
            NativeCallStatus::Ok
        );

        let (_other_experiment, mut competing_env, _clock2) = fixture();
        competing_env.observed.binding.tid = 999;
        competing_env.observed.binding.activation = 8;
        let competing_live = Cell::new(true);
        let mut competing_lease = competing_env.lease(&competing_live);
        competing_lease.thread =
            thread::scope(|scope| scope.spawn(|| thread::current().id()).join().unwrap());
        let mut competing = Request::getter();
        let mut competing_calls = 0usize;
        let returned = invoke(
            &experiment,
            &competing_lease,
            &mut competing_env,
            &mut competing,
            |call, env| {
                competing_calls += 1;
                write_low(call, env);
            },
        );
        assert_eq!(returned, NativeCallStatus::Duplicate);
        assert_duplicate(
            &experiment,
            &competing,
            competing_calls,
            Permit::FinishedClean,
            1,
        );
    }

    // Global scope across sessions: after the first commitment, a fresh
    // session/generation/TID (and activation/callback) never resets the
    // permit; the attempt is Duplicate with entries still exactly one.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut first = Request::getter();
        assert_eq!(
            invoke(&experiment, &lease, &mut env, &mut first, write_low),
            NativeCallStatus::Ok
        );

        let (_other_experiment, mut fresh_env, _clock2) = fixture();
        fresh_env.observed.binding.session = 999;
        fresh_env.observed.binding.generation = 999;
        fresh_env.observed.binding.tid = 999;
        fresh_env.observed.binding.activation = 999;
        fresh_env.observed.binding.callback = 999;
        let fresh_live = Cell::new(true);
        let fresh_lease = fresh_env.lease(&fresh_live);
        let mut fresh = Request::getter();
        let mut fresh_calls = 0usize;
        let returned = invoke(
            &experiment,
            &fresh_lease,
            &mut fresh_env,
            &mut fresh,
            |call, env| {
                fresh_calls += 1;
                write_low(call, env);
            },
        );
        assert_eq!(returned, NativeCallStatus::Duplicate);
        assert_duplicate(&experiment, &fresh, fresh_calls, Permit::FinishedClean, 1);
    }

    // A pre-commit rejection does not spend the permit: the corrected
    // owner-thread attempt still gets the single entry.
    {
        let foreign: ThreadId =
            thread::scope(|scope| scope.spawn(|| thread::current().id()).join().unwrap());
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let mut lease = env.lease(&live);
        lease.thread = foreign;
        let mut rejected = Request::getter();
        let mut rejected_calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut rejected, |call, env| {
            rejected_calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::WrongThread);
        assert_rejected(
            &experiment,
            &rejected,
            rejected_calls,
            NativeCallStatus::WrongThread,
        );

        lease.thread = thread::current().id();
        let mut accepted = Request::getter();
        let mut accepted_calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut accepted, |call, env| {
            accepted_calls += 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert!(accepted.started);
        assert_eq!(accepted_calls, 1);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.commitments, 1);
        assert_eq!(snapshot.native_entries, 1);
    }

    // Post-commit validation failure: permit is spent, native never
    // entered (started=false, entries=0), status Fault, and a later fully
    // valid attempt is Duplicate rather than a retry.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = experiment.call_mock(
            &lease,
            &mut env,
            &mut request,
            Duration::from_secs(30),
            |env| {
                env.observed.tls.as_mut().expect("fixture TLS").plus_1478 ^= 1;
            },
            |call, env| {
                calls += 1;
                write_low(call, env);
            },
        );
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_eq!(request.status, NativeCallStatus::Fault);
        assert!(!request.started);
        assert_eq!(request.returns, PAYLOAD_CANARIES);
        assert_eq!(calls, 0);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FaultedOrUnknown);
        assert_eq!(snapshot.commitments, 1);
        assert_eq!(snapshot.native_entries, 0);
        assert_eq!(snapshot.normal_returns, 0);
        // No native entry, so no native debt; source/callback debt is
        // retained and nothing is released or completed.
        assert_eq!(snapshot.active_native, 0);
        assert_eq!(snapshot.active_source, 1);
        assert_eq!(snapshot.active_callback, 1);
        assert!(snapshot.storage_retained);
        assert!(snapshot.root_retained);
        assert_eq!(snapshot.release_commits, 0);
        assert_eq!(snapshot.completions, 0);

        // Restore the observed snapshot; the retry is still Duplicate.
        env.observed.tls.as_mut().expect("fixture TLS").plus_1478 ^= 1;
        let mut retry = Request::getter();
        let mut retry_calls = 0usize;
        let retry_returned = invoke(&experiment, &lease, &mut env, &mut retry, |call, env| {
            retry_calls += 1;
            write_low(call, env);
        });
        assert_eq!(retry_returned, NativeCallStatus::Duplicate);
        assert_duplicate(
            &experiment,
            &retry,
            retry_calls,
            Permit::FaultedOrUnknown,
            0,
        );
    }
}

#[test]
fn t3_tls_and_return_canaries_are_unchanged() {
    // Success: legitimate pre-tick TLS changes (counter 99, depth 1) are
    // the entry baseline and survive; only the mock's instrumentation-host
    // mutation is restored. Observation is otherwise byte-identical.
    {
        let (experiment, mut env, _clock) = fixture();
        {
            let tls = env.observed.tls.as_mut().expect("fixture TLS");
            tls.counter.as_mut().expect("counter").value = 99;
            tls.depth = Some(1);
        }
        let before_observed = env.observed;
        let before_host = env.host;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let mut left_seen = 0u64;
        let mut right_seen = 0u64;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            left_seen = call.returns.left;
            right_seen = call.returns.right;
            env.host.last_error = 0xDEAD;
            env.host.last_status = 0xBEEF;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Ok);
        assert!(request.started);
        assert_eq!(request.returns[0], 0x0000_0000_1234_5678);
        assert!(request.returns[1..].iter().all(|&slot| slot == 0));
        assert_eq!(calls, 1);
        assert_eq!(left_seen, LEFT_CANARY);
        assert_eq!(right_seen, RIGHT_CANARY);
        assert_eq!(env.observed, before_observed);
        // Full post-call TLS equality against the complete expected table
        // (every field, including object/counter/depth/PC).
        let expected_tls = TlsSnapshot {
            block: 0xB10C_0000_0000_0007,
            initialized_08: Some(1),
            plus_1470: 0x1470_0000_0000_0007,
            object_3988: Some(3),
            plus_1478: 0x1478_0000_0000_0007,
            counter: Some(QualifiedCounter {
                index: 3,
                value: 99,
                writable: true,
            }),
            depth: Some(1),
            pc_b2c: Some(0xB2C0_0000_0000_0007),
        };
        assert_eq!(env.observed.tls, Some(expected_tls));
        assert_eq!(lease.tls, expected_tls);
        // Instrumentation-owned host state was restored after the mock.
        assert_eq!(env.host, before_host);
        let snapshot = experiment.snapshot();
        assert_eq!(snapshot.permit, Permit::FinishedClean);
        assert_eq!(snapshot.native_entries, 1);
        assert_eq!(snapshot.normal_returns, 1);
        assert_eq!(snapshot.active_native, 0);
    }

    // Post-native TLS change by the mock: audit fault, no publication,
    // and the mutated title TLS remains mutated (never restored).
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            env.observed.tls.as_mut().expect("fixture TLS").plus_1478 ^= 1;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        let expected_mutated_tls = TlsSnapshot {
            block: 0xB10C_0000_0000_0007,
            initialized_08: Some(1),
            plus_1470: 0x1470_0000_0000_0007,
            object_3988: Some(3),
            plus_1478: 0x1478_0000_0000_0007 ^ 1,
            counter: Some(QualifiedCounter {
                index: 3,
                value: 41,
                writable: true,
            }),
            depth: Some(3),
            pc_b2c: Some(0xB2C0_0000_0000_0007),
        };
        assert_eq!(env.observed.tls, Some(expected_mutated_tls));
        assert_ne!(env.observed.tls, Some(lease.tls));
    }

    // Post-mock qualified depth/PC changes (depth +1, PC xor 1): audit
    // faults after entry, and each mutation remains in the observed TLS.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.tls.depth, Some(3));
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            let tls = env.observed.tls.as_mut().expect("fixture TLS");
            tls.depth = Some(tls.depth.expect("qualified depth") + 1);
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        assert_eq!(env.observed.tls.expect("fixture TLS").depth, Some(4));
        assert_ne!(env.observed.tls, Some(lease.tls));
    }
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        assert_eq!(lease.tls.pc_b2c, Some(0xB2C0_0000_0000_0007));
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            let tls = env.observed.tls.as_mut().expect("fixture TLS");
            tls.pc_b2c = Some(tls.pc_b2c.expect("qualified pc") ^ 1);
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        assert_eq!(
            env.observed.tls.expect("fixture TLS").pc_b2c,
            Some(0xB2C0_0000_0000_0007 ^ 1)
        );
        assert_ne!(env.observed.tls, Some(lease.tls));
    }

    // Post-native binding mutations (generation / title base / TID claim):
    // each is an audit fault after exactly one entry, and the mutated
    // observed binding remains mutated afterwards.
    let binding_mutations: [(fn(&mut Binding), fn(&Binding) -> u64, u64); 3] = [
        (|b| b.generation = 999, |b| b.generation, 999),
        (
            |b| b.title_base = BASE + 0x1000,
            |b| b.title_base,
            BASE + 0x1000,
        ),
        (|b| b.tid = 999, |b| u64::from(b.tid), 999),
    ];
    for (mutate, read, expected) in binding_mutations {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            mutate(&mut env.observed.binding);
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        assert_eq!(read(&env.observed.binding), expected);
        assert_ne!(env.observed.binding, lease.binding);
    }

    // Post-native saved-index removal likewise remains removed.
    {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            env.observed.binding.saved_index = None;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        assert_eq!(env.observed.binding.saved_index, None);
        assert_ne!(env.observed.binding, lease.binding);
    }

    // Adjacent return canary tampering (left, then right): no publication.
    for tamper_left in [true, false] {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            if tamper_left {
                call.returns.left ^= 1;
            } else {
                call.returns.right ^= 1;
            }
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
    }

    // Return/context header tampering during the call: the NativeCtx
    // counts/pointers, the resolved target/RVA/global address captured in
    // the invocation, or the RDX script-context slot no longer match the
    // fixed header, so even a correct return value is an audit fault with
    // exactly one native entry total. Tampered values are captured
    // (compared only, never dereferenced) after mutation.
    for kind in 0usize..10 {
        let (experiment, mut env, _clock) = fixture();
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let mut seen_arg_count = 0u32;
        let mut seen_ret_count = 99u32;
        let mut seen_args_null = true;
        let mut seen_ret_null = false;
        let mut seen_rdx = 0usize;
        let mut seen_target_rva = 0u64;
        let mut seen_target = 0u64;
        let mut seen_global = 0u64;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            match kind {
                0 => call.native_ctx.arg_count = 1,
                1 => call.native_ctx.ret_count = 0,
                2 => call.native_ctx.ret_count = 2,
                3 => call.native_ctx.args = 0x1234_usize as *mut u64,
                4 => call.native_ctx.ret = std::ptr::null_mut(),
                5 => call.script_context_rdx = std::ptr::null_mut(),
                6 => call.target_rva = 0x0318_2920,
                7 => call.target = BASE + GETTER_RVA + 1,
                8 => call.global_address = BASE + GLOBAL_RVA + 4,
                _ => call.script_context_rdx = 0x1234_usize as *mut std::ffi::c_void,
            }
            seen_arg_count = call.native_ctx.arg_count;
            seen_ret_count = call.native_ctx.ret_count;
            seen_args_null = call.native_ctx.args.is_null();
            seen_ret_null = call.native_ctx.ret.is_null();
            seen_rdx = call.script_context_rdx as usize;
            seen_target_rva = call.target_rva;
            seen_target = call.target;
            seen_global = call.global_address;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        match kind {
            0 => assert_eq!(seen_arg_count, 1),
            1 => assert_eq!(seen_ret_count, 0),
            2 => assert_eq!(seen_ret_count, 2),
            3 => assert!(!seen_args_null),
            4 => assert!(seen_ret_null),
            5 => assert_eq!(seen_rdx, 0),
            6 => assert_eq!(seen_target_rva, 0x0318_2920),
            7 => assert_eq!(seen_target, BASE + GETTER_RVA + 1),
            8 => assert_eq!(seen_global, BASE + GLOBAL_RVA + 4),
            _ => assert_eq!(seen_rdx, 0x1234usize),
        }
        assert_eq!(experiment.snapshot().native_entries, 1);
        assert_eq!(experiment.snapshot().commitments, 1);
    }

    // Forced instrumentation-restore failure: correct mock value is not
    // published, host mutation is not restored, permit is spent.
    {
        let (experiment, mut env, _clock) = fixture();
        env.restore_fails = true;
        let live = Cell::new(true);
        let lease = env.lease(&live);
        let mut request = Request::getter();
        let mut calls = 0usize;
        let returned = invoke(&experiment, &lease, &mut env, &mut request, |call, env| {
            calls += 1;
            env.host.last_error = 0xDEAD;
            env.host.last_status = 0xBEEF;
            write_low(call, env);
        });
        assert_eq!(returned, NativeCallStatus::Fault);
        assert_fault_after_entry(&experiment, &request, calls);
        assert_eq!(env.host.last_error, 0xDEAD);
        assert_eq!(env.host.last_status, 0xBEEF);
    }
}
