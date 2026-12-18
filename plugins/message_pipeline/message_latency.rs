//! MessageLatency plugin: remembers how long each incoming message took to arrive and shows a
//! clock icon with a tooltip after the message text when it took longer than the threshold.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::plugins::api::{
    snowflake_timestamp_ms, trailing_snowflake, HookCaps, NativePlugin, PluginContext, PluginSpec,
    SettingDef, SettingKind, Ui, UiNode, UiTarget,
};

use super::helpers::json_str_id;

const DISCORD_KOTLIN_DELAY_MS: i64 = 1_471_228_928;
const DAY_MS: i64 = 86_400_000;
const MAX_TRACKED_MESSAGES: usize = 2048;

const MESSAGE_CONTENT: UiTarget = UiTarget::IdPrefix("message-content-");
const TARGETS: &[UiTarget] = &[MESSAGE_CONTENT];

static MESSAGE_LATENCY_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "latency",
        label: "Latency",
        description: "Threshold in seconds for latency indicator",
        kind: SettingKind::Number {
            default: 2.0,
            min: 0.0,
            max: 300.0,
            step: 0.5,
            unit: "s",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "detectDiscordKotlin",
        label: "Detect Discord Kotlin",
        description: "Detect old Discord Android clients",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showMillis",
        label: "Show Millis",
        description: "Show milliseconds",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreSelf",
        label: "Ignore Self",
        description: "Don't add indicator to your own messages",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

static MESSAGE_LATENCY_SPEC: PluginSpec = PluginSpec {
    id: "messageLatency",
    name: "MessageLatency",
    description: "Displays an indicator for messages that took ≥n seconds to send",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0),
    settings: MESSAGE_LATENCY_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SendDelay {
    delta_ms: i64,
    author: Option<u64>,
}

#[derive(Default)]
struct DelayCache {
    entries: HashMap<u64, SendDelay>,
    order: VecDeque<u64>,
}

impl DelayCache {
    fn record(&mut self, msg_id: u64, delay: SendDelay) {
        if self.entries.insert(msg_id, delay).is_none() {
            self.order.push_back(msg_id);
            while self.order.len() > MAX_TRACKED_MESSAGES {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                }
            }
        }
    }
}

static DELAYS: LazyLock<Mutex<DelayCache>> = LazyLock::new(Mutex::default);

fn delays() -> MutexGuard<'static, DelayCache> {
    DELAYS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct MessageLatencyPlugin;

pub(super) fn send_delay(msg: &Value) -> Option<SendDelay> {
    let id = msg.get("id").and_then(json_str_id)?;
    let nonce = msg.get("nonce").and_then(json_str_id)?;
    if msg.pointer("/author/bot").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let delta_ms = snowflake_timestamp_ms(&id)? as i64 - snowflake_timestamp_ms(&nonce)? as i64;
    let author = msg
        .pointer("/author/id")
        .and_then(json_str_id)
        .and_then(|a| a.parse().ok());
    Some(SendDelay { delta_ms, author })
}

fn format_delta(delta_ms: u64, show_millis: bool) -> String {
    let parts = [
        (delta_ms / DAY_MS as u64, "day"),
        (delta_ms / 3_600_000 % 24, "hour"),
        (delta_ms / 60_000 % 60, "minute"),
        (delta_ms / 1000 % 60, "second"),
        (delta_ms % 1000, "millisecond"),
    ];
    let last_joiner = if show_millis { "millisecond" } else { "second" };
    let mut text = String::new();
    for (amount, unit) in parts {
        if amount == 0 {
            continue;
        }
        if !text.is_empty() {
            text.push_str(if unit == last_joiner { " and " } else { " " });
        }
        text.push_str(&format!("{amount} {unit}{}", if amount > 1 { "s" } else { "" }));
    }
    if text.is_empty() {
        "0 seconds".to_owned()
    } else {
        text
    }
}

pub(super) fn tooltip_text(delay: SendDelay, ctx: &PluginContext<'_>) -> Option<String> {
    if ctx.bool("ignoreSelf") && delay.author.is_some_and(crate::plugins::api::is_own_account) {
        return None;
    }
    let show_millis = ctx.bool("showMillis");
    let mut delta = delay.delta_ms;
    if !show_millis {
        delta = (((delta as f64 / 1000.0) + 0.5).floor() as i64) * 1000;
    }
    let mut kotlin = false;
    if -delta >= DISCORD_KOTLIN_DELAY_MS - DAY_MS {
        kotlin = ctx.bool("detectDiscordKotlin");
        delta += DISCORD_KOTLIN_DELAY_MS;
    }
    let abs = delta.unsigned_abs();
    let threshold_ms = ctx.f64("latency") * 1000.0;
    let slow = abs as f64 >= threshold_ms;
    if !slow && !kotlin {
        return None;
    }
    if !slow {
        return Some("User is suspected to be on an old Discord Android client".to_owned());
    }
    let duration = format_delta(abs, show_millis);
    let mut text = if delta < 0 {
        format!("This user's clock is {duration} ahead.")
    } else {
        format!("This message was sent with a delay of {duration}.")
    };
    if kotlin {
        text.push_str(" User is suspected to be on an old Discord Android client.");
    }
    Some(text)
}

impl NativePlugin for MessageLatencyPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_LATENCY_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let mut cache = delays();
        cache.entries.clear();
        cache.order.clear();
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(id) = msg.get("id").and_then(json_str_id).and_then(|i| i.parse().ok()) else {
            return false;
        };
        if let Some(delay) = send_delay(msg) {
            delays().record(id, delay);
        }
        false
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let Some(msg_id) = node
            .id_name()
            .and_then(trailing_snowflake)
            .or_else(|| node.ancestor_number("msg"))
        else {
            return;
        };
        let Some(delay) = delays().entries.get(&msg_id).copied() else {
            return;
        };
        if let Some(text) = tooltip_text(delay, ctx) {
            node.push(&Ui::icon_tip("Clock", text));
        }
    }
}
