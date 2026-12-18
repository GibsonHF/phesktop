//! BetterSessions plugin: polls `GET /auth/sessions` at most every 5 minutes while enabled,
//! ignores its own session and `"all"`, persists known `id_hash`es across restarts, and emits
//! Discord toasts for newly detected sessions.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugins::api::actions::{self, Method, RestError, ToastKind};
use crate::plugins::api::{
    save_plugin_store_async, HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef,
    SettingKind,
};

use super::helpers::{
    cap_btree_before_insert, cap_btree_len, truncate_chars, MAX_PERSISTED_ENTRIES,
};

/// Hard rate-limit floor: never poll `GET /auth/sessions` faster than once every 5 minutes.
pub const BETTER_SESSIONS_MIN_POLL_MINUTES: u64 = 5;
pub const BETTER_SESSIONS_MIN_POLL_MS: u64 = BETTER_SESSIONS_MIN_POLL_MINUTES * 60_000;

static BETTER_SESSIONS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "backgroundCheck",
        label: "Background Check",
        description: "Check for new sessions in the background, and display notifications when they are detected",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "checkInterval",
        label: "Check Interval",
        description: "How often to check for new sessions in the background (minimum 5 minutes)",
        kind: SettingKind::Number {
            default: 20.0,
            min: 5.0,
            max: 1440.0,
            step: 1.0,
            unit: "min",
        },
        requires_restart: false,
    },
];

pub static BETTER_SESSIONS_SPEC: PluginSpec = PluginSpec {
    id: "betterSessions",
    name: "BetterSessions",
    description: "Polls your active Discord sessions in the background (at most every 5 minutes) and alerts you with a toast when a new login is detected.",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Customisation", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::GATEWAY.0
            | HookCaps::DYNAMIC_THEME.0
            | HookCaps::LOCAL_STORE.0
            | HookCaps::NOTIFICATIONS.0,
    ),
    settings: BETTER_SESSIONS_SETTINGS,
};

/// Active Discord auth session metadata tracked by `BetterSessions`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub id_hash: String,
    pub os: String,
    pub platform: String,
    pub location: String,
    pub last_active_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct BetterSessionsPersisted {
    #[serde(default)]
    initialized: bool,
    #[serde(default)]
    custom_names: BTreeMap<String, String>,
    #[serde(default)]
    known_sessions: BTreeMap<String, SessionSnapshot>,
}

impl BetterSessionsPersisted {
    fn enforce_caps(&mut self) {
        cap_btree_len(&mut self.custom_names, MAX_PERSISTED_ENTRIES);
        while self.known_sessions.len() > MAX_PERSISTED_ENTRIES {
            let Some(oldest) = self
                .known_sessions
                .iter()
                .min_by_key(|(_, s)| s.last_active_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.known_sessions.remove(&oldest);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BetterSessionsPolicy {
    pub active: bool,
    pub background_check: bool,
    pub check_interval_minutes: u64,
}

impl BetterSessionsPolicy {
    pub fn check_interval_ms(&self) -> u64 {
        self.check_interval_minutes
            .max(BETTER_SESSIONS_MIN_POLL_MINUTES)
            .saturating_mul(60_000)
    }
}

#[derive(Default)]
struct BetterSessionsState {
    policy: BetterSessionsPolicy,
    data: BetterSessionsPersisted,
    own_session_ids: BTreeSet<String>,
    ready_seen: bool,
    next_allowed_poll_ms: u64,
    poll_in_flight: bool,
}

static BETTER_SESSIONS_STATE: LazyLock<RwLock<BetterSessionsState>> =
    LazyLock::new(|| RwLock::new(BetterSessionsState::default()));
static POLLER_SYNC: LazyLock<(Mutex<u64>, Condvar)> =
    LazyLock::new(|| (Mutex::new(0), Condvar::new()));

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_ignored_session_id(id_hash: &str, own_ids: &BTreeSet<String>) -> bool {
    let trimmed = id_hash.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") || own_ids.contains(trimmed)
}

/// Returns the current runtime policy for `BetterSessions`.
pub fn better_sessions_policy() -> BetterSessionsPolicy {
    BETTER_SESSIONS_STATE.read().unwrap_or_else(PoisonError::into_inner).policy.clone()
}

/// Saves a user-defined display name for a session hash and persists it to the plugin store.
pub fn better_sessions_set_name(id_hash: &str, custom_name: &str, ctx: Option<&PluginContext<'_>>) {
    let trimmed = custom_name.trim();
    let snapshot_val = {
        let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
        if trimmed.is_empty() {
            st.data.custom_names.remove(id_hash);
        } else {
            cap_btree_before_insert(&mut st.data.custom_names, id_hash, MAX_PERSISTED_ENTRIES);
            st.data.custom_names.insert(id_hash.to_owned(), truncate_chars(trimmed, 128));
        }
        serde_json::to_value(&st.data).ok()
    };
    if let (Some(c), Some(val)) = (ctx, snapshot_val) {
        c.save_store(&val);
    }
}

/// Resolves the custom name for a session hash if one was assigned, otherwise returns `fallback`.
pub fn better_sessions_display_name(id_hash: &str, fallback: &str) -> String {
    BETTER_SESSIONS_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .data
        .custom_names
        .get(id_hash)
        .cloned()
        .unwrap_or_else(|| fallback.to_owned())
}

/// Parses Discord's `GET /auth/sessions` JSON body (`{"user_sessions":[...]}` or bare array).
pub fn parse_auth_sessions_response(bytes: &[u8]) -> Option<Vec<SessionSnapshot>> {
    let val: Value = serde_json::from_slice(bytes).ok()?;
    let items = val.get("user_sessions").and_then(Value::as_array).or_else(|| val.as_array())?;
    let now_ms = now_epoch_ms();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let id_hash = item
            .get("id_hash")
            .or_else(|| item.get("session_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if id_hash.is_empty() { continue; }
        let ci = item.get("client_info");
        let str_field = |k: &str, def: &str| {
            ci.and_then(|c| c.get(k)).and_then(Value::as_str).unwrap_or(def).to_owned()
        };
        let platform = ci
            .and_then(|c| c.get("platform").or_else(|| c.get("client")))
            .and_then(Value::as_str)
            .unwrap_or("desktop")
            .to_owned();
        out.push(SessionSnapshot {
            id_hash,
            os: str_field("os", "unknown"),
            platform,
            location: str_field("location", ""),
            last_active_ms: now_ms,
        });
    }
    Some(out)
}

fn format_new_sessions_toast(new_sessions: &[SessionSnapshot]) -> String {
    if let [sess] = new_sessions {
        let label = format!("{} ({})", sess.platform, sess.os);
        if sess.location.is_empty() {
            format!("New Discord session detected: {label}")
        } else {
            format!("New Discord session detected: {label} - {}", sess.location)
        }
    } else {
        let first = &new_sessions[0];
        format!(
            "{} new Discord sessions detected (including {} ({})).",
            new_sessions.len(),
            first.platform,
            first.os
        )
    }
}

fn save_persisted_store_async(val: Value) {
    save_plugin_store_async(BETTER_SESSIONS_SPEC.id, val);
}

fn apply_reconcile(
    active_sessions: &[SessionSnapshot],
    notify_new: bool,
    emit_toast: bool,
    ctx: Option<&PluginContext<'_>>,
) -> Vec<SessionSnapshot> {
    let (new_sessions, persisted_json) = {
        let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
        let had_baseline = st.data.initialized || !st.data.known_sessions.is_empty();
        let mut newly_seen = Vec::new();
        let mut changed = !st.data.initialized;
        st.data.initialized = true;

        let own_ids = st.own_session_ids.clone();
        for sess in active_sessions {
            if is_ignored_session_id(&sess.id_hash, &own_ids) {
                continue;
            }
            let prev = st.data.known_sessions.get(&sess.id_hash);
            if had_baseline && prev.is_none() {
                newly_seen.push(sess.clone());
            }
            if prev.is_none_or(|p| {
                p.os != sess.os || p.platform != sess.platform || p.location != sess.location
            }) {
                changed = true;
            }
            st.data.known_sessions.insert(sess.id_hash.clone(), sess.clone());
        }
        st.data.enforce_caps();
        let val = changed.then(|| serde_json::to_value(&st.data).ok()).flatten();
        (newly_seen, val)
    };

    if let Some(val) = persisted_json {
        if let Some(c) = ctx {
            c.save_store(&val);
        } else {
            save_persisted_store_async(val);
        }
    }
    if notify_new && !new_sessions.is_empty() {
        let body = format_new_sessions_toast(&new_sessions);
        if emit_toast { let _ = actions::toast(&body, ToastKind::Plain); }
        if let Some(c) = ctx {
            let title = if new_sessions.len() == 1 { "BetterSessions: New Login" } else { "BetterSessions: New Logins" };
            c.notify(title, &body);
        }
    }
    new_sessions
}

/// Reconciles active sessions against previously known sessions, returning newly detected sessions.
pub fn better_sessions_reconcile(
    active_sessions: &[SessionSnapshot],
    ctx: &PluginContext<'_>,
) -> Vec<SessionSnapshot> {
    apply_reconcile(active_sessions, ctx.bool("backgroundCheck"), false, Some(ctx))
}

/// Requests `GET /auth/sessions` if `betterSessions` is active with `backgroundCheck` enabled,
/// `READY` has populated `own_session_ids`, and at least `max(checkInterval, 5 min)` has elapsed.
pub fn better_sessions_poll_if_due(now_ms: u64) -> bool {
    let prev_next = {
        let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
        if !st.policy.active
            || !st.policy.background_check
            || !st.ready_seen
            || st.poll_in_flight
            || now_ms < st.next_allowed_poll_ms
        {
            return false;
        }
        let prev = st.next_allowed_poll_ms;
        let interval = st.policy.check_interval_ms().max(BETTER_SESSIONS_MIN_POLL_MS);
        st.poll_in_flight = true;
        st.next_allowed_poll_ms = now_ms.saturating_add(interval);
        prev
    };
    let queued = actions::rest(Method::Get, "/auth/sessions", None, |res| {
        let (still_active, notify_new) = {
            let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
            st.poll_in_flight = false;
            if let Err(RestError::RateLimited { retry_after }) = &res {
                let extra_ms = (retry_after.max(0.0) * 1000.0).ceil() as u64;
                let floor = now_epoch_ms().saturating_add(extra_ms.max(BETTER_SESSIONS_MIN_POLL_MS));
                st.next_allowed_poll_ms = st.next_allowed_poll_ms.max(floor);
            }
            (st.policy.active, st.policy.background_check)
        };
        if !still_active {
            return;
        }
        match res {
            Ok(resp) if (200..300).contains(&resp.status) => {
                if let Some(snaps) = parse_auth_sessions_response(&resp.body) {
                    let newly = apply_reconcile(&snaps, notify_new, true, None);
                    log::info!(
                        "betterSessions: polled /auth/sessions ({} total, {} new)",
                        snaps.len(),
                        newly.len()
                    );
                }
            }
            Ok(resp) => log::warn!("betterSessions: GET /auth/sessions -> HTTP {}", resp.status),
            Err(err) => log::warn!("betterSessions: GET /auth/sessions failed: {err:?}"),
        }
    });
    if !queued {
        let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
        st.poll_in_flight = false;
        st.next_allowed_poll_ms = prev_next;
        return false;
    }
    true
}

fn start_poller_thread() {
    let gen = {
        let mut g = POLLER_SYNC.0.lock().unwrap_or_else(PoisonError::into_inner);
        *g = g.wrapping_add(1);
        POLLER_SYNC.1.notify_all();
        *g
    };
    let _ = std::thread::Builder::new()
        .name("phencord-better-sessions".to_owned())
        .spawn(move || loop {
            let wait_ms = {
                let st = BETTER_SESSIONS_STATE.read().unwrap_or_else(PoisonError::into_inner);
                if !st.policy.active || !st.policy.background_check {
                    return;
                }
                st.policy.check_interval_ms().max(BETTER_SESSIONS_MIN_POLL_MS)
            };
            let guard = POLLER_SYNC.0.lock().unwrap_or_else(PoisonError::into_inner);
            if *guard != gen {
                return;
            }
            let (guard, _) = POLLER_SYNC
                .1
                .wait_timeout(guard, Duration::from_millis(wait_ms))
                .unwrap_or_else(PoisonError::into_inner);
            if *guard != gen {
                return;
            }
            drop(guard);
            crate::actions::with_plugin_scope("betterSessions", || {
                let _ = better_sessions_poll_if_due(now_epoch_ms());
            });
        });
}

fn stop_poller_thread() {
    let mut g = POLLER_SYNC.0.lock().unwrap_or_else(PoisonError::into_inner);
    *g = g.wrapping_add(1);
    POLLER_SYNC.1.notify_all();
}

pub(super) struct BetterSessionsPlugin;

impl BetterSessionsPlugin {
    fn sync_state(&self, ctx: &PluginContext<'_>, load_persisted: bool) {
        let background_check = ctx.bool("backgroundCheck");
        let check_interval_minutes =
            (ctx.f64("checkInterval").round() as u64).max(BETTER_SESSIONS_MIN_POLL_MINUTES);
        let persisted = load_persisted
            .then(|| serde_json::from_value::<BetterSessionsPersisted>(ctx.load_store()).ok())
            .flatten()
            .map(|mut data| {
                data.enforce_caps();
                data
            });
        {
            let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
            st.policy = BetterSessionsPolicy { active: true, background_check, check_interval_minutes };
            if let Some(data) = persisted {
                st.data = data;
            }
        }
        if background_check { start_poller_thread(); } else { stop_poller_thread(); }
    }
}

impl NativePlugin for BetterSessionsPlugin {
    fn spec(&self) -> &'static PluginSpec { &BETTER_SESSIONS_SPEC }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.sync_state(ctx, true);
        self.sync_theme(ctx);
        // Only poll immediately when `READY` has already populated `own_session_ids` (hot-reload
        // in a live session); cold start waits for `READY` to avoid false-positive own-session toasts.
        let _ = better_sessions_poll_if_due(now_epoch_ms());
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.sync_state(ctx, false);
        self.sync_theme(ctx);
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        match event {
            "READY" => {
                let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
                if !st.policy.active { return; }
                for key in ["auth_session_id_hash", "session_id"] {
                    if let Some(id) = data.get(key).and_then(Value::as_str).map(str::trim) {
                        if !id.is_empty() && !id.eq_ignore_ascii_case("all") {
                            st.own_session_ids.insert(id.to_owned());
                        }
                    }
                }
                st.ready_seen = true;
            }
            "SESSIONS_REPLACE" => {
                let st = BETTER_SESSIONS_STATE.read().unwrap_or_else(PoisonError::into_inner);
                if !st.policy.active || !st.ready_seen { return; }
            }
            _ => return,
        }
        let _ = better_sessions_poll_if_due(now_epoch_ms());
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        stop_poller_thread();
        {
            let mut st = BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner);
            st.policy.active = false;
            st.poll_in_flight = false;
            st.next_allowed_poll_ms = 0;
            // Retain `ready_seen` and `own_session_ids` across hot-reload within the same live
            // Gateway session so re-enabling does not lose the current session identity.
            st.data = BetterSessionsPersisted::default();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: BetterSessions */\n\
             [class*=\"sessionInfoRow\"] [class*=\"sessionMoreButton\"] { opacity: 0.9; }\n\
             .vc-betterSessions-timestamp { font-variant-numeric: tabular-nums; opacity: 0.85; }\n\
             .vc-betterSessions-rename-btn { margin-left: 6px; cursor: pointer; }\n"
                .to_owned(),
        )
    }
}

#[cfg(test)]
pub(crate) fn better_sessions_reset_for_tests() {
    stop_poller_thread();
    *BETTER_SESSIONS_STATE.write().unwrap_or_else(PoisonError::into_inner) =
        BetterSessionsState::default();
}

#[cfg(test)]
pub(crate) fn better_sessions_poll_in_flight_for_tests() -> bool {
    BETTER_SESSIONS_STATE.read().unwrap_or_else(PoisonError::into_inner).poll_in_flight
}
