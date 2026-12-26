//! Real-CLR world bootstrap integration evidence.
//!
//! Each case runs the genuine resident .NET Framework backend
//! (`NetFxBackend::start_with_host`) in an isolated child process (the
//! CLR and `Entry.Init` are process-resident, so one backend per
//! process, mirroring `crates/sentinel-title-tick` fault-child tests
//! and `managed/run-d1.ps1` fresh-process cases). The child supplies a
//! leaked `HostApiV4` built from a `MockHost` V3 table plus
//! `WorldService::from_snapshot` / `pending_host`, loads
//! `Sentinel.Managed.WorldFixture` through the real six-line
//! `backend.load` request / bootstrap `ChildLoader`, advances two
//! ticks, and unloads. No Sentinel/title launch is involved.
//!
//! Prerequisite: managed assemblies built into `managed\bin`
//! (`& managed\build.ps1` from the repo root). Override the directory
//! with `SENTINEL_WORLD_BOOTSTRAP_MANAGED_DIR`.
//!
//! Cases (child env `SENTINEL_WORLD_BOOTSTRAP_CASE`):
//! - `writable`: `from_snapshot(template, true)` — enumerate, read,
//!   all eight mutations, delete, foreign/stale probes.
//! - `readonly`: `from_snapshot(template, false)` — reads Ok,
//!   mutations/delete `BadState` (-7).
//! - `pending`: `pending_host()` — enumeration `NotReady` (-18).
//! - `absent`: no world tail (V3 prefix only) — `Unsupported` (-6).
//!
//! The configured case mirrors the production opt-in: unset/`0` selects
//! `absent`, and exact `SENTINEL_WORLD_SERVICE=1` selects `pending`. The
//! writable/read-only cases inject synthetic snapshots independently.

use sentinel_plugin_abi::{
    HostApiV1, HostApiV4, WorldEntityRefV1, WorldEntityV1, WorldKindV1, WorldMutationV1,
    WorldOwnerV1, read_host_api_v3, read_host_api_v4,
};
use sentinel_plugin_dotnet_host::{
    BOOTSTRAP_ASSEMBLY_NAME, CONTRACT_ASSEMBLY_NAME, INSPECT_ACTIVE_COUNT,
    INSPECT_CLEANUP_ATTEMPT_COUNT, INSPECT_FIXTURE_TICK_COUNT, INSPECT_WEAK_ALIVE, MockHost,
    NetFxBackend, STATUS_OK, STATUS_UNLOADED, TickV1, sha256::sha256_file_hex,
};
use sentinel_plugin_host::world::WorldService;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CASE_ENV: &str = "SENTINEL_WORLD_BOOTSTRAP_CASE";
const MANAGED_DIR_ENV: &str = "SENTINEL_WORLD_BOOTSTRAP_MANAGED_DIR";
const PLUGIN_ASSEMBLY: &str = "Sentinel.Managed.WorldFixture.dll";
const ENTRY_TYPE: &str = "Sentinel.Managed.WorldFixture.WorldFixturePlugin";
const TITLE_IDENTITY: &str = "sentinel-synthetic-v1";
const UNLOAD_TIMEOUT_MS: u32 = 5_000;

struct MutationAudit {
    original: HostApiV4,
    effects: Mutex<Vec<(u32, i32, u32)>>,
    owners: Mutex<(u32, u32)>,
}

// The test keeps the genuine WorldService callbacks/context. Only mutation
// dispatch is wrapped, so the raw physics bit can be checked before delete.
unsafe extern "system" fn audited_mutate(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    mutation: *const WorldMutationV1,
) -> i32 {
    let audit = unsafe { &*ctx.cast::<MutationAudit>() };
    let request = unsafe { mutation.read_unaligned() };
    let original = &audit.original;
    let status = unsafe { original.world_mutate.unwrap()(original.world_ctx, owner, mutation) };
    let mut physics = u32::MAX;
    if request.operation == 7 {
        let mut output = WorldEntityV1::default();
        let result = unsafe {
            original.world_snapshot.unwrap()(
                original.world_ctx,
                owner,
                &request.entity,
                &mut output,
            )
        };
        if result == 0 {
            physics = output.object_physics_active;
        }
    }
    audit
        .effects
        .lock()
        .unwrap()
        .push((request.operation, status, physics));
    status
}

// Other callbacks use their original service context; mutation alone uses an
// audit context, retained for the lifetime of the published test table.
unsafe extern "system" fn audited_open(ctx: *mut c_void, out: *mut WorldOwnerV1) -> i32 {
    let audit = unsafe { &*ctx.cast::<MutationAudit>() };
    let api = &audit.original;
    let status = unsafe { api.world_open.unwrap()(api.world_ctx, out) };
    if status == 0 {
        audit.owners.lock().unwrap().0 += 1;
    }
    status
}
unsafe extern "system" fn audited_close(ctx: *mut c_void, owner: *const WorldOwnerV1) -> i32 {
    let audit = unsafe { &*ctx.cast::<MutationAudit>() };
    let api = &audit.original;
    let status = unsafe { api.world_close.unwrap()(api.world_ctx, owner) };
    if status == 0 {
        audit.owners.lock().unwrap().1 += 1;
    }
    status
}
unsafe extern "system" fn audited_snapshot(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    entity: *const WorldEntityRefV1,
    out: *mut WorldEntityV1,
) -> i32 {
    let api = &unsafe { &*ctx.cast::<MutationAudit>() }.original;
    unsafe { api.world_snapshot.unwrap()(api.world_ctx, owner, entity, out) }
}
unsafe extern "system" fn audited_entities(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    query: *const sentinel_plugin_abi::WorldQueryV1,
    out: *mut WorldEntityV1,
    bytes: u32,
    total: *mut u32,
    written: *mut u32,
) -> i32 {
    let api = &unsafe { &*ctx.cast::<MutationAudit>() }.original;
    unsafe { api.world_entities.unwrap()(api.world_ctx, owner, query, out, bytes, total, written) }
}

// ---------------------------------------------------------------------------
// Template (must satisfy WorldService::from_snapshot validation)
// ---------------------------------------------------------------------------

fn ped(id: u64, vehicle_id: u64) -> WorldEntityV1 {
    WorldEntityV1 {
        id,
        kind: WorldKindV1::Ped as u32,
        model_hash: 0x1111_2222_3333_4444,
        position: [1.0, 2.0, 3.0],
        rotation: [0.25, 0.5, 0.75],
        heading: 0.5,
        health: 80.0,
        max_health: 100.0,
        in_vehicle: if vehicle_id == 0 { 0 } else { 1 },
        vehicle_id,
        ped_gender: 1,
        ped_is_human: 1,
        ped_weapon_hash: 0x5555_6666,
        ped_armor: 10.0,
        ..WorldEntityV1::default()
    }
}

fn vehicle(id: u64) -> WorldEntityV1 {
    WorldEntityV1 {
        id,
        kind: WorldKindV1::Vehicle as u32,
        model_hash: 0x7777_8888_9999_aaaa,
        position: [4.0, 5.0, 6.0],
        health: 500.0,
        max_health: 1000.0,
        vehicle_is_bike: 1,
        vehicle_occupants: 2,
        vehicle_primary_color: 7,
        vehicle_secondary_color: 9,
        vehicle_speed: 12.5,
        ..WorldEntityV1::default()
    }
}

fn object(id: u64) -> WorldEntityV1 {
    WorldEntityV1 {
        id,
        kind: WorldKindV1::Object as u32,
        model_hash: 0xbbbb_cccc,
        position: [7.0, 8.0, 9.0],
        health: 10.0,
        max_health: 10.0,
        object_is_fragment: 1,
        ..WorldEntityV1::default()
    }
}

fn template() -> Vec<WorldEntityV1> {
    vec![ped(10, 20), vehicle(20), object(30)]
}

// ---------------------------------------------------------------------------
// Assembly discovery (mirrors the standalone runner in
// sentinel-plugin-dotnet-host/src/main.rs: flat, net48/, or
// bin/<Debug|Release>/net48/ under the managed output directory)
// ---------------------------------------------------------------------------

fn plain_absolute(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    s.into_owned()
}

fn discover_managed_dir() -> PathBuf {
    let base = std::env::var_os(MANAGED_DIR_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../managed/bin"));
    let candidates = [
        base.clone(),
        base.join("net48"),
        base.join("bin").join("Debug").join("net48"),
        base.join("bin").join("Release").join("net48"),
    ];
    for candidate in &candidates {
        if candidate.join(BOOTSTRAP_ASSEMBLY_NAME).is_file()
            && candidate.join(CONTRACT_ASSEMBLY_NAME).is_file()
            && candidate.join(PLUGIN_ASSEMBLY).is_file()
        {
            return std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.clone());
        }
    }
    panic!(
        "managed assemblies not found under {}; searched {:?}. \
         Build them first: & managed\\build.ps1 (from the repo root), \
         or set {MANAGED_DIR_ENV}.",
        base.display(),
        candidates
    );
}

// ---------------------------------------------------------------------------
// Child process entry: one real CLR backend per process
// ---------------------------------------------------------------------------

#[test]
fn world_bootstrap_child() {
    let Some(case) = std::env::var(CASE_ENV).ok().filter(|c| !c.is_empty()) else {
        return;
    };
    run_case(&case);
}

fn run_case(case: &str) {
    let mut passed: u32 = 0;
    let dir = discover_managed_dir();
    // The standalone runner runs from the managed output directory so
    // the remoting proxy resolves ChildLoader from the caller base
    // (managed/run-d1.ps1).
    std::env::set_current_dir(&dir).expect("enter managed output directory");

    let plugin_path = dir.join(PLUGIN_ASSEMBLY);
    let contract_path = dir.join(CONTRACT_ASSEMBLY_NAME);
    let bootstrap_path = dir.join(BOOTSTRAP_ASSEMBLY_NAME);
    let plugin_sha256 = sha256_file_hex(&plugin_path).expect("hash plugin assembly");
    let contract_sha256 = sha256_file_hex(&contract_path).expect("hash contract assembly");

    // Process-lifetime tables: the resident CLR retains the HostApi
    // pointer and the exact WorldService Arc allocation.
    let mock: &'static mut MockHost = Box::leak(Box::new(MockHost::with_console()));
    let mut mutation_audit: Option<&'static MutationAudit> = None;
    let (api_ptr, _service_keep): (*const HostApiV1, Option<Arc<WorldService>>) = match case {
        "absent" => (mock.api(), None),
        "sdk-player" | "sdk" | "writable" | "readonly" | "pending" => {
            let service = Arc::new(match case {
                "sdk-player" => {
                    use sentinel_plugin_abi::WorldStatusV1;
                    let source = WorldService::live_host();
                    assert_eq!(
                        source.enable_vise(|| WorldStatusV1::Fault),
                        WorldStatusV1::Ok
                    );
                    let player = WorldEntityV1 {
                        version: 2,
                        id: 1,
                        kind: WorldKindV1::Ped as u32,
                        model_hash: 0x1234_5678_9abc_def0,
                        position: [2.0, 3.0, 4.0],
                        heading: 45.0,
                        health: 87.0,
                        reserved: 1,
                        ..WorldEntityV1::default()
                    };
                    assert_eq!(
                        source.publish_vise(vec![player], [true; 3]),
                        WorldStatusV1::Ok
                    );
                    source
                }
                "sdk" | "writable" => WorldService::from_snapshot(template(), true)
                    .expect("writable snapshot template"),
                "readonly" => WorldService::from_snapshot(template(), false)
                    .expect("read-only snapshot template"),
                _ => WorldService::pending_host(),
            });
            std::mem::forget(Arc::clone(&service));
            let v3 = unsafe { read_host_api_v3(mock.api()) }.expect("mock V3 table");
            let mut v4 = unsafe { service.host_api(v3) };
            let audit = Box::leak(Box::new(MutationAudit {
                original: v4,
                effects: Mutex::new(Vec::new()),
                owners: Mutex::new((0, 0)),
            }));
            v4.world_ctx = (audit as *mut MutationAudit).cast();
            v4.world_open = Some(audited_open);
            v4.world_close = Some(audited_close);
            v4.world_snapshot = Some(audited_snapshot);
            v4.world_entities = Some(audited_entities);
            v4.world_mutate = Some(audited_mutate);
            mutation_audit = Some(audit);
            let leaked = Box::leak(Box::new(v4));
            (&leaked.v3.v2.v1 as *const HostApiV1, Some(service))
        }
        other => panic!("unknown {CASE_ENV}={other} (writable|readonly|pending|absent)"),
    };

    println!("case=world-bootstrap-{case} executable=true");
    println!("evidence managed_dir={}", plain_absolute(&dir));
    println!("evidence plugin_path={}", plain_absolute(&plugin_path));
    println!(
        "evidence bootstrap_path={}",
        plain_absolute(&bootstrap_path)
    );
    println!("evidence plugin_sha256={plugin_sha256}");
    println!("evidence contract_sha256={contract_sha256}");
    println!("evidence host_api_ptr=0x{:x}", api_ptr as usize);
    let world_tail = unsafe { read_host_api_v4(api_ptr) }.is_ok();
    println!(
        "evidence host_api.prefix_size={} world_tail={world_tail}",
        unsafe { (*api_ptr).prefix_size }
    );
    assert_eq!(world_tail, case != "absent", "world tail negotiation");
    passed += 1;

    let bootstrap = PathBuf::from(plain_absolute(&bootstrap_path));
    let mut backend = unsafe { NetFxBackend::start_with_host(&bootstrap, api_ptr) }
        .expect("start resident CLR backend with supplied HostApiV4");
    println!("evidence backend.start_ok=true");
    passed += 1;

    if case == "sdk" || case == "sdk-player" {
        sdk_recovery(&mut backend, &dir, mock, mutation_audit.unwrap(), case);
        return;
    }

    let request = [
        plain_absolute(&plugin_path),
        ENTRY_TYPE.to_string(),
        plugin_sha256,
        contract_sha256,
        TITLE_IDENTITY.to_string(),
        "happy".to_string(),
    ]
    .join("\n");
    let (load_status, token) = backend.load_detailed(&request);
    println!("evidence load.status={load_status} token={token}");
    assert_eq!(load_status, STATUS_OK, "backend.load status");
    assert_ne!(token, 0, "backend.load token");
    passed += 2;

    for index in 0..2_u64 {
        let (returned, result) = backend.advance(token, TickV1::new(index, 0.016, 0));
        println!(
            "evidence advance.index={index} returned={returned} result_size={} result_status={} result_tick_count={}",
            result.size, result.status, result.tick_count
        );
        assert_eq!(returned, STATUS_OK, "advance returned");
        assert_eq!(result.status, STATUS_OK, "advance result status");
        assert_eq!(result.size, 16, "advance result size");
        passed += 3;
    }

    let active = backend.inspect(token, INSPECT_ACTIVE_COUNT);
    if let Some(audit) = mutation_audit {
        let effects = audit.effects.lock().unwrap();
        for &(operation, status, physics) in effects.iter() {
            println!(
                "evidence wire_mutation operation={operation} status={status} physics={physics}"
            );
        }
        if case == "writable" || case == "readonly" {
            let status = if case == "writable" { 0 } else { -7 };
            for operation in 1..=8 {
                assert!(
                    effects
                        .iter()
                        .any(|&(op, got, _)| op == operation && got == status),
                    "wire operation {operation} must return {status}"
                );
            }
            let expected = if case == "writable" { 1 } else { 0 };
            assert!(
                effects
                    .iter()
                    .any(|&(op, got, bit)| op == 7 && got == status && bit == expected),
                "physics state must match the mutation result"
            );
            passed += 9;
        }
    }
    println!("evidence inspect.active_count.value={active}");
    assert_eq!(active, 0, "no tick active after advances");
    let fixture_ticks = backend.inspect(token, INSPECT_FIXTURE_TICK_COUNT);
    println!("evidence inspect.fixture_tick_count.value={fixture_ticks}");
    assert_eq!(fixture_ticks, 2, "fixture tick count");
    passed += 2;

    let unload = backend.unload(token, UNLOAD_TIMEOUT_MS);
    println!("evidence unload.status={unload} timeout_ms={UNLOAD_TIMEOUT_MS}");
    assert_eq!(unload, STATUS_UNLOADED, "backend.unload");
    if let Some(audit) = mutation_audit {
        let counts = *audit.owners.lock().unwrap();
        println!(
            "evidence world_owners opened={} closed={}",
            counts.0, counts.1
        );
        assert_eq!(
            counts,
            (1, 1),
            "each generation closes exactly its own host owner"
        );
        passed += 1;
    }
    passed += 1;

    let cleanup_attempts = backend.inspect(token, INSPECT_CLEANUP_ATTEMPT_COUNT);
    println!("evidence inspect.cleanup_attempts.value={cleanup_attempts}");
    assert_eq!(cleanup_attempts, 1, "cleanup attempts");
    passed += 1;

    let mut weak_alive = -1_i32;
    for _ in 0..50 {
        weak_alive = backend.inspect(token, INSPECT_WEAK_ALIVE);
        if weak_alive == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("evidence inspect.weak_alive.final={weak_alive}");
    assert_eq!(weak_alive, 0, "generation observed dead after unload");
    passed += 1;

    for (i, message) in mock.messages().iter().enumerate() {
        let one_line = message.replace('\n', "\\n").replace('\r', "\\r");
        let shown: String = one_line.chars().take(500).collect();
        println!("evidence native_log[{i}]={shown}");
    }
    println!(
        "RESULT case=world-bootstrap-{case} verdict=PASS assertions_passed={passed} assertions_failed=0"
    );
}

// ---------------------------------------------------------------------------
// Driver: spawn this test binary once per variant with a bounded deadline
// ---------------------------------------------------------------------------

fn run_isolated(case: &str, needles: &[&str]) {
    if std::env::var(CASE_ENV).is_ok_and(|v| !v.is_empty()) {
        return; // child process: world_bootstrap_child owns this run
    }
    let root = std::env::temp_dir().join("opencode").join(format!(
        "world-bootstrap-{case}-{}-{:x}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let stdout_path = root.join("child.stdout.txt");
    let stderr_path = root.join("child.stderr.txt");
    // CLR remoting resolves the default domain's interface identity relative
    // to the executable base, so stage both runner and assemblies together.
    let managed = discover_managed_dir();
    for entry in std::fs::read_dir(&managed).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "dll") {
            std::fs::copy(&path, root.join(path.file_name().unwrap())).unwrap();
        }
    }
    let runner = root.join("world-bootstrap-test.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &runner).unwrap();
    let mut child = std::process::Command::new(&runner)
        .args([
            "--exact",
            "world_bootstrap_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(
            "SENTINEL_WORLD_ENTITY_NATIVES",
            if case == "sdk-player" { "1" } else { "0" },
        )
        .env(CASE_ENV, case)
        .env(MANAGED_DIR_ENV, &root)
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(&stdout_path).unwrap())
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "world-bootstrap {case} child timed out; evidence at {}",
                root.display()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = std::fs::read_to_string(&stdout_path).unwrap();
    let stderr = std::fs::read_to_string(&stderr_path).unwrap();
    let combined = format!("{stdout}\n{stderr}");
    println!("world-bootstrap {case} evidence={}", root.display());
    assert!(
        status.success(),
        "world-bootstrap {case} child failed:\n{combined}"
    );
    assert!(
        stdout.contains("1 passed"),
        "world-bootstrap {case} child did not pass:\n{combined}"
    );
    for needle in needles {
        assert!(
            combined.contains(needle),
            "world-bootstrap {case} missing evidence {needle:?}:\n{combined}"
        );
    }
    print!("{stdout}");
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
}

#[test]
fn world_bootstrap_flag_configured_isolated() {
    let value = std::env::var("SENTINEL_WORLD_SERVICE").ok();
    match value.as_deref() {
        None | Some("0") => {
            println!("evidence world_service.configuration=disabled tail=absent");
            run_isolated(
                "absent",
                &[
                    "evidence host_api.prefix_size=208 world_tail=false",
                    "world-fixture enum_direct peds status=-6 count=0",
                    "world-fixture enum_direct vehicles status=-6 count=0",
                    "world-fixture enum_direct objects status=-6 count=0",
                    "RESULT case=world-bootstrap-absent verdict=PASS",
                ],
            );
        }
        Some("1") => {
            println!("evidence world_service.configuration=enabled tail=pending_host");
            run_isolated(
                "pending",
                &[
                    "evidence host_api.prefix_size=264 world_tail=true",
                    "world-fixture enum_direct peds status=-18 count=0",
                    "world-fixture enum_direct vehicles status=-18 count=0",
                    "world-fixture enum_direct objects status=-18 count=0",
                    "RESULT case=world-bootstrap-pending verdict=PASS",
                ],
            );
        }
        Some(_) => panic!("SENTINEL_WORLD_SERVICE must be unset, 0, or 1"),
    }
}

#[test]
fn world_bootstrap_writable_isolated() {
    run_isolated(
        "writable",
        &[
            "evidence load.status=0",
            "evidence unload.status=5",
            "RESULT case=world-bootstrap-writable verdict=PASS",
            "world-fixture load contract=1",
            "world-fixture companions entity_world=True snapshot=True lifecycle=True colors=True",
            "world-fixture enum_direct peds status=0 count=1",
            "world-fixture enum_direct vehicles status=0 count=1",
            "world-fixture enum_direct objects status=0 count=1",
            "world-fixture enum_rage peds status=0 count=1",
            "world-fixture enum_rage vehicles status=0 count=1",
            "world-fixture enum_rage objects status=0 count=1",
            "world-fixture snapshot ped status=0",
            "model=0x1111222233334444",
            "pos=(1, 2, 3)",
            "world-fixture read ped.position status=0 value=(1, 2, 3)",
            "world-fixture read ped.model status=0 value=0x1111222233334444",
            "world-fixture read ped.health status=0 value=80",
            "world-fixture read ped.max_health status=0 value=100",
            "world-fixture read ped.rotation status=0 value=(0.25, 0.5, 0.75)",
            "world-fixture read ped.is_in_vehicle status=0 value=True",
            "world-fixture read ped.gender status=0 value=Male",
            "world-fixture read ped.is_human status=0 value=True",
            "world-fixture read ped.armor status=0 value=10",
            "world-fixture read vehicle.is_bike status=0 value=True",
            "world-fixture read vehicle.primary_color status=0 value=7",
            "world-fixture read vehicle.secondary_color status=0 value=9",
            "world-fixture read vehicle.speed status=0 value=12.5",
            "world-fixture read vehicle.occupants status=",
            "world-fixture read ped.current_vehicle status=0",
            "world-fixture read object.is_fragment status=0 value=True",
            "world-fixture mutate ped.set_position status=0",
            "world-fixture read ped.position_after_set status=0 value=(11.5, 12.5, 13.5)",
            "world-fixture mutate ped.set_rotation status=0",
            "world-fixture read ped.rotation_after_set status=0 value=(1, 2, 3)",
            "world-fixture mutate ped.set_health status=0",
            "world-fixture read ped.health_after_set status=0 value=42",
            "world-fixture mutate ped.set_model status=0",
            "world-fixture read ped.model_after_set status=0 value=0xAAAABBBBCCCCDDDD",
            "world-fixture invalid.ped.set_engine_running status=-1",
            "world-fixture invalid.ped.set_health_negative status=-1",
            "world-fixture read ped.health_after_invalid status=0 value=42",
            "world-fixture read ped.position_after_invalid status=0 value=(11.5, 12.5, 13.5)",
            "world-fixture read ped.model_after_invalid status=0 value=0xAAAABBBBCCCCDDDD",
            "world-fixture mutate vehicle.set_engine_running status=0",
            "world-fixture read vehicle.engine_running_after_set status=0 value=True",
            "world-fixture mutate vehicle.set_colors status=0",
            "world-fixture read vehicle.primary_color_after_set status=0 value=21",
            "world-fixture read vehicle.secondary_color_after_set status=0 value=22",
            "world-fixture mutate object.set_physics_active status=0",
            "world-fixture foreign.rage_delete status=-17",
            "world-fixture foreign.companion_delete_issuance status=-17",
            "world-fixture foreign.companion_delete_generation status=-17",
            "world-fixture delete.object status=0",
            "world-fixture delete.object_replay status=-17",
            "world-fixture stale.object_snapshot status=-17",
            "world-fixture read object.position_after_delete status=-17",
            "world-fixture enum_rage after_delete status=0 count=0",
            "world-fixture enum_after_delete objects status=0 count=0",
        ],
    );
}

#[test]
fn world_bootstrap_readonly_isolated() {
    run_isolated(
        "readonly",
        &[
            "evidence load.status=0",
            "evidence unload.status=5",
            "RESULT case=world-bootstrap-readonly verdict=PASS",
            "world-fixture enum_direct peds status=0 count=1",
            "world-fixture enum_direct vehicles status=0 count=1",
            "world-fixture enum_direct objects status=0 count=1",
            "world-fixture read ped.position status=0 value=(1, 2, 3)",
            "world-fixture read ped.health status=0 value=80",
            "world-fixture mutate ped.set_position status=-7",
            "world-fixture read ped.position_after_set status=0 value=(1, 2, 3)",
            "world-fixture mutate ped.set_rotation status=-7",
            "world-fixture mutate ped.set_health status=-7",
            "world-fixture read ped.health_after_set status=0 value=80",
            "world-fixture mutate ped.set_model status=-7",
            "world-fixture invalid.ped.set_engine_running status=-7",
            "world-fixture invalid.ped.set_health_negative status=-1",
            "world-fixture read ped.health_after_invalid status=0 value=80",
            "world-fixture read ped.position_after_invalid status=0 value=(1, 2, 3)",
            "world-fixture mutate vehicle.set_engine_running status=-7",
            "world-fixture mutate vehicle.set_colors status=-7",
            "world-fixture read vehicle.primary_color_after_set status=0 value=7",
            "world-fixture mutate object.set_physics_active status=-7",
            "world-fixture foreign.rage_delete status=-17",
            "world-fixture foreign.companion_delete_issuance status=-17",
            "world-fixture foreign.companion_delete_generation status=-17",
            "world-fixture delete.object status=-7",
            "world-fixture delete.object_replay status=-7",
            "world-fixture stale.object_snapshot status=0",
            "world-fixture enum_rage after_delete status=0 count=1",
            "world-fixture enum_after_delete objects status=0 count=1",
        ],
    );
}

#[test]
fn world_bootstrap_pending_isolated() {
    run_isolated(
        "pending",
        &[
            "evidence load.status=0",
            "evidence unload.status=5",
            "RESULT case=world-bootstrap-pending verdict=PASS",
            "world-fixture enum_direct peds status=-18 count=0",
            "world-fixture enum_direct vehicles status=-18 count=0",
            "world-fixture enum_direct objects status=-18 count=0",
            "world-fixture enum_rage peds status=-18",
            "world-fixture enum_rage vehicles status=-18",
            "world-fixture enum_rage objects status=-18",
            "world-fixture mutate skipped reason=no_entities",
        ],
    );
}

#[test]
fn world_bootstrap_absent_isolated() {
    run_isolated(
        "absent",
        &[
            "evidence load.status=0",
            "evidence unload.status=5",
            "RESULT case=world-bootstrap-absent verdict=PASS",
            "world-fixture enum_direct peds status=-6 count=0",
            "world-fixture enum_direct vehicles status=-6 count=0",
            "world-fixture enum_direct objects status=-6 count=0",
            "world-fixture enum_rage peds status=-6",
            "world-fixture enum_rage vehicles status=-6",
            "world-fixture enum_rage objects status=-6",
            "world-fixture mutate skipped reason=no_entities",
        ],
    );
}

#[test]
fn world_bootstrap_sdk_isolated() {
    run_isolated("sdk-player", &["SDK player snapshot verified"]);
    run_isolated(
        "sdk",
        &[
            "SDK verified: typed observations, stale handles, isolated fault, reload, exact callbacks",
        ],
    );
}

fn sdk_recovery(
    backend: &mut NetFxBackend,
    dir: &Path,
    mock: &MockHost,
    audit: &MutationAudit,
    case: &str,
) {
    use sentinel_plugin_dotnet_host::{STATUS_FAULT, STATUS_STALE_TOKEN};
    let load = |host: &mut NetFxBackend, name: &str| {
        let (assembly, entry) = match name {
            "TickFiberFixture" => (format!("Sentinel.Managed.{name}"), "TickFiberFixturePlugin"),
            "ReloadPeer" => (format!("Sentinel.Managed.{name}"), "Peer"),
            _ => (format!("Sentinel.Managed.Sdk{name}"), name),
        };
        let path = dir.join(format!("{assembly}.dll"));
        let request = [
            plain_absolute(&path),
            format!("{assembly}.{entry}"),
            sha256_file_hex(&path).unwrap(),
            sha256_file_hex(&dir.join(CONTRACT_ASSEMBLY_NAME)).unwrap(),
            TITLE_IDENTITY.to_string(),
            "happy".to_string(),
        ]
        .join("\n");
        let (status, token) = host.load_detailed(&request);
        assert_eq!(status, STATUS_OK, "load {name}");
        assert_ne!(token, 0);
        token
    };
    let tick = |host: &mut NetFxBackend, token, index, expected| {
        let (status, step) = host.advance(token, TickV1::new(index, 0.016, 0));
        assert_eq!(
            (status, step.status, step.size),
            (expected, expected, 16),
            "token {token} tick {index}: {:?}",
            mock.messages()
        );
    };
    let retire = |host: &mut NetFxBackend, token| {
        assert_eq!(host.unload(token, UNLOAD_TIMEOUT_MS), STATUS_UNLOADED);
        assert_eq!(host.inspect(token, INSPECT_CLEANUP_ATTEMPT_COUNT), 1);
    };
    let observer = load(backend, "Observer");
    if case == "sdk-player" {
        tick(backend, observer, 10, STATUS_OK);
        retire(backend, observer);
        assert_eq!(*audit.owners.lock().unwrap(), (1, 1));
        assert_eq!(
            mock.messages()
                .iter()
                .filter(|m| m.ends_with("sdk:player"))
                .count(),
            1
        );
        println!("SDK player snapshot verified");
        return;
    }
    let failed = load(backend, "Recovery");
    tick(backend, failed, 1, STATUS_FAULT);
    tick(backend, observer, 1, STATUS_OK);
    retire(backend, failed);
    let fresh = load(backend, "Recovery");
    assert_ne!(fresh, failed);
    tick(backend, failed, 2, STATUS_STALE_TOKEN);
    tick(backend, fresh, 2, STATUS_OK);
    tick(backend, observer, 2, STATUS_OK);
    tick(backend, fresh, 3, STATUS_OK);
    retire(backend, fresh);
    tick(backend, fresh, 4, STATUS_STALE_TOKEN);
    tick(backend, observer, 4, STATUS_OK);
    retire(backend, observer);
    assert_eq!(*audit.owners.lock().unwrap(), (3, 3));
    let messages = mock.messages();
    let events: Vec<_> = messages
        .iter()
        .filter_map(|line| line.find("sdk:").map(|i| &line[i..]))
        .collect();
    assert_eq!(
        events,
        [
            "sdk:fiber:start",
            "sdk:throw",
            "sdk:observer:1",
            "sdk:fiber:start",
            "sdk:recovered:2",
            "sdk:observer:2",
            "sdk:fiber:resume",
            "sdk:recovered:3",
            "sdk:observer:4"
        ]
    );
    let peer = load(backend, "ReloadPeer");
    let mut retired = Vec::new();
    for round in 0..3 {
        let token = load(backend, "TickFiberFixture");
        assert_ne!(token, peer);
        assert!(!retired.contains(&token));
        for index in 1..=12 {
            let frame = round * 12 + index;
            tick(backend, token, frame, STATUS_OK);
            tick(backend, peer, frame, STATUS_OK);
        }
        retire(backend, token);
        retired.push(token);
        for &old in &retired {
            tick(backend, old, 100, STATUS_STALE_TOKEN);
        }
    }
    retire(backend, peer);
    let logs = mock.messages();
    assert_eq!(logs.iter().filter(|m| m.contains("tick-fiber-fixture unload ") && m.contains("delivered=12 ") && m.contains("a_finally=1 b_finally=1 a_alive=False b_alive=False") && m.contains("wake=1 stop=1")).count(), 3, "{logs:?}");
    assert_eq!(logs.iter().filter(|m| m.ends_with("reload-peer unload delivered=36")).count(), 1);
    assert_eq!(*audit.owners.lock().unwrap(), (7, 7));
    println!("Reload verified: three fiber generations, six stale probes, 36 peer ticks");
    println!(
        "SDK verified: typed observations, stale handles, isolated fault, reload, exact callbacks"
    );
}
