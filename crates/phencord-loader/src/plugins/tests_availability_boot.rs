//! Tests for bootstrap scan publication, FakeNitro install/bus-cap gating, availability
//! caching, required-plugin activation alignment, and Plugins page search over Required Plugins.

use super::api::HookCaps;
use super::availability::{
    cache_build_count, set_platform_for_tests, set_runtime_scan_for_tests, ScanAvailability,
    TargetPlatform,
};
use super::lifecycle::{boot_active_count, boot_bus_caps};
use super::tests_availability::sample_scan_report_full;
use super::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};
use super::*;

#[test]
fn bootstrap_run_plugin_boot_publishes_scan_gates_fakenitro_and_records_health() {
    use phencord_common::health::{self, HookState};

    let _env = TestEnvGuard::acquire();
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));

    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.fake_nitro.enabled = true;
    let fn_bus = HookCaps::OUTGOING_MESSAGE
        .union(HookCaps::EDIT_MESSAGE)
        .union(HookCaps::INCOMING_MESSAGE);

    // 1. Full scan: scan published BEFORE install; FakeNitro installs BEFORE init_at_boot.
    let full_report = sample_scan_report_full();
    let mut install_calls = 0usize;
    let boot = crate::bootstrap::run_plugin_boot(&full_report, &cfg, |_| {
        install_calls += 1;
        // Must run before init_at_boot activates plugins.
        assert!(!is_active("_core/noTrack"));
        Ok("10 nitro hooks".to_owned())
    });
    assert_eq!(install_calls, 1);
    assert!(boot.fakenitro_installed);
    assert!(boot.bus_caps.contains(fn_bus));
    assert_eq!(boot.active_count, active_count() + 1);
    assert!(boot.partial_plugins.is_empty());
    assert_eq!(plugin_support("vcDoubleClick"), PluginSupport::Native);
    assert_eq!(plugin_support(FAKENITRO_SPEC.id), PluginSupport::Native);
    assert_eq!(
        health::snapshot().subsystems.get("fakenitro").map(|s| s.state),
        Some(HookState::Active)
    );

    // 2. Missing voice_join_guard_rva in report -> published into runtime support by run_plugin_boot.
    set_runtime_scan_for_tests(None);
    let mut no_vc = full_report.clone();
    no_vc.plugin_hooks.as_mut().unwrap().voice_join_guard_rva = None;
    let _ = crate::bootstrap::run_plugin_boot(&no_vc, &cfg, |_| Ok("10 nitro hooks".to_owned()));
    assert!(plugin_support("vcDoubleClick").is_unavailable_on_platform());

    // 3. Partial FakeNitro (missing outgoing + custom themes): still installs, reports partial at boot.
    let mut partial_fn = full_report.clone();
    partial_fn.fake_nitro.as_mut().unwrap().parse_json_value_rva = None;
    partial_fn.fake_nitro.as_mut().unwrap().custom_themes_nitro_rva = None;
    let boot_partial = crate::bootstrap::run_plugin_boot(&partial_fn, &cfg, |_| {
        Ok("9 nitro hooks".to_owned())
    });
    assert!(boot_partial.fakenitro_installed);
    assert!(boot_partial.partial_plugins.contains(&FAKENITRO_SPEC.id));
    let (_, body) = plugin_partial_notice(FAKENITRO_SPEC.id)
        .expect("partial FakeNitro must expose a modal note");
    assert!(body.contains("custom themes") && body.contains("outgoing message hook"));

    // 4. Ok(empty FakeNitroSigs) with all 8 core Nitro hooks missing: install skipped, health = Failed.
    let mut empty_fn = full_report.clone();
    *empty_fn.fake_nitro.as_mut().unwrap() = phencord_sigscan::FakeNitroSigs::default();
    let mut empty_calls = 0usize;
    let boot_empty = crate::bootstrap::run_plugin_boot(&empty_fn, &cfg, |_| {
        empty_calls += 1;
        Ok("unreachable".to_owned())
    });
    assert_eq!(empty_calls, 0);
    assert!(!boot_empty.fakenitro_installed);
    assert!(!boot_empty.bus_caps.contains(HookCaps::OUTGOING_MESSAGE));
    assert_eq!(boot_empty.active_count, active_count());
    let empty_health = health::snapshot().subsystems.remove("fakenitro").unwrap();
    assert_eq!(empty_health.state, HookState::Failed);
    assert!(empty_health.detail.contains("Nitro capability hooks"));

    // 5. Scanner Err for fake_nitro: install skipped, health = Failed with scanner error text,
    //    no OUT/EDIT/IN bus caps requested, FakeNitro not counted active.
    let mut err_fn = full_report.clone();
    err_fn.fake_nitro = Err("has_premium_feature anchor not found".to_owned());
    let mut err_calls = 0usize;
    let boot_err = crate::bootstrap::run_plugin_boot(&err_fn, &cfg, |_| {
        err_calls += 1;
        Ok("unreachable".to_owned())
    });
    assert_eq!(err_calls, 0);
    assert!(!boot_err.fakenitro_installed);
    assert!(!boot_err.bus_caps.contains(HookCaps::OUTGOING_MESSAGE));
    assert_eq!(boot_err.active_count, active_count());
    let snap = health::snapshot();
    let fn_health = snap.subsystems.get("fakenitro").expect("fakenitro health");
    assert_eq!(fn_health.state, HookState::Failed);
    assert!(fn_health.detail.contains("has_premium_feature anchor not found"));

    // 6. Installer closure Err(e): FakeNitro not installed, no bus caps, health = Failed with detail.
    let mut fail_calls = 0usize;
    let boot_fail = crate::bootstrap::run_plugin_boot(&full_report, &cfg, |_| {
        fail_calls += 1;
        Err("attach failed".to_owned())
    });
    assert_eq!(fail_calls, 1);
    assert!(!boot_fail.fakenitro_installed);
    assert!(!boot_fail.bus_caps.contains(HookCaps::OUTGOING_MESSAGE));
    assert!(!boot_fail.bus_caps.contains(HookCaps::EDIT_MESSAGE));
    assert!(!boot_fail.bus_caps.contains(HookCaps::INCOMING_MESSAGE));
    assert_eq!(boot_fail.active_count, active_count());
    let fail_health = health::snapshot().subsystems.remove("fakenitro").unwrap();
    assert_eq!(fail_health.state, HookState::Failed);
    assert!(fail_health.detail.contains("attach failed"));

    // 7. Disabled FakeNitro: skipped with HookState::Skipped and 0 bus caps.
    cfg.fake_nitro.enabled = false;
    let boot_off = crate::bootstrap::run_plugin_boot(&full_report, &cfg, |_| {
        panic!("disabled FakeNitro must not call installer")
    });
    assert!(!boot_off.fakenitro_installed);
    assert_eq!(
        health::snapshot().subsystems.get("fakenitro").map(|s| s.state),
        Some(HookState::Skipped)
    );
}

#[test]
fn boot_bus_caps_active_count_and_restart_banner_follow_fakenitro_availability() {
    let _env = TestEnvGuard::acquire();
    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.fake_nitro.enabled = true;

    let fn_bus = HookCaps::OUTGOING_MESSAGE
        .union(HookCaps::EDIT_MESSAGE)
        .union(HookCaps::INCOMING_MESSAGE);

    // Uninstalled/unavailable FakeNitro requests zero message bus caps and adds 0 to active count.
    assert_eq!(boot_bus_caps(HookCaps::TYPING, &cfg, false), HookCaps::TYPING);
    assert_eq!(boot_active_count(5, false), 5);

    // Installed FakeNitro adds the shared message bus caps and counts +1 active.
    assert_eq!(
        boot_bus_caps(HookCaps::TYPING, &cfg, true),
        HookCaps::TYPING.union(fn_bus)
    );
    assert_eq!(boot_active_count(5, true), 6);

    // Disabled FakeNitro requests zero bus caps even if passed installed=true.
    cfg.fake_nitro.enabled = false;
    assert_eq!(boot_bus_caps(HookCaps::NONE, &cfg, true), HookCaps::NONE);

    // Unavailable FakeNitro suppresses the restart banner when toggled.
    let mut scan = ScanAvailability::all_present();
    scan.clear_all_nitro_hooks();
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    set_runtime_scan_for_tests(Some(scan));
    cfg.fake_nitro.enabled = !fakenitro::was_hooked_at_boot();
    let summary = init_at_boot(&cfg);
    assert!(!summary.fakenitro_installed);
    assert!(!summary.bus_caps.contains(HookCaps::OUTGOING_MESSAGE));
    assert_eq!(summary.active_count, active_count());
    assert!(!needs_restart(&cfg));

    // Partial FakeNitro (edit hook missing, nitro hooks present) keeps restart banner active.
    scan.nitro_premium_feature = true;
    scan.edit_message = false;
    set_runtime_scan_for_tests(Some(scan));
    assert!(needs_restart(&cfg));
}

#[test]
fn unavailable_plugins_and_required_no_track_match_their_support_status() {
    let _env = TestEnvGuard::acquire();
    let mut scan = ScanAvailability::all_present();
    scan.trigger_typing = false;
    scan.telemetry_science = false;
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    set_runtime_scan_for_tests(Some(scan));

    // 1. Unavailable `silentTyping` never activates; partially-available `_core/noTrack` DOES activate.
    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.fake_nitro.enabled = false;
    fakenitro::apply_config(&cfg.fake_nitro);
    cfg.plugins.insert("silentTyping".to_owned(), true);
    cfg.plugins.insert("volumeBooster".to_owned(), true);
    init_at_boot(&cfg);

    assert!(!is_active("silentTyping"));
    assert!(!has_active_cap(HookCaps::TYPING));
    assert!(is_active("volumeBooster"));
    assert!(has_active_cap(HookCaps::VOICE_VOLUME));
    assert_eq!(plugin_support("_core/noTrack"), PluginSupport::Native);
    assert!(is_active("_core/noTrack"));
    assert!(plugin_partial_notice("_core/noTrack").is_some());

    // 2. When ALL 3 telemetry hooks are missing, `_core/noTrack` STILL stays Native and active
    //    because crash-report blocking needs no hook.
    scan.telemetry_beaker = false;
    scan.telemetry_metrics = false;
    set_runtime_scan_for_tests(Some(scan));
    init_at_boot(&cfg);
    assert_eq!(plugin_support("_core/noTrack"), PluginSupport::Native);
    assert!(is_active("_core/noTrack"));
    assert_eq!(
        crate::plugin_bus::telemetry::crash_reports_block_asked(),
        Some(true)
    );
    let (_, nt_body) = plugin_partial_notice("_core/noTrack")
        .expect("noTrack with 3 missing upload hooks must expose partial note");
    assert!(nt_body.contains("analytics uploads are not blocked"));
    assert!(nt_body.contains("Crash-report blocking"));

    // 3. Hot-reload: enabling another unavailable plugin attaches no hook; restoring hook activates it.
    scan.expand_roles = false;
    set_runtime_scan_for_tests(Some(scan));
    cfg.plugins.insert("alwaysExpandRoles".to_owned(), true);
    apply_config(&cfg);
    assert!(!is_active("alwaysExpandRoles"));
    assert!(!has_active_cap(HookCaps::EXPAND_ROLES));

    scan.trigger_typing = true;
    set_runtime_scan_for_tests(Some(scan));
    apply_config(&cfg);
    assert_eq!(plugin_support("silentTyping"), PluginSupport::Native);
    assert!(is_active("silentTyping"));
    assert!(has_active_cap(HookCaps::TYPING));
}

#[test]
fn availability_cache_reuses_snapshot_until_scan_updates() {
    let _env = TestEnvGuard::acquire();
    let report = sample_scan_report_full();
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    set_runtime_scan(&report);

    let builds_after_scan = cache_build_count();
    for spec in all_specs_including_fakenitro() {
        let _ = plugin_support(spec.id);
        let _ = plugin_partial_notice(spec.id);
    }
    assert_eq!(
        cache_build_count(),
        builds_after_scan,
        "repeated card/modal lookups must hit the cached snapshot without rebuilding"
    );

    let mut updated = report;
    updated.plugin_hooks.as_mut().unwrap().voice_join_guard_rva = None;
    set_runtime_scan(&updated);
    assert_eq!(cache_build_count(), builds_after_scan + 1);
    let sup_a = plugin_support("vcDoubleClick");
    let sup_b = plugin_support("vcDoubleClick");
    assert!(sup_a.is_unavailable_on_platform());
    // Repeated lookups share the cached `Arc<str>` buffer with zero per-card allocation.
    match (&sup_a, &sup_b) {
        (
            PluginSupport::UnavailableOnPlatform { missing: m1, .. },
            PluginSupport::UnavailableOnPlatform { missing: m2, .. },
        ) => assert_eq!(m1.as_ptr(), m2.as_ptr()),
        other => panic!("expected UnavailableOnPlatform, got {other:?}"),
    }
    let (nt1_t, nt1_b) = plugin_modal_notice("vcDoubleClick").unwrap();
    let (nt2_t, nt2_b) = plugin_modal_notice("vcDoubleClick").unwrap();
    assert_eq!(nt1_t.as_ptr(), nt2_t.as_ptr());
    assert_eq!(nt1_b.as_ptr(), nt2_b.as_ptr());
}

#[test]
fn plugin_search_reaches_required_plugins_and_matches_visible_text_only() {
    use crate::gpui::{plugin_matches_search, required_cards};

    let _env = TestEnvGuard::acquire();
    let mut scan = ScanAvailability::all_present();
    scan.voice_join_guard = false;
    scan.settings = false;
    scan.telemetry_science = false;
    scan.telemetry_beaker = false;
    scan.telemetry_metrics = false;
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    set_runtime_scan_for_tests(Some(scan));

    let vc = find_spec("vcDoubleClick").unwrap();
    let vc_sup = plugin_support(vc.id);

    // Visible pill badge matches regular cards and Required Plugins via the real `required_cards` path.
    assert!(plugin_matches_search(vc, &vc_sup, "not available"));
    let req_unavail = required_cards("not available");
    assert!(req_unavail.iter().any(|(s, _, show_sw)| s.id == "_core/settings" && !show_sw));
    let req_nyw = required_cards("not working yet");
    assert_eq!(req_nyw.len(), 5);
    assert!(req_nyw.iter().all(|(_, _, show_sw)| !show_sw));
    let req_all = required_cards("");
    assert!(req_all.iter().any(|(s, _, show_sw)| s.id == "_core/noTrack" && *show_sw));

    // Hidden modal-only reason text ("guard hook", "settings ui hooks") must NOT match card search.
    assert!(!plugin_matches_search(vc, &vc_sup, "guard hook"));
    assert!(required_cards("settings ui hooks").is_empty());

    // Arch-specific pill text is searchable too.
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_ARM64));
    let one_ping = find_spec("onePingPerDM").unwrap();
    assert!(plugin_matches_search(
        one_ping,
        &plugin_support(one_ping.id),
        "windows arm64"
    ));

    // Shared `plugin_modal_notice` serves both generic and FakeNitro modals (status + partial).
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    scan.edit_message = false;
    set_runtime_scan_for_tests(Some(scan));
    let (fn_t, fn_b) = plugin_modal_notice(FAKENITRO_SPEC.id).expect("FakeNitro partial modal notice");
    assert_eq!(&*fn_t, "Limited on this Discord build");
    assert!(fn_b.contains("edit message hook"));
    let (vc_t, vc_b) = plugin_modal_notice("vcDoubleClick").expect("vcDoubleClick unavailable modal notice");
    assert_eq!(&*vc_t, "Not available on Windows");
    assert!(vc_b.contains("voice join guard hook"));
    let (nt_t, nt_b) = plugin_modal_notice("_core/noTrack").expect("noTrack partial modal notice");
    assert_eq!(&*nt_t, "Limited on this Discord build");
    assert!(nt_b.contains("analytics uploads are not blocked"));
}

#[test]
fn no_track_stays_active_and_blocks_crash_reports_when_all_upload_hooks_missing() {
    let _env = TestEnvGuard::acquire();
    assert_eq!(crate::plugin_bus::telemetry::crash_reports_block_asked(), None);

    let mut scan = ScanAvailability::all_present();
    scan.telemetry_science = false;
    scan.telemetry_beaker = false;
    scan.telemetry_metrics = false;
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    set_runtime_scan_for_tests(Some(scan));

    let cfg = base_config_matching_boot_fakenitro();
    let boot = init_at_boot(&cfg);

    assert_eq!(plugin_support("_core/noTrack"), PluginSupport::Native);
    assert!(is_active("_core/noTrack"));
    assert!(
        boot.partial_plugins.contains(&"_core/noTrack"),
        "boot summary must record active partial registry plugins: {:?}",
        boot.partial_plugins
    );
    assert_eq!(
        crate::plugin_bus::telemetry::crash_reports_block_asked(),
        Some(true)
    );
    let (_, body) = plugin_partial_notice("_core/noTrack")
        .expect("noTrack without upload hooks must expose a partial notice");
    assert!(body.contains("analytics uploads are not blocked"));
    assert!(body.contains("Crash-report blocking"));
}

#[test]
fn expand_dependencies_skips_non_native_dependencies_and_registry_has_none() {
    let _env = TestEnvGuard::acquire();

    // 1. Direct gate check inside `expand_dependencies_with` (shared with `expand_dependencies`).
    let mut scan = ScanAvailability::all_present();
    scan.voice_join_guard = false;
    set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    set_runtime_scan_for_tests(Some(scan));

    let seeds: std::collections::HashSet<&'static str> = ["gameActivityToggle"].into_iter().collect();
    let expanded = super::registry::expand_dependencies_with(seeds, |id| match id {
        "gameActivityToggle" => &[
            "_api/userSettings", // Native
            "_api/notices",      // NotYetWorking
            "themeAttributes",   // UnsupportedOnPhoenix
            "pinDms",            // BuiltIntoDiscord
            "vcDoubleClick",     // UnavailableOnPlatform (missing voice_join_guard)
        ],
        _ => &[],
    });
    assert!(expanded.contains("gameActivityToggle"));
    assert!(expanded.contains("_api/userSettings"));
    for blocked in ["_api/notices", "themeAttributes", "pinDms", "vcDoubleClick"] {
        assert!(
            !expanded.contains(blocked),
            "expand_dependencies must never activate non-Native dependency '{blocked}'"
        );
    }

    // 2. Table check over every platform x scan state (None, full, empty):
    //    no Native plugin in the registry may depend on a non-Native plugin.
    let platforms = [
        TargetPlatform::WINDOWS_X64,
        TargetPlatform::WINDOWS_ARM64,
        TargetPlatform::MACOS_ARM64,
        TargetPlatform::MACOS_X64,
        TargetPlatform::LINUX_X64,
        TargetPlatform::LINUX_ARM64,
    ];
    let scans = [
        ("none", None),
        ("full", Some(ScanAvailability::all_present())),
        ("empty", Some(ScanAvailability::default())),
    ];
    for plat in platforms {
        set_platform_for_tests(Some(plat));
        for (scan_name, scan_opt) in scans {
            set_runtime_scan_for_tests(scan_opt);
            for spec in all_native_specs() {
                if !plugin_support(spec.id).is_working() {
                    continue;
                }
                for &dep in spec.dependencies {
                    assert!(
                        plugin_support(dep).is_working(),
                        "Native plugin '{}' depends on non-Native '{}' on {:?} (scan={scan_name})",
                        spec.id,
                        dep,
                        plat
                    );
                }
            }
        }
    }
}
