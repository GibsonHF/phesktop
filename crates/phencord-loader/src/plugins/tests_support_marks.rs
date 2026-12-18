//! Unit tests for audited plugin support marks, BuiltIntoDiscord specs,
//! non-Native activation suppression, and noMiddleClickPaste platform guards.

use phencord_common::PhencordConfig;
use serde_json::json;

use super::api::{HookCaps, NativePlugin};
use super::support::{
    BUILT_INTO_DISCORD_IDS, NOT_YET_WORKING_IDS, UNSUPPORTED_ON_PHOENIX_IDS,
};
use super::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};
use super::*;

const AUDITED_NOT_YET_WORKING_29: &[&str] = &[
    "addAttachments",
    "alwaysAnimate",
    "alwaysTrust",
    "copyEmojiMarkdown",
    "decor",
    "editUsers",
    "gifProviderSwitcher",
    "greetStickerPicker",
    "mutualGroupDMs",
    "noProfileThemes",
    "previewMessage",
    "reverseImageSearch",
    "reviewDB",
    "shikiCodeblocks.desktop",
    "showConnections",
    "userMessagesPronouns",
    "usrbg",
    "vencordToolbox",
    "viewIcons",
];

#[test]
fn audited_broken_plugins_are_marked_not_yet_working() {
    let _env = TestEnvGuard::acquire();
    assert_eq!(AUDITED_NOT_YET_WORKING_29.len(), 19);
    for &id in AUDITED_NOT_YET_WORKING_29 {
        assert!(
            NOT_YET_WORKING_IDS.contains(&id),
            "{id} must be listed in NOT_YET_WORKING_IDS"
        );
        assert_eq!(
            plugin_support(id),
            PluginSupport::NotYetWorking,
            "{id} must report NotYetWorking"
        );
        assert!(!plugin_support(id).is_working(), "{id} must not report working");
        assert_eq!(plugin_support(id).card_badge(), Some("Not working yet"));
    }
    for working in [
        "viewRaw",
        "keepCurrentChannel",
        "newGuildSettings",
        "betterSessions",
        "autoDndWhilePlaying.discordDesktop",
        "serverInfo",
        "characterCounter",
        "gifPaste",
        "moreQuickReactions",
        "noMaskedUrlPaste",
        "quickMention",
        "showAllMessageButtons",
        "stickerPaste",
        "superReactionTweaks",
        "plainFolderIcon",
        "typingIndicator",
        "typingTweaks",
        "betterRoleDot",
        "betterRoleContext",
        "fullSearchContext",
        "betterSearch",
        "betterSettings",
        "noUnblockToJump",
        "unsuppressEmbeds",
        "whoReacted",
        "anonymiseFileNames",
        "copyFileContents",
        "expressionManager",
        "petpet",
        "silentMessageToggle",
    ] {
        assert!(
            !NOT_YET_WORKING_IDS.contains(&working),
            "{working} has native Phoenix support and must not be in NOT_YET_WORKING_IDS"
        );
        assert_eq!(
            support::static_plugin_support(working),
            PluginSupport::Native
        );
    }
}

#[test]
fn unsupported_marks_cover_theme_attributes_and_crash_handler_with_neutral_notice() {
    let _env = TestEnvGuard::acquire();
    for id in ["themeAttributes", "crashHandler"] {
        assert!(
            UNSUPPORTED_ON_PHOENIX_IDS.contains(&id),
            "{id} must be listed in UNSUPPORTED_ON_PHOENIX_IDS"
        );
        assert!(
            !NOT_YET_WORKING_IDS.contains(&id),
            "{id} must not remain in NOT_YET_WORKING_IDS"
        );
        let support = plugin_support(id);
        assert_eq!(support, PluginSupport::UnsupportedOnPhoenix);
        assert_eq!(support.card_badge(), Some("Unsupported on Phoenix"));
        let (title, body) = support.modal_notice().expect("unsupported modal notice");
        assert_eq!(&*title, "Unsupported on Discord Phoenix");
        assert!(
            !body.contains("DevTools"),
            "shared unsupported notice must stay neutral for crashHandler and themeAttributes: {body}"
        );
        assert!(
            body.contains("Discord Phoenix") && body.contains("no effect"),
            "unsupported notice must explain why it has no effect on Phoenix: {body}"
        );
    }
}

#[test]
fn built_into_discord_specs_for_pin_dms_and_copy_user_urls_have_no_hooks_or_settings() {
    let _env = TestEnvGuard::acquire();
    for id in ["pinDms", "copyUserURLs"] {
        assert!(
            BUILT_INTO_DISCORD_IDS.contains(&id),
            "{id} must be listed in BUILT_INTO_DISCORD_IDS"
        );
        assert_eq!(plugin_support(id), PluginSupport::BuiltIntoDiscord);
        assert_eq!(plugin_support(id).card_badge(), Some("Built into Discord"));
        let spec = find_spec(id).expect("spec must exist");
        assert!(!spec.hidden, "{id} must have a visible card");
        assert_eq!(spec.capabilities, HookCaps::NONE, "{id} must declare HookCaps::NONE");
        assert!(
            spec.settings.is_empty(),
            "{id} must expose no settings rows when built into Discord"
        );
    }

    let pin_dms = find_spec("pinDms").expect("pinDms spec");
    assert!(
        pin_dms.description.contains("right-click a DM and pin it"),
        "pinDms description must say where Discord has it, got: {:?}",
        pin_dms.description
    );

    let copy_urls = find_spec("copyUserURLs").expect("copyUserURLs spec");
    assert!(
        copy_urls.description.contains("Developer Mode")
            && copy_urls.description.contains("Copy User Info")
            && copy_urls.description.contains("Copy Profile Link"),
        "copyUserURLs description must name Developer Mode and Copy User Info, got: {:?}",
        copy_urls.description
    );

    // PinDMs must not emit CSS or write store data even if invoked directly.
    let plugin = super::ui_rendering_b::PinDmsPlugin;
    let cfg = PhencordConfig::default();
    let ctx = super::api::PluginContext::new(pin_dms, &cfg);
    assert!(plugin.dynamic_css(&ctx).is_none());
    let overrides_before = phencord_themes::ThemeEngine::global().plugin_override_count();
    plugin.on_enable(&ctx);
    plugin.on_settings_changed(&ctx);
    plugin.on_disable(&ctx);
    assert_eq!(
        phencord_themes::ThemeEngine::global().plugin_override_count(),
        overrides_before
    );
}

#[test]
fn streamer_mode_on_stream_is_native_when_its_hooks_are_present() {
    let _env = TestEnvGuard::acquire();
    assert!(
        !NOT_YET_WORKING_IDS.contains(&"streamerModeOnStream"),
        "streamerModeOnStream works since wave 1 and must not be in NOT_YET_WORKING_IDS"
    );
    let report = super::tests_availability::sample_scan_report_full();
    super::availability::set_platform_for_tests(Some(super::availability::TargetPlatform::WINDOWS_X64));
    set_runtime_scan(&report);
    assert_eq!(plugin_support("streamerModeOnStream"), PluginSupport::Native);

    // Dropping any one of streamer_set, streamer_get, or voice_tick makes it unavailable via production cache.
    for drop_one in [
        (|r: &mut phencord_sigscan::ScanReport| r.plugin_hooks.as_mut().unwrap().client.streamer_set_rva = None)
            as fn(&mut phencord_sigscan::ScanReport),
        |r| r.plugin_hooks.as_mut().unwrap().client.streamer_get_rva = None,
        |r| r.plugin_hooks.as_mut().unwrap().client.voice_tick_rva = None,
    ] {
        let mut partial = report.clone();
        drop_one(&mut partial);
        set_runtime_scan(&partial);
        assert!(plugin_support("streamerModeOnStream").is_unavailable_on_platform());
    }
    set_runtime_scan(&report);
    assert_eq!(plugin_support("streamerModeOnStream"), PluginSupport::Native);
}

#[test]
fn no_middle_click_paste_stays_hidden_unavailable_and_inert_everywhere() {
    let _env = TestEnvGuard::acquire();
    let spec = find_spec("noMiddleClickPaste").expect("spec must exist");
    assert!(spec.hidden, "noMiddleClickPaste must remain hidden");
    assert!(!NOT_YET_WORKING_IDS.contains(&spec.id));
    assert!(!UNSUPPORTED_ON_PHOENIX_IDS.contains(&spec.id));
    assert!(!BUILT_INTO_DISCORD_IDS.contains(&spec.id));
    assert!(plugin_support(spec.id).is_unavailable_on_platform());

    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.plugins.insert("noMiddleClickPaste".to_owned(), true);
    init_at_boot(&cfg);
    assert!(!is_active("noMiddleClickPaste"));
    assert!(!is_no_middle_click_paste_active());
}

#[test]
fn non_native_plugins_never_activate_request_hooks_or_mutate_payloads() {
    let _env = TestEnvGuard::acquire();
    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.fake_nitro.enabled = false;
    fakenitro::apply_config(&cfg.fake_nitro);

    let all_non_native: Vec<&str> = NOT_YET_WORKING_IDS
        .iter()
        .chain(UNSUPPORTED_ON_PHOENIX_IDS.iter())
        .chain(BUILT_INTO_DISCORD_IDS.iter())
        .copied()
        .collect();

    // Enable every NotYetWorking, UnsupportedOnPhoenix, and BuiltIntoDiscord plugin in config,
    // including settings that previously caused rewrites.
    for &id in &all_non_native {
        cfg.plugins.insert(id.to_owned(), true);
    }
    cfg.set_plugin_setting("gifProviderSwitcher", "provider", json!("tenor"));
    cfg.set_plugin_setting("dearrow", "replaceElements", json!("0"));
    cfg.set_plugin_setting("dearrow", "dearrowByDefault", json!(true));
    cfg.set_plugin_setting("silentMessageToggle", "autoDisable", json!(false));

    init_at_boot(&cfg);
    // Also exercise hot-reload path with every non-Native plugin enabled.
    apply_config(&cfg);

    // 1. Config values stay preserved, yet zero non-Native plugins activate and zero hooks are requested.
    for &id in &all_non_native {
        let spec = find_spec(id).expect("spec must exist");
        assert!(is_enabled(&cfg, spec), "config toggle for {id} must stay saved");
        assert!(
            !is_active(id),
            "non-Native plugin '{id}' must never activate"
        );
    }
    let all_caps = HookCaps(u32::MAX);
    assert!(
        !has_active_cap(all_caps),
        "enabling all non-Native plugins must request zero hook capabilities"
    );

    // 2. Outgoing payloads (commands, petpet, quickMention, masked links, giphy, stickers, greet)
    //    must pass through completely unchanged.
    for content in [
        "/copyemoji <:pepe:123456789012345678>",
        "/emojimd <a:dance:123456789012345678>",
        "/emoteurl <:pepe:123456789012345678>",
        "/stickerurl 987654321098765432",
        "/ris https://example.com/pic.png",
        "/reviewdb 110000000000000002",
        "/translate hello world",
        "/petpet 110000000000000002",
        "/mention 110000000000000002",
        "[click here](https://example.com/path)",
        "look https://giphy.com/search/cats",
        "/gif cats",
        "/sticker 987654321098765432",
        "/greet 110000000000000002",
        "@silent quiet message",
    ] {
        let payload = json!({ "channel_id": "100", "content": content, "flags": 0 });
        let raw = serde_json::to_vec(&payload).unwrap();
        assert!(
            crate::plugin_bus::dispatch_outgoing_json(&raw).is_none(),
            "outgoing payload must stay unchanged when only non-Native plugins are on: {content:?}"
        );
    }

    // 3. Edit payloads must pass through unchanged.
    for edit in [
        "/copyemoji <:pepe:123456789012345678>",
        "/translate hello world",
        "/attach https://example.com/a.png",
        "[click here](https://example.com/path)",
        "look https://giphy.com/search/cats",
    ] {
        assert!(
            crate::plugin_bus::dispatch_edit_content(edit).is_none(),
            "edit payload must stay unchanged: {edit:?}"
        );
    }

    // 4. Incoming payloads (gifProviderSwitcher, dearrow title + thumbnail, replyTimestamp,
    //    alwaysAnimate, superReactionTweaks, revealAllSpoilers) must pass through unchanged.
    note_ready_account(1, 42);
    for incoming in [
        json!({
            "id": "1",
            "content": "https://giphy.com/search/cats",
            "author": { "id": "7", "username": "alice" }
        }),
        json!({
            "id": "2",
            "content": "watch this",
            "author": { "id": "7", "username": "alice" },
            "embeds": [{
                "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "title": "NEVER GONNA GIVE YOU UP (HD)!!!",
                "thumbnail": { "url": "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg" }
            }]
        }),
        json!({
            "id": "3",
            "content": "reply body",
            "author": { "id": "7", "username": "alice" },
            "referenced_message": {
                "id": "1300000000000000000",
                "content": "original",
                "author": { "id": "8", "username": "bob" }
            }
        }),
        json!({
            "id": "4",
            "content": "||spoiler||",
            "author": { "id": "7", "username": "alice", "avatar": "a_12345" },
            "reactions": [{ "burst_count": 5, "count": 5, "emoji": { "name": "🔥" } }]
        }),
    ] {
        let raw = serde_json::to_vec(&incoming).unwrap();
        assert!(
            crate::plugin_bus::dispatch_incoming_json(&raw).is_none(),
            "incoming payload must stay unchanged: {incoming}"
        );
    }
}
