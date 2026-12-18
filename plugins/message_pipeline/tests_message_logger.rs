//! Unit tests for `message_pipeline` (MessageLogger deletes, ignore lists, deleted attachments, persistence; Unindent on incoming messages).

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{set_current_user_id, NativePlugin, PluginContext};
use crate::plugins::tests_lifecycle::TestEnvGuard;

use super::message_logger::MessageLoggerPlugin;
use super::message_logger_state::MessageLoggerState;
use super::unindent::UnindentPlugin;

fn msg(id: &str, author: &str, content: &str) -> Value {
    json!({
        "id": id,
        "channel_id": "5",
        "guild_id": "9",
        "author": { "id": author, "username": "u" },
        "content": content,
        "attachments": [],
    })
}

fn delete(plugin: &MessageLoggerPlugin, ctx: &PluginContext<'_>, id: &str) {
    plugin.on_gateway_event(
        "MESSAGE_DELETE",
        &json!({ "id": id, "channel_id": "5" }),
        ctx,
    );
}

fn logger_cfg(settings: &[(&str, Value)]) -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    for (key, value) in settings {
        cfg.set_plugin_setting("messageLogger", key, value.clone());
    }
    cfg
}

fn deleted_count(plugin: &MessageLoggerPlugin) -> usize {
    plugin
        .state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .deleted
        .len()
}

#[test]
fn deleted_message_keeps_its_marker_when_it_is_parsed_again() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_incoming_message(&mut msg("1001", "7", "gone soon"), &ctx);
    delete(&plugin, &ctx, "1001");
    assert_eq!(deleted_count(&plugin), 1);

    let mut cached = msg("1001", "7", "gone soon");
    assert!(plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["content"], "**(deleted)** gone soon");
    assert!(!plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["content"], "**(deleted)** gone soon");
}

#[test]
fn overlay_style_adds_a_red_embed_instead_of_changing_the_text() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[("deleteStyle", Value::String("overlay".to_owned()))]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_incoming_message(&mut msg("1002", "7", "hello"), &ctx);
    delete(&plugin, &ctx, "1002");
    let mut cached = msg("1002", "7", "hello");
    assert!(plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["content"], "hello");
    assert_eq!(cached["embeds"][0]["title"], "Deleted Message");
    assert!(!plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["embeds"].as_array().map(Vec::len), Some(1));
}

#[test]
fn bulk_delete_logs_every_known_message() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    for id in ["1010", "1011", "1012"] {
        plugin.on_incoming_message(&mut msg(id, "7", "bulk"), &ctx);
    }
    plugin.on_gateway_event(
        "MESSAGE_DELETE_BULK",
        &json!({ "ids": ["1010", "1011", "9999"], "channel_id": "5" }),
        &ctx,
    );
    assert_eq!(deleted_count(&plugin), 2);
    let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(st.entries.contains_key("1012"));
    assert!(!st.entries.contains_key("1010"));
}

#[test]
fn log_deletes_off_and_ignore_lists_skip_deletions() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let cases: [(&str, Value); 6] = [
        ("logEdits", Value::Bool(false)),
        ("logDeletes", Value::Bool(false)),
        ("ignoreBots", Value::Bool(true)),
        ("ignoreUsers", Value::String("7".to_owned())),
        ("ignoreChannels", Value::String("5".to_owned())),
        ("ignoreGuilds", Value::String("9".to_owned())),
    ];
    for (setting, value) in cases {
        let plugin = MessageLoggerPlugin::new();
        let recording = logger_cfg(&[("ignoreBots", Value::Bool(false))]);
        let ctx = PluginContext::new(plugin.spec(), &recording);
        let mut message = msg("1020", "7", "text");
        message["author"]["bot"] = Value::Bool(true);
        plugin.on_incoming_message(&mut message, &ctx);

        let deleting = logger_cfg(&[("ignoreBots", Value::Bool(false)), (setting, value)]);
        let ctx = PluginContext::new(plugin.spec(), &deleting);
        delete(&plugin, &ctx, "1020");
        let expected = usize::from(setting == "logEdits");
        assert_eq!(deleted_count(&plugin), expected, "{setting}");
    }
}

#[test]
fn own_messages_are_logged_unless_ignore_self_is_on() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    crate::plugins::note_ready_account(1, 42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut own = msg("1030", "42", "mine");
    assert!(!plugin.on_incoming_message(&mut own, &ctx));
    delete(&plugin, &ctx, "1030");
    assert_eq!(deleted_count(&plugin), 1);
    let mut cached = msg("1030", "42", "mine");
    assert!(!plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["content"], "mine");

    let ignoring = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[("ignoreSelf", Value::Bool(true))]);
    let ctx = PluginContext::new(ignoring.spec(), &cfg);
    ignoring.on_incoming_message(&mut msg("1031", "42", "mine"), &ctx);
    delete(&ignoring, &ctx, "1031");
    assert_eq!(deleted_count(&ignoring), 0);
}

#[test]
fn removed_attachments_stay_visible_when_logging_them() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut first = msg("1040", "7", "files");
    first["attachments"] = json!([{ "id": "a1" }, { "id": "a2" }]);
    plugin.on_incoming_message(&mut first, &ctx);

    let mut edited = msg("1040", "7", "files");
    edited["attachments"] = json!([{ "id": "a2" }]);
    assert!(plugin.on_incoming_message(&mut edited, &ctx));
    assert_eq!(
        edited["attachments"],
        json!([{ "id": "a2" }, { "id": "a1" }])
    );
    assert!(!plugin.on_incoming_message(&mut edited.clone(), &ctx));

    let off = logger_cfg(&[("logDeletedAttachments", Value::Bool(false))]);
    let ctx = PluginContext::new(plugin.spec(), &off);
    let mut again = msg("1041", "7", "files");
    again["attachments"] = json!([{ "id": "b1" }]);
    plugin.on_incoming_message(&mut again, &ctx);
    let mut stripped = msg("1041", "7", "files");
    assert!(!plugin.on_incoming_message(&mut stripped, &ctx));
    assert_eq!(stripped["attachments"], json!([]));
}

#[test]
fn deleted_message_brings_its_attachments_back() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut first = msg("1050", "7", "pic");
    first["attachments"] = json!([{ "id": "p1", "filename": "a.png" }]);
    plugin.on_incoming_message(&mut first, &ctx);
    delete(&plugin, &ctx, "1050");
    let mut cached = msg("1050", "7", "pic");
    assert!(plugin.on_incoming_message(&mut cached, &ctx));
    assert_eq!(cached["attachments"][0]["filename"], "a.png");
}

#[test]
fn deleted_log_is_capped_and_survives_a_restart() {
    let mut state = MessageLoggerState::with_capacity(8);
    for n in 0..520u32 {
        state.upsert(super::message_logger_state::LoggedMessage {
            id: n.to_string(),
            channel_id: "5".to_owned(),
            guild_id: None,
            author_id: "7".to_owned(),
            author_name: "u".to_owned(),
            author_bot: false,
            latest_content: format!("m{n}"),
            edits: Vec::new(),
            attachments: Vec::new(),
        });
        state.move_to_deleted(&n.to_string());
    }
    assert_eq!(state.deleted.len(), 500);
    assert_eq!(state.deleted.front().map(|m| m.id.as_str()), Some("20"));

    let stored = state.deleted_store();
    let mut restarted = MessageLoggerState::with_capacity(8);
    restarted.restore_deleted(&stored);
    assert_eq!(restarted.deleted.len(), 500);
    assert_eq!(
        restarted
            .deleted_entry("519")
            .map(|m| m.latest_content.as_str()),
        Some("m519")
    );
    restarted.restore_deleted(&Value::Null);
    restarted.restore_deleted(&json!({ "deleted": "broken" }));
    assert_eq!(restarted.deleted.len(), 500);
}

#[test]
fn unindent_trims_codeblocks_of_other_users_only() {
    let _env = TestEnvGuard::acquire();
    crate::plugins::note_ready_account(1, 42);
    let plugin = UnindentPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let raw = "```rust\n    fn main() {}\n    let x = 1;\n```";
    let mut foreign = msg("1060", "7", raw);
    assert!(plugin.on_incoming_message(&mut foreign, &ctx));
    assert_eq!(foreign["content"], "```rust\nfn main() {}\nlet x = 1;\n```");
    assert!(!plugin.on_incoming_message(&mut foreign, &ctx));
    let mut own = msg("1061", "42", raw);
    assert!(!plugin.on_incoming_message(&mut own, &ctx));
    assert_eq!(own["content"], raw);
    let mut plain = msg("1062", "7", "no code here");
    assert!(!plugin.on_incoming_message(&mut plain, &ctx));
}

#[test]
fn known_deletions_are_kept_from_discord_unless_ignored_or_unlogged() {
    let _env = TestEnvGuard::acquire();
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = logger_cfg(&[]);
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_incoming_message(&mut msg("1001", "7", "hello"), &ctx);
    let known = json!({ "id": "1001", "channel_id": "5" });
    let unknown = json!({ "id": "2002", "channel_id": "5" });
    assert!(plugin.keeps_gateway_event("MESSAGE_DELETE", &known, &ctx));
    assert!(!plugin.keeps_gateway_event("MESSAGE_DELETE", &unknown, &ctx));
    assert!(plugin.keeps_gateway_event(
        "MESSAGE_DELETE_BULK",
        &json!({ "ids": ["2002", "1001"], "channel_id": "5" }),
        &ctx
    ));
    assert!(!plugin.keeps_gateway_event("MESSAGE_UPDATE", &known, &ctx));

    let ignoring = logger_cfg(&[("ignoreUsers", json!("7"))]);
    let ctx = PluginContext::new(plugin.spec(), &ignoring);
    assert!(!plugin.keeps_gateway_event("MESSAGE_DELETE", &known, &ctx));

    let off = logger_cfg(&[("logDeletes", json!(false))]);
    let ctx = PluginContext::new(plugin.spec(), &off);
    assert!(!plugin.keeps_gateway_event("MESSAGE_DELETE", &known, &ctx));
}
