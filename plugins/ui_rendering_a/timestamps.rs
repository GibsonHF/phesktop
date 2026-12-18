use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, UiTarget, UiText};

const MAX_TRACKED_MESSAGES: usize = 1024;
const MS_PER_DAY: f64 = 86_400_000.0;

const MESSAGE_ROW: UiTarget = UiTarget::Id("msg");
const SCOPES: &[UiTarget] = &[MESSAGE_ROW];

pub const DONT_ROUND_MY_TIMESTAMPS_SPEC: PluginSpec = PluginSpec {
    id: "dontRoundMyTimestamps",
    name: "DontRoundMyTimestamps",
    description: "Always rounds relative timestamps down, so 7.6y becomes 7y instead of 8y",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0),
    settings: &[],
};

pub struct DontRoundMyTimestampsPlugin;

#[derive(Default)]
struct TagCache {
    entries: HashMap<u64, Vec<i64>>,
    order: VecDeque<u64>,
}

static TAGS: LazyLock<Mutex<TagCache>> = LazyLock::new(Mutex::default);

fn tags() -> MutexGuard<'static, TagCache> {
    TAGS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn relative_tags(content: &str) -> Vec<i64> {
    let mut found = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("<t:") {
        rest = &rest[start + 3..];
        let Some(end) = rest.find('>') else {
            break;
        };
        if let Some(secs) = rest[..end].strip_suffix(":R").and_then(|s| s.parse().ok()) {
            found.push(secs);
        }
    }
    found
}

fn relative_amount(diff_ms: i64, round: fn(f64) -> f64) -> String {
    let ms = diff_ms.unsigned_abs() as f64;
    let seconds = round(ms / 1000.0);
    let minutes = round(ms / 60_000.0);
    let hours = round(ms / 3_600_000.0);
    let days = round(ms / MS_PER_DAY);
    let months = round(ms / MS_PER_DAY * 4800.0 / 146_097.0);
    let years = round(ms / MS_PER_DAY * 4800.0 / 146_097.0 / 12.0);
    if seconds <= 44.0 {
        "a few seconds".to_owned()
    } else if minutes <= 1.0 {
        "a minute".to_owned()
    } else if minutes < 45.0 {
        format!("{minutes} minutes")
    } else if hours <= 1.0 {
        "an hour".to_owned()
    } else if hours < 22.0 {
        format!("{hours} hours")
    } else if days <= 1.0 {
        "a day".to_owned()
    } else if days < 26.0 {
        format!("{days} days")
    } else if months <= 1.0 {
        "a month".to_owned()
    } else if months < 11.0 {
        format!("{months} months")
    } else if years <= 1.0 {
        "a year".to_owned()
    } else {
        format!("{years} years")
    }
}

pub fn relative_text(target_ms: i64, now_ms: i64, round: fn(f64) -> f64) -> String {
    let amount = relative_amount(target_ms - now_ms, round);
    if target_ms > now_ms {
        format!("in {amount}")
    } else {
        format!("{amount} ago")
    }
}

fn round_half_up(value: f64) -> f64 {
    (value + 0.5).floor()
}

pub fn unrounded_replacement(text: &str, tag_secs: &[i64], now_ms: i64) -> Option<String> {
    tag_secs.iter().find_map(|&secs| {
        let target_ms = secs.checked_mul(1000)?;
        if relative_text(target_ms, now_ms, round_half_up) != text {
            return None;
        }
        let floored = relative_text(target_ms, now_ms, f64::floor);
        (floored != text).then_some(floored)
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl NativePlugin for DontRoundMyTimestampsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &DONT_ROUND_MY_TIMESTAMPS_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let mut cache = tags();
        cache.entries.clear();
        cache.order.clear();
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let id = msg
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<u64>().ok());
        let found = msg
            .get("content")
            .and_then(Value::as_str)
            .map(relative_tags)
            .unwrap_or_default();
        let (Some(id), false) = (id, found.is_empty()) else {
            return false;
        };
        let mut cache = tags();
        if cache.entries.insert(id, found).is_none() {
            cache.order.push_back(id);
            while cache.order.len() > MAX_TRACKED_MESSAGES {
                if let Some(old) = cache.order.pop_front() {
                    cache.entries.remove(&old);
                }
            }
        }
        false
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        SCOPES
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, _ctx: &PluginContext<'_>) {
        if !text.text().ends_with(" ago") && !text.text().starts_with("in ") {
            return;
        }
        let Some(msg_id) = text.ancestor_number("msg") else {
            return;
        };
        let Some(found) = tags().entries.get(&msg_id).cloned() else {
            return;
        };
        if let Some(floored) = unrounded_replacement(text.text(), &found, now_ms()) {
            text.set_text(&floored);
        }
    }
}
