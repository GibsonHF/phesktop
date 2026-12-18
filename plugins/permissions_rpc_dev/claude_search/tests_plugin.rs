use std::net::TcpStream;
use std::sync::{Arc, PoisonError};

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::actions::Method;
use crate::plugins::api::{NativePlugin, PluginContext};

use super::discord::Discord;
use super::tests_support::{message, MockDiscord};
use super::{start_server, ClaudeSearchPlugin, APP, CLAUDE_SEARCH_SPEC, SERVER};

static PLUGIN_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn spec_declares_the_port_setting_and_gateway_capability() {
    assert_eq!(CLAUDE_SEARCH_SPEC.id, "claudeSearch");
    assert_eq!(CLAUDE_SEARCH_SPEC.settings.len(), 1);
    assert_eq!(CLAUDE_SEARCH_SPEC.settings[0].key, "port");
    assert!(CLAUDE_SEARCH_SPEC.settings[0].requires_restart);
    assert!(!CLAUDE_SEARCH_SPEC.default_enabled);

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(&CLAUDE_SEARCH_SPEC, &cfg);
    assert_eq!(ctx.usize("port"), 39017);
}

#[test]
fn gateway_message_events_feed_the_active_relay_until_disable() {
    let _lock = PLUGIN_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let discord = MockDiscord::new();
    let shared: Arc<dyn Discord> = discord.clone();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(&CLAUDE_SEARCH_SPEC, &cfg);
    APP.relay.start(&shared, "11", "30");

    let plugin = ClaudeSearchPlugin;
    plugin.on_gateway_event("MESSAGE_CREATE", &message("1", "11", "sam", "hello"), &ctx);
    plugin.on_gateway_event("MESSAGE_UPDATE", &message("2", "11", "sam", "edited"), &ctx);
    discord.reply(
        Method::Post,
        "/channels/30/messages",
        200,
        json!({ "id": "900" }),
    );
    APP.relay
        .flush(APP.relay.current_generation().unwrap(), discord.as_ref());

    let calls = discord.rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].body,
        Some(json!({ "content": "🔴 **sam:** hello" }))
    );

    plugin.on_disable(&ctx);
    assert_eq!(APP.relay.status(), json!({ "active": false }));
}

#[test]
fn enabling_binds_loopback_only_and_disabling_releases_the_port() {
    let _lock = PLUGIN_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    start_server(0);
    let addr = SERVER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|handle| handle.addr)
        .expect("server started");
    assert!(addr.ip().is_loopback());
    assert!(TcpStream::connect(addr).is_ok());

    let cfg = PhencordConfig::default();
    ClaudeSearchPlugin.on_disable(&PluginContext::new(&CLAUDE_SEARCH_SPEC, &cfg));

    assert!(SERVER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_none());
    assert!(TcpStream::connect(addr).is_err());
}
