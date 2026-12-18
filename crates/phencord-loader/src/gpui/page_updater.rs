//! Updater tab renderer: auto-update toggles, release channel selector, Discord Phoenix
//! compatibility status card, build info, and update actions.

use std::sync::PoisonError;

use phencord_common::health::{self, HookState};
use phencord_common::PhencordConfig;
use phencord_updater::{
    current_banner, format_degraded_summary, github_updates_enabled, PhoenixCompatStatus, UpdateBannerState, UpdateChannel,
    UpdateKind, BUILD_CHANNEL, BUILD_COMMIT, CURRENT_VERSION, LOCAL_BUILD_NOTICE,
    SUPPORTED_PHOENIX_VERSION,
};

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::state::{OpenSelect, OPEN_SELECT};
use super::style::{BtnSize, BtnVariant};

fn render_phoenix_compat_section(b: &Builder, banner: &UpdateBannerState) -> RawDiv {
    let phx = &banner.phoenix;
    let snap = health::snapshot();

    let (active_hooks, total_hooks, live_degraded) = if phx.total_hooks > 0 {
        (phx.active_hooks, phx.total_hooks, phx.degraded_subsystems.clone())
    } else {
        let mut active = 0usize;
        let mut total = 0usize;
        let mut deg = Vec::new();
        for (name, sub) in &snap.subsystems {
            match sub.state {
                HookState::Active => {
                    active += 1;
                    total += 1;
                }
                HookState::Failed => {
                    deg.push(name.clone());
                    total += 1;
                }
                HookState::Pending | HookState::Skipped => {}
            }
        }
        (active, total, deg)
    };

    let (installed_ver, installed_ch) = if phx.installed_version.is_some() || phx.installed_channel.is_some() {
        (phx.installed_version.clone(), phx.installed_channel.clone())
    } else {
        let info = crate::self_update::detect_installed_phoenix(
            std::env::current_exe().ok().as_deref(),
            snap.binary_sha256.clone(),
        );
        (info.version, Some(info.channel))
    };

    let is_warn = matches!(
        phx.status,
        PhoenixCompatStatus::UpstreamWaitForPatch
            | PhoenixCompatStatus::DegradedWaitingForPatch
            | PhoenixCompatStatus::DegradedPatchReady
    ) || !live_degraded.is_empty();

    let status_heading = match phx.status {
        PhoenixCompatStatus::UpToDate if !live_degraded.is_empty() => {
            "Compatibility check pending"
        }
        PhoenixCompatStatus::UpToDate => "Compatible",
        PhoenixCompatStatus::UpdatedAllGood => "Discord updated, all hooks active",
        PhoenixCompatStatus::UpstreamSupported => "New Discord build already supported",
        PhoenixCompatStatus::UpstreamPatchReady => "Update Phencord before updating Discord",
        PhoenixCompatStatus::UpstreamWaitForPatch => "New Discord build out, patch pending",
        PhoenixCompatStatus::DegradedPatchReady => "Patch available for this Discord build",
        PhoenixCompatStatus::DegradedWaitingForPatch => "Waiting for Phencord patch",
    };

    let summary_text = if banner.last_checked_unix.is_some() {
        phx.settings_summary(banner.latest_version.as_deref())
    } else if !live_degraded.is_empty() {
        let s = format_degraded_summary(&live_degraded);
        format!("Some hooks did not apply ({s}). Click Check for Updates to check patch availability.")
    } else {
        "Click Check for Updates to verify the latest Discord Phoenix build and patch availability."
            .to_owned()
    };

    let installed_line = match (installed_ver.as_deref(), installed_ch.as_deref()) {
        (Some(v), Some(ch)) => format!("Installed Discord: Phoenix {v} ({ch})"),
        (Some(v), None) => format!("Installed Discord: Phoenix {v}"),
        (None, Some(ch)) => format!("Installed Discord: Phoenix ({ch})"),
        (None, None) => "Installed Discord: Phoenix".to_owned(),
    };
    let discord_line = match phx.latest_upstream_version.as_deref() {
        Some(up) => format!("{installed_line}  ·  Latest on Discord: {up}"),
        None => installed_line,
    };

    let tested_base = if SUPPORTED_PHOENIX_VERSION.is_empty() {
        "Tested Discord build: unknown".to_owned()
    } else {
        format!("Tested Discord build: {SUPPORTED_PHOENIX_VERSION}")
    };
    let tested_line = match phx.release_supported_version.as_deref() {
        Some(rv) => format!("{tested_base}  ·  Latest release supports: {rv}"),
        None => tested_base,
    };

    let hooks_line = if live_degraded.is_empty() {
        if total_hooks > 0 {
            format!("Runtime hooks: all {active_hooks}/{total_hooks} active")
        } else {
            "Runtime hooks: initializing".to_owned()
        }
    } else {
        let deg_summary = format_degraded_summary(&live_degraded);
        format!("Runtime hooks: {active_hooks}/{total_hooks} active  ·  Degraded: {deg_summary}")
    };

    let (card_bg, card_border) = if is_warn {
        (b.pal.warn_bg, b.pal.warn_border)
    } else {
        (b.pal.card_bg, b.pal.card_border)
    };

    let mut sec = b.v_stack(8.0);
    sec = b.push_div(sec, b.section_heading("Discord Phoenix Compatibility"));
    let mut card = b.card(12.0, 14.0, 6.0, card_bg, card_border);
    card = b.push_div(
        card,
        b.text_line(status_heading, 14.0, Some(600.0), b.pal.text_strong),
    );
    card = b.push_div(card, b.body_text(&summary_text));
    card = b.push_div(card, b.muted_text(&discord_line));
    card = b.push_div(card, b.muted_text(&tested_line));
    card = b.push_div(card, b.muted_text(&hooks_line));
    sec = b.push_div(sec, card);
    sec
}

pub(super) fn render_updater_page(b: &Builder, mut root: RawDiv, cfg: &PhencordConfig) -> RawDiv {
    root = b.push_div(
        root,
        b.switch_row(
            "pc-upd-auto",
            "Automatically update",
            "Automatically check for Phencord updates and Discord compatibility on startup",
            cfg.updates.auto_check,
            Action::ToggleAutoUpdate,
        ),
    );
    root = b.push_div(
        root,
        b.switch_row(
            "pc-upd-notify",
            "Get notified when an update is available",
            "Show a notification when a Phencord update or new Discord build status is detected",
            cfg.updates.notify_on_update,
            Action::ToggleNotifyOnUpdate,
        ),
    );

    let channel = UpdateChannel::parse(&cfg.updates.channel);
    let open_sel = *OPEN_SELECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut ch_sec = b.v_stack(6.0);
    ch_sec = b.push_div(ch_sec, b.section_heading("Release Channel"));
    ch_sec = b.push_div(
        ch_sec,
        b.body_text("Choose Beta for versioned releases (v0.x.y) or Nightly for rolling builds from main."),
    );
    let ch_opts = vec![
        ("beta".to_owned(), "Beta".to_owned()),
        ("nightly".to_owned(), "Nightly".to_owned()),
    ];
    let ch_sel = b
        .native_select(
            "pc-upd-channel",
            "Release Channel",
            channel.as_str(),
            &ch_opts,
            Action::SelectUpdateChannel,
        )
        .unwrap_or_else(|| {
            b.select_dropdown(
                "pc-upd-channel",
                7,
                open_sel == OpenSelect::UpdateChannel,
                channel.label(),
                vec![
                    (
                        "Beta".to_owned(),
                        channel == UpdateChannel::Beta,
                        Action::SetUpdateChannel(0),
                    ),
                    (
                        "Nightly".to_owned(),
                        channel == UpdateChannel::Nightly,
                        Action::SetUpdateChannel(1),
                    ),
                ],
            )
        });
    ch_sec = b.push_div(ch_sec, ch_sel);
    root = b.push_div(root, ch_sec);

    let banner = current_banner();
    root = b.push_div(root, b.divider());
    root = b.push_div(root, render_phoenix_compat_section(b, &banner));

    let build_tag = if BUILD_COMMIT.is_empty() {
        format!("v{CURRENT_VERSION} · {BUILD_CHANNEL}")
    } else {
        format!("v{CURRENT_VERSION} · {BUILD_CHANNEL} · {BUILD_COMMIT}")
    };
    let updates_enabled = github_updates_enabled(&cfg.updates.github_repo);
    let mut repo_sec = b.v_stack(6.0);
    repo_sec = b.push_div(repo_sec, b.section_heading("Repo"));
    let mut repo_line = b.h_row_auto(0.0, false);
    let repo_label = if updates_enabled {
        cfg.updates.github_repo.as_str()
    } else {
        "Local build"
    };
    repo_line = b.push_div(repo_line, b.link_text(repo_label));
    repo_line = b.push_div(repo_line, b.body_text(" ("));
    repo_line = b.push_div(repo_line, b.link_text(&build_tag));
    repo_line = b.push_div(repo_line, b.body_text(")"));
    repo_sec = b.push_div(repo_sec, repo_line);
    root = b.push_div(root, repo_sec);

    root = b.push_div(root, b.divider());

    let in_flight = crate::self_update::is_update_in_flight();
    let live_status = crate::self_update::current_update_status();
    let channel_mismatch = !BUILD_CHANNEL.eq_ignore_ascii_case("local")
        && !BUILD_CHANNEL.eq_ignore_ascii_case(channel.as_str());
    let has_installable =
        banner.kind == UpdateKind::NewRelease || banner.phoenix.status.has_installable_patch();
    let can_install_update =
        updates_enabled && (in_flight || has_installable || channel_mismatch);
    let status_line = if !updates_enabled {
        format!("Local build ({build_tag}). {LOCAL_BUILD_NOTICE}")
    } else if let Some(progress_msg) = live_status {
        progress_msg
    } else if banner.phoenix.status.should_notify() {
        banner
            .phoenix
            .settings_summary(banner.latest_version.as_deref())
    } else {
        match banner.kind {
            UpdateKind::UpToDate if channel_mismatch => format!(
                "Running {BUILD_CHANNEL} build; click Switch & Restart ({}) to install the latest {} release.",
                channel.label(),
                channel.label()
            ),
            UpdateKind::UpToDate => "Up to Date!".to_owned(),
            UpdateKind::NewRelease => banner
                .message
                .unwrap_or_else(|| "A newer Phencord release is available.".to_owned()),
            UpdateKind::PhoenixUpdated => banner.message.unwrap_or_else(|| {
                "Some hooks did not apply on this Discord build. Waiting for a Phencord patch."
                    .to_owned()
            }),
        }
    };

    let mut upd_sec = b.v_stack(10.0);
    upd_sec = b.push_div(upd_sec, b.section_heading("Updates"));
    upd_sec = b.push_div(upd_sec, b.body_text(&status_line));
    let mut btn_row = b.h_row(10.0, false, true);
    if can_install_update {
        let install_label = if in_flight {
            "Updating...".to_owned()
        } else if channel_mismatch && !has_installable {
            format!("Switch & Restart ({})", channel.label())
        } else {
            "Update & Restart".to_owned()
        };
        let install_variant = if in_flight {
            BtnVariant::Secondary
        } else {
            BtnVariant::Primary
        };
        btn_row = b.push_button(
            btn_row,
            b.button(
                "pc-upd-install",
                &install_label,
                install_variant,
                BtnSize::Md,
                Action::InstallUpdate,
            ),
        );
    }
    btn_row = b.push_button(
        btn_row,
        b.button(
            "pc-upd-check",
            "Check for Updates",
            if can_install_update {
                BtnVariant::Secondary
            } else {
                BtnVariant::Primary
            },
            BtnSize::Md,
            Action::CheckUpdates,
        ),
    );
    upd_sec = b.push_div(upd_sec, btn_row);
    root = b.push_div(root, upd_sec);

    root
}
