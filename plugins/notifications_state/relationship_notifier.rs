//! RelationshipNotifier runtime state, gateway observer, and plugin implementation.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Instant;

use serde_json::Value;

use crate::plugins::api::{NativePlugin, PluginContext, PluginSpec};

use super::helpers::MAX_CACHE_ENTRIES;
use super::relationship_guilds::{
    guild_name, ready_guilds, resolved_name, value_id, GUILD_SETTLE_WINDOW,
};
use super::relationship_names::{group_name, id_str, rel_name};
use super::relationship_ready::ready_snapshot;
use super::relationship_notifier_diff::{
    diff_relationship_snapshots, RelationshipRemovalEvent, RelationshipSnapshot,
    RELATIONSHIP_NOTIFIER_SPEC,
};

/// Accounts that keep a snapshot; each signed-in account has its own friends and servers.
const MAX_ACCOUNTS: usize = 8;
/// Removals shown one notification each; more are summed up in one notification.
const MAX_SEPARATE_NOTIFICATIONS: usize = 5;

#[derive(Default)]
struct RelationshipNotifierState {
    /// Snapshot per account id (`0` while the account is unknown).
    snapshots: BTreeMap<u64, RelationshipSnapshot>,
    loaded: bool,
    manually_removed: HashSet<String>,
    /// Guilds of the last snapshot that the last `READY` did not list; they are given until the
    /// guild list has streamed in before they count as removed.
    pending_guilds: BTreeSet<String>,
    ready_at: Option<Instant>,
    guilds_streamed: bool,
    /// Removals recorded for the tests; Phencord has no notice bar to show them in.
    #[cfg(test)]
    pending_notices: Vec<RelationshipRemovalEvent>,
}

impl RelationshipNotifierState {
    fn put_snapshot(&mut self, account: u64, snapshot: RelationshipSnapshot) {
        self.snapshots.insert(account, snapshot);
        while self.snapshots.len() > MAX_ACCOUNTS {
            let Some(evict) = self.snapshots.keys().copied().find(|id| *id != account) else {
                break;
            };
            self.snapshots.remove(&evict);
        }
    }

    fn store_json(&self) -> Value {
        let accounts: serde_json::Map<String, Value> = self
            .snapshots
            .iter()
            .map(|(id, snap)| (id.to_string(), snap.to_json()))
            .collect();
        serde_json::json!({ "accounts": accounts })
    }
}

/// Snapshots saved by `store_json`. A store from before snapshots were kept per account holds one
/// snapshot of an unknown account and is dropped, so the next `READY` only records a baseline.
fn snapshots_from_store(val: Value) -> BTreeMap<u64, RelationshipSnapshot> {
    let Some(accounts) = val.get("accounts").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    accounts
        .iter()
        .filter_map(|(id, snap)| {
            Some((
                id.parse().ok()?,
                RelationshipSnapshot::from_json(snap.clone())?,
            ))
        })
        .take(MAX_ACCOUNTS)
        .collect()
}

/// The account the current gateway event belongs to.
fn current_account() -> u64 {
    crate::plugins::api::current_user_id().unwrap_or(0)
}

static RELATIONSHIP_NOTIFIER_STATE: LazyLock<Mutex<RelationshipNotifierState>> =
    LazyLock::new(|| Mutex::new(RelationshipNotifierState::default()));

/// Marks an entity ID (user/guild/group) as intentionally removed by the local user so the next
/// snapshot sync will not emit a false removal notification.
pub fn relationship_notifier_mark_manual_removal(id: &str) {
    let mut st = RELATIONSHIP_NOTIFIER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !st.manually_removed.contains(id) && st.manually_removed.len() >= MAX_CACHE_ENTRIES {
        if let Some(evict) = st.manually_removed.iter().next().cloned() {
            st.manually_removed.remove(&evict);
        }
    }
    st.manually_removed.insert(id.to_owned());
}

/// Notifications for `events`: one each, those beyond the limit summed up in one.
pub(super) fn removal_notifications(events: &[RelationshipRemovalEvent]) -> Vec<(String, String)> {
    let separate = if events.len() > MAX_SEPARATE_NOTIFICATIONS {
        MAX_SEPARATE_NOTIFICATIONS - 1
    } else {
        events.len()
    };
    let mut out: Vec<(String, String)> = events[..separate]
        .iter()
        .map(|ev| (ev.title.clone(), ev.body.clone()))
        .collect();
    let rest = &events[separate..];
    if !rest.is_empty() {
        let names: Vec<&str> = rest.iter().map(|ev| ev.name.as_str()).collect();
        let summary = super::helpers::truncate_chars(
            &format!("{} more removals: {}", rest.len(), names.join(", ")),
            300,
        );
        out.push(("RelationshipNotifier".to_owned(), summary));
    }
    out
}

fn emit_removal_notifications(events: &[RelationshipRemovalEvent], ctx: &PluginContext<'_>) {
    for (title, body) in removal_notifications(events) {
        ctx.notify(&title, &body);
    }
}

#[cfg(test)]
fn queue_pending_notices(st: &mut RelationshipNotifierState, events: &[RelationshipRemovalEvent]) {
    use super::helpers::MAX_PERSISTED_ENTRIES;
    for ev in events {
        if st.pending_notices.len() >= MAX_PERSISTED_ENTRIES {
            let excess = st.pending_notices.len() - MAX_PERSISTED_ENTRIES + 1;
            st.pending_notices.drain(0..excess);
        }
        st.pending_notices.push(ev.clone());
    }
}

/// Replaces the persisted snapshot, computes removal notifications against the previous snapshot,
/// saves the updated snapshot to `ctx.save_store()`, and dispatches notifications.
pub fn relationship_notifier_sync_snapshot(
    mut current: RelationshipSnapshot,
    offline: bool,
    ctx: &PluginContext<'_>,
) -> Vec<RelationshipRemovalEvent> {
    current.enforce_caps();
    let account = current_account();

    // Load baseline from disk BEFORE holding RELATIONSHIP_NOTIFIER_STATE lock.
    let needs_load = !RELATIONSHIP_NOTIFIER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .loaded;
    let disk_baseline = needs_load.then(|| snapshots_from_store(ctx.load_store()));

    let (events, json) = {
        let mut st = RELATIONSHIP_NOTIFIER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(disk) = disk_baseline.filter(|_| !st.loaded) {
            st.snapshots = disk;
            st.loaded = true;
        }
        let events = match st.snapshots.get(&account) {
            Some(prev) => {
                diff_relationship_snapshots(prev, &current, &st.manually_removed, offline, ctx)
            }
            None => Vec::new(),
        };
        st.manually_removed.clear();
        st.put_snapshot(account, current);
        #[cfg(test)]
        queue_pending_notices(&mut st, &events);
        (events, st.store_json())
    };

    ctx.save_store(&json);
    emit_removal_notifications(&events, ctx);
    events
}

fn sync_gateway_ready_snapshot(
    mut current: RelationshipSnapshot,
    pending_guilds: BTreeSet<String>,
    ctx: &PluginContext<'_>,
) {
    current.enforce_caps();
    let account = current_account();
    let (events, to_persist) = {
        let mut st = RELATIONSHIP_NOTIFIER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let events = match st.snapshots.get(&account) {
            Some(prev) => {
                diff_relationship_snapshots(prev, &current, &st.manually_removed, true, ctx)
            }
            None => Vec::new(),
        };
        st.manually_removed.clear();
        st.pending_guilds = pending_guilds;
        st.ready_at = Some(Instant::now());
        st.guilds_streamed = false;
        let changed = st.snapshots.get(&account) != Some(&current);
        st.put_snapshot(account, current);
        let json = changed.then(|| st.store_json());
        #[cfg(test)]
        queue_pending_notices(&mut st, &events);
        (events, json)
    };
    if let Some(val) = to_persist {
        ctx.save_store_async(val);
    }
    emit_removal_notifications(&events, ctx);
}

fn note_guild_arrival(id: &str) {
    let mut st = RELATIONSHIP_NOTIFIER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    st.pending_guilds.remove(id);
    st.guilds_streamed = true;
}

fn previous_snapshot() -> Option<RelationshipSnapshot> {
    RELATIONSHIP_NOTIFIER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .snapshots
        .get(&current_account())
        .cloned()
}

fn settle_pending_guilds(ctx: &PluginContext<'_>) {
    let (events, json) = {
        let mut st = RELATIONSHIP_NOTIFIER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let settled = st.guilds_streamed
            && st
                .ready_at
                .is_some_and(|at| at.elapsed() >= GUILD_SETTLE_WINDOW);
        if st.pending_guilds.is_empty() || !settled {
            return;
        }
        let pending = std::mem::take(&mut st.pending_guilds);
        let account = current_account();
        let Some(prev) = st.snapshots.get(&account) else {
            return;
        };
        let mut current = prev.clone();
        current.guilds.retain(|id, _| !pending.contains(id));
        let events = diff_relationship_snapshots(prev, &current, &st.manually_removed, true, ctx);
        st.put_snapshot(account, current);
        #[cfg(test)]
        queue_pending_notices(&mut st, &events);
        (events, st.store_json())
    };
    ctx.save_store_async(json);
    emit_removal_notifications(&events, ctx);
}

fn apply_incremental_gateway_update(
    ctx: &PluginContext<'_>,
    mutate: impl FnOnce(&mut RelationshipSnapshot) -> bool,
) {
    let (events, to_persist) = {
        let mut st = RELATIONSHIP_NOTIFIER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let account = current_account();
        let Some(prev) = st.snapshots.get(&account) else {
            return;
        };
        let mut current = prev.clone();
        if !mutate(&mut current) {
            return;
        }
        current.enforce_caps();
        let events = diff_relationship_snapshots(prev, &current, &st.manually_removed, false, ctx);
        let changed = *prev != current;
        st.manually_removed.clear();
        st.put_snapshot(account, current);
        let json = changed.then(|| st.store_json());
        #[cfg(test)]
        queue_pending_notices(&mut st, &events);
        (events, json)
    };
    if let Some(val) = to_persist {
        ctx.save_store_async(val);
    }
    emit_removal_notifications(&events, ctx);
}

#[cfg(test)]
pub fn relationship_notifier_age_ready_for_tests() {
    let mut st = RELATIONSHIP_NOTIFIER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    st.ready_at = Instant::now().checked_sub(GUILD_SETTLE_WINDOW * 2);
}

/// Drains the removals recorded for the tests.
#[cfg(test)]
pub fn relationship_notifier_take_notices() -> Vec<RelationshipRemovalEvent> {
    let mut st = RELATIONSHIP_NOTIFIER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    std::mem::take(&mut st.pending_notices)
}

pub(super) struct RelationshipNotifierPlugin;

impl NativePlugin for RelationshipNotifierPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &RELATIONSHIP_NOTIFIER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let loaded = snapshots_from_store(ctx.load_store());
        let mut st = RELATIONSHIP_NOTIFIER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.snapshots = loaded;
        st.loaded = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = RELATIONSHIP_NOTIFIER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.snapshots.clear();
        st.loaded = false;
        st.manually_removed.clear();
        st.pending_guilds.clear();
        st.ready_at = None;
        st.guilds_streamed = false;
        #[cfg(test)]
        st.pending_notices.clear();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        if event != "READY" {
            settle_pending_guilds(ctx);
        }

        match event {
            "READY" => {
                let previous = previous_snapshot();
                let mut snap = ready_snapshot(data, previous.as_ref());
                let ready = ready_guilds(data, previous.as_ref().map(|p| &p.guilds));
                snap.guilds = ready.known;
                sync_gateway_ready_snapshot(snap, ready.pending, ctx);
            }
            "RELATIONSHIP_ADD" => {
                let Some(id) = id_str(data.get("id")) else {
                    return;
                };
                let name = rel_name(data, &HashMap::new(), &id);
                let kind = data.get("type").and_then(Value::as_u64);
                if kind == Some(2) {
                    // Blocking is the user's own action: forget the person without a notification.
                    relationship_notifier_mark_manual_removal(&id);
                    apply_incremental_gateway_update(ctx, |cur| {
                        cur.friends.remove(&id).is_some()
                            | cur.incoming_requests.remove(&id).is_some()
                            | cur.outgoing_requests.remove(&id).is_some()
                            | cur.blocked.insert(id.clone())
                    });
                    return;
                }
                if !matches!(kind, Some(1 | 3 | 4)) {
                    return;
                }
                apply_incremental_gateway_update(ctx, |cur| {
                    cur.friends.remove(&id);
                    cur.incoming_requests.remove(&id);
                    cur.outgoing_requests.remove(&id);
                    cur.blocked.remove(&id);
                    match kind {
                        Some(1) => {
                            cur.friends.insert(id, name);
                        }
                        Some(3) => {
                            cur.incoming_requests.insert(id, name);
                        }
                        Some(4) => {
                            cur.outgoing_requests.insert(id, name);
                        }
                        _ => return false,
                    }
                    true
                });
            }
            "RELATIONSHIP_REMOVE" => {
                let Some(id) = id_str(data.get("id")) else {
                    return;
                };
                apply_incremental_gateway_update(ctx, |cur| {
                    cur.friends.remove(&id).is_some()
                        | cur.incoming_requests.remove(&id).is_some()
                        | cur.outgoing_requests.remove(&id).is_some()
                        | cur.blocked.remove(&id)
                });
            }
            "GUILD_CREATE" => {
                let Some(id) = value_id(data) else {
                    return;
                };
                note_guild_arrival(&id);
                let name = guild_name(data);
                apply_incremental_gateway_update(ctx, |cur| {
                    let name = resolved_name(cur.guilds.get(&id), &id, name);
                    if cur.guilds.get(&id) == Some(&name) {
                        return false;
                    }
                    cur.guilds.insert(id, name);
                    true
                });
            }
            "GUILD_DELETE" => {
                if data.get("unavailable").and_then(Value::as_bool) == Some(true) {
                    return;
                }
                let Some(id) = id_str(data.get("id")) else {
                    return;
                };
                apply_incremental_gateway_update(ctx, |cur| cur.guilds.remove(&id).is_some());
            }
            "CHANNEL_CREATE" if data.get("type").and_then(Value::as_u64) == Some(3) => {
                let Some(id) = id_str(data.get("id")) else {
                    return;
                };
                let name = group_name(data, &HashMap::new());
                apply_incremental_gateway_update(ctx, |cur| {
                    if cur.groups.get(&id).map(String::as_str) != Some(name.as_str()) {
                        cur.groups.insert(id, name);
                        true
                    } else {
                        false
                    }
                });
            }
            "CHANNEL_DELETE" if data.get("type").and_then(Value::as_u64) == Some(3) => {
                let Some(id) = id_str(data.get("id")) else {
                    return;
                };
                apply_incremental_gateway_update(ctx, |cur| cur.groups.remove(&id).is_some());
            }
            _ => {}
        }
    }
}
