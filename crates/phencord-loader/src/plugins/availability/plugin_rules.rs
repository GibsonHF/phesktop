//! Per-plugin availability rules and Discord actions platform gating helpers.

#![forbid(unsafe_code)]

use super::rules::push_unique;
use super::{ScanAvailability, TargetOs, TargetPlatform};

pub(super) fn uses_discord_actions(id: &str) -> bool {
    matches!(
        id,
        "viewRaw"
            | "keepCurrentChannel"
            | "newGuildSettings"
            | "betterSessions"
            | "autoDndWhilePlaying.discordDesktop"
            | "characterCounter"
            | "gifPaste"
            | "stickerPaste"
            | "quickMention"
            | "unsuppressEmbeds"
            | "whoReacted"
            | "validReply"
            | "copyFileContents"
            | "claudeSearch"
            | "showHiddenChannels"
    )
}

pub(super) fn actions_platform_supported(platform: TargetPlatform) -> bool {
    platform.has_ui_thread_bridge()
        && platform.has_actions_layout()
        && (platform.os != TargetOs::MacOs || crate::actions::ACTIONS_ENABLED_ON_MACOS)
}

pub(super) fn actions_platform_unavailable_label(platform: TargetPlatform) -> &'static str {
    if !platform.has_ui_thread_bridge()
        || (platform.os == TargetOs::MacOs && !crate::actions::ACTIONS_ENABLED_ON_MACOS)
    {
        platform.os.label()
    } else {
        platform.arch_label()
    }
}

/// Evaluates dedicated per-plugin scan availability rules and partial-availability notes.
pub(super) fn apply_plugin_scan_rules(
    id: &str,
    platform: TargetPlatform,
    s: &ScanAvailability,
    scan_missing: &mut Vec<&'static str>,
    partial_notes: &mut Vec<String>,
) {
    match id {
        "clientTheme" if !s.mana_theme => push_unique(scan_missing, "the ManaTheme hook"),
        "fakeProfileThemes" if !s.profile_body => {
            push_unique(scan_missing, "the profile body hook");
        }
        "customIdle" if !s.idle_task_poll => push_unique(scan_missing, "the idle task poll hook"),
        "unlockedAvatarZoom" if !s.avatar_zoom => {
            push_unique(scan_missing, "the avatar crop zoom sites");
        }
        "messageLogger" | "messageLatency" if !s.gateway_dispatch => {
            push_unique(scan_missing, "the Gateway dispatch hook");
        }
        "_core/accessGate" if !s.access_gate => {
            push_unique(scan_missing, "the access gate evaluators");
        }
        "_core/settings" if !s.settings => {
            push_unique(scan_missing, "the Settings UI hooks");
        }
        "noUnblockToJump" if !s.jump_gate => {
            push_unique(scan_missing, "the blocked-message jump gate hook");
        }
        "viewRaw" if !s.actions_view_raw => {
            push_unique(scan_missing, "the Discord clipboard and toast action hooks");
        }
        "keepCurrentChannel" if !s.actions_keep_current_channel => {
            push_unique(
                scan_missing,
                "the Discord navigation and visible-channel action hooks",
            );
        }
        "newGuildSettings" if !s.actions_rest => {
            push_unique(scan_missing, "the Discord REST action hooks");
        }
        "betterSessions" => {
            if !s.actions_rest {
                push_unique(scan_missing, "the Discord REST action hooks");
            }
            if !s.actions_toast {
                push_unique(scan_missing, "the Discord toast action hooks");
            }
        }
        "unsuppressEmbeds" => {
            if !s.actions_rest {
                push_unique(scan_missing, "the Discord REST action hooks");
            }
            if !s.actions_toast {
                push_unique(scan_missing, "the Discord toast action hooks");
            }
            if !s.gateway_dispatch {
                partial_notes.push(
                    "The Gateway dispatch hook was not found, so live embed flag updates from other devices require a refresh."
                        .to_owned(),
                );
            }
        }
        "whoReacted" => {
            if !s.actions_rest {
                push_unique(scan_missing, "the Discord REST action hooks");
            }
            if !s.gateway_dispatch {
                partial_notes.push(
                    "The Gateway dispatch hook was not found, so live reaction updates may wait until cache expiry."
                        .to_owned(),
                );
            }
        }
        "claudeSearch" => {
            if !s.actions_rest {
                push_unique(scan_missing, "the Discord REST action hooks");
            }
            if !s.actions_store {
                push_unique(scan_missing, "the Discord store action hooks");
            }
            if !s.actions_toast {
                push_unique(scan_missing, "the Discord toast action hooks");
            }
            if !s.gateway_dispatch {
                partial_notes.push(
                    "The Gateway dispatch hook was not found, so relays cannot receive new messages."
                        .to_owned(),
                );
            }
        }
        "copyFileContents" => {
            if !s.actions_fetch_attachment {
                push_unique(scan_missing, "the Discord attachment fetch action hooks");
            }
            if !s.actions_view_raw {
                push_unique(scan_missing, "the Discord clipboard and toast action hooks");
            }
        }
        "anonymiseFileNames" => {
            if !s.upload_toggle {
                partial_notes.push(
                    "The attachment tray toggle was not found, so every upload follows Anonymise By Default."
                        .to_owned(),
                );
            }
            match (s.outgoing_message, s.upload_slot_rename) {
                (false, false) => {
                    push_unique(scan_missing, "the outgoing message and upload-slot hooks");
                }
                (true, false) => {
                    partial_notes.push(
                        "The upload-slot rename hook was not found, so filenames are anonymized only on message send."
                            .to_owned(),
                    );
                    if !s.forum_post_to_value {
                        partial_notes.push(
                            "The forum post serializer hook was not found, so new forum post attachments are not anonymized on send."
                                .to_owned(),
                        );
                    }
                }
                (false, true) => {
                    partial_notes.push(
                        "The outgoing message hook was not found, so filenames are anonymized only at upload-slot creation."
                            .to_owned(),
                    );
                }
                (true, true) => {
                    if !s.forum_post_to_value {
                        partial_notes.push(
                            "The forum post serializer hook was not found, so new forum post attachments are not anonymized on send."
                                .to_owned(),
                        );
                    }
                }
            }
        }
        "autoDndWhilePlaying.discordDesktop" if !s.actions_set_status => {
            push_unique(scan_missing, "the Discord status action hooks");
        }
        "serverInfo" => {
            let store_plat_ok = actions_platform_supported(platform);
            let store_ready = store_plat_ok && s.actions_store;
            match (store_ready, s.gateway_dispatch) {
                (false, false) => {
                    push_unique(scan_missing, "the Gateway dispatch hook");
                    if store_plat_ok {
                        push_unique(scan_missing, "the Discord store action hooks");
                    }
                }
                (false, true) if store_plat_ok => {
                    partial_notes.push(
                        "The Discord store action hooks were not found on this Discord build, so ServerInfo uses Gateway events only."
                            .to_owned(),
                    );
                }
                (true, false) => {
                    partial_notes.push(
                        "The Gateway dispatch hook was not found, so ServerInfo reads Discord's live store only (guild features require Gateway events)."
                            .to_owned(),
                    );
                }
                _ => {}
            }
        }
        "showHiddenThings" if !s.invites_paused => {
            partial_notes.push(
                "The invites paused hook was not found on this Discord build, so the paused invites indicator stays limited to members who can manage the server."
                    .to_owned(),
            );
        }
        "betterFolders" if !s.better_folders => {
            push_unique(scan_missing, "the folder toggle hooks");
        }
        "showHiddenChannels" => {
            if !s.menus_pipeline1 {
                push_unique(scan_missing, "the Discord context-menu Pipeline 1 hooks");
            }
            if !s.actions_store {
                push_unique(scan_missing, "the Discord store action hooks");
            }
        }
        "characterCounter" if !s.actions_composer_text => {
            push_unique(scan_missing, "the Discord composer text action hooks");
        }
        "gifPaste" => {
            if !s.gif_picker_send {
                push_unique(scan_missing, "the GIF picker send hook");
            }
            if !s.actions_composer_insert {
                push_unique(scan_missing, "the Discord composer insert action hooks");
            }
        }
        "stickerPaste" => {
            if !s.sticker_picker_send {
                push_unique(scan_missing, "the sticker picker send hook");
            }
            if !s.actions_composer_insert {
                push_unique(scan_missing, "the Discord composer insert action hooks");
            }
        }
        "quickMention" if !s.actions_composer_mention => {
            push_unique(scan_missing, "the Discord composer mention action hooks");
        }
        "noMaskedUrlPaste" if !s.masked_url_paste => {
            push_unique(scan_missing, "the masked URL paste hook");
        }
        "moreQuickReactions" if !s.quick_reactions_take => {
            push_unique(scan_missing, "the quick reactions hook");
        }
        "showAllMessageButtons" if !s.hover_bar_shift => {
            push_unique(scan_missing, "the hover bar visibility hook");
        }
        "superReactionTweaks" => match (s.burst_playing_count, s.super_react_default) {
            (false, false) => push_unique(scan_missing, "the super reaction hooks"),
            (true, false) => partial_notes.push(
                "The emoji picker burst toggle hooks were not found, so Super React By Default is unavailable."
                    .to_owned(),
            ),
            (false, true) => partial_notes.push(
                "The burst playing counter hook was not found, so Super Reaction playing limits are unavailable."
                    .to_owned(),
            ),
            (true, true) => {}
        },
        "_core/noTrack" => {
            // Crash-report blocking (`DISCORD_DESKTOP_CRASH_REPORTS=0`) needs no hook and runs
            // inside `NoTrackPlugin::on_enable`, so `_core/noTrack` stays `Native` even if all
            // three telemetry upload hooks are missing.
            let mut missing_eps = Vec::new();
            if !s.telemetry_science {
                missing_eps.push("/science");
            }
            if !s.telemetry_beaker {
                missing_eps.push("/beaker");
            }
            if !s.telemetry_metrics {
                missing_eps.push("/metrics/v2");
            }
            if missing_eps.len() == 3 {
                partial_notes.push(
                    "Discord's analytics upload hooks (/science, /beaker, /metrics/v2) were not found on this Discord build, so analytics uploads are not blocked. Crash-report blocking still applies while Enable Sentry is off."
                        .to_owned(),
                );
            } else if !missing_eps.is_empty() {
                partial_notes.push(format!(
                    "{} upload hook(s) were not found and are not blocked on this Discord build; located telemetry hooks keep blocking while Disable Analytics is on, and crash-report blocking applies while Enable Sentry is off.",
                    missing_eps.join(", ")
                ));
            }
        }
        _ => {}
    }
}
