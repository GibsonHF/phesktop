//! Loader bootstrap lifecycle: host process gating, sigscan caching, hook installation,
//! config application, and background update checks.

use std::env;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use phencord_common::health::{self, HookState};
use phencord_common::paths::file_sha256;
use phencord_common::{logging, PhencordConfig, PhencordPaths};
use phencord_runtime::PluginRuntime;
use phencord_sigscan::{locate_all, BinaryImage, ScanReport, SCAN_SCHEMA_VERSION};
use phencord_themes::ThemeEngine;

use crate::{
    actions, boot_gate, cef_embed, fakenitro, gpui, menus, native_input, plugin_bus, plugins, self_update,
    settings, theme_hook, watcher,
};

static BOOTSTRAPPED: AtomicBool = AtomicBool::new(false);
static EFFECTIVE_BG_ENABLED: AtomicBool = AtomicBool::new(false);
static EFFECTIVE_BG_OPACITY_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);
static BACKDROP_SYNC_LOCK: Mutex<()> = Mutex::new(());

/// Serializes backdrop drawn/config state into `ThemeEngine`, `theme_hook`, and health status
/// so concurrent config reloads and async backdrop callbacks never publish stale transparency.
fn sync_backdrop_theme_state(refresh_ui: bool) {
    {
        let _guard = BACKDROP_SYNC_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let enabled = EFFECTIVE_BG_ENABLED.load(Ordering::Acquire);
        let opacity = f32::from_bits(EFFECTIVE_BG_OPACITY_BITS.load(Ordering::Acquire));
        let drawn = phencord_backdrop::is_drawn();
        let active_transparent = enabled && drawn;
        ThemeEngine::global().set_backdrop_drawn(active_transparent);
        theme_hook::notify_config_changed(active_transparent, opacity);
        let (state, detail) = if enabled {
            (HookState::Active, format!("enabled (drawn={drawn})"))
        } else {
            (HookState::Skipped, "disabled in config".to_owned())
        };
        health::set_subsystem("backdrop", state, detail);
    }
    if refresh_ui {
        native_input::schedule_ui_refresh();
    }
}

/// Re-notifies `theme_hook` using the last merged config + live backdrop drawn state so
/// lightweight plugin setting edits do not clobber `--phencord-bg-*` transparency.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn notify_effective_backdrop_to_theme_hook() {
    let _guard = BACKDROP_SYNC_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let enabled = EFFECTIVE_BG_ENABLED.load(Ordering::Acquire);
    let opacity = f32::from_bits(EFFECTIVE_BG_OPACITY_BITS.load(Ordering::Acquire));
    let drawn = phencord_backdrop::is_drawn();
    theme_hook::notify_config_changed(enabled && drawn, opacity);
}

fn on_backdrop_drawn_changed(_drawn: bool) {
    sync_backdrop_theme_state(true);
}

/// Runs the plugin bootstrap sequence: publishes `report`, configures and installs or skips
/// `FakeNitro` (updating health), and lazily activates all enabled working native plugins.
pub(crate) fn run_plugin_boot<F>(
    report: &ScanReport,
    cfg: &PhencordConfig,
    install_fakenitro: F,
) -> plugins::BootSummary
where
    F: FnOnce(&phencord_sigscan::FakeNitroSigs) -> Result<String, String>,
{
    plugins::set_runtime_scan(report);
    fakenitro::apply_config(&cfg.fake_nitro);

    let fakenitro_installed = if !cfg.fake_nitro.enabled {
        log::info!(
            "fakenitro: disabled in config — skipping native hook installation (0 hooks attached)"
        );
        health::set_subsystem(
            "fakenitro",
            HookState::Skipped,
            "disabled in config (0 hooks)",
        );
        false
    } else if let Some(fn_sigs) = report
        .fake_nitro
        .as_ref()
        .ok()
        .filter(|_| plugins::fakenitro_should_install(cfg))
    {
        match install_fakenitro(fn_sigs) {
            Ok(summary) => {
                health::set_subsystem("fakenitro", HookState::Active, summary);
                true
            }
            Err(e) => {
                log::warn!("fakenitro: hook install failed: {e}");
                health::set_subsystem("fakenitro", HookState::Failed, e);
                false
            }
        }
    } else {
        let reason = match &report.fake_nitro {
            Err(e) => e.clone(),
            Ok(_) => plugins::plugin_support(plugins::FAKENITRO_SPEC.id)
                .unavailable_reason()
                .unwrap_or("Nitro capability hooks not found")
                .to_owned(),
        };
        log::warn!("fakenitro: {reason}");
        health::set_subsystem("fakenitro", HookState::Failed, reason);
        false
    };

    // Runs after FakeNitro installation so boot bus caps and active count reflect install state.
    plugins::init_at_boot_with_fakenitro(cfg, fakenitro_installed)
}

fn load_or_scan_sigs(
    paths: &PhencordPaths,
    image: &BinaryImage<'_>,
    sha: Option<&str>,
) -> ScanReport {
    if let Some(sha) = sha {
        let cache_path = paths.sig_cache_path(sha);
        if let Ok(raw) = fs::read_to_string(&cache_path) {
            if let Ok(cached) = serde_json::from_str::<ScanReport>(&raw) {
                if cached.schema_version == SCAN_SCHEMA_VERSION
                    && cached.format == image.format
                    && cached.arch == image.arch
                {
                    log::info!(
                        "sigscan: loaded cached signatures v{SCAN_SCHEMA_VERSION} for {sha}"
                    );
                    return cached;
                }
                log::info!(
                    "sigscan: cached schema/target mismatch (v{}, {:?}/{:?}) != (v{SCAN_SCHEMA_VERSION}, {:?}/{:?}), rescanning",
                    cached.schema_version,
                    cached.format,
                    cached.arch,
                    image.format,
                    image.arch,
                );
            }
        }
    }

    let t0 = Instant::now();
    let report = locate_all(image);
    log::info!(
        "sigscan: scanned {:.1} MiB ({} funcs) in {:.1} ms",
        report.text_size as f64 / (1024.0 * 1024.0),
        report.function_count,
        t0.elapsed().as_secs_f64() * 1000.0
    );

    if let Some(sha) = sha {
        let cache_path = paths.sig_cache_path(sha);
        if let Ok(json) = serde_json::to_string_pretty(&report) {
            let tmp_path = cache_path.with_extension(format!("json.tmp.{}", std::process::id()));
            if fs::write(&tmp_path, json).is_ok() && fs::rename(&tmp_path, &cache_path).is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
        }
    }
    report
}

pub(crate) fn apply_all_user_config(paths: &PhencordPaths) {
    gpui::invalidate_ui_caches();
    let cfg = match PhencordConfig::load_or_default(&paths.config_file) {
        Ok(c) => c,
        Err(e) => {
            log::error!("config: reload failed: {e}");
            return;
        }
    };

    fakenitro::apply_config(&cfg.fake_nitro);
    plugins::apply_config(&cfg);

    let parsed_theme = match ThemeEngine::global().reload_from_config(paths, &cfg) {
        Ok(t) => t,
        Err(e) => {
            log::error!("themes: reload failed: {e}");
            None
        }
    };

    // Merge theme `--phencord-bg-*` overrides with explicit `config.json` backdrop settings.
    let mut effective_bg = cfg.backdrop.clone();
    if let Some(ref t) = parsed_theme {
        if effective_bg.image.is_none() {
            if let Some(ref img) = t.backdrop.image {
                let trimmed = img.trim();
                if !trimmed.is_empty() && paths.resolve_contained(trimmed).is_some() {
                    effective_bg.image = Some(trimmed.to_owned());
                    effective_bg.enabled = true;
                } else if !trimmed.is_empty() {
                    log::warn!(
                        "backdrop: ignored theme --phencord-bg-image outside Phencord root: {trimmed}"
                    );
                }
            }
        }
        if let Some(blur) = t.backdrop.blur {
            if effective_bg.blur == 0.0 {
                effective_bg.blur = blur;
            }
        }
        if let Some(dim) = t.backdrop.dim {
            effective_bg.dim = dim;
        }
        if let Some(op) = t.backdrop.opacity {
            effective_bg.surface_opacity = op;
        }
        if let Some(fit) = t.backdrop.fit {
            effective_bg.fit = fit;
        }
    }

    {
        let _guard = BACKDROP_SYNC_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        EFFECTIVE_BG_ENABLED.store(effective_bg.enabled, Ordering::Release);
        EFFECTIVE_BG_OPACITY_BITS.store(effective_bg.surface_opacity.to_bits(), Ordering::Release);
    }
    match phencord_backdrop::apply(paths, &effective_bg) {
        Ok(()) => sync_backdrop_theme_state(false),
        Err(e) => {
            log::warn!("backdrop: apply failed: {e}");
            let _guard = BACKDROP_SYNC_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            EFFECTIVE_BG_ENABLED.store(false, Ordering::Release);
            ThemeEngine::global().set_backdrop_drawn(false);
            theme_hook::notify_config_changed(false, effective_bg.surface_opacity);
            health::set_subsystem("backdrop", HookState::Failed, e.to_string());
        }
    }

    match PluginRuntime::global().reload_from_disk(paths, &cfg) {
        Ok(statuses) => {
            let loaded = statuses.iter().filter(|s| s.loaded).count();
            let failed = statuses.iter().filter(|s| s.last_error.is_some()).count();
            health::set_subsystem(
                "runtime",
                if failed > 0 && loaded == 0 {
                    HookState::Failed
                } else {
                    HookState::Active
                },
                format!("{loaded} loaded, {failed} error(s), {} total", statuses.len()),
            );
        }
        Err(e) => {
            log::error!("runtime: reload failed: {e}");
            health::set_subsystem("runtime", HookState::Failed, e.to_string());
        }
    }
}

pub(crate) fn bootstrap_entry() {
    if !boot_gate::is_host_process() {
        return;
    }
    if BOOTSTRAPPED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = plugins::permissions_rpc_dev::record_startup_timing("loader:entry");

    let Ok(paths) = PhencordPaths::resolve() else {
        return;
    };
    let _ = paths.ensure_dirs();
    self_update::cleanup_stale_update_artifacts(&paths);
    logging::init_file_logger(&paths.log_file, false);

    let mut cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
    let safe_mode = boot_gate::is_safe_start(&mut cfg, &paths.config_file);

    let exe_sha = env::current_exe()
        .ok()
        .and_then(|p| file_sha256(&p).ok());
    let _ = plugins::permissions_rpc_dev::record_startup_timing("exe_hash:done");
    health::set_binary_info(exe_sha.clone(), safe_mode);
    if !safe_mode {
        cef_embed::prepare(&cfg);
    }

    log::info!(
        "phencord loader initialized (os={}, arch={}, safe_mode={}, sha={})",
        env::consts::OS,
        env::consts::ARCH,
        safe_mode,
        exe_sha.as_deref().unwrap_or("unknown")
    );

    // Phase 1: Live Mach-O/PE/ELF image parse + synchronous access-gate patch in RAM.
    // SAFETY: Inspects the running process's own main executable image during loader init.
    let image = match unsafe { BinaryImage::current_process() } {
        Ok(img) => img,
        Err(e) => {
            log::error!("sigscan: failed to inspect current process image: {e}");
            health::set_subsystem("sigscan", HookState::Failed, e.to_string());
            return;
        }
    };
    let base_live = image.base_va as usize;
    let report = load_or_scan_sigs(&paths, &image, exe_sha.as_deref());
    let _ = plugins::permissions_rpc_dev::record_startup_timing("sigscan:done");
    health::set_subsystem(
        "sigscan",
        HookState::Active,
        format!("{:?}/{:?}, {} funcs", report.format, report.arch, report.function_count),
    );

    if cfg.access_gate_bypass {
        match &report.access_gate {
            Ok(gate) => {
                let mut patched = 0usize;
                for &rva in &gate.evaluator_rvas {
                    let addr = image.rva_to_live(rva);
                    // SAFETY: `addr` is a validated access-gate evaluator entry in the live image.
                    match unsafe { phencord_hook::patch_return_true(addr) } {
                        Ok(_) => patched += 1,
                        Err(e) => log::error!("access_gate: failed to patch {rva:#x} ({addr:#x}): {e}"),
                    }
                }
                health::set_subsystem(
                    "access_gate",
                    if patched == gate.evaluator_rvas.len() {
                        HookState::Active
                    } else {
                        HookState::Failed
                    },
                    format!("{patched}/{} evaluators patched", gate.evaluator_rvas.len()),
                );
                log::info!(
                    "access_gate: patched {patched}/{} evaluators in RAM",
                    gate.evaluator_rvas.len()
                );
            }
            Err(e) => {
                log::warn!("access_gate: {e}");
                health::set_subsystem("access_gate", HookState::Failed, e.clone());
            }
        }
    } else {
        health::set_subsystem("access_gate", HookState::Skipped, "bypass disabled");
    }
    let _ = plugins::permissions_rpc_dev::record_startup_timing("access_gate:done");

    if safe_mode {
        log::info!("safe mode active - skipping themes, backdrop, plugins, and settings UI");
        health::set_subsystem("settings", HookState::Skipped, "safe mode");
        health::set_subsystem("mana_theme", HookState::Skipped, "safe mode");
        health::set_subsystem("fakenitro", HookState::Skipped, "safe mode");
        health::set_subsystem("backdrop", HookState::Skipped, "safe mode");
        health::set_subsystem("runtime", HookState::Skipped, "safe mode");
        return;
    }

    // Phase 2 (synchronous, before Discord spawns UI threads): install native User Settings & live ManaTheme hooks.
    match &report.settings {
        // SAFETY: `base_live`, `s`, and `report.gpui` were verified against the live image.
        Ok(s) => match unsafe { settings::install(base_live, s, report.gpui.as_ref().ok()) } {
            Ok(summary) => health::set_subsystem("settings", HookState::Active, summary),
            Err(e) => {
                log::warn!("settings: hook install failed: {e}");
                health::set_subsystem("settings", HookState::Failed, e);
            }
        },
        Err(e) => {
            log::warn!("settings: {e}");
            health::set_subsystem("settings", HookState::Failed, e.clone());
        }
    }

    match &report.mana_theme {
        // SAFETY: `base_live` and `m` were verified against the live Discord Phoenix image.
        Ok(m) => match unsafe { theme_hook::install(base_live, m) } {
            Ok(summary) => health::set_subsystem("mana_theme", HookState::Active, summary),
            Err(e) => {
                log::warn!("mana_theme: hook install failed: {e}");
                health::set_subsystem("mana_theme", HookState::Failed, e);
            }
        },
        Err(e) => {
            log::warn!("mana_theme: {e}");
            health::set_subsystem("mana_theme", HookState::Failed, e.clone());
        }
    }
    let _ = plugins::permissions_rpc_dev::record_startup_timing("settings_theme:hooked");

    // Record shared message JSON pipeline & native plugin RVAs WITHOUT attaching any hooks yet (strictly lazy).
    if let Ok(fn_sigs) = &report.fake_nitro {
        // SAFETY: `base_live` and `fn_sigs` were verified against the live Discord Phoenix process image.
        unsafe { plugin_bus::init(base_live, fn_sigs) };
    }
    if let Ok(gpui_sigs) = &report.gpui {
        if let Some(tap) = &gpui_sigs.ui_tap {
            // SAFETY: `tap.alloc_rva` and `tap.dealloc_rva` are Discord's verified `__rust_alloc`/`__rust_dealloc`.
            unsafe {
                plugin_bus::set_discord_allocator(
                    base_live.wrapping_add(tap.alloc_rva as usize),
                    base_live.wrapping_add(tap.dealloc_rva as usize),
                );
            }
        }
    }
    if let Ok(ph_sigs) = &report.plugin_hooks {
        // SAFETY: `base_live` and `ph_sigs` were verified against the live Discord Phoenix process image.
        unsafe { plugin_bus::init_plugin_hooks(base_live, ph_sigs) };
        crate::open_in_app::init(base_live, ph_sigs);
        crate::system_badge::init(base_live, ph_sigs);
    }
    if let Ok(act_sigs) = &report.actions {
        // SAFETY: `base_live` and `act_sigs` were verified against the live Discord Phoenix process image.
        unsafe { actions::init(base_live, act_sigs) };
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if report.epoll_wait_sites.is_empty() {
        log::warn!("native_input: event loop wait sites not found; queued actions will not run");
    } else {
        native_input::install_event_loop_hooks(base_live, &report.epoll_wait_sites);
    }
    if let Ok(menu_sigs) = &report.menus {
        // SAFETY: `base_live` and `menu_sigs` were verified against the live Discord Phoenix image.
        unsafe { menus::init(base_live, menu_sigs) };
    }

    // SAFETY: `base_live` and `fn_sigs` were verified against the live Discord Phoenix image.
    let _ = run_plugin_boot(&report, &cfg, |fn_sigs| unsafe {
        fakenitro::install(base_live, fn_sigs)
    });
    let _ = plugins::permissions_rpc_dev::record_startup_timing("plugins:boot_done");

    // Defer UI/runtime startup to a background thread so dyld/OS loader returns immediately.
    let gw_sigs = report.gateway.clone();
    let upd_cfg = cfg.updates.clone();
    let _ = std::thread::Builder::new()
        .name("phencord-bootstrap".to_owned())
        .spawn(move || {
            // Brief wait so Discord's main() initializes NSApplication / GPUI cleanly.
            std::thread::sleep(Duration::from_millis(400));

            native_input::install();
            phencord_backdrop::set_drawn_callback(on_backdrop_drawn_changed);

            match &gw_sigs {
                Ok(gw) => health::set_subsystem(
                    "gateway",
                    HookState::Active,
                    format!(
                        "{} adopt, {} dispatch anchors located",
                        gw.socket_adopt_rvas.len(),
                        gw.dispatch_observer_rvas.len()
                    ),
                ),
                Err(e) => health::set_subsystem("gateway", HookState::Failed, e.clone()),
            }

            apply_all_user_config(&paths);
            watcher::spawn_file_watcher(paths.clone());
            let _ = plugins::permissions_rpc_dev::record_startup_timing("bootstrap:ready");

            // Background update check -> drives Discord-style interactive update popup.
            if upd_cfg.auto_check && phencord_updater::github_updates_enabled(&upd_cfg.github_repo) {
                self_update::spawn_startup_update_check(paths, upd_cfg);
            }
        });
}
