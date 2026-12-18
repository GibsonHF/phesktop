//! KeepCurrentChannel plugin: tracks the visible pane's channel via the `channel-header` UI tap
//! (once `READY` has mapped channels to guilds/DMs) and deep-links back to it once per process or
//! account switch, restoring only to channels present in the current `READY` / `GUILD_CREATE`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::actions::{self, NavigateStatus};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, UiNode, UiTarget,
};

use super::helpers::{unix_ms_now, MAX_PERSISTED_ENTRIES};
use super::keep_current_channel_store::{
    drop_saved_location, parse_snowflake, persist_store_async, record_channel_inner,
    KeepCurrentChannelPersisted, KEEP_CURRENT_CHANNEL_STATE,
};

pub use super::keep_current_channel_store::{
    keep_current_channel_record, keep_current_channel_restore, SavedChannelLocation,
};

pub static KEEP_CURRENT_CHANNEL_SPEC: PluginSpec = PluginSpec {
    id: "keepCurrentChannel",
    name: "KeepCurrentChannel",
    description: "Attempt to navigate to the channel you were in before switching accounts or loading Discord.",
    authors: &["GibsonHF"],
    tags: &["Utility", "Organisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::LOCAL_STORE.0 | HookCaps::GATEWAY.0 | HookCaps::UI.0),
    settings: &[],
};

const CHANNEL_HEADER: UiTarget = UiTarget::Id("channel-header");
pub(super) const TARGETS: &[UiTarget] = &[CHANNEL_HEADER];

const MAX_TRACKED_GUILDS: usize = 4096;
const MAX_TRACKED_CHANNELS: usize = 16_384;
const HEADER_POLL_DEBOUNCE_MS: u64 = 250;
const AWAITING_READY_TIMEOUT_MS: u64 = 15_000;
const RESTORE_GUARD_WINDOW_MS: u64 = 3_000;
const PENDING_GUILD_WINDOW_MS: u64 = 5_000;

#[derive(Default)]
struct KeepChannelRuntime {
    /// True only after `READY` populated `channel_to_guild`; prevents saving unknown-guild channels
    /// when enabled mid-session.
    channel_map_ready: bool,
    seen_guilds: HashSet<u64>,
    /// Guilds listed with `unavailable: true` in `READY`, awaiting `GUILD_CREATE`.
    unavailable_guilds: HashSet<u64>,
    /// `Some(guild_id)` for guild channels/threads, `None` for DM / group DM channels.
    channel_to_guild: HashMap<u64, Option<u64>>,
    /// Prevents startup `channel-header` frames from clobbering the saved location before `READY`.
    awaiting_ready_since_ms: Option<u64>,
    /// `(target_channel, until_ms)` while a post-`READY` deep link is switching the visible pane.
    restore_guard: Option<(u64, u64)>,
    /// `(guild_id, channel_id, account_id, expires_at_ms)` for a saved channel in an unavailable
    /// guild awaiting its `GUILD_CREATE` payload.
    pending_guild_restore: Option<(u64, u64, Option<String>, u64)>,
}

static KEEP_CURRENT_CHANNEL_ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_HEADER_POLL_MS: AtomicU64 = AtomicU64::new(0);
/// Account user id for which startup/switch restore already ran in this process.
/// `0` = not yet restored; `u64::MAX` = restored once without a numeric user id.
static LAST_RESTORED_USER_ID: AtomicU64 = AtomicU64::new(0);

static RUNTIME: LazyLock<RwLock<KeepChannelRuntime>> =
    LazyLock::new(|| RwLock::new(KeepChannelRuntime::default()));

fn insert_channel_mapping(rt: &mut KeepChannelRuntime, ch_id: u64, guild_id: Option<u64>) {
    if rt.channel_to_guild.contains_key(&ch_id) || rt.channel_to_guild.len() < MAX_TRACKED_CHANNELS
    {
        rt.channel_to_guild.insert(ch_id, guild_id);
    }
}

fn ingest_guild_channels(rt: &mut KeepChannelRuntime, guild_obj: &Value, gid: u64) {
    if rt.seen_guilds.len() < MAX_TRACKED_GUILDS {
        rt.seen_guilds.insert(gid);
    }
    for key in ["channels", "threads"] {
        if let Some(arr) = guild_obj.get(key).and_then(Value::as_array) {
            for ch in arr {
                if let Some(cid) = parse_snowflake(ch.get("id")) {
                    insert_channel_mapping(rt, cid, Some(gid));
                }
            }
        }
    }
}

/// Returns `true` iff `guild_id` was observed as available in `READY` or `GUILD_CREATE`.
pub(super) fn is_guild_seen(guild_id: u64) -> bool {
    RUNTIME
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .seen_guilds
        .contains(&guild_id)
}

/// Route predicate for `actions::navigate`: accepts ONLY a channel present in the current `READY`
/// (guild channel/thread belonging to a seen guild, or DM in `private_channels`).
pub(super) fn is_known_route(guild: Option<u64>, channel_id: u64) -> bool {
    let rt = RUNTIME.read().unwrap_or_else(PoisonError::into_inner);
    match guild {
        Some(gid) => {
            rt.seen_guilds.contains(&gid)
                && rt.channel_to_guild.get(&channel_id) == Some(&Some(gid))
        }
        None => rt.channel_to_guild.get(&channel_id) == Some(&None),
    }
}

/// Records an observed visible channel id strictly after `READY` has mapped channels to guilds/DMs,
/// never saving a channel whose guild is unknown and skipping pre-restore frames.
pub(super) fn record_observed_channel(channel_id: u64) {
    if channel_id == 0 || !KEEP_CURRENT_CHANNEL_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let now_ms = unix_ms_now();
    let mapped = {
        let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(since) = rt.awaiting_ready_since_ms {
            if now_ms.saturating_sub(since) < AWAITING_READY_TIMEOUT_MS {
                return;
            }
            rt.awaiting_ready_since_ms = None;
        }
        if !rt.channel_map_ready {
            return;
        }
        if let Some((target, until)) = rt.restore_guard {
            if channel_id == target || now_ms >= until {
                rt.restore_guard = None;
            } else {
                return;
            }
        }
        rt.channel_to_guild.get(&channel_id).copied()
    };

    // Never save a channel whose guild/DM ownership is not mapped by Gateway.
    let Some(opt_guild) = mapped else {
        return;
    };
    let ch_str = channel_id.to_string();
    let guild_str = opt_guild.map(|g| g.to_string());
    let acct = crate::plugins::api::current_user_id().map(|id| id.to_string());
    if let Some(val) =
        record_channel_inner(acct.as_deref(), guild_str.as_deref(), &ch_str, now_ms, None, true)
    {
        persist_store_async(val);
    }
}

/// Debounced `channel-header` layout handler that queries the visible pane's channel via actions.
pub(super) fn poll_visible_channel_from_header() {
    if !KEEP_CURRENT_CHANNEL_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let now_ms = unix_ms_now();
    let prev = LAST_HEADER_POLL_MS.load(Ordering::Acquire);
    if prev != 0 && now_ms.saturating_sub(prev) < HEADER_POLL_DEBOUNCE_MS {
        return;
    }
    if LAST_HEADER_POLL_MS
        .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let skip = {
        let rt = RUNTIME.read().unwrap_or_else(PoisonError::into_inner);
        !rt.channel_map_ready
            || rt
                .awaiting_ready_since_ms
                .is_some_and(|since| now_ms.saturating_sub(since) < AWAITING_READY_TIMEOUT_MS)
    };
    if skip {
        return;
    }
    let _ = actions::visible_channel(|ch| {
        if let Some(ch_id) = ch {
            record_observed_channel(ch_id);
        }
    });
}

fn attempt_restore(loc: &SavedChannelLocation, acct: Option<&str>, now_ms: u64) {
    let Ok(ch_id) = loc.channel_id.trim().parse::<u64>() else {
        drop_saved_location(acct, &loc.channel_id);
        return;
    };
    if ch_id == 0 {
        drop_saved_location(acct, &loc.channel_id);
        return;
    }
    let saved_guild = loc
        .guild_id
        .as_deref()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&g| g != 0);

    // If the saved guild is currently marked `unavailable: true` in READY, defer until GUILD_CREATE.
    if let Some(gid) = saved_guild {
        let is_unavail = RUNTIME
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .unavailable_guilds
            .contains(&gid);
        if is_unavail {
            let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
            rt.pending_guild_restore = Some((
                gid,
                ch_id,
                acct.map(str::to_owned),
                now_ms.saturating_add(PENDING_GUILD_WINDOW_MS),
            ));
            log::debug!(
                "keepCurrentChannel: deferred restore for unavailable guild {gid} (channel {ch_id})"
            );
            return;
        }
    }

    // Never build an `@me` path for a channel READY did not map as a DM, and never navigate to
    // deleted channels or gone guilds.
    let path = match saved_guild {
        Some(gid) => format!("/channels/{gid}/{ch_id}"),
        None => format!("/channels/@me/{ch_id}"),
    };
    match actions::navigate(&path, is_known_route) {
        NavigateStatus::Queued => {
            let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
            rt.restore_guard = Some((ch_id, now_ms.saturating_add(RESTORE_GUARD_WINDOW_MS)));
            rt.pending_guild_restore = None;
            log::info!("keepCurrentChannel: restoring {path}");
        }
        NavigateStatus::Refused => {
            drop_saved_location(acct, &loc.channel_id);
            log::debug!(
                "keepCurrentChannel: saved location {path} not present in current READY; dropped"
            );
        }
        NavigateStatus::QueueFull => {
            log::warn!("keepCurrentChannel: action queue full; skipping restore for {path}");
        }
        NavigateStatus::Unavailable => {
            log::debug!("keepCurrentChannel: actions unavailable; skipping restore for {path}");
        }
    }
}

pub(super) struct KeepCurrentChannelPlugin;

impl NativePlugin for KeepCurrentChannelPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &KEEP_CURRENT_CHANNEL_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        if let Ok(mut loaded) =
            serde_json::from_value::<KeepCurrentChannelPersisted>(ctx.load_store())
        {
            loaded.enforce_caps(MAX_PERSISTED_ENTRIES);
            *KEEP_CURRENT_CHANNEL_STATE
                .write()
                .unwrap_or_else(PoisonError::into_inner) = loaded;
        }
        let has_saved = KEEP_CURRENT_CHANNEL_STATE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .has_any();
        {
            let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
            // Mid-session enable starts with `channel_map_ready = false` until the next `READY`
            // so guild channels are never saved with `guild_id = null`.
            rt.channel_map_ready = false;
            rt.awaiting_ready_since_ms =
                (has_saved && crate::plugins::api::current_user_id().is_none()).then(unix_ms_now);
            rt.restore_guard = None;
            rt.pending_guild_restore = None;
        }
        LAST_HEADER_POLL_MS.store(0, Ordering::Release);
        KEEP_CURRENT_CHANNEL_ENABLED.store(true, Ordering::Release);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        KEEP_CURRENT_CHANNEL_ENABLED.store(false, Ordering::Release);
        LAST_HEADER_POLL_MS.store(0, Ordering::Release);
        *KEEP_CURRENT_CHANNEL_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = KeepCurrentChannelPersisted::default();
        *RUNTIME.write().unwrap_or_else(PoisonError::into_inner) = KeepChannelRuntime::default();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        if node.target() != CHANNEL_HEADER {
            return;
        }
        poll_visible_channel_from_header();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        match event {
            "READY" => {
                let ready_uid = parse_snowflake(data.get("user").and_then(|u| u.get("id")))
                    .or_else(crate::plugins::api::current_user_id);
                let acct = ready_uid.map(|id| id.to_string());
                {
                    let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
                    *rt = KeepChannelRuntime {
                        channel_map_ready: true,
                        ..KeepChannelRuntime::default()
                    };
                    if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                        for g in guilds {
                            let Some(gid) = parse_snowflake(g.get("id")) else {
                                continue;
                            };
                            if g.get("unavailable").and_then(Value::as_bool) == Some(true) {
                                if rt.unavailable_guilds.len() < MAX_TRACKED_GUILDS {
                                    rt.unavailable_guilds.insert(gid);
                                }
                                continue;
                            }
                            ingest_guild_channels(&mut rt, g, gid);
                        }
                    }
                    if let Some(dms) = data.get("private_channels").and_then(Value::as_array) {
                        for dm in dms {
                            if let Some(cid) = parse_snowflake(dm.get("id")) {
                                insert_channel_mapping(&mut rt, cid, None);
                            }
                        }
                    }
                }
                // Restore once per process and again only when the READY user id changes.
                let should_restore = match ready_uid {
                    Some(uid) => LAST_RESTORED_USER_ID.swap(uid, Ordering::AcqRel) != uid,
                    None => LAST_RESTORED_USER_ID.swap(u64::MAX, Ordering::AcqRel) == 0,
                };
                if should_restore {
                    if let Some(saved) = keep_current_channel_restore(acct.as_deref()) {
                        attempt_restore(&saved, acct.as_deref(), unix_ms_now());
                    }
                } else {
                    log::debug!(
                        "keepCurrentChannel: skipping restore on re-identify for same account"
                    );
                }
            }
            "GUILD_CREATE" => {
                if data.get("unavailable").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                let Some(gid) = parse_snowflake(data.get("id")) else {
                    return;
                };
                let now_ms = unix_ms_now();
                let pending = {
                    let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
                    rt.unavailable_guilds.remove(&gid);
                    ingest_guild_channels(&mut rt, data, gid);
                    match rt.pending_guild_restore.take() {
                        Some((pg, ch, acct, exp)) if pg == gid && now_ms <= exp => Some((ch, acct)),
                        other => {
                            rt.pending_guild_restore = other;
                            None
                        }
                    }
                };
                if let Some((ch_id, acct)) = pending {
                    let path = format!("/channels/{gid}/{ch_id}");
                    match actions::navigate(&path, is_known_route) {
                        NavigateStatus::Queued => {
                            let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
                            rt.restore_guard =
                                Some((ch_id, now_ms.saturating_add(RESTORE_GUARD_WINDOW_MS)));
                            log::info!("keepCurrentChannel: restored {path} after GUILD_CREATE");
                        }
                        NavigateStatus::Refused => {
                            drop_saved_location(acct.as_deref(), &ch_id.to_string());
                            log::debug!(
                                "keepCurrentChannel: channel {ch_id} missing from GUILD_CREATE {gid}; dropped"
                            );
                        }
                        NavigateStatus::QueueFull => {
                            log::warn!(
                                "keepCurrentChannel: action queue full; skipping GUILD_CREATE restore for {path}"
                            );
                        }
                        NavigateStatus::Unavailable => {
                            log::debug!(
                                "keepCurrentChannel: actions unavailable; skipping GUILD_CREATE restore for {path}"
                            );
                        }
                    }
                }
            }
            "GUILD_DELETE" => {
                if data.get("unavailable").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                if let Some(gid) = parse_snowflake(data.get("id")) {
                    let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
                    rt.seen_guilds.remove(&gid);
                    rt.unavailable_guilds.remove(&gid);
                    rt.channel_to_guild.retain(|_, g| *g != Some(gid));
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                if let Some(cid) = parse_snowflake(data.get("id")) {
                    let gid = parse_snowflake(data.get("guild_id"));
                    let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
                    insert_channel_mapping(&mut rt, cid, gid);
                }
            }
            "CHANNEL_DELETE" => {
                if let Some(cid) = parse_snowflake(data.get("id")) {
                    let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
                    rt.channel_to_guild.remove(&cid);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub(super) fn reset_test_guards() {
    LAST_HEADER_POLL_MS.store(0, Ordering::Release);
    LAST_RESTORED_USER_ID.store(0, Ordering::Release);
}

#[cfg(test)]
pub(super) fn has_awaiting_ready_guard_for_tests() -> bool {
    RUNTIME
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .awaiting_ready_since_ms
        .is_some()
}

#[cfg(test)]
pub(super) fn seed_channel_map_ready_for_tests(ch_id: u64, guild_id: Option<u64>) {
    let mut rt = RUNTIME.write().unwrap_or_else(PoisonError::into_inner);
    rt.channel_map_ready = true;
    rt.channel_to_guild.insert(ch_id, guild_id);
}
