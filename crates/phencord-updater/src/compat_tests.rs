use super::*;
use crate::github::extract_supported_phoenix_version;

fn mk_release(version: &str, phoenix: Option<&str>) -> ReleaseInfo {
    ReleaseInfo {
        version: version.to_owned(),
        tag_name: format!("v{version}"),
        html_url: format!("https://github.com/GibsonHF/phesktop/releases/tag/v{version}"),
        body: phoenix
            .map(|p| format!("- Discord Phoenix: `{p}`\n"))
            .unwrap_or_default(),
        prerelease: false,
        channel: UpdateChannel::Beta,
        commit: None,
        published_at: None,
        platform_asset_name: None,
        platform_asset_url: None,
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: None,
        supported_phoenix_version: phoenix.map(str::to_owned),
    }
}

#[test]
fn extracts_supported_phoenix_version_from_release_notes() {
    let body = "## What's Changed\n- fix(loader): update hooks\n\n- Discord Phoenix: `2.0.101686`\n- Channel: `beta`\n";
    assert_eq!(
        extract_supported_phoenix_version(body).as_deref(),
        Some("2.0.101686")
    );
    assert_eq!(
        extract_supported_phoenix_version("Supported Phoenix: v2.0.102000 (macOS/Win)").as_deref(),
        Some("2.0.102000")
    );
    assert_eq!(extract_supported_phoenix_version("Discord Phoenix: invalid"), None);
    assert_eq!(extract_supported_phoenix_version("No version line here"), None);
}

#[test]
fn compares_phoenix_versions_numerically() {
    assert_eq!(
        compare_phoenix_versions("2.0.101686", "2.0.101081"),
        Some(Ordering::Greater)
    );
    assert_eq!(
        compare_phoenix_versions("2.0.101686", "2.0.101686"),
        Some(Ordering::Equal)
    );
    assert_eq!(
        compare_phoenix_versions("2.0.99999", "2.0.101686"),
        Some(Ordering::Less)
    );
    assert_eq!(compare_phoenix_versions("bad", "2.0.101686"), None);
}

#[test]
fn upstream_pre_update_states_cover_supported_patch_ready_and_wait() {
    // 1. User is on 2.0.101081, upstream is 2.0.101686, running Phencord already built for 2.0.101686 -> UpstreamSupported.
    let same_rel = mk_release("1.0.3", Some("2.0.101686"));
    let info = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "1.0.3",
        current_commit: "abc1234",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101686",
        channel: UpdateChannel::Beta,
        release: Some(&same_rel),
        installed_phoenix_version: Some("2.0.101081"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-old"),
        last_phoenix_sha: Some("sha-old"),
        upstream_phoenix_version: Some("2.0.101686"),
        degraded_subsystems: &[],
        active_hooks: 7,
        total_hooks: 7,
        dismissed_phoenix_sha: None,
        dismissed_phoenix_version: None,
    });
    assert_eq!(info.status, PhoenixCompatStatus::UpstreamSupported);
    assert!(!info.dismissed);

    // 2. User is on Phencord 1.0.2 (built for 2.0.101081), upstream Discord is 2.0.101686,
    //    and Phencord 1.0.3 explicitly supports 2.0.101686 -> UpstreamPatchReady.
    let info_ready = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "1.0.2",
        current_commit: "old1111",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101081",
        channel: UpdateChannel::Beta,
        release: Some(&same_rel),
        installed_phoenix_version: Some("2.0.101081"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-old"),
        last_phoenix_sha: Some("sha-old"),
        upstream_phoenix_version: Some("2.0.101686"),
        degraded_subsystems: &[],
        active_hooks: 7,
        total_hooks: 7,
        dismissed_phoenix_sha: None,
        dismissed_phoenix_version: None,
    });
    assert_eq!(info_ready.status, PhoenixCompatStatus::UpstreamPatchReady);
    assert!(info_ready.patch_targets_build);
    assert!(info_ready.status.has_installable_patch());

    // 3. Upstream Discord jumped to 2.0.102500, while even the newer Phencord 1.0.4 only lists 2.0.101686 -> UpstreamWaitForPatch.
    let older_target_rel = mk_release("1.0.4", Some("2.0.101686"));
    let info_wait = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "1.0.3",
        current_commit: "abc1234",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101686",
        channel: UpdateChannel::Beta,
        release: Some(&older_target_rel),
        installed_phoenix_version: Some("2.0.101686"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-cur"),
        last_phoenix_sha: Some("sha-cur"),
        upstream_phoenix_version: Some("2.0.102500"),
        degraded_subsystems: &[],
        active_hooks: 7,
        total_hooks: 7,
        dismissed_phoenix_sha: None,
        dismissed_phoenix_version: Some("2.0.102500"),
    });
    assert_eq!(info_wait.status, PhoenixCompatStatus::UpstreamWaitForPatch);
    assert!(info_wait.dismissed);
    assert!(!info_wait.status.has_installable_patch());
}

#[test]
fn degraded_states_distinguish_patch_ready_from_waiting_and_respect_dismissal() {
    let same_rel = mk_release("1.0.3", Some("2.0.101686"));
    let degraded = vec!["access_gate".to_owned(), "mana_theme".to_owned(), "settings".to_owned()];

    // No newer Phencord release -> DegradedWaitingForPatch (and respects dismissed_phoenix_sha).
    let waiting = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "1.0.3",
        current_commit: "abc1234",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101686",
        channel: UpdateChannel::Beta,
        release: Some(&same_rel),
        installed_phoenix_version: Some("2.0.101686"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-101686"),
        last_phoenix_sha: Some("sha-101081"),
        upstream_phoenix_version: Some("2.0.101686"),
        degraded_subsystems: &degraded,
        active_hooks: 4,
        total_hooks: 7,
        dismissed_phoenix_sha: Some("sha-101686"),
        dismissed_phoenix_version: None,
    });
    assert_eq!(waiting.status, PhoenixCompatStatus::DegradedWaitingForPatch);
    assert!(waiting.dismissed);
    assert_eq!(
        format_degraded_summary(&degraded),
        "Access Gate, Themes (+1 more)"
    );

    // Newer Phencord 1.0.4 drops targeting 2.0.101686 -> DegradedPatchReady (ignores old waiting dismissal!).
    let newer_rel = mk_release("1.0.4", Some("2.0.101686"));
    let ready = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "1.0.3",
        current_commit: "abc1234",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101081",
        channel: UpdateChannel::Beta,
        release: Some(&newer_rel),
        installed_phoenix_version: Some("2.0.101686"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-101686"),
        last_phoenix_sha: Some("sha-101081"),
        upstream_phoenix_version: Some("2.0.101686"),
        degraded_subsystems: &degraded,
        active_hooks: 4,
        total_hooks: 7,
        dismissed_phoenix_sha: Some("sha-101686"),
        dismissed_phoenix_version: None,
    });
    assert_eq!(ready.status, PhoenixCompatStatus::DegradedPatchReady);
    assert!(ready.patch_targets_build);
    assert!(!ready.dismissed);
}

#[test]
fn clean_discord_update_surfaces_updated_all_good_once() {
    let same_rel = mk_release("1.0.3", Some("2.0.101686"));
    let ok = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "1.0.3",
        current_commit: "abc1234",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101686",
        channel: UpdateChannel::Beta,
        release: Some(&same_rel),
        installed_phoenix_version: Some("2.0.101686"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-new"),
        last_phoenix_sha: Some("sha-old"),
        upstream_phoenix_version: Some("2.0.101686"),
        degraded_subsystems: &[],
        active_hooks: 7,
        total_hooks: 7,
        dismissed_phoenix_sha: None,
        dismissed_phoenix_version: None,
    });
    assert_eq!(ok.status, PhoenixCompatStatus::UpdatedAllGood);
    assert!(ok.phoenix_just_updated);
    assert!(!ok.dismissed);
}

#[test]
fn beta_channel_never_notifies_or_offers_nightly_release_in_banner_or_compat() {
    let nightly = ReleaseInfo {
        version: "0.1.1-nightly.20261216.29".to_owned(),
        tag_name: "v0.1.1-nightly.20261216.29".to_owned(),
        html_url: "https://github.com/GibsonHF/phesktop/releases/tag/v0.1.1-nightly.20261216.29"
            .to_owned(),
        body: "- Discord Phoenix: `2.0.102500`\n".to_owned(),
        prerelease: true,
        channel: UpdateChannel::Nightly,
        commit: Some("deadbee".to_owned()),
        published_at: None,
        platform_asset_name: None,
        platform_asset_url: None,
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: None,
        supported_phoenix_version: Some("2.0.102500".to_owned()),
    };

    let banner = crate::compute_banner_for_channel(
        "0.1.0",
        "1111111",
        "beta",
        UpdateChannel::Beta,
        Some(&nightly),
        Vec::new(),
        None,
        None,
    );
    assert_eq!(banner.kind, crate::UpdateKind::UpToDate);
    assert!(banner.title.is_none());

    let compat = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: "0.1.0",
        current_commit: "1111111",
        current_build_channel: "beta",
        built_for_phoenix_version: "2.0.101686",
        channel: UpdateChannel::Beta,
        release: Some(&nightly),
        installed_phoenix_version: Some("2.0.101686"),
        installed_phoenix_channel: Some("development"),
        installed_phoenix_sha: Some("sha-cur"),
        last_phoenix_sha: Some("sha-cur"),
        upstream_phoenix_version: Some("2.0.102500"),
        degraded_subsystems: &[],
        active_hooks: 7,
        total_hooks: 7,
        dismissed_phoenix_sha: None,
        dismissed_phoenix_version: None,
    });
    assert_eq!(compat.status, PhoenixCompatStatus::UpstreamWaitForPatch);
    assert!(!compat.status.has_installable_patch());
}
