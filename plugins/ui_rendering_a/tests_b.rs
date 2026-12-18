use std::collections::{BTreeMap, BTreeSet};

use phencord_common::PhencordConfig;
use serde_json::{Value, json};

use super::*;
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext};

#[test]
fn better_folders_behavior_settings_drive_the_expanded_set_logic() {
    let mut cfg = PhencordConfig::default();
    let plugin = BetterFoldersPlugin;
    assert_eq!(plugin.spec().settings.len(), 6);
    assert!(plugin.spec().capabilities.contains(HookCaps::CLIENT_GATES));

    cfg.set_plugin_setting("betterFolders", "closeAllFolders", Value::Bool(true));
    cfg.set_plugin_setting("betterFolders", "closeAllHomeButton", Value::Bool(true));
    cfg.set_plugin_setting("betterFolders", "closeOthers", Value::Bool(true));
    cfg.set_plugin_setting("betterFolders", "closeServerFolder", Value::Bool(false));
    cfg.set_plugin_setting("betterFolders", "forceOpen", Value::Bool(true));

    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let s = BetterFoldersSettings::from_ctx(&ctx);
    let mut expanded = BTreeSet::new();
    s.apply_folder_toggle(&mut expanded, 10);
    s.apply_folder_toggle(&mut expanded, 20);
    // closeOthers == true keeps only folder 20 open.
    assert_eq!(expanded, BTreeSet::from([20]));
    // Navigating to a server outside any folder closes all when closeAllFolders == true.
    s.apply_guild_navigation(&mut expanded, None, false);
    assert!(expanded.is_empty());
    // forceOpen opens folder 30 when switching to a guild inside folder 30.
    s.apply_guild_navigation(&mut expanded, Some(30), false);
    assert_eq!(expanded, BTreeSet::from([30]));
    // Clicking home closes all when closeAllHomeButton == true.
    s.apply_guild_navigation(&mut expanded, None, true);
    assert!(expanded.is_empty());
}

#[test]
fn image_zoom_all_seven_settings_drive_css_and_wheel_math() {
    let mut cfg = PhencordConfig::default();
    let plugin = ImageZoomPlugin;
    assert_eq!(plugin.spec().settings.len(), 7);

    cfg.set_plugin_setting("imageZoom", "saveZoomValues", Value::Bool(false));
    cfg.set_plugin_setting("imageZoom", "invertScroll", Value::Bool(false));
    cfg.set_plugin_setting("imageZoom", "nearestNeighbour", Value::Bool(true));
    cfg.set_plugin_setting("imageZoom", "square", Value::Bool(true));
    cfg.set_plugin_setting("imageZoom", "zoom", json!(4.5));
    cfg.set_plugin_setting("imageZoom", "size", json!(250.0));
    cfg.set_plugin_setting("imageZoom", "zoomSpeed", json!(1.5));

    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let css = plugin.dynamic_css(&ctx).expect("ImageZoom CSS");
    assert!(css.contains("width: 250px;"));
    assert!(css.contains("border-radius: 0px;"));
    assert!(css.contains("transform: scale(4.50);"));
    assert!(css.contains("image-rendering: pixelated;"));
    assert!(css.contains("--phencord-iz-zoom-speed: 1.50;"));

    let mut st = ImageZoomState::from_ctx(&ctx);
    st.apply_wheel(1.0, false);
    assert!((st.zoom - 6.0).abs() < f64::EPSILON);
    st.apply_wheel(1.0, true);
    assert!((st.size - 325.0).abs() < f64::EPSILON);
}

#[test]
fn edit_users_applies_nickname_and_avatar_overrides_and_roundtrips_store() {
    let cfg = PhencordConfig::default();
    let plugin = EditUsersPlugin;
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let ov = UserOverride {
        nickname: Some("Captain Phencord".to_owned()),
        avatar: Some("custom_hash_42".to_owned()),
        color: Some("#ff55aa".to_owned()),
        tag: Some("DEV".to_owned()),
    };

    // Store JSON serialization roundtrip.
    let mut map = BTreeMap::new();
    map.insert("777001".to_owned(), ov.clone());
    let serialized = serialize_user_overrides_store(&map);
    let parsed = parse_user_overrides_store(&serialized);
    assert_eq!(parsed.get("777001"), Some(&ov));

    set_user_override("777001", ov, &ctx);
    assert_eq!(
        get_user_override("777001").and_then(|u| u.nickname),
        Some("Captain Phencord".to_owned())
    );

    let mut msg = json!({
        "id": "555",
        "author": {
            "id": "777001",
            "username": "original",
            "global_name": "Original Name",
            "avatar": "old_hash"
        },
        "member": {
            "nick": "Old Nick"
        },
        "mentions": [
            { "id": "777001", "username": "original", "global_name": "Original Name" }
        ]
    });

    assert!(plugin.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg["author"]["global_name"].as_str(), Some("Captain Phencord"));
    assert_eq!(msg["author"]["avatar"].as_str(), Some("custom_hash_42"));
    assert_eq!(msg["member"]["nick"].as_str(), Some("Captain Phencord"));
    assert_eq!(
        msg["mentions"][0]["global_name"].as_str(),
        Some("Captain Phencord")
    );

    let css = plugin.dynamic_css(&ctx).expect("EditUsers CSS");
    assert!(css.contains("[data-author-id=\"777001\"]"));

    remove_user_override("777001", &ctx);
    assert!(get_user_override("777001").is_none());
}

#[test]
fn remaining_ui_plugins_emit_setting_driven_css_and_helpers() {
    let mut cfg = PhencordConfig::default();

    // AccountPanelServerProfile
    cfg.set_plugin_setting(
        "accountPanelServerProfile",
        "prioritizeServerProfile",
        Value::Bool(true),
    );
    let ap = AccountPanelServerProfilePlugin;
    let ap_css = ap
        .dynamic_css(&PluginContext::new(ap.spec(), &cfg))
        .expect("AccountPanelServerProfile CSS");
    assert!(ap_css.contains("--phencord-account-panel-prioritize-server-profile: 1;"));

    // AlwaysAnimate
    let aa = AlwaysAnimatePlugin;
    let mut anim_msg = json!({
        "embeds": [{
            "thumbnail": {
                "url": "https://cdn.discordapp.com/avatars/123/a_deadbeef.webp?size=128"
            }
        }]
    });
    assert!(aa.on_incoming_message(&mut anim_msg, &PluginContext::new(aa.spec(), &cfg)));
    assert_eq!(
        anim_msg["embeds"][0]["thumbnail"]["url"].as_str(),
        Some("https://cdn.discordapp.com/avatars/123/a_deadbeef.gif?size=128")
    );

    // BetterSettings (native motion fade setting only, no dead Electron CSS)
    let bs = BetterSettingsPlugin;
    assert_eq!(bs.spec().settings.len(), 1);
    assert_eq!(bs.spec().settings[0].key, "disableFade");
    assert!(bs.dynamic_css(&PluginContext::new(bs.spec(), &cfg)).is_none());

    // BetterGifPicker & BetterSearch & JumpToTop
    let bgp = BetterGifPickerPlugin;
    assert!(bgp
        .dynamic_css(&PluginContext::new(bgp.spec(), &cfg))
        .expect("BetterGifPicker CSS")
        .contains("favorites"));
    let bsearch = BetterSearchPlugin;
    assert!(bsearch
        .dynamic_css(&PluginContext::new(bsearch.spec(), &cfg))
        .expect("BetterSearch CSS")
        .contains("--phencord-better-search-filter-count: 9;"));
    assert_eq!(
        first_message_jump_path(Some("12345"), "67890"),
        "/channels/12345/67890/0"
    );
    assert_eq!(first_message_jump_path(None, "67890"), "/channels/@me/67890/0");

    // MemberCount
    assert_eq!(
        format_member_count_summary(1234, 56789, Some(12), true),
        "1,234 Online • 56,789 Members • 12 In Voice"
    );

    // MentionAvatars
    cfg.set_plugin_setting("mentionAvatars", "showAtSymbol", Value::Bool(false));
    let ma = MentionAvatarsPlugin;
    let ma_css = ma
        .dynamic_css(&PluginContext::new(ma.spec(), &cfg))
        .expect("MentionAvatars CSS");
    assert!(ma_css.contains("--phencord-mention-show-at: 0;"));
    assert!(ma_css.contains("display: none !important;"));
    let urls = extract_mention_avatar_urls(&json!({
        "mentions": [{ "id": "42", "avatar": "a_999" }]
    }));
    assert_eq!(
        urls,
        vec![(
            "42".to_owned(),
            "https://cdn.discordapp.com/avatars/42/a_999.gif?size=32".to_owned()
        )]
    );
}

#[test]
fn always_animate_preserves_attachments_and_hmac_signed_urls() {
    // `/attachments/` URLs must NEVER be rewritten even if the filename begins with `a_`.
    assert_eq!(
        upgrade_animated_cdn_url(
            "https://cdn.discordapp.com/attachments/111/222/a_clip.png?ex=6600&is=6500&hm=deadbeef"
        ),
        None
    );
    assert_eq!(
        upgrade_animated_cdn_url(
            "https://media.discordapp.net/attachments/111/222/a_clip.webp"
        ),
        None
    );
    // Any URL carrying an `hm=` HMAC signature must NEVER be modified.
    assert_eq!(
        upgrade_animated_cdn_url(
            "https://cdn.discordapp.com/avatars/123/a_deadbeef.webp?ex=1&hm=abcd1234"
        ),
        None
    );
    // Allowed unsigned asset paths ARE upgraded to `.gif`.
    assert_eq!(
        upgrade_animated_cdn_url("https://cdn.discordapp.com/emojis/a_12345.webp?size=96")
            .as_deref(),
        Some("https://cdn.discordapp.com/emojis/a_12345.gif?size=96")
    );

    let aa = AlwaysAnimatePlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(aa.spec(), &cfg);
    let signed_att =
        "https://cdn.discordapp.com/attachments/111/222/a_photo.png?ex=1&is=2&hm=beef";
    let mut msg = json!({
        "attachments": [{
            "id": "1",
            "filename": "a_photo.png",
            "url": signed_att,
            "proxy_url": "https://media.discordapp.net/attachments/111/222/a_photo.png?ex=1&is=2&hm=beef"
        }]
    });
    assert!(!aa.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg["attachments"][0]["url"].as_str(), Some(signed_att));
}

#[test]
fn member_count_takes_voice_from_supplemental_and_online_from_member_list() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = MemberCountPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);
    let row = || {
        live_member_counts_snapshot(true)
            .into_iter()
            .find(|(name, _)| name == "Lab")
            .map(|(_, summary)| summary)
            .expect("guild row")
    };

    plugin.on_gateway_event(
        "READY",
        &json!({ "guilds": [{ "id": "1", "properties": { "name": "Lab" }, "member_count": 100 }] }),
        &ctx,
    );
    plugin.on_gateway_event(
        "READY_SUPPLEMENTAL",
        &json!({ "guilds": [{ "id": "1", "voice_states": [
            { "user_id": "7", "channel_id": "11" },
            { "user_id": "8", "channel_id": "11" }
        ] }] }),
        &ctx,
    );
    assert_eq!(row(), "0 Online \u{2022} 100 Members \u{2022} 2 In Voice");

    plugin.on_gateway_event(
        "GUILD_MEMBER_LIST_UPDATE",
        &json!({ "guild_id": "1", "id": "everyone", "online_count": 37, "member_count": 120 }),
        &ctx,
    );
    // A channel's own list counts only who can see that channel: it sets online, not the total.
    plugin.on_gateway_event(
        "GUILD_MEMBER_LIST_UPDATE",
        &json!({ "guild_id": "1", "id": "2441256", "online_count": 30, "member_count": 50 }),
        &ctx,
    );
    plugin.on_gateway_event(
        "VOICE_STATE_UPDATE_BATCH",
        &json!({ "voice_states": [{ "guild_id": "1", "user_id": "8", "channel_id": null }] }),
        &ctx,
    );
    assert_eq!(row(), "30 Online \u{2022} 120 Members \u{2022} 1 In Voice");
    plugin.on_disable(&ctx);
}
