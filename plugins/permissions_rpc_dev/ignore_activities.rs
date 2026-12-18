//! IgnoreActivities plugin.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{LazyLock, RwLock};

use serde_json::{json, Value};

use crate::plugins::api::{
    parse_id_list, HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef,
    SettingKind,
};

use super::game_activity_toggle::{game_activity_state, GAME_ACTIVITY_TOGGLE_ENABLED};
use super::helpers::read_select_setting;

// ============================================================================
// 14. IgnoreActivities
// ============================================================================

const IGNORE_LIST_MODE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Whitelist",
        value: "0",
    },
    SelectChoice {
        label: "Blacklist",
        value: "1",
    },
];

const IGNORE_ACTIVITIES_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "importCustomRPC",
        label: "Import Custom RPC",
        description: "Treat the CustomRPC application ID as if it were in Ids List",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "listMode",
        label: "List Mode",
        description: "Change the mode of the filter list",
        kind: SettingKind::Select {
            default: "0",
            options: IGNORE_LIST_MODE_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "idsList",
        label: "Ids List",
        description: "Application IDs or names, separated by commas. Whitelist: only these are shown. Blacklist: these are hidden",
        kind: SettingKind::String {
            default: "",
            placeholder: "Comma-separated application IDs or names",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "ignorePlaying",
        label: "Ignore Playing",
        description: "Ignore all playing activities (These are usually game and RPC activities)",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreStreaming",
        label: "Ignore Streaming",
        description: "Ignore all streaming activities",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreListening",
        label: "Ignore Listening",
        description: "Ignore all listening activities (These are usually Spotify activities)",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreWatching",
        label: "Ignore Watching",
        description: "Ignore all watching activities",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreCompeting",
        label: "Ignore Competing",
        description: "Ignore all competing activities (These are normally special game activities)",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoredActivities",
        label: "Ignored Activities",
        description: "Application IDs or names that are always hidden",
        kind: SettingKind::String {
            default: "[]",
            placeholder: "JSON array of ignored activity IDs or names",
        },
        requires_restart: false,
    },
];

const IGNORE_ACTIVITIES_SPEC: PluginSpec = PluginSpec {
    id: "ignoreActivities",
    name: "IgnoreActivities",
    description: "Hides activities from your status for other people (you still see them yourself). Hide whole activity types, or pick activities by application ID or name with the lists below",
    authors: &["GibsonHF"],
    tags: &["Activity", "Privacy", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/userSettings"],
    capabilities: HookCaps::PRESENCE.union(HookCaps::LOCAL_STORE),
    settings: IGNORE_ACTIVITIES_SETTINGS,
};

#[derive(Clone, Default)]
struct IgnoreActivitiesRuntime {
    enabled: bool,
    import_custom_rpc: bool,
    ignore_playing: bool,
    ignore_streaming: bool,
    ignore_listening: bool,
    ignore_watching: bool,
    ignore_competing: bool,
    blacklist_mode: bool,
    ignored_set: HashSet<String>,
    ids_list: HashSet<String>,
}

static IGNORE_ACTIVITIES_RUNTIME: LazyLock<RwLock<IgnoreActivitiesRuntime>> =
    LazyLock::new(|| RwLock::new(IgnoreActivitiesRuntime::default()));

/// Evaluates `GameActivityToggle` + `IgnoreActivities` for an outbound Gateway `PresenceUpdate`
/// activity (`kind`: `0=Playing, 1=Streaming, 2=Listening, 3=Watching, 4=Custom, 5=Competing`).
pub fn should_filter_outbound_activity(kind: u8, name: &str, app_id: Option<u64>) -> bool {
    if GAME_ACTIVITY_TOGGLE_ENABLED.load(Ordering::Acquire) {
        let st = game_activity_state();
        if kind == 0 && !st.show_current_game {
            return true;
        }
        if kind == 2 && !st.show_spotify_activity && name.eq_ignore_ascii_case("spotify") {
            return true;
        }
    }

    let Ok(rt) = IGNORE_ACTIVITIES_RUNTIME.read() else {
        return false;
    };
    if !rt.enabled {
        return false;
    }
    let type_ignored = match kind {
        0 => rt.ignore_playing,
        1 => rt.ignore_streaming,
        2 => rt.ignore_listening,
        3 => rt.ignore_watching,
        5 => rt.ignore_competing,
        _ => false,
    };
    if type_ignored {
        return true;
    }
    // Custom Status (`kind == 4`) is not a game/RPC activity and must never be hidden by
    // `ignoredActivities` / `idsList` whitelist filtering.
    if kind == 4 {
        return false;
    }
    let lower = name.trim().to_ascii_lowercase();
    let id = app_id.map(|id| id.to_string());
    let listed_in = |set: &HashSet<String>| {
        (!lower.is_empty() && set.contains(&lower)) || id.as_ref().is_some_and(|id| set.contains(id))
    };
    if listed_in(&rt.ignored_set) {
        return true;
    }
    let imported = rt.import_custom_rpc
        && app_id.is_some()
        && app_id == crate::rpc_ipc::own_rpc_app_ids().0;
    if rt.ids_list.is_empty() && !imported {
        return false;
    }
    let in_list = imported || listed_in(&rt.ids_list);
    if rt.blacklist_mode {
        in_list
    } else {
        !in_list
    }
}

/// Splits a list of application IDs or names (names may contain spaces).
fn parse_name_list(raw: &str) -> HashSet<String> {
    raw.split([',', ';', '\n'])
        .map(|entry| entry.trim().to_ascii_lowercase())
        .filter(|entry| !entry.is_empty())
        .collect()
}

fn parse_ignored_activities_set(ctx: &PluginContext<'_>) -> HashSet<String> {
    let mut set = HashSet::new();
    let raw_val = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get("ignoredActivities"));

    if let Some(Value::Array(arr)) = raw_val {
        for item in arr {
            collect_ignored_entry(item, &mut set);
        }
        return set;
    }

    let raw_str = ctx.str("ignoredActivities").trim();
    if raw_str.is_empty() || raw_str == "[]" {
        return set;
    }
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw_str) {
        for item in arr {
            collect_ignored_entry(&item, &mut set);
        }
    } else {
        set.extend(parse_name_list(raw_str));
    }
    set
}

fn collect_ignored_entry(item: &Value, set: &mut HashSet<String>) {
    if let Some(s) = item.as_str() {
        let t = s.trim();
        if !t.is_empty() {
            set.insert(t.to_ascii_lowercase());
        }
    } else if let Some(obj) = item.as_object() {
        for field in ["id", "application_id", "name"] {
            if let Some(s) = obj.get(field).and_then(Value::as_str) {
                let t = s.trim();
                if !t.is_empty() {
                    set.insert(t.to_ascii_lowercase());
                }
            }
        }
    }
}

/// Evaluates whether a Discord activity payload should be hidden from the user's status.
pub fn should_ignore_activity(activity: &Value, ctx: &PluginContext<'_>) -> bool {
    let act_type = activity.get("type").and_then(Value::as_u64).unwrap_or(0);
    let type_ignored = match act_type {
        0 => ctx.bool("ignorePlaying"),
        1 => ctx.bool("ignoreStreaming"),
        2 => ctx.bool("ignoreListening"),
        3 => ctx.bool("ignoreWatching"),
        5 => ctx.bool("ignoreCompeting"),
        _ => false,
    };
    if type_ignored {
        return true;
    }

    let app_id = activity
        .get("application_id")
        .or_else(|| activity.get("id"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let name = activity
        .get("name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let ignored_set = parse_ignored_activities_set(ctx);
    if (!app_id.is_empty() && ignored_set.contains(&app_id))
        || (!name.is_empty() && ignored_set.contains(&name))
    {
        return true;
    }

    let ids_list: HashSet<String> = parse_id_list(ctx.str("idsList"))
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if ids_list.is_empty() {
        return false;
    }

    let in_list = (!app_id.is_empty() && ids_list.contains(&app_id))
        || (!name.is_empty() && ids_list.contains(&name));
    let mode = read_select_setting(ctx, "listMode", "0");
    match mode.trim() {
        "1" => in_list,  // Blacklist: ignore listed items
        _ => !in_list,   // Whitelist: ignore everything not in list
    }
}

/// Filters a slice of Discord activity payloads using `IgnoreActivities` settings.
pub fn filter_activities(activities: &[Value], ctx: &PluginContext<'_>) -> Vec<Value> {
    activities
        .iter()
        .filter(|act| !should_ignore_activity(act, ctx))
        .cloned()
        .collect()
}

pub(super) struct IgnoreActivitiesPlugin;

impl NativePlugin for IgnoreActivitiesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &IGNORE_ACTIVITIES_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let mode = read_select_setting(ctx, "listMode", "0");
        if let Ok(mut rt) = IGNORE_ACTIVITIES_RUNTIME.write() {
            *rt = IgnoreActivitiesRuntime {
                enabled: true,
                import_custom_rpc: ctx.bool("importCustomRPC"),
                ignore_playing: ctx.bool("ignorePlaying"),
                ignore_streaming: ctx.bool("ignoreStreaming"),
                ignore_listening: ctx.bool("ignoreListening"),
                ignore_watching: ctx.bool("ignoreWatching"),
                ignore_competing: ctx.bool("ignoreCompeting"),
                blacklist_mode: mode.trim() == "1",
                ignored_set: parse_ignored_activities_set(ctx),
                ids_list: parse_name_list(ctx.str("idsList")),
            };
        }
        ctx.save_store(&json!({
            "listMode": mode,
            "importCustomRPC": ctx.bool("importCustomRPC"),
        }));
        crate::plugin_bus::request_presence_publish();
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        if let Ok(mut rt) = IGNORE_ACTIVITIES_RUNTIME.write() {
            *rt = IgnoreActivitiesRuntime::default();
        }
        crate::plugin_bus::request_presence_publish();
    }
}
