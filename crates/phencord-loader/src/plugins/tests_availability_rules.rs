//! Unit tests for table-driven `CAP_SCAN_CHECKS`, dedicated plugin scan rules,
//! `serverInfo` platform fallback, and message-gate/attachment partial availability.

use super::availability::{
    support_entry, ScanAvailability, TargetPlatform, UnavailabilityKind, CAP_SCAN_CHECKS,
};
use super::*;

#[test]
fn table_driven_cap_scan_checks_and_dedicated_scan_rules() {
    let full = ScanAvailability::all_present();

    // Every CAP_SCAN_CHECKS row must flip a spec carrying that cap to UnavailableOnPlatform.
    assert_eq!(CAP_SCAN_CHECKS.len(), 15);
    type RuleCase = (&'static str, fn(&mut ScanAvailability), &'static str);
    let cases: &[RuleCase] = &[
        ("textReplace", |s| s.outgoing_message = false, "outgoing message hook"),
        ("clearURLs", |s| { s.outgoing_message = false; s.edit_message = false; }, "edit message hook"),
        ("betterGifAltText", |s| s.incoming_message = false, "incoming message hook"),
        ("fakeNitro", |s| s.clear_all_nitro_hooks(), "Nitro capability hooks"),
        ("silentTyping", |s| s.trigger_typing = false, "typing trigger hook"),
        ("secretRingTone", |s| s.sound_cmd_send = false, "sound command hook"),
        ("volumeBooster", |s| s.remote_volume = false, "remote voice volume hook"),
        ("disableCallIdle", |s| { s.call_idle_poll = false; s.afk_move = false; s.afk_disconnect = false; }, "call idle and AFK hooks"),
        ("memberCount", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("vcDoubleClick", |s| s.voice_join_guard = false, "voice join guard hook"),
        ("vcDoubleClick", |s| s.select_channel = false, "channel select hook"),
        ("experiments", |s| s.experiments_page_vis = false, "experiments visibility hook"),
        ("alwaysExpandRoles", |s| s.expand_roles = false, "expand roles hook"),
        ("noTypingAnimation", |s| s.typing_animation = false, "typing animation patch"),
        ("unlockedAvatarZoom", |s| s.avatar_zoom = false, "avatar crop zoom sites"),
        ("loadingQuotes", |s| s.translate_i18n = false, "i18n translate hook"),
        ("noMosaic", |s| s.mosaic_layout = false, "mosaic layout hooks"),
        ("onePingPerDM", |s| s.message_alert = false, "message alert hook"),
        ("streamerModeOnStream", |s| s.streamer_mode = false, "streamer mode hooks"),
        ("clientTheme", |s| s.mana_theme = false, "ManaTheme hook"),
        ("fakeProfileThemes", |s| s.profile_body = false, "profile body hook"),
        ("customIdle", |s| s.idle_task_poll = false, "idle task poll hook"),
        ("gameActivityToggle", |s| s.presence_update = false, "presence update hook"),
        ("messageLogger", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("messageLatency", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("_core/accessGate", |s| s.access_gate = false, "access gate evaluators"),
        ("_core/settings", |s| s.settings = false, "Settings UI hooks"),
        ("openInApp", |s| s.shell_execute_slots = false, "ShellExecuteW import slot"),
        ("noSystemBadge.discordDesktop", |s| { s.taskbar_overlay_patch = false; s.tray_unread_patch = false; }, "taskbar overlay and tray unread patches"),
        ("ircColors", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("ircColors", |s| s.ui_tap_text = false, "UI text model hook"),
        ("hideAttachments", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("hideAttachments", |s| s.ui_tap_display = false, "element display style offset"),
        ("viewRaw", |s| s.actions_view_raw = false, "Discord clipboard and toast action hooks"),
        ("viewRaw", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("viewRaw", |s| s.incoming_message = false, "incoming message hook"),
        ("keepCurrentChannel", |s| s.actions_keep_current_channel = false, "Discord navigation and visible-channel action hooks"),
        ("keepCurrentChannel", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("keepCurrentChannel", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("newGuildSettings", |s| s.actions_rest = false, "Discord REST action hooks"),
        ("newGuildSettings", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("betterSessions", |s| s.actions_rest = false, "Discord REST action hooks"),
        ("betterSessions", |s| s.actions_toast = false, "Discord toast action hooks"),
        ("betterSessions", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("autoDndWhilePlaying.discordDesktop", |s| s.actions_set_status = false, "Discord status action hooks"),
        ("autoDndWhilePlaying.discordDesktop", |s| s.presence_update = false, "presence update hook"),
        ("autoDndWhilePlaying.discordDesktop", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("serverInfo", |s| { s.actions_store = false; s.gateway_dispatch = false; }, "Discord store action hooks"),
        ("characterCounter", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("characterCounter", |s| s.actions_composer_text = false, "Discord composer text action hooks"),
        ("gifPaste", |s| s.gif_picker_send = false, "GIF picker send hook"),
        ("gifPaste", |s| s.actions_composer_insert = false, "Discord composer insert action hooks"),
        ("stickerPaste", |s| s.sticker_picker_send = false, "sticker picker send hook"),
        ("stickerPaste", |s| s.actions_composer_insert = false, "Discord composer insert action hooks"),
        ("stickerPaste", |s| s.outgoing_message = false, "outgoing message hook"),
        ("quickMention", |s| s.actions_composer_mention = false, "Discord composer mention action hooks"),
        ("quickMention", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("quickMention", |s| s.incoming_message = false, "incoming message hook"),
        ("noMaskedUrlPaste", |s| s.masked_url_paste = false, "masked URL paste hook"),
        ("moreQuickReactions", |s| s.quick_reactions_take = false, "quick reactions hook"),
        ("showAllMessageButtons", |s| s.hover_bar_shift = false, "hover bar visibility hook"),
        ("superReactionTweaks", |s| { s.burst_playing_count = false; s.super_react_default = false; }, "super reaction hooks"),
        ("plainFolderIcon", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("plainFolderIcon", |s| s.ui_tap_icons = false, "GPUI icon builder hooks"),
        ("typingIndicator", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("typingIndicator", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("typingTweaks", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("typingTweaks", |s| s.ui_tap_text = false, "UI text model hook"),
        ("typingTweaks", |s| s.gateway_dispatch = false, "Gateway dispatch hook"),
        ("betterRoleDot", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("betterRoleDot", |s| s.ui_tap_listeners = false, "UI element listener hooks"),
        ("noUnblockToJump", |s| s.jump_gate = false, "blocked-message jump gate hook"),
        ("unsuppressEmbeds", |s| s.actions_rest = false, "Discord REST action hooks"),
        ("unsuppressEmbeds", |s| s.actions_toast = false, "Discord toast action hooks"),
        ("unsuppressEmbeds", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("unsuppressEmbeds", |s| s.incoming_message = false, "incoming message hook"),
        ("whoReacted", |s| s.actions_rest = false, "Discord REST action hooks"),
        ("whoReacted", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("whoReacted", |s| s.incoming_message = false, "incoming message hook"),
        ("copyFileContents", |s| s.actions_fetch_attachment = false, "Discord attachment fetch action hooks"),
        ("copyFileContents", |s| s.actions_view_raw = false, "Discord clipboard and toast action hooks"),
        ("copyFileContents", |s| s.ui_tap_div = false, "UI layout tap hook"),
        ("copyFileContents", |s| s.incoming_message = false, "incoming message hook"),
        ("anonymiseFileNames", |s| { s.outgoing_message = false; s.upload_slot_rename = false; }, "outgoing message and upload-slot hooks"),
    ];

    for &(id, drop_hook, expected_phrase) in cases {
        let spec = find_spec(id).unwrap_or_else(|| panic!("missing spec {id}"));
        assert_eq!(
            support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&full)).support,
            PluginSupport::Native,
            "{id} should be Native with full scan"
        );
        let mut scan = full;
        drop_hook(&mut scan);
        let entry = support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&scan));
        let support = entry.support;
        assert!(
            matches!(support, PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Scan, .. }),
            "{id} must become Scan-unavailable when '{expected_phrase}' is missing, got {support:?}"
        );
        assert_eq!(support.card_badge(), Some("Not available on Windows"));
        let (title, body) = entry.modal_notice.expect("modal notice");
        assert_eq!(&*title, "Not available on Windows");
        assert!(
            body.contains(expected_phrase),
            "{id} modal body must mention '{expected_phrase}', got: {body}"
        );
        assert!(
            !body.contains("Missing:"),
            "{id} modal body must not put capital 'Missing:' mid-sentence: {body}"
        );
    }

    // `customIdle` uses `idle_task_poll`, NOT `presence_update`.
    let mut no_presence = full;
    no_presence.presence_update = false;
    assert_eq!(
        support_entry(find_spec("customIdle").unwrap(), TargetPlatform::WINDOWS_X64, Some(&no_presence)).support,
        PluginSupport::Native
    );

    // `characterCounter` polls `actions::composer_text` from `on_ui` and does NOT depend on `ui_tap_text`.
    let mut no_text_tap = full;
    no_text_tap.ui_tap_text = false;
    assert_eq!(
        support_entry(
            find_spec("characterCounter").unwrap(),
            TargetPlatform::WINDOWS_X64,
            Some(&no_text_tap),
        )
        .support,
        PluginSupport::Native
    );
}

#[test]
fn server_info_degrades_cleanly_between_live_store_and_gateway_across_platforms() {
    let full = ScanAvailability::all_present();
    let spec = find_spec("serverInfo").unwrap();

    // Windows x64 and macOS arm64 (with actions enabled) -> Native, no partial notice;
    // missing store or missing Gateway degrades cleanly with a truthful partial notice.
    for full_plat in [
        TargetPlatform::WINDOWS_X64,
        TargetPlatform::MACOS_ARM64,
        TargetPlatform::LINUX_X64,
    ] {
        let plat_full = support_entry(spec, full_plat, Some(&full));
        assert_eq!(plat_full.support, PluginSupport::Native, "serverInfo on {full_plat:?}");
        assert!(plat_full.partial.is_none());

        let mut no_store = full;
        no_store.actions_store = false;
        let plat_no_store = support_entry(spec, full_plat, Some(&no_store));
        assert_eq!(plat_no_store.support, PluginSupport::Native);
        assert!(plat_no_store.partial.unwrap().body.contains("Gateway events only"));

        let mut no_gw = full;
        no_gw.gateway_dispatch = false;
        let plat_no_gw = support_entry(spec, full_plat, Some(&no_gw));
        assert_eq!(plat_no_gw.support, PluginSupport::Native);
        assert!(plat_no_gw.partial.unwrap().body.contains("live store only"));
    }

    let linux_arm64 = support_entry(spec, TargetPlatform::LINUX_ARM64, Some(&full));
    assert!(
        matches!(linux_arm64.support, PluginSupport::UnavailableOnPlatform { .. }),
        "serverInfo needs the UI thread bridge, got {:?}",
        linux_arm64.support
    );

    let mut no_gw = full;
    no_gw.gateway_dispatch = false;
    let degraded_targets = [
        (TargetPlatform::WINDOWS_ARM64, "Windows arm64"),
        (TargetPlatform::MACOS_X64, "Intel Mac"),
    ];
    for (plat, expected_label) in degraded_targets {
        let entry = support_entry(spec, plat, Some(&full));
        assert_eq!(entry.support, PluginSupport::Native, "serverInfo on {plat:?}");
        let note = entry.partial.expect("degraded platform note");
        assert!(note.title.contains(expected_label), "{plat:?}: {}", note.title);
        assert!(note.body.contains("Gateway events only"), "{plat:?}: {}", note.body);

        let broken = support_entry(spec, plat, Some(&no_gw));
        assert!(
            matches!(
                broken.support,
                PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Scan, .. }
            ),
            "serverInfo without Gateway on {plat:?} must be Scan-unavailable, got {:?}",
            broken.support
        );
    }
}

#[test]
fn message_gate_and_attachment_plugins_report_truthful_partial_availability() {
    let full = ScanAvailability::all_present();

    // `noUnblockToJump` is a pure inline detour and stays Native on Linux/macOS/Windows when scanned.
    for plat in [
        TargetPlatform::WINDOWS_X64,
        TargetPlatform::MACOS_ARM64,
        TargetPlatform::LINUX_X64,
    ] {
        let e = support_entry(find_spec("noUnblockToJump").unwrap(), plat, Some(&full));
        assert_eq!(e.support, PluginSupport::Native, "{plat:?}");
        assert!(e.partial.is_none());
    }

    // `anonymiseFileNames` degrades partially when upload-slot, forum-post, or outgoing is missing.
    let anon = find_spec("anonymiseFileNames").unwrap();
    let mut no_slot = full;
    no_slot.upload_slot_rename = false;
    let e1 = support_entry(anon, TargetPlatform::WINDOWS_X64, Some(&no_slot));
    assert_eq!(e1.support, PluginSupport::Native);
    assert!(e1.partial.unwrap().body.contains("upload-slot"));

    let mut no_forum = full;
    no_forum.forum_post_to_value = false;
    let e2 = support_entry(anon, TargetPlatform::WINDOWS_X64, Some(&no_forum));
    assert_eq!(e2.support, PluginSupport::Native);
    assert!(e2.partial.unwrap().body.contains("forum post"));

    let mut only_slot = full;
    only_slot.outgoing_message = false;
    let e3 = support_entry(anon, TargetPlatform::WINDOWS_X64, Some(&only_slot));
    assert_eq!(e3.support, PluginSupport::Native);
    assert!(e3.partial.unwrap().body.contains("upload-slot creation"));

    // `unsuppressEmbeds` and `whoReacted` stay Native with partial note if only Gateway is missing.
    let mut no_gw = full;
    no_gw.gateway_dispatch = false;
    for id in ["unsuppressEmbeds", "whoReacted"] {
        let e = support_entry(find_spec(id).unwrap(), TargetPlatform::WINDOWS_X64, Some(&no_gw));
        assert_eq!(e.support, PluginSupport::Native, "{id}");
        assert!(e.partial.unwrap().body.contains("Gateway dispatch"), "{id}");
    }

    // Missing `jump_gate` must only mark `noUnblockToJump` unavailable and leave sibling
    // `HookCaps::CLIENT_GATES` plugins unaffected.
    let mut no_jump_gate = full;
    no_jump_gate.jump_gate = false;
    assert!(
        support_entry(
            find_spec("noUnblockToJump").unwrap(),
            TargetPlatform::WINDOWS_X64,
            Some(&no_jump_gate),
        )
        .support
        .is_unavailable_on_platform()
    );
    for sibling in [
        "noMaskedUrlPaste",
        "moreQuickReactions",
        "showAllMessageButtons",
        "superReactionTweaks",
    ] {
        let e = support_entry(
            find_spec(sibling).unwrap(),
            TargetPlatform::WINDOWS_X64,
            Some(&no_jump_gate),
        );
        assert_eq!(
            e.support,
            PluginSupport::Native,
            "{sibling} must stay Native when only jump_gate is missing"
        );
        assert!(e.partial.is_none(), "{sibling} should have no partial notice");
    }
}
