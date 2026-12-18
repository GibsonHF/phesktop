//! Gateway event unit tests for `TypingIndicator` (`MESSAGE_CREATE` clearing, un-ignoring)
//! and `TypingTweaks` (`GUILD_MEMBER_UPDATE` role and nickname updates).

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests::{EnvGuard, ACTIONS_TEST_LOCK};
use crate::plugins::api::{NativePlugin, PluginContext, TextContext, UiTarget};
use crate::theme_hook::rgba_u32_to_hsla;
use crate::ui_tap::{with_test_ui_node, with_test_ui_text_runs, TestNodeSpec, TestPathEntry};

use super::typing_display::{
    active_typers_in_channel, TypingIndicatorPlugin, TypingTweaksPlugin,
};
use super::typing_state;
use super::GLOBAL_TEST_LOCK;

fn approx_color(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 0.01)
}

#[test]
fn typing_indicator_clears_only_author_on_message_create_and_handles_unignore() {
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    typing_state::reset_all_for_tests();
    let env = EnvGuard::full();

    let plugin = TypingIndicatorPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let ch = 120_000_000_000_000_021u64;
    let alice = 100_000_000_000_000_002u64;
    let bob = 100_000_000_000_000_003u64;
    let carol = 100_000_000_000_000_004u64;
    let row_view = (700u64 << 32) | 1u64;

    with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::Id("ch-wrap"),
            id_name: Some("ch-wrap"),
            id_number: Some(ch),
            label: None,
            background_rgb: None,
            own_path: &[
                TestPathEntry::View(row_view),
                TestPathEntry::NamedInt("ch-wrap", ch),
            ],
            around_path: &[],
            child_count: 1,
        },
        |node| plugin.on_ui(node, &ctx),
    );

    for uid in [alice, bob] {
        plugin.on_gateway_event(
            "TYPING_START",
            &json!({ "channel_id": ch.to_string(), "user_id": uid.to_string() }),
            &ctx,
        );
    }
    env.drain();
    let _ = env.take_calls();
    assert_eq!(active_typers_in_channel(&ch.to_string()).len(), 2);

    // Non-typer sending a message must NOT clear active typers or schedule a repaint.
    plugin.on_gateway_event(
        "MESSAGE_CREATE",
        &json!({ "channel_id": ch.to_string(), "author": { "id": carol.to_string() } }),
        &ctx,
    );
    env.drain();
    assert!(env.take_calls().is_empty());
    assert_eq!(active_typers_in_channel(&ch.to_string()).len(), 2);

    // Alice sending a message immediately clears Alice while keeping Bob, and notifies the view.
    plugin.on_gateway_event(
        "MESSAGE_CREATE",
        &json!({ "channel_id": ch.to_string(), "author": { "id": alice.to_string() } }),
        &ctx,
    );
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("notify_view".to_owned(), "1:700".to_owned())]
    );
    assert_eq!(
        active_typers_in_channel(&ch.to_string()),
        vec![bob.to_string()]
    );

    // Bob sending clears the channel completely and notifies the view again.
    plugin.on_gateway_event(
        "MESSAGE_CREATE",
        &json!({ "channel_id": ch.to_string(), "author": { "id": bob.to_string() } }),
        &ctx,
    );
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("notify_view".to_owned(), "1:700".to_owned())]
    );
    assert!(active_typers_in_channel(&ch.to_string()).is_empty());

    // Ignoring then un-ignoring via `RELATIONSHIP_UPDATE` and `RELATIONSHIP_REMOVE` updates visibility.
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({ "channel_id": ch.to_string(), "user_id": carol.to_string() }),
        &ctx,
    );
    plugin.on_gateway_event(
        "RELATIONSHIP_ADD",
        &json!({ "user_id": carol.to_string(), "type": 0, "user_ignored": true }),
        &ctx,
    );
    assert!(typing_state::visible_typers_for_channel(ch, &ctx).is_empty());
    plugin.on_gateway_event(
        "RELATIONSHIP_UPDATE",
        &json!({ "user_id": carol.to_string(), "type": 0, "user_ignored": false }),
        &ctx,
    );
    assert_eq!(typing_state::visible_typers_for_channel(ch, &ctx).len(), 1);
    plugin.on_gateway_event(
        "RELATIONSHIP_ADD",
        &json!({ "user_id": carol.to_string(), "type": 0, "user_ignored": true }),
        &ctx,
    );
    assert!(typing_state::visible_typers_for_channel(ch, &ctx).is_empty());
    plugin.on_gateway_event(
        "RELATIONSHIP_REMOVE",
        &json!({ "user_id": carol.to_string() }),
        &ctx,
    );
    assert_eq!(typing_state::visible_typers_for_channel(ch, &ctx).len(), 1);

    plugin.on_disable(&ctx);
}

#[test]
fn typing_tweaks_updates_role_color_and_nickname_on_guild_member_update() {
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    typing_state::reset_all_for_tests();

    let plugin = TypingTweaksPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let guild_id = 110_000_000_000_000_001u64;
    let alice_id = 100_000_000_000_000_002u64;
    let path = [
        (Some("chat-typing-guild"), Some(guild_id)),
        (Some("typing-row"), None),
    ];

    plugin.on_gateway_event(
        "READY",
        &json!({
            "guilds": [{
                "id": guild_id.to_string(),
                "roles": [
                    { "id": "10", "position": 1, "color": 0x3498db },
                    { "id": "20", "position": 2, "color": 0x2ecc71 }
                ]
            }]
        }),
        &ctx,
    );
    plugin.on_gateway_event(
        "GUILD_MEMBER_UPDATE",
        &json!({
            "guild_id": guild_id.to_string(),
            "user": { "id": alice_id.to_string(), "username": "alice", "global_name": "Alice" },
            "nick": "OldAlly",
            "roles": ["10"]
        }),
        &ctx,
    );
    let c1 = with_test_ui_text_runs(
        &["OldAlly", " is typing..."],
        &path,
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx),
    );
    assert!(approx_color(c1[0], rgba_u32_to_hsla(0x3498_dbff)));

    // Promoting role and changing nick updates the new nick and clears the stale old nick.
    plugin.on_gateway_event(
        "GUILD_MEMBER_UPDATE",
        &json!({
            "guild_id": guild_id.to_string(),
            "user": { "id": alice_id.to_string(), "username": "alice", "global_name": "Alice" },
            "nick": "NewAlly",
            "roles": ["10", "20"]
        }),
        &ctx,
    );
    let c2 = with_test_ui_text_runs(
        &["NewAlly", " and ", "OldAlly"],
        &path,
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx),
    );
    assert!(approx_color(c2[0], rgba_u32_to_hsla(0x2ecc_71ff)));
    assert_eq!(c2[2], [0.0; 4], "stale old nickname must no longer be coloured");
}
