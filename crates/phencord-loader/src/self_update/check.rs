//! Full update & Discord Phoenix compatibility check orchestration and dismissal persistence.
#![forbid(unsafe_code)]

use std::env;

use phencord_backdrop::toast::DismissKind;
use phencord_common::config::UpdateConfig;
use phencord_common::health::{self, HookState};
use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_updater::{
    check_release, compute_banner_for_channel, current_discord_arch, current_discord_platform,
    dismiss_banner, dismiss_phoenix_notice, evaluate_phoenix_compat,
    fetch_phoenix_manifest_for_channel, github_updates_enabled, PhoenixCompatInput, UpdateBannerState, UpdateChannel,
    UpdateKind, BUILD_CHANNEL, BUILD_COMMIT, CURRENT_VERSION, LOCAL_BUILD_NOTICE,
    SUPPORTED_PHOENIX_VERSION,
};

use super::phoenix_info::detect_installed_phoenix;
use crate::gpui;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DismissTarget {
    PhencordVersion(String),
    PhoenixSha(String),
    PhoenixUpstreamVersion(String),
    None,
}

fn save_update_cfg_mutation<F>(paths: &PhencordPaths, mutate: F)
where
    F: FnOnce(&mut UpdateConfig) -> bool,
{
    let mut cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
    if !mutate(&mut cfg.updates) {
        return;
    }
    let prev_write = crate::mark_self_config_write(&cfg);
    if let Err(err) = cfg.save(&paths.config_file) {
        crate::restore_self_config_write(prev_write);
        log::warn!("self_update: failed to persist update state: {err}");
    } else {
        gpui::invalidate_ui_caches();
    }
}

pub(super) fn handle_prompt_dismiss(
    paths: &PhencordPaths,
    target: &DismissTarget,
    kind: DismissKind,
) {
    match target {
        DismissTarget::PhoenixSha(_) | DismissTarget::PhoenixUpstreamVersion(_) => {
            dismiss_phoenix_notice();
            dismiss_banner();
        }
        DismissTarget::PhencordVersion(_) | DismissTarget::None => dismiss_banner(),
    }
    if kind != DismissKind::Later {
        return;
    }
    match target {
        DismissTarget::PhencordVersion(ver) if !ver.trim().is_empty() => {
            let v = ver.trim().to_owned();
            save_update_cfg_mutation(paths, |u| {
                if u.dismissed_version.as_deref() == Some(v.as_str()) {
                    return false;
                }
                u.dismissed_version = Some(v);
                true
            });
        }
        DismissTarget::PhoenixSha(sha) if !sha.trim().is_empty() => {
            let s = sha.trim().to_owned();
            save_update_cfg_mutation(paths, |u| {
                if u.dismissed_phoenix_sha.as_deref() == Some(s.as_str()) {
                    return false;
                }
                u.dismissed_phoenix_sha = Some(s);
                true
            });
        }
        DismissTarget::PhoenixUpstreamVersion(ver) if !ver.trim().is_empty() => {
            let v = ver.trim().to_owned();
            save_update_cfg_mutation(paths, |u| {
                if u.dismissed_phoenix_version.as_deref() == Some(v.as_str()) {
                    return false;
                }
                u.dismissed_phoenix_version = Some(v);
                true
            });
        }
        _ => {}
    }
}

/// Runs a complete update + Discord Phoenix compatibility check (GitHub Releases + Discord manifest).
pub(crate) fn run_full_update_check(
    paths: &PhencordPaths,
    upd_cfg: &UpdateConfig,
) -> UpdateBannerState {
    let snap = health::snapshot();
    let mut degraded = Vec::new();
    let mut active_hooks = 0usize;
    let mut total_hooks = 0usize;
    for (name, sub) in &snap.subsystems {
        match sub.state {
            HookState::Active => {
                active_hooks += 1;
                total_hooks += 1;
            }
            HookState::Failed => {
                degraded.push(name.clone());
                total_hooks += 1;
            }
            HookState::Pending | HookState::Skipped => {}
        }
    }

    let installed = detect_installed_phoenix(
        env::current_exe().ok().as_deref(),
        snap.binary_sha256.clone(),
    );
    let channel = UpdateChannel::parse(&upd_cfg.channel);
    let rel_res = if github_updates_enabled(&upd_cfg.github_repo) {
        check_release(&upd_cfg.github_repo, channel)
    } else {
        Err(anyhow::anyhow!(LOCAL_BUILD_NOTICE))
    };
    let upstream_ver = fetch_phoenix_manifest_for_channel(
        current_discord_platform(),
        current_discord_arch(),
        &installed.channel,
    )
    .map(|m| m.version)
    .map_err(|e| {
        log::debug!("self_update: upstream Phoenix manifest check skipped: {e:#}");
        e
    })
    .ok();

    let (release_ref, err_str) = match &rel_res {
        Ok(rel) => (Some(rel), None),
        Err(e) => {
            let msg = format!("{e:#}");
            if github_updates_enabled(&upd_cfg.github_repo) {
                log::warn!(
                    "updater: check_release({}, {}) failed: {msg}",
                    upd_cfg.github_repo,
                    channel.as_str()
                );
                (None, Some(msg))
            } else {
                (None, None)
            }
        }
    };

    let mut banner = compute_banner_for_channel(
        CURRENT_VERSION,
        BUILD_COMMIT,
        BUILD_CHANNEL,
        channel,
        release_ref,
        degraded.clone(),
        upd_cfg.dismissed_version.as_deref(),
        err_str,
    );

    banner.phoenix = evaluate_phoenix_compat(&PhoenixCompatInput {
        current_phencord_version: CURRENT_VERSION,
        current_commit: BUILD_COMMIT,
        current_build_channel: BUILD_CHANNEL,
        built_for_phoenix_version: SUPPORTED_PHOENIX_VERSION,
        channel,
        release: release_ref,
        installed_phoenix_version: installed.version.as_deref(),
        installed_phoenix_channel: Some(&installed.channel),
        installed_phoenix_sha: installed.sha.as_deref(),
        last_phoenix_sha: upd_cfg.last_phoenix_sha.as_deref(),
        upstream_phoenix_version: upstream_ver.as_deref(),
        degraded_subsystems: &degraded,
        active_hooks,
        total_hooks,
        dismissed_phoenix_sha: upd_cfg.dismissed_phoenix_sha.as_deref(),
        dismissed_phoenix_version: upd_cfg.dismissed_phoenix_version.as_deref(),
    });

    // Persist the current Discord binary SHA so `UpdatedAllGood` triggers only once per Discord update.
    if let Some(cur_sha) = installed.sha.as_deref().filter(|s| !s.is_empty()) {
        let cur_owned = cur_sha.to_owned();
        save_update_cfg_mutation(paths, |u| {
            if u.last_phoenix_sha.as_deref() == Some(cur_owned.as_str()) {
                return false;
            }
            u.last_phoenix_sha = Some(cur_owned);
            true
        });
    }

    banner
}

/// Returns `true` when `banner` should surface an automatic popup at startup.
pub(crate) fn should_prompt_at_startup(banner: &UpdateBannerState, notify_enabled: bool) -> bool {
    if !notify_enabled {
        return false;
    }
    if banner.phoenix.status.should_notify() && !banner.phoenix.dismissed {
        return true;
    }
    banner.kind == UpdateKind::NewRelease && !banner.dismissed
}
