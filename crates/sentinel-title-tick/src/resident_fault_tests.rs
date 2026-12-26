// Included by resident::platform::tests. Each case needs a fresh process
// because ROOT and the native patch owner permit one installation. The real
// control worker drains for five seconds; uncertain work keeps the patch,
// counter debt and incomplete export. No case accesses a title image.

use super::*;
use std::sync::atomic::AtomicU64;

/// Execution marker for the generated fixture bodies. Kept in ordinary
/// writable data (not the RX fixture page) so the hand-emitted
/// `lock inc [rax]` is a single atomic increment the child can poll.
static FAULT_MARKER: AtomicU64 = AtomicU64::new(0);

/// Sentinel returned through the nonlocal continuation instead of a sum.
const NONLOCAL_MAGIC: u64 = 0x7E57_7001_7E57_7001;

unsafe extern "system" {
    /// Nonlocal invoke helper (resident_native.rs, cfg(test)): snapshots
    /// all caller nonvolatiles plus entry rsp/continuation into `buf`,
    /// calls `target` with rcx = buf, and restores them on the skip path.
    fn sentinel_title_tick_test_invoke_nonlocal(target: usize, buf: *mut u64) -> u64;
}

/// The clean fixture tail from `synthetic_native_resident_child`:
/// rax = rcx+rdx+r8+r9, undo the trampoline-copied prefix, return.
const CLEAN_TAIL: [u8; 26] = [
    0x48, 0x89, 0xc8, 0x48, 0x01, 0xd0, 0x4c, 0x01, 0xc0, 0x4c, 0x01, 0xc8, 0x48, 0x83, 0xc4, 0x30,
    0x5b, 0x5d, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f,
];

fn fault_body(case: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(64);
    // mov rax, imm64 ; lock inc [rax]   (marker; clobbers rax only)
    let marker = (&FAULT_MARKER as *const AtomicU64 as usize) as u64;
    body.extend_from_slice(&[0x48, 0xB8]);
    body.extend_from_slice(&marker.to_le_bytes());
    body.extend_from_slice(&[0xF0, 0x48, 0xFF, 0x00]);
    match case {
        // Original runs exactly once after the contained entry panic.
        "panic" => {
            body.extend_from_slice(&CLEAN_TAIL);
            body.push(0xC3);
        }
        // Original never returns; the isolated child process owns the spin
        // and is exited by the test harness once assertions are done.
        "hung" => body.extend_from_slice(&[0xEB, 0xFE]),
        // mov r10, rcx ; mov rsp, [r10+0x40] ; mov rax, NONLOCAL_MAGIC ;
        // jmp [r10+0x48]   -- skips the shim return edge entirely. Every
        // nonvolatile the shim, trampoline prefix, or this body touched is
        // restored by the helper continuation from the snapshot, and this
        // body itself clobbers only rax/r10/rsp before the jump.
        "nonlocal" => {
            body.extend_from_slice(&[0x49, 0x89, 0xCA, 0x49, 0x8B, 0x62, 0x40, 0x48, 0xB8]);
            body.extend_from_slice(&NONLOCAL_MAGIC.to_le_bytes());
            body.extend_from_slice(&[0x41, 0xFF, 0x62, 0x48]);
        }
        _ => unreachable!("unknown fault case"),
    }
    body
}

#[test]
fn synthetic_fault_child() {
    let Some(root) = std::env::var_os("SENTINEL_T2_FAULT_DIR") else {
        return;
    };
    let root = PathBuf::from(root);
    let case = std::env::var("SENTINEL_T2_FAULT_CASE").unwrap_or_default();
    assert!(
        matches!(case.as_str(), "nonlocal" | "hung" | "panic"),
        "unknown fault case: {case}"
    );
    // Same explicit scalar sample as the clean synthetic child; it neither
    // authenticates nor reads a title image.
    SYNTHETIC_SAMPLE
        .set(Sample {
            array: 0x5000,
            slot: 0x5038,
            block: 0x1000,
            plus_1470: 0x55,
            plus_1478: 0x66,
        })
        .unwrap();
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let fixture = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            4096,
            MEM_RESERVE | MEM_COMMIT,
            PAGE_READWRITE,
        )
    };
    assert!(!fixture.is_null());
    let body = fault_body(&case);
    unsafe {
        std::ptr::copy_nonoverlapping(SUPPORTED_TITLE_ENTRY_BYTES.as_ptr(), fixture.cast(), 14);
        std::ptr::copy_nonoverlapping(body.as_ptr(), fixture.cast::<u8>().add(14), body.len());
        let mut protection = 0;
        assert_ne!(
            VirtualProtect(fixture, 4096, PAGE_EXECUTE_READ, &mut protection),
            0
        );
        assert_ne!(
            FlushInstructionCache(GetCurrentProcess(), fixture, 14 + body.len()),
            0
        );
    }
    let identity = identity();
    let runtime = Arc::new(Runtime {
        state: Mutex::new(State::new(&identity).unwrap()),
        identity,
        drained: Condvar::new(),
        wake: Condvar::new(),
        control: Mutex::new(false),
        stopping: AtomicBool::new(false),
        source_active: AtomicUsize::new(0),
        io_failed: AtomicBool::new(false),
        completion: Mutex::new(None),
    });
    ROOT.set(runtime.clone())
        .unwrap_or_else(|_| panic!("child root must be fresh"));
    let mut patch = unsafe { crate::resident_native::install_site(fixture as usize) }.unwrap();
    let log = root.join(format!("fault-{case}.ndjson"));
    let arm = root.join(format!("fault-{case}.arm"));
    let output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&log)
        .unwrap();
    // Count remove attempts so the post-terminal plateau below proves the
    // worker never retries removal after its single finalize completes.
    // Attempts inside the bounded drain are the existing design.
    let attempts = Arc::new(AtomicUsize::new(0));
    let worker_attempts = attempts.clone();
    let worker_runtime = runtime.clone();
    let worker_arm = arm.clone();
    let worker = thread::spawn(move || {
        control_worker(worker_runtime, output, worker_arm, || {
            worker_attempts.fetch_add(1, Ordering::AcqRel);
            patch.try_remove()
        })
    });
    type Fixture = unsafe extern "system" fn(u64, u64, u64, u64, u64, u64) -> u64;
    let call: Fixture = unsafe { std::mem::transmute(fixture) };
    // Real arm path (no backdated `open` shortcut, no pre-arm call): the
    // control worker admits only after the arm file appears.
    std::fs::write(&arm, b"").unwrap();
    runtime.wake.notify_all();
    let admission_deadline = Instant::now() + Duration::from_secs(3);
    let mut state = lock(&runtime.state);
    while state.reason == ResidentStopReason::WaitingForArm && Instant::now() < admission_deadline {
        state = runtime
            .drained
            .wait_timeout(state, Duration::from_millis(20))
            .unwrap_or_else(|error| error.into_inner())
            .0;
    }
    assert_eq!(state.reason, ResidentStopReason::Observing);
    drop(state);

    match case.as_str() {
        "panic" => {
            // One-shot: edge_sample swaps this to false and panics inside
            // on_entry's catch_unwind, before begin() runs. The shim must
            // still forward to the original exactly once.
            super::super::SYNTHETIC_ENTRY_PANIC.store(true, Ordering::Release);
            assert_eq!(unsafe { call(1, 2, 3, 4, 5, 6) }, 10);
            assert_eq!(FAULT_MARKER.load(Ordering::Acquire), 1);
        }
        "nonlocal" => {
            let mut buf = [0u64; 10];
            let result = unsafe {
                sentinel_title_tick_test_invoke_nonlocal(fixture as usize, buf.as_mut_ptr())
            };
            assert_eq!(result, NONLOCAL_MAGIC);
            assert_eq!(FAULT_MARKER.load(Ordering::Acquire), 1);
            assert_ne!(buf[8], 0, "entry rsp snapshot must be populated");
            assert_ne!(buf[9], 0, "continuation snapshot must be populated");
            runtime.stopping.store(true, Ordering::Release);
            runtime.wake.notify_all();
        }
        "hung" => {
            let addr = fixture as usize;
            let hung = thread::spawn(move || {
                let fixture_call: Fixture = unsafe { std::mem::transmute(addr) };
                unsafe { fixture_call(1, 2, 3, 4, 5, 6) }
            });
            // Detach: never join. The worker must finalize as retained
            // while this thread is still inside the original, and this
            // test fn then returns so process exit tears the spin down.
            drop(hung);
            let entered_deadline = Instant::now() + Duration::from_secs(3);
            let mut entered = false;
            while Instant::now() < entered_deadline {
                let report = runtime.report();
                if report.source_entries == 1
                    && report.entries == 1
                    && FAULT_MARKER.load(Ordering::Acquire) == 1
                {
                    entered = true;
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(entered, "hung original must be admitted before spinning");
            runtime.stopping.store(true, Ordering::Release);
            runtime.wake.notify_all();
        }
        _ => unreachable!("unknown fault case"),
    }

    // Real 5-second drain inside finalize_native; 15s poll is generous
    // margin for the panic case's fence attempts, still far below the
    // 20-second parent deadline. No 30-second window wait in any case.
    let completion_deadline = Instant::now() + Duration::from_secs(15);
    let mut state = lock(&runtime.state);
    while lock(&runtime.completion).is_none() && Instant::now() < completion_deadline {
        state = runtime
            .drained
            .wait_timeout(state, Duration::from_millis(20))
            .unwrap_or_else(|error| error.into_inner())
            .0;
    }
    drop(state);
    let completion = (*lock(&runtime.completion)).expect("fault worker must complete autonomously");
    worker.join().unwrap();

    let report = runtime.report();
    assert!(
        !report.source_disarmed && report.retained && report.failed,
        "{report:?}"
    );
    assert_eq!(
        report.source_active, 1,
        "counter debt must be retained: {report:?}"
    );
    match case.as_str() {
        "panic" => {
            // Native debt drained normally, but the Rust source_active
            // increment from the panicked entry edge is never repaid, so
            // the fence's source_active check keeps the patch installed.
            // Either retained error is fail-closed; the report fields
            // above and below are the exact contract.
            assert!(
                matches!(
                    completion,
                    Err(crate::resident::ResidentError::SourceRetained {
                        source_active: 1,
                        active_observations: 0,
                    }) | Err(crate::resident::ResidentError::PatchRetained)
                ),
                "{completion:?}"
            );
            assert_eq!(report.stop_reason, ResidentStopReason::InstrumentationPanic);
            assert_eq!(
                (
                    report.entries,
                    report.returns,
                    report.active_observations,
                    report.source_entries
                ),
                (0, 0, 0, 0)
            );
            assert_eq!(crate::resident_native::active_count(), 0);
        }
        _ => {
            assert!(
                matches!(
                    completion,
                    Err(crate::resident::ResidentError::SourceRetained {
                        source_active: 1,
                        active_observations: 1,
                    })
                ),
                "{completion:?}"
            );
            assert_eq!(report.stop_reason, ResidentStopReason::StopRequested);
            assert_eq!(
                (
                    report.entries,
                    report.returns,
                    report.active_observations,
                    report.source_entries
                ),
                (1, 0, 1, 1)
            );
            assert_eq!(crate::resident_native::active_count(), 1);
            assert_eq!(report.fence_error, None);
        }
    }

    // The fence never restored the site: exact installed bytes remain.
    let mut installed = [0u8; 14];
    assert!(read_exact(fixture as usize, &mut installed));
    assert_ne!(installed, SUPPORTED_TITLE_ENTRY_BYTES);

    // No retry after the terminal completion: worker has exited, so the
    // attempt count must be perfectly stable.
    let attempts_done = attempts.load(Ordering::Acquire);
    assert!(attempts_done >= 1, "finalize must have attempted removal");
    thread::sleep(Duration::from_millis(100));
    assert_eq!(attempts.load(Ordering::Acquire), attempts_done);

    let log_text = std::fs::read_to_string(&log).unwrap();
    assert!(log_text.contains("\"kind\":\"header\""));
    if case == "panic" {
        assert!(!log_text.contains("\"kind\":\"entry\""));
    } else {
        assert_eq!(log_text.matches("\"kind\":\"entry\"").count(), 1);
        assert!(!log_text.contains("\"kind\":\"return\""));
    }
    assert!(!log_text.contains("source_disarm"));
    assert!(!log_text.contains("footer"));
}

fn run_fault_case(case: &str) -> (std::process::ExitStatus, String, String, PathBuf) {
    let root = std::env::temp_dir().join("opencode").join(format!(
        "fault-{case}-{}-{:x}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let stdout = root.join("child.stdout.txt");
    let stderr = root.join("child.stderr.txt");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "resident::platform::tests::fault_cases::synthetic_fault_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("SENTINEL_T2_FAULT_DIR", &root)
        .env("SENTINEL_T2_FAULT_CASE", case)
        .stdin(std::process::Stdio::null())
        .stdout(File::create(&stdout).unwrap())
        .stderr(File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    // Each case pays the real 5-second drain; 20 seconds is ample margin
    // and bounds a genuinely wedged child (killed below) to one deadline.
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "fault {case} child timed out; fixture at {}",
                root.display()
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    let output = std::fs::read_to_string(&stdout).unwrap();
    let errors = std::fs::read_to_string(&stderr).unwrap();
    (status, output, errors, root)
}

fn assert_fault_case(case: &str, reason: &str) {
    let (status, output, errors, root) = run_fault_case(case);
    assert!(
        status.success(),
        "fault {case} child failed:\n{output}\n{errors}"
    );
    assert!(
        output.contains("1 passed"),
        "child output:\n{output}\n{errors}"
    );
    assert!(
        errors.contains("source_disarmed=false retained=true failed=true"),
        "{errors}"
    );
    assert!(errors.contains(reason), "{errors}");
    let log = std::fs::read_to_string(root.join(format!("fault-{case}.ndjson"))).unwrap();
    assert!(!log.contains("source_disarm"), "{log}");
    assert!(!log.contains("footer"), "{log}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fault_nonlocal_retains_in_isolated_process() {
    assert_fault_case("nonlocal", "reason=StopRequested");
}

#[test]
fn fault_hung_retains_in_isolated_process() {
    assert_fault_case("hung", "reason=StopRequested");
}

#[test]
fn fault_panic_retains_in_isolated_process() {
    assert_fault_case("panic", "reason=InstrumentationPanic");
}
