//! Phencord self-updater (GitHub Releases + SHA-256 checksum verification) and
//! official Discord Phoenix `full.distro` downloader (`phoenix-download` feature).
#![forbid(unsafe_code)]

pub mod archive;
pub mod compat;
pub mod github;
pub mod phoenix;
mod policy;

use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

pub use policy::{github_updates_enabled, LOCAL_BUILD_NOTICE, UPSTREAM_REPO};
pub use archive::{
    extract_release_archive, extract_release_archive_for_target, validate_binary_magic,
    ArchiveTarget, ExtractedUpdate,
};
pub use compat::{
    evaluate_phoenix_compat, format_degraded_summary, friendly_subsystem_name, PhoenixCompatInfo,
    PhoenixCompatInput, PhoenixCompatStatus,
};
pub use github::{
    check_latest_release, check_release, compare_phoenix_versions, download_verified_archive_asset,
    download_verified_archive_asset_with_progress, download_verified_release_asset,
    ensure_update_target, extract_supported_phoenix_version, is_newer_semver,
    is_platform_archive_asset, is_standalone_installer_asset, is_update_available,
    parse_checksums, parse_phoenix_version, validate_release_asset_name, verify_bytes_sha256,
    ReleaseInfo, UpdateChannel,
};
#[cfg(feature = "phoenix-download")]
pub use phoenix::{download_and_extract_phoenix, download_and_install_phoenix};
pub use phoenix::{
    current_discord_arch, current_discord_platform, fetch_phoenix_manifest,
    fetch_phoenix_manifest_for_channel, validate_discord_channel, PhoenixManifest,
};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_CHANNEL: &str = env!("PHENCORD_BUILD_CHANNEL");
pub const BUILD_COMMIT: &str = env!("PHENCORD_BUILD_COMMIT");
pub const SUPPORTED_PHOENIX_VERSION: &str = env!("PHENCORD_PHOENIX_VERSION");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateKind {
    #[default]
    UpToDate,
    /// A newer Phencord GitHub release is available.
    NewRelease,
    /// Discord Phoenix updated and some hooks degraded; user should update Phencord.
    PhoenixUpdated,
}

/// Shared state rendered by both the in-Discord bottom-right toast and the web panel.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateBannerState {
    pub current_version: String,
    pub kind: UpdateKind,
    pub latest_version: Option<String>,
    pub title: Option<String>,
    pub message: Option<String>,
    pub release_url: Option<String>,
    pub asset_url: Option<String>,
    pub checksums_url: Option<String>,
    pub degraded_subsystems: Vec<String>,
    #[serde(default)]
    pub phoenix: PhoenixCompatInfo,
    pub dismissed: bool,
    pub last_checked_unix: Option<u64>,
    pub last_error: Option<String>,
}

static UPDATE_STATE: OnceLock<RwLock<UpdateBannerState>> = OnceLock::new();

fn state_lock() -> &'static RwLock<UpdateBannerState> {
    UPDATE_STATE.get_or_init(|| {
        RwLock::new(UpdateBannerState {
            current_version: CURRENT_VERSION.to_owned(),
            ..Default::default()
        })
    })
}

pub fn current_banner() -> UpdateBannerState {
    state_lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn set_banner(next: UpdateBannerState) {
    if let Ok(mut g) = state_lock().write() {
        *g = next;
    }
}

pub fn dismiss_banner() {
    if let Ok(mut g) = state_lock().write() {
        g.dismissed = true;
    }
}

pub fn dismiss_phoenix_notice() {
    if let Ok(mut g) = state_lock().write() {
        g.phoenix.dismissed = true;
    }
}

/// Evaluates whether the bottom-right Vencord-style update toast should be shown.
pub fn compute_banner(
    current_version: &str,
    release: Option<&ReleaseInfo>,
    degraded_subsystems: Vec<String>,
    dismissed_version: Option<&str>,
    last_error: Option<String>,
) -> UpdateBannerState {
    let channel = release.map(|r| r.channel).unwrap_or(UpdateChannel::Beta);
    compute_banner_for_channel(
        current_version,
        BUILD_COMMIT,
        BUILD_CHANNEL,
        channel,
        release,
        degraded_subsystems,
        dismissed_version,
        last_error,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_banner_for_channel(
    current_version: &str,
    current_commit: &str,
    current_build_channel: &str,
    channel: UpdateChannel,
    release: Option<&ReleaseInfo>,
    degraded_subsystems: Vec<String>,
    dismissed_version: Option<&str>,
    last_error: Option<String>,
) -> UpdateBannerState {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .ok();

    let mut state = UpdateBannerState {
        current_version: current_version.to_owned(),
        kind: UpdateKind::UpToDate,
        latest_version: release.map(|r| r.version.clone()),
        release_url: release.map(|r| r.html_url.clone()),
        asset_url: release.and_then(|r| r.platform_asset_url.clone()),
        checksums_url: release.and_then(|r| r.checksums_url.clone()),
        degraded_subsystems: degraded_subsystems.clone(),
        last_checked_unix: now,
        last_error,
        ..Default::default()
    };

    let newer_release = release.filter(|rel| {
        is_update_available(
            current_version,
            current_commit,
            current_build_channel,
            channel,
            rel,
        )
    });

    if !degraded_subsystems.is_empty() {
        let summary = format_degraded_summary(&degraded_subsystems);
        state.kind = UpdateKind::PhoenixUpdated;
        state.title = Some("Discord Phoenix Updated".to_owned());
        state.message = Some(if let Some(rel) = newer_release {
            let ver = if rel.channel == UpdateChannel::Nightly {
                rel.version.clone()
            } else {
                format!("v{}", rel.version)
            };
            format!("Some hooks did not apply ({summary}). Update to {ver} for compatibility.")
        } else {
            format!("Some hooks did not apply ({summary}). Waiting for a Phencord patch.")
        });
        return state;
    }

    if let Some(rel) = newer_release {
        state.kind = UpdateKind::NewRelease;
        let label = if rel.channel == UpdateChannel::Nightly {
            format!("Phencord {} Available", rel.version)
        } else {
            format!("Phencord v{} Available", rel.version)
        };
        state.title = Some(label);
        state.message = Some(format!(
            "Update to {} on the {} channel and restart Discord automatically.",
            if rel.channel == UpdateChannel::Nightly {
                rel.version.clone()
            } else {
                format!("v{}", rel.version)
            },
            channel.label()
        ));
        if dismissed_version == Some(rel.version.as_str()) {
            state.dismissed = true;
        }
    }

    state
}
