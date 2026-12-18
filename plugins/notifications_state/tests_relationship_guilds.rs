use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::{NativePlugin, PluginContext};

use super::tests_a::{find_plugin, GLOBAL_TEST_LOCK};
use super::*;

fn named_ready() -> serde_json::Value {
    json!({
        "guilds": [
            {"id": "g1", "properties": {"name": "Rust"}},
            {"id": "g2", "properties": {"name": "Go"}}
        ]
    })
}

fn start(plugin: &dyn NativePlugin, ctx: &PluginContext<'_>) {
    plugin.on_disable(ctx);
    plugin.on_enable(ctx);
    let _ = relationship_notifier_take_notices();
    plugin.on_gateway_event("READY", &named_ready(), ctx);
}

#[test]
fn guilds_missing_from_ready_are_not_removed_before_they_stream_in() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cfg = PhencordConfig::default();
    let plugin = find_plugin("relationshipNotifier");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    start(plugin.as_ref(), &ctx);

    plugin.on_gateway_event("READY", &json!({"guilds": []}), &ctx);
    assert!(relationship_notifier_take_notices().is_empty());

    plugin.on_gateway_event("GUILD_CREATE", &json!({"id": "g1", "name": "Rust"}), &ctx);
    plugin.on_gateway_event("GUILD_CREATE", &json!({"id": "g2", "name": "Go"}), &ctx);
    relationship_notifier_age_ready_for_tests();
    plugin.on_gateway_event("TYPING_START", &json!({}), &ctx);
    assert!(relationship_notifier_take_notices().is_empty());
    plugin.on_disable(&ctx);
}

#[test]
fn guild_that_never_streams_in_is_removed_once_the_list_settled() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cfg = PhencordConfig::default();
    let plugin = find_plugin("relationshipNotifier");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    start(plugin.as_ref(), &ctx);

    plugin.on_gateway_event("READY", &json!({"guilds": [{"id": "g1"}]}), &ctx);
    plugin.on_gateway_event("GUILD_CREATE", &json!({"id": "g1"}), &ctx);
    plugin.on_gateway_event("TYPING_START", &json!({}), &ctx);
    assert!(relationship_notifier_take_notices().is_empty());

    relationship_notifier_age_ready_for_tests();
    plugin.on_gateway_event("TYPING_START", &json!({}), &ctx);
    let notices = relationship_notifier_take_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].id, "g2");
    assert_eq!(notices[0].name, "Go");
    assert!(notices[0].offline);
    plugin.on_disable(&ctx);
}

#[test]
fn guilds_are_never_removed_when_none_stream_in() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cfg = PhencordConfig::default();
    let plugin = find_plugin("relationshipNotifier");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    start(plugin.as_ref(), &ctx);

    plugin.on_gateway_event("READY", &json!({"guilds": []}), &ctx);
    relationship_notifier_age_ready_for_tests();
    plugin.on_gateway_event("TYPING_START", &json!({}), &ctx);
    assert!(relationship_notifier_take_notices().is_empty());
    plugin.on_disable(&ctx);
}

#[test]
fn nameless_ready_keeps_known_names_and_guild_create_upgrades_ids() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cfg = PhencordConfig::default();
    let plugin = find_plugin("relationshipNotifier");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    start(plugin.as_ref(), &ctx);

    plugin.on_gateway_event(
        "READY",
        &json!({"guilds": [{"id": "g1"}, {"id": "g2"}, {"id": "g3"}]}),
        &ctx,
    );
    plugin.on_gateway_event(
        "GUILD_CREATE",
        &json!({"id": "g3", "properties": {"name": "Zig"}}),
        &ctx,
    );
    plugin.on_gateway_event("GUILD_DELETE", &json!({"id": "g1"}), &ctx);
    plugin.on_gateway_event("GUILD_DELETE", &json!({"id": "g3"}), &ctx);
    let notices = relationship_notifier_take_notices();
    assert_eq!(notices.len(), 2);
    assert_eq!(notices[0].name, "Rust");
    assert_eq!(notices[1].name, "Zig");
    plugin.on_disable(&ctx);
}
