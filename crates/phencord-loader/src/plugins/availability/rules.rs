//! Single mapping from a plugin's capabilities and dedicated targets to full unavailability
//! vs. partial-availability notes on a given `(TargetPlatform, Option<&ScanAvailability>)`.

use std::sync::Arc;

use super::plugin_rules::{
    actions_platform_supported, actions_platform_unavailable_label, apply_plugin_scan_rules,
    uses_discord_actions,
};
use super::{menus, PartialNotice, ScanAvailability, TargetOs, TargetPlatform, UnavailabilityKind};
use crate::plugins::api::{HookCaps, PluginSpec};

/// Full unavailability result (rendered as a crimson badge pill; plugin attaches nothing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::plugins) struct UnavailableReason {
    pub(in crate::plugins) platform: TargetPlatform,
    pub(in crate::plugins) kind: UnavailabilityKind,
    pub(in crate::plugins) missing: Arc<str>,
}

/// Combined availability evaluation for a single `Native`-classified plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::plugins) struct PluginEvaluation {
    pub(in crate::plugins) unavailable: Option<UnavailableReason>,
    pub(in crate::plugins) partial: Option<PartialNotice>,
}

pub(in crate::plugins) type CapCheck = (HookCaps, fn(&ScanAvailability) -> bool, &'static str);

/// Maps each scan-backed [`HookCaps`] bit whose absence makes a single-purpose plugin unusable
/// to its [`ScanAvailability`] predicate and lowercase reason phrase.
/// (`EDIT_MESSAGE` and `NITRO_CAPABILITIES` are handled by the dedicated `fakeNitro` and
/// dual-send rules below so every row here is live and reachable.)
pub(in crate::plugins) const CAP_SCAN_CHECKS: &[CapCheck] = &[
    (HookCaps::OUTGOING_MESSAGE, |s| s.outgoing_message, "the outgoing message hook"),
    (HookCaps::INCOMING_MESSAGE, |s| s.incoming_message, "the incoming message hook"),
    (HookCaps::TYPING, |s| s.trigger_typing, "the typing trigger hook"),
    (HookCaps::SOUND, |s| s.sound_cmd_send, "the sound command hook"),
    (HookCaps::VOICE_VOLUME, |s| s.remote_volume, "the remote voice volume hook"),
    (HookCaps::GATEWAY, |s| s.gateway_dispatch, "the Gateway dispatch hook"),
    (HookCaps::VOICE_JOIN, |s| s.voice_join_guard, "the voice join guard hook"),
    (HookCaps::VOICE_JOIN, |s| s.select_channel, "the channel select hook"),
    (HookCaps::EXPERIMENTS, |s| s.experiments_page_vis, "the experiments visibility hook"),
    (HookCaps::EXPAND_ROLES, |s| s.expand_roles, "the expand roles hook"),
    (HookCaps::TYPING_ANIMATION, |s| s.typing_animation, "the typing animation patch"),
    (HookCaps::LOADING_QUOTES, |s| s.translate_i18n, "the i18n translate hook"),
    (HookCaps::NO_MOSAIC, |s| s.mosaic_layout, "the mosaic layout hooks"),
    (HookCaps::MESSAGE_ALERT, |s| s.message_alert, "the message alert hook"),
    (HookCaps::STREAMER_MODE, |s| s.streamer_mode, "the streamer mode hooks"),
];

pub(super) fn push_unique<T: PartialEq>(out: &mut Vec<T>, val: T) {
    if !out.contains(&val) {
        out.push(val);
    }
}

fn unavail(
    platform: TargetPlatform,
    kind: UnavailabilityKind,
    parts: &[&str],
) -> PluginEvaluation {
    PluginEvaluation {
        unavailable: Some(UnavailableReason {
            platform,
            kind,
            missing: Arc::from(parts.join(", ")),
        }),
        partial: None,
    }
}

fn partial_notice(title: Arc<str>, notes: Vec<String>) -> Option<PartialNotice> {
    if notes.is_empty() {
        return None;
    }
    Some(PartialNotice {
        title,
        body: Arc::from(notes.join(" ")),
    })
}

/// Evaluates whether `spec` is unavailable, partially limited, or fully available on `(platform, scan)`.
pub(in crate::plugins) fn evaluate(
    spec: &PluginSpec,
    platform: TargetPlatform,
    scan: Option<&ScanAvailability>,
) -> PluginEvaluation {
    let caps = spec.capabilities;

    // 1. OS-level unavailability (no backend or UI-thread bridge on this OS).
    let mut os_missing: Vec<&'static str> = Vec::new();
    match spec.id {
        "noMiddleClickPaste" => push_unique(&mut os_missing, "a Linux middle-click paste hook"),
        "noF1" if !platform.has_desktop_os_hooks() => {
            push_unique(&mut os_missing, "an OS keyboard hook");
        }
        "vcNarrator" if !platform.has_os_services() => {
            push_unique(&mut os_missing, "an OS speech synthesis backend");
        }
        "spotifyControls" if !platform.has_os_services() => {
            push_unique(&mut os_missing, "an OS Spotify media bridge");
        }
        "relationshipNotifier" if !platform.has_os_services() => {
            push_unique(&mut os_missing, "an OS notification toast backend");
        }
        _ => {}
    }
    if uses_discord_actions(spec.id) {
        if !platform.has_ui_thread_bridge() {
            push_unique(&mut os_missing, "the Discord actions runtime");
        } else if platform.os == TargetOs::MacOs && !crate::actions::ACTIONS_ENABLED_ON_MACOS {
            push_unique(&mut os_missing, "the macOS Discord actions runtime");
        }
    }
    menus::check_os_missing(spec.id, platform, &mut os_missing);
    if caps.contains(HookCaps::UI)
        && !platform.has_ui_thread_bridge()
        && !uses_discord_actions(spec.id)
        && !menus::uses_menu_or_motion_layout(spec.id)
        && spec.id != "anonymiseFileNames"
    {
        push_unique(&mut os_missing, "UI-thread refresh support");
    }
    if caps.contains(HookCaps::OPEN_URL) && !platform.has_desktop_os_hooks() {
        push_unique(&mut os_missing, "an OS external URL hook");
    }
    if caps.contains(HookCaps::SYSTEM_BADGE) && !platform.has_desktop_os_hooks() {
        push_unique(&mut os_missing, "an OS system badge hook");
    }
    if !os_missing.is_empty() {
        return unavail(platform, UnavailabilityKind::Os, &os_missing);
    }

    // 2. Architecture-level unavailability (`onePingPerDM` relies exclusively on one-shot layout;
    //    `notificationVolume` still scales call ringtones everywhere and gets a partial note below).
    if spec.id == "onePingPerDM" && !platform.has_one_shot_sound_layout() {
        return unavail(platform, UnavailabilityKind::Arch, &["one-shot sound layout"]);
    }
    if uses_discord_actions(spec.id) && !platform.has_actions_layout() {
        return unavail(platform, UnavailabilityKind::Arch, &["Discord actions layout"]);
    }
    if let Some(arch_reason) = menus::check_arch_missing(spec.id, platform) {
        return unavail(platform, UnavailabilityKind::Arch, &[arch_reason]);
    }

    let mut partial_notes: Vec<String> = Vec::new();
    let mut platform_partial_label: Option<&'static str> = None;
    if spec.id == "notificationVolume" && !platform.has_one_shot_sound_layout() {
        platform_partial_label = Some(platform.arch_label());
        partial_notes.push(format!(
            "Message sounds are not scaled on {}; only call ringtones are scaled.",
            platform.arch_label()
        ));
    }
    if spec.id == "serverInfo" && !actions_platform_supported(platform) {
        let label = actions_platform_unavailable_label(platform);
        platform_partial_label = Some(label);
        partial_notes.push(format!(
            "Live Discord store reads are not enabled on {label} yet, so ServerInfo uses Gateway events only."
        ));
    }

    let Some(s) = scan else {
        let title = match platform_partial_label {
            Some(label) => Arc::from(format!("Limited on {label}")),
            None => Arc::from("Limited on this Discord build"),
        };
        return PluginEvaluation {
            unavailable: None,
            partial: partial_notice(title, partial_notes),
        };
    };

    // 3. Dedicated plugin rules with partial-availability semantics.
    if spec.id == "fakeNitro" {
        if !s.has_any_core_nitro_hook() {
            return unavail(platform, UnavailabilityKind::Scan, &["Nitro capability hooks"]);
        }
        let mut missing_nitro = Vec::new();
        for (present, label) in [
            (s.nitro_premium_feature, "premium feature"),
            (s.nitro_user_caps, "user capabilities"),
            (s.nitro_stream_quality, "stream quality"),
            (s.nitro_golive_promo, "Go Live promo"),
            (s.nitro_custom_themes, "custom themes"),
            (s.nitro_emoji_picker, "emoji picker"),
            (s.nitro_sticker_picker, "sticker picker"),
            (s.nitro_sticker_check, "sticker send check"),
            (s.nitro_embed_perms, "embed permission check"),
        ] {
            if !present {
                missing_nitro.push(label);
            }
        }
        if !missing_nitro.is_empty() {
            partial_notes.push(format!(
                "Some Nitro hooks were not found ({}), so those FakeNitro features are disabled.",
                missing_nitro.join(", ")
            ));
        }
        if !s.outgoing_message {
            partial_notes.push(
                "The outgoing message hook was not found, so sending fake emoji and sticker links is disabled."
                    .to_owned(),
            );
        }
        if !s.edit_message {
            partial_notes.push(
                "The edit message hook was not found, so fake emoji are not rewritten when editing messages."
                    .to_owned(),
            );
        }
        if !s.incoming_message {
            partial_notes.push(
                "The incoming message hook was not found, so incoming fake emoji and sticker links will not be transformed."
                    .to_owned(),
            );
        }
        return PluginEvaluation {
            unavailable: None,
            partial: partial_notice(Arc::from("Limited on this Discord build"), partial_notes),
        };
    }

    let mut scan_missing: Vec<&'static str> = Vec::new();
    apply_plugin_scan_rules(spec.id, platform, s, &mut scan_missing, &mut partial_notes);

    menus::evaluate_scan(
        spec.id,
        actions_platform_supported(platform),
        s,
        &mut scan_missing,
        &mut partial_notes,
    );

    if platform.os == TargetOs::Windows {
        if caps.contains(HookCaps::OPEN_URL) && !s.shell_execute_slots {
            push_unique(&mut scan_missing, "the ShellExecuteW import slot");
        }
        if caps.contains(HookCaps::SYSTEM_BADGE) {
            match (s.taskbar_overlay_patch, s.tray_unread_patch) {
                (false, false) => push_unique(&mut scan_missing, "the taskbar overlay and tray unread patches"),
                (true, false) => partial_notes.push("The tray unread icon patch was not found, so only the taskbar overlay badge is hidden.".to_owned()),
                (false, true) => partial_notes.push("The taskbar overlay patch was not found, so only the tray unread icon is hidden.".to_owned()),
                (true, true) => {}
            }
        }
    }

    // Live UI tap requirements (`ircColors`, `hideAttachments`, `plainFolderIcon`,
    // `typingIndicator`, `typingTweaks`, `betterRoleDot`; `betterSearch` is handled in `menus`).
    if caps.contains(HookCaps::UI) && !matches!(spec.id, "anonymiseFileNames" | "betterSearch") {
        if !s.ui_tap_div {
            push_unique(&mut scan_missing, "the UI layout tap hook");
        }
        if spec.id == "ircColors" {
            if !s.ui_tap_text {
                push_unique(&mut scan_missing, "the UI text model hook");
            }
            if !s.gateway_dispatch {
                partial_notes.push(
                    "The Gateway dispatch hook was not found, so DM-only color filtering is unavailable."
                        .to_owned(),
                );
            }
        }
        if spec.id == "hideAttachments" && !s.ui_tap_display {
            push_unique(&mut scan_missing, "the element display style offset");
        }
        if spec.id == "plainFolderIcon" && !s.ui_tap_icons {
            push_unique(&mut scan_missing, "the GPUI icon builder hooks");
        }
        if spec.id == "typingTweaks" && !s.ui_tap_text {
            push_unique(&mut scan_missing, "the UI text model hook");
        }
        if spec.id == "betterRoleDot" && !s.ui_tap_listeners {
            push_unique(&mut scan_missing, "the UI element listener hooks");
        }
    }

    // `CALL_IDLE` (`disableCallIdle`): DM call idle + voice AFK move/disconnect attach independently.
    if caps.contains(HookCaps::CALL_IDLE) {
        if !s.call_idle_poll && !s.afk_move && !s.afk_disconnect {
            push_unique(&mut scan_missing, "the call idle and AFK hooks");
        } else {
            let mut missing_idle = Vec::new();
            if !s.call_idle_poll {
                missing_idle.push("DM call idle disconnect");
            }
            if !s.afk_move {
                missing_idle.push("voice AFK move");
            }
            if !s.afk_disconnect {
                missing_idle.push("voice AFK disconnect");
            }
            if !missing_idle.is_empty() {
                partial_notes.push(format!(
                    "The {} hook(s) were not found, so those idle actions remain active.",
                    missing_idle.join(", ")
                ));
            }
        }
    }

    // `LOADING_QUOTES`: branch patch is optional companion to `translate_i18n`.
    if caps.contains(HookCaps::LOADING_QUOTES) && s.translate_i18n && !s.loading_quote_branch {
        partial_notes.push(
            "The loading-quote branch patch was not found, so custom quotes appear only when Discord selects a loading tip."
                .to_owned(),
        );
    }

    // `PRESENCE`: `customIdle` uses `idle_task_poll`; `musicRichPresence` still publishes via RPC;
    // activity filter plugins also use optional `presence_force_publish`.
    if caps.contains(HookCaps::PRESENCE) && spec.id != "customIdle" {
        if spec.id == "musicRichPresence" {
            if !s.presence_update {
                partial_notes.push(
                    "The presence update hook was not found, so presence-level activity filtering is unavailable (RPC publishing still works)."
                        .to_owned(),
                );
            }
        } else if !s.presence_update {
            push_unique(&mut scan_missing, "the presence update hook");
        } else if !s.presence_force_publish {
            partial_notes.push(
                "The forced presence publish hook was not found, so presence changes apply on Discord's next presence update."
                    .to_owned(),
            );
        }
    }

    // Sending plugins with both `OUTGOING_MESSAGE` and `EDIT_MESSAGE`: missing only one is partial.
    let dual_send_edit =
        caps.contains(HookCaps::OUTGOING_MESSAGE) && caps.contains(HookCaps::EDIT_MESSAGE);
    if dual_send_edit {
        match (s.outgoing_message, s.edit_message) {
            (false, false) => {
                push_unique(&mut scan_missing, "the outgoing message hook");
                push_unique(&mut scan_missing, "the edit message hook");
            }
            (true, false) => partial_notes.push(
                "The edit message hook was not found, so edited messages are not modified."
                    .to_owned(),
            ),
            (false, true) => partial_notes.push(
                "The outgoing message hook was not found, so new outgoing messages are not modified."
                    .to_owned(),
            ),
            (true, true) => {}
        }
    }

    // `noReplyMention` still suppresses reply pings on send even if incoming author caching is missing.
    let no_reply_mention = spec.id == "noReplyMention";
    if no_reply_mention && s.outgoing_message && !s.incoming_message {
        partial_notes.push(
            "The incoming message hook was not found, so user and role reply-ping allowlists cannot match authors."
                .to_owned(),
        );
    }

    // 4. Generic single-purpose `HookCaps` scan checks.
    for &(cap, check, label) in CAP_SCAN_CHECKS {
        if dual_send_edit && (cap == HookCaps::OUTGOING_MESSAGE || cap == HookCaps::EDIT_MESSAGE) {
            continue;
        }
        if spec.id == "anonymiseFileNames" && cap == HookCaps::OUTGOING_MESSAGE {
            continue;
        }
        if no_reply_mention && cap == HookCaps::INCOMING_MESSAGE {
            continue;
        }
        if matches!(
            spec.id,
            "ircColors"
                | "plainFolderIcon"
                | "serverInfo"
                | "unsuppressEmbeds"
                | "whoReacted"
                | "claudeSearch"
        ) && cap == HookCaps::GATEWAY
        {
            continue;
        }
        if caps.contains(cap) && !check(s) {
            push_unique(&mut scan_missing, label);
        }
    }

    if !scan_missing.is_empty() {
        return unavail(platform, UnavailabilityKind::Scan, &scan_missing);
    }

    let title = match platform_partial_label {
        Some(label) if partial_notes.len() == 1 => Arc::from(format!("Limited on {label}")),
        _ => Arc::from("Limited on this Discord build"),
    };
    PluginEvaluation {
        unavailable: None,
        partial: partial_notice(title, partial_notes),
    }
}
