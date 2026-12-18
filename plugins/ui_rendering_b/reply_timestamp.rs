use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use phencord_common::local_time::LocalZone;
use serde_json::Value;

use super::helpers::utc_components_from_ms;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, Ui, UiColor, UiNode, UiStyle, UiTarget,
    snowflake_timestamp_ms, trailing_snowflake,
};

const MAX_TRACKED_REPLIES: usize = 1024;
const MS_PER_DAY: i64 = 86_400_000;
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const REPLY_FLOW: UiTarget = UiTarget::IdPrefix("reply-flow-");
const TARGETS: &[UiTarget] = &[REPLY_FLOW];

pub const REPLY_TIMESTAMP_SPEC: PluginSpec = PluginSpec {
    id: "replyTimestamp",
    name: "ReplyTimestamp",
    description: "Shows a timestamp on replied-message previews",
    authors: &["GibsonHF"],
    tags: &["Chat", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0),
    settings: &[],
};

pub struct ReplyTimestampPlugin;

#[derive(Default)]
struct ReplyTimes {
    entries: HashMap<u64, (u64, u64)>,
    order: VecDeque<u64>,
}

static REPLIES: LazyLock<Mutex<ReplyTimes>> = LazyLock::new(Mutex::default);
static ZONE: LazyLock<LocalZone> =
    LazyLock::new(|| LocalZone::load().unwrap_or_else(|| LocalZone::fixed(0)));

fn replies() -> MutexGuard<'static, ReplyTimes> {
    REPLIES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn local_days_and_secs(ms: u64, zone: &LocalZone) -> (i64, i64) {
    let secs = (ms / 1000) as i64;
    let local = secs + zone.utc_offset_at(secs);
    (local.div_euclid(86_400), local.rem_euclid(86_400))
}

fn clock_text(secs_of_day: i64) -> String {
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
    format!("{hour12}:{minute:02} {suffix}")
}

pub fn reply_timestamp_text(reply_ms: u64, base_ms: u64, now_ms: u64, zone: &LocalZone) -> String {
    let (reply_day, secs) = local_days_and_secs(reply_ms, zone);
    let (base_day, _) = local_days_and_secs(base_ms, zone);
    let clock = clock_text(secs);
    let text = if reply_day == base_day {
        clock
    } else {
        let (today, _) = local_days_and_secs(now_ms, zone);
        match today - reply_day {
            0 => format!("Today at {clock}"),
            1 => format!("Yesterday at {clock}"),
            2..=6 => {
                let weekday = WEEKDAYS[(reply_day + 4).rem_euclid(7) as usize];
                format!("Last {weekday} at {clock}")
            }
            _ => {
                let (year, month, day, ..) =
                    utc_components_from_ms((reply_day * MS_PER_DAY).max(0) as u64);
                format!("{month:02}/{day:02}/{year}")
            }
        }
    };
    format!("[{text}]")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl NativePlugin for ReplyTimestampPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &REPLY_TIMESTAMP_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let mut cache = replies();
        cache.entries.clear();
        cache.order.clear();
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let id_of = |value: &Value| value.get("id").and_then(Value::as_str).map(str::to_owned);
        let ids = id_of(msg).zip(msg.get("referenced_message").and_then(id_of));
        let times = ids.and_then(|(id, referenced)| {
            Some((
                id.parse::<u64>().ok()?,
                snowflake_timestamp_ms(&referenced)?,
                snowflake_timestamp_ms(&id)?,
            ))
        });
        let Some((id, reply_ms, base_ms)) = times else {
            return false;
        };
        let mut cache = replies();
        if cache.entries.insert(id, (reply_ms, base_ms)).is_none() {
            cache.order.push_back(id);
            while cache.order.len() > MAX_TRACKED_REPLIES {
                if let Some(old) = cache.order.pop_front() {
                    cache.entries.remove(&old);
                }
            }
        }
        false
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        let candidates = [
            node.ancestor_number("msg"),
            node.id_number(),
            node.id_name().and_then(trailing_snowflake),
        ];
        let Some((reply_ms, base_ms)) = candidates
            .into_iter()
            .flatten()
            .find_map(|id| replies().entries.get(&id).copied())
        else {
            return;
        };
        let text = reply_timestamp_text(reply_ms, base_ms, now_ms(), &ZONE);
        node.push(
            &Ui::text(text)
                .color(UiColor::Muted)
                .size(12.0)
                .styled(UiStyle::new().margin(0.0, 0.0, 0.0, 4.0)),
        );
    }
}
