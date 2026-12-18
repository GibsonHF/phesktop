//! RelationshipNotifier spec, snapshot types, and diff engine.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugins::api::{HookCaps, PluginContext, PluginSpec, SettingDef, SettingKind};

use super::helpers::{cap_btree_len, truncate_chars, MAX_PERSISTED_ENTRIES, MAX_RELATIONSHIP_NAME_CHARS};

// ---------------------------------------------------------------------------
// 14. RelationshipNotifier
// ---------------------------------------------------------------------------

// Vencord's `notices` is not offered: Phencord has no notice bar at the top of the screen.
static RELATIONSHIP_NOTIFIER_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "offlineRemovals",
        label: "Offline Removals",
        description: "Notify you when starting discord if you were removed while offline.",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "friends",
        label: "Friends",
        description: "Notify when a friend removes you",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "friendRequestCancels",
        label: "Friend Request Cancels",
        description: "Notify when a friend request is cancelled",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "servers",
        label: "Servers",
        description: "Notify when removed from a server",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "groups",
        label: "Groups",
        description: "Notify when removed from a group chat",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

pub static RELATIONSHIP_NOTIFIER_SPEC: PluginSpec = PluginSpec {
    id: "relationshipNotifier",
    name: "RelationshipNotifier",
    description: "Notifies you when a friend, group chat, or server removes you.",
    authors: &["GibsonHF"],
    tags: &["Friends", "Notifications"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::LOCAL_STORE.0 | HookCaps::NOTIFICATIONS.0 | HookCaps::GATEWAY.0,
    ),
    settings: RELATIONSHIP_NOTIFIER_SETTINGS,
};

/// Persisted snapshot of known friends, pending friend requests, servers, and group DMs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipSnapshot {
    pub friends: BTreeMap<String, String>,
    pub incoming_requests: BTreeMap<String, String>,
    pub outgoing_requests: BTreeMap<String, String>,
    #[serde(default)]
    pub blocked: BTreeSet<String>,
    pub guilds: BTreeMap<String, String>,
    pub groups: BTreeMap<String, String>,
}

impl RelationshipSnapshot {
    pub(super) fn enforce_caps(&mut self) {
        while self.blocked.len() > MAX_PERSISTED_ENTRIES {
            self.blocked.pop_first();
        }
        for map in [
            &mut self.friends,
            &mut self.incoming_requests,
            &mut self.outgoing_requests,
            &mut self.guilds,
            &mut self.groups,
        ] {
            cap_btree_len(map, MAX_PERSISTED_ENTRIES);
            for name in map.values_mut() {
                if name.chars().count() > MAX_RELATIONSHIP_NAME_CHARS {
                    *name = truncate_chars(name, MAX_RELATIONSHIP_NAME_CHARS);
                }
            }
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub fn from_json(val: Value) -> Option<Self> {
        if val.is_null() {
            return None;
        }
        serde_json::from_value::<Self>(val).ok().map(|mut snap| {
            snap.enforce_caps();
            snap
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationshipRemovalKind {
    FriendRemoved,
    FriendRequestCancelled,
    ServerRemoved,
    GroupRemoved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationshipRemovalEvent {
    pub kind: RelationshipRemovalKind,
    pub id: String,
    pub name: String,
    pub offline: bool,
    pub title: String,
    pub body: String,
}

/// Computes diff notifications between `prev` and `current` relationship snapshots, respecting
/// self-initiated removals (`manually_removed`) and all 5 `RelationshipNotifier` settings.
pub fn diff_relationship_snapshots(
    prev: &RelationshipSnapshot,
    current: &RelationshipSnapshot,
    manually_removed: &HashSet<String>,
    offline: bool,
    ctx: &PluginContext<'_>,
) -> Vec<RelationshipRemovalEvent> {
    if offline && !ctx.bool("offlineRemovals") {
        return Vec::new();
    }

    let mut events = Vec::new();

    if ctx.bool("friends") {
        for (id, name) in &prev.friends {
            if !current.friends.contains_key(id) && !manually_removed.contains(id) {
                events.push(RelationshipRemovalEvent {
                    kind: RelationshipRemovalKind::FriendRemoved,
                    id: id.clone(),
                    name: name.clone(),
                    offline,
                    title: "Friend Removed".to_owned(),
                    body: format!("{name} removed you as a friend."),
                });
            }
        }
    }

    if ctx.bool("friendRequestCancels") {
        for (id, name) in &prev.incoming_requests {
            let handled = current.incoming_requests.contains_key(id)
                || current.outgoing_requests.contains_key(id)
                || current.friends.contains_key(id)
                || current.blocked.contains(id);
            if !handled && !manually_removed.contains(id) {
                events.push(RelationshipRemovalEvent {
                    kind: RelationshipRemovalKind::FriendRequestCancelled,
                    id: id.clone(),
                    name: name.clone(),
                    offline,
                    title: "Friend Request Cancelled".to_owned(),
                    body: format!("A friend request from {name} has been removed."),
                });
            }
        }
    }

    if ctx.bool("servers") {
        for (id, name) in &prev.guilds {
            if !current.guilds.contains_key(id) && !manually_removed.contains(id) {
                events.push(RelationshipRemovalEvent {
                    kind: RelationshipRemovalKind::ServerRemoved,
                    id: id.clone(),
                    name: name.clone(),
                    offline,
                    title: "Removed From Server".to_owned(),
                    body: format!("You were removed from the server {name}."),
                });
            }
        }
    }

    if ctx.bool("groups") {
        for (id, name) in &prev.groups {
            if !current.groups.contains_key(id) && !manually_removed.contains(id) {
                events.push(RelationshipRemovalEvent {
                    kind: RelationshipRemovalKind::GroupRemoved,
                    id: id.clone(),
                    name: name.clone(),
                    offline,
                    title: "Removed From Group".to_owned(),
                    body: format!("You were removed from the group {name}."),
                });
            }
        }
    }

    events
}
