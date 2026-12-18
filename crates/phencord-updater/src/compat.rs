//! Discord Phoenix pre-update and post-update compatibility engine.
//!
//! Combines the running Discord Phoenix version/hash, live hook health, Discord's upstream
//! Phoenix manifest, and GitHub Releases metadata (`Discord Phoenix: <ver>`) so Phencord can
//! tell the user before Discord updates whether a patch is ready, and after an update whether
//! everything works cleanly or still awaits a patch.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::github::{compare_phoenix_versions, is_update_available, ReleaseInfo, UpdateChannel};

/// Compatibility status between the user's Discord Phoenix build, upstream Discord CDN, and Phencord.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhoenixCompatStatus {
    /// Hooks are healthy and no newer Discord Phoenix build is ahead of installed.
    #[default]
    UpToDate,
    /// Installed Discord binary changed since last run and all hooks loaded cleanly.
    UpdatedAllGood,
    /// Upstream Discord CDN has a newer build, and this Phencord build already supports it.
    UpstreamSupported,
    /// Upstream Discord CDN has a newer build, and a newer Phencord release is available for it.
    UpstreamPatchReady,
    /// Upstream Discord CDN has a newer build, and no Phencord patch supports it yet.
    UpstreamWaitForPatch,
    /// Installed Discord has degraded hooks, and a newer Phencord release is available.
    DegradedPatchReady,
    /// Installed Discord has degraded hooks, and no newer Phencord release is available yet.
    DegradedWaitingForPatch,
}

impl PhoenixCompatStatus {
    /// Returns `true` when this compatibility state should surface a popup (unless dismissed).
    pub const fn should_notify(self) -> bool {
        !matches!(self, Self::UpToDate)
    }

    /// Returns `true` when clicking the primary action can immediately install a Phencord update.
    pub const fn has_installable_patch(self) -> bool {
        matches!(self, Self::UpstreamPatchReady | Self::DegradedPatchReady)
    }
}

/// Snapshot of Discord Phoenix compatibility rendered in both the popup and Settings > Updater.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhoenixCompatInfo {
    pub installed_version: Option<String>,
    pub installed_channel: Option<String>,
    pub installed_sha: Option<String>,
    pub latest_upstream_version: Option<String>,
    pub built_for_version: String,
    pub release_supported_version: Option<String>,
    pub status: PhoenixCompatStatus,
    pub active_hooks: usize,
    pub total_hooks: usize,
    pub degraded_subsystems: Vec<String>,
    pub phoenix_just_updated: bool,
    pub patch_targets_build: bool,
    pub dismissed: bool,
}

impl PhoenixCompatInfo {
    /// Short label for the Discord build involved in this status (upstream if ahead, else installed).
    pub fn relevant_phoenix_version(&self) -> Option<&str> {
        match self.status {
            PhoenixCompatStatus::UpstreamSupported
            | PhoenixCompatStatus::UpstreamPatchReady
            | PhoenixCompatStatus::UpstreamWaitForPatch => self
                .latest_upstream_version
                .as_deref()
                .or(self.installed_version.as_deref()),
            _ => self
                .installed_version
                .as_deref()
                .or(self.latest_upstream_version.as_deref()),
        }
    }

    /// Human-readable one-line summary for the Settings > Updater compatibility card.
    pub fn settings_summary(&self, latest_phencord: Option<&str>) -> String {
        let up = self.latest_upstream_version.as_deref().unwrap_or("new build");
        let inst = self.installed_version.as_deref().unwrap_or("current build");
        let rel = latest_phencord
            .map(|v| format!("v{}", v.trim_start_matches(['v', 'V'])))
            .unwrap_or_else(|| "a newer release".to_owned());

        match self.status {
            PhoenixCompatStatus::UpToDate => {
                if let Some(v) = self.installed_version.as_deref() {
                    format!("All hooks healthy on Discord {v}.")
                } else {
                    "All hooks healthy on this Discord build.".to_owned()
                }
            }
            PhoenixCompatStatus::UpdatedAllGood => {
                format!("Discord updated to {inst} and all hooks loaded cleanly.")
            }
            PhoenixCompatStatus::UpstreamSupported => {
                format!("Discord {up} is out and already supported by this Phencord build. Safe to update.")
            }
            PhoenixCompatStatus::UpstreamPatchReady => {
                format!("Discord {up} is out. Update Phencord to {rel} first before updating Discord.")
            }
            PhoenixCompatStatus::UpstreamWaitForPatch => {
                format!("Discord {up} is out, but no Phencord patch supports it yet. Hold off updating Discord.")
            }
            PhoenixCompatStatus::DegradedPatchReady => {
                if self.patch_targets_build {
                    format!(
                        "Hooks degraded on Discord {inst}. Phencord {rel} adds support for this build."
                    )
                } else {
                    format!(
                        "Hooks degraded on Discord {inst}. Phencord {rel} is available to update."
                    )
                }
            }
            PhoenixCompatStatus::DegradedWaitingForPatch => {
                let summary = format_degraded_summary(&self.degraded_subsystems);
                format!(
                    "Hooks degraded on Discord {inst} ({summary}). No Phencord patch is released yet."
                )
            }
        }
    }
}

/// Inputs to [`evaluate_phoenix_compat`].
#[derive(Clone, Debug)]
pub struct PhoenixCompatInput<'a> {
    pub current_phencord_version: &'a str,
    pub current_commit: &'a str,
    pub current_build_channel: &'a str,
    pub built_for_phoenix_version: &'a str,
    pub channel: UpdateChannel,
    pub release: Option<&'a ReleaseInfo>,
    pub installed_phoenix_version: Option<&'a str>,
    pub installed_phoenix_channel: Option<&'a str>,
    pub installed_phoenix_sha: Option<&'a str>,
    pub last_phoenix_sha: Option<&'a str>,
    pub upstream_phoenix_version: Option<&'a str>,
    pub degraded_subsystems: &'a [String],
    pub active_hooks: usize,
    pub total_hooks: usize,
    pub dismissed_phoenix_sha: Option<&'a str>,
    pub dismissed_phoenix_version: Option<&'a str>,
}

/// Maps internal subsystem identifiers to clean English labels for UI cards and popups.
pub fn friendly_subsystem_name(raw: &str) -> &str {
    match raw {
        "access_gate" => "Access Gate",
        "settings" => "Settings UI",
        "mana_theme" => "Themes",
        "fakenitro" => "Nitro",
        "plugin_bus" => "Plugins",
        "gateway" => "Gateway",
        "no_track" => "Telemetry Block",
        "backdrop" => "Wallpaper",
        "runtime" => "JS Plugins",
        "system_badge" => "App Badge",
        "mac_notifications" => "Notifications",
        "open_in_app" => "Deep Links",
        "sigscan" => "Signature Scan",
        other => other,
    }
}

/// Formats degraded subsystem names compactly (max 2 named + `"+N more"`) so card body text never clips.
pub fn format_degraded_summary(subsystems: &[String]) -> String {
    if subsystems.is_empty() {
        return "none".to_owned();
    }
    let mut labels: Vec<&str> = Vec::with_capacity(subsystems.len());
    for s in subsystems {
        let lbl = friendly_subsystem_name(s);
        if !labels.contains(&lbl) {
            labels.push(lbl);
        }
    }
    if labels.len() <= 2 {
        labels.join(", ")
    } else {
        format!("{}, {} (+{} more)", labels[0], labels[1], labels.len() - 2)
    }
}

fn sha_matches(a: Option<&str>, b: Option<&str>) -> bool {
    match (a.map(str::trim), b.map(str::trim)) {
        (Some(x), Some(y)) if !x.is_empty() && !y.is_empty() => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

fn version_at_least(candidate: &str, target: &str) -> bool {
    compare_phoenix_versions(candidate, target).is_some_and(|ord| ord != Ordering::Less)
}

/// Evaluates Discord Phoenix compatibility both proactively (upstream CDN build ahead of installed)
/// and reactively (installed build changed or runtime hooks degraded).
pub fn evaluate_phoenix_compat(input: &PhoenixCompatInput<'_>) -> PhoenixCompatInfo {
    let has_newer_release = input.release.is_some_and(|rel| {
        is_update_available(
            input.current_phencord_version,
            input.current_commit,
            input.current_build_channel,
            input.channel,
            rel,
        )
    });
    let rel_phoenix = input
        .release
        .and_then(|r| r.supported_phoenix_version.as_deref());

    let phoenix_just_updated = match (
        input.last_phoenix_sha.map(str::trim),
        input.installed_phoenix_sha.map(str::trim),
    ) {
        (Some(prev), Some(cur)) if !prev.is_empty() && !cur.is_empty() => {
            !prev.eq_ignore_ascii_case(cur)
        }
        _ => false,
    };

    let upstream_is_newer = match (input.installed_phoenix_version, input.upstream_phoenix_version)
    {
        (Some(inst), Some(up)) => compare_phoenix_versions(up, inst) == Some(Ordering::Greater),
        _ => false,
    };

    let mut patch_targets_build = false;
    let (status, dismissed) = if !input.degraded_subsystems.is_empty() {
        if has_newer_release {
            patch_targets_build = match (rel_phoenix, input.installed_phoenix_version) {
                (Some(rp), Some(inst)) => version_at_least(rp, inst),
                _ => false,
            };
            (PhoenixCompatStatus::DegradedPatchReady, false)
        } else {
            let dis = sha_matches(input.dismissed_phoenix_sha, input.installed_phoenix_sha);
            (PhoenixCompatStatus::DegradedWaitingForPatch, dis)
        }
    } else if upstream_is_newer {
        let up = input.upstream_phoenix_version.unwrap_or_default();
        let local_supports_up = !input.built_for_phoenix_version.is_empty()
            && version_at_least(input.built_for_phoenix_version, up);
        let rel_supports_up = rel_phoenix.is_some_and(|rp| version_at_least(rp, up));
        let rel_explicitly_older = rel_phoenix
            .is_some_and(|rp| compare_phoenix_versions(rp, up) == Some(Ordering::Less));

        let st = if local_supports_up {
            PhoenixCompatStatus::UpstreamSupported
        } else if has_newer_release && (rel_supports_up || !rel_explicitly_older) {
            patch_targets_build = rel_supports_up;
            PhoenixCompatStatus::UpstreamPatchReady
        } else {
            PhoenixCompatStatus::UpstreamWaitForPatch
        };
        let dis = input
            .dismissed_phoenix_version
            .is_some_and(|d| d.trim().eq_ignore_ascii_case(up.trim()));
        (st, dis)
    } else if phoenix_just_updated {
        let dis = sha_matches(input.dismissed_phoenix_sha, input.installed_phoenix_sha);
        (PhoenixCompatStatus::UpdatedAllGood, dis)
    } else {
        (PhoenixCompatStatus::UpToDate, false)
    };

    PhoenixCompatInfo {
        installed_version: input.installed_phoenix_version.map(str::to_owned),
        installed_channel: input.installed_phoenix_channel.map(str::to_owned),
        installed_sha: input.installed_phoenix_sha.map(str::to_owned),
        latest_upstream_version: input.upstream_phoenix_version.map(str::to_owned),
        built_for_version: input.built_for_phoenix_version.to_owned(),
        release_supported_version: rel_phoenix.map(str::to_owned),
        status,
        active_hooks: input.active_hooks,
        total_hooks: input.total_hooks,
        degraded_subsystems: input.degraded_subsystems.to_vec(),
        phoenix_just_updated,
        patch_targets_build,
        dismissed,
    }
}

#[cfg(test)]
#[path = "compat_tests.rs"]
mod tests;
