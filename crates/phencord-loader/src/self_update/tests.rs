//! Unit tests for native self-updater progress formatting, guard reset, dismissal persistence,
//! and platform relaunch / dladdr path normalization.

use std::path::Path;

use phencord_backdrop::toast::DismissKind;
use phencord_updater::compute_banner;

use super::*;

#[test]
fn formats_download_progress_determinate_and_indeterminate() {
    let (lbl, prog) = format_download_progress("v1.0.2", 4_404_019, Some(6_815_744));
    assert_eq!(lbl, "Downloading v1.0.2...");
    match prog {
        PromptProgress::Determinate { fraction, meta } => {
            assert!((fraction - 0.646).abs() < 0.01);
            let m = meta.unwrap();
            assert!(m.contains("65%") && m.contains("4.2 / 6.5 MB"), "meta={m}");
        }
        other => panic!("expected Determinate, got {other:?}"),
    }

    let (lbl2, prog2) = format_download_progress("v1.0.2", 2_097_152, None);
    assert!(lbl2.contains("2.0 MB"));
    assert_eq!(prog2, PromptProgress::Indeterminate);
}

#[test]
fn resolves_enclosing_macos_app_bundle() {
    let exe = Path::new("/Applications/Discord Development.app/Contents/MacOS/Discord Development");
    assert_eq!(
        platform::enclosing_macos_app_bundle(exe).as_deref(),
        Some(Path::new("/Applications/Discord Development.app"))
    );
    assert_eq!(platform::enclosing_macos_app_bundle(Path::new("/usr/bin/discord")), None);
}

#[test]
fn formats_version_pill_without_double_v_prefix() {
    assert_eq!(format_version_pill("0.1.0", UpdateChannel::Beta), "v0.1.0 · Beta");
    assert_eq!(format_version_pill("v0.1.0", UpdateChannel::Beta), "v0.1.0 · Beta");
    assert_eq!(
        format_version_pill("nightly-deadbee", UpdateChannel::Nightly),
        "nightly-deadbee · Nightly"
    );
}

#[test]
fn in_flight_guard_resets_flag_on_drop_and_panic_and_keeps_flag_when_disarmed() {
    static TEST_GUARD_LOCK: Mutex<()> = Mutex::new(());
    let _serial = TEST_GUARD_LOCK.lock().unwrap();

    UPDATE_IN_FLIGHT.store(true, Ordering::Release);
    {
        let _g = InFlightGuard { armed: true };
        assert!(is_update_in_flight());
    }
    assert!(
        !is_update_in_flight(),
        "dropping armed InFlightGuard must clear UPDATE_IN_FLIGHT"
    );

    UPDATE_IN_FLIGHT.store(true, Ordering::Release);
    let panicked = std::panic::catch_unwind(|| {
        let _g = InFlightGuard { armed: true };
        panic!("simulated worker panic");
    });
    assert!(panicked.is_err());
    assert!(
        !is_update_in_flight(),
        "unwinding through armed InFlightGuard must clear UPDATE_IN_FLIGHT"
    );

    UPDATE_IN_FLIGHT.store(true, Ordering::Release);
    {
        let mut g = InFlightGuard { armed: true };
        g.disarm();
    }
    assert!(
        is_update_in_flight(),
        "disarmed InFlightGuard must keep UPDATE_IN_FLIGHT set until process exit"
    );

    // Also verify clear_update_status respects UPDATE_IN_FLIGHT.
    *UPDATE_STATUS.lock().unwrap() = Some("Update failed: network".to_owned());
    clear_update_status();
    assert_eq!(
        current_update_status().as_deref(),
        Some("Update failed: network"),
        "status must not clear while update is in flight"
    );
    UPDATE_IN_FLIGHT.store(false, Ordering::Release);
    clear_update_status();
    assert_eq!(current_update_status(), None);
}

#[test]
fn prompt_dismiss_handler_persists_version_only_on_later_not_close() {
    let dir = std::env::temp_dir().join(format!(
        "phencord-dismiss-ver-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    let paths = PhencordPaths::from_root(dir.clone());
    paths.ensure_dirs().unwrap();

    // Clicking `×` (Close) dismisses for this session ONLY and must NOT persist `dismissed_version`.
    let target_ver = DismissTarget::PhencordVersion("1.0.9".to_owned());
    handle_prompt_dismiss(&paths, &target_ver, DismissKind::Close);
    let cfg_after_close = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(
        cfg_after_close.updates.dismissed_version, None,
        "DismissKind::Close must not persist dismissed_version"
    );

    // Clicking `Later` persists `dismissed_version` so repeat startup popups are suppressed.
    handle_prompt_dismiss(&paths, &target_ver, DismissKind::Later);
    let cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(cfg.updates.dismissed_version.as_deref(), Some("1.0.9"));

    // Clicking `Got it` on a Phoenix warning persists `dismissed_phoenix_sha` and `dismissed_phoenix_version`.
    handle_prompt_dismiss(
        &paths,
        &DismissTarget::PhoenixSha("deadbeef".to_owned()),
        DismissKind::Later,
    );
    handle_prompt_dismiss(
        &paths,
        &DismissTarget::PhoenixUpstreamVersion("2.0.102000".to_owned()),
        DismissKind::Later,
    );
    let cfg_phx = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(cfg_phx.updates.dismissed_phoenix_sha.as_deref(), Some("deadbeef"));
    assert_eq!(
        cfg_phx.updates.dismissed_phoenix_version.as_deref(),
        Some("2.0.102000")
    );

    let rel = phencord_updater::ReleaseInfo {
        tag_name: "v1.0.9".to_owned(),
        version: "1.0.9".to_owned(),
        channel: UpdateChannel::Beta,
        prerelease: false,
        commit: None,
        html_url: "https://github.com/GibsonHF/phesktop/releases/tag/v1.0.9".to_owned(),
        published_at: None,
        body: String::new(),
        platform_asset_name: None,
        platform_asset_url: None,
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: None,
        supported_phoenix_version: None,
    };
    let banner = compute_banner(
        "1.0.1",
        Some(&rel),
        Vec::new(),
        cfg.updates.dismissed_version.as_deref(),
        None,
    );
    assert!(banner.dismissed, "persisted dismissed_version must suppress repeat popup");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resolves_linux_phencord_orig_to_wrapper_and_anchors_relative_dladdr_path() {
    let dir = std::env::temp_dir().join(format!(
        "phencord-linux-relaunch-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let wrapper = dir.join("DiscordDevelopment");
    let orig = dir.join("DiscordDevelopment.phencord-orig");
    fs::write(&orig, b"ELF").unwrap();
    // Without wrapper file, falls back to orig.
    assert_eq!(platform::resolve_linux_relaunch_target(&orig), orig);
    // With regular wrapper file, prefers wrapper so LD_PRELOAD stays intact.
    fs::write(&wrapper, b"#!/bin/sh\n").unwrap();
    assert_eq!(platform::resolve_linux_relaunch_target(&orig), wrapper);

    #[cfg(unix)]
    {
        // Symlinked wrapper must NOT be chosen.
        fs::remove_file(&wrapper).unwrap();
        std::os::unix::fs::symlink(&orig, &wrapper).unwrap();
        assert_eq!(platform::resolve_linux_relaunch_target(&orig), orig);

        let anchored = platform::anchor_relative_path(
            std::path::PathBuf::from("./sub/../libphencord.so"),
            Path::new("/opt/discord"),
        );
        assert_eq!(anchored, Path::new("/opt/discord/libphencord.so"));
        assert!(anchored.is_absolute());
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn beta_channel_never_prompts_at_startup_for_nightly_release_only_for_beta() {
    let nightly_rel = phencord_updater::ReleaseInfo {
        tag_name: "v0.1.1-nightly.20261216.29".to_owned(),
        version: "0.1.1-nightly.20261216.29".to_owned(),
        channel: UpdateChannel::Nightly,
        prerelease: true,
        commit: Some("deadbee".to_owned()),
        html_url: "https://github.com/GibsonHF/phesktop/releases/tag/v0.1.1-nightly.20261216.29"
            .to_owned(),
        published_at: None,
        body: String::new(),
        platform_asset_name: None,
        platform_asset_url: None,
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: None,
        supported_phoenix_version: None,
    };
    let nightly_banner = phencord_updater::compute_banner_for_channel(
        "0.1.0",
        "1111111",
        "beta",
        UpdateChannel::Beta,
        Some(&nightly_rel),
        Vec::new(),
        None,
        None,
    );
    assert!(!should_prompt_at_startup(&nightly_banner, true));

    let mut beta_rel = nightly_rel;
    beta_rel.tag_name = "v0.1.1".to_owned();
    beta_rel.version = "0.1.1".to_owned();
    beta_rel.channel = UpdateChannel::Beta;
    beta_rel.prerelease = false;
    beta_rel.commit = None;
    let beta_banner = phencord_updater::compute_banner_for_channel(
        "0.1.0",
        "1111111",
        "beta",
        UpdateChannel::Beta,
        Some(&beta_rel),
        Vec::new(),
        None,
        None,
    );
    assert!(should_prompt_at_startup(&beta_banner, true));
}
