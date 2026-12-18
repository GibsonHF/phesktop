//! Unit tests for the native composer, picker, reaction, and hover-bar plugins in `chat_input`.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests::{ACTIONS_TEST_LOCK, EnvGuard, pending_jobs_for_tests};
use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, Ui, UiAction, UiColor, UiTarget};

use super::composer_and_links::{
    character_counter_badge, poll_live_composer_count_at, reset_char_counter_for_tests,
};
use super::social_commands::{
    QUICK_MENTION_ACTION, QUICK_MENTION_CACHE_TEST_LOCK, QUICK_MENTION_HOVER_BAR,
    apply_quick_mention_hover_insert, lookup_message_author, quick_mention_hover_button,
};
use super::*;

fn find_plugin(id: &str) -> Box<dyn NativePlugin> {
    plugins()
        .into_iter()
        .find(|p| p.spec().id == id)
        .unwrap_or_else(|| panic!("missing plugin {id}"))
}

#[test]
fn character_counter_renders_badge_tiers_and_tracks_live_composer_text() {
    let _act = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let plugin = find_plugin("characterCounter");
    assert_eq!(plugin.spec().capabilities, HookCaps::UI);
    assert_eq!(plugin.ui_targets(), &[UiTarget::Id("composer-area")]);
    assert!(plugin.ui_text_scopes().is_empty());

    assert_eq!(character_counter_badge(0, true), None);
    assert_eq!(
        character_counter_badge(42, true),
        Some(Ui::Text {
            text: "42 / 2000".to_owned(),
            color: Some(UiColor::Muted),
            size: Some(11.0),
            weight: Some(500.0),
        })
    );
    assert_eq!(
        character_counter_badge(1550, true),
        Some(Ui::Text {
            text: "1550 / 2000".to_owned(),
            color: Some(UiColor::Rgb(0xfaa61a)),
            size: Some(11.0),
            weight: Some(500.0),
        })
    );
    assert_eq!(
        character_counter_badge(1900, true),
        Some(Ui::Text {
            text: "1900 / 2000".to_owned(),
            color: Some(UiColor::Rgb(0xf04747)),
            size: Some(11.0),
            weight: Some(600.0),
        })
    );
    assert_eq!(
        character_counter_badge(2050, false),
        Some(Ui::Text {
            text: "2050 / 2000".to_owned(),
            color: Some(UiColor::Muted),
            size: Some(11.0),
            weight: Some(600.0),
        })
    );

    // Polls exact composer text via `actions::composer_text` with 50 ms throttle & in-flight guard.
    reset_char_counter_for_tests(0);
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    {
        let env = EnvGuard::full();
        env.set_composer_text(Some("helloworldx".to_owned()));
        assert!(poll_live_composer_count_at(100, false));
        // Duplicate poll while in-flight is suppressed even past the throttle window or on force.
        assert!(!poll_live_composer_count_at(500, true));
        assert_eq!(pending_jobs_for_tests(), 1);
        env.drain();
        assert_eq!(last_observed_char_count(), 11);

        // Hover frame inside 50 ms throttle window does not queue another job.
        env.set_composer_text(Some("phencord_mac_arm64_replace+inserted @Ally".to_owned()));
        assert!(!poll_live_composer_count_at(140, false));
        assert_eq!(pending_jobs_for_tests(), 0);

        // Once 50 ms has elapsed, polls full multi-run draft (41 chars) cleanly.
        assert!(poll_live_composer_count_at(150, false));
        env.drain();
        assert_eq!(last_observed_char_count(), 41);

        // Switching to an empty channel (`force = true`) bypasses the 50 ms throttle immediately.
        env.set_composer_text(Some(String::new()));
        assert!(poll_live_composer_count_at(160, true));
        env.drain();
        assert_eq!(last_observed_char_count(), 0);
        assert_eq!(character_counter_badge(last_observed_char_count(), true), None);

        // Missing visible pane (`None`) also clears cleanly back to 0.
        env.set_composer_text(Some("abc".to_owned()));
        assert!(poll_live_composer_count_at(220, false));
        env.drain();
        assert_eq!(last_observed_char_count(), 3);
        env.set_composer_text(None);
        assert!(poll_live_composer_count_at(280, false));
        env.drain();
        assert_eq!(last_observed_char_count(), 0);
    }

    // Without Discord actions ready, polling returns false without leaking the in-flight flag.
    assert!(!poll_live_composer_count_at(500, false));

    plugin.on_disable(&ctx);
    assert_eq!(last_observed_char_count(), 0);
}

#[test]
fn gif_paste_validates_urls_and_inserts_into_composer() {
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _act = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = find_plugin("gifPaste");
    assert_eq!(plugin.spec().capabilities, HookCaps::PICKER_SEND);

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);
    assert!(!is_gif_paste_active());
    plugin.on_enable(&ctx);
    assert!(is_gif_paste_active());

    // Rejects empty, non-HTTP, control-char, and oversized URLs.
    assert!(!handle_gif_picker_url(""));
    assert!(!handle_gif_picker_url("javascript:alert(1)"));
    assert!(!handle_gif_picker_url("https://tenor.com/a\nb"));
    assert!(!handle_gif_picker_url(&format!("https://a.com/{}", "x".repeat(4100))));

    // Accepts valid HTTP/HTTPS GIF links and inserts with focus=true.
    assert!(handle_gif_picker_url("  https://tenor.com/view/cat-123  "));
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![(
            "composer_insert".to_owned(),
            "true:https://tenor.com/view/cat-123 ".to_owned()
        )]
    );

    plugin.on_disable(&ctx);
    assert!(!is_gif_paste_active());
}

#[test]
fn sticker_paste_validates_snowflakes_inserts_marker_and_converts_on_send() {
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _act = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = find_plugin("stickerPaste");
    assert_eq!(
        plugin.spec().capabilities,
        HookCaps::PICKER_SEND.union(HookCaps::OUTGOING_MESSAGE)
    );

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    assert!(is_sticker_paste_active());

    assert_eq!(format_sticker_marker(0), None);
    assert_eq!(format_sticker_marker(12345), None);
    assert!(!handle_sticker_picker_id(999));

    let sticker_id: u64 = 749054660769218631;
    assert!(handle_sticker_picker_id(sticker_id));
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![(
            "composer_insert".to_owned(),
            format!("true:sticker:{sticker_id} ")
        )]
    );

    // Send-side conversion turns inserted marker back into `sticker_ids`.
    let mut payload = json!({ "content": format!("wave sticker:{sticker_id} ") });
    assert!(plugin.on_outgoing_message(&mut payload, &ctx));
    assert_eq!(payload["content"], json!("wave "));
    assert_eq!(payload["sticker_ids"], json!([sticker_id.to_string()]));

    plugin.on_disable(&ctx);
    assert!(!is_sticker_paste_active());
}

#[test]
fn quick_mention_renders_hover_button_invokes_action_and_clears_cache_on_disable() {
    let _cache = QUICK_MENTION_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _act = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();

    let plugin = find_plugin("quickMention");
    assert_eq!(
        plugin.spec().capabilities,
        HookCaps::INCOMING_MESSAGE.union(HookCaps::UI)
    );
    assert_eq!(plugin.ui_targets(), &[QUICK_MENTION_HOVER_BAR]);

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);

    // Incoming message populates bounded cache without mutating JSON.
    let mut incoming = json!({
        "id": "1582313115750498358",
        "channel_id": "130000000000000002",
        "author": { "id": "110000000000000002", "username": "alice" }
    });
    assert!(!plugin.on_incoming_message(&mut incoming, &ctx));
    assert_eq!(
        lookup_message_author(1582313115750498358),
        Some((130000000000000002, 110000000000000002))
    );

    // Hover bar button inserts before `More` (`len - 1`) using native `"At"` icon.
    let mut inserted = None;
    apply_quick_mention_hover_insert(
        QUICK_MENTION_HOVER_BAR,
        Some(1582313115750498358),
        4,
        |idx, btn| inserted = Some((idx, btn.clone())),
    );
    assert_eq!(
        inserted,
        Some((
            3,
            Ui::icon_button(
                "At",
                "Mention",
                UiAction::new(QUICK_MENTION_ACTION, 1582313115750498358),
            )
        ))
    );
    assert_eq!(quick_mention_hover_button(999999), None);

    // Clicking the button invokes `actions::composer_mention(channel, author)`.
    plugin.on_ui_action(
        UiAction::new(QUICK_MENTION_ACTION, 1582313115750498358),
        &ctx,
    );
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![(
            "composer_mention".to_owned(),
            "130000000000000002:<@110000000000000002>".to_owned()
        )]
    );

    // Legacy `/mention` slash command is removed; outgoing text stays untouched.
    let mut outgoing = json!({ "content": "/mention 110000000000000002 hi" });
    assert!(!plugin.on_outgoing_message(&mut outgoing, &ctx));
    assert_eq!(outgoing["content"], json!("/mention 110000000000000002 hi"));

    // Cache clears on disable.
    plugin.on_disable(&ctx);
    assert_eq!(lookup_message_author(1582313115750498358), None);
}

#[test]
fn client_gate_plugins_update_atomic_state_and_bounds_cleanly() {
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // NoMaskedUrlPaste
    let nm = find_plugin("noMaskedUrlPaste");
    assert_eq!(nm.spec().capabilities, HookCaps::CLIENT_GATES);
    let cfg = PhencordConfig::default();
    let nm_ctx = PluginContext::new(nm.spec(), &cfg);
    nm.on_enable(&nm_ctx);
    assert!(is_no_masked_url_paste_active());
    nm.on_disable(&nm_ctx);
    assert!(!is_no_masked_url_paste_active());

    // MoreQuickReactions
    let mqr = find_plugin("moreQuickReactions");
    assert_eq!(mqr.spec().capabilities, HookCaps::CLIENT_GATES);
    assert!(!mqr.spec().requires_restart);
    let mut mqr_cfg = PhencordConfig::default();
    mqr_cfg.set_plugin_setting("moreQuickReactions", "reactionCount", json!(99));
    mqr.on_enable(&PluginContext::new(mqr.spec(), &mqr_cfg));
    assert_eq!(quick_reaction_count_override(), Some(42));
    mqr_cfg.set_plugin_setting("moreQuickReactions", "reactionCount", json!(0));
    mqr.on_settings_changed(&PluginContext::new(mqr.spec(), &mqr_cfg));
    assert_eq!(quick_reaction_count_override(), Some(0));
    mqr.on_disable(&PluginContext::new(mqr.spec(), &mqr_cfg));
    assert_eq!(quick_reaction_count_override(), None);

    // SuperReactionTweaks
    let srt = find_plugin("superReactionTweaks");
    assert_eq!(srt.spec().capabilities, HookCaps::CLIENT_GATES);
    let mut srt_cfg = PhencordConfig::default();
    srt_cfg.set_plugin_setting("superReactionTweaks", "superReactByDefault", json!(true));
    srt_cfg.set_plugin_setting("superReactionTweaks", "unlimitedSuperReactionPlaying", json!(false));
    srt_cfg.set_plugin_setting("superReactionTweaks", "superReactionPlayingLimit", json!(8));
    srt.on_enable(&PluginContext::new(srt.spec(), &srt_cfg));
    assert_eq!(
        super_reaction_config(),
        SuperReactionConfig {
            enabled: true,
            super_react_by_default: true,
            unlimited: false,
            playing_limit: 8,
        }
    );
    assert_eq!(effective_burst_playing_count(7, super_reaction_config()), 0);
    assert_eq!(effective_burst_playing_count(8, super_reaction_config()), usize::MAX);

    srt_cfg.set_plugin_setting("superReactionTweaks", "superReactionPlayingLimit", json!(0));
    srt.on_settings_changed(&PluginContext::new(srt.spec(), &srt_cfg));
    assert_eq!(effective_burst_playing_count(0, super_reaction_config()), usize::MAX);

    srt.on_disable(&PluginContext::new(srt.spec(), &srt_cfg));
    assert!(!super_reaction_config().enabled);
    assert_eq!(effective_burst_playing_count(3, super_reaction_config()), 3);
}
