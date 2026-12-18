//! ImplicitRelationships and KeepCurrentChannel plugins.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::MAX_PERSISTED_ENTRIES;

// ---------------------------------------------------------------------------
// 4. ImplicitRelationships
// ---------------------------------------------------------------------------

static IMPLICIT_RELATIONSHIPS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "sortByAffinity",
    label: "Sort By Affinity",
    description: "Whether to sort implicit relationships by their affinity to you.",
    kind: SettingKind::Bool { default: true },
    requires_restart: true,
}];

pub static IMPLICIT_RELATIONSHIPS_SPEC: PluginSpec = PluginSpec {
    id: "implicitRelationships",
    name: "ImplicitRelationships",
    description: "Shows your implicit relationships in the Friends tab.",
    authors: &["GibsonHF"],
    tags: &["Friends", "Servers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::GATEWAY.0 | HookCaps::LOCAL_STORE.0),
    settings: IMPLICIT_RELATIONSHIPS_SETTINGS,
};

#[derive(Clone, Debug, PartialEq)]
pub struct ImplicitRelationshipEntry {
    pub user_id: String,
    pub username: String,
    pub affinity: f64,
    pub mutual_guilds: u32,
    pub is_explicit_friend: bool,
}

static IMPLICIT_RELATIONSHIPS_SORT_BY_AFFINITY: AtomicBool = AtomicBool::new(true);
static IMPLICIT_AFFINITY_MAP: LazyLock<RwLock<BTreeMap<String, ImplicitRelationshipEntry>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Returns a sorted snapshot of live implicit relationships observed via Gateway events.
#[allow(dead_code)]
pub fn implicit_relationships_snapshot(ctx: &PluginContext<'_>) -> Vec<ImplicitRelationshipEntry> {
    let entries: Vec<ImplicitRelationshipEntry> = IMPLICIT_AFFINITY_MAP
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .cloned()
        .collect();
    implicit_relationships_filter_and_sort(&entries, ctx)
}

/// Filters out explicit friends and sorts implicit relationships according to `sortByAffinity`.
pub fn implicit_relationships_filter_and_sort(
    entries: &[ImplicitRelationshipEntry],
    ctx: &PluginContext<'_>,
) -> Vec<ImplicitRelationshipEntry> {
    let sort_by_affinity = ctx.bool("sortByAffinity");
    let mut out: Vec<ImplicitRelationshipEntry> = entries
        .iter()
        .filter(|e| !e.is_explicit_friend && (e.affinity > 0.0 || e.mutual_guilds > 0))
        .cloned()
        .collect();

    if sort_by_affinity {
        out.sort_by(|a, b| {
            b.affinity
                .total_cmp(&a.affinity)
                .then_with(|| b.mutual_guilds.cmp(&a.mutual_guilds))
                .then_with(|| {
                    a.username
                        .to_ascii_lowercase()
                        .cmp(&b.username.to_ascii_lowercase())
                })
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
    } else {
        out.sort_by(|a, b| {
            a.username
                .to_ascii_lowercase()
                .cmp(&b.username.to_ascii_lowercase())
                .then_with(|| a.user_id.cmp(&b.user_id))
        });
    }
    out
}

/// Returns whether `ImplicitRelationships` currently prefers affinity sorting.
pub fn implicit_relationships_sort_by_affinity() -> bool {
    IMPLICIT_RELATIONSHIPS_SORT_BY_AFFINITY.load(Ordering::Acquire)
}

pub(super) struct ImplicitRelationshipsPlugin;

impl NativePlugin for ImplicitRelationshipsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &IMPLICIT_RELATIONSHIPS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        IMPLICIT_RELATIONSHIPS_SORT_BY_AFFINITY
            .store(ctx.bool("sortByAffinity"), Ordering::Release);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        IMPLICIT_RELATIONSHIPS_SORT_BY_AFFINITY
            .store(ctx.bool("sortByAffinity"), Ordering::Release);
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        let self_id = crate::plugins::api::current_user_id().map(|id| id.to_string());
        let mut map = IMPLICIT_AFFINITY_MAP
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        match event {
            "READY" => {
                if let Some(rels) = data.get("relationships").and_then(Value::as_array) {
                    for rel in rels {
                        let uid = rel
                            .get("id")
                            .or_else(|| rel.get("user").and_then(|u| u.get("id")))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if uid.is_empty() {
                            continue;
                        }
                        let rtype = rel.get("type").and_then(Value::as_u64).unwrap_or(0);
                        let uname = rel
                            .get("user")
                            .and_then(|u| u.get("username"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        if rtype == 1 {
                            if let Some(e) = map.get_mut(uid) {
                                e.is_explicit_friend = true;
                            } else if map.len() < MAX_PERSISTED_ENTRIES {
                                map.insert(
                                    uid.to_owned(),
                                    ImplicitRelationshipEntry {
                                        user_id: uid.to_owned(),
                                        username: uname,
                                        affinity: 0.0,
                                        mutual_guilds: 0,
                                        is_explicit_friend: true,
                                    },
                                );
                            }
                        }
                    }
                }
            }
            "TYPING_START" | "VOICE_STATE_UPDATE" => {
                let uid = data
                    .get("user_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if uid.is_empty() || self_id.as_deref() == Some(uid) {
                    return;
                }
                let uname = data
                    .get("member")
                    .and_then(|m| m.get("user"))
                    .and_then(|u| u.get("username"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let weight = if event == "VOICE_STATE_UPDATE" { 1.5 } else { 0.5 };
                if let Some(e) = map.get_mut(uid) {
                    e.affinity = (e.affinity + weight).min(1000.0);
                    if !uname.is_empty() {
                        e.username = uname.to_owned();
                    }
                } else if map.len() < MAX_PERSISTED_ENTRIES {
                    map.insert(
                        uid.to_owned(),
                        ImplicitRelationshipEntry {
                            user_id: uid.to_owned(),
                            username: uname.to_owned(),
                            affinity: weight,
                            mutual_guilds: 1,
                            is_explicit_friend: false,
                        },
                    );
                }
            }
            _ => {}
        }
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        IMPLICIT_RELATIONSHIPS_SORT_BY_AFFINITY.store(true, Ordering::Release);
        IMPLICIT_AFFINITY_MAP
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

// ---------------------------------------------------------------------------
// 5. KeepCurrentChannel (split into keep_current_channel.rs to stay under 500 lines)
// ---------------------------------------------------------------------------

pub(super) use super::keep_current_channel::KeepCurrentChannelPlugin;
pub use super::keep_current_channel::{
    keep_current_channel_record, keep_current_channel_restore, SavedChannelLocation,
    KEEP_CURRENT_CHANNEL_SPEC,
};
