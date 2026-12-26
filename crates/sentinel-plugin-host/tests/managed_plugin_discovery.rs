use sentinel_plugin_host::managed::{resolve_managed_plugin_directory, scan_managed_plugins};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sentinel-managed-plugin-discovery-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn discovery_loads_only_sorted_dlls_with_one_valid_entry_sidecar() {
    let temp = TempDir::new();
    fs::write(temp.path().join("Zeta.dll"), b"zeta").unwrap();
    fs::write(temp.path().join("Zeta.entry"), "  Example.ZetaPlugin\r\n").unwrap();
    fs::write(temp.path().join("Alpha.DLL"), b"alpha").unwrap();
    fs::write(
        temp.path().join("Alpha.entry"),
        "\u{feff}Example.AlphaPlugin\n",
    )
    .unwrap();
    fs::write(temp.path().join("NoEntry.dll"), b"not opted in").unwrap();
    fs::write(
        temp.path().join("Sentinel.Managed.Contract.dll"),
        b"shared contract",
    )
    .unwrap();
    fs::write(
        temp.path().join("Sentinel.Managed.Contract.entry"),
        "Example.NotAPlugin",
    )
    .unwrap();
    fs::write(temp.path().join("Sentinel.Rage.dll"), b"shared facade").unwrap();
    fs::write(
        temp.path().join("Sentinel.Rage.entry"),
        "Example.NotAPlugin",
    )
    .unwrap();

    let scan = scan_managed_plugins(temp.path()).unwrap();

    assert_eq!(scan.plugins.len(), 2);
    assert_eq!(scan.plugins[0].entry_type, "Example.AlphaPlugin");
    assert_eq!(scan.plugins[1].entry_type, "Example.ZetaPlugin");
    assert!(scan.plugins[0].assembly_path.is_absolute());
    assert_eq!(scan.plugins[0].sha256_hex.len(), 64);
    assert!(scan.warnings.is_empty());
}

#[test]
fn discovery_reports_and_skips_multiline_entry_sidecars() {
    let temp = TempDir::new();
    fs::write(temp.path().join("Bad.dll"), b"bad").unwrap();
    fs::write(
        temp.path().join("Bad.entry"),
        "Example.First\nExample.Second\n",
    )
    .unwrap();

    let scan = scan_managed_plugins(temp.path()).unwrap();

    assert!(scan.plugins.is_empty());
    assert_eq!(scan.warnings.len(), 1);
    assert!(scan.warnings[0].contains("Bad.entry"));
}

#[test]
fn discovery_counts_utf16_units_for_the_managed_entry_limit() {
    let temp = TempDir::new();
    fs::write(temp.path().join("Wide.dll"), b"plugin").unwrap();
    // Rust counts each supplementary scalar once; .NET String.Length counts
    // its surrogate pair as two UTF-16 code units.
    fs::write(
        temp.path().join("Wide.entry"),
        format!("{}", "\u{1f680}".repeat(513)),
    )
    .unwrap();

    let scan = scan_managed_plugins(temp.path()).unwrap();

    assert!(scan.plugins.is_empty());
    assert_eq!(scan.warnings.len(), 1);
}

#[test]
fn plugin_directory_defaults_beside_host_and_resolves_relative_override_there() {
    let temp = TempDir::new();
    let bin = temp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let executable = bin.join("sentinel.exe");

    assert_eq!(
        resolve_managed_plugin_directory(&executable, None).unwrap(),
        bin.join("plugins")
    );
    assert_eq!(
        resolve_managed_plugin_directory(&executable, Some(Path::new("profiles/plugins"))).unwrap(),
        bin.join("profiles/plugins")
    );
}
