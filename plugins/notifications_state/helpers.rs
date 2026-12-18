//! Shared bounds, bounded map helpers, and time utilities for `notifications_state`.

use std::collections::BTreeMap;

use crate::plugins::api::PluginContext;

pub(super) const MAX_CACHE_ENTRIES: usize = 4096;
pub(super) const MAX_PERSISTED_ENTRIES: usize = 2048;
pub(super) const MAX_CRASH_ERROR_CHARS: usize = 256;
pub(super) const MAX_RELATIONSHIP_NAME_CHARS: usize = 128;

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub(super) fn cap_btree_len<V>(map: &mut BTreeMap<String, V>, max_entries: usize) {
    while map.len() > max_entries {
        if map.pop_first().is_none() {
            break;
        }
    }
}

/// Evicts oldest keys until `map.len() < max_entries` before inserting `key`.
pub(super) fn cap_btree_before_insert<V>(map: &mut BTreeMap<String, V>, key: &str, max_entries: usize) {
    if !map.contains_key(key) {
        while map.len() >= max_entries {
            if map.pop_first().is_none() {
                break;
            }
        }
    }
}

pub(super) fn read_select_u8(ctx: &PluginContext<'_>, key: &str, default: u8) -> u8 {
    if let Some(raw) = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get(key))
    {
        if let Some(n) = raw.as_u64() {
            return n.min(u64::from(u8::MAX)) as u8;
        }
        if let Some(s) = raw.as_str() {
            if let Ok(n) = s.trim().parse::<u8>() {
                return n;
            }
        }
    }
    ctx.str(key).trim().parse::<u8>().unwrap_or(default)
}

pub(super) fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
