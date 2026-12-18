use serde_json::{json, Value};

use phencord_common::PhencordConfig;

use super::message_latency::{send_delay, tooltip_text, MessageLatencyPlugin};
use super::tests_a::make_snowflake_for_ms;
use crate::plugins::api::{NativePlugin, PluginContext, UiTarget};

const SENT_MS: u64 = 1_750_000_000_000;

fn config() -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("messageLatency", "latency", Value::from(2.0));
    cfg.set_plugin_setting("messageLatency", "detectDiscordKotlin", Value::Bool(true));
    cfg
}

fn tooltip(nonce_ms: u64, cfg: &PhencordConfig) -> Option<String> {
    let msg = json!({
        "id": make_snowflake_for_ms(SENT_MS),
        "nonce": make_snowflake_for_ms(nonce_ms),
        "author": { "id": "7" },
    });
    let plugin = MessageLatencyPlugin;
    let ctx = PluginContext::new(plugin.spec(), cfg);
    tooltip_text(send_delay(&msg)?, &ctx)
}

#[test]
fn slow_messages_get_a_delay_tooltip() {
    let cfg = config();
    assert_eq!(
        tooltip(SENT_MS - 5_000, &cfg).as_deref(),
        Some("This message was sent with a delay of 5 seconds.")
    );
    assert_eq!(tooltip(SENT_MS - 1_000, &cfg), None);
}

#[test]
fn clock_ahead_and_long_delays_use_vencord_wording() {
    let cfg = config();
    assert_eq!(
        tooltip(SENT_MS + 90_000, &cfg).as_deref(),
        Some("This user's clock is 1 minute and 30 seconds ahead.")
    );
    assert_eq!(
        tooltip(SENT_MS - 90_061_000, &cfg).as_deref(),
        Some("This message was sent with a delay of 1 day 1 hour 1 minute and 1 second.")
    );
}

#[test]
fn old_android_clients_are_detected_unless_switched_off() {
    let mut cfg = config();
    let nonce = SENT_MS + 1_471_228_928 - 500;
    assert_eq!(
        tooltip(nonce, &cfg).as_deref(),
        Some("User is suspected to be on an old Discord Android client")
    );
    let slow = SENT_MS + 1_471_228_928 - 4_000;
    assert_eq!(
        tooltip(slow, &cfg).as_deref(),
        Some("This message was sent with a delay of 3 seconds 928 milliseconds. User is suspected to be on an old Discord Android client.")
    );
    cfg.set_plugin_setting("messageLatency", "detectDiscordKotlin", Value::Bool(false));
    assert_eq!(tooltip(nonce, &cfg), None);
}

#[test]
fn messages_without_a_numeric_nonce_or_from_bots_have_no_delay() {
    let id = make_snowflake_for_ms(SENT_MS);
    assert!(send_delay(&json!({ "id": id, "author": { "id": "7" } })).is_none());
    assert!(send_delay(&json!({ "id": id, "nonce": "3f2a-uuid", "author": { "id": "7" } })).is_none());
    let bot = json!({ "id": id, "nonce": make_snowflake_for_ms(SENT_MS - 9_000), "author": { "id": "7", "bot": true } });
    assert!(send_delay(&bot).is_none());
}

#[test]
fn badge_is_anchored_in_the_message_content_not_the_header() {
    assert_eq!(
        MessageLatencyPlugin.ui_targets(),
        &[UiTarget::IdPrefix("message-content-")]
    );
}
