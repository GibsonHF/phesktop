//! Shared setting, JSON, timestamp, and bounded-map helpers for `ui_rendering_b`.

use std::collections::{BTreeMap, VecDeque};

use serde_json::Value;

use crate::plugins::api::PluginContext;

/// Reads a `Select` setting value accepting either string or integer JSON values.
pub(super) fn setting_select_value(ctx: &PluginContext<'_>, key: &str) -> String {
    if let Some(val) = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get(key))
    {
        if let Some(s) = val.as_str() {
            return s.to_owned();
        }
        if let Some(i) = val.as_i64() {
            return i.to_string();
        }
        if let Some(u) = val.as_u64() {
            return u.to_string();
        }
        if let Some(f) = val.as_f64() {
            return f.to_string();
        }
    }
    ctx.str(key).to_owned()
}

pub(super) fn non_empty_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn is_escaped(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut k = idx;
    while k > 0 && bytes[k - 1] == b'\\' {
        backslashes += 1;
        k -= 1;
    }
    backslashes % 2 == 1
}

/// Formats UTC epoch milliseconds into `(year, month, day, hour, minute, second)`.
pub(super) fn utc_components_from_ms(ms: u64) -> (i64, u32, u32, u32, u32, u32) {
    let total_secs = ms / 1_000;
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = (total_secs % 86_400) as u32;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's Gregorian civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = y + i64::from(month <= 2);

    (year, month, day, hour, minute, second)
}

pub(super) const MAX_CACHE_ENTRIES: usize = 4096;
pub(super) const MAX_MUTUAL_GDM_TOTAL_EDGES: usize = 8192;
pub(super) const MAX_GDM_CHANNEL_NAME_CHARS: usize = 128;
pub(super) const MAX_FRIEND_NICK_CHARS: usize = 64;
pub(super) const MAX_PRONOUNS_CHARS: usize = 64;
pub(super) const MAX_ID_LEN: usize = 64;

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let truncated: String = iter.by_ref().take(max_chars).collect();
    truncated
}

/// Bounded map with insertion-order FIFO eviction (avoids lexicographical snowflake eviction).
#[derive(Clone, Debug, Default)]
pub(super) struct BoundedStringMap {
    entries: BTreeMap<String, String>,
    order: VecDeque<String>,
}

impl BoundedStringMap {
    #[allow(dead_code)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn get(&self, key: &str) -> Option<&String> {
        self.entries.get(key)
    }

    pub(super) fn insert(&mut self, key: String, val: String, max_entries: usize) -> bool {
        if let Some(existing) = self.entries.get_mut(&key) {
            if *existing == val {
                return false;
            }
            *existing = val;
            return true;
        }
        while self.entries.len() >= max_entries {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.entries.remove(&oldest);
                }
                None => {
                    if self.entries.pop_first().is_none() {
                        break;
                    }
                }
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, val);
        true
    }

    #[allow(dead_code)]
    pub(super) fn remove(&mut self, key: &str) -> Option<String> {
        let removed = self.entries.remove(key);
        if removed.is_some() {
            self.order.retain(|k| k != key);
        }
        removed
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}
