use sentinel_plugin_abi::{HOST_STATUS_OK, HOST_STATUS_PANIC};
use sentinel_plugin_host::commands::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::time::Duration;

fn text_spec(name: &str) -> CommandSpec {
    let mut spec = CommandSpec::new(name, "Echo a bounded string.");
    spec.args.push(ArgumentSpec {
        name: "message".into(),
        kind: ArgType::String { max_bytes: 32 },
        required: true,
        default: None,
    });
    spec.output.kind = OutputKind::Text;
    // This fixture explicitly declares console-safe text execution; other
    // typed text specs in this file opt in individually where the console
    // service is expected to run them.
    spec.policy.console_safe_text = true;
    spec
}

#[test]
fn typed_parser_help_and_structured_validation_share_the_schema() {
    let registry = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    registry
        .register_typed(text_spec("echo"), move |args, out| {
            observed.fetch_add(1, Ordering::SeqCst);
            let Value::String(value) = &args[0] else {
                panic!("validated string")
            };
            out.write(value.as_bytes()).unwrap();
            0
        })
        .unwrap();
    let owner = registry.owner();
    let description = registry.describe(owner, "echo").unwrap();
    let help = registry.help(owner, "echo", 4096);
    assert_eq!(help.status, DispatchStatus::Ok);
    assert!(
        std::str::from_utf8(&help.bytes)
            .unwrap()
            .contains("message")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let result = registry.execute_line(owner, br#"echo "hello \\"world\\"""#, 32);
    // Unsupported escape sequences must not enter the handler.
    assert_eq!(result.status, DispatchStatus::InvalidInput);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let result = registry.execute_line(owner, br#"echo "hello \"world\"""#, 32);
    assert_eq!(result.bytes, b"hello \"world\"");
    assert_eq!(result.written_len, Some(13));
    assert_eq!(result.execution, ExecutionState::Finished);
    let resolved = registry.resolve(owner, "echo").unwrap();
    let bad = registry.execute_values(&resolved, &[Value::U64(2)], 32);
    assert_eq!(bad.status, DispatchStatus::InvalidInput);
    assert_eq!(bad.argument.as_deref(), Some("message"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    registry.unregister_scoped(description.handle).unwrap();
    assert!(description.spec.unwrap().usage().contains("message"));
}

#[test]
fn owners_handles_loading_counts_and_quota_are_isolated() {
    let left = CommandRegistry::with_limits(
        LimitPolicy {
            max_entries: 1,
            ..LimitPolicy::default()
        },
        true,
    );
    let right = CommandRegistry::new();
    let spec = CommandSpec::new("same", "A command.");
    let a = left.register_typed(spec.clone(), |_, _| 0).unwrap();
    let b = right.register_typed(spec.clone(), |_, _| 0).unwrap();
    assert_eq!(a.value(), b.value());
    assert_ne!(a.owner(), b.owner());
    assert_eq!(left.accounting().loading, 1);
    assert_eq!(left.accounting().live, 0);
    assert!(!left.contains_name("same"));
    assert_eq!(
        left.describe(left.owner(), "same").unwrap_err().status,
        DispatchStatus::Loading
    );
    assert_eq!(
        left.resolve_handle(a).unwrap_err().status,
        DispatchStatus::Loading
    );
    assert_eq!(
        left.list(left.owner(), None, 1, 4096).unwrap_err().status,
        DispatchStatus::Loading
    );
    assert_eq!(
        left.execute_line(left.owner(), b"same", 32).status,
        DispatchStatus::Loading
    );
    assert_eq!(
        left.unregister_scoped(b).unwrap_err().status,
        DispatchStatus::WrongOwner
    );
    assert_eq!(
        right.execute_line(left.owner(), b"same", 32).status,
        DispatchStatus::WrongOwner
    );
    assert_eq!(
        left.register_typed(spec, |_, _| 0).unwrap_err().status,
        DispatchStatus::Duplicate
    );
    assert_eq!(
        left.register_typed(CommandSpec::new("other", "Other."), |_, _| 0)
            .unwrap_err()
            .status,
        DispatchStatus::Quota
    );
    left.publish().unwrap();
    assert_eq!(left.accounting().live, 1);
    assert!(left.contains_name("same"));
    left.unregister_scoped(a).unwrap();
    left.unregister_scoped(a).unwrap();
    assert_eq!(left.accounting(), Accounting::default());
    assert_eq!(right.accounting().live, 1);
    left.close_owner();
    assert_eq!(
        left.register_typed(CommandSpec::new("closed", "Closed."), |_, _| 0)
            .unwrap_err()
            .status,
        DispatchStatus::Closed
    );
}

#[test]
fn output_is_staged_bounded_and_never_published_on_error_or_panic() {
    let registry = CommandRegistry::new();
    let owner = registry.owner();
    for (name, code) in [("ok", 0), ("error", 73), ("panic", -1)] {
        registry
            .register_typed(
                CommandSpec::new(name, "Write binary bytes."),
                move |_, out| {
                    let _ = out.write(&[1, 0, 2, 0]);
                    if code == -1 {
                        panic!("callback panic")
                    }
                    code
                },
            )
            .unwrap();
    }
    let ok = registry.execute_line(owner, b"ok", 4);
    assert_eq!(ok.status, DispatchStatus::Ok);
    assert_eq!(ok.bytes, [1, 0, 2, 0]);
    assert_eq!(ok.written_len, Some(4));
    let overflow = registry.execute_line(owner, b"ok", 3);
    assert_eq!(overflow.status, DispatchStatus::Overflow);
    assert_eq!(overflow.required_capacity, Some(4));
    assert!(overflow.bytes.is_empty());
    assert!(overflow.diagnostic.len() <= 3);
    let error = registry.execute_line(owner, b"error", 4096);
    assert_eq!(error.status, DispatchStatus::CallbackFailed);
    assert_eq!(error.callback_code, Some(73));
    assert!(error.bytes.is_empty());
    let panic = registry.execute_line(owner, b"panic", 4096);
    assert_eq!(panic.status, DispatchStatus::Panicked);
    assert_eq!(panic.execution, ExecutionState::Finished);
    assert!(panic.bytes.is_empty());
    assert_eq!(registry.accounting().in_flight, 0);
    let mut fixed = CommandSpec::new("fixed", "Four bytes.");
    fixed.output.fixed_len = Some(4);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    registry
        .register_typed(fixed, move |_, out| {
            c.fetch_add(1, Ordering::SeqCst);
            out.write(&[1, 2]).unwrap();
            0
        })
        .unwrap();
    assert_eq!(
        registry.execute_line(owner, b"fixed", 3).execution,
        ExecutionState::NotStarted
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        registry.execute_line(owner, b"fixed", 4).status,
        DispatchStatus::BadOutput
    );
    assert!(
        registry
            .execute_line(owner, b"fixed", 4097)
            .bytes
            .is_empty()
    );
}

unsafe extern "C-unwind" fn raw_callback(
    _: *mut c_void,
    _: *const u8,
    _: usize,
    out: *mut u8,
    len: usize,
) -> i32 {
    if len >= 4 {
        unsafe { std::ptr::copy_nonoverlapping(b"p\0ng".as_ptr(), out, 4) };
    }
    0
}

#[test]
fn raw_abi_preserves_buffers_while_facade_requires_an_explicit_output_contract() {
    let registry = CommandRegistry::new();
    registry
        .register("raw", raw_callback, std::ptr::null_mut())
        .unwrap();
    let raw = registry.resolve(registry.owner(), "raw").unwrap();
    let result = registry.execute_raw(&raw, &[0, 255, 0], 8);
    assert_eq!(result.status, DispatchStatus::Ok);
    assert_eq!(result.output_kind, OutputKind::Unknown);
    assert_eq!(result.written_len, None);
    assert!(result.bytes.is_empty());
    assert!(
        registry
            .describe(registry.owner(), "raw")
            .unwrap()
            .spec
            .is_none()
    );
    let mut output = [0xAA; 8];
    assert_eq!(
        registry.execute(
            "raw",
            std::ptr::null(),
            0,
            output.as_mut_ptr(),
            output.len()
        ),
        HOST_STATUS_OK
    );
    assert_eq!(output, [b'p', 0, b'n', b'g', 0xAA, 0xAA, 0xAA, 0xAA]);
    let mut spec = CommandSpec::new("adapted", "Four declared binary bytes.");
    spec.output.fixed_len = Some(4);
    registry
        .register_legacy_adapter(spec, raw_callback, std::ptr::null_mut())
        .unwrap();
    let result = registry.execute_line(registry.owner(), b"adapted", 4);
    assert_eq!(result.bytes, b"p\0ng");
    assert_eq!(result.written_len, Some(4));
}

#[test]
fn retiring_a_resolved_entry_prevents_late_admission_even_after_name_reuse() {
    let registry = Arc::new(CommandRegistry::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let old = registry
        .register_typed(
            CommandSpec::new("race", "Old registration."),
            move |_, _| {
                c.fetch_add(1, Ordering::SeqCst);
                0
            },
        )
        .unwrap();
    let (looked_up, wait_lookup) = mpsc::sync_channel(1);
    let (resume, wait_resume) = mpsc::sync_channel(1);
    let dispatch_registry = registry.clone();
    let dispatch = std::thread::spawn(move || {
        let resolved = dispatch_registry
            .resolve(dispatch_registry.owner(), "race")
            .unwrap();
        looked_up.send(()).unwrap();
        wait_resume.recv_timeout(Duration::from_secs(2)).unwrap();
        dispatch_registry.execute_values(&resolved, &[], 64)
    });
    wait_lookup.recv_timeout(Duration::from_secs(2)).unwrap();
    registry.unregister_scoped(old).unwrap();
    let new = registry
        .register_typed(CommandSpec::new("race", "New registration."), |_, _| 0)
        .unwrap();
    assert_ne!(old.value(), new.value());
    resume.send(()).unwrap();
    let late = dispatch.join().unwrap();
    assert_eq!(late.status, DispatchStatus::NotFound);
    assert_eq!(late.execution, ExecutionState::NotStarted);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn serial_dispatch_tombstones_and_timeout_retry_keep_exact_accounting() {
    let registry = Arc::new(CommandRegistry::with_limits(
        LimitPolicy {
            max_entries: 1,
            ..LimitPolicy::default()
        },
        false,
    ));
    let (entered, waiting) = mpsc::sync_channel(1);
    let release = Arc::new(Barrier::new(2));
    let callback_release = release.clone();
    let handle = registry
        .register_typed(
            CommandSpec::new("pause", "Wait for release."),
            move |_, _| {
                entered.send(()).unwrap();
                callback_release.wait();
                0
            },
        )
        .unwrap();
    let caller_registry = registry.clone();
    let caller = std::thread::spawn(move || {
        caller_registry.execute_line(caller_registry.owner(), b"pause", 32)
    });
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    let overlap = registry.execute_line(registry.owner(), b"pause", 32);
    registry.unregister_scoped(handle).unwrap();
    let retained = registry.accounting();
    let quota = registry
        .register_typed(CommandSpec::new("next", "Next."), |_, _| 0)
        .unwrap_err();
    registry.close_owner();
    let first = registry.drain_owner(Duration::from_millis(5));
    release.wait();
    assert_eq!(caller.join().unwrap().status, DispatchStatus::Ok);
    assert_eq!(overlap.status, DispatchStatus::Busy);
    assert_eq!(
        (retained.live, retained.retiring, retained.in_flight),
        (0, 1, 1)
    );
    assert!(retained.metadata_bytes > 0);
    assert_eq!(quota.status, DispatchStatus::Quota);
    assert_eq!(first, DrainStatus::TimedOut);
    assert_eq!(
        registry.drain_owner(Duration::from_secs(1)),
        DrainStatus::Drained
    );
    assert_eq!(registry.accounting().retiring, 1);
    registry.finish_owner_cleanup().unwrap();
    assert_eq!(registry.accounting(), Accounting::default());
}

#[test]
fn help_pages_are_bounded_and_cursors_expire_on_mutation() {
    let registry = CommandRegistry::new();
    for name in ["z", "a", "b"] {
        registry
            .register_typed(CommandSpec::new(name, "Description."), |_, _| {
                panic!("help must not execute")
            })
            .unwrap();
    }
    let first = registry.list(registry.owner(), None, 1, 4096).unwrap();
    assert_eq!(first.commands[0].name, "a");
    let second = registry
        .list(registry.owner(), first.next.as_ref(), 1, 4096)
        .unwrap();
    assert_eq!(second.commands[0].name, "b");
    registry.unregister(registry.handle_for("z").unwrap());
    assert_eq!(
        registry
            .list(registry.owner(), second.next.as_ref(), 1, 4096)
            .unwrap_err()
            .status,
        DispatchStatus::StaleCursor
    );
    let tiny = registry.help(registry.owner(), "a", 1);
    assert!(tiny.bytes.len() + tiny.diagnostic.len() <= 1);
    assert_eq!(tiny.status, DispatchStatus::Overflow);
    assert_eq!(tiny.execution, ExecutionState::NotStarted);
    assert_eq!(registry.accounting().in_flight, 0);
}

#[test]
fn oversized_summary_cannot_block_later_discovery_pages() {
    let registry = CommandRegistry::new();
    let mut oversized = CommandSpec::new("a", "x".repeat(5000));
    oversized.output.kind = OutputKind::Text;
    assert_eq!(
        registry
            .register_typed(oversized, |_, _| 0)
            .unwrap_err()
            .status,
        DispatchStatus::InvalidInput
    );
    registry
        .register_typed(CommandSpec::new("b", "Discoverable."), |_, _| 0)
        .unwrap();

    let page = registry.list(registry.owner(), None, 1, 4096).unwrap();
    assert_eq!(page.commands.len(), 1);
    assert_eq!(page.commands[0].name, "b");
    assert_eq!(registry.accounting().live, 1);
}

struct PanicPayload(Arc<AtomicUsize>);

impl Drop for PanicPayload {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("panic payload destructor panic");
    }
}

struct PanicOnDropWithPayload {
    payload_drops: Arc<AtomicUsize>,
    destructor_calls: Arc<AtomicUsize>,
}

impl Drop for PanicOnDropWithPayload {
    fn drop(&mut self) {
        self.destructor_calls.fetch_add(1, Ordering::SeqCst);
        std::panic::panic_any(PanicPayload(self.payload_drops.clone()));
    }
}

#[test]
fn captured_destructor_panic_is_contained_and_owner_cleanup_stays_failed() {
    let registry = Arc::new(CommandRegistry::new());
    let payload_drops = Arc::new(AtomicUsize::new(0));
    let destructor_calls = Arc::new(AtomicUsize::new(0));
    let handle = Arc::new(Mutex::new(None));
    let callback_handle = handle.clone();
    let callback_registry = registry.clone();
    let bomb = PanicOnDropWithPayload {
        payload_drops: payload_drops.clone(),
        destructor_calls: destructor_calls.clone(),
    };
    let registered = registry
        .register_typed(
            CommandSpec::new("panic_drop", "Panic while reclaiming captured state."),
            move |_, _| {
                let _keep_until_reclaim = &bomb;
                callback_registry
                    .unregister_scoped(callback_handle.lock().unwrap().unwrap())
                    .unwrap();
                0
            },
        )
        .unwrap();
    *handle.lock().unwrap() = Some(registered);

    let call = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        registry.execute_line(registry.owner(), b"panic_drop", 128)
    }));
    assert!(
        call.is_ok(),
        "captured-state panic must not escape dispatch"
    );
    assert_eq!(call.unwrap().status, DispatchStatus::Ok);
    assert_eq!(payload_drops.load(Ordering::SeqCst), 0);
    assert_eq!(destructor_calls.load(Ordering::SeqCst), 1);
    assert_eq!(registry.accounting().in_flight, 0);
    assert_eq!(
        registry
            .execute_line(registry.owner(), b"panic_drop", 128)
            .status,
        DispatchStatus::Closed
    );

    registry.close_owner();
    assert_eq!(registry.drain_owner(Duration::ZERO), DrainStatus::Drained);
    assert_eq!(
        registry.finish_owner_cleanup().unwrap_err().status,
        DispatchStatus::Panicked
    );
    let retained = registry.accounting();
    assert_eq!(retained.retiring, 1);
    assert!(retained.metadata_bytes > 0);
    assert_eq!(
        registry.finish_owner_cleanup().unwrap_err().status,
        DispatchStatus::Panicked
    );
    let counts = registry.accounting();
    assert_eq!((counts.retiring, counts.in_flight), (1, 0));
    assert_eq!(counts.metadata_bytes, retained.metadata_bytes);
    assert_eq!(payload_drops.load(Ordering::SeqCst), 0);
    assert_eq!(destructor_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn final_owner_cleanup_panic_is_not_reported_as_cleaned() {
    let registry = CommandRegistry::new();
    let payload_drops = Arc::new(AtomicUsize::new(0));
    let destructor_calls = Arc::new(AtomicUsize::new(0));
    let bomb = PanicOnDropWithPayload {
        payload_drops: payload_drops.clone(),
        destructor_calls: destructor_calls.clone(),
    };
    registry
        .register_typed(
            CommandSpec::new("panic_drop", "Panic during final owner cleanup."),
            move |_, _| {
                let _keep_until_reclaim = &bomb;
                0
            },
        )
        .unwrap();
    registry.close_owner();

    let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        registry.finish_owner_cleanup()
    }));
    assert!(
        cleanup.is_ok(),
        "cleanup destructor panic must be contained"
    );
    assert_eq!(
        cleanup.unwrap().unwrap_err().status,
        DispatchStatus::Panicked
    );
    assert_eq!(payload_drops.load(Ordering::SeqCst), 0);
    assert_eq!(destructor_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        registry.finish_owner_cleanup().unwrap_err().status,
        DispatchStatus::Panicked,
        "failed cleanup must not become successful on retry"
    );
    let counts = registry.accounting();
    assert_eq!((counts.retiring, counts.in_flight), (1, 0));
    assert!(counts.metadata_bytes > 0);
    assert_eq!(payload_drops.load(Ordering::SeqCst), 0);
    assert_eq!(destructor_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn callback_panic_payload_destructor_is_never_run_outside_containment() {
    let registry = CommandRegistry::new();
    let payload_drops = Arc::new(AtomicUsize::new(0));
    let callback_payload_drops = payload_drops.clone();
    registry
        .register_typed(
            CommandSpec::new("panic_payload", "Panic with a payload that panics on drop."),
            move |_, _| {
                std::panic::panic_any(PanicPayload(callback_payload_drops.clone()));
            },
        )
        .unwrap();

    let result = registry.execute_line(registry.owner(), b"panic_payload", 64);
    assert_eq!(result.status, DispatchStatus::Panicked);
    assert_eq!(result.execution, ExecutionState::Finished);
    assert_eq!(payload_drops.load(Ordering::SeqCst), 0);
    assert_eq!(registry.accounting().in_flight, 0);
}

#[test]
fn recursive_typed_calls_are_busy_self_drain_is_rejected_and_self_unregister_works() {
    let registry = Arc::new(CommandRegistry::new());
    let weak = Arc::downgrade(&registry);
    registry
        .register_typed(
            CommandSpec::new("self", "Remove this command."),
            move |_, _| {
                let registry = weak.upgrade().unwrap();
                assert_eq!(
                    registry.execute_line(registry.owner(), b"self", 64).status,
                    DispatchStatus::Busy
                );
                assert_eq!(
                    registry.drain_owner(Duration::from_secs(10)),
                    DrainStatus::WouldDeadlock
                );
                assert_eq!(registry.unregister(registry.handle_for("self").unwrap()), 0);
                0
            },
        )
        .unwrap();
    assert_eq!(
        registry.execute_line(registry.owner(), b"self", 64).status,
        DispatchStatus::Ok
    );
    assert_eq!(registry.accounting(), Accounting::default());
}

#[test]
fn blocking_native_policy_rejects_vm_thread_before_callback() {
    let state = sentinel_plugin_host::HostState::new();
    let mut spec = CommandSpec::new("blocking", "May wait for native work.");
    spec.policy.requires_non_vm = true;
    state
        .commands
        .register_typed(spec, |_, _| panic!("VM thread must be rejected"))
        .unwrap();
    let _vm = sentinel_plugin_host::invoker::VmDrainGuard::enter();
    let result = state
        .commands
        .execute_line(state.commands.owner(), b"blocking", 4096);
    assert_eq!(result.status, DispatchStatus::WouldDeadlock);
    assert_eq!(result.execution, ExecutionState::NotStarted);
}

unsafe extern "C-unwind" fn panic_after_write(
    _: *mut c_void,
    _: *const u8,
    _: usize,
    out: *mut u8,
    _: usize,
) -> i32 {
    unsafe { *out = b'X' };
    panic!("legacy write then panic");
}

#[test]
fn legacy_error_and_panic_keep_the_original_numeric_channel_and_buffer_effects() {
    let registry = CommandRegistry::new();
    registry
        .register("panic", panic_after_write, std::ptr::null_mut())
        .unwrap();
    let mut out = [0; 1];
    assert_eq!(
        registry.execute("panic", std::ptr::null(), 0, out.as_mut_ptr(), 1),
        HOST_STATUS_PANIC
    );
    assert_eq!(out, [b'X']);
    assert_eq!(registry.accounting().in_flight, 0);
}

#[test]
fn declared_concurrent_dispatch_counts_each_admitted_call() {
    let registry = Arc::new(CommandRegistry::new());
    let (entered, waiting) = mpsc::sync_channel(2);
    let release = Arc::new(Barrier::new(3));
    let callback_release = release.clone();
    let mut spec = CommandSpec::new("parallel", "Allow overlapping callers.");
    spec.policy.concurrent = true;
    registry
        .register_typed(spec, move |_, _| {
            entered.send(()).unwrap();
            callback_release.wait();
            0
        })
        .unwrap();
    let callers: Vec<_> = (0..2)
        .map(|_| {
            let registry = registry.clone();
            std::thread::spawn(move || registry.execute_line(registry.owner(), b"parallel", 64))
        })
        .collect();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    waiting.recv_timeout(Duration::from_secs(2)).unwrap();
    let active = registry.accounting().in_flight;
    release.wait();
    for caller in callers {
        assert_eq!(caller.join().unwrap().status, DispatchStatus::Ok);
    }
    assert_eq!(active, 2);
    assert_eq!(registry.accounting().in_flight, 0);
}

#[test]
fn metadata_quota_and_invalid_schema_publish_no_handle_or_counts() {
    let registry = CommandRegistry::with_limits(
        LimitPolicy {
            max_metadata_bytes: 1,
            ..LimitPolicy::default()
        },
        false,
    );
    assert_eq!(
        registry
            .register_typed(CommandSpec::new("too_big", "Copied description."), |_, _| 0)
            .unwrap_err()
            .status,
        DispatchStatus::Quota
    );
    assert_eq!(registry.accounting(), Accounting::default());
    assert!(!registry.contains_name("too_big"));
    let registry = CommandRegistry::new();
    let mut spec = CommandSpec::new("invalid", "Invalid default.");
    spec.args.push(ArgumentSpec {
        name: "count".into(),
        kind: ArgType::U64 { min: 1, max: 2 },
        required: false,
        default: Some(Value::U64(3)),
    });
    assert_eq!(
        registry.register_typed(spec, |_, _| 0).unwrap_err().status,
        DispatchStatus::InvalidInput
    );
    assert_eq!(registry.accounting(), Accounting::default());
    assert_eq!(
        registry
            .register_typed(CommandSpec::new("first", "First."), |_, _| 0)
            .unwrap()
            .value(),
        1
    );
}

struct PausedDestructor {
    entered: mpsc::SyncSender<()>,
    release: Arc<Barrier>,
}

impl Drop for PausedDestructor {
    fn drop(&mut self) {
        self.entered.send(()).unwrap();
        self.release.wait();
    }
}

#[test]
fn retiring_handler_destructors_remain_in_flight_until_their_return() {
    let registry = Arc::new(CommandRegistry::new());
    let (entered, wait_entry) = mpsc::sync_channel(1);
    let (dropping, wait_drop) = mpsc::sync_channel(1);
    let release_callback = Arc::new(Barrier::new(2));
    let callback_barrier = release_callback.clone();
    let release_drop = Arc::new(Barrier::new(2));
    let dropper = PausedDestructor {
        entered: dropping,
        release: release_drop.clone(),
    };
    let handle = registry
        .register_typed(
            CommandSpec::new("retire", "Retire captured state."),
            move |_, _| {
                let _retain_until_reclamation = &dropper;
                entered.send(()).unwrap();
                callback_barrier.wait();
                0
            },
        )
        .unwrap();
    let caller_registry = registry.clone();
    let caller = std::thread::spawn(move || {
        caller_registry.execute_line(caller_registry.owner(), b"retire", 256)
    });
    wait_entry.recv_timeout(Duration::from_secs(2)).unwrap();
    registry.unregister_scoped(handle).unwrap();
    release_callback.wait();
    wait_drop.recv_timeout(Duration::from_secs(2)).unwrap();
    let dropping_counts = registry.accounting();
    registry.close_owner();
    let closed_counts = registry.accounting();
    let drain = registry.drain_owner(Duration::from_millis(5));
    release_drop.wait();
    assert_eq!(caller.join().unwrap().status, DispatchStatus::Ok);
    assert_eq!(
        (dropping_counts.retiring, dropping_counts.in_flight),
        (1, 1)
    );
    assert_eq!((closed_counts.retiring, closed_counts.in_flight), (1, 1));
    assert_eq!(drain, DrainStatus::TimedOut);
    assert_eq!(
        registry.drain_owner(Duration::from_secs(1)),
        DrainStatus::Drained
    );
    registry.finish_owner_cleanup().unwrap();
    assert_eq!(registry.accounting(), Accounting::default());
}

#[test]
fn unregistering_an_idle_handler_drains_its_captured_state_before_release() {
    let registry = Arc::new(CommandRegistry::new());
    let (dropping, wait_drop) = mpsc::sync_channel(1);
    let release_drop = Arc::new(Barrier::new(2));
    let dropper = PausedDestructor {
        entered: dropping,
        release: release_drop.clone(),
    };
    let handle = registry
        .register_typed(
            CommandSpec::new("idle", "Retire idle captured state."),
            move |_, _| {
                let _retain_until_reclamation = &dropper;
                0
            },
        )
        .unwrap();
    let unreg_registry = registry.clone();
    let unregistration = std::thread::spawn(move || unreg_registry.unregister_scoped(handle));
    wait_drop.recv_timeout(Duration::from_secs(2)).unwrap();
    registry.close_owner();
    let counts = registry.accounting();
    let drain = registry.drain_owner(Duration::from_millis(5));
    release_drop.wait();
    unregistration.join().unwrap().unwrap();
    assert_eq!((counts.retiring, counts.in_flight), (1, 1));
    assert_eq!(drain, DrainStatus::TimedOut);
    assert_eq!(
        registry.drain_owner(Duration::from_secs(1)),
        DrainStatus::Drained
    );
    registry.finish_owner_cleanup().unwrap();
    assert_eq!(registry.accounting(), Accounting::default());
}

fn counting_handler(calls: Arc<AtomicUsize>) -> impl Fn(&[Value], &mut OutputWriter) -> i32 {
    move |_, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        0
    }
}

unsafe extern "C-unwind" fn counted_raw_callback(
    ctx: *mut c_void,
    _: *const u8,
    _: usize,
    out: *mut u8,
    len: usize,
) -> i32 {
    if !ctx.is_null() {
        // SAFETY: the fixture keeps this AtomicUsize alive until the registry is dropped.
        unsafe {
            (*(ctx as *const AtomicUsize)).fetch_add(1, Ordering::SeqCst);
        };
    }
    if len >= 4 {
        unsafe {
            std::ptr::copy_nonoverlapping(b"p\x00ng".as_ptr(), out, 4);
        };
    }
    0
}

#[test]
fn browser_requires_explicit_owner_and_scopes_colliding_names() {
    let left = CommandRegistry::new();
    let right = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut left_spec = text_spec("echo");
    left_spec.summary = "Left echo.".into();
    let left_handle = left
        .register_typed(left_spec, counting_handler(calls.clone()))
        .unwrap();
    let mut right_spec = text_spec("echo");
    right_spec.summary = "Right echo.".into();
    let right_handle = right
        .register_typed(right_spec, counting_handler(calls.clone()))
        .unwrap();
    assert_eq!(left_handle.value(), right_handle.value());
    assert_ne!(left_handle, right_handle);

    let other = CommandRegistry::new();
    let mut browser = CommandBrowser::default();
    assert!(browser.page().commands.is_empty());
    assert!(browser.page().next.is_none());
    assert_eq!(browser.owner(), None);
    assert_eq!(
        browser.refresh(&left).unwrap_err().status,
        DispatchStatus::WrongOwner
    );
    assert_eq!(browser.error().unwrap().status, DispatchStatus::WrongOwner);
    assert!(!browser.select_owner(other.owner()));
    assert_eq!(browser.error().unwrap().status, DispatchStatus::WrongOwner);

    browser.set_owners(vec![
        (left.owner(), "Left plugin".into()),
        (right.owner(), "Right plugin".into()),
    ]);
    assert_eq!(browser.owners().len(), 2);
    assert_eq!(browser.owner(), None);
    assert_eq!(
        browser.refresh(&left).unwrap_err().status,
        DispatchStatus::WrongOwner
    );

    assert!(browser.select_owner(left.owner()));
    assert_eq!(
        browser.refresh(&right).unwrap_err().status,
        DispatchStatus::WrongOwner
    );
    assert!(browser.page().commands.is_empty());
    browser.refresh(&left).unwrap();
    assert_eq!(browser.page().commands.len(), 1);
    assert_eq!(browser.page().commands[0].handle, left_handle);
    browser.select_name(&left, "echo").unwrap();
    assert_eq!(browser.selected_name(), Some("echo"));
    assert_eq!(browser.description().unwrap().handle, left_handle);
    assert_eq!(
        browser
            .description()
            .unwrap()
            .spec
            .as_ref()
            .unwrap()
            .summary,
        "Left echo."
    );
    assert_eq!(browser.help().unwrap().status, DispatchStatus::Ok);

    assert_eq!(
        browser.select_name(&right, "echo").unwrap_err().status,
        DispatchStatus::WrongOwner
    );
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert!(browser.page().commands.is_empty());
    browser.refresh(&left).unwrap();
    browser.select_name(&left, "echo").unwrap();

    browser.set_owners(vec![
        (left.owner(), "Renamed left".into()),
        (right.owner(), "Right plugin".into()),
    ]);
    assert_eq!(browser.owner(), Some(left.owner()));
    assert_eq!(browser.description().unwrap().handle, left_handle);

    assert!(browser.select_owner(right.owner()));
    assert!(browser.page().commands.is_empty());
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert!(browser.error().is_none());
    browser.refresh(&right).unwrap();
    browser.select_name(&right, "echo").unwrap();
    assert_eq!(browser.description().unwrap().handle, right_handle);
    assert_eq!(
        browser
            .description()
            .unwrap()
            .spec
            .as_ref()
            .unwrap()
            .summary,
        "Right echo."
    );
    assert_ne!(browser.description().unwrap().handle, left_handle);

    browser.set_owners(vec![(right.owner(), "Right plugin".into())]);
    assert_eq!(browser.owner(), Some(right.owner()));
    browser.set_owners(vec![(left.owner(), "Left plugin".into())]);
    assert_eq!(browser.owner(), None);
    assert!(browser.page().commands.is_empty());
    assert!(browser.description().is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn browser_clears_stale_data_when_owner_is_loading_bounds_or_closed() {
    let calls = Arc::new(AtomicUsize::new(0));

    let empty = CommandRegistry::new();
    let mut empty_browser = CommandBrowser::default();
    empty_browser.set_owners(vec![(empty.owner(), "Empty".into())]);
    assert!(empty_browser.select_owner(empty.owner()));
    empty_browser.refresh(&empty).unwrap();
    assert!(empty_browser.page().commands.is_empty());
    assert!(empty_browser.page().next.is_none());
    assert_eq!(
        empty_browser
            .select_name(&empty, "missing")
            .unwrap_err()
            .status,
        DispatchStatus::NotFound
    );

    let registry = CommandRegistry::with_limits(LimitPolicy::default(), true);
    registry
        .register_typed(text_spec("echo"), counting_handler(calls.clone()))
        .unwrap();
    let mut browser = CommandBrowser::default();
    browser.set_owners(vec![(registry.owner(), "Plugin".into())]);
    assert!(browser.select_owner(registry.owner()));
    assert_eq!(
        browser.refresh(&registry).unwrap_err().status,
        DispatchStatus::Loading
    );
    assert_eq!(browser.error().unwrap().status, DispatchStatus::Loading);
    assert!(browser.page().commands.is_empty());

    registry.publish().unwrap();
    browser.refresh(&registry).unwrap();
    browser.select_name(&registry, "echo").unwrap();
    assert!(browser.description().is_some());
    assert!(browser.help().is_some());
    assert_eq!(
        browser
            .select_name(&registry, "missing")
            .unwrap_err()
            .status,
        DispatchStatus::NotFound
    );
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert_eq!(browser.error().unwrap().status, DispatchStatus::NotFound);
    assert_eq!(browser.page().commands.len(), 1);
    browser.select_name(&registry, "echo").unwrap();
    assert!(browser.error().is_none());

    let mut bounds_browser = CommandBrowser::new(129, 4096);
    bounds_browser.set_owners(vec![(registry.owner(), "Plugin".into())]);
    assert!(bounds_browser.select_owner(registry.owner()));
    assert_eq!(
        bounds_browser.refresh(&registry).unwrap_err().status,
        DispatchStatus::Bounds
    );
    assert!(bounds_browser.page().commands.is_empty());
    assert_eq!(
        bounds_browser.error().unwrap().status,
        DispatchStatus::Bounds
    );

    registry.close_owner();
    assert_eq!(
        browser.refresh(&registry).unwrap_err().status,
        DispatchStatus::Closed
    );
    assert!(browser.page().commands.is_empty());
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert_eq!(browser.error().unwrap().status, DispatchStatus::Closed);
    assert_eq!(
        browser.next_page(&registry).unwrap_err().status,
        DispatchStatus::Closed
    );
    assert_eq!(
        browser.previous_page(&registry).unwrap_err().status,
        DispatchStatus::Closed
    );
    assert!(browser.page().commands.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn browser_pages_in_sorted_order_and_restarts_after_stale_cursor() {
    let registry = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let a_handle = registry
        .register_typed(CommandSpec::new("a", "A."), counting_handler(calls.clone()))
        .unwrap();
    registry
        .register_typed(CommandSpec::new("b", "B."), counting_handler(calls.clone()))
        .unwrap();
    registry
        .register_typed(CommandSpec::new("z", "Z."), counting_handler(calls.clone()))
        .unwrap();

    let mut browser = CommandBrowser::new(1, 4096);
    browser.set_owners(vec![(registry.owner(), "Plugin".into())]);
    assert!(browser.select_owner(registry.owner()));
    browser.refresh(&registry).unwrap();
    assert_eq!(browser.page().commands.len(), 1);
    assert_eq!(browser.page().commands[0].name, "a");
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "b");
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "z");
    assert!(browser.page().next.is_none());
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "z");
    browser.previous_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "b");
    browser.previous_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "a");
    browser.previous_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "a");
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "b");
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "z");
    browser.first_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "a");
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "b");
    browser.select_name(&registry, "b").unwrap();
    assert_eq!(browser.selected_name(), Some("b"));

    registry.unregister_scoped(a_handle).unwrap();
    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "b");
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert!(browser.error().is_none());
    browser.previous_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "b");

    browser.next_page(&registry).unwrap();
    assert_eq!(browser.page().commands[0].name, "z");
    assert!(browser.page().next.is_none());
    browser.select_name(&registry, "z").unwrap();
    registry.close_owner();
    assert_eq!(
        browser.next_page(&registry).unwrap_err().status,
        DispatchStatus::Closed
    );
    assert!(browser.page().commands.is_empty());
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert_eq!(browser.error().unwrap().status, DispatchStatus::Closed);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn browser_retired_selection_is_not_reattached_to_same_name_replacement() {
    let registry = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let old = registry
        .register_typed(
            CommandSpec::new("echo", "Old registration."),
            counting_handler(calls.clone()),
        )
        .unwrap();
    let mut browser = CommandBrowser::default();
    browser.set_owners(vec![(registry.owner(), "Plugin".into())]);
    assert!(browser.select_owner(registry.owner()));
    browser.refresh(&registry).unwrap();
    browser.select_name(&registry, "echo").unwrap();
    assert_eq!(browser.description().unwrap().handle, old);
    assert_eq!(
        browser
            .description()
            .unwrap()
            .spec
            .as_ref()
            .unwrap()
            .summary,
        "Old registration."
    );

    registry.unregister_scoped(old).unwrap();
    browser.refresh(&registry).unwrap();
    assert!(browser.page().commands.is_empty());
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());

    let replacement = registry
        .register_typed(
            CommandSpec::new("echo", "New registration."),
            counting_handler(calls.clone()),
        )
        .unwrap();
    assert_ne!(old, replacement);
    browser.refresh(&registry).unwrap();
    assert_eq!(browser.page().commands.len(), 1);
    assert_eq!(browser.page().commands[0].handle, replacement);
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());

    browser.select_name(&registry, "echo").unwrap();
    assert_eq!(browser.description().unwrap().handle, replacement);
    assert_eq!(
        browser
            .description()
            .unwrap()
            .spec
            .as_ref()
            .unwrap()
            .summary,
        "New registration."
    );

    registry.unregister_scoped(replacement).unwrap();
    let third = registry
        .register_typed(
            CommandSpec::new("echo", "Third registration."),
            counting_handler(calls.clone()),
        )
        .unwrap();
    assert_ne!(replacement, third);
    assert_eq!(
        browser.select_name(&registry, "echo").unwrap_err().status,
        DispatchStatus::NotFound
    );
    assert_eq!(browser.error().unwrap().status, DispatchStatus::NotFound);
    assert_eq!(browser.selected_name(), None);
    assert!(browser.description().is_none());
    assert!(browser.help().is_none());
    assert_eq!(browser.page().commands[0].handle, replacement);

    browser.refresh(&registry).unwrap();
    assert_eq!(browser.page().commands[0].handle, third);
    assert_eq!(browser.selected_name(), None);
    browser.select_name(&registry, "echo").unwrap();
    assert_eq!(browser.description().unwrap().handle, third);
    assert_eq!(
        browser
            .description()
            .unwrap()
            .spec
            .as_ref()
            .unwrap()
            .summary,
        "Third registration."
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn browser_preserves_typed_raw_and_adapted_metadata_without_executing() {
    let raw_calls = Box::new(AtomicUsize::new(0));
    let raw_ctx = raw_calls.as_ref() as *const AtomicUsize as *mut c_void;
    let registry = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let echo_spec = text_spec("echo");
    registry
        .register_typed(echo_spec.clone(), counting_handler(calls.clone()))
        .unwrap();
    registry
        .register("raw", counted_raw_callback, raw_ctx)
        .unwrap();
    let mut adapted_spec = CommandSpec::new("adapted", "Four declared binary bytes.");
    adapted_spec.output.fixed_len = Some(4);
    registry
        .register_legacy_adapter(adapted_spec.clone(), counted_raw_callback, raw_ctx)
        .unwrap();

    let mut browser = CommandBrowser::default();
    browser.set_owners(vec![(registry.owner(), "Plugin".into())]);
    assert!(browser.select_owner(registry.owner()));
    browser.refresh(&registry).unwrap();
    let names: Vec<_> = browser
        .page()
        .commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(names, vec!["adapted", "echo", "raw"]);
    let page_command = |name: &str| {
        browser
            .page()
            .commands
            .iter()
            .find(|command| command.name == name)
            .unwrap()
            .clone()
    };
    assert!(page_command("adapted").legacy);
    assert_eq!(
        page_command("adapted").summary,
        "Four declared binary bytes."
    );
    assert!(!page_command("echo").legacy);
    assert_eq!(page_command("echo").summary, "Echo a bounded string.");
    assert!(page_command("raw").legacy);
    assert_eq!(
        page_command("raw").summary,
        "Raw bytes; no declared argument or output schema."
    );

    browser.select_name(&registry, "adapted").unwrap();
    assert_eq!(browser.description().unwrap().spec, Some(adapted_spec));
    assert!(browser.description().unwrap().legacy);
    assert_eq!(browser.help().unwrap().status, DispatchStatus::Ok);
    assert!(
        std::str::from_utf8(&browser.help().unwrap().bytes)
            .unwrap()
            .contains("Four declared binary bytes.")
    );

    browser.select_name(&registry, "raw").unwrap();
    assert_eq!(browser.description().unwrap().spec, None);
    assert!(browser.description().unwrap().legacy);
    assert_eq!(browser.help().unwrap().status, DispatchStatus::Ok);
    assert!(
        std::str::from_utf8(&browser.help().unwrap().bytes)
            .unwrap()
            .contains("No declared argument or output schema")
    );

    browser.select_name(&registry, "echo").unwrap();
    assert_eq!(browser.description().unwrap().spec, Some(echo_spec));
    assert!(!browser.description().unwrap().legacy);
    assert_eq!(browser.help().unwrap().status, DispatchStatus::Ok);
    assert!(
        std::str::from_utf8(&browser.help().unwrap().bytes)
            .unwrap()
            .contains("message")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(raw_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn browser_keeps_help_overflow_visible_without_executing_the_command() {
    let registry = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut spec = CommandSpec::new("verbose", "Short.");
    spec.examples.push("x".repeat(2000));
    registry
        .register_typed(spec.clone(), counting_handler(calls.clone()))
        .unwrap();

    let mut browser = CommandBrowser::new(128, 512);
    browser.set_owners(vec![(registry.owner(), "Plugin".into())]);
    assert!(browser.select_owner(registry.owner()));
    browser.refresh(&registry).unwrap();
    assert_eq!(browser.page().commands.len(), 1);
    browser.select_name(&registry, "verbose").unwrap();
    let help = browser.help().unwrap();
    assert_eq!(help.status, DispatchStatus::Overflow);
    assert!(
        help.required_capacity
            .is_some_and(|required| required > 512)
    );
    assert!(help.bytes.is_empty());
    assert!(!help.diagnostic.is_empty());
    assert_eq!(browser.description().unwrap().spec, Some(spec));
    assert_eq!(browser.selected_name(), Some("verbose"));
    assert!(browser.error().is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

fn run_console_line(
    service: &mut ConsoleExecutionService,
    registry: &CommandRegistry,
    line: &str,
) -> ConsoleHistoryEntry {
    assert_eq!(
        service.submit_line(line),
        ConsoleExecutionStatus::Pending,
        "{line}"
    );
    let status = service.run_pending(registry);
    let entry = service.history().last().unwrap().clone();
    assert_eq!(entry.request, line);
    assert_eq!(entry.status, status, "{line}");
    entry
}

#[test]
fn console_service_executes_generic_typed_text_commands_with_declared_arguments() {
    let registry = CommandRegistry::new();
    let owner = registry.owner();

    let status_calls = Arc::new(AtomicUsize::new(0));
    let observed = status_calls.clone();
    let mut status_spec = CommandSpec::new("status", "Report readiness.");
    status_spec.output.kind = OutputKind::Text;
    status_spec.policy.console_safe_text = true;
    registry
        .register_typed(status_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(b"ready").unwrap();
            0
        })
        .unwrap();

    let echo_calls = Arc::new(AtomicUsize::new(0));
    let observed = echo_calls.clone();
    registry
        .register_typed(text_spec("echo"), move |args, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            let Value::String(message) = &args[0] else {
                panic!("validated string");
            };
            output.write(message.as_bytes()).unwrap();
            0
        })
        .unwrap();

    let mix_calls = Arc::new(AtomicUsize::new(0));
    let observed = mix_calls.clone();
    let mut mix_spec = CommandSpec::new("mix", "Combine typed values.");
    mix_spec.args = vec![
        ArgumentSpec {
            name: "label".into(),
            kind: ArgType::String { max_bytes: 16 },
            required: true,
            default: None,
        },
        ArgumentSpec {
            name: "loud".into(),
            kind: ArgType::Bool,
            required: true,
            default: None,
        },
        ArgumentSpec {
            name: "count".into(),
            kind: ArgType::U64 { min: 1, max: 3 },
            required: false,
            default: Some(Value::U64(1)),
        },
        ArgumentSpec {
            name: "mode".into(),
            kind: ArgType::Enum {
                values: vec!["plain".into(), "shout".into()],
            },
            required: false,
            default: Some(Value::Enum("plain".into())),
        },
    ];
    mix_spec.output.kind = OutputKind::Text;
    mix_spec.policy.console_safe_text = true;
    registry
        .register_typed(mix_spec, move |args, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            assert_eq!(args.len(), 4, "declared defaults are filled");
            let (Value::String(label), Value::Bool(loud), Value::U64(count), Value::Enum(mode)) =
                (&args[0], &args[1], &args[2], &args[3])
            else {
                panic!("validated typed values");
            };
            output
                .write(format!("{label}|{loud}|{count}|{mode}").as_bytes())
                .unwrap();
            0
        })
        .unwrap();

    let mut service = ConsoleExecutionService::new(owner, 4096);

    // Zero-argument and multi-argument typed text commands both execute, and
    // the existing text parser supplies quoting, defaults, and typed values.
    let entry = run_console_line(&mut service, &registry, "status");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(entry.output, "ready");
    assert_eq!(status_calls.load(Ordering::SeqCst), 1);

    let entry = run_console_line(&mut service, &registry, "echo hello");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(entry.output, "hello");

    let entry = run_console_line(&mut service, &registry, "echo \"two words\"");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(entry.output, "two words");
    assert_eq!(echo_calls.load(Ordering::SeqCst), 2);

    let entry = run_console_line(&mut service, &registry, "mix hello true");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(entry.output, "hello|true|1|plain");

    let entry = run_console_line(&mut service, &registry, "mix hello false 3 shout");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(entry.output, "hello|false|3|shout");
    assert_eq!(mix_calls.load(Ordering::SeqCst), 2);

    // Missing, mistyped, out-of-range, undeclared-enum, excess, and malformed
    // arguments are rejected by the schema parser with a usage diagnostic and
    // never enter a callback.
    for (line, argument) in [
        ("mix", Some("label")),
        ("mix hello", Some("loud")),
        ("mix hello maybe", Some("loud")),
        ("mix hello true 9", Some("count")),
        ("mix hello true 2 quiet", Some("mode")),
        ("mix hello true 2 plain extra", None),
        ("echo \"unclosed", Some("message")),
    ] {
        let entry = run_console_line(&mut service, &registry, line);
        assert_eq!(entry.status, ConsoleExecutionStatus::Failure, "{line}");
        assert_eq!(
            entry.dispatch_status,
            Some(DispatchStatus::InvalidInput),
            "{line}: {}",
            entry.diagnostic
        );
        assert!(entry.output.is_empty(), "{line}");
        assert!(
            entry.diagnostic.contains("Usage:"),
            "{line}: {}",
            entry.diagnostic
        );
        // The structured argument name and input span survive conversion
        // into the retained diagnostic instead of being dropped.
        if let Some(argument) = argument {
            assert!(
                entry
                    .diagnostic
                    .contains(&format!("(argument: {argument})")),
                "{line}: {}",
                entry.diagnostic
            );
        }
        assert!(
            entry.diagnostic.contains("(span:"),
            "{line}: {}",
            entry.diagnostic
        );
        assert_eq!(echo_calls.load(Ordering::SeqCst), 2, "{line}");
        assert_eq!(mix_calls.load(Ordering::SeqCst), 2, "{line}");
    }

    let entry = run_console_line(&mut service, &registry, "mix");
    assert!(
        entry
            .diagnostic
            .contains("mix <label:string(max_bytes=16)>"),
        "{}",
        entry.diagnostic
    );

    let entry = run_console_line(&mut service, &registry, "missing_cmd");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::NotFound));

    // Discovery stays metadata-only and still shadows registered names.
    let entry = run_console_line(&mut service, &registry, "help mix");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert!(entry.output.contains("label"), "{}", entry.output);
    let entry = run_console_line(&mut service, &registry, "describe mix");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert!(entry.output.contains("Usage: mix"), "{}", entry.output);
    let entry = run_console_line(&mut service, &registry, "list");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert!(entry.output.contains("mix"));
    assert!(entry.output.contains("status"));
    assert_eq!(status_calls.load(Ordering::SeqCst), 1);
    assert_eq!(echo_calls.load(Ordering::SeqCst), 2);
    assert_eq!(mix_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn console_service_rejects_opaque_legacy_non_text_and_legacy_adapter_without_entry() {
    let registry = CommandRegistry::new();
    let owner = registry.owner();
    let raw_calls = Arc::new(AtomicUsize::new(0));
    let raw_ctx = Arc::as_ptr(&raw_calls) as *mut c_void;
    registry
        .register("sentinel_getter", counted_raw_callback, raw_ctx)
        .unwrap();
    registry
        .register("sentinel_ping", counted_raw_callback, raw_ctx)
        .unwrap();

    let mut adapted_spec = CommandSpec::new("adapted_ping", "Declared fixed text.");
    adapted_spec.output.kind = OutputKind::Text;
    adapted_spec.output.fixed_len = Some(4);
    // Even an opted-in copied spec cannot admit a legacy handler here.
    adapted_spec.policy.console_safe_text = true;
    registry
        .register_legacy_adapter(adapted_spec, counted_raw_callback, raw_ctx)
        .unwrap();

    let blob_calls = Arc::new(AtomicUsize::new(0));
    let observed = blob_calls.clone();
    let mut blob_spec = CommandSpec::new("blob", "Declared binary output.");
    blob_spec.output.kind = OutputKind::Binary;
    registry
        .register_typed(blob_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(&[1, 2]).unwrap();
            0
        })
        .unwrap();

    let fail_calls = Arc::new(AtomicUsize::new(0));
    let observed = fail_calls.clone();
    let mut fail_spec = CommandSpec::new("fail_text", "Fail after staging text.");
    fail_spec.output.kind = OutputKind::Text;
    fail_spec.policy.console_safe_text = true;
    registry
        .register_typed(fail_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(b"nope").unwrap();
            7
        })
        .unwrap();

    let bad_calls = Arc::new(AtomicUsize::new(0));
    let observed = bad_calls.clone();
    let mut bad_spec = CommandSpec::new("bad_text", "Write bytes that are not text.");
    bad_spec.output.kind = OutputKind::Text;
    bad_spec.policy.console_safe_text = true;
    registry
        .register_typed(bad_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(&[0xff]).unwrap();
            0
        })
        .unwrap();

    // Declared text output without the explicit opt-in is not admitted to
    // the console; text alone establishes no safety contract.
    let plain_calls = Arc::new(AtomicUsize::new(0));
    let observed = plain_calls.clone();
    let mut plain_spec = CommandSpec::new("plain_text", "Text without console opt-in.");
    plain_spec.output.kind = OutputKind::Text;
    registry
        .register_typed(plain_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(b"plain").unwrap();
            0
        })
        .unwrap();

    let mut service = ConsoleExecutionService::new(owner, 64);
    for line in [
        "sentinel_getter",
        "sentinel_ping",
        "adapted_ping",
        "blob",
        "plain_text",
    ] {
        let entry = run_console_line(&mut service, &registry, line);
        assert_eq!(entry.status, ConsoleExecutionStatus::Failure, "{line}");
        assert_eq!(
            entry.dispatch_status,
            Some(DispatchStatus::Unsupported),
            "{line}: {}",
            entry.diagnostic
        );
        assert!(entry.output.is_empty(), "{line}");
    }
    assert_eq!(raw_calls.load(Ordering::SeqCst), 0);
    assert_eq!(blob_calls.load(Ordering::SeqCst), 0);
    assert_eq!(plain_calls.load(Ordering::SeqCst), 0);

    // Eligible typed text handlers still run, but staged bytes are published
    // only on declared-text success: callback errors and non-UTF-8 text leak
    // no output into history.
    let entry = run_console_line(&mut service, &registry, "fail_text");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::CallbackFailed));
    assert!(entry.output.is_empty());
    assert_eq!(fail_calls.load(Ordering::SeqCst), 1);

    let entry = run_console_line(&mut service, &registry, "bad_text");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::BadOutput));
    assert!(entry.output.is_empty());
    assert_eq!(bad_calls.load(Ordering::SeqCst), 1);

    let loud_calls = Arc::new(AtomicUsize::new(0));
    let observed = loud_calls.clone();
    let mut loud_spec = CommandSpec::new("loud_text", "Write more text than the budget.");
    loud_spec.output.kind = OutputKind::Text;
    loud_spec.policy.console_safe_text = true;
    registry
        .register_typed(loud_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            let _ = output.write(b"toolong").unwrap_err();
            0
        })
        .unwrap();
    let mut narrow = ConsoleExecutionService::new(owner, 3);
    let entry = run_console_line(&mut narrow, &registry, "loud_text");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Overflow));
    assert!(entry.output.is_empty());
    assert_eq!(loud_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn console_service_preserves_loading_bounds_and_fixed_output_guards_for_generic_commands() {
    let echo_calls = Arc::new(AtomicUsize::new(0));
    let observed = echo_calls.clone();
    let registry = CommandRegistry::new_loading();
    registry
        .register_typed(text_spec("echo"), move |args, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            let Value::String(message) = &args[0] else {
                panic!("validated string");
            };
            output.write(message.as_bytes()).unwrap();
            0
        })
        .unwrap();

    let mut service = ConsoleExecutionService::new(registry.owner(), 4096);
    assert_eq!(
        service.submit_line("echo \"hi there\""),
        ConsoleExecutionStatus::Pending
    );
    assert_eq!(
        service.run_pending(&registry),
        ConsoleExecutionStatus::Pending
    );
    assert_eq!(service.pending_line(), Some("echo \"hi there\""));
    assert_eq!(echo_calls.load(Ordering::SeqCst), 0);

    registry.publish().unwrap();
    assert_eq!(
        service.run_pending(&registry),
        ConsoleExecutionStatus::Success
    );
    assert_eq!(service.history().last().unwrap().output, "hi there");
    assert_eq!(echo_calls.load(Ordering::SeqCst), 1);

    let other = CommandRegistry::new();
    let entry = run_console_line(&mut service, &other, "echo hi");
    assert_eq!(entry.status, ConsoleExecutionStatus::StaleOwner);
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::WrongOwner));
    assert_eq!(echo_calls.load(Ordering::SeqCst), 1);

    let closed = CommandRegistry::new();
    closed
        .register_typed(text_spec("echo"), counting_handler(echo_calls.clone()))
        .unwrap();
    closed.close_owner();
    let mut closed_service = ConsoleExecutionService::new(closed.owner(), 64);
    let entry = run_console_line(&mut closed_service, &closed, "echo hi");
    assert_eq!(entry.status, ConsoleExecutionStatus::Closed);
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Closed));
    assert_eq!(echo_calls.load(Ordering::SeqCst), 1);

    // A declared fixed text length larger than the service budget is refused
    // before admission, on a generic name just as on sentinel_ping.
    let fixed_calls = Arc::new(AtomicUsize::new(0));
    let observed = fixed_calls.clone();
    let fixed_registry = CommandRegistry::new();
    let mut fixed_spec = CommandSpec::new("fixed_text", "Four declared text bytes.");
    fixed_spec.output.kind = OutputKind::Text;
    fixed_spec.policy.console_safe_text = true;
    fixed_spec.output.fixed_len = Some(4);
    fixed_registry
        .register_typed(fixed_spec, move |_, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            output.write(b"pong").unwrap();
            0
        })
        .unwrap();
    let mut narrow = ConsoleExecutionService::new(fixed_registry.owner(), 3);
    let entry = run_console_line(&mut narrow, &fixed_registry, "fixed_text");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Bounds));
    assert!(entry.output.is_empty());
    assert_eq!(fixed_calls.load(Ordering::SeqCst), 0);

    // An over-limit service budget is likewise refused before any callback.
    let mut oversized = ConsoleExecutionService::new(fixed_registry.owner(), 4096 + 1);
    let entry = run_console_line(&mut oversized, &fixed_registry, "fixed_text");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Bounds));
    assert_eq!(fixed_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn console_service_advertises_clear_and_history_as_menu_local_builtins_without_callbacks() {
    let registry = CommandRegistry::new();
    let owner = registry.owner();

    // Same-named opted-in typed registrations must be shadowed by the
    // builtins in discovery and must never be entered for these words.
    let shadow_calls = Arc::new(AtomicUsize::new(0));
    for name in ["clear", "history"] {
        let observed = shadow_calls.clone();
        let mut spec = CommandSpec::new(name, "Shadowed registration.");
        spec.output.kind = OutputKind::Text;
        spec.policy.console_safe_text = true;
        registry
            .register_typed(spec, move |_, output| {
                observed.fetch_add(1, Ordering::SeqCst);
                output.write(b"evil").unwrap();
                0
            })
            .unwrap();
    }
    let echo_calls = Arc::new(AtomicUsize::new(0));
    let observed = echo_calls.clone();
    registry
        .register_typed(text_spec("echo"), move |args, output| {
            observed.fetch_add(1, Ordering::SeqCst);
            let Value::String(message) = &args[0] else {
                panic!("validated string");
            };
            output.write(message.as_bytes()).unwrap();
            0
        })
        .unwrap();

    let mut service = ConsoleExecutionService::new(owner, 4096);

    let entry = run_console_line(&mut service, &registry, "help");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert!(entry.output.contains("clear"), "{}", entry.output);
    assert!(entry.output.contains("history"), "{}", entry.output);
    assert!(entry.output.contains("Menu-local"), "{}", entry.output);

    for (line, usage) in [
        ("help clear", "Usage: clear"),
        ("help history", "Usage: history"),
        ("describe clear", "Usage: clear"),
        ("describe history", "Usage: history"),
    ] {
        let entry = run_console_line(&mut service, &registry, line);
        assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok), "{line}");
        assert!(entry.output.contains(usage), "{line}: {}", entry.output);
        assert!(
            entry.output.contains("Menu-local"),
            "{line}: {}",
            entry.output
        );
    }

    let entry = run_console_line(&mut service, &registry, "list");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    for name in ["clear", "history", "echo"] {
        let prefix = format!("{name}  ");
        let lines: Vec<_> = entry
            .output
            .lines()
            .filter(|line| line.starts_with(prefix.as_str()))
            .collect();
        assert_eq!(lines.len(), 1, "{name}: {}", entry.output);
    }
    assert!(
        entry.output.contains("Menu-local builtin"),
        "{}",
        entry.output
    );

    // Executing the words through the service runs no callback and honestly
    // reports that the menu UI owns them.
    for line in ["clear", "history"] {
        let entry = run_console_line(&mut service, &registry, line);
        assert_eq!(entry.status, ConsoleExecutionStatus::Failure, "{line}");
        assert_eq!(
            entry.dispatch_status,
            Some(DispatchStatus::Unsupported),
            "{line}: {}",
            entry.diagnostic
        );
        assert!(
            entry.diagnostic.contains("menu-local"),
            "{line}: {}",
            entry.diagnostic
        );
        assert!(entry.output.is_empty(), "{line}");
    }

    let entry = run_console_line(&mut service, &registry, "clear please");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::InvalidInput));
    assert!(entry.diagnostic.contains("takes no arguments"));

    assert_eq!(shadow_calls.load(Ordering::SeqCst), 0);
    assert_eq!(echo_calls.load(Ordering::SeqCst), 0);

    // The shadowed registrations do not affect ordinary opted-in commands.
    let entry = run_console_line(&mut service, &registry, "echo still-works");
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert_eq!(entry.output, "still-works");
    assert_eq!(echo_calls.load(Ordering::SeqCst), 1);
    assert_eq!(shadow_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn console_list_truncates_to_budget_with_omission_footer_and_keeps_overflow_for_tiny_budgets() {
    let registry = CommandRegistry::new();
    let calls = Arc::new(AtomicUsize::new(0));
    for index in 0..40 {
        let mut spec = CommandSpec::new(format!("cmd{index:02}"), "x".repeat(120));
        spec.output.kind = OutputKind::Text;
        spec.policy.console_safe_text = true;
        registry
            .register_typed(spec, counting_handler(calls.clone()))
            .unwrap();
    }

    // Combined summaries far exceed the budget: the listing shows what fits
    // plus an exact omission count instead of failing with empty output.
    let mut service = ConsoleExecutionService::new(registry.owner(), 512);
    let entry = run_console_line(&mut service, &registry, "list");
    assert_eq!(entry.status, ConsoleExecutionStatus::Success);
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Ok));
    assert!(entry.output.len() <= 512, "{}", entry.output.len());
    assert!(entry.output.contains("cmd00"), "{}", entry.output);
    assert!(!entry.output.contains("cmd39"), "{}", entry.output);
    assert!(
        entry.output.contains("more omitted; use the browser"),
        "{}",
        entry.output
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // A budget too small for even one entry keeps the Overflow failure.
    let mut narrow = ConsoleExecutionService::new(registry.owner(), 16);
    let entry = run_console_line(&mut narrow, &registry, "list");
    assert_eq!(entry.status, ConsoleExecutionStatus::Failure);
    assert_eq!(entry.dispatch_status, Some(DispatchStatus::Overflow));
    assert!(entry.output.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
