//! Unit tests for `notifications_state` (part B: XSOverlay, NoTypingAnimation, NoPendingCount, ConsoleJanitor, Typing & NewGuildSettings).

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use phencord_themes::ThemeEngine;
use serde_json::{json, Value};

use crate::plugins::api::{HookCaps, PluginContext};

use super::tests_a::{find_plugin, GLOBAL_TEST_LOCK};
use super::*;

#[test]
fn xsoverlay_builds_udp_and_ws_json_payloads_honoring_all_14_settings() {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("xsOverlay", "preferUDP", json!(true));
    cfg.set_plugin_setting("xsOverlay", "pingColor", json!("#ff00aa"));
    cfg.set_plugin_setting("xsOverlay", "channelPingColor", json!("#00ccff"));
    cfg.set_plugin_setting("xsOverlay", "soundPath", json!("warning"));
    cfg.set_plugin_setting("xsOverlay", "timeout", json!(4.0));
    cfg.set_plugin_setting("xsOverlay", "lengthBasedTimeout", json!(true));
    cfg.set_plugin_setting("xsOverlay", "opacity", json!(0.8));
    cfg.set_plugin_setting("xsOverlay", "volume", json!(0.5));
    let ctx = PluginContext::new(&XSOVERLAY_SPEC, &cfg);

    // Bots filtered by default (`botNotifications: false`).
    let bot_input = XsOverlayInput {
        kind: XsOverlayEventKind::ServerMessage,
        title: "Bot".into(),
        content: "hello".into(),
        is_bot: true,
        icon_base64: None,
    };
    assert!(build_xsoverlay_notification(&bot_input, &ctx).is_none());

    // Real server message builds UDP endpoint and formats mentions + JSON cleanly.
    let input = XsOverlayInput {
        kind: XsOverlayEventKind::ServerMessage,
        title: "Alice (#general)".into(),
        content: "Hey <@123456> check <#789012> and @here".into(),
        is_bot: false,
        icon_base64: Some("iVBORw0KGgo=".into()),
    };
    let (endpoint, payload) =
        build_xsoverlay_notification(&input, &ctx).expect("notification should be built");
    assert_eq!(
        endpoint,
        XsOverlayEndpoint::Udp {
            host: "127.0.0.1",
            port: 42069
        }
    );
    assert_eq!(payload.message_type, 1);
    assert_eq!(payload.audio_path, "warning");
    assert_eq!(payload.source_app, "Phencord");
    assert!(payload.use_base64_icon);
    assert_eq!(payload.icon, "iVBORw0KGgo=");
    assert!((payload.opacity - 0.8).abs() < 1e-5);
    assert!((payload.volume - 0.5).abs() < 1e-5);
    assert!(payload.timeout > 4.0);
    assert!(payload.content.contains("<color=#ff00aa>&lt;@123456&gt;</color>"));
    assert!(payload.content.contains("<color=#00ccff>&lt;#789012&gt;</color>"));
    assert!(payload.content.contains("<color=#ff00aa>@here</color>"));

    // TextMeshPro tag injection is escaped in both title and content.
    let tmp_inject = XsOverlayInput {
        kind: XsOverlayEventKind::DirectMessage,
        title: "<b>Mallory</b>".into(),
        content: "<size=999>boom</size>".into(),
        is_bot: false,
        icon_base64: None,
    };
    let (_, tmp_payload) =
        build_xsoverlay_notification(&tmp_inject, &ctx).expect("escaped notification");
    assert_eq!(tmp_payload.title, "&lt;b&gt;Mallory&lt;/b&gt;");
    assert_eq!(tmp_payload.content, "&lt;size=999&gt;boom&lt;/size&gt;");

    let wire = encode_xsoverlay_udp_json(&payload).expect("valid JSON");
    let parsed: Value = serde_json::from_str(&wire).expect("parseable JSON");
    assert_eq!(parsed["messageType"], json!(1));
    assert_eq!(parsed["sourceApp"], json!("Phencord"));
    assert_eq!(parsed["useBase64Icon"], json!(true));

    // WebSocket mode honors custom port and category toggles.
    cfg.set_plugin_setting("xsOverlay", "preferUDP", json!(false));
    cfg.set_plugin_setting("xsOverlay", "webSocketPort", json!(42123));
    cfg.set_plugin_setting("xsOverlay", "callNotifications", json!(false));
    let ctx_ws = PluginContext::new(&XSOVERLAY_SPEC, &cfg);

    let call_in = XsOverlayInput {
        kind: XsOverlayEventKind::Call,
        title: "Incoming Call".into(),
        content: "Ringing...".into(),
        is_bot: false,
        icon_base64: None,
    };
    assert!(build_xsoverlay_notification(&call_in, &ctx_ws).is_none());

    let dm_in = XsOverlayInput {
        kind: XsOverlayEventKind::DirectMessage,
        title: "Bob".into(),
        content: "hi".into(),
        is_bot: false,
        icon_base64: None,
    };
    let (ws_ep, _) = build_xsoverlay_notification(&dm_in, &ctx_ws).expect("DM allowed");
    assert_eq!(
        ws_ep,
        XsOverlayEndpoint::WebSocket {
            url: "ws://127.0.0.1:42123/?client=Phencord".to_owned()
        }
    );

    // Incoming message hook populates `xsoverlay_last_payload` and handles `global_name: null`.
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = find_plugin("xsOverlay");
    let mut incoming = json!({
        "channel_id": "dm-99",
        "content": "VR ping!",
        "author": { "global_name": null, "username": "Alice", "bot": false }
    });
    assert!(!plugin.on_incoming_message(&mut incoming, &ctx_ws));
    let (_, last) = xsoverlay_last_payload().expect("last payload cached");
    assert_eq!(last.title, "Alice");
    assert_eq!(last.content, "VR ping!");
    plugin.on_disable(&ctx_ws);
    assert!(xsoverlay_last_payload().is_none());
}

#[test]
fn no_typing_animation_injects_css_disabling_bounce_animation() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    ThemeEngine::global().clear_plugin_overrides();

    let plugin = find_plugin("noTypingAnimation");
    assert!(plugin.spec().capabilities.contains(HookCaps::DYNAMIC_THEME));

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let css = plugin
        .dynamic_css(&ctx)
        .expect("noTypingAnimation must emit CSS");
    assert!(css.contains("typingDots"));
    assert!(css.contains("animation: none !important"));

    plugin.on_enable(&ctx);
    assert!(is_typing_animation_disabled());
    assert_eq!(ThemeEngine::global().plugin_override_count(), 1);

    plugin.on_disable(&ctx);
    assert!(!is_typing_animation_disabled());
    assert_eq!(ThemeEngine::global().plugin_override_count(), 0);
}

#[test]
fn no_pending_count_filters_badges_per_setting() {
    let mut cfg = PhencordConfig::default();
    let raw = PendingCounts {
        friend_requests: 5,
        message_requests: 3,
        premium_offers: 2,
    };

    let ctx_all = PluginContext::new(&NO_PENDING_COUNT_SPEC, &cfg);
    let filtered_all = no_pending_count_filter(raw, &ctx_all);
    assert_eq!(filtered_all.total(), 0);

    // Selectively show message requests while keeping friend + nitro hidden.
    cfg.set_plugin_setting("noPendingCount", "hideMessageRequestsCount", json!(false));
    let ctx_partial = PluginContext::new(&NO_PENDING_COUNT_SPEC, &cfg);
    let filtered_partial = no_pending_count_filter(raw, &ctx_partial);
    assert_eq!(filtered_partial.friend_requests, 0);
    assert_eq!(filtered_partial.message_requests, 3);
    assert_eq!(filtered_partial.premium_offers, 0);
    assert_eq!(filtered_partial.total(), 3);

    let plugin = find_plugin("noPendingCount");
    assert!(plugin.dynamic_css(&ctx_partial).is_none());
    assert!(!plugin.ui_text_scopes().is_empty());
}

#[test]
fn console_janitor_filters_spotify_spam_and_respects_whitelist_and_levels() {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("consoleJanitor", "disableLoggers", json!(true));
    cfg.set_plugin_setting("consoleJanitor", "disableSpotifyLogger", json!(true));
    cfg.set_plugin_setting(
        "consoleJanitor",
        "whitelistedLoggers",
        json!("GatewaySocket; Routing/Utils"),
    );
    cfg.set_plugin_setting(
        "consoleJanitor",
        "allowLevel",
        json!({
            "error": true,
            "warn": false,
            "trace": false,
            "log": false,
            "info": false,
            "debug": false
        }),
    );
    let ctx = PluginContext::new(&CONSOLE_JANITOR_SPEC, &cfg);

    // Spotify logger blocked even at Error level.
    assert!(!console_janitor_should_allow(
        "Spotify",
        ConsoleLevel::Error,
        "access_token=secret",
        &ctx
    ));
    // Whitelisted logger allowed at Info level.
    assert!(console_janitor_should_allow(
        "GatewaySocket",
        ConsoleLevel::Info,
        "heartbeat ack",
        &ctx
    ));
    // Non-whitelisted logger blocked at Warn, allowed at Error.
    assert!(!console_janitor_should_allow(
        "VoiceEngine",
        ConsoleLevel::Warn,
        "minor jitter",
        &ctx
    ));
    assert!(console_janitor_should_allow(
        "VoiceEngine",
        ConsoleLevel::Error,
        "fatal codec error",
        &ctx
    ));
    // Known noisy React/locale spam always filtered.
    assert!(!console_janitor_should_allow(
        "GatewaySocket",
        ConsoleLevel::Error,
        "Could not find locale xx-YY",
        &ctx
    ));
    assert!(!console_janitor_should_allow(
        "VoiceEngine",
        ConsoleLevel::Trace,
        "trace msg",
        &ctx
    ));
    assert!(!console_janitor_should_allow(
        "VoiceEngine",
        ConsoleLevel::Log,
        "log msg",
        &ctx
    ));
    assert!(!console_janitor_should_allow(
        "VoiceEngine",
        ConsoleLevel::Debug,
        "debug msg",
        &ctx
    ));

    // Global lifecycle check + suppressed counter.
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = find_plugin("consoleJanitor");
    let before = console_janitor_suppressed_count();
    plugin.on_enable(&ctx);
    assert!(!should_allow_console_log(
        "Spotify",
        ConsoleLevel::Info,
        "token leak"
    ));
    assert!(console_janitor_suppressed_count() > before);
    plugin.on_disable(&ctx);
    assert!(should_allow_console_log(
        "Spotify",
        ConsoleLevel::Info,
        "disabled passes through"
    ));
}

#[test]
fn typing_indicator_and_typing_tweaks_and_new_guild_settings_work() {
    // TypingIndicator filters & CSS
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("typingIndicator", "includeCurrentChannel", json!(false));
    cfg.set_plugin_setting("typingIndicator", "includeBlockedUsers", json!(false));
    cfg.set_plugin_setting("typingIndicator", "indicatorMode", json!("2"));
    let ti_ctx = PluginContext::new(&TYPING_INDICATOR_SPEC, &cfg);

    let typers = vec![
        TypingUserInfo {
            user_id: "1".into(),
            display_name: "Alice".into(),
            avatar_url: Some("https://cdn.discordapp.com/a.png".into()),
            role_color: Some("#5865f2".into()),
            is_blocked: false,
            is_ignored: false,
        },
        TypingUserInfo {
            user_id: "2".into(),
            display_name: "BlockedUser".into(),
            avatar_url: None,
            role_color: None,
            is_blocked: true,
            is_ignored: false,
        },
    ];
    assert!(filter_channel_typers("ch1", Some("ch1"), false, &typers, &ti_ctx).is_empty());
    let visible = filter_channel_typers("ch2", Some("ch1"), false, &typers, &ti_ctx);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].display_name, "Alice");
    assert_eq!(typing_indicator_mode(&ti_ctx), TypingIndicatorMode::Avatars);

    // TypingTweaks formatting & style
    let tt_ctx = PluginContext::new(&TYPING_TWEAKS_SPEC, &cfg);
    let style = format_typing_user_style(&typers[0], &tt_ctx);
    assert_eq!(style.role_color_hex.as_deref(), Some("#5865f2"));
    assert!(style.avatar_url.is_some());

    let four_typers = vec![
        typers[0].clone(),
        TypingUserInfo {
            user_id: "2".into(),
            display_name: "Bob".into(),
            avatar_url: None,
            role_color: None,
            is_blocked: false,
            is_ignored: false,
        },
        TypingUserInfo {
            user_id: "3".into(),
            display_name: "Charlie".into(),
            avatar_url: None,
            role_color: None,
            is_blocked: false,
            is_ignored: false,
        },
        TypingUserInfo {
            user_id: "4".into(),
            display_name: "Dana".into(),
            avatar_url: None,
            role_color: None,
            is_blocked: false,
            is_ignored: false,
        },
    ];
    assert_eq!(
        format_typing_users(&four_typers, &tt_ctx),
        "Alice, Bob, and 2 others are typing..."
    );

    // NewGuildSettings payload
    cfg.set_plugin_setting("newGuildSettings", "messages", json!("1"));
    let ngs_ctx = PluginContext::new(&NEW_GUILD_SETTINGS_SPEC, &cfg);
    let payload = build_new_guild_settings_payload(&ngs_ctx);
    assert_eq!(payload["muted"], json!(true));
    assert_eq!(payload["message_notifications"], json!(1));
    assert_eq!(payload["suppress_everyone"], json!(true));
    assert_eq!(payload["flags"], json!(16384));
}

#[test]
fn xsoverlay_skips_own_and_filtered_messages_and_describes_attachments() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let now_id = |n: u64| {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        (((ms - 1_420_070_400_000) << 22) + n).to_string()
    };
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("xsOverlay", "botNotifications", json!(false));
    let plugin = find_plugin("xsOverlay");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);
    crate::plugins::api::set_current_user_id(42);

    // My own message, identified by the account id.
    let mut own = json!({ "id": now_id(1), "channel_id": "5", "content": "hi",
        "author": { "id": "42", "username": "me" } });
    plugin.on_incoming_message(&mut own, &ctx);
    assert!(xsoverlay_last_payload().is_none());

    // Bot messages filtered by the settings do not use up the burst limit of five.
    for n in 0..8 {
        let mut bot = json!({ "id": now_id(10 + n), "channel_id": "5", "guild_id": "1",
            "content": "beep", "author": { "id": "9", "username": "bot", "bot": true } });
        plugin.on_incoming_message(&mut bot, &ctx);
    }
    assert!(xsoverlay_last_payload().is_none());

    // A message with only an image and a sticker still arrives.
    let mut image = json!({ "id": now_id(30), "channel_id": "5", "content": "",
        "author": { "id": "7", "username": "alice" },
        "attachments": [{ "filename": "cat.png", "content_type": "image/png" }],
        "sticker_items": [{ "id": "1", "name": "wave" }] });
    plugin.on_incoming_message(&mut image, &ctx);
    let (endpoint, last) = xsoverlay_last_payload().expect("image message sent");
    assert_eq!(last.content, "[image: cat.png] [sticker]");
    assert!(matches!(endpoint, XsOverlayEndpoint::WebSocket { .. }));

    crate::plugins::api::clear_current_user_id_for_tests();
    plugin.on_disable(&ctx);
}

#[test]
fn pending_badge_text_is_recognised_only_for_counts() {
    use super::pending_typing_ack::is_count;
    assert!(is_count("3"));
    assert!(is_count(" 99+ "));
    assert!(!is_count(""));
    assert!(!is_count("Friends"));
    assert!(!is_count("3 requests"));
}
