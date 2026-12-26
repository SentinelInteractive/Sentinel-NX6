use anyhow::Result;
use sentinel_pe::ImageInfo;
use sentinel_plugin::PresentDispatcher;
use sentinel_plugin::TitleDescriptor;
use sentinel_plugin_host::{self, PluginHandle, StartPolicy, managed::ManagedPluginHost};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub fn make_descriptor(
    original_path: PathBuf,
    original_hash: [u8; 32],
    metadata: ImageInfo,
) -> sentinel_plugin::TitleDescriptor {
    sentinel_plugin_host::make_descriptor(original_path, original_hash, metadata)
}

pub fn start_selected(
    enabled: bool,
    dll_path: Option<&Path>,
    descriptor: sentinel_plugin::TitleDescriptor,
    allowed_hashes: &[[u8; 32]],
    dispatcher: Arc<PresentDispatcher>,
) -> Result<Option<PluginHandle>> {
    let strict = std::env::var("SENTINEL_PLUGIN_STRICT").ok().as_deref() == Some("1");
    sentinel_plugin_host::start_selected(
        StartPolicy { enabled, strict },
        dll_path,
        descriptor,
        allowed_hashes,
        dispatcher,
    )
    .map_err(|e| anyhow::anyhow!(e.message))
}

pub fn stop(handle: Option<PluginHandle>) -> Result<(), String> {
    sentinel_plugin_host::stop(handle)
}

/// Start managed assemblies opted in by `.entry` sidecars under the default
/// `plugins\\` directory beside sentinel.exe or `SENTINEL_PLUGIN_DIR`.
pub fn start_managed_plugins(
    descriptor: &TitleDescriptor,
    title_base: usize,
    dispatcher: Arc<PresentDispatcher>,
    native_service: Option<Arc<sentinel_plugin_host::native_call::NativeCallService>>,
    world_service: Option<Arc<sentinel_plugin_host::world::WorldService>>,
    spawn_service: Option<Arc<sentinel_plugin_host::spawn::SpawnService>>,
) -> Result<Option<ManagedPluginHost>, String> {
    let executable = std::env::current_exe()
        .map_err(|e| format!("locating sentinel.exe for managed plugin discovery: {e}"))?;
    let host_directory = executable.parent().ok_or_else(|| {
        format!(
            "sentinel.exe has no parent directory: {}",
            executable.display()
        )
    })?;
    let override_directory = std::env::var_os("SENTINEL_PLUGIN_DIR")
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from);
    let plugin_directory = sentinel_plugin_host::managed::resolve_managed_plugin_directory(
        &executable,
        override_directory.as_deref(),
    )?;
    let bootstrap = host_directory.join(sentinel_plugin_dotnet_host::BOOTSTRAP_ASSEMBLY_NAME);
    let contract = host_directory.join(sentinel_plugin_dotnet_host::CONTRACT_ASSEMBLY_NAME);
    let facade_services = configured_facade_services(
        std::env::var(sentinel_plugin_host::managed::FACADE_SERVICES_ENV)
            .ok()
            .as_deref(),
    )?;
    ManagedPluginHost::load_directory_with_spawn_service(
        &plugin_directory,
        &bootstrap,
        &contract,
        descriptor,
        title_base,
        dispatcher,
        native_service,
        world_service,
        facade_services,
        spawn_service,
    )
}

/// Exact opt-in for the HostApiV5 facade-services tail. Only the literal
/// value `1` (as recognized by the shared runtime's `enabled_value`)
/// enables it; unset and `0` preserve the historical V3/V4 publication,
/// and every other value is a configuration error. This parse never
/// feeds the runtime's own environment check: the runtime is consulted
/// only through the published callback when this gate is on.
fn configured_facade_services(value: Option<&str>) -> Result<bool, String> {
    match value {
        None | Some("0") => Ok(false),
        Some("1") if sentinel_plugin_host::facade::enabled_value(value) => Ok(true),
        Some(_) => Err("SENTINEL_FACADE_SERVICES must be unset, 0, or 1".into()),
    }
}

pub(crate) fn configured_world_service(
    value: Option<&str>,
) -> Result<Option<Arc<sentinel_plugin_host::world::WorldService>>, String> {
    match value {
        None | Some("0") => Ok(None),
        Some("1") => Ok(Some(Arc::new(
            sentinel_plugin_host::world::WorldService::live_host(),
        ))),
        Some(_) => Err("SENTINEL_WORLD_SERVICE must be unset, 0, or 1".into()),
    }
}

#[cfg(test)]
mod world_service_configuration_tests {
    use super::*;

    #[test]
    fn world_transport_is_disabled_by_default_and_requires_exact_opt_in() {
        assert!(configured_world_service(None).unwrap().is_none());
        assert!(configured_world_service(Some("0")).unwrap().is_none());
        assert!(configured_world_service(Some("1")).unwrap().is_some());
        for value in ["", "true", " 1", "1 ", "live", "synthetic"] {
            assert!(configured_world_service(Some(value)).is_err());
        }
    }
}

#[cfg(test)]
mod facade_service_configuration_tests {
    use super::*;

    #[test]
    fn facade_services_require_exact_opt_in() {
        assert!(!configured_facade_services(None).unwrap());
        assert!(!configured_facade_services(Some("0")).unwrap());
        assert!(configured_facade_services(Some("1")).unwrap());
        for value in ["", "true", " 1", "1 ", "2", "live"] {
            assert!(configured_facade_services(Some(value)).is_err());
        }
    }
}

pub fn stop_managed_plugins(mut host: Option<ManagedPluginHost>) -> Result<(), String> {
    if let Some(host) = host.as_mut() {
        host.shutdown()?;
    }
    Ok(())
}

/// Returns an `Arc` clone of the command host for an existing native plugin.
/// In-tree plugins and absent handles have no command host, so they return `None`.
pub fn command_host(handle: Option<&PluginHandle>) -> Option<Arc<sentinel_plugin_host::HostState>> {
    match handle {
        Some(PluginHandle::Native(plugin)) => Some(plugin.host_state().clone()),
        Some(PluginHandle::InTree(_)) | None => None,
    }
}

/// Spawns a detached thread that waits `SENTINEL_RPH_COMMAND_AT` seconds (default 90)
/// after call, then executes `SENTINEL_RPH_COMMAND` on the loaded plugin.
/// No-op when SENTINEL_RPH_COMMAND is unset/empty. Does not block title join; exits
/// early when `title_done` is set.
pub fn spawn_command_trigger(
    plugin: Arc<Mutex<Option<PluginHandle>>>,
    title_done: Arc<AtomicBool>,
) {
    let Some(name) = std::env::var("SENTINEL_RPH_COMMAND")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let at_secs: u64 = std::env::var("SENTINEL_RPH_COMMAND_AT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(90);
    eprintln!("rph6 command trigger: armed name={name} at={at_secs}s");
    let spawn = std::thread::Builder::new()
        .name("rph-cmd-trigger".into())
        .spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(at_secs);
            while std::time::Instant::now() < deadline {
                if title_done.load(Ordering::Relaxed) {
                    eprintln!("rph6 command trigger: title exited before trigger ({name})");
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            if title_done.load(Ordering::Relaxed) {
                eprintln!("rph6 command trigger: title exited before trigger ({name})");
                return;
            }

            // Clone host state and release the plugin mutex before blocking on invoke.
            let host_state = {
                let g = match plugin.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                let Some(handle) = g.as_ref() else {
                    eprintln!("rph6 command trigger: no plugin loaded, cannot execute {name}");
                    return;
                };
                match handle {
                    PluginHandle::Native(p) => p.host_state().clone(),
                    PluginHandle::InTree(_) => {
                        eprintln!("rph6 command trigger: in-tree plugin has no command registry");
                        return;
                    }
                }
            };

            let take_logs = || -> Vec<String> {
                match host_state.log_lines.lock() {
                    Ok(mut g) => std::mem::take(&mut *g),
                    Err(p) => std::mem::take(&mut *p.into_inner()),
                }
            };

            if !host_state.commands.contains_name(&name) {
                eprintln!("rph6 command trigger: command not registered: {name}");
                for line in take_logs() {
                    eprintln!("rph6 plugin-log: {line}");
                }
                return;
            }
            for line in take_logs() {
                eprintln!("rph6 plugin-log: {line}");
            }

            let mut out = [0u8; 256];
            let code = host_state.commands.execute(
                &name,
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len(),
            );
            let end = out.iter().position(|&b| b == 0).unwrap_or(out.len());
            let out_preview = String::from_utf8_lossy(&out[..end]);
            eprintln!("rph6 command trigger: executed name={name} code={code} out={out_preview}");
            for line in take_logs() {
                eprintln!("rph6 plugin-log: {line}");
            }

            // Liveness + getter evidence: always try both sentinel_ping and sentinel_getter once.
            for extra in ["sentinel_ping", "sentinel_getter"] {
                if extra == name || !host_state.commands.contains_name(extra) {
                    continue;
                }
                let mut out2 = [0u8; 256];
                let code2 = host_state.commands.execute(
                    extra,
                    std::ptr::null(),
                    0,
                    out2.as_mut_ptr(),
                    out2.len(),
                );
                let end2 = out2.iter().position(|&b| b == 0).unwrap_or(out2.len());
                let out2_preview = String::from_utf8_lossy(&out2[..end2]);
                eprintln!(
                    "rph6 command trigger: executed name={extra} code={code2} out={out2_preview}"
                );
                for line in take_logs() {
                    eprintln!("rph6 plugin-log: {line}");
                }
            }
        });
    if let Err(e) = spawn {
        eprintln!("rph6 command trigger: failed to spawn thread: {e}");
    }
}
