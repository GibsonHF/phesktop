//! Shared Gateway-backed typing, channel-row, and role-colour caches for `TypingIndicator` and
//! `TypingTweaks`. Keeping indicator and role-colour caches separate ensures disabling one plugin
//! never wipes state belonging to the other.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::plugins::api::actions::{self, StoreChannel};
use crate::plugins::api::{is_own_account, PluginContext};
use crate::plugins::people::directory;

use super::helpers::{unix_ms_now, MAX_CACHE_ENTRIES};
use super::typing_display::{filter_channel_typers, TypingUserInfo};

/// Typing entries expire after Discord's 10-second typing window.
pub(super) const TYPING_WINDOW_MS: u64 = 10_000;
const MAX_CHANNEL_MAP: usize = 2048;
const CHANNEL_REQUEST_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_CHANNEL_REQUESTS: usize = 256;

#[derive(Default)]
struct IndicatorCache {
    /// `channel_id -> [(user_id, ts_ms)]`
    active_typers: HashMap<u64, Vec<(u64, u64)>>,
    /// `(guild_id, lowercased_channel_name) -> channel_id`
    channel_names: HashMap<(u64, String), u64>,
    /// `(guild_id, el_hash) -> channel_id` learned from `channel-list-box` texts.
    el_hash_to_channel: HashMap<(u64, u64), u64>,
    /// `channel_id -> guild_id` for muted-guild checks.
    channel_guild: HashMap<u64, u64>,
    muted_channels: HashSet<u64>,
    muted_guilds: HashSet<u64>,
    blocked_users: HashSet<u64>,
    ignored_users: HashSet<u64>,
    /// Latest `UiNode::view_id()` seen for each channel row.
    channel_views: HashMap<u64, u64>,
}

static INDICATOR: LazyLock<RwLock<IndicatorCache>> =
    LazyLock::new(|| RwLock::new(IndicatorCache::default()));
static CURRENT_CHANNEL: AtomicU64 = AtomicU64::new(0);
static CHANNEL_REQUESTS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn parse_u64_id(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

pub(super) fn bound_insert<K: Eq + std::hash::Hash + Clone, V>(
    map: &mut HashMap<K, V>,
    k: K,
    v: V,
    max: usize,
) {
    if !map.contains_key(&k) && map.len() >= max {
        if let Some(evict) = map.keys().next().cloned() {
            map.remove(&evict);
        }
    }
    map.insert(k, v);
}

pub(super) fn record_current_channel(channel_id: u64) {
    if channel_id != 0 {
        CURRENT_CHANNEL.store(channel_id, Ordering::Relaxed);
    }
}

pub(super) fn record_channel_view(channel_id: u64, view_id: u64) {
    if channel_id == 0 || view_id == 0 {
        return;
    }
    let mut cache = INDICATOR.write().unwrap_or_else(PoisonError::into_inner);
    bound_insert(&mut cache.channel_views, channel_id, view_id, MAX_CHANNEL_MAP);
}

/// Latest `ElementId::View` recorded for `channel_id` from its channel row's own path.
pub fn tracked_channel_view(channel_id: u64) -> Option<u64> {
    INDICATOR
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .channel_views
        .get(&channel_id)
        .copied()
}

/// Maps a channel list row `(guild_id, el_hash)` to its snowflake `channel_id` using the visible
/// channel name text inside `channel-list-box`.
pub(super) fn learn_channel_el(guild_id: u64, name_text: &str, el_hash: u64) -> Option<u64> {
    let key = name_text.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let mut cache = INDICATOR.write().unwrap_or_else(PoisonError::into_inner);
    let cid = *cache.channel_names.get(&(guild_id, key))?;
    bound_insert(
        &mut cache.el_hash_to_channel,
        (guild_id, el_hash),
        cid,
        MAX_CHANNEL_MAP,
    );
    Some(cid)
}

/// Resolves the snowflake channel id for a guild text/forum row (`el#<hash>`), using the learned
/// hash map or falling back to an accessibility label such as `"general (text channel)"`.
pub(super) fn resolve_el_channel(guild_id: u64, el_hash: u64, label: Option<&str>) -> Option<u64> {
    let cache = INDICATOR.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(&cid) = cache.el_hash_to_channel.get(&(guild_id, el_hash)) {
        return Some(cid);
    }
    let raw = label?.trim();
    let name = raw.split(" (").next().unwrap_or(raw).trim().to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    cache.channel_names.get(&(guild_id, name)).copied()
}

fn learn_store_channels(guild_id: u64, channels: Vec<StoreChannel>) {
    let mut cache = INDICATOR.write().unwrap_or_else(PoisonError::into_inner);
    for channel in channels {
        let Some(name) = channel.name.as_deref().map(|n| n.trim().to_ascii_lowercase()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        bound_insert(&mut cache.channel_names, (guild_id, name), channel.id, MAX_CHANNEL_MAP);
        bound_insert(&mut cache.channel_guild, channel.id, guild_id, MAX_CHANNEL_MAP);
    }
}

/// Phoenix's `READY` carries no channel names, so the names of a guild are read from the client's
/// own store, at most once per cooldown and guild.
pub(super) fn request_guild_channels(guild_id: u64) {
    {
        let mut asked = CHANNEL_REQUESTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if asked
            .get(&guild_id)
            .is_some_and(|at| at.elapsed() < CHANNEL_REQUEST_COOLDOWN)
        {
            return;
        }
        if asked.len() >= MAX_CHANNEL_REQUESTS {
            asked.retain(|_, at| at.elapsed() < CHANNEL_REQUEST_COOLDOWN);
        }
        asked.insert(guild_id, Instant::now());
    }
    actions::read(
        move |view| {
            view.guild(guild_id)
                .map(|guild| {
                    guild
                        .channel_ids
                        .into_iter()
                        .filter_map(|id| view.channel(id))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        },
        move |channels| {
            if let Some(channels) = channels.filter(|channels| !channels.is_empty()) {
                learn_store_channels(guild_id, channels);
                crate::ui_tap::request_refresh();
            }
        },
    );
}

/// Active typing user IDs for `channel_id` (as strings) within the 10-second typing window.
pub(super) fn active_typers_str(channel_id: &str) -> Vec<String> {
    let Ok(cid) = channel_id.trim().parse::<u64>() else {
        return Vec::new();
    };
    let now = unix_ms_now();
    INDICATOR
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .active_typers
        .get(&cid)
        .map(|list| {
            list.iter()
                .filter(|(_, ts)| now.saturating_sub(*ts) <= TYPING_WINDOW_MS)
                .map(|(u, _)| u.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn typer_info(cache: &IndicatorCache, guild_id: Option<u64>, user_id: u64) -> TypingUserInfo {
    if let Some(guild_id) = guild_id {
        directory::ensure_roles(guild_id);
    }
    let role_color = guild_id
        .and_then(|guild_id| directory::role_color(guild_id, user_id))
        .map(|rgb| format!("#{rgb:06x}"));
    TypingUserInfo {
        user_id: user_id.to_string(),
        display_name: directory::display_name(guild_id, user_id),
        avatar_url: Some(directory::avatar_url(guild_id, user_id, 64)),
        role_color,
        is_blocked: cache.blocked_users.contains(&user_id),
        is_ignored: cache.ignored_users.contains(&user_id),
    }
}

/// Everyone typing in `channel_id` within the typing window, without the settings filters.
pub(super) fn active_typers(channel_id: u64) -> Vec<TypingUserInfo> {
    let now = unix_ms_now();
    let cache = INDICATOR.read().unwrap_or_else(PoisonError::into_inner);
    let guild_id = cache.channel_guild.get(&channel_id).copied();
    cache
        .active_typers
        .get(&channel_id)
        .into_iter()
        .flatten()
        .filter(|(user_id, ts)| {
            now.saturating_sub(*ts) <= TYPING_WINDOW_MS && !is_own_account(*user_id)
        })
        .map(|&(user_id, _)| typer_info(&cache, guild_id, user_id))
        .collect()
}

/// Typers Vencord's `TypingTweaks` lists: nobody blocked or ignored.
pub(super) fn tweaks_typers(channel_id: u64) -> Vec<TypingUserInfo> {
    active_typers(channel_id)
        .into_iter()
        .filter(|u| !u.is_blocked && !u.is_ignored)
        .collect()
}

/// Active typing users for `channel_id` filtered against `TypingIndicator` settings.
pub(super) fn visible_typers_for_channel(
    channel_id: u64,
    ctx: &PluginContext<'_>,
) -> Vec<TypingUserInfo> {
    let raw_typers = active_typers(channel_id);
    if raw_typers.is_empty() {
        return Vec::new();
    }
    let cur = CURRENT_CHANNEL.load(Ordering::Relaxed);
    let current_str = (cur != 0).then(|| cur.to_string());
    let muted = {
        let cache = INDICATOR.read().unwrap_or_else(PoisonError::into_inner);
        cache.muted_channels.contains(&channel_id)
            || cache
                .channel_guild
                .get(&channel_id)
                .is_some_and(|gid| cache.muted_guilds.contains(gid))
    };
    let ch_str = channel_id.to_string();
    filter_channel_typers(&ch_str, current_str.as_deref(), muted, &raw_typers, ctx)
}

/// Ingests Gateway events for `TypingIndicator`. Returns `Some(channel_id)` when active typers
/// changed for a channel.
pub(super) fn ingest_indicator_gateway(event: &str, data: &Value) -> Option<u64> {
    let mut cache = INDICATOR.write().unwrap_or_else(PoisonError::into_inner);
    match event {
        "READY" => {
            ingest_ready_indicator(&mut cache, data);
            None
        }
        "GUILD_CREATE" => {
            ingest_guild_channels(&mut cache, data);
            None
        }
        "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
            if let (Some(cid), Some(gid), Some(name)) = (
                data.get("id").and_then(parse_u64_id),
                data.get("guild_id").and_then(parse_u64_id),
                data.get("name").and_then(Value::as_str),
            ) {
                let lower = name.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    bound_insert(&mut cache.channel_names, (gid, lower), cid, MAX_CHANNEL_MAP);
                    bound_insert(&mut cache.channel_guild, cid, gid, MAX_CHANNEL_MAP);
                }
            }
            None
        }
        "CHANNEL_DELETE" => {
            if let Some(cid) = data.get("id").and_then(parse_u64_id) {
                cache.active_typers.remove(&cid);
                cache.channel_views.remove(&cid);
                cache.channel_guild.remove(&cid);
            }
            None
        }
        "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => {
            ingest_relationship(&mut cache, data);
            None
        }
        "RELATIONSHIP_REMOVE" => {
            if let Some(uid) = data
                .get("user_id")
                .or_else(|| data.get("id"))
                .and_then(parse_u64_id)
            {
                cache.blocked_users.remove(&uid);
                cache.ignored_users.remove(&uid);
            }
            None
        }
        "TYPING_START" => record_typing_start(&mut cache, data),
        "MESSAGE_CREATE" => clear_typer_on_message(&mut cache, data),
        _ => None,
    }
}

fn ingest_ready_indicator(cache: &mut IndicatorCache, data: &Value) {
    if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
        for g in guilds {
            ingest_guild_channels(cache, g);
        }
    }
    if let Some(rels) = data
        .get("relationships")
        .and_then(Value::as_array)
        .filter(|rels| !rels.is_empty())
    {
        cache.blocked_users.clear();
        cache.ignored_users.clear();
        for r in rels {
            ingest_relationship(cache, r);
        }
    }
    if let Some(entries) = data
        .get("user_guild_settings")
        .and_then(|s| s.get("entries"))
        .and_then(Value::as_array)
    {
        for entry in entries {
            if entry.get("muted").and_then(Value::as_bool) == Some(true) {
                if let Some(gid) = entry.get("guild_id").and_then(parse_u64_id) {
                    cache.muted_guilds.insert(gid);
                }
            }
            if let Some(overrides) = entry.get("channel_overrides").and_then(Value::as_array) {
                for ov in overrides {
                    if ov.get("muted").and_then(Value::as_bool) == Some(true) {
                        if let Some(cid) = ov.get("channel_id").and_then(parse_u64_id) {
                            cache.muted_channels.insert(cid);
                        }
                    }
                }
            }
        }
    }
}

fn ingest_guild_channels(cache: &mut IndicatorCache, guild: &Value) {
    let Some(gid) = guild.get("id").and_then(parse_u64_id) else {
        return;
    };
    let Some(channels) = guild.get("channels").and_then(Value::as_array) else {
        return;
    };
    for ch in channels {
        if let (Some(cid), Some(name)) = (
            ch.get("id").and_then(parse_u64_id),
            ch.get("name").and_then(Value::as_str),
        ) {
            let lower = name.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                bound_insert(&mut cache.channel_names, (gid, lower), cid, MAX_CHANNEL_MAP);
                bound_insert(&mut cache.channel_guild, cid, gid, MAX_CHANNEL_MAP);
            }
        }
    }
}

fn ingest_relationship(cache: &mut IndicatorCache, rel: &Value) {
    let Some(uid) = rel
        .get("user_id")
        .or_else(|| rel.get("id"))
        .and_then(parse_u64_id)
    else {
        return;
    };
    if rel.get("type").and_then(Value::as_u64) == Some(2) {
        cache.blocked_users.insert(uid);
    } else {
        cache.blocked_users.remove(&uid);
    }
    if rel.get("user_ignored").and_then(Value::as_bool) == Some(true) {
        cache.ignored_users.insert(uid);
    } else {
        cache.ignored_users.remove(&uid);
    }
}

fn clear_typer_on_message(cache: &mut IndicatorCache, data: &Value) -> Option<u64> {
    let cid = data.get("channel_id").and_then(parse_u64_id)?;
    let uid = data
        .get("author")
        .and_then(|a| a.get("id"))
        .and_then(parse_u64_id)?;
    let list = cache.active_typers.get_mut(&cid)?;
    let before = list.len();
    list.retain(|&(u, _)| u != uid);
    let changed = list.len() != before;
    if list.is_empty() {
        cache.active_typers.remove(&cid);
    }
    changed.then_some(cid)
}

fn record_typing_start(cache: &mut IndicatorCache, data: &Value) -> Option<u64> {
    let cid = data.get("channel_id").and_then(parse_u64_id)?;
    let uid = data.get("user_id").and_then(parse_u64_id)?;
    if let Some(gid) = data.get("guild_id").and_then(parse_u64_id) {
        bound_insert(&mut cache.channel_guild, cid, gid, MAX_CHANNEL_MAP);
    }
    let now = unix_ms_now();
    if !cache.active_typers.contains_key(&cid) && cache.active_typers.len() >= MAX_CACHE_ENTRIES {
        if let Some(evict) = cache.active_typers.keys().next().copied() {
            cache.active_typers.remove(&evict);
        }
    }
    let list = cache.active_typers.entry(cid).or_default();
    list.retain(|(u, ts)| *u != uid && now.saturating_sub(*ts) <= TYPING_WINDOW_MS);
    if list.len() < 16 {
        list.push((uid, now));
    }
    Some(cid)
}

pub(super) fn clear_indicator_state() {
    let mut cache = INDICATOR.write().unwrap_or_else(PoisonError::into_inner);
    cache.active_typers.clear();
    cache.el_hash_to_channel.clear();
    cache.channel_views.clear();
}

#[cfg(test)]
pub(super) fn reset_all_for_tests() {
    *INDICATOR.write().unwrap_or_else(PoisonError::into_inner) = IndicatorCache::default();
    super::typing_roles::reset_roles_for_tests();
    CURRENT_CHANNEL.store(0, Ordering::Relaxed);
}
