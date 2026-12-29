use std::path::Path;

use anyhow::{Context, Result};

use crate::{Console, Unimplemented};

pub fn run(
    exe: &Path,
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Console,
    stream_budget: Option<u64>,
    card_budget: Option<u64>,
    title_args: &[String],
    t2_options: Option<crate::title_tick_t2::Options>,
    observer_options: Option<crate::live_observer::Options>,
    getter_options: Option<sentinel_title_tick::host_getter::Options>,
) -> Result<()> {
    use sentinel_hle::{HleResolver, HostPolicy};
    use sentinel_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};
    use std::sync::Arc;

    crate::live_observer::validate_modes(observer_options.is_some(), t2_options.is_some())?;
    let native_service_options =
        crate::native_service::Options::from_env().map_err(anyhow::Error::msg)?;
    let native_exec_mode = native_service_options.as_ref().map(|o| o.exec_mode());
    let world_flag = match std::env::var("SENTINEL_WORLD_SERVICE") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => anyhow::bail!("SENTINEL_WORLD_SERVICE is not valid Unicode: {error}"),
    };
    let world_service = crate::plugin::configured_world_service(world_flag.as_deref())
        .map_err(anyhow::Error::msg)?;
    if world_service.is_some() {
        anyhow::ensure!(observer_options.is_some(),
            "SENTINEL_WORLD_SERVICE=1 requires SENTINEL_OBSERVE_0X8B=1 for the owned-hit world source");
        anyhow::ensure!(native_exec_mode == Some(crate::native_service::ExecMode::VehOwnedHit),
            "SENTINEL_WORLD_SERVICE=1 requires SENTINEL_NATIVE_CALL_EXEC=veh_owned_hit");
    }
    crate::native_service::validate_exec_mode(
        native_exec_mode.unwrap_or_default(),
        native_service_options.is_some(),
        observer_options.is_some(),
    )
    .map_err(anyhow::Error::msg)?;
    // One process-wide call permit: VEH-owned execution cannot run beside
    // the T3 getter (live or dry-run, i.e. any getter options) or resident
    // T2, which would be a second concurrent call authority.
    anyhow::ensure!(
        !veh_conflicts(
            native_exec_mode == Some(crate::native_service::ExecMode::VehOwnedHit),
            getter_options.is_some(),
            t2_options.is_some(),
        ),
        "SENTINEL_NATIVE_CALL_EXEC=veh_owned_hit cannot combine with the T3 getter (live or dry-run) or resident T2"
    );
    anyhow::ensure!(
        getter_options.is_none() || observer_options.is_some(),
        "host getter diagnostic requires an observer"
    );
    // A title that relaunched itself: the old process must be gone first.
    sentinel_hle::modules::lifecycle::wait_for_previous();
    let cfg = sentinel_core::Config::load()?;
    let original = std::fs::read(exe).with_context(|| format!("reading {}", exe.display()))?;
    // Hash exactly the original bytes that will be prepared and mapped, not the loader's BLAKE3 cache identity.
    let t2_enabled = t2_options.is_some();
    let observer_enabled = observer_options.is_some();
    let diagnostics_only =
        !crate::optional_modules_allowed(t2_enabled, observer_enabled, getter_options.is_some());
    // Explicit VEH service mode is the only observer-mode exception, and it
    // permits managed plugins only: optional modules, mods, and the native
    // plugin DLL stay suppressed under `diagnostics_only` below.
    let veh_mode = veh_service_mode(observer_enabled, native_exec_mode);
    let diagnostic_sha256 =
        diagnostics_only.then(|| sentinel_title_tick::resident::original_sha256(&original));
    let native_service_sha256 = native_service_options
        .as_ref()
        .map(|_| sentinel_title_tick::resident::original_sha256(&original));
    let t2_install = t2_options.zip(diagnostic_sha256);
    let prepared = sentinel_loader::prepare(&original)?;
    let hash = prepared.original_hash.to_hex();
    let build = sentinel_game::identify(&hash);
    match build {
        Some(build) => println!("build          {} ({hash})", build.label),
        None => println!("build          unknown ({hash})"),
    }

    let images = cfg.cache_subdir("images")?;
    let image = sentinel_loader::load(&prepared, &images)?;
    // A later executable-like mapping through the DLL loader can replace the saved index.
    let t2_saved_tls_index = sentinel_loader::title_tls_index();
    let native_call_service = native_service_options
        .map(|options| {
            // Both identities name the same bytes passed to prepare/load above;
            // this is mapping provenance metadata, not runtime seam qualification.
            let sha256 = native_service_sha256.expect("native service opt-in computes SHA-256");
            options.create(sentinel_title_tick::native_service::ServiceImage {
                original_sha256: sha256,
                mapped_original_sha256: sha256,
                loaded_base: image.base(),
                image_size: image.info().size_of_image as usize,
                saved_tls_index: t2_saved_tls_index,
            })
        })
        .transpose()
        .map_err(anyhow::Error::msg)?;
    let getter_diagnostic = getter_options.map(|options| {
        let sha256 = diagnostic_sha256.expect("getter opt-in computes original SHA-256");
        // The mapping comes from `prepare(&original)` above. Its identity names
        // those same original bytes, never the patched or relocated image.
        GetterPoller::new(options, sha256, sha256, image.base())
    });
    if let Some(getter) = getter_diagnostic
        .as_ref()
        .filter(|getter| getter.is_dry_run())
    {
        let observer_validation = crate::live_observer::validate_mapped_only(
            diagnostic_sha256.expect("getter opt-in computes original SHA-256"),
            image.info().image_base,
            image.base(),
            image.info().size_of_image as usize,
            t2_saved_tls_index,
        );
        let observer_state = if observer_validation.is_ok() {
            "passed"
        } else {
            "failed"
        };
        let saved_index = t2_saved_tls_index
            .map(|index| index.to_string())
            .unwrap_or_else(|| "unavailable".to_owned());
        if let Err(error) = &observer_validation {
            eprintln!(
                "observe-0x8b dry-run validation failed observer_armed=false title_executed=false error={error:#}"
            );
        }
        let result = getter.dry_run_receipt().map(|receipt| {
            eprintln!(
                "title-tick-t3 {receipt} state=blocked observer_validation={observer_state} saved_tls_index={saved_index} observer_armed=false live_authority=false title_executed=false"
            );
        });
        // SAFETY: only the prepared main image has been mapped. No title code,
        // hook, observer, plugin, or image-address background job has started.
        unsafe { image.unload() };
        observer_validation.context("getter dry-run mapped observer validation failed")?;
        result?;
        println!("getter dry run complete; title was not executed");
        return Ok(());
    }
    sentinel_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?);
    // Our replacement shaders, before the title starts.
    sentinel_hle::modules::d3d12x::shader_replace::open().map_err(anyhow::Error::msg)?;
    // DirectStorage's decoded results, beside the translations.
    sentinel_hle::modules::dstorage::use_cache(cfg.cache_subdir("dstorage")?);
    // The title's watchdog is fed while a draw or dispatch waits for its
    // pipeline (`sentinel_gpu::pipeline`, "wait for every pipeline").
    if let Some(heartbeat) =
        sentinel_loader::watchdog_heartbeat(image.base(), &prepared.original_hash)
    {
        sentinel_hle::modules::d3d12x::feed_watchdog_at(heartbeat);
    }
    quiet_title_watchdog(image.base(), &prepared.original_hash);
    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: one run's memory map).
    // Retain original hash/metadata for the RPH6 seam before dropping the PE view.
    let rph6_original_hash: [u8; 32] = *prepared.original_hash.as_bytes();
    let rph6_original_info = prepared.info.clone();
    drop(prepared);
    drop(original);
    sentinel_hle::runtime::set_main_image(image.base());
    sentinel_hle::runtime::set_image_path(image.base(), exe);
    sentinel_hle::modules::kernel::set_title_args(exe, title_args);
    println!(
        "mapped at      {:#x} (preferred {:#x})",
        image.base(),
        image.info().image_base
    );
    let resolver = HleResolver::new(if strict {
        HostPolicy::none()
    } else {
        HostPolicy::default()
    });
    let wanted = |dll: &str| title_dll(&resolver.host, dll);
    let title_dir = exe.parent().unwrap_or(Path::new("."));
    // A missing manifest leaves id 0 and no storage quota.
    let manifest =
        std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = sentinel_hle::runtime::Title::from_manifest(&manifest);
    let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id))?;
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    sentinel_hle::modules::files::mount_at('G', title_dir);
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    sentinel_hle::modules::files::mount_at('T', &temp);
    sentinel_hle::runtime::set_title(sentinel_hle::runtime::Title { storage, ..title });
    sentinel_hle::console::set(match console {
        Console::SeriesX => sentinel_hle::console::Console::SeriesX,
        Console::SeriesS => sentinel_hle::console::Console::SeriesS,
    });
    println!("console        {}", sentinel_hle::console::current().name());
    sentinel_hle::cardmem::ask(card_budget.map(|mb| mb << 20));
    let dlls = sentinel_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        sentinel_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    let show = |name: &str, report: BindReport| {
        println!(
            "bound          {name}: {} hle, {} host, {} title, {} missing",
            report.hle,
            report.host,
            report.title,
            report.missing.len()
        );
        for m in &report.missing {
            println!("  missing      {}!{}", m.dll, m.symbol);
        }
    };
    for (name, dll) in &dlls {
        show(name, dll.bind_imports(&with_dlls, policy)?);
    }
    let exe_name = exe.file_name().unwrap_or_default().to_string_lossy();
    show(&exe_name, image.bind_imports(&with_dlls, policy)?);
    if !execute {
        println!("not executing (pass --execute to start the title)");
        return Ok(());
    }
    if let Some(service) = world_service.as_ref() {
        crate::world_source::install_from_env(service)?;
    }
    let spawn_service = crate::world_source::install_spawn_from_env(world_service.is_some())?;
    // Native PlayStation button prompts (Cross / Circle / Square / Triangle / L1-R2 / Touchpad)
    // and PC Keyboard key-cap prompts:
    //   SENTINEL_PROMPTS=auto (default): PlayStation prompts if a DualSense/DS4 pad is connected
    //   SENTINEL_PROMPTS=playstation|ps|dualsense: force PlayStation prompts
    //   SENTINEL_PROMPTS=keys|keycaps|keyboard|kb: force PC keyboard key-cap prompts
    //   SENTINEL_PROMPTS=xbox: keep stock Xbox prompts
    // The settings file first: mouse and keyboard is a setting of the title's (`darner_mouse`,
    // the launcher's Controls tab and F10), and `auto` asks whether it is on.
    let display_size = sentinel_hle::settings::load(sentinel_hle::runtime::title().settings_file());
    if let Err(existing) = sentinel_gpu::dxgi::set_startup_display_size(display_size) {
        anyhow::bail!(
            "display: {}x{} was already selected before startup requested {}x{}",
            existing.width,
            existing.height,
            display_size.width,
            display_size.height
        );
    }
    {
        let prompts_env = std::env::var("SENTINEL_PROMPTS").ok();
        let env_lc = prompts_env
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase());
        if let Some(keys) = sentinel_hle::modules::gameinput::mnk::prompt_keys() {
            sentinel_game::prompts::use_bound_keys(keys);
        }
        sentinel_game::prompts::use_printed_letters(
            sentinel_hle::modules::gameinput::mnk::printed_letters(),
        );
        let style = match env_lc.as_deref() {
            Some("xbox") => None,
            Some("playstation" | "ps" | "dualsense") => {
                Some(sentinel_game::prompts::Style::PlayStation)
            }
            Some("keys" | "keycaps" | "keyboard" | "kb") => {
                Some(sentinel_game::prompts::Style::KeyCaps)
            }
            _ if sentinel_hle::modules::gameinput::playstation_pad_present() => {
                Some(sentinel_game::prompts::Style::PlayStation)
            }
            _ if sentinel_hle::modules::gameinput::mnk::enabled() => {
                Some(sentinel_game::prompts::Style::KeyCaps)
            }
            _ => None,
        };
        if let Some(style) = style {
            let label = match style {
                sentinel_game::prompts::Style::PlayStation => "PlayStation symbols",
                sentinel_game::prompts::Style::KeyCaps => "Keyboard key caps",
            };
            if let Some(b) = build {
                match unsafe { sentinel_game::prompts::hook::install(&image, b.key_prompts, style) }
                {
                    Ok(()) => println!("prompts        {label}: hook placed"),
                    Err(refused) => println!("prompts        {label}: {refused}"),
                }
            }
        }
        sentinel_hle::modules::gameinput::install_dualsense_triggers();
    }
    // Reserve a virtual-only cushion below 4 GiB before the host D3D12 device
    // (e.g. AMD `amdxc64.dll`) is created, so the title's 32-bit descriptor
    // heap reservation always fits.
    sentinel_hle::modules::xmem::reserve_low4g_cushion();
    // Which processors title threads run on, before anything starts one.
    sentinel_hle::modules::placement::start();
    crate::hooks::ui_pool_for_resolution(
        &hash,
        image.base(),
        matches!(console, Console::SeriesS),
        (display_size.width, display_size.height),
    );
    sentinel_loader::report_crashes();
    sentinel_loader::log_crashes_to(temp.with_file_name("crashes.log"));
    sentinel_hle::modules::kernel::report_host_aborts();
    sentinel_hle::runtime::use_console_timers();
    if let Some(said) = sentinel_hle::runtime::use_normal_priority() {
        println!("priority       {said}");
    }
    // Every thread's stack when the title stops for good (the stall observer).
    sentinel_hle::modules::d3d12x::stacks_at_stall(sentinel_loader::dump_stacks);
    #[cfg(feature = "diagnostics")]
    diagnostics();
    cpu_profile();
    // Before any hook: it aims the title's instructions at moved arrays, and a detour's copy of some would not follow.
    crate::subrender::recording_threads(&hash, image.base());
    crate::title_patches::install(&hash, image.base(), image.info().size_of_image as usize);
    bvh_builder(&image, &hash)?;
    crate::hooks::constant_uploads(&hash, image.base());
    crate::hooks::audio_mix_unlock(&hash, image.base());
    crate::hooks::capacities(&hash, image.base());
    crate::hooks::range_allocator(&hash, image.base());
    crate::pieces::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::stream_pager(&hash, image.base(), stream_budget.map(|mb| mb << 20))
        .map_err(anyhow::Error::msg)?;
    crate::mips::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::streamed_final(&hash, image.base());
    crate::hooks::render_phases(&hash, image.base());
    crate::hooks::render_phases_create(&hash, image.base());
    crate::hooks::reflex(&hash, image.base());
    crate::hooks::global_tables(&hash, image.base());
    crate::hooks::descriptor_tables(&hash, image.base());
    crate::hooks::wcheap_final(&hash, image.base());
    dlss(&hash, &image)?;
    crate::hooks::view_pool_free(&hash, image.base());
    crate::hooks::stream_band_choice(&hash, image.base());
    crate::hooks::settings(&hash, image.base());
    crate::hooks::first_person(&hash, image.base());
    crate::hooks::rain_height_range(&hash, image.base());
    crate::copyback::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    #[cfg(feature = "diagnostics")]
    crate::hooks::mip_counts(&hash, image.base());
    #[cfg(feature = "diagnostics")]
    crate::hooks::speech(&hash, image.base());
    crate::hooks::video_planes(&hash, image.base());
    crate::heap_events::heap_events(&hash, image.base());
    // Mouse and keyboard (`SENTINEL_MNK=1`): the mouse camera hook, before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { sentinel_hle::mousehook::install(image.base()) };
    let late = LateDlls {
        host: resolver.host.clone(),
        title_dir: title_dir.to_owned(),
        cache_dir: images,
        policy,
        mapped: std::sync::Mutex::new(dlls.clone()),
        lock: LoaderLock::default(),
    };
    sentinel_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        late.load(file, show).map_err(|e| format!("{e:#}"))
    }));
    // Title threads do not exist yet. The source is resident but admission stays closed until a fresh arm file appears.
    let mut t2_logger = if let Some((options, sha256)) = t2_install {
        // SAFETY: this LoadedImage is held through title execution; installation precedes spawn_main.
        Some(
            unsafe {
                sentinel_title_tick::resident::install(
                    sha256,
                    image.info().image_base,
                    image.base(),
                    image.info().size_of_image as usize,
                    t2_saved_tls_index,
                    &options.log_path,
                    &options.arm_path,
                )
            }
            .map_err(|e| anyhow::anyhow!("T2 install refused: {e}"))?,
        )
    } else {
        None
    };
    if t2_logger.is_some() {
        eprintln!("title-tick-t2 installed admission=closed; waiting for arm file");
        if let Some(index) = t2_saved_tls_index {
            let provenance = if index == 0 {
                "saved_os_assigned_zero"
            } else {
                "saved_os_assigned"
            };
            eprintln!(
                "title-tick-t2 tls_lookup=saved_loader_index index={index} provenance={provenance} block_resolution=gs58_indexed validation_policy=exact_read_each_edge fallback=none"
            );
        }
    }
    // RPH6 Phase 0 seam (minimal): idempotent stats init + optional plugin (native DLL or in-tree logger).
    sentinel_hle::modules::gameinput::initialize_present_stats();
    let rph6_enabled =
        !diagnostics_only && std::env::var("SENTINEL_PLUGIN_LOGGER").ok().as_deref() == Some("1");
    // Exact allowlist only. Empty until a known-good original title hash is explicitly pinned.
    // Diagnostic override: RPH6_ALLOWED_HASHES=hex[,hex...] (64 hex chars each).
    let rph6_allowed_hashes: Vec<[u8; 32]> = std::env::var("RPH6_ALLOWED_HASHES")
        .ok()
        .map(|s| {
            s.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|t| !t.is_empty())
                .filter_map(|t| {
                    let t = t.trim();
                    if t.len() != 64 {
                        return None;
                    }
                    let mut out = [0u8; 32];
                    let mut ok = true;
                    for i in 0..32 {
                        match u8::from_str_radix(&t[i * 2..i * 2 + 2], 16) {
                            Ok(b) => out[i] = b,
                            Err(_) => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if ok { Some(out) } else { None }
                })
                .collect()
        })
        .unwrap_or_default();
    let rph6_dll = if !diagnostics_only {
        std::env::var_os("SENTINEL_PLUGIN_DLL").map(std::path::PathBuf::from)
    } else {
        None
    };
    let rph6_descriptor = crate::plugin::make_descriptor(
        exe.to_path_buf(),
        rph6_original_hash,
        rph6_original_info.clone(),
    );
    let rph6_dispatcher = sentinel_gpu::queue::present_dispatcher();

    // Managed plugin assemblies are opt-in via a sibling `.entry` sidecar.
    // The optional copied-native tail remains blocked without a proven tick seam.
    // Observer mode permits them only in explicit VEH service mode.
    let mut managed_plugins = if managed_plugins_allowed(diagnostics_only, veh_mode) {
        match crate::plugin::start_managed_plugins(
            &rph6_descriptor,
            image.base(),
            rph6_dispatcher.clone(),
            native_call_service.clone(),
            world_service.clone(),
            spawn_service.clone(),
        ) {
            Ok(host) => host,
            Err(error) if std::env::var("SENTINEL_PLUGIN_STRICT").ok().as_deref() == Some("1") => {
                if let Some(logger) = t2_logger.as_mut() {
                    logger.shutdown().map_err(|cleanup| {
                        anyhow::anyhow!("managed plugin host startup failed: {error}; T2 cleanup also failed: {cleanup}")
                    })?;
                }
                return Err(anyhow::anyhow!(
                    "managed plugin host startup failed: {error}"
                ));
            }
            Err(error) => {
                eprintln!("managed plugin host not started (continuing): {error}");
                None
            }
        }
    } else {
        None
    };

    // Plugin lifecycle + command trigger around title execution.
    let rph6_plugin: std::sync::Arc<std::sync::Mutex<Option<sentinel_plugin_host::PluginHandle>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let rph6_title_done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let plugin_result = crate::plugin::start_selected(
        rph6_enabled,
        rph6_dll.as_deref(),
        rph6_descriptor.clone(),
        &rph6_allowed_hashes,
        rph6_dispatcher.clone(),
    );
    let plugin = match plugin_result {
        Ok(plugin) => plugin,
        Err(error) => {
            let managed_cleanup = crate::plugin::stop_managed_plugins(managed_plugins.take());
            if let Some(logger) = t2_logger.as_mut() {
                if let Err(cleanup) = logger.shutdown() {
                    return Err(anyhow::anyhow!(
                        "{error:#}; T2 cleanup also failed: {cleanup}"
                    ));
                }
            }
            if let Err(cleanup) = managed_cleanup {
                return Err(anyhow::anyhow!(
                    "{error:#}; managed plugin cleanup also failed: {cleanup}"
                ));
            }
            return Err(error);
        }
    };
    // Publish the native command host before the title and its HLE calls start.
    sentinel_hle::settings::set_command_host(crate::plugin::command_host(plugin.as_ref()));
    {
        let mut g = rph6_plugin.lock().unwrap_or_else(|p| p.into_inner());
        *g = plugin;
    }
    if !diagnostics_only {
        crate::plugin::spawn_command_trigger(rph6_plugin.clone(), rph6_title_done.clone());
    }

    // Register the service with the core before the observer arms inside
    // `live_observer::run` and before any title thread can spawn. Dropping
    // the returned guard clears the registration; that drop happens after
    // the observer, native plugin, and managed host stop (below).
    let veh_registration = match (veh_mode, native_call_service.as_ref()) {
        (true, Some(service)) => {
            let registration = service.register_veh_service().map_err(|status| {
                anyhow::anyhow!("registering VEH native call service refused: {status:?}")
            })?;
            registration.set_enabled(true);
            Some(registration)
        }
        _ => None,
    };

    // Window close terminates the process without returning from the title join.
    // Serialize both exits through the same host until its workers have drained.
    let managed_plugins = Arc::new(std::sync::Mutex::new(managed_plugins));
    if managed_plugins.lock().unwrap().is_some() {
        let pending = Arc::clone(&managed_plugins);
        sentinel_hle::modules::lifecycle::set_managed_retirement(Some(Box::new(move || {
            let mut host = pending.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(host) = host.take() {
                eprintln!("managed close requested");
                match crate::plugin::stop_managed_plugins(Some(host)) {
                    Ok(()) => eprintln!("managed close completed"),
                    Err(error) => eprintln!("managed close failed: {error}"),
                }
            }
        })));
    }
    let exec_result: anyhow::Result<u32> = (|| {
        if let Some(options) = observer_options {
            let result = crate::live_observer::run(
                options,
                diagnostic_sha256.expect("observer opt-in computes original SHA-256"),
                Arc::new(image),
                dlls,
                t2_saved_tls_index,
                sentinel_hle::modules::placement::title_thread,
                getter_diagnostic,
                world_service.clone(),
                spawn_service.clone(),
            );
            if let Err(error) = &result {
                eprintln!("observe-0x8b failed closed: {error:#}");
            }
            return result;
        }
        // SAFETY: imports are bound; from here on we run title code.
        let main = unsafe {
            Arc::new(image).spawn_main(dlls, sentinel_hle::modules::placement::title_thread)
        }?;
        let code = main
            .join()
            .map_err(|_| anyhow::anyhow!("title main thread panicked"))??;
        Ok(code)
    })();
    rph6_title_done.store(true, std::sync::atomic::Ordering::Relaxed);

    // Fence/drain the native observer before unloading any selected plugin.
    let t2_stop_result = t2_logger
        .as_mut()
        .map(|logger| logger.shutdown())
        .transpose()
        .map_err(|e| anyhow::anyhow!("T2 shutdown failed: {e}"));
    if let Ok(Some(report)) = &t2_stop_result {
        eprintln!(
            "title-tick-t2 shutdown source_disarmed={} retained={}",
            report.source_disarmed, report.retained
        );
    }

    // Clear the command host before the plugin it references is stopped.
    sentinel_hle::settings::set_command_host(None);
    let plugin_to_stop = {
        let mut g = rph6_plugin.lock().unwrap_or_else(|p| p.into_inner());
        g.take()
    };
    let plugin_stop_result = crate::plugin::stop(plugin_to_stop).map_err(|e| anyhow::anyhow!(e));
    sentinel_hle::modules::lifecycle::set_managed_retirement(None);
    let mut managed_plugins = managed_plugins.lock().unwrap_or_else(|e| e.into_inner());
    let managed_stop_result = crate::plugin::stop_managed_plugins(managed_plugins.take())
        .map_err(|error| anyhow::anyhow!("managed plugin cleanup failed: {error}"));
    // Clear the VEH registration only now: observer drained, command host
    // cleared, and native and managed plugins stopped above.
    drop(veh_registration);
    let mut cleanup_errors = Vec::new();
    if let Err(error) = t2_stop_result {
        cleanup_errors.push(format!("{error:#}"));
    }
    if let Err(error) = plugin_stop_result {
        cleanup_errors.push(format!("{error:#}"));
    }
    if let Err(error) = managed_stop_result {
        cleanup_errors.push(format!("{error:#}"));
    }
    let stop_result = if cleanup_errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(cleanup_errors.join("; ")))
    };

    match exec_result {
        Ok(code) => {
            stop_result?;
            println!("title exited with {code}");
            Ok(())
        }
        Err(e) => {
            if let Err(se) = stop_result {
                Err(anyhow::anyhow!("{e:#}; cleanup also failed: {se:#}"))
            } else {
                Err(e)
            }
        }
    }
}

/// Explicit VEH service mode: observer armed and the native exec mode is
/// exactly `veh_owned_hit` (service presence is validated separately).
fn veh_service_mode(
    observer_enabled: bool,
    exec: Option<crate::native_service::ExecMode>,
) -> bool {
    observer_enabled && matches!(exec, Some(crate::native_service::ExecMode::VehOwnedHit))
}

/// VEH-owned mode conflicts with any getter options (live getter or
/// dry-run) and with resident T2: only one process-wide call permit exists.
fn veh_conflicts(veh_mode: bool, getter_present: bool, t2_present: bool) -> bool {
    veh_mode && (getter_present || t2_present)
}

/// Managed plugins run normally outside diagnostic modes, and in observer
/// mode only under explicit VEH service mode. Nothing else is widened:
/// optional modules, mods, and the native plugin DLL stay suppressed.
fn managed_plugins_allowed(diagnostics_only: bool, veh_mode: bool) -> bool {
    !diagnostics_only || veh_mode
}

pub(crate) struct GetterPoller {
    diagnostic: sentinel_title_tick::host_getter::GetterDiagnostic,
    image: sentinel_title_tick::host_getter::ImageClaim,
    blocked_reported: bool,
}

impl GetterPoller {
    fn new(
        options: sentinel_title_tick::host_getter::Options,
        original_sha256: [u8; 32],
        mapped_original_sha256: [u8; 32],
        title_base: usize,
    ) -> Self {
        use sentinel_title_tick::TitleSha256;
        use sentinel_title_tick::host_getter::{GETTER_RVA, GetterDiagnostic, ImageClaim};

        Self {
            diagnostic: GetterDiagnostic::new(options),
            image: ImageClaim {
                original_sha256: TitleSha256::from_bytes(original_sha256),
                mapped_original_sha256: TitleSha256::from_bytes(mapped_original_sha256),
                title_base: title_base as u64,
                target_rva: GETTER_RVA,
            },
            blocked_reported: false,
        }
    }

    fn is_dry_run(&self) -> bool {
        self.diagnostic.options().dry_run()
    }

    fn dry_run_receipt(&self) -> Result<sentinel_title_tick::host_getter::Receipt> {
        anyhow::ensure!(
            self.is_dry_run(),
            "getter facade polling requires dry-run mode"
        );
        let receipt = self
            .diagnostic
            .poll(self.diagnostic.options().arm_at(), self.image)
            .context("getter dry-run poll produced no due receipt")?;
        anyhow::ensure!(!receipt.started, "getter dry run reported native entry");
        Ok(receipt)
    }

    fn blocked_due(&mut self, elapsed: std::time::Duration) -> bool {
        if self.is_dry_run()
            || self.blocked_reported
            || elapsed < self.diagnostic.options().arm_at()
        {
            return false;
        }
        self.blocked_reported = true;
        true
    }

    pub(crate) fn poll_blocked(&mut self, elapsed: std::time::Duration) {
        if let Some(line) = self.blocked_line(elapsed) {
            eprintln!("{line}");
        }
    }

    fn blocked_line(&mut self, elapsed: std::time::Duration) -> Option<String> {
        use sentinel_title_tick::SUPPORTED_TITLE_SHA256;
        use sentinel_title_tick::host_getter::{AV_BOUNDARY_COMPILED, GETTER_RVA, GLOBAL_RVA};

        if !self.blocked_due(elapsed) {
            return None;
        }
        // This only resolves copied scalars. The public poller and native
        // boundary remain untouched in non-dry-run mode.
        let resolved = (self.image.original_sha256 == SUPPORTED_TITLE_SHA256
            && self.image.mapped_original_sha256 == SUPPORTED_TITLE_SHA256
            && self.image.target_rva == GETTER_RVA
            && self.image.title_base != 0)
            .then(|| {
                self.image
                    .title_base
                    .checked_add(GETTER_RVA)
                    .zip(self.image.title_base.checked_add(GLOBAL_RVA))
                    .filter(|(target, global)| {
                        target.checked_add(1).is_some() && global.checked_add(4).is_some()
                    })
            })
            .flatten();
        let address = |value: Option<u64>| match value {
            Some(value) => format!("0x{value:x}"),
            None => "unavailable".to_owned(),
        };
        let target = address(resolved.map(|(target, _)| target));
        let global = address(resolved.map(|(_, global)| global));
        Some(format!(
            "title-tick-t3 getter status=NotReady reason=LiveAdmissionUnavailable target={target} global={global} lease=Unavailable dry_run=false boundary_compiled={AV_BOUNDARY_COMPILED} started=false state=blocked live_authority=false"
        ))
    }
}

#[cfg(test)]
mod getter_tests {
    use super::GetterPoller;
    use sentinel_title_tick::host_getter::{
        AV_BOUNDARY_COMPILED, BlockReason, GETTER_RVA, GLOBAL_RVA, LeaseState, Options,
    };
    use std::ffi::OsStr;
    use std::time::Duration;

    fn options(dry_run: bool) -> Options {
        Options::parse(
            Some(OsStr::new("1")),
            Some(OsStr::new("10")),
            dry_run.then(|| OsStr::new("1")),
            true,
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn dry_run_polls_at_arm_time_and_preserves_claim_and_receipt() {
        let sha256 = *sentinel_title_tick::SUPPORTED_TITLE_SHA256.as_bytes();
        let getter = GetterPoller::new(options(true), sha256, sha256, 0x140000000);
        let receipt = getter.dry_run_receipt().unwrap();
        assert_eq!(receipt.target, Some(0x140000000 + GETTER_RVA));
        assert_eq!(receipt.global, Some(0x140000000 + GLOBAL_RVA));
        assert_eq!(receipt.lease, LeaseState::Unavailable);
        assert_eq!(
            receipt.reason,
            if AV_BOUNDARY_COMPILED {
                BlockReason::MissingQualification
            } else {
                BlockReason::BoundaryUnavailable
            },
        );
        assert_eq!(receipt.boundary_compiled, AV_BOUNDARY_COMPILED);
        assert!(receipt.dry_run);
        assert!(!receipt.started);
        let text = receipt.to_string();
        assert!(text.contains("status=NotReady"), "{text}");
        assert!(text.contains("target=0x143e85810"), "{text}");
        assert!(text.contains("global=0x14abbef40"), "{text}");
        assert!(text.contains("lease=Unavailable"), "{text}");
    }

    #[test]
    fn dry_run_retains_a_mapping_identity_refusal() {
        let sha256 = *sentinel_title_tick::SUPPORTED_TITLE_SHA256.as_bytes();
        let getter = GetterPoller::new(options(true), sha256, [0; 32], 0x140000000);
        let receipt = getter.dry_run_receipt().unwrap();
        assert_eq!(receipt.reason, BlockReason::MappingIdentityMismatch);
        assert!(receipt.target.is_none());
        assert!(receipt.global.is_none());
        assert!(!receipt.started);
    }

    #[test]
    fn non_dry_run_only_reports_blocked_once_when_due() {
        let mut getter = GetterPoller::new(options(false), [0; 32], [0; 32], 0);
        assert!(getter.dry_run_receipt().is_err());
        assert!(!getter.blocked_due(Duration::from_secs(9)));
        assert!(getter.blocked_due(Duration::from_secs(10)));
        assert!(!getter.blocked_due(Duration::from_secs(11)));

        let mut dry_run = GetterPoller::new(options(true), [0; 32], [0; 32], 0);
        assert!(!dry_run.blocked_due(Duration::from_secs(10)));
    }

    #[test]
    fn non_dry_run_line_preserves_resolved_addresses_and_blocked_state() {
        let sha256 = *sentinel_title_tick::SUPPORTED_TITLE_SHA256.as_bytes();
        let mut getter = GetterPoller::new(options(false), sha256, sha256, 0x140000000);
        assert!(getter.blocked_line(Duration::from_secs(9)).is_none());
        assert_eq!(
            getter.blocked_line(Duration::from_secs(10)).unwrap(),
            format!(
                "title-tick-t3 getter status=NotReady reason=LiveAdmissionUnavailable target=0x143e85810 global=0x14abbef40 lease=Unavailable dry_run=false boundary_compiled={AV_BOUNDARY_COMPILED} started=false state=blocked live_authority=false"
            ),
        );
        assert!(getter.blocked_line(Duration::from_secs(11)).is_none());
    }
}

#[cfg(test)]
mod veh_service_tests {
    use super::{managed_plugins_allowed, veh_conflicts, veh_service_mode};
    use crate::native_service::ExecMode;

    #[test]
    fn veh_mode_requires_observer_and_exact_exec() {
        assert!(veh_service_mode(true, Some(ExecMode::VehOwnedHit)));
        assert!(!veh_service_mode(false, Some(ExecMode::VehOwnedHit)));
        assert!(!veh_service_mode(true, Some(ExecMode::Refused)));
        assert!(!veh_service_mode(true, None));
        assert!(!veh_service_mode(false, None));
    }

    #[test]
    fn veh_mode_conflicts_with_any_getter_or_t2() {
        assert!(veh_conflicts(true, true, false));
        assert!(veh_conflicts(true, false, true));
        assert!(veh_conflicts(true, true, true));
        assert!(!veh_conflicts(true, false, false));
        assert!(!veh_conflicts(false, true, true));
        assert!(!veh_conflicts(false, false, false));
    }

    #[test]
    fn managed_plugins_allowed_only_outside_diagnostics_or_in_veh_mode() {
        assert!(managed_plugins_allowed(false, false));
        assert!(managed_plugins_allowed(false, true));
        assert!(managed_plugins_allowed(true, true));
        assert!(!managed_plugins_allowed(true, false));
    }
}

/// The title's calls into the console's ray-tracing structure builder
/// (`XboxBvhBuilder.dll`) go to `sentinel_gpu::bvh`, which answers the prebuild with the host's
/// sizes and the build, rehydrate and copy calls with host structures alone (the prebuild with
/// the DLL's own when the host has no ray tracing), and the title's structure memory is the
/// layer's buffers (`crate::hooks::bvh_memory`). Only if all four imports are there and both
/// memory functions are detoured; else no import is touched (a detour placed runs the function
/// as it was), and nothing builds the title's structures.
fn bvh_builder(image: &sentinel_loader::LoadedImage, hash: &str) -> Result<()> {
    use sentinel_hle::bvh;
    const DLL: &str = "xboxbvhbuilder";
    const PREBUILD: &str = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@";
    let imports = [
        (PREBUILD, bvh::prebuild as *const () as usize),
        (
            "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@",
            bvh::build as *const () as usize,
        ),
        (
            "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@",
            bvh::rehydrate as *const () as usize,
        ),
        (
            "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@",
            bvh::copy as *const () as usize,
        ),
    ];
    // All four first: one missing, or bound to nothing (the prebuild's is called without host
    // ray tracing), leaves every slot as it was.
    let bound = |symbol: &str| {
        image
            .bound_import(DLL, symbol)
            .is_some_and(|(_, at)| at != 0)
    };
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| !bound(symbol)) {
        tracing::warn!(
            "hook: none for the ray-tracing structure builder: no bound import {missing}"
        );
        return Ok(());
    }
    if !crate::hooks::bvh_memory(hash, image.base()) {
        tracing::warn!(
            "hook: none for the ray-tracing structure builder: its structure memory's functions are not detoured"
        );
        return Ok(());
    }
    let mut console_prebuild = 0;
    for (symbol, entry) in imports {
        let original = image.hook_import(DLL, symbol, entry)?;
        if symbol == PREBUILD {
            console_prebuild = original.unwrap_or(0);
        }
        tracing::debug!("hook: {symbol} (host ray tracing)");
    }
    bvh::now_hooked(console_prebuild);
    Ok(())
}

/// Unless `SENTINEL_UPSCALER=off`: the title's FidelityFX upscaler is answered
/// by DLSS or FSR (`sentinel_gpu::dlss`, `sentinel_gpu::fsr`): the four
/// FidelityFX imports go to the layer and the title's upscaler pick is
/// detoured to the FidelityFX path. Everything is checked first (the build's
/// hooks, the imports, NGX and AMD's runtime on the host device); each of
/// the two missing is said, and with neither the title is left as it is.
fn dlss(hash: &str, image: &sentinel_loader::LoadedImage) -> Result<()> {
    use sentinel_hle::dlss;
    if !dlss::wanted() {
        return Ok(());
    }
    let not_used = |why: &str| {
        println!("dlss           not used: {why}");
        dlss::not_used(why);
    };
    const DLL: &str = "amd_fidelityfx_loader_xbox";
    let Some(mode) = sentinel_game::hooks::hooks(hash).and_then(|h| h.upscaler_mode) else {
        not_used("no hooks for this build (the upscaler's pick)");
        return Ok(());
    };
    let imports = [
        (
            "ffxCreateContext",
            dlss::create_context as *const () as usize,
        ),
        (
            "ffxDestroyContext",
            dlss::destroy_context as *const () as usize,
        ),
        ("ffxDispatch", dlss::dispatch as *const () as usize),
        ("ffxQuery", dlss::query as *const () as usize),
    ];
    if let Some((missing, _)) = imports
        .iter()
        .find(|(symbol, _)| image.bound_import(DLL, symbol).is_none())
    {
        not_used(&format!("no import {missing}"));
        return Ok(());
    }
    // Each upscaler readied by itself: one missing leaves the other.
    let mut ready = false;
    for (upscaler, name, prepared) in [
        (dlss::DLSS, "DLSS", dlss::prepare()),
        (dlss::FSR, "FSR", sentinel_hle::fsr::prepare()),
    ] {
        match prepared {
            Ok(line) => {
                println!("dlss           {name}: {line}");
                ready = true;
            }
            Err(why) => {
                println!("dlss           {name} not there: {why}");
                dlss::missing(upscaler, &why);
            }
        }
    }
    if !ready {
        not_used("neither DLSS nor FSR is there");
        return Ok(());
    }
    // The imports first: only the FidelityFX path calls them, and it is not
    // taken until the pick is detoured. The console's FidelityFX code is
    // never called.
    for (symbol, entry) in imports {
        image.hook_import(DLL, symbol, entry)?;
        tracing::debug!("hook: {symbol} (SENTINEL_UPSCALER)");
    }
    if crate::hooks::upscaler_mode(image.base(), &mode) {
        // Frame generation goes by the upscaler dispatch's inputs.
        crate::hooks::camera_source(hash, image.base());
        // Each generator's answer: NGX's where DLSS's prepare made it
        // ready, AMD's where its runtime loads (`sentinel_hle::ffx::prepare`).
        for line in sentinel_hle::dlssfg::prepare() {
            println!("dlss           {line}");
        }
    }
    Ok(())
}

/// `SENTINEL_IDLE_CAUSES=cpu`: what the busy threads do is sampled into
/// `cpu-profile.txt` beside the frame trace (`SENTINEL_FRAME_CSV`).
fn cpu_profile() {
    if std::env::var_os("SENTINEL_IDLE_CAUSES").is_none_or(|v| !v.eq_ignore_ascii_case("cpu")) {
        return;
    }
    match std::env::var_os("SENTINEL_FRAME_CSV") {
        Some(trace) => {
            let file = std::path::Path::new(&trace).with_file_name("cpu-profile.txt");
            sentinel_loader::sample_cpu(file, sentinel_gpu::frame_state);
        }
        None => tracing::warn!("cpu profile: SENTINEL_IDLE_CAUSES=cpu needs SENTINEL_FRAME_CSV; not made"),
    }
}

/// The debugging aids (README): scheduled stack dumps.
#[cfg(feature = "diagnostics")]
fn diagnostics() {
    sentinel_loader::dump_stacks_on_schedule();
    sentinel_hle::modules::audio::timing_probe();
}

/// DLLs the host or our runtime provide are never taken from the title.
fn title_dll(host: &sentinel_hle::HostPolicy, dll: &str) -> bool {
    !host.allows(dll) && !sentinel_hle::registry().iter().any(|m| m.serves(dll))
}

/// Title DLLs the title loads itself (`LoadLibrary`) that nothing imports,
/// e.g. The title's upscaler behind its FidelityFX loader.
struct LateDlls {
    host: sentinel_hle::HostPolicy,
    title_dir: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    policy: sentinel_loader::UnimplementedPolicy,
    /// Every title DLL mapped so far, to bind new ones against.
    mapped: std::sync::Mutex<Vec<(String, sentinel_loader::LoadedImage)>>,
    lock: LoaderLock,
}

impl LateDlls {
    /// Every `LoadLibrary` of the title comes here first. Returns a title
    /// image called `file`, mapping it and the title DLLs it needs first,
    /// binding them and running their `DllMain` on the calling thread, as
    /// the Windows loader would; `None` if `file` is no title image.
    fn load(
        &self,
        file: &str,
        show: impl Fn(&str, sentinel_loader::BindReport),
    ) -> Result<Option<usize>> {
        use sentinel_hle::runtime::{forget_image, image_named, set_image_path};
        // Waits while another thread initialises a DLL; a `DllMain` that
        // loads another DLL re-enters.
        self.lock.hold(|| {
            if let Some(base) = image_named(file) {
                return Ok(Some(base));
            }
            let new = {
                let mut mapped = self.mapped.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = |dll: &str| title_dll(&self.host, dll) && image_named(dll).is_none();
                let new = sentinel_loader::load_title_dll(
                    file,
                    &self.title_dir,
                    &self.cache_dir,
                    &wanted,
                )?;
                let hle = sentinel_hle::HleResolver::new(self.host.clone());
                let old = sentinel_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = sentinel_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    show(name, dll.bind_imports(&resolver, self.policy)?);
                    set_image_path(dll.base(), &self.title_dir.join(name));
                }
                // Visible before their `DllMain`s run, which may load more.
                mapped.extend(new.iter().cloned());
                new
            };
            let failed = new.iter().enumerate().find_map(|(i, (name, dll))| {
                // SAFETY: bound above, dependencies attached first.
                let attached = unsafe { dll.attach() };
                attached
                    .err()
                    .map(|e| (i, e.context(format!("attaching {name}"))))
            });
            let Some((i, error)) = failed else {
                return Ok(new.last().map(|(_, dll)| dll.base()));
            };
            // As `LoadLibrary` does when a `DllMain` fails: detach what this
            // load attached (the failed one too) and unmap all of it.
            let bases: Vec<_> = new.iter().map(|(_, d)| d.base()).collect();
            self.mapped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, d)| !bases.contains(&d.base()));
            for (_, done) in new[..=i].iter().rev() {
                // SAFETY: attached (or failing to) on this thread just now.
                unsafe { done.detach() };
            }
            for (_, dll) in new {
                forget_image(dll.base());
                // SAFETY: detached, and no title code holds it yet.
                unsafe { dll.unload() };
            }
            Err(error)
        })
    }
}

/// The Windows loader lock's shape: one thread at a time, re-entered by
/// the thread that holds it.
#[derive(Default)]
struct LoaderLock {
    owner: std::sync::Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: std::sync::Condvar,
}

impl LoaderLock {
    fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let me = std::thread::current().id();
        let lock = || self.owner.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut owner = lock();
            while owner.0.is_some_and(|o| o != me) {
                owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = (Some(me), owner.1 + 1);
        }
        let result = f();
        let mut owner = lock();
        owner.1 -= 1;
        if owner.1 == 0 {
            owner.0 = None;
            self.free.notify_one();
        }
        result
    }
}

/// `SENTINEL_TITLE_WATCHDOG=0`: the title's watchdog is told to quit. It ends
/// the process when its heartbeat has not changed for 30 one-second ticks,
/// by writing to address 0 (`+0x23cf683`, which reads as a crash); Sentinel AMD
/// feeds the heartbeat while a draw waits for its pipeline, but a stall
/// elsewhere (stream-in, a long driver call) still trips it. In
/// VIctory-NVIDIA every run on an RTX 5060 Laptop that ended at
/// `+0x23cf683` had stood 30 s with its frames stopped first. The flag is
/// set again every half second, as the title may clear it while it starts.
/// Off by default: with it a real hang stays a hang instead of ending.
fn quiet_title_watchdog(base: usize, hash: &blake3::Hash) {
    if !std::env::var("SENTINEL_TITLE_WATCHDOG").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let Some(flag) = sentinel_loader::watchdog_quit_flag(base, hash) else {
        eprintln!(
            "SENTINEL_TITLE_WATCHDOG=0: the title's watchdog is not where it is in 1.0.2.1; left alone"
        );
        return;
    };
    eprintln!("SENTINEL_TITLE_WATCHDOG=0: the title's 30 s watchdog is told to quit");
    let started = std::thread::Builder::new()
        .name("sentinel-watchdog-off".to_owned())
        .spawn(move || {
            loop {
                // SAFETY: a byte of the image's writable data (the flag the
                // watchdog reads), found by `watchdog_quit_flag`.
                let byte = unsafe { &*(flag as *const std::sync::atomic::AtomicU8) };
                byte.fetch_or(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        });
    if let Err(error) = started {
        eprintln!(
            "SENTINEL_TITLE_WATCHDOG=0: the title's watchdog could not be told to quit: {error}"
        );
    }
}
