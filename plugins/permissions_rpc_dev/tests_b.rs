//! Unit tests for `permissions_rpc_dev` (part B: music RPC, Spotify, activities, React errors, end-to-end helpers, security hardening).

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::PluginContext;

use super::tests_a::find_plugin;
use super::*;

#[test]
fn music_rich_presence_and_spotify_share_commands_work() {
    let list = plugins();
    let mrp = find_plugin(&list, "musicRichPresence");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("musicRichPresence", "scrobblerBackend", json!("listenbrainz"));
    cfg.set_plugin_setting("musicRichPresence", "username", json!("phencord_user"));
    cfg.set_plugin_setting("musicRichPresence", "shareUsername", json!(true));
    cfg.set_plugin_setting("musicRichPresence", "useListeningStatus", json!(true));
    cfg.set_plugin_setting("musicRichPresence", "nameFormat", json!("artist-first"));
    cfg.set_plugin_setting("musicRichPresence", "hideWithSpotify", json!(true));
    let ctx = PluginContext::new(mrp.spec(), &cfg);

    let track = MusicTrackInfo {
        title: "Resonance".to_owned(),
        artist: "HOME".to_owned(),
        album: "Odyssey".to_owned(),
        track_url: Some("https://listenbrainz.org/track/abc".to_owned()),
        artist_url: None,
        album_art_url: None,
        service_name: Some("ListenBrainz".to_owned()),
    };

    // Hidden when Spotify is active and hideWithSpotify = true.
    assert!(build_music_rich_presence(&track, true, false, &ctx).is_none());

    let act = build_music_rich_presence(&track, false, false, &ctx).expect("activity");
    assert_eq!(act["type"], 2);
    assert_eq!(act["name"], "HOME - Resonance");
    // The shared Last.fm application has no ListenBrainz logo, a missing cover is the placeholder.
    assert_eq!(act["assets"]["large_image"], "placeholder");
    assert_eq!(act["buttons"][0], "View ListenBrainz Profile");

    // SpotifyShareCommands outgoing expansion.
    let share = find_plugin(&list, "spotifyShareCommands");
    let share_cfg = PhencordConfig::default();
    let share_ctx = PluginContext::new(share.spec(), &share_cfg);
    let mut msg = json!({ "content": "/track 4cOdK2wGLETKBW3PvgPWqT" });
    assert!(share.on_outgoing_message(&mut msg, &share_ctx));
    assert_eq!(
        msg["content"],
        "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT"
    );
}

#[test]
fn ignore_activities_and_react_error_decoder_work() {
    let list = plugins();
    let ia = find_plugin(&list, "ignoreActivities");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("ignoreActivities", "ignoreListening", json!(true));
    cfg.set_plugin_setting("ignoreActivities", "listMode", json!("1")); // Blacklist
    cfg.set_plugin_setting("ignoreActivities", "idsList", json!("bad_app_id"));
    let ctx = PluginContext::new(ia.spec(), &cfg);

    let acts = vec![
        json!({ "type": 2, "name": "Spotify", "application_id": "sp" }),
        json!({ "type": 0, "name": "Hidden Game", "application_id": "bad_app_id" }),
        json!({ "type": 0, "name": "Allowed Game", "application_id": "good_app_id" }),
    ];
    let kept = filter_activities(&acts, &ctx);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["name"], "Allowed Game");

    let decoded = decode_minified_react_error(
        "Error: Minified React error #130; visit https://reactjs.org/docs/error-decoder.html?invariant=130&args[]=undefined&args[]=",
    )
    .expect("decoded React error #130");
    assert!(decoded.contains("Element type is invalid"));
    assert!(decoded.contains("undefined"));
}

#[test]
fn roles_presence_spotify_and_dev_helpers_work_end_to_end() {
    let list = plugins();
    let mut cfg = PhencordConfig::default();

    // AlwaysExpandRoles CSS
    let aer = find_plugin(&list, "alwaysExpandRoles");
    let aer_ctx = PluginContext::new(aer.spec(), &cfg);
    assert!(aer.dynamic_css(&aer_ctx).expect("css").contains("max-height: none"));

    // AutoDNDWhilePlaying transition
    let (next, saved) = resolve_auto_dnd_transition(&["Elden Ring"], "online", None, "dnd");
    assert_eq!(next, "dnd");
    assert_eq!(saved.as_deref(), Some("online"));
    let (restored, saved_after) =
        resolve_auto_dnd_transition(&[], &next, saved.as_deref(), "dnd");
    assert_eq!(restored, "online");
    assert_eq!(saved_after, None);

    // BetterRoleContext (no unwired settings or dead CSS)
    let brc = find_plugin(&list, "betterRoleContext");
    assert!(brc.spec().settings.is_empty());
    assert!(brc.dynamic_css(&PluginContext::new(brc.spec(), &cfg)).is_none());
    let actions =
        build_role_context_actions("123456789012345678", 0xE74C3C, Some("abc_123"), true, "webp");
    assert_eq!(actions.copy_role_color.as_deref(), Some("#e74c3c"));
    assert_eq!(
        actions.view_role_icon_url.as_deref(),
        Some("https://cdn.discordapp.com/role-icons/123456789012345678/abc_123.webp?size=4096")
    );
    assert!(actions.can_edit_role);

    // ConsoleShortcuts
    assert_eq!(
        resolve_console_shortcut("FluxDispatcher").map(|s| s.target),
        Some("Phencord.Flux.Dispatcher")
    );
    assert!(format_console_shortcut_list().contains("shortcutList"));

    // Experiments local bucket overrides
    set_local_experiment_bucket("2026-01_test_exp", 2);
    assert_eq!(get_local_experiment_bucket("2026-01_test_exp"), Some(2));
    clear_local_experiment_buckets();
    assert_eq!(get_local_experiment_bucket("2026-01_test_exp"), None);

    // F8Break
    let f8 = find_plugin(&list, "f8break");
    let f8_ctx = PluginContext::new(f8.spec(), &cfg);
    f8.on_enable(&f8_ctx);
    let prev_count = f8_break_trigger_count();
    assert!(!should_trigger_f8_break("F8", false));
    assert!(should_trigger_f8_break("F8", true));
    assert_eq!(f8_break_trigger_count(), prev_count + 1);
    f8.on_disable(&f8_ctx);
    assert!(!should_trigger_f8_break("F8", true));

    // ForceOwnerCrown & FullSearchContext
    assert!(should_show_owner_crown("10001", "10001", true, true));
    assert!(!should_show_owner_crown("10001", "10001", false, true));
    let search_actions = full_search_context_actions(true, false);
    assert!(search_actions.contains(&"edit-message"));
    assert!(search_actions.contains(&"delete-message"));
    assert!(!search_actions.contains(&"pin-message"));

    // GameActivityToggle
    let g1 = toggle_game_activity();
    let g2 = toggle_game_activity();
    assert_ne!(g1.show_current_game, g2.show_current_game);
    let s1 = toggle_spotify_activity();
    let s2 = toggle_spotify_activity();
    assert_ne!(s1.show_spotify_activity, s2.show_spotify_activity);

    // PauseInvitesForever & PermissionFreeWill
    let paused = build_pause_invites_payload(&["COMMUNITY"], true);
    assert_eq!(paused["features"], json!(["COMMUNITY", "INVITES_DISABLED"]));
    let unpaused = build_pause_invites_payload(&["COMMUNITY", "INVITES_DISABLED"], false);
    assert_eq!(unpaused["features"], json!(["COMMUNITY"]));
    let pfw = find_plugin(&list, "permissionFreeWill");
    let pfw_ctx = PluginContext::new(pfw.spec(), &cfg);
    assert_eq!(
        permission_editor_ui_policy(&pfw_ctx),
        PermissionEditorUiPolicy {
            suppress_lockout_prompt: true,
            suppress_onboarding_prompt: true,
        }
    );

    // ServerInfo
    let info = extract_server_info(&json!({
        "id": "80351110224678912",
        "name": "Phencord Lab",
        "owner_id": "123456789012345678",
        "verification_level": 3,
        "premium_tier": 2,
        "premium_subscription_count": 7,
        "member_count": 420,
        "icon": "a_1234abcd",
        "features": ["COMMUNITY"]
    }))
    .expect("server info");
    assert_eq!(info.verification_level, "High");
    assert!(info.created_at_ms.is_some());
    assert_eq!(
        info.icon_url.as_deref(),
        Some("https://cdn.discordapp.com/icons/80351110224678912/a_1234abcd.gif?size=1024")
    );

    // ShowHiddenChannels & ShowHiddenThings
    let shc = find_plugin(&list, "showHiddenChannels");
    cfg.set_plugin_setting("showHiddenChannels", "channelFilter", json!("2"));
    let shc_ctx = PluginContext::new(shc.spec(), &cfg);
    assert!(!should_show_hidden_channel(0, 5, &shc_ctx)); // text channel excluded
    assert!(!should_show_hidden_channel(2, 0, &shc_ctx)); // empty voice excluded
    assert!(should_show_hidden_channel(2, 3, &shc_ctx)); // occupied voice shown
    assert!(should_show_hidden_channel(13, 1, &shc_ctx)); // occupied stage shown

    let sht = find_plugin(&list, "showHiddenThings");
    let sht_ctx = PluginContext::new(sht.spec(), &cfg);
    assert!(sht_ctx.bool("showTimeouts"));
    assert!(sht_ctx.bool("showInvitesPaused"));
    assert!(sht.dynamic_css(&sht_ctx).is_none());

    // SpotifyCrack and SpotifyShareCommands current-track fallback
    assert_eq!(
        format_spotify_link("track", "4cOdK2wGLETKBW3PvgPWqT", true).as_deref(),
        Some("spotify:track:4cOdK2wGLETKBW3PvgPWqT")
    );

    set_spotify_track_state(Some(SpotifyTrackState {
        track_id: "4cOdK2wGLETKBW3PvgPWqT".to_owned(),
        album_id: "6dVIqQ8qmQ5GBnJ9shOYGE".to_owned(),
        artist_id: "0OdUWJ0sBjDrqHygGUXeCF".to_owned(),
        title: "Song".to_owned(),
        artist: "Band".to_owned(),
        position_ms: 5_000,
        duration_ms: 180_000,
        is_playing: true,
    }));
    let share = find_plugin(&list, "spotifyShareCommands");
    let share_ctx = PluginContext::new(share.spec(), &cfg);
    let mut album_msg = json!({ "content": "/album" });
    assert!(share.on_outgoing_message(&mut album_msg, &share_ctx));
    assert_eq!(
        album_msg["content"],
        "https://open.spotify.com/album/6dVIqQ8qmQ5GBnJ9shOYGE"
    );
    set_spotify_track_state(None);

    let crack = find_plugin(&list, "spotifyCrack");
    let crack_ctx = PluginContext::new(crack.spec(), &cfg);
    assert_eq!(
        spotify_auto_pause_preferences(&crack_ctx),
        SpotifyAutoPausePreferences {
            no_spotify_auto_pause: true,
            keep_spotify_activity_on_idle: false,
        }
    );
}

#[test]
fn security_hardening_urls_masks_rpc_metadata_and_view_raw() {
    // PermissionFlag::mask never shifts >= 64 (returns 0 safely).
    let oob = PermissionFlag {
        bit: 64,
        key: "OUT_OF_RANGE",
        name: "Out of Range",
    };
    assert_eq!(oob.mask(), 0);

    // is_valid_http_url enforces HTTPS, rejects loopback/private IPs and BiDi chars.
    assert!(is_valid_http_url("https://example.com/ok"));
    assert!(!is_valid_http_url("http://example.com/insecure"));
    assert!(!is_valid_http_url("https://127.0.0.1/secret"));
    assert!(!is_valid_http_url("https://10.0.0.1/internal"));
    assert!(!is_valid_http_url("https://192.168.1.1/router"));
    assert!(!is_valid_http_url("https://[::1]/loopback"));
    assert!(!is_valid_http_url("https://localhost/admin"));
    assert!(!is_valid_http_url("https://example.com/\u{202E}spoof"));

    // MusicRichPresence: percent-encodes username, single-pass statusName, strips scrobbler_api/has_api_key.
    let list = plugins();
    let mrp = find_plugin(&list, "musicRichPresence");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("musicRichPresence", "scrobblerBackend", json!("lastfm"));
    cfg.set_plugin_setting("musicRichPresence", "username", json!("a/b?c#d"));
    cfg.set_plugin_setting("musicRichPresence", "shareUsername", json!(true));
    cfg.set_plugin_setting("musicRichPresence", "apiKey", json!("super_secret_key"));
    cfg.set_plugin_setting("musicRichPresence", "statusName", json!("{artist} - {title}"));
    let ctx = PluginContext::new(mrp.spec(), &cfg);
    let track = MusicTrackInfo {
        title: "Song".to_owned(),
        artist: "{title}".to_owned(), // Must NOT be re-expanded into "Song"!
        album: "Alb".to_owned(),
        ..Default::default()
    };
    let act = build_music_rich_presence(&track, false, false, &ctx).expect("activity");
    assert_eq!(act["name"], "{title} - Song");
    assert_eq!(
        act["metadata"]["button_urls"][0],
        "https://www.last.fm/user/a%2Fb%3Fc%23d"
    );
    assert!(act["metadata"].get("scrobbler_api").is_none());
    assert!(act["metadata"].get("has_api_key").is_none());

    // ViewRaw: strips expanded sensitive keys and clears cache on disable.
    let _cache_lock = super::view_raw::RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let vr = find_plugin(&list, "viewRaw");
    let vr_ctx = PluginContext::new(vr.spec(), &cfg);
    let sensitive = json!({
        "id": "msg_sens_1",
        "access_token": "tok1",
        "refresh_token": "tok2",
        "webhook_token": "tok3",
        "authorization": "Bearer xyz",
        "cookie": "sid=1",
        "session_id": "sess",
        "backup_codes": ["111"],
        "totp": "123456",
        "billing": { "card": "4242" },
        "payment": { "iban": "DE00" },
        "content": "public"
    });
    let rendered = inspect_raw_object(RawInspectKind::Message, &sensitive, &vr_ctx)
        .expect("raw message");
    for leak in [
        "tok1", "tok2", "tok3", "Bearer xyz", "sid=1", "sess", "111", "123456", "4242", "DE00",
    ] {
        assert!(!rendered.contains(leak), "leaked sensitive value {leak}");
    }
    assert!(rendered.contains("public"));
    let mut msg = sensitive.clone();
    assert!(!vr.on_incoming_message(&mut msg, &vr_ctx));
    assert!(cached_raw_message("msg_sens_1").is_some());
    vr.on_disable(&vr_ctx);
    assert!(cached_raw_message("msg_sens_1").is_none());
}

#[test]
fn music_rpc_snapshot_reads_spec_keys_and_decouples_hide_with_spotify() {
    let list = plugins();
    let mrp = find_plugin(&list, "musicRichPresence");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "musicRichPresence",
        "scrobblerBackend",
        json!("listenbrainz-compatible"),
    );
    cfg.set_plugin_setting("musicRichPresence", "username", json!("dj_rust"));
    cfg.set_plugin_setting("musicRichPresence", "apiKey", json!("lfm_key"));
    cfg.set_plugin_setting(
        "musicRichPresence",
        "instanceBaseURL",
        json!("https://lb.example.org/"),
    );
    cfg.set_plugin_setting(
        "musicRichPresence",
        "instanceAPIBaseUrl",
        json!("https://api.lb.example.org/1/"),
    );
    cfg.set_plugin_setting("musicRichPresence", "statusName", json!("Vinyl Deck"));
    cfg.set_plugin_setting("musicRichPresence", "useListeningStatus", json!(true));
    cfg.set_plugin_setting("musicRichPresence", "hideWithSpotify", json!(true));
    cfg.set_plugin_setting("musicRichPresence", "nameFormat", json!("song-first"));

    let ctx = PluginContext::new(mrp.spec(), &cfg);
    let snap = super::music_rich_presence::build_music_rpc_snapshot(&ctx);
    assert!(snap.active);
    assert_eq!(snap.backend, "listenbrainz-compatible");
    assert_eq!(snap.username, "dj_rust");
    assert_eq!(snap.api_key, "lfm_key");
    assert_eq!(snap.custom_endpoint, "https://api.lb.example.org");
    assert!(snap.hide_when_paused);
    let settings = snap.settings.as_deref().expect("settings for the activity");
    assert_eq!(
        settings.plugin_setting_str("musicRichPresence", "statusName", ""),
        "Vinyl Deck"
    );

    // Falls back to instanceBaseURL when instanceAPIBaseUrl is blank.
    cfg.set_plugin_setting("musicRichPresence", "instanceAPIBaseUrl", json!(""));
    let snap2 = super::music_rich_presence::build_music_rpc_snapshot(&PluginContext::new(
        mrp.spec(),
        &cfg,
    ));
    assert_eq!(snap2.custom_endpoint, "https://lb.example.org");
}

#[test]
fn ignore_activities_outbound_lists_match_ids_and_names() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let list = plugins();
    let ia = find_plugin(&list, "ignoreActivities");
    let minecraft = Some(123_456_789_012_345_678);

    // Whitelist mode with an application ID shows only that application and Custom Status.
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("ignoreActivities", "listMode", json!("0"));
    cfg.set_plugin_setting("ignoreActivities", "idsList", json!("123456789012345678"));
    cfg.set_plugin_setting("ignoreActivities", "ignoreStreaming", json!(true));
    let ctx = PluginContext::new(ia.spec(), &cfg);
    ia.on_enable(&ctx);
    assert!(!should_filter_outbound_activity(4, "Custom Status", None));
    assert!(!should_filter_outbound_activity(0, "Minecraft", minecraft));
    assert!(should_filter_outbound_activity(0, "Valorant", Some(42)));
    assert!(should_filter_outbound_activity(1, "OBS", None));

    // Name-based Whitelist mode allows listed names (with spaces), blocks unlisted games.
    cfg.set_plugin_setting("ignoreActivities", "idsList", json!("Minecraft, Elden Ring"));
    let ctx_names = PluginContext::new(ia.spec(), &cfg);
    ia.on_settings_changed(&ctx_names);
    assert!(!should_filter_outbound_activity(4, "Custom Status", None));
    assert!(!should_filter_outbound_activity(0, "Minecraft", None));
    assert!(!should_filter_outbound_activity(0, "Elden Ring", None));
    assert!(should_filter_outbound_activity(0, "Ring", None));
    assert!(should_filter_outbound_activity(0, "Valorant", None));

    // Blacklist mode filters matching names only.
    cfg.set_plugin_setting("ignoreActivities", "listMode", json!("1"));
    let ctx_bl = PluginContext::new(ia.spec(), &cfg);
    ia.on_settings_changed(&ctx_bl);
    assert!(should_filter_outbound_activity(0, "Minecraft", None));
    assert!(!should_filter_outbound_activity(0, "Valorant", None));
    assert!(!should_filter_outbound_activity(4, "Custom Status", None));

    ia.on_disable(&ctx_bl);
}

#[test]
fn server_info_reads_gateway_v9_nested_properties() {
    let info = extract_server_info(&json!({
        "id": "80351110224678912",
        "member_count": 900,
        "channels": [{ "id": "1" }, { "id": "2" }],
        "roles": [{ "id": "10" }],
        "emojis": [],
        "properties": {
            "name": "Nested Guild",
            "owner_id": "123456789012345678",
            "verification_level": 4,
            "premium_tier": 3,
            "premium_subscription_count": 14,
            "icon": "deadbeef",
            "banner": "a_cafebabe",
            "features": ["COMMUNITY", "DISCOVERABLE"]
        }
    }))
    .expect("nested gateway v9 server info");
    assert_eq!(info.name, "Nested Guild");
    assert_eq!(info.owner_id.as_deref(), Some("123456789012345678"));
    assert_eq!(info.verification_level, "Highest");
    assert_eq!(info.boost_tier, 3);
    assert_eq!(info.boost_count, 14);
    assert_eq!(info.member_count, 900);
    assert_eq!(info.channel_count, 2);
    assert_eq!(info.role_count, 1);
    assert_eq!(
        info.icon_url.as_deref(),
        Some("https://cdn.discordapp.com/icons/80351110224678912/deadbeef.png?size=1024")
    );
    assert_eq!(
        info.banner_url.as_deref(),
        Some("https://cdn.discordapp.com/banners/80351110224678912/a_cafebabe.gif?size=1024")
    );
    assert_eq!(info.features, vec!["COMMUNITY", "DISCOVERABLE"]);
}
