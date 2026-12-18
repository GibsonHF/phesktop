//! Integration tests for the `viewRaw` plugin on top of `plugins::api::actions`.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests::{EnvGuard, ACTIONS_TEST_LOCK};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, Ui, UiAction, UiTarget};

use super::view_raw::{
    apply_hover_bar_insert, cached_raw_message, has_cached_raw_message, hover_button,
    ViewRawPlugin, COPY_RAW, HOVER_BAR, RAW_CACHE_TEST_LOCK,
};

#[test]
fn view_raw_shows_hover_button_only_for_cached_messages_and_inserts_before_more() {
    let _cache_lock = RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    let plugin = ViewRawPlugin;
    let spec = plugin.spec();
    assert!(spec.capabilities.contains(HookCaps::UI));
    assert!(spec.capabilities.contains(HookCaps::INCOMING_MESSAGE));
    assert_eq!(plugin.ui_targets(), &[HOVER_BAR]);

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(spec, &cfg);
    plugin.on_disable(&ctx);

    let cached_id = 140_000_000_000_000_101u64;
    let uncached_id = 140_000_000_000_000_102u64;

    // Uncached message must NOT show the hover button.
    assert!(!has_cached_raw_message(uncached_id));
    assert_eq!(hover_button(uncached_id, true), None);
    let mut inserted_uncached = false;
    apply_hover_bar_insert(HOVER_BAR, Some(uncached_id), 4, &ctx, |_, _| {
        inserted_uncached = true;
    });
    assert!(!inserted_uncached, "must not insert hover button for uncached message");

    // Once cached, button appears and inserts right before the last (More) button.
    let mut msg = json!({ "id": cached_id.to_string(), "content": "cached msg" });
    assert!(!plugin.on_incoming_message(&mut msg, &ctx));
    assert!(has_cached_raw_message(cached_id));

    let expected_btn = Ui::icon_button(
        "AngleBrackets",
        "Copy Raw JSON",
        UiAction::new(COPY_RAW, cached_id),
    );
    assert_eq!(hover_button(cached_id, true), Some(expected_btn.clone()));
    assert_eq!(hover_button(cached_id, false), None);

    let mut inserted: Option<(usize, Ui)> = None;
    apply_hover_bar_insert(HOVER_BAR, Some(cached_id), 4, &ctx, |idx, ui| {
        inserted = Some((idx, ui.clone()));
    });
    assert_eq!(inserted, Some((3, expected_btn)));

    // Non-hover-bar target is ignored.
    let mut wrong_target = false;
    apply_hover_bar_insert(UiTarget::Id("other"), Some(cached_id), 4, &ctx, |_, _| {
        wrong_target = true;
    });
    assert!(!wrong_target);

    plugin.on_disable(&ctx);
}

#[test]
fn view_raw_click_uses_live_settings_and_shows_vencord_copied_toast() {
    let _cache_lock = RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _lock = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();

    let plugin = ViewRawPlugin;
    // Capture while `stripSensitiveData=false` and `sortKeys=false` to prove click uses LIVE
    // settings instead of capture-time settings.
    let mut capture_cfg = PhencordConfig::default();
    capture_cfg.set_plugin_setting("viewRaw", "sortKeys", json!(false));
    capture_cfg.set_plugin_setting("viewRaw", "stripSensitiveData", json!(false));
    let capture_ctx = PluginContext::new(plugin.spec(), &capture_cfg);
    plugin.on_disable(&capture_ctx);

    let msg_id = 140_000_000_000_000_242u64;
    let mut msg = json!({
        "id": msg_id.to_string(),
        "content": "hello raw world",
        "author": { "id": "110000000000000002", "email": "leak@example.com" },
        "channel_id": "130000000000000002"
    });
    assert!(!plugin.on_incoming_message(&mut msg, &capture_ctx));

    // Updated payload for the same id replaces the older cached copy cleanly.
    let mut edited = json!({
        "id": msg_id.to_string(),
        "content": "hello edited raw",
        "author": { "id": "110000000000000002", "token": "secret-token" },
        "channel_id": "130000000000000002"
    });
    assert!(!plugin.on_incoming_message(&mut edited, &capture_ctx));

    // Click with `stripSensitiveData=true` and `sortKeys=true`.
    let mut click_cfg = PhencordConfig::default();
    click_cfg.set_plugin_setting("viewRaw", "sortKeys", json!(true));
    click_cfg.set_plugin_setting("viewRaw", "stripSensitiveData", json!(true));
    let click_ctx = PluginContext::new(plugin.spec(), &click_cfg);

    plugin.on_ui_action(UiAction::new(COPY_RAW, msg_id), &click_ctx);
    env.drain();

    let calls = env.take_calls();
    assert_eq!(calls.len(), 2, "expected copy_text + toast, got {calls:?}");
    assert_eq!(calls[0].0, "copy_text");
    assert!(calls[0].1.contains("hello edited raw"));
    assert!(!calls[0].1.contains("secret-token"));
    assert!(!calls[0].1.contains("leak@example.com"));
    let pos_author = calls[0].1.find("\"author\"").expect("author");
    let pos_channel = calls[0].1.find("\"channel_id\"").expect("channel_id");
    let pos_content = calls[0].1.find("\"content\"").expect("content");
    assert!(pos_author < pos_channel && pos_channel < pos_content);

    assert_eq!(calls[1].0, "toast");
    assert_eq!(calls[1].1, "1:Copied to clipboard!");

    // Click while `showRawMessage=false` must do nothing.
    let mut off_cfg = PhencordConfig::default();
    off_cfg.set_plugin_setting("viewRaw", "showRawMessage", json!(false));
    let off_ctx = PluginContext::new(plugin.spec(), &off_cfg);
    plugin.on_ui_action(UiAction::new(COPY_RAW, msg_id), &off_ctx);
    env.drain();
    assert!(
        env.take_calls().is_empty(),
        "click must be ignored when showRawMessage is false"
    );

    plugin.on_disable(&click_ctx);
    assert!(cached_raw_message(&msg_id.to_string()).is_none());
}

#[test]
fn view_raw_cache_enforces_256_cap_and_deduplicates_edits() {
    let _cache_lock = RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    let plugin = ViewRawPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);

    let base = 140_000_000_000_001_000u64;
    for i in 0..256u64 {
        let mut msg = json!({ "id": (base + i).to_string(), "content": format!("m{i}") });
        assert!(!plugin.on_incoming_message(&mut msg, &ctx));
    }
    assert!(has_cached_raw_message(base));
    assert!(has_cached_raw_message(base + 255));

    // Re-delivering an existing id deduplicates without evicting the oldest entry.
    let mut dup = json!({ "id": (base + 10).to_string(), "content": "edited-10" });
    assert!(!plugin.on_incoming_message(&mut dup, &ctx));
    assert!(
        has_cached_raw_message(base),
        "dedup of existing id must not evict oldest entry"
    );
    assert!(cached_raw_message(&(base + 10).to_string())
        .unwrap()
        .contains("edited-10"));

    // The 257th distinct id evicts the oldest entry (base), pinning the 256 cap.
    let mut overflow = json!({ "id": (base + 256).to_string(), "content": "m256" });
    assert!(!plugin.on_incoming_message(&mut overflow, &ctx));
    assert!(
        !has_cached_raw_message(base),
        "257th distinct entry must evict oldest entry (cap 256)"
    );
    assert!(has_cached_raw_message(base + 1));
    assert!(has_cached_raw_message(base + 256));

    plugin.on_disable(&ctx);
}

#[test]
fn view_raw_click_on_uncached_message_toasts_error_without_copying() {
    let _cache_lock = RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _lock = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();

    let plugin = ViewRawPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);

    plugin.on_ui_action(UiAction::new(COPY_RAW, 999_000_000_000_000_991), &ctx);
    env.drain();

    let calls = env.take_calls();
    assert_eq!(calls.len(), 1, "must not copy uncached message: {calls:?}");
    assert_eq!(calls[0].0, "toast");
    assert!(calls[0].1.starts_with("2:"), "expected Error toast: {calls:?}");
}
