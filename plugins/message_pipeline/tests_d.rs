//! Unit tests for `message_pipeline` (part D: own messages, messageLogger history, latency nonces, iLoveSpam mentions).

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{set_current_user_id, NativePlugin, PluginContext};
use crate::plugins::tests_lifecycle::TestEnvGuard;

use super::helpers::USER_FLAG_SPAMMER;
use super::message_logger::{strip_rendered_history, MessageLoggerPlugin};
use super::spam_click_latency::ILoveSpamPlugin;

fn msg(id: &str, author: &str, content: &str) -> Value {
    json!({ "id": id, "channel_id": "5", "author": { "id": author, "username": "u" }, "content": content })
}

fn logger_cfg(inline: bool) -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("messageLogger", "inlineEdits", Value::Bool(inline));
    cfg.set_plugin_setting("messageLogger", "ignoreSelf", Value::Bool(true));
    cfg
}

#[test]
fn message_logger_never_changes_own_messages() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(true);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut v1 = msg("900", "42", "own v1");
    assert!(!plugin.on_incoming_message(&mut v1, &ctx));
    let mut v2 = msg("900", "42", "own v2");
    assert!(!plugin.on_incoming_message(&mut v2, &ctx));
    assert_eq!(v2["content"], "own v2");
    let st = plugin.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(st.entries.is_empty(), "own messages are not logged");
}

#[test]
fn message_logger_changes_nothing_while_own_id_is_unknown() {
    let _env = TestEnvGuard::acquire();
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(false);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut v1 = msg("901", "7", "a");
    plugin.on_incoming_message(&mut v1, &ctx);
    let mut v2 = msg("901", "7", "b");
    assert!(!plugin.on_incoming_message(&mut v2, &ctx));
    assert_eq!(v2, msg("901", "7", "b"));
}

#[test]
fn message_logger_keeps_long_current_text_whole() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(true);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let old = "o".repeat(1900);
    let new = format!("{}END", "n".repeat(3990));
    plugin.on_incoming_message(&mut msg("902", "7", &old), &ctx);
    let mut edited = msg("902", "7", &new);
    assert!(plugin.on_incoming_message(&mut edited, &ctx));
    let content = edited["content"].as_str().unwrap();
    assert!(content.ends_with(&new), "current text must never be cut");
    assert!(content.starts_with("~~o"), "old version is shown");
}

#[test]
fn message_logger_history_survives_reparse_and_cached_copy() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(true);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_incoming_message(&mut msg("903", "7", "first\nline"), &ctx);
    let mut edited = msg("903", "7", "second");
    assert!(plugin.on_incoming_message(&mut edited, &ctx));
    let rendered = edited["content"].as_str().unwrap().to_owned();
    assert_eq!(rendered, "~~first line~~ *(edited)*\nsecond");
    // Channel reload from the server: same text again keeps the history.
    let mut reload = msg("903", "7", "second");
    assert!(plugin.on_incoming_message(&mut reload, &ctx));
    assert_eq!(reload["content"], rendered.as_str());
    // Discord's disk cache hands back our own rendering: no new history entry, no repetition.
    let mut cached = msg("903", "7", &rendered);
    assert!(plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["content"], rendered.as_str());
    assert_eq!(strip_rendered_history(&rendered), "second");
}

#[test]
fn message_logger_skips_empty_versions_and_keeps_one_history_embed() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(false);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_incoming_message(&mut msg("904", "7", ""), &ctx);
    let mut caption = msg("904", "7", "a caption");
    assert!(!plugin.on_incoming_message(&mut caption, &ctx), "empty old text is no edit");
    let mut edited = msg("904", "7", "better caption");
    assert!(plugin.on_incoming_message(&mut edited, &ctx));
    let mut again = edited.clone();
    assert!(plugin.on_incoming_message(&mut again, &ctx));
    assert_eq!(again["embeds"].as_array().map(Vec::len), Some(1));
    assert_eq!(again["content"], "better caption");
}

#[test]
fn logger_leaves_every_signed_in_account_alone() {
    let _env = TestEnvGuard::acquire();
    // Two accounts are signed in, each on its own gateway connection.
    crate::plugins::note_ready_account(1, 42);
    crate::plugins::note_ready_account(2, 43);
    let logger = MessageLoggerPlugin::new();
    let cfg = logger_cfg(true);
    let ctx = PluginContext::new(logger.spec(), &cfg);
    logger.on_incoming_message(&mut msg("905", "43", "second v1"), &ctx);
    let mut v2 = msg("905", "43", "second v2");
    assert!(!logger.on_incoming_message(&mut v2, &ctx));
    assert_eq!(v2["content"], "second v2");
    let st = logger.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(st.entries.is_empty(), "the second account's messages are not logged");
    drop(st);
}

#[test]
fn ilove_spam_clears_spammer_flag_in_mentions_and_keeps_link_warning_flag() {
    let plugin = ILoveSpamPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut m = json!({
        "id": "1", "flags": 1 << 10,
        "author": { "id": "2", "public_flags": 0 },
        "mentions": [{ "id": "3", "public_flags": USER_FLAG_SPAMMER | 1 }],
        "referenced_message": { "id": "4", "mentions": [{ "id": "3", "public_flags": USER_FLAG_SPAMMER }] }
    });
    assert!(plugin.on_incoming_message(&mut m, &ctx));
    assert_eq!(m["mentions"][0]["public_flags"], 1);
    assert_eq!(m["referenced_message"]["mentions"][0]["public_flags"], 0);
    assert_eq!(m["flags"], 1 << 10);
}

#[test]
fn message_link_embeds_show_history_targets_and_keep_known_guild() {
    use super::message_link_embeds::MessageLinkEmbedsPlugin;
    let plugin = MessageLinkEmbedsPlugin::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let link = |g: &str, c: &str, m: &str| format!("see https://discord.com/channels/{g}/{c}/{m}");
    let linker = |guild: &str, content: String| {
        json!({ "id": "123456789012345690", "channel_id": "222222222222222222", "guild_id": guild,
                "author": { "id": "7", "username": "c" }, "content": content })
    };
    // History page: no guild_id on the target.
    let mut history = json!({ "id": "123456789012345601", "channel_id": "333333333333333333",
                              "author": { "id": "8", "username": "b" }, "content": "from history" });
    plugin.on_incoming_message(&mut history, &ctx);
    let g = "111111111111111111";
    let mut same_guild = linker(g, link(g, "333333333333333333", "123456789012345601"));
    assert!(plugin.on_incoming_message(&mut same_guild, &ctx));
    assert_eq!(same_guild["embeds"][0]["description"], "from history");
    let mut other_guild = linker("444444444444444444", link(g, "333333333333333333", "123456789012345601"));
    assert!(!plugin.on_incoming_message(&mut other_guild, &ctx));
    // A live copy with guild_id, then a copy without it: the guild stays known.
    let mut live = json!({ "id": "123456789012345602", "channel_id": "333333333333333333", "guild_id": g,
                           "author": { "id": "8", "username": "b" }, "content": "live text" });
    plugin.on_incoming_message(&mut live, &ctx);
    live.as_object_mut().unwrap().remove("guild_id");
    plugin.on_incoming_message(&mut live, &ctx);
    let mut cross = linker("444444444444444444", link(g, "333333333333333333", "123456789012345602"));
    assert!(plugin.on_incoming_message(&mut cross, &ctx));
    assert_eq!(cross["embeds"][0]["description"], "live text");
    // Never loaded: no empty stub card.
    let mut unknown = linker(g, link(g, "333333333333333333", "123456789012345609"));
    assert!(!plugin.on_incoming_message(&mut unknown, &ctx));
    assert!(unknown.get("embeds").is_none());
}
