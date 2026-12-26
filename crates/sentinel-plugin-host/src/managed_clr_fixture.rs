//! Each CLR fixture needs its own process and a runner beside the managed assemblies.
use super::*;
use crate::spawn::SpawnService;
use std::process::{Command, Stdio};

pub(crate) fn isolated(
    test: &str,
    runner: &str,
    receipt: &str,
    configure: impl FnOnce(&mut Command),
) -> Option<PathBuf> {
    const CHILD: &str = "SENTINEL_COMMAND_CLR_CHILD";
    const BIN: &str = "SENTINEL_COMMAND_MANAGED_DIR";
    let directory = std::env::var_os(BIN).map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../managed/bin"));
    let directory = plain_absolute(fs::canonicalize(directory).expect("build managed fixtures first"));
    if std::env::var(CHILD).as_deref() == Ok(test) {
        return Some(directory);
    }
    let runner = directory.join(runner);
    fs::copy(std::env::current_exe().unwrap(), &runner).unwrap();
    let mut command = Command::new(runner);
    command.args(["--exact", test, "--nocapture"])
        .env(CHILD, test).env("SENTINEL_FACADE_SERVICES", "1")
        .env(BIN, &directory).current_dir(&directory)
        .stdout(Stdio::piped());
    configure(&mut command);
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{test} exceeded 30 seconds");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stdout}");
    assert!(output.status.success(), "{test} failed: {}", output.status);
    assert!(stdout.contains(receipt), "missing receipt for {test}");
    None
}

pub(crate) struct Host {
    pub(crate) backend: NetFxBackend,
    pub(crate) state: &'static ManagedHostState,
    directory: PathBuf,
    title_hash: String,
    contract_hash: String,
}

impl Host {
    pub(crate) fn start(directory: PathBuf, spawn_service: Option<Arc<SpawnService>>) -> Self {
        let state: &'static ManagedHostState = Box::leak(Box::new(ManagedHostState {
            spawn_service, ..ManagedHostState::default()
        }));
        let ctx = std::ptr::from_ref(state).cast_mut().cast::<c_void>();
        let mock = sentinel_plugin_dotnet_host::MockHost::with_console();
        // The copied V1 prefix has no title path. Replace the mock's context and
        // callbacks before publishing the process-lifetime table to the CLR.
        let mut v1 = unsafe { *mock.api() };
        assert!(v1.title_path_ptr.is_null());
        v1.ctx = ctx;
        v1.log = Some(managed_log);
        v1.register_command = None;
        v1.unregister_command = None;
        v1.execute_command = None;
        v1.native_call_readonly = None;
        v1.invoke_native = None;
        v1.drain_native_invokes = None;
        let title_hash = hex_lower(&v1.original_hash);
        let api = unsafe {
            leak_managed_host_api_with_spawn(v1, ctx, &None, &None, true, state.spawn_service.is_some())
        };
        let bootstrap = directory.join("Sentinel.Managed.Bootstrap.dll");
        let backend = unsafe { NetFxBackend::start_with_host(&bootstrap, api) }.unwrap();
        let contract_hash = sha256_file_hex(&directory.join(CONTRACT_ASSEMBLY_NAME)).unwrap();
        Self { backend, state, directory, title_hash, contract_hash }
    }

    pub(crate) fn request(&self, assembly: &str, entry: &str) -> String {
        let path = self.directory.join(assembly);
        let candidate = ManagedPluginCandidate {
            sha256_hex: sha256_file_hex(&path).unwrap(),
            assembly_path: path,
            entry_type: entry.to_owned(),
        };
        managed_request(&candidate, &self.contract_hash, &self.title_hash)
    }

    pub(crate) fn logged(&self, text: &str) -> bool {
        self.state.log_lines.lock().unwrap().iter().any(|line| line.contains(text))
    }
}
