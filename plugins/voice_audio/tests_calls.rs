use std::collections::HashSet;
use std::time::{Duration, Instant};

use phencord_common::PhencordConfig;
use serde_json::json;

use super::*;
use crate::plugins::api::{ALL_PLUGIN_TAGS, NativePlugin, PluginContext};

pub(super) fn find_plugin(id: &str) -> Box<dyn NativePlugin> {
    plugins()
        .into_iter()
        .find(|p| p.spec().id == id)
        .unwrap_or_else(|| panic!("missing plugin {id}"))
}

#[test]
fn voice_audio_batch_has_all_13_unique_plugins_and_valid_specs() {
    let all = plugins();
    assert_eq!(all.len(), 13);

    let expected_ids: HashSet<&str> = [
        "biggerStreamPreview",
        "callTimer",
        "disableCallIdle",
        "notificationVolume",
        "pictureInPicture",
        "secretRingTone",
        "streamerModeOnStream",
        "userVoiceShow",
        "vcNarrator",
        "vcDoubleClick",
        "voiceDownload",
        "voiceMessages",
        "volumeBooster",
    ]
    .into_iter()
    .collect();

    let mut seen = HashSet::new();
    for p in &all {
        let spec = p.spec();
        assert!(seen.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(
            !spec.default_enabled,
            "plugin {} must have default_enabled = false",
            spec.id
        );
        assert!(!spec.required);
        assert!(!spec.hidden);
        assert!(!spec.name.is_empty());
        assert!(!spec.description.is_empty());
        assert!(!spec.authors.is_empty());
        for tag in spec.tags {
            assert!(
                ALL_PLUGIN_TAGS.contains(tag),
                "plugin {} has unknown tag {tag}",
                spec.id
            );
        }
    }
    assert_eq!(seen, expected_ids);

    // Spot-check exact setting counts and dependencies from voice_audio.json.
    assert_eq!(find_plugin("callTimer").spec().settings.len(), 2);
    assert_eq!(find_plugin("vcNarrator").spec().settings.len(), 12);
    assert_eq!(find_plugin("userVoiceShow").spec().settings.len(), 2);
    assert_eq!(
        find_plugin("userVoiceShow").spec().dependencies,
        &["_api/memberListDecorators", "_api/messageDecorations"]
    );
    assert_eq!(find_plugin("voiceMessages").spec().settings.len(), 2);
    assert_eq!(find_plugin("volumeBooster").spec().settings.len(), 1);
    assert_eq!(find_plugin("notificationVolume").spec().settings.len(), 1);
    assert_eq!(find_plugin("pictureInPicture").spec().settings.len(), 1);
    assert_eq!(find_plugin("secretRingTone").spec().settings.len(), 1);
}

#[test]
fn call_timer_formats_stopwatch_and_human_and_respects_track_self() {
    // Stopwatch & human formatting across zero, seconds, minutes, hours, and multi-day spans.
    assert_eq!(
        format_call_duration(Duration::ZERO, CallTimerFormat::Stopwatch),
        "00:00"
    );
    assert_eq!(
        format_call_duration(Duration::ZERO, CallTimerFormat::Human),
        "0s"
    );

    let one_two_three = Duration::from_secs(3_600 + 2 * 60 + 3);
    assert_eq!(
        format_call_duration(one_two_three, CallTimerFormat::Stopwatch),
        "01:02:03"
    );
    assert_eq!(
        format_call_duration(one_two_three, CallTimerFormat::Human),
        "1h 2m 3s"
    );

    let multi_day = Duration::from_secs(30 * 86_400 + 23 * 3_600 + 42);
    assert_eq!(
        format_call_duration(multi_day, CallTimerFormat::Stopwatch),
        "30d 23:00:42"
    );
    assert_eq!(
        format_call_duration(multi_day, CallTimerFormat::Human),
        "30d 23h 0m 42s"
    );

    // Tracker with `format = "human"` and `trackSelf = false`.
    let plugin = find_plugin("callTimer");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("callTimer", "format", json!("human"));
    cfg.set_plugin_setting("callTimer", "showInHoverCard", json!(false));
    cfg.set_plugin_setting("callTimer", "trackSelf", json!(false));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let parsed_cfg = CallTimerConfig::from_ctx(&ctx);
    assert_eq!(parsed_cfg.format, CallTimerFormat::Human);
    assert!(!parsed_cfg.show_in_hover_card);
    assert!(!parsed_cfg.track_self);

    let mut tracker = CallTimerTracker::new();
    tracker.set_enabled(true, parsed_cfg);
    let t0 = Instant::now();
    // Self call ignored when trackSelf == false.
    assert!(!tracker.start_call_at("vc-1", true, t0));
    assert_eq!(tracker.format_active_at(t0 + Duration::from_secs(10)), None);

    // Non-self call still tracked and formatted in human format.
    assert!(tracker.start_call_at("vc-1", false, t0));
    assert_eq!(
        tracker.format_active_at(t0 + one_two_three).as_deref(),
        Some("1h 2m 3s")
    );

    // Hover card suppressed when showInHoverCard == false.
    tracker.record_user_join_at("u-42", t0);
    assert_eq!(
        tracker.format_user_hover_at("u-42", t0 + Duration::from_secs(65)),
        None
    );

    // Re-enable showInHoverCard and stopwatch format.
    tracker.set_enabled(
        true,
        CallTimerConfig {
            format: CallTimerFormat::Stopwatch,
            show_in_hover_card: true,
            track_self: true,
        },
    );
    assert_eq!(
        tracker
            .format_user_hover_at("u-42", t0 + Duration::from_secs(65))
            .as_deref(),
        Some("01:05")
    );
    assert!(tracker.start_call_at("vc-2", true, t0));
    assert_eq!(
        tracker.format_active_at(t0 + one_two_three).as_deref(),
        Some("01:02:03")
    );
    assert_eq!(tracker.end_call_at(t0 + one_two_three), Some(one_two_three));
    assert_eq!(tracker.format_active_at(t0 + one_two_three), None);
}

#[test]
fn vc_narrator_expands_all_placeholders_and_honors_latin_only_and_settings() {
    let plugin = find_plugin("vcNarrator");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("vcNarrator", "voice", json!("Samantha"));
    cfg.set_plugin_setting("vcNarrator", "volume", json!(0.75));
    cfg.set_plugin_setting("vcNarrator", "rate", json!(1.5));
    cfg.set_plugin_setting("vcNarrator", "sayOwnName", json!(false));
    cfg.set_plugin_setting("vcNarrator", "latinOnly", json!(true));
    cfg.set_plugin_setting(
        "vcNarrator",
        "moveMessage",
        json!("{{NICKNAME}} ({{DISPLAY_NAME}} / {{USER}}) hopped into {{CHANNEL}}"),
    );

    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let ncfg = VcNarratorConfig::from_ctx(&ctx);
    assert_eq!(ncfg.voice.as_deref(), Some("Samantha"));
    assert!((ncfg.volume - 0.75).abs() < 1e-6);
    assert!((ncfg.rate - 1.5).abs() < 1e-6);

    // Non-Latin glyphs (Cyrillic, CJK, emoji, stars) are stripped while accented Latin stays.
    let utt = format_narrator_announcement(
        &ncfg,
        NarratorEvent::Move,
        NarratorIdentity {
            username: "★alice_dev🔥",
            display_name: Some("Привет Café"),
            nickname: Some("日本語 Alice"),
            channel_name: "🎮 General 音声",
            is_self: false,
        },
    );
    let Some(utt) = utt else {
        panic!("expected narrator utterance");
    };
    assert_eq!(utt.text, "Alice (Café / alice_dev) hopped into General");
    assert_eq!(utt.voice.as_deref(), Some("Samantha"));
    assert!((utt.volume - 0.75).abs() < 1e-6);
    assert!((utt.rate - 1.5).abs() < 1e-6);

    // Self mute with sayOwnName=false omits user name cleanly.
    let self_mute = format_narrator_announcement(
        &ncfg,
        NarratorEvent::Mute,
        NarratorIdentity {
            username: "alice",
            display_name: Some("Alice"),
            nickname: None,
            channel_name: "General",
            is_self: true,
        },
    );
    assert_eq!(self_mute.map(|u| u.text).as_deref(), Some("muted"));

    // Self deafen with sayOwnName=true includes own name.
    cfg.set_plugin_setting("vcNarrator", "sayOwnName", json!(true));
    cfg.set_plugin_setting("vcNarrator", "latinOnly", json!(false));
    let ctx2 = PluginContext::new(plugin.spec(), &cfg);
    let ncfg2 = VcNarratorConfig::from_ctx(&ctx2);
    let self_deaf = format_narrator_announcement(
        &ncfg2,
        NarratorEvent::Deafen,
        NarratorIdentity {
            username: "Алиса",
            display_name: None,
            nickname: None,
            channel_name: "General",
            is_self: true,
        },
    );
    assert_eq!(self_deaf.map(|u| u.text).as_deref(), Some("Алиса deafened"));

    // Placeholder injection safety: username containing "{{CHANNEL}}" is NOT expanded again.
    let injected = format_narrator_announcement(
        &ncfg2,
        NarratorEvent::Join,
        NarratorIdentity {
            username: "{{CHANNEL}}",
            display_name: None,
            nickname: None,
            channel_name: "Secret",
            is_self: false,
        },
    );
    assert_eq!(injected.map(|u| u.text).as_deref(), Some("{{CHANNEL}} joined"));
}

#[test]
fn volume_booster_computes_gain_and_css_slider_scale() {
    assert!((boosted_max_volume_percent(1.0) - 200.0).abs() < 1e-6);
    assert!((boosted_max_volume_percent(2.0) - 400.0).abs() < 1e-6);
    assert!((boosted_max_volume_percent(5.0) - 1000.0).abs() < 1e-6);
    // Out-of-range multipliers clamp cleanly into 1..=5.
    assert!((boosted_max_volume_percent(99.0) - 1000.0).abs() < 1e-6);
    assert!((boosted_max_volume_percent(0.0) - 200.0).abs() < 1e-6);
    assert!((boosted_max_gain_factor(5.0) - 10.0).abs() < 1e-6);

    assert!((compute_boosted_gain(750.0, 5.0) - 7.5).abs() < 1e-6);
    assert!((compute_boosted_gain(1500.0, 5.0) - 10.0).abs() < 1e-6);
    assert!((compute_boosted_gain(350.0, 1.0) - 2.0).abs() < 1e-6);
    assert!((compute_boosted_gain(f64::NAN, 3.0) - 0.0).abs() < 1e-6);

    let plugin = find_plugin("volumeBooster");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("volumeBooster", "multiplier", json!(5.0));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let css = plugin
        .dynamic_css(&ctx)
        .unwrap_or_else(|| panic!("expected volumeBooster CSS"));
    assert!(css.contains("--phencord-volume-booster-max-percent: 1000"));
    assert!(css.contains("--phencord-volume-booster-max-gain: 10.00"));
    assert!(css.contains("--phencord-volume-slider-scale: 5.00"));
}

#[test]
fn vc_narrator_and_user_voice_show_ingest_ready_voice_states_and_classify_self_move() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let cfg = PhencordConfig::default();
    let ready = json!({
        "guilds": [{
            "id": "g-voice-1",
            "channels": [
                { "id": "vc-1", "name": "Lobby" },
                { "id": "vc-2", "name": "Gaming" }
            ],
            "voice_states": [
                { "user_id": "u-voice-1", "channel_id": "vc-1", "self_mute": false, "self_deaf": false }
            ]
        }]
    });

    // VcNarrator seeds tracked voice states from READY.guilds[*].voice_states.
    let narrator = find_plugin("vcNarrator");
    let narrator_ctx = PluginContext::new(narrator.spec(), &cfg);
    narrator.on_enable(&narrator_ctx);
    narrator.on_gateway_event("READY", &ready, &narrator_ctx);
    let seeded = super::narrator::tracked_voice_state_for_test("u-voice-1")
        .expect("READY should seed narrator voice states");
    assert_eq!(seeded.channel_id.as_deref(), Some("vc-1"));
    narrator.on_disable(&narrator_ctx);

    // Self moving between two voice channels classifies as NarratorEvent::Move (not Join).
    let prev = super::narrator::TrackedVoiceState {
        channel_id: Some("vc-1".to_owned()),
        self_mute: false,
        self_deaf: false,
    };
    let next = super::narrator::TrackedVoiceState {
        channel_id: Some("vc-2".to_owned()),
        self_mute: false,
        self_deaf: false,
    };
    assert_eq!(
        super::narrator::classify_voice_state_transition(true, &prev, &next, Some("vc-1")),
        Some(NarratorEvent::Move)
    );
    assert_eq!(
        super::narrator::classify_voice_state_transition(false, &prev, &next, Some("vc-1")),
        Some(NarratorEvent::Leave)
    );
    assert_eq!(
        super::narrator::classify_voice_state_transition(false, &prev, &next, Some("vc-2")),
        Some(NarratorEvent::Join)
    );
}

#[test]
fn vc_narrator_knows_who_was_in_voice_before_start_and_ignores_my_other_devices() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = find_plugin("vcNarrator");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);
    plugin.on_enable(&ctx);
    crate::plugins::api::set_current_user_id(42);
    let channel =
        |uid: &str| super::narrator::tracked_voice_state_for_test(uid).and_then(|s| s.channel_id);

    plugin.on_gateway_event(
        "READY",
        &json!({ "user": { "id": "42" }, "session_id": "here", "guilds": [] }),
        &ctx,
    );
    plugin.on_gateway_event(
        "READY_SUPPLEMENTAL",
        &json!({ "guilds": [{ "id": "1", "voice_states": [
            { "user_id": "7", "channel_id": "11", "session_id": "x" },
            { "user_id": "42", "channel_id": "11", "session_id": "phone" }
        ] }] }),
        &ctx,
    );
    assert_eq!(channel("7").as_deref(), Some("11"));
    // My account sits in voice on my phone: that is not this client's call.
    assert_eq!(channel("42"), None);

    plugin.on_gateway_event(
        "VOICE_STATE_UPDATE_BATCH",
        &json!({ "voice_states": [{ "user_id": "8", "channel_id": "12" }] }),
        &ctx,
    );
    assert_eq!(channel("8").as_deref(), Some("12"));
    plugin.on_gateway_event(
        "VOICE_STATE_UPDATE",
        &json!({ "user_id": "42", "channel_id": "11", "session_id": "here" }),
        &ctx,
    );
    assert_eq!(channel("42").as_deref(), Some("11"));

    crate::plugins::api::clear_current_user_id_for_tests();
    plugin.on_disable(&ctx);
}

#[test]
fn vc_narrator_latin_only_falls_back_to_the_login_for_names_without_latin_letters() {
    let plugin = find_plugin("vcNarrator");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("vcNarrator", "latinOnly", json!(true));
    cfg.set_plugin_setting(
        "vcNarrator",
        "moveMessage",
        json!("{{NICKNAME}} ({{DISPLAY_NAME}}) moved"),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let utt = format_narrator_announcement(
        &VcNarratorConfig::from_ctx(&ctx),
        NarratorEvent::Move,
        NarratorIdentity {
            username: "alice_dev",
            display_name: Some("Алиса"),
            nickname: Some("日本語"),
            channel_name: "General",
            is_self: false,
        },
    );
    assert_eq!(
        utt.map(|u| u.text).as_deref(),
        Some("alice_dev (alice_dev) moved")
    );
}

#[test]
fn voice_channel_names_are_read_from_partial_ready_guilds_too() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    super::shared::record_gateway_channel_names(
        "READY",
        &json!({ "guilds": [{ "id": "1", "data_mode": "partial",
            "partial_updates": { "channels": [{ "id": "771", "name": "Partial Voice" }] } }] }),
    );
    assert_eq!(
        super::shared::lookup_channel_name("771").as_deref(),
        Some("Partial Voice")
    );
}
