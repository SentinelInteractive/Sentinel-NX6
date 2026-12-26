//! Production native dispatch must not execute a title target.
//!
//! `call_readonly` keeps its metadata checks (known candidate, title base,
//! counts, signature, null pointers) and then fails closed with
//! `TargetNotAllowlisted` for every known candidate. No test here derives a
//! callable address from a mock function pointer. The only place a mock
//! "native" runs is the offline `NativeInvokeQueue::drain_with` fixture,
//! which never enters production dispatch.

use sentinel_plugin_abi::managed_native::{
    readonly_native_candidate_v1, GTA6_1_0_2_1_READONLY_CANDIDATES_V1,
};
use sentinel_plugin_abi::{
    GTA6_NATIVE_GETTER_RVA, GTA6_NATIVE_MAX_ARGS, GTA6_NATIVE_MAX_RET, HOST_STATUS_INVALID_ARG,
    HOST_STATUS_WRONG_THREAD,
};
use sentinel_plugin_host::{
    call_readonly, host_invoke_native, host_native_call_readonly,
    ALLOWED_READONLY_NATIVE_RVAS, HostState, InvokeStatus, NativeCallError, NativeInvokeQueue,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TITLE_BASE: usize = 0x1400_0000_0000;
const OPAQUE_VALUE: u64 = 0x4F50_4141_4355_0001;
const LIVE_CTX_VALUE: u64 = 0x4C49_5645_4354_5854;
const ARG_CANARY: u64 = 0xA06A_C01A_0000_0001;
const RET_CANARY: u64 = 0xA06A_C01A_0000_0002;
const ARG_VALUE: u64 = 0x0000_0000_2A2A_2A2A;
const RET_SENTINEL: u64 = 0xDEAD_BEEF_0000_0003;
const MOCK_RETURN: u64 = 0xFFFF_FFFF_8000_002A;
const FIXTURE_OFFSET: u32 = 0x03E85810;

/// The five RVAs the retired production allowlist used to execute, with
/// their required signatures: the runtime-proven getter (1, 1) and the
/// four zero-argument getters (0, 1).
const HISTORIC_FIVE: [(u32, u32, u32); 5] = [
    (GTA6_NATIVE_GETTER_RVA, 1, 1),
    (0x03E85810, 0, 1),
    (0x03E857D0, 0, 1),
    (0x03E85700, 0, 1),
    (0x03E85740, 0, 1),
];

/// All seven static read-only candidates: the historic five plus the two
/// expansion getters. The latter six have the (0, 1) signature.
const ALL_SEVEN: [(u32, u32, u32); 7] = [
    (GTA6_NATIVE_GETTER_RVA, 1, 1),
    (0x03E85810, 0, 1),
    (0x03E857D0, 0, 1),
    (0x03E85700, 0, 1),
    (0x03E85740, 0, 1),
    (0x03E87E10, 0, 1),
    (0x03E87DD0, 0, 1),
];

fn opaque_ctx(storage: &mut u64) -> *mut c_void {
    let p: *mut u64 = storage;
    p.cast()
}

fn host_ctx() -> (Arc<HostState>, *mut c_void) {
    let s = HostState::new();
    let p = Arc::as_ptr(&s) as *mut c_void;
    (s, p)
}

fn wait_for_pending(q: &NativeInvokeQueue, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while q.pending_len() < count {
        assert!(
            Instant::now() < deadline,
            "queue did not reach {count} pending request(s)"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn production_call_never_executes_any_known_candidate() {
    assert!(ALLOWED_READONLY_NATIVE_RVAS.is_empty());
    // Every valid known candidate (the historic five plus the two
    // expansion getters) must fail closed as TargetNotAllowlisted even
    // with a valid title base, a valid non-null opaque script context,
    // and exactly the candidate's signature counts. Args/ret buffers,
    // including their canaries, must be untouched: nothing executed.
    for &(rva, arg_count, ret_count) in ALL_SEVEN.iter() {
        let mut opaque = OPAQUE_VALUE;
        let script_ctx = opaque_ctx(&mut opaque);
        let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
        let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
        let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
        let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

        let r = call_readonly(
            TITLE_BASE,
            rva,
            script_ctx,
            args_ptr,
            ret_ptr,
            arg_count,
            ret_count,
        );

        assert_eq!(
            r,
            Err(NativeCallError::TargetNotAllowlisted),
            "candidate {rva:#010x} must not be callable through production dispatch"
        );
        assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
        assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
    }
    // The historic five are an explicit subset of the loop above; pin
    // the subset so the retired allowlist cannot quietly shrink.
    assert_eq!(HISTORIC_FIVE.len(), 5);
    for &(rva, _, _) in HISTORIC_FIVE.iter() {
        assert!(ALL_SEVEN.iter().any(|(known, _, _)| *known == rva));
    }
}

#[test]
fn production_queue_admission_rejects_catalog_candidates_without_reading_arguments() {
    let (state, ctx) = host_ctx();
    let args = [ARG_VALUE];
    let mut ret = [RET_CANARY, RET_SENTINEL, RET_CANARY];
    for row in &GTA6_1_0_2_1_READONLY_CANDIDATES_V1 {
        let status = unsafe {
            host_invoke_native(ctx, row.candidate_offset, std::ptr::null_mut(), args.as_ptr(),
                row.argument_count, ret.as_mut_ptr().add(1), row.return_count, 100)
        };
        assert_eq!(status, -1);
        assert_eq!(ret, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
        assert_eq!(state.invoker.pending_len(), 0);
    }
    let status = unsafe {
        host_invoke_native(ctx, GTA6_NATIVE_GETTER_RVA, 1usize as *mut c_void,
            1usize as *const u64, 1, ret.as_mut_ptr().add(1), 1, 100)
    };
    assert_eq!(status, HOST_STATUS_INVALID_ARG);
    assert_eq!(ret, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
    assert_eq!(state.invoker.pending_len(), 0);
    state.invoker.cancel_all();
    assert_eq!(unsafe {
        host_invoke_native(ctx, FIXTURE_OFFSET, std::ptr::null_mut(), std::ptr::null(),
            0, ret.as_mut_ptr().add(1), 1, 100)
    }, sentinel_plugin_abi::HOST_STATUS_CANCELLED);
    assert_eq!(ret, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[test]
fn production_queue_rejects_counts_unknown_and_self_wait_without_execution() {
    let (state, ctx) = host_ctx();
    let args = [ARG_VALUE];
    let mut ret = [RET_SENTINEL];
    for (offset, arg_count, ret_count, expected) in [
        (0xDEAD, 0, 1, -1),
        (FIXTURE_OFFSET, 1, 1, sentinel_plugin_abi::HOST_STATUS_BAD_SIGNATURE),
        (FIXTURE_OFFSET, GTA6_NATIVE_MAX_ARGS + 1, 1, sentinel_plugin_abi::HOST_STATUS_BOUNDS),
        (FIXTURE_OFFSET, 0, GTA6_NATIVE_MAX_RET + 1, sentinel_plugin_abi::HOST_STATUS_BOUNDS),
    ] {
        assert_eq!(unsafe {
            host_invoke_native(ctx, offset, std::ptr::null_mut(), args.as_ptr(), arg_count,
                ret.as_mut_ptr(), ret_count, 100)
        }, expected);
        assert_eq!(ret, [RET_SENTINEL]);
        assert_eq!(state.invoker.pending_len(), 0);
    }
    let _vm = sentinel_plugin_host::invoker::VmDrainGuard::enter();
    assert_eq!(unsafe {
        host_invoke_native(ctx, FIXTURE_OFFSET, std::ptr::null_mut(), std::ptr::null(),
            0, ret.as_mut_ptr(), 1, 100)
    }, sentinel_plugin_abi::HOST_STATUS_WOULD_DEADLOCK);
    assert_eq!(ret, [RET_SENTINEL]);
    assert_eq!(state.invoker.pending_len(), 0);
}

#[test]
fn readonly_candidate_catalog_matches_all_seven_known_rows() {
    assert_eq!(GTA6_1_0_2_1_READONLY_CANDIDATES_V1.len(), 7);

    // The catalogue holds exactly six (0, 1) rows and one (1, 1) row,
    // and no row authorizes production execution.
    let mut zero_arg_rows = 0;
    let mut one_arg_rows = 0;
    for row in GTA6_1_0_2_1_READONLY_CANDIDATES_V1.iter() {
        assert_eq!(row.return_count, 1);
        match row.argument_count {
            0 => zero_arg_rows += 1,
            1 => one_arg_rows += 1,
            other => panic!("unexpected catalogue argument count {other}"),
        }
        assert!(!row.production_enabled(), "catalogue row must stay production-disabled");
    }
    assert_eq!(zero_arg_rows, 6);
    assert_eq!(one_arg_rows, 1);

    for &(offset, arg_count, ret_count) in ALL_SEVEN.iter() {
        let found = readonly_native_candidate_v1(offset)
            .unwrap_or_else(|| panic!("lookup missed known candidate {offset:#010x}"));
        assert_eq!(found.argument_count, arg_count, "offset {offset:#010x}");
        assert_eq!(found.return_count, ret_count, "offset {offset:#010x}");
        assert!(!found.production_enabled(), "offset {offset:#010x}");
    }

    // No-offset and unknown offsets must not resolve to a candidate.
    assert!(readonly_native_candidate_v1(0).is_none());
    assert!(readonly_native_candidate_v1(0x03E85811).is_none());
    assert!(readonly_native_candidate_v1(0xDEAD).is_none());
    assert!(readonly_native_candidate_v1(u32::MAX).is_none());
}

#[test]
fn production_call_rejects_unknown_offsets_without_touching_buffers() {
    for unknown in [0u32, 0xDEAD, 0x03E85811, u32::MAX] {
        let mut opaque = OPAQUE_VALUE;
        let script_ctx = opaque_ctx(&mut opaque);
        let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
        let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
        let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
        let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

        let r = call_readonly(TITLE_BASE, unknown, script_ctx, args_ptr, ret_ptr, 1, 1);

        assert_eq!(
            r,
            Err(NativeCallError::TargetNotAllowlisted),
            "unknown offset {unknown:#010x}"
        );
        assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
        assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
    }
}

#[test]
fn bounds_null_and_title_checks_still_apply_to_known_candidate() {
    let mut opaque = OPAQUE_VALUE;
    let ctxp = opaque_ctx(&mut opaque);
    let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
    let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
    let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
    let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

    // Title base is checked for a known candidate.
    assert_eq!(
        call_readonly(0, GTA6_NATIVE_GETTER_RVA, ctxp, args_ptr, ret_ptr, 1, 1),
        Err(NativeCallError::BadTitleBase)
    );
    // Null script context.
    assert_eq!(
        call_readonly(TITLE_BASE, GTA6_NATIVE_GETTER_RVA, std::ptr::null_mut(), args_ptr, ret_ptr, 1, 1),
        Err(NativeCallError::NullScriptCtx)
    );
    // Counts beyond the ABI bounds.
    assert_eq!(
        call_readonly(TITLE_BASE, GTA6_NATIVE_GETTER_RVA, ctxp, args_ptr, ret_ptr, GTA6_NATIVE_MAX_ARGS + 1, 1),
        Err(NativeCallError::BadArgCount)
    );
    assert_eq!(
        call_readonly(TITLE_BASE, GTA6_NATIVE_GETTER_RVA, ctxp, args_ptr, ret_ptr, 1, GTA6_NATIVE_MAX_RET + 1),
        Err(NativeCallError::BadRetCount)
    );
    // Null buffers where the signature requires them.
    assert_eq!(
        call_readonly(TITLE_BASE, GTA6_NATIVE_GETTER_RVA, ctxp, std::ptr::null_mut(), ret_ptr, 1, 1),
        Err(NativeCallError::NullArgs)
    );
    assert_eq!(
        call_readonly(TITLE_BASE, GTA6_NATIVE_GETTER_RVA, ctxp, args_ptr, std::ptr::null_mut(), 1, 1),
        Err(NativeCallError::NullRet)
    );

    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[test]
fn signature_validation_rejects_wrong_counts_for_known_candidates() {
    let mut opaque = OPAQUE_VALUE;
    let ctxp = opaque_ctx(&mut opaque);
    let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
    let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
    let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
    let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

    // The (1, 1) getter rejects every other in-bounds signature.
    for (arg_count, ret_count) in [(0, 1), (1, 0), (0, 0), (1, 2), (2, 1)] {
        assert_eq!(
            call_readonly(TITLE_BASE, GTA6_NATIVE_GETTER_RVA, ctxp, args_ptr, ret_ptr, arg_count, ret_count),
            Err(NativeCallError::BadSignature),
            "getter signature ({arg_count}, {ret_count})"
        );
    }
    // A (0, 1) candidate rejects any argument use and any other return count.
    for (arg_count, ret_count) in [(1, 1), (0, 0), (0, 2)] {
        assert_eq!(
            call_readonly(TITLE_BASE, 0x03E85810, ctxp, args_ptr, ret_ptr, arg_count, ret_count),
            Err(NativeCallError::BadSignature),
            "0x03E85810 signature ({arg_count}, {ret_count})"
        );
        assert_eq!(
            call_readonly(TITLE_BASE, 0x03E87E10, ctxp, args_ptr, ret_ptr, arg_count, ret_count),
            Err(NativeCallError::BadSignature),
            "0x03E87E10 signature ({arg_count}, {ret_count})"
        );
    }

    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[test]
fn host_wrapper_rejects_null_host_ctx_first() {
    let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
    let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
    let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
    let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

    // Null host context is rejected before the thread check, regardless
    // of the script context (null here).
    let code = unsafe {
        host_native_call_readonly(
            std::ptr::null_mut(),
            TITLE_BASE,
            GTA6_NATIVE_GETTER_RVA,
            std::ptr::null_mut(),
            args_ptr,
            ret_ptr,
            1,
            1,
        )
    };
    assert_eq!(code, HOST_STATUS_INVALID_ARG);
    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[test]
fn host_wrapper_rejects_wrong_thread_with_null_script_ctx() {
    let (_state, ctx) = host_ctx();
    let ctx_addr = ctx as usize;
    // A fresh thread has no VM drain marker. With a null script context
    // it must be rejected as off-marker and nothing may execute.
    let h = std::thread::spawn(move || {
        let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
        let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
        let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
        let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };
        let code = unsafe {
            host_native_call_readonly(
                ctx_addr as *mut c_void,
                TITLE_BASE,
                GTA6_NATIVE_GETTER_RVA,
                std::ptr::null_mut(),
                args_ptr,
                ret_ptr,
                1,
                1,
            )
        };
        (code, args_buf, ret_buf)
    });
    let (code, args_buf, ret_buf) = h.join().unwrap();
    assert_eq!(code, HOST_STATUS_WRONG_THREAD);
    assert_eq!(code, -13);
    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[test]
fn host_wrapper_vm_marker_never_authorizes_execution_with_null_script_ctx() {
    let (_state, ctx) = host_ctx();
    let _vm = sentinel_plugin_host::invoker::VmDrainGuard::enter();
    let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
    let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
    let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
    let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

    // On a marked thread, a null script context delegates to
    // `call_readonly`, which fails closed as NullScriptCtx (-3). The
    // marker alone never authorizes a title call.
    let code = unsafe {
        host_native_call_readonly(
            ctx,
            TITLE_BASE,
            GTA6_NATIVE_GETTER_RVA,
            std::ptr::null_mut(),
            args_ptr,
            ret_ptr,
            1,
            1,
        )
    };
    assert_eq!(code, -3);
    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[test]
fn host_wrapper_rejects_plugin_supplied_script_ctx_on_vm_thread() {
    let (_state, ctx) = host_ctx();
    let _vm = sentinel_plugin_host::invoker::VmDrainGuard::enter();
    let mut opaque = OPAQUE_VALUE;
    let plugin_ctx = opaque_ctx(&mut opaque);
    assert!(!plugin_ctx.is_null());
    let mut args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
    let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
    let args_ptr = unsafe { args_buf.as_mut_ptr().add(1) };
    let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };

    // A plugin-supplied script context is rejected on a marked thread
    // before any dispatch. Passing null does not enable the retired drain.
    let code = unsafe {
        host_native_call_readonly(
            ctx,
            TITLE_BASE,
            GTA6_NATIVE_GETTER_RVA,
            plugin_ctx,
            args_ptr,
            ret_ptr,
            1,
            1,
        )
    };
    assert_eq!(code, HOST_STATUS_INVALID_ARG);
    assert_eq!(code, -1);
    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
}

#[derive(Debug, PartialEq)]
struct SeenCall {
    target_rva: u32,
    use_ctx: usize,
    arg_count: u32,
    ret_count: u32,
}

#[test]
fn invoke_worker_then_drain_with_fixture_uses_live_context_and_catalog_row() {
    let q = Arc::new(NativeInvokeQueue::new());

    // A non-null plugin-supplied script context is rejected before the
    // request is queued: no pending work, no callback, canaries intact.
    let q_rej = q.clone();
    let rejected = std::thread::spawn(move || {
        let mut opaque = OPAQUE_VALUE;
        let plugin_ctx = opaque_ctx(&mut opaque);
        assert!(!plugin_ctx.is_null());
        let mut out_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
        let out_ptr = unsafe { out_buf.as_mut_ptr().add(1) };
        let status = q_rej.invoke(
            FIXTURE_OFFSET,
            plugin_ctx,
            std::ptr::null(),
            0,
            out_ptr,
            1,
            Duration::from_millis(100),
        );
        (status, out_buf, q_rej.pending_len())
    })
    .join()
    .unwrap();
    assert_eq!(rejected.0, InvokeStatus::InvalidArg);
    assert_eq!(rejected.0.to_host_status(), HOST_STATUS_INVALID_ARG);
    assert_eq!(rejected.1, [RET_CANARY, RET_SENTINEL, RET_CANARY]);
    assert_eq!(rejected.2, 0);
    assert_eq!(q.pending_len(), 0);

    // The queued path: `invoke` runs on a worker thread with a null
    // script context, and the drain side substitutes its own live
    // opaque context. The offline fixture callback is the only mock
    // execution in this file.
    let calls = Arc::new(AtomicU32::new(0));
    let seen: Arc<Mutex<Option<SeenCall>>> = Arc::new(Mutex::new(None));

    let q_worker = q.clone();
    let worker = std::thread::spawn(move || {
        let args_buf = [ARG_CANARY, ARG_VALUE, ARG_CANARY];
        let mut ret_buf = [RET_CANARY, RET_SENTINEL, RET_CANARY];
        let ret_ptr = unsafe { ret_buf.as_mut_ptr().add(1) };
        let status = q_worker.invoke(
            FIXTURE_OFFSET,
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            ret_ptr,
            1,
            Duration::from_secs(5),
        );
        (status, args_buf, ret_buf)
    });

    wait_for_pending(&q, 1);

    let mut live_storage = LIVE_CTX_VALUE;
    let live_ctx = opaque_ctx(&mut live_storage);
    let calls_in_cb = calls.clone();
    let seen_in_cb = seen.clone();
    let drained = q.drain_with(live_ctx, TITLE_BASE, &mut |target_rva, use_ctx, args_ptr, ret_ptr, arg_count, ret_count| {
        calls_in_cb.fetch_add(1, Ordering::SeqCst);

        // The selected target must be the catalogued read-only row with
        // matching metadata, and the context must be the drain-side
        // live sentinel, never a plugin-supplied pointer.
        let row = readonly_native_candidate_v1(target_rva)
            .unwrap_or_else(|| panic!("drained target {target_rva:#010x} is not a catalogued candidate"));
        assert_eq!(row.argument_count, arg_count);
        assert_eq!(row.return_count, ret_count);
        assert!(!row.production_enabled());
        assert_eq!(use_ctx, live_ctx);

        assert!(args_ptr.is_null());
        *seen_in_cb.lock().unwrap() = Some(SeenCall {
            target_rva,
            use_ctx: use_ctx as usize,
            arg_count,
            ret_count,
        });
        unsafe { *ret_ptr = MOCK_RETURN; }
        Ok(())
    });

    assert_eq!(drained, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        *seen.lock().unwrap(),
        Some(SeenCall {
            target_rva: FIXTURE_OFFSET,
            use_ctx: live_ctx as usize,
            arg_count: 0,
            ret_count: 1,
        })
    );

    let (status, args_buf, ret_buf) = worker.join().unwrap();
    assert_eq!(status, InvokeStatus::Ok);
    assert_eq!(status.to_host_status(), 0);
    assert_eq!(args_buf, [ARG_CANARY, ARG_VALUE, ARG_CANARY]);
    assert_eq!(ret_buf, [RET_CANARY, MOCK_RETURN, RET_CANARY]);

    // Selecting the row directly yields the same metadata the drain
    // callback asserted.
    let row = readonly_native_candidate_v1(FIXTURE_OFFSET).unwrap();
    assert_eq!(row.argument_count, 0);
    assert_eq!(row.return_count, 1);
    assert!(!row.production_enabled());
}
