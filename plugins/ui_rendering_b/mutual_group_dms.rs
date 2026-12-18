//! `MutualGroupDMs` native plugin (`mutualGroupDMs`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::helpers::{
    MAX_CACHE_ENTRIES, MAX_GDM_CHANNEL_NAME_CHARS, MAX_ID_LEN, MAX_MUTUAL_GDM_TOTAL_EDGES,
    non_empty_str, truncate_chars,
};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct MutualGroupDmIndex {
    /// `user_id` -> set of Group DM `channel_id`s they share with the local user.
    pub(super) by_user: BTreeMap<String, BTreeSet<String>>,
    /// `channel_id` -> human-readable group title (if known).
    pub(super) channel_names: BTreeMap<String, String>,
    /// FIFO insertion queue of `(user_id, channel_id)` edges enforcing `MAX_MUTUAL_GDM_TOTAL_EDGES`.
    #[serde(skip)]
    edge_order: VecDeque<(String, String)>,
    /// FIFO insertion queue of `channel_id` keys enforcing `channel_names` cap.
    #[serde(skip)]
    channel_name_order: VecDeque<String>,
}

impl MutualGroupDmIndex {
    #[allow(dead_code)]
    pub(super) fn total_edges(&self) -> usize {
        self.edge_order.len()
    }

    fn evict_oldest_edge(&mut self) -> bool {
        while let Some((old_uid, old_cid)) = self.edge_order.pop_front() {
            if let Some(chans) = self.by_user.get_mut(&old_uid) {
                if chans.remove(&old_cid) {
                    if chans.is_empty() {
                        self.by_user.remove(&old_uid);
                    }
                    return true;
                }
            }
        }
        false
    }

    fn insert_edge(&mut self, uid: &str, channel_id: &str) -> bool {
        if self
            .by_user
            .get(uid)
            .is_some_and(|set| set.contains(channel_id))
        {
            return false;
        }
        while self.edge_order.len() >= MAX_MUTUAL_GDM_TOTAL_EDGES {
            if !self.evict_oldest_edge() {
                break;
            }
        }
        if !self.by_user.contains_key(uid) {
            while self.by_user.len() >= MAX_CACHE_ENTRIES {
                if !self.evict_oldest_edge() {
                    break;
                }
            }
        }
        self.by_user
            .entry(uid.to_owned())
            .or_default()
            .insert(channel_id.to_owned());
        self.edge_order
            .push_back((uid.to_owned(), channel_id.to_owned()));
        true
    }

    fn insert_channel_name(&mut self, channel_id: &str, title: &str) -> bool {
        let capped = truncate_chars(title, MAX_GDM_CHANNEL_NAME_CHARS);
        if capped.is_empty() {
            return false;
        }
        if let Some(existing) = self.channel_names.get_mut(channel_id) {
            if *existing == capped {
                return false;
            }
            *existing = capped;
            return true;
        }
        while self.channel_names.len() >= MAX_CACHE_ENTRIES {
            match self.channel_name_order.pop_front() {
                Some(oldest) => {
                    self.channel_names.remove(&oldest);
                }
                None => {
                    if self.channel_names.pop_first().is_none() {
                        break;
                    }
                }
            }
        }
        self.channel_name_order.push_back(channel_id.to_owned());
        self.channel_names.insert(channel_id.to_owned(), capped);
        true
    }

    fn clear(&mut self) {
        self.by_user.clear();
        self.channel_names.clear();
        self.edge_order.clear();
        self.channel_name_order.clear();
    }
}

pub(super) static MUTUAL_GDM_INDEX: LazyLock<RwLock<MutualGroupDmIndex>> =
    LazyLock::new(|| RwLock::new(MutualGroupDmIndex::default()));

pub(super) fn record_group_dm_channel_in_memory(
    channel_id: &str,
    name: Option<&str>,
    participant_ids: &[&str],
) -> bool {
    if channel_id.is_empty() || channel_id.len() > MAX_ID_LEN {
        return false;
    }
    let mut changed = false;
    let mut idx = MUTUAL_GDM_INDEX
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(title) = name.filter(|s| !s.is_empty()) {
        if idx.insert_channel_name(channel_id, title) {
            changed = true;
        }
    }
    for &uid in participant_ids {
        if !uid.is_empty() && uid.len() <= MAX_ID_LEN && idx.insert_edge(uid, channel_id) {
            changed = true;
        }
    }
    changed
}

/// Records participants observed in a Group DM channel for profile mutual-GDM queries.
#[allow(dead_code)]
pub fn record_group_dm_channel(
    channel_id: &str,
    name: Option<&str>,
    participant_ids: &[&str],
) -> Option<Value> {
    if !record_group_dm_channel_in_memory(channel_id, name, participant_ids) {
        return None;
    }
    let idx = MUTUAL_GDM_INDEX
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    serde_json::to_value(&*idx).ok()
}

/// Returns sorted mutual Group DM channel IDs recorded for `user_id`.
#[allow(dead_code)]
pub fn mutual_group_dms_for_user(user_id: &str) -> Vec<String> {
    let idx = MUTUAL_GDM_INDEX
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    idx.by_user
        .get(user_id)
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default()
}

pub struct MutualGroupDmsPlugin;

pub const MUTUAL_GROUP_DMS_SPEC: PluginSpec = PluginSpec {
    id: "mutualGroupDMs",
    name: "MutualGroupDMs",
    description: "Shows mutual group dms in profiles",
    authors: &["GibsonHF"],
    tags: &["Friends", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::DYNAMIC_THEME.0 | HookCaps::INCOMING_MESSAGE.0 | HookCaps::LOCAL_STORE.0,
    ),
    settings: &[],
};

impl NativePlugin for MutualGroupDmsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MUTUAL_GROUP_DMS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        // Keep Group DM participant relationships strictly RAM-only (no private DM social graph on disk).
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        MUTUAL_GDM_INDEX
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --phencord-mutual-gdms-enabled: 1; }\n\
             .vc-mutual-gdms-list { display: flex; flex-direction: column; gap: 6px; padding: 8px 12px; }\n\
             .vc-mutual-gdms-row { display: flex; align-items: center; gap: 10px; padding: 6px 8px; border-radius: 6px; cursor: pointer; }\n\
             .vc-mutual-gdms-row:hover { background-color: var(--background-modifier-hover); }\n\
             .vc-mutual-gdms-icon { width: 32px; height: 32px; border-radius: 50%; object-fit: cover; }\n\
             .vc-mutual-gdms-name { font-weight: 500; color: var(--header-primary); }\n"
                .to_owned(),
        )
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        // Track Group DM participants (channel_type == 3, or non-guild messages carrying recipients).
        let is_non_guild = msg.get("guild_id").is_none_or(Value::is_null);
        if !is_non_guild {
            return false;
        }
        let Some(channel_id) = non_empty_str(msg, "channel_id") else {
            return false;
        };
        let is_group_dm = msg.get("channel_type").and_then(Value::as_u64) == Some(3)
            || msg
                .get("recipients")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.len() >= 2);
        if !is_group_dm {
            return false;
        }

        let mut participants: Vec<String> = Vec::new();
        if let Some(uid) = msg.get("author").and_then(|a| non_empty_str(a, "id")) {
            participants.push(uid.to_owned());
        }
        if let Some(recs) = msg.get("recipients").and_then(Value::as_array) {
            for r in recs {
                if let Some(uid) = non_empty_str(r, "id") {
                    participants.push(uid.to_owned());
                }
            }
        }
        if participants.is_empty() {
            return false;
        }

        let channel_name = non_empty_str(msg, "channel_name");
        let refs: Vec<&str> = participants.iter().map(String::as_str).collect();
        // Update bounded RAM-only index; cleared in `on_disable()`.
        let _ = record_group_dm_channel_in_memory(channel_id, channel_name, &refs);
        false
    }
}
