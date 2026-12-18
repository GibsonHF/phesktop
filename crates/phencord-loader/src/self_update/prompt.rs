//! Semantic popup draft construction and presentation for Phencord updates and Discord Phoenix
//! compatibility events.
#![forbid(unsafe_code)]

use std::sync::Arc;

use phencord_backdrop::toast::{
    show_update_prompt, update_prompt_status, PromptHeaderMeta, PromptProgress, PromptTone,
    UpdatePromptSpec,
};
use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_updater::{
    format_degraded_summary, set_banner, PhoenixCompatStatus, UpdateBannerState, UpdateChannel,
    UpdateKind, CURRENT_VERSION,
};

use super::check::{handle_prompt_dismiss, run_full_update_check, DismissTarget};
use super::{clear_update_status, format_version_pill, start_native_update};
use crate::native_input;

struct PromptDraft {
    tone: PromptTone,
    title: String,
    busy_title: Option<String>,
    complete_title: Option<String>,
    header_meta: PromptHeaderMeta,
    body: String,
    primary_label: String,
    busy_primary_label: Option<String>,
    secondary_label: Option<String>,
    primary_dismisses: bool,
    dismiss_target: DismissTarget,
    use_recheck: bool,
}

fn spawn_prompt_recheck(paths: PhencordPaths) {
    let _ = std::thread::Builder::new()
        .name("phencord-prompt-recheck".to_owned())
        .spawn(move || {
            let cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
            let channel = UpdateChannel::parse(&cfg.updates.channel);
            let banner = run_full_update_check(&paths, &cfg.updates);
            clear_update_status();
            let banner_clone = banner.clone();
            set_banner(banner);
            native_input::schedule_ui_refresh();

            let has_patch = banner_clone.phoenix.status.has_installable_patch()
                || banner_clone.kind == UpdateKind::NewRelease;
            if has_patch {
                present_banner_prompt(paths, &banner_clone, channel, true);
            } else if let Some(err) = banner_clone.last_error.as_deref() {
                update_prompt_status(
                    &format!("Check failed: {err}"),
                    PromptProgress::Hidden,
                    true,
                    false,
                );
            } else {
                let msg = match banner_clone.phoenix.status {
                    PhoenixCompatStatus::UpstreamWaitForPatch => {
                        let up = banner_clone
                            .phoenix
                            .latest_upstream_version
                            .as_deref()
                            .unwrap_or("the new build");
                        format!(
                            "Still waiting for a Phencord patch for Discord {up} (checked just now)."
                        )
                    }
                    PhoenixCompatStatus::DegradedWaitingForPatch => {
                        "Still waiting for a compatible Phencord patch (checked just now)."
                            .to_owned()
                    }
                    _ => banner_clone
                        .phoenix
                        .settings_summary(banner_clone.latest_version.as_deref()),
                };
                update_prompt_status(&msg, PromptProgress::Hidden, false, false);
            }
        });
}

fn short_rel_label(banner: &UpdateBannerState) -> String {
    banner
        .latest_version
        .as_deref()
        .map(|v| format!("v{}", v.trim_start_matches(['v', 'V'])))
        .unwrap_or_else(|| "the latest release".to_owned())
}

fn build_prompt_draft(banner: &UpdateBannerState, channel: UpdateChannel) -> Option<PromptDraft> {
    let phx = &banner.phoenix;
    let cur_ver = format!("v{CURRENT_VERSION}");
    let target_ver = banner
        .latest_version
        .as_deref()
        .map(|v| format_version_pill(v, channel))
        .unwrap_or_else(|| channel.label().to_owned());
    let phx_subject = phx
        .relevant_phoenix_version()
        .map(|v| format!("Phoenix {v}"))
        .unwrap_or_else(|| "Discord Phoenix".to_owned());

    let draft = match phx.status {
        PhoenixCompatStatus::DegradedPatchReady => {
            let ver = short_rel_label(banner);
            let body = if phx.patch_targets_build {
                let build = phx.installed_version.as_deref().unwrap_or("this Discord build");
                format!("Phencord {ver} adds support for Discord {build}. Update and restart?")
            } else {
                let summary = format_degraded_summary(&phx.degraded_subsystems);
                format!("Some hooks did not apply ({summary}). Update to {ver} and restart?")
            };
            PromptDraft {
                tone: PromptTone::Warning,
                title: "Discord Updated, Patch Ready".to_owned(),
                busy_title: Some("Updating Phencord".to_owned()),
                complete_title: Some("Update Ready".to_owned()),
                header_meta: PromptHeaderMeta::VersionTransition {
                    current: cur_ver,
                    target: target_ver,
                },
                body,
                primary_label: "Update & Restart".to_owned(),
                busy_primary_label: Some("Updating...".to_owned()),
                secondary_label: Some("Later".to_owned()),
                primary_dismisses: false,
                dismiss_target: banner
                    .latest_version
                    .clone()
                    .map(DismissTarget::PhencordVersion)
                    .unwrap_or(DismissTarget::None),
                use_recheck: false,
            }
        }
        PhoenixCompatStatus::UpstreamPatchReady => {
            let up = phx.latest_upstream_version.as_deref().unwrap_or("new build");
            let ver = short_rel_label(banner);
            PromptDraft {
                tone: PromptTone::Update,
                title: format!("Patch Ready for Discord {up}"),
                busy_title: Some("Updating Phencord".to_owned()),
                complete_title: Some("Update Ready".to_owned()),
                header_meta: PromptHeaderMeta::VersionTransition {
                    current: cur_ver,
                    target: target_ver,
                },
                body: format!(
                    "Discord {up} is out. Update Phencord to {ver} first so all hooks keep working."
                ),
                primary_label: "Update & Restart".to_owned(),
                busy_primary_label: Some("Updating...".to_owned()),
                secondary_label: Some("Later".to_owned()),
                primary_dismisses: false,
                dismiss_target: phx
                    .latest_upstream_version
                    .clone()
                    .map(DismissTarget::PhoenixUpstreamVersion)
                    .unwrap_or(DismissTarget::None),
                use_recheck: false,
            }
        }
        PhoenixCompatStatus::DegradedWaitingForPatch => PromptDraft {
            tone: PromptTone::Warning,
            title: "Discord Phoenix Updated".to_owned(),
            busy_title: Some("Checking for Patch".to_owned()),
            complete_title: None,
            header_meta: PromptHeaderMeta::StatusBadges {
                subject: phx_subject,
                status: "No patch yet".to_owned(),
            },
            body: format!(
                "Some hooks did not apply ({}). No Phencord patch is out yet.",
                format_degraded_summary(&phx.degraded_subsystems)
            ),
            primary_label: "Check Again".to_owned(),
            busy_primary_label: Some("Checking...".to_owned()),
            secondary_label: Some("Got it".to_owned()),
            primary_dismisses: false,
            dismiss_target: phx
                .installed_sha
                .clone()
                .map(DismissTarget::PhoenixSha)
                .unwrap_or(DismissTarget::None),
            use_recheck: true,
        },
        PhoenixCompatStatus::UpstreamWaitForPatch => {
            let up = phx.latest_upstream_version.as_deref().unwrap_or("new build");
            PromptDraft {
                tone: PromptTone::Warning,
                title: "New Discord Build Out".to_owned(),
                busy_title: Some("Checking for Patch".to_owned()),
                complete_title: None,
                header_meta: PromptHeaderMeta::StatusBadges {
                    subject: phx_subject,
                    status: "Wait for patch".to_owned(),
                },
                body: format!(
                    "Discord {up} is available, but no Phencord patch supports it yet. Hold off updating Discord."
                ),
                primary_label: "Check Again".to_owned(),
                busy_primary_label: Some("Checking...".to_owned()),
                secondary_label: Some("Got it".to_owned()),
                primary_dismisses: false,
                dismiss_target: phx
                    .latest_upstream_version
                    .clone()
                    .map(DismissTarget::PhoenixUpstreamVersion)
                    .unwrap_or(DismissTarget::None),
                use_recheck: true,
            }
        }
        PhoenixCompatStatus::UpstreamSupported => {
            let up = phx.latest_upstream_version.as_deref().unwrap_or("new build");
            PromptDraft {
                tone: PromptTone::Success,
                title: format!("Discord {up} Supported"),
                busy_title: None,
                complete_title: None,
                header_meta: PromptHeaderMeta::StatusBadges {
                    subject: phx_subject,
                    status: "Safe to update".to_owned(),
                },
                body: format!(
                    "Phencord v{CURRENT_VERSION} already supports Discord {up}. Safe to update Discord."
                ),
                primary_label: "Got it".to_owned(),
                busy_primary_label: None,
                secondary_label: None,
                primary_dismisses: true,
                dismiss_target: phx
                    .latest_upstream_version
                    .clone()
                    .map(DismissTarget::PhoenixUpstreamVersion)
                    .unwrap_or(DismissTarget::None),
                use_recheck: false,
            }
        }
        PhoenixCompatStatus::UpdatedAllGood => {
            let body = if phx.active_hooks > 0 {
                format!(
                    "All {} Phencord hooks loaded cleanly on this Discord build.",
                    phx.active_hooks
                )
            } else {
                "All Phencord hooks loaded cleanly on this Discord build.".to_owned()
            };
            PromptDraft {
                tone: PromptTone::Success,
                title: "Discord Updated, All Good".to_owned(),
                busy_title: None,
                complete_title: None,
                header_meta: PromptHeaderMeta::StatusBadges {
                    subject: phx_subject,
                    status: "All hooks active".to_owned(),
                },
                body,
                primary_label: "Got it".to_owned(),
                busy_primary_label: None,
                secondary_label: None,
                primary_dismisses: true,
                dismiss_target: phx
                    .installed_sha
                    .clone()
                    .map(DismissTarget::PhoenixSha)
                    .unwrap_or(DismissTarget::None),
                use_recheck: false,
            }
        }
        PhoenixCompatStatus::UpToDate if banner.kind == UpdateKind::NewRelease => PromptDraft {
            tone: PromptTone::Update,
            title: "Phencord Update Available".to_owned(),
            busy_title: Some("Updating Phencord".to_owned()),
            complete_title: Some("Update Ready".to_owned()),
            header_meta: PromptHeaderMeta::VersionTransition {
                current: cur_ver,
                target: target_ver,
            },
            body: "Download the verified update in place and restart Discord automatically."
                .to_owned(),
            primary_label: "Update & Restart".to_owned(),
            busy_primary_label: Some("Updating...".to_owned()),
            secondary_label: Some("Later".to_owned()),
            primary_dismisses: false,
            dismiss_target: banner
                .latest_version
                .clone()
                .map(DismissTarget::PhencordVersion)
                .unwrap_or(DismissTarget::None),
            use_recheck: false,
        },
        PhoenixCompatStatus::UpToDate => return None,
    };
    Some(draft)
}

/// Shows the appropriate Discord-styled popup for either a Phencord release or a Phoenix compatibility event.
pub(crate) fn present_banner_prompt(
    paths: PhencordPaths,
    banner: &UpdateBannerState,
    channel: UpdateChannel,
    _force_show: bool,
) {
    let Some(draft) = build_prompt_draft(banner, channel) else {
        return;
    };
    let p_update = paths.clone();
    let p_recheck = paths.clone();
    let p_dismiss = paths;
    let dismiss_target = draft.dismiss_target;
    let use_recheck = draft.use_recheck;

    show_update_prompt(UpdatePromptSpec {
        tone: draft.tone,
        title: draft.title,
        busy_title: draft.busy_title,
        complete_title: draft.complete_title,
        header_meta: draft.header_meta,
        body: draft.body,
        primary_label: draft.primary_label,
        busy_primary_label: draft.busy_primary_label,
        secondary_label: draft.secondary_label,
        primary_dismisses: draft.primary_dismisses,
        on_update: Arc::new(move || {
            if use_recheck {
                spawn_prompt_recheck(p_recheck.clone());
            } else {
                let _ = start_native_update(p_update.clone());
            }
        }),
        on_dismiss: Arc::new(move |kind| {
            handle_prompt_dismiss(&p_dismiss, &dismiss_target, kind);
        }),
    });
}
