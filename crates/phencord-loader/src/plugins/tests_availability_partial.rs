//! Unit tests for OS/architecture availability rules, partial availability notes,
//! and static mark precedence over missing scan-backed hooks.

use super::availability::{support_entry, ScanAvailability, TargetPlatform, UnavailabilityKind};
use super::*;

#[test]
fn os_and_arch_rules_use_precise_platform_names_and_keep_notification_volume_native() {
    let full = ScanAvailability::all_present();
    let mut mac_scan = full;
    mac_scan.shell_execute_slots = false;
    mac_scan.taskbar_overlay_patch = false;
    mac_scan.tray_unread_patch = false;

    // Table-driven OS check across every TargetPlatform const for all OS-gated plugins,
    // explicitly covering Windows x64/arm64 (noF1, vcNarrator, spotifyControls, relationshipNotifier)
    // and macOS without Windows PE slots.
    let desktop_plugins = [
        "noF1",
        "vcNarrator",
        "spotifyControls",
        "relationshipNotifier",
        "openInApp",
        "replaceGoogleSearch",
        "noSystemBadge.discordDesktop",
        "ircColors",
        "hideAttachments",
        "plainFolderIcon",
        "typingIndicator",
        "typingTweaks",
        "betterRoleDot",
    ];
    let os_service_plugins = ["vcNarrator", "spotifyControls", "relationshipNotifier"];
    for (plat, scan_for_plat, expect_native) in [
        (TargetPlatform::WINDOWS_X64, full, true),
        (TargetPlatform::WINDOWS_ARM64, full, true),
        (TargetPlatform::MACOS_ARM64, mac_scan, true),
        (TargetPlatform::MACOS_X64, mac_scan, true),
        (TargetPlatform::LINUX_X64, full, false),
        (TargetPlatform::LINUX_ARM64, full, false),
    ] {
        for id in desktop_plugins {
            let spec = find_spec(id).unwrap();
            let entry = support_entry(spec, plat, Some(&scan_for_plat));
            let native_service =
                plat == TargetPlatform::LINUX_X64 && os_service_plugins.contains(&id);
            let ui_tap_on_linux_x64 = plat == TargetPlatform::LINUX_X64
                && [
                    "ircColors",
                    "hideAttachments",
                    "plainFolderIcon",
                    "typingIndicator",
                    "typingTweaks",
                    "betterRoleDot",
                ]
                .contains(&id);
            if expect_native || native_service || ui_tap_on_linux_x64 {
                assert_eq!(entry.support, PluginSupport::Native, "{id} must be Native on {plat:?}");
                assert!(entry.partial.is_none(), "{id} should have no partial note on {plat:?}");
            } else {
                assert!(
                    matches!(entry.support, PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Os, .. }),
                    "{id} must be Os-unavailable on {plat:?}, got {:?}",
                    entry.support
                );
                assert_eq!(entry.support.card_badge(), Some("Not available on Linux"));
                let (_, body) = entry.modal_notice.unwrap();
                assert!(body.contains("Linux") && !body.contains("current Discord build"));
            }
        }
    }

    // Verified one-shot targets: both onePingPerDM and notificationVolume are fully Native.
    for (plat, scan_for_plat) in [
        (TargetPlatform::WINDOWS_X64, full),
        (TargetPlatform::MACOS_ARM64, mac_scan),
        (TargetPlatform::LINUX_X64, full),
    ] {
        for id in ["onePingPerDM", "notificationVolume"] {
            let spec = find_spec(id).unwrap();
            let entry = support_entry(spec, plat, Some(&scan_for_plat));
            assert_eq!(entry.support, PluginSupport::Native, "{id} on {plat:?}");
            assert!(entry.partial.is_none(), "{id} on {plat:?}");
        }
    }

    // Intel Mac, Windows arm64, Linux: `onePingPerDM` is Arch-unavailable with precise labels;
    // `notificationVolume` stays Native (ring scaling works) with a partial note even when scan=None.
    for (target, expected_badge, expected_label) in [
        (TargetPlatform::MACOS_X64, "Not available on Intel Mac", "Intel Mac"),
        (TargetPlatform::WINDOWS_ARM64, "Not available on Windows arm64", "Windows arm64"),
        (TargetPlatform::LINUX_ARM64, "Not available on Linux", "Linux"),
    ] {
        let one_ping = find_spec("onePingPerDM").unwrap();
        let entry = support_entry(one_ping, target, Some(&full));
        assert_eq!(entry.support.card_badge(), Some(expected_badge));
        let (title, body) = entry.modal_notice.unwrap();
        assert_eq!(&*title, expected_badge);
        assert!(body.contains(expected_label) && !body.contains("current Discord build"));

        let notif_vol = find_spec("notificationVolume").unwrap();
        for scan_opt in [Some(&full), None] {
            let nv_entry = support_entry(notif_vol, target, scan_opt);
            assert_eq!(
                nv_entry.support,
                PluginSupport::Native,
                "notificationVolume must stay Native on {expected_label} (scan={})",
                scan_opt.is_some()
            );
            let note = nv_entry.partial.expect(
                "notificationVolume must show partial note where one-shot layout is unverified",
            );
            assert!(note.title.contains(expected_label));
            assert!(note.body.contains("Message sounds") && note.body.contains("ringtones"));
        }

        let ringtone = find_spec("secretRingTone").unwrap();
        let rt_entry = support_entry(ringtone, target, Some(&full));
        assert_eq!(rt_entry.support, PluginSupport::Native);
        assert!(rt_entry.partial.is_none());
    }

    // `noMiddleClickPaste` has no backend on any OS yet (stays hidden and unavailable on every OS).
    let nmp = find_spec("noMiddleClickPaste").unwrap();
    for target in [
        TargetPlatform::WINDOWS_X64,
        TargetPlatform::WINDOWS_ARM64,
        TargetPlatform::MACOS_ARM64,
        TargetPlatform::MACOS_X64,
        TargetPlatform::LINUX_X64,
        TargetPlatform::LINUX_ARM64,
    ] {
        let entry = support_entry(nmp, target, Some(&full));
        assert!(entry.support.is_unavailable_on_platform());
        assert!(entry.support.unavailable_reason().unwrap().contains("Linux middle-click paste hook"));
    }
}

#[test]
fn partial_availability_keeps_plugins_native_and_describes_missing_parts() {
    let full = ScanAvailability::all_present();

    // 1. FakeNitro: missing edit/outgoing/incoming or any individual Nitro hook is partial.
    let mut no_edit = full;
    no_edit.edit_message = false;
    let fn_spec = &FAKENITRO_SPEC;
    let e = support_entry(fn_spec, TargetPlatform::WINDOWS_X64, Some(&no_edit));
    assert_eq!(e.support, PluginSupport::Native);
    let fn_note = e.partial.unwrap();
    assert!(fn_note.body.contains("edit message hook") && !fn_note.body.contains("sticker"));

    let mut no_out = full;
    no_out.outgoing_message = false;
    let e = support_entry(fn_spec, TargetPlatform::WINDOWS_X64, Some(&no_out));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("outgoing message hook"));

    let mut no_in = full;
    no_in.incoming_message = false;
    let e = support_entry(fn_spec, TargetPlatform::WINDOWS_X64, Some(&no_in));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("incoming message hook"));

    for (drop_nitro, label) in [
        ((|s: &mut ScanAvailability| s.nitro_premium_feature = false) as fn(&mut ScanAvailability), "premium feature"),
        (|s| s.nitro_user_caps = false, "user capabilities"),
        (|s| s.nitro_stream_quality = false, "stream quality"),
        (|s| s.nitro_golive_promo = false, "Go Live promo"),
        (|s| s.nitro_custom_themes = false, "custom themes"),
        (|s| s.nitro_emoji_picker = false, "emoji picker"),
        (|s| s.nitro_sticker_picker = false, "sticker picker"),
        (|s| s.nitro_sticker_check = false, "sticker send check"),
        (|s| s.nitro_embed_perms = false, "embed permission check"),
    ] {
        let mut s = full;
        drop_nitro(&mut s);
        let e = support_entry(fn_spec, TargetPlatform::WINDOWS_X64, Some(&s));
        assert_eq!(e.support, PluginSupport::Native, "missing {label} must keep FakeNitro Native");
        assert!(e.partial.unwrap().body.contains(label), "modal note must name '{label}'");
    }
    // Observer pair alone without any of the 8 functional Nitro hooks -> UnavailableOnPlatform.
    let mut only_observer = full;
    only_observer.clear_all_nitro_hooks();
    only_observer.nitro_embed_perms = true;
    assert!(support_entry(fn_spec, TargetPlatform::WINDOWS_X64, Some(&only_observer))
        .support
        .is_unavailable_on_platform());

    // 2. The 4 OUTGOING|EDIT plugins: missing ONLY edit OR ONLY outgoing is partial.
    for id in ["clearURLs", "customCommands", "sendTimestamps", "unindent"] {
        let spec = find_spec(id).unwrap();
        let e = support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&no_edit));
        assert_eq!(e.support, PluginSupport::Native);
        let note = e.partial.unwrap();
        assert!(note.body.contains("edit message hook"), "{id}: {}", note.body);

        let e_out = support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&no_out));
        assert_eq!(e_out.support, PluginSupport::Native, "{id} without outgoing must stay Native");
        let note_out = e_out.partial.unwrap();
        assert!(note_out.body.contains("outgoing message hook"), "{id}: {}", note_out.body);
    }

    // 3. Required `_core/noTrack`: never unavailable (crash-report blocking needs no hook).
    //    1, 2, or all 3 missing telemetry hooks stay Native with a settings-aware partial note.
    let nt = find_spec("_core/noTrack").unwrap();
    for (label, mutate, expected_ep) in [
        ("science only", (|s: &mut ScanAvailability| s.telemetry_science = false) as fn(&mut ScanAvailability), "/science"),
        ("science+beaker", |s| { s.telemetry_science = false; s.telemetry_beaker = false; }, "/beaker"),
        ("science+metrics", |s| { s.telemetry_science = false; s.telemetry_metrics = false; }, "/metrics/v2"),
        ("beaker+metrics", |s| { s.telemetry_beaker = false; s.telemetry_metrics = false; }, "/beaker, /metrics/v2"),
    ] {
        let mut s = full;
        mutate(&mut s);
        let e = support_entry(nt, TargetPlatform::WINDOWS_X64, Some(&s));
        assert_eq!(e.support, PluginSupport::Native, "{label}");
        let note = e.partial.unwrap();
        assert!(
            note.body.contains(expected_ep)
                && note.body.contains("Disable Analytics")
                && note.body.contains("Enable Sentry")
                && !note.body.contains("remain active"),
            "{label}: {}",
            note.body
        );
    }
    let mut no_telemetry = full;
    no_telemetry.telemetry_science = false;
    no_telemetry.telemetry_beaker = false;
    no_telemetry.telemetry_metrics = false;
    let e = support_entry(nt, TargetPlatform::WINDOWS_X64, Some(&no_telemetry));
    assert_eq!(e.support, PluginSupport::Native);
    let nt_all_missing = e.partial.unwrap();
    assert!(
        nt_all_missing.body.contains("analytics uploads are not blocked")
            && nt_all_missing.body.contains("Crash-report blocking")
            && nt_all_missing.body.contains("Enable Sentry"),
        "all-3-missing note: {}",
        nt_all_missing.body
    );

    // 4. `noSystemBadge.discordDesktop` on Windows: missing only tray OR only taskbar is partial.
    let badge = find_spec("noSystemBadge.discordDesktop").unwrap();
    let mut no_tray = full;
    no_tray.tray_unread_patch = false;
    let e = support_entry(badge, TargetPlatform::WINDOWS_X64, Some(&no_tray));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("tray unread"));

    let mut no_taskbar = full;
    no_taskbar.taskbar_overlay_patch = false;
    let e = support_entry(badge, TargetPlatform::WINDOWS_X64, Some(&no_taskbar));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("taskbar overlay patch"));

    // 5. `disableCallIdle`: missing call_idle_poll (with AFK present), afk_move, or afk_disconnect is partial.
    let dci = find_spec("disableCallIdle").unwrap();
    for (mutate, needle) in [
        ((|s: &mut ScanAvailability| s.call_idle_poll = false) as fn(&mut ScanAvailability), "DM call idle disconnect"),
        (|s| s.afk_move = false, "voice AFK move"),
        (|s| s.afk_disconnect = false, "voice AFK disconnect"),
    ] {
        let mut s = full;
        mutate(&mut s);
        let e = support_entry(dci, TargetPlatform::WINDOWS_X64, Some(&s));
        assert_eq!(e.support, PluginSupport::Native, "missing '{needle}' must keep disableCallIdle Native");
        assert!(e.partial.unwrap().body.contains(needle));
    }

    // 6. `loadingQuotes` branch patch, `PRESENCE` force publish, `musicRichPresence`, `ircColors` GW, `noReplyMention` IN.
    let mut partial = full;
    partial.loading_quote_branch = false;
    partial.presence_force_publish = false;
    partial.gateway_dispatch = false;
    partial.incoming_message = false;
    for (id, needle) in [
        ("loadingQuotes", "loading-quote branch patch"),
        ("gameActivityToggle", "presence changes apply on Discord's next presence update"),
        ("ircColors", "DM-only"),
        ("noReplyMention", "allowlists"),
    ] {
        let spec = find_spec(id).unwrap();
        let e = support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&partial));
        assert_eq!(e.support, PluginSupport::Native);
        let note = e.partial.unwrap();
        assert!(note.body.contains(needle), "{id}: {}", note.body);
    }
    let mut no_force_publish = full;
    no_force_publish.presence_force_publish = false;
    let ad_spec = find_spec("autoDndWhilePlaying.discordDesktop").unwrap();
    let ad_entry = support_entry(ad_spec, TargetPlatform::WINDOWS_X64, Some(&no_force_publish));
    assert_eq!(ad_entry.support, PluginSupport::Native);
    assert!(ad_entry
        .partial
        .unwrap()
        .body
        .contains("presence changes apply on Discord's next presence update"));
    let mut no_pres = full;
    no_pres.presence_update = false;
    let mrp = find_spec("musicRichPresence").unwrap();
    let e = support_entry(mrp, TargetPlatform::WINDOWS_X64, Some(&no_pres));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("RPC publishing"));

    // 7. `superReactionTweaks`: missing only burst counter or only default-toggle stays Native with a partial note.
    let srt = find_spec("superReactionTweaks").unwrap();
    let mut no_burst_cnt = full;
    no_burst_cnt.burst_playing_count = false;
    let e = support_entry(srt, TargetPlatform::WINDOWS_X64, Some(&no_burst_cnt));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("playing limits"));

    let mut no_default_sr = full;
    no_default_sr.super_react_default = false;
    let e = support_entry(srt, TargetPlatform::WINDOWS_X64, Some(&no_default_sr));
    assert_eq!(e.support, PluginSupport::Native);
    assert!(e.partial.unwrap().body.contains("Super React By Default"));
}

#[test]
fn static_marks_stay_primary_even_for_plugins_with_missing_scan_backed_hooks() {
    let empty = ScanAvailability::default();
    // These plugins declare real scan-backed hooks (OUTGOING, INCOMING, GATEWAY); static marks must still win.
    for id in ["gifProviderSwitcher", "usrbg", "implicitRelationships"] {
        let spec = find_spec(id).unwrap();
        assert!(!spec.capabilities.is_empty(), "{id} must carry scan-backed caps so this test can fail");
        assert_eq!(
            support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&empty)).support,
            PluginSupport::NotYetWorking
        );
    }
    assert_eq!(
        support_entry(find_spec("crashHandler").unwrap(), TargetPlatform::WINDOWS_X64, Some(&empty)).support,
        PluginSupport::UnsupportedOnPhoenix
    );
    assert_eq!(
        support_entry(find_spec("pinDms").unwrap(), TargetPlatform::WINDOWS_X64, Some(&empty)).support,
        PluginSupport::BuiltIntoDiscord
    );
}

#[test]
fn discord_actions_pilots_gate_by_os_arch_and_scan() {
    let full = ScanAvailability::all_present();

    for id in [
        "viewRaw",
        "keepCurrentChannel",
        "newGuildSettings",
        "betterSessions",
        "autoDndWhilePlaying.discordDesktop",
        "characterCounter",
        "gifPaste",
        "stickerPaste",
        "quickMention",
        "unsuppressEmbeds",
        "whoReacted",
        "copyFileContents",
    ] {
        let spec = find_spec(id).unwrap();

        // Windows x64 with full scan -> Native.
        let win_x64 = support_entry(spec, TargetPlatform::WINDOWS_X64, Some(&full));
        assert_eq!(win_x64.support, PluginSupport::Native, "{id} on WINDOWS_X64");
        assert!(win_x64.partial.is_none());

        // Windows arm64 -> Arch-unavailable ("Not available on Windows arm64").
        let win_arm64 = support_entry(spec, TargetPlatform::WINDOWS_ARM64, Some(&full));
        assert!(
            matches!(
                win_arm64.support,
                PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Arch, .. }
            ),
            "{id} on WINDOWS_ARM64 must be Arch-unavailable, got {:?}",
            win_arm64.support
        );
        assert_eq!(
            win_arm64.support.card_badge(),
            Some("Not available on Windows arm64")
        );
        let (_, body) = win_arm64.modal_notice.expect("arch modal notice");
        assert!(body.contains("Discord actions layout") && body.contains("Windows arm64"));

        // Linux arm64 -> Os-unavailable with a single clean reason (no duplicate UI-tap text).
        {
            let linux = TargetPlatform::LINUX_ARM64;
            let entry = support_entry(spec, linux, Some(&full));
            assert!(
                matches!(
                    entry.support,
                    PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Os, .. }
                ),
                "{id} on {linux:?} must be Os-unavailable, got {:?}",
                entry.support
            );
            assert_eq!(entry.support.card_badge(), Some("Not available on Linux"));
            let reason = entry.support.unavailable_reason().unwrap();
            assert_eq!(reason, "the Discord actions runtime");
        }

        let linux_x64 = support_entry(spec, TargetPlatform::LINUX_X64, Some(&full));
        assert_eq!(linux_x64.support, PluginSupport::Native, "{id} on LINUX_X64");
        assert!(linux_x64.partial.is_none());

        // macOS arm64 -> Native when ACTIONS_ENABLED_ON_MACOS is true, Scan-unavailable on missing scan.
        let mac_arm64 = support_entry(spec, TargetPlatform::MACOS_ARM64, Some(&full));
        assert_eq!(mac_arm64.support, PluginSupport::Native, "{id} on MACOS_ARM64");
        assert!(mac_arm64.partial.is_none());

        let mut mac_missing = full;
        mac_missing.actions_view_raw = false;
        mac_missing.actions_keep_current_channel = false;
        mac_missing.actions_rest = false;
        mac_missing.actions_toast = false;
        mac_missing.actions_set_status = false;
        mac_missing.actions_composer_insert = false;
        mac_missing.actions_composer_mention = false;
        mac_missing.actions_composer_text = false;
        mac_missing.actions_fetch_attachment = false;
        let mac_scan_fail = support_entry(spec, TargetPlatform::MACOS_ARM64, Some(&mac_missing));
        assert!(
            matches!(
                mac_scan_fail.support,
                PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Scan, .. }
            ),
            "{id} on MACOS_ARM64 with missing action sigs must be Scan-unavailable, got {:?}",
            mac_scan_fail.support
        );
        assert_eq!(mac_scan_fail.support.card_badge(), Some("Not available on macOS"));

        // macOS x64 -> Arch-unavailable ("Not available on Intel Mac").
        let mac_x64 = support_entry(spec, TargetPlatform::MACOS_X64, Some(&full));
        assert!(
            matches!(
                mac_x64.support,
                PluginSupport::UnavailableOnPlatform { kind: UnavailabilityKind::Arch, .. }
            ),
            "{id} on MACOS_X64 must be Arch-unavailable, got {:?}",
            mac_x64.support
        );
        assert_eq!(mac_x64.support.card_badge(), Some("Not available on Intel Mac"));
    }
}
