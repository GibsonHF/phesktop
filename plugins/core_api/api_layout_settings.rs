use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::locks::{MAX_API_REGISTRY_ENTRIES, read_lock, write_lock};

// ---------------------------------------------------------------------------
// 19. ServerListAPI (`_api/serverList`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub enum ServerListRenderPosition {
    Above,
    In,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ServerListElement {
    pub id: String,
    pub plugin_id: String,
    pub position: ServerListRenderPosition,
    pub label: String,
    pub priority: i32,
}

#[derive(Default)]
struct ServerListState {
    active: bool,
    elements: BTreeMap<String, ServerListElement>,
}

static SERVER_LIST_STATE: LazyLock<RwLock<ServerListState>> =
    LazyLock::new(|| RwLock::new(ServerListState::default()));

const SERVER_LIST_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/serverList",
    name: "ServerListAPI",
    description: "Api required for plugins that modify the server list",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct ServerListApiPlugin;

impl NativePlugin for ServerListApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SERVER_LIST_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&SERVER_LIST_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&SERVER_LIST_STATE);
        st.active = false;
        st.elements.clear();
    }
}

#[allow(dead_code)]
pub fn add_server_list_element(element: ServerListElement) -> bool {
    let mut st = write_lock(&SERVER_LIST_STATE);
    if !st.active || element.id.trim().is_empty() {
        return false;
    }
    if !st.elements.contains_key(&element.id) && st.elements.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.elements.insert(element.id.clone(), element);
    true
}

#[allow(dead_code)]
pub fn remove_server_list_element(id: &str) -> bool {
    write_lock(&SERVER_LIST_STATE).elements.remove(id).is_some()
}

#[allow(dead_code)]
pub fn server_list_elements(position: ServerListRenderPosition) -> Vec<ServerListElement> {
    let st = read_lock(&SERVER_LIST_STATE);
    if !st.active {
        return Vec::new();
    }
    let mut out: Vec<ServerListElement> = st
        .elements
        .values()
        .filter(|e| e.position == position)
        .cloned()
        .collect();
    out.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
    out
}

// ---------------------------------------------------------------------------
// 20. UserSettingsAPI (`_api/userSettings`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct UserSettingEntry {
    pub group: String,
    pub name: String,
    pub value: serde_json::Value,
}

#[derive(Default)]
struct UserSettingsState {
    active: bool,
    entries: BTreeMap<(String, String), serde_json::Value>,
}

static USER_SETTINGS_STATE: LazyLock<RwLock<UserSettingsState>> =
    LazyLock::new(|| RwLock::new(UserSettingsState::default()));

const USER_SETTINGS_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/userSettings",
    name: "UserSettingsAPI",
    description: "Patches Discord's UserSettings to expose their group and name.",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct UserSettingsApiPlugin;

impl NativePlugin for UserSettingsApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &USER_SETTINGS_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&USER_SETTINGS_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&USER_SETTINGS_STATE);
        st.active = false;
        st.entries.clear();
    }
}

#[allow(dead_code)]
pub fn set_user_setting(group: &str, name: &str, value: serde_json::Value) -> bool {
    let mut st = write_lock(&USER_SETTINGS_STATE);
    if !st.active || group.trim().is_empty() || name.trim().is_empty() {
        return false;
    }
    let key = (group.to_owned(), name.to_owned());
    if !st.entries.contains_key(&key) && st.entries.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.entries.insert(key, value);
    true
}

#[allow(dead_code)]
pub fn get_user_setting(group: &str, name: &str) -> Option<serde_json::Value> {
    let st = read_lock(&USER_SETTINGS_STATE);
    if !st.active {
        return None;
    }
    st.entries
        .get(&(group.to_owned(), name.to_owned()))
        .cloned()
}

#[allow(dead_code)]
pub fn list_user_settings_in_group(group: &str) -> Vec<UserSettingEntry> {
    let st = read_lock(&USER_SETTINGS_STATE);
    if !st.active {
        return Vec::new();
    }
    st.entries
        .iter()
        .filter(|((g, _), _)| g == group)
        .map(|((g, n), v)| UserSettingEntry {
            group: g.clone(),
            name: n.clone(),
            value: v.clone(),
        })
        .collect()
}
