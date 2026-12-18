//! Unit tests for `message_pipeline` (part A: metadata, text replace, unindent, silent, timestamps, embeds, logger).

use std::collections::HashSet;
use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext};

use super::helpers::{
    DISCORD_EPOCH_MS, MSG_FLAG_SUPPRESS_EMBEDS, MSG_FLAG_SUPPRESS_NOTIFICATIONS,
};
use super::message_logger::{MessageLoggerPlugin, MESSAGE_LOGGER_MAX_EDITS_PER_MSG};
use super::plugins;
use super::silent_and_embeds::SilentMessageTogglePlugin;
use super::unindent::UnindentPlugin;
use super::unsuppress_embeds::UnsuppressEmbedsPlugin;
use super::text_replace::TextReplacePlugin;

pub(super) fn make_snowflake_for_ms(ts_ms: u64) -> String {
    let shifted = ts_ms.saturating_sub(DISCORD_EPOCH_MS) << 22;
    shifted.to_string()
}

#[test]
fn batch_metadata_integrity() {
    let list = plugins();
    assert_eq!(list.len(), 18, "expected exactly 18 message_pipeline plugins");

    let mut ids = HashSet::new();
    for p in &list {
        let spec = p.spec();
        assert!(ids.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(
            !spec.default_enabled,
            "plugin {} must be lazy (default_enabled: false)",
            spec.id
        );
        assert!(!spec.name.is_empty());
        assert!(!spec.description.is_empty());
        assert!(!spec.authors.is_empty());
        assert!(!spec.tags.is_empty());
    }

    for expected in [
        "iLoveSpam",
        "invisibleChat",
        "messageClickActions",
        "messageLatency",
        "messageLinkEmbeds",
        "messageLogger",
        "noBlockedMessages",
        "noUnblockToJump",
        "previewMessage",
        "quickReply",
        "sendTimestamps",
        "silentMessageToggle",
        "textReplace",
        "unindent",
        "unsuppressEmbeds",
        "validReply",
        "validUser",
        "whoReacted",
    ] {
        assert!(ids.contains(expected), "missing plugin id {expected}");
    }

    let mle_spec = list
        .iter()
        .find(|p| p.spec().id == "messageLinkEmbeds")
        .expect("messageLinkEmbeds")
        .spec();
    assert_eq!(
        mle_spec.dependencies,
        &[
            "_api/messageAccessories",
            "_api/messageUpdater",
            "_api/userSettings"
        ]
    );
    let ml_spec = list
        .iter()
        .find(|p| p.spec().id == "messageLogger")
        .expect("messageLogger")
        .spec();
    assert_eq!(ml_spec.dependencies, &["_api/messageUpdater"]);
}

#[test]
fn text_replace_string_and_regex_rules_respect_codeblocks_and_guards() {
    let plugin = TextReplacePlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "textReplace",
        "stringRules",
        Value::String(
            "shrug=>¯\\_(ツ)_/¯\nsecret=>REDACTED||trigger".to_owned(),
        ),
    );
    cfg.set_plugin_setting(
        "textReplace",
        "regexRules",
        Value::String(
            json!([
                {
                    "name": "swap-pair",
                    "find": "/(\\w+):(\\d+)/gi",
                    "replace": "[$2=$1]",
                    "onlyIfIncludes": ""
                },
                {
                    "name": "guarded",
                    "find": "/foo+/gi",
                    "replace": "BAR",
                    "onlyIfIncludes": "allow"
                }
            ])
            .to_string(),
        ),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Without guard word: `secret` and `fooo` must remain untouched; code blocks untouched.
    let mut msg = json!({
        "content": "shrug item:42 secret fooo `shrug item:99` ```\nshrug item:11\n```"
    });
    assert!(plugin.on_outgoing_message(&mut msg, &ctx));
    assert_eq!(
        msg["content"],
        "¯\\_(ツ)_/¯ [42=item] secret fooo `shrug item:99` ```\nshrug item:11\n```"
    );

    // With guard words both guarded string & regex rules fire.
    let mut guarded = json!({ "content": "trigger allow secret foooo `foooo`" });
    assert!(plugin.on_outgoing_message(&mut guarded, &ctx));
    assert_eq!(guarded["content"], "trigger allow REDACTED BAR `foooo`");
}

#[test]
fn unindent_strips_common_leading_indent_on_send_and_edit() {
    let plugin = UnindentPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let raw = "Look:\n```rust\n    fn main() {\n        println!(\"hi\");\n    }\n```\nOutside: `   keep   `";
    let expected = "Look:\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nOutside: `   keep   `";

    let mut msg = json!({ "content": raw });
    assert!(plugin.on_outgoing_message(&mut msg, &ctx));
    assert_eq!(msg["content"], expected);

    // Already unindented returns false.
    assert!(!plugin.on_outgoing_message(&mut msg, &ctx));

    // Edit hook works identically while preserving remaining literal tabs.
    let mut edit = "```py\n\t\tdef f():\n\t\t\treturn 1\n```".to_owned();
    assert!(plugin.on_edit_message(&mut edit, &ctx));
    assert_eq!(edit, "```py\ndef f():\n\treturn 1\n```");
}

#[test]
fn silent_message_toggle_flags_auto_disable_and_channel_reset() {
    let plugin = SilentMessageTogglePlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("silentMessageToggle", "autoDisable", Value::Bool(true));
    cfg.set_plugin_setting("silentMessageToggle", "persistState", Value::Bool(false));
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Must NOT unconditionally arm on enable when persistState is false / not stored armed.
    plugin.on_enable(&ctx);
    assert!(!plugin.is_armed());

    let mut m0 = json!({ "channel_id": "100", "content": "normal ping", "flags": 0 });
    assert!(!plugin.on_outgoing_message(&mut m0, &ctx));
    assert_eq!(m0["flags"].as_u64(), Some(0));
    assert_eq!(m0["content"], "normal ping");

    // Explicit `@silent ` prefix sets SUPPRESS_NOTIFICATIONS and strips literal prefix cleanly.
    let mut m_explicit = json!({ "channel_id": "100", "content": "@silent whisper", "flags": 0 });
    assert!(plugin.on_outgoing_message(&mut m_explicit, &ctx));
    assert_eq!(
        m_explicit["flags"].as_u64(),
        Some(MSG_FLAG_SUPPRESS_NOTIFICATIONS)
    );
    assert_eq!(m_explicit["content"], "whisper");

    // Explicitly armed: sets flag (1 << 12) ONLY without prepending `@silent `, then auto-disarms.
    plugin.set_armed(true, &ctx);
    assert!(plugin.is_armed());
    let mut m1 = json!({ "channel_id": "100", "content": "quiet ping", "flags": 0 });
    assert!(plugin.on_outgoing_message(&mut m1, &ctx));
    assert_eq!(m1["flags"].as_u64(), Some(MSG_FLAG_SUPPRESS_NOTIFICATIONS));
    assert_eq!(m1["content"], "quiet ping");
    assert!(!plugin.is_armed());

    // Second message is NOT silenced because autoDisable disarmed the toggle.
    let mut m2 = json!({ "channel_id": "100", "content": "loud ping", "flags": 0 });
    assert!(!plugin.on_outgoing_message(&mut m2, &ctx));
    assert_eq!(m2["flags"].as_u64(), Some(0));

    // Re-arm with autoDisable=false, then switch channel -> persistState=false disarms it.
    cfg.set_plugin_setting("silentMessageToggle", "autoDisable", Value::Bool(false));
    let ctx2 = PluginContext::new(plugin.spec(), &cfg);
    plugin.set_armed(true, &ctx2);
    let mut m3 = json!({ "channel_id": "100", "content": "same ch" });
    assert!(plugin.on_outgoing_message(&mut m3, &ctx2));
    assert_eq!(m3["flags"].as_u64(), Some(MSG_FLAG_SUPPRESS_NOTIFICATIONS));
    assert_eq!(m3["content"], "same ch");
    assert!(plugin.is_armed());

    let mut m4 = json!({ "channel_id": "200", "content": "other ch" });
    assert!(!plugin.on_outgoing_message(&mut m4, &ctx2));
    assert!(!plugin.is_armed());
}

#[test]
fn silent_message_toggle_armed_after_a_send_elsewhere_still_applies() {
    let plugin = SilentMessageTogglePlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("silentMessageToggle", "persistState", Value::Bool(false));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);

    let mut earlier = json!({ "channel_id": "100", "content": "hello" });
    assert!(!plugin.on_outgoing_message(&mut earlier, &ctx));

    plugin.set_armed(true, &ctx);
    let mut later = json!({ "channel_id": "200", "content": "shh" });
    assert!(plugin.on_outgoing_message(&mut later, &ctx));
    assert_eq!(later["flags"].as_u64(), Some(MSG_FLAG_SUPPRESS_NOTIFICATIONS));
}

#[test]
fn silent_message_toggle_state_is_never_stored() {
    // Nobody can see or switch off a stored toggle without the chat-bar button, so the state
    // stays in memory: the plugin keeps no data file and enabling it never arms it.
    let plugin = SilentMessageTogglePlugin::new();
    assert_eq!(plugin.spec().capabilities.0 & HookCaps::LOCAL_STORE.0, 0);
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("silentMessageToggle", "persistState", Value::Bool(true));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.set_armed(true, &ctx);
    plugin.on_enable(&ctx);
    assert!(!plugin.is_armed());
}

#[test]
fn unsuppress_embeds_caches_embed_state_without_mutating_wire_json() {
    let _actions_lock = crate::actions::tests_store::StoreActionsTestGuard::new();
    let plugin = UnsuppressEmbedsPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    UnsuppressEmbedsPlugin::clear_cache_for_tests();

    let mut msg = json!({
        "id": "123456789012345678",
        "channel_id": "223456789012345678",
        "flags": MSG_FLAG_SUPPRESS_EMBEDS | MSG_FLAG_SUPPRESS_NOTIFICATIONS,
        "embeds": []
    });
    assert!(!plugin.on_incoming_message(&mut msg, &ctx));
    assert_eq!(
        msg["flags"].as_u64(),
        Some(MSG_FLAG_SUPPRESS_EMBEDS | MSG_FLAG_SUPPRESS_NOTIFICATIONS)
    );
    assert!(UnsuppressEmbedsPlugin::hover_button_for(123456789012345678).is_some());
    plugin.on_disable(&ctx);
    assert!(UnsuppressEmbedsPlugin::hover_button_for(123456789012345678).is_none());
}

#[test]
fn message_logger_tracks_edits_filters_and_lru() {
    let _env = crate::plugins::tests_lifecycle::TestEnvGuard::acquire();
    crate::plugins::api::set_current_user_id(1);
    let plugin = MessageLoggerPlugin::with_capacity(2);
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("messageLogger", "ignoreBots", Value::Bool(true));
    cfg.set_plugin_setting("messageLogger", "ignoreUsers", Value::String("999".to_owned()));
    cfg.set_plugin_setting("messageLogger", "inlineEdits", Value::Bool(true));
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Ignored bot message is skipped.
    let mut bot_msg = json!({
        "id": "10", "channel_id": "1",
        "author": { "id": "55", "username": "Bot", "bot": true },
        "content": "beep"
    });
    assert!(!plugin.on_incoming_message(&mut bot_msg, &ctx));

    // Ignored user is skipped.
    let mut ignored_user = json!({
        "id": "11", "channel_id": "1",
        "author": { "id": "999", "username": "Muted" },
        "content": "skip me"
    });
    assert!(!plugin.on_incoming_message(&mut ignored_user, &ctx));

    // Normal message seen first time -> cached, not modified.
    let mut m1 = json!({
        "id": "101", "channel_id": "1", "guild_id": "7",
        "author": { "id": "42", "username": "Alice" },
        "content": "hello world",
        "attachments": [{ "id": "a1", "url": "https://cdn.discordapp.com/attachments/1/a1/img.png" }]
    });
    assert!(!plugin.on_incoming_message(&mut m1, &ctx));

    // Edit event -> inline edit history appended & logged.
    let mut m1_edit = json!({
        "id": "101", "channel_id": "1", "guild_id": "7",
        "author": { "id": "42", "username": "Alice" },
        "content": "hello rust",
        "edited_timestamp": "2026-05-01T12:00:00.000Z"
    });
    assert!(plugin.on_incoming_message(&mut m1_edit, &ctx));
    assert_eq!(m1_edit["content"], "~~hello world~~ *(edited)*\nhello rust");
    assert!(m1_edit.get("_phencord_message_logger").is_none());

    // LRU eviction check (capacity = 2): insert 102 and 103 -> 101 evicted.
    let mut m2 = json!({ "id": "102", "channel_id": "1", "author": { "id": "42", "username": "A" }, "content": "two" });
    let mut m3 = json!({ "id": "103", "channel_id": "1", "author": { "id": "42", "username": "A" }, "content": "three" });
    plugin.on_incoming_message(&mut m2, &ctx);
    plugin.on_incoming_message(&mut m3, &ctx);
    {
        let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(st.entries.len(), 2);
        assert!(!st.entries.contains_key("101"));
    }

    // Per-message edits vec is strictly capped at MESSAGE_LOGGER_MAX_EDITS_PER_MSG (32).
    for step in 1..=45 {
        let mut edit = json!({
            "id": "103",
            "channel_id": "1",
            "author": { "id": "42", "username": "A" },
            "content": format!("rev-{step}")
        });
        assert!(plugin.on_incoming_message(&mut edit, &ctx));
    }
    {
        let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = st.entries.get("103").expect("103 cached");
        assert_eq!(entry.edits.len(), MESSAGE_LOGGER_MAX_EDITS_PER_MSG);
        assert_eq!(
            entry.edits.last().map(|e| e.content.as_str()),
            Some("rev-44")
        );
    }

    // on_disable clears RAM cache cleanly.
    plugin.on_disable(&ctx);
    let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(st.entries.is_empty());
    assert!(st.order.is_empty());
}
