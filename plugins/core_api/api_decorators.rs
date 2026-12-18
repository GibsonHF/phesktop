use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::locks::{MAX_API_REGISTRY_ENTRIES, read_lock, write_lock};

// ---------------------------------------------------------------------------
// 13. MemberListDecoratorsAPI (`_api/memberListDecorators`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct MemberListDecorator {
    pub id: String,
    pub plugin_id: String,
    pub label: String,
    pub priority: i32,
    pub show_in_guilds: bool,
    pub show_in_dms: bool,
}

#[derive(Default)]
struct MemberListDecoratorsState {
    active: bool,
    decorators: BTreeMap<String, MemberListDecorator>,
}

static MEMBER_LIST_DECORATORS_STATE: LazyLock<RwLock<MemberListDecoratorsState>> =
    LazyLock::new(|| RwLock::new(MemberListDecoratorsState::default()));

const MEMBER_LIST_DECORATORS_CSS: &str = r#"/* Phencord MemberListDecoratorsAPI layout rules */
.pc-member-decorator {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
}
"#;

const MEMBER_LIST_DECORATORS_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/memberListDecorators",
    name: "MemberListDecoratorsAPI",
    description: "API to add decorators to member list (both in servers and DMs)",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

pub(super) struct MemberListDecoratorsApiPlugin;

impl NativePlugin for MemberListDecoratorsApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MEMBER_LIST_DECORATORS_API_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        write_lock(&MEMBER_LIST_DECORATORS_STATE).active = true;
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let mut st = write_lock(&MEMBER_LIST_DECORATORS_STATE);
        st.active = false;
        st.decorators.clear();
        drop(st);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(MEMBER_LIST_DECORATORS_CSS.to_owned())
    }
}

#[allow(dead_code)]
pub fn register_member_list_decorator(decorator: MemberListDecorator) -> bool {
    let mut st = write_lock(&MEMBER_LIST_DECORATORS_STATE);
    if !st.active || decorator.id.trim().is_empty() {
        return false;
    }
    if !st.decorators.contains_key(&decorator.id)
        && st.decorators.len() >= MAX_API_REGISTRY_ENTRIES
    {
        return false;
    }
    st.decorators.insert(decorator.id.clone(), decorator);
    true
}

#[allow(dead_code)]
pub fn unregister_member_list_decorator(id: &str) -> bool {
    write_lock(&MEMBER_LIST_DECORATORS_STATE)
        .decorators
        .remove(id)
        .is_some()
}

#[allow(dead_code)]
pub fn member_list_decorators(in_dm: bool) -> Vec<MemberListDecorator> {
    let st = read_lock(&MEMBER_LIST_DECORATORS_STATE);
    if !st.active {
        return Vec::new();
    }
    let mut out: Vec<MemberListDecorator> = st
        .decorators
        .values()
        .filter(|d| if in_dm { d.show_in_dms } else { d.show_in_guilds })
        .cloned()
        .collect();
    out.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
    out
}

// ---------------------------------------------------------------------------
// 14. MessageAccessoriesAPI (`_api/messageAccessories`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct MessageAccessory {
    pub id: String,
    pub plugin_id: String,
    pub position: i32,
    pub label: String,
}

#[derive(Default)]
struct MessageAccessoriesState {
    active: bool,
    accessories: BTreeMap<String, MessageAccessory>,
}

static MESSAGE_ACCESSORIES_STATE: LazyLock<RwLock<MessageAccessoriesState>> =
    LazyLock::new(|| RwLock::new(MessageAccessoriesState::default()));

const MESSAGE_ACCESSORIES_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/messageAccessories",
    name: "MessageAccessoriesAPI",
    description: "API to add message accessories.",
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

pub(super) struct MessageAccessoriesApiPlugin;

impl NativePlugin for MessageAccessoriesApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_ACCESSORIES_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&MESSAGE_ACCESSORIES_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&MESSAGE_ACCESSORIES_STATE);
        st.active = false;
        st.accessories.clear();
    }
}

#[allow(dead_code)]
pub fn register_message_accessory(accessory: MessageAccessory) -> bool {
    let mut st = write_lock(&MESSAGE_ACCESSORIES_STATE);
    if !st.active || accessory.id.trim().is_empty() {
        return false;
    }
    if !st.accessories.contains_key(&accessory.id)
        && st.accessories.len() >= MAX_API_REGISTRY_ENTRIES
    {
        return false;
    }
    st.accessories.insert(accessory.id.clone(), accessory);
    true
}

#[allow(dead_code)]
pub fn unregister_message_accessory(id: &str) -> bool {
    write_lock(&MESSAGE_ACCESSORIES_STATE)
        .accessories
        .remove(id)
        .is_some()
}

#[allow(dead_code)]
pub fn message_accessories() -> Vec<MessageAccessory> {
    let st = read_lock(&MESSAGE_ACCESSORIES_STATE);
    if !st.active {
        return Vec::new();
    }
    let mut out: Vec<MessageAccessory> = st.accessories.values().cloned().collect();
    out.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));
    out
}

// ---------------------------------------------------------------------------
// 15. MessageDecorationsAPI (`_api/messageDecorations`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct MessageDecoration {
    pub id: String,
    pub plugin_id: String,
    pub label: String,
    pub priority: i32,
}

#[derive(Default)]
struct MessageDecorationsState {
    active: bool,
    decorations: BTreeMap<String, MessageDecoration>,
}

static MESSAGE_DECORATIONS_STATE: LazyLock<RwLock<MessageDecorationsState>> =
    LazyLock::new(|| RwLock::new(MessageDecorationsState::default()));

const MESSAGE_DECORATIONS_CSS: &str = r#"/* Phencord MessageDecorationsAPI layout rules */
.pc-message-decoration {
    display: inline-flex;
    align-items: center;
    vertical-align: middle;
    margin-left: 4px;
}
"#;

const MESSAGE_DECORATIONS_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/messageDecorations",
    name: "MessageDecorationsAPI",
    description: "API to add decorations to messages",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

pub(super) struct MessageDecorationsApiPlugin;

impl NativePlugin for MessageDecorationsApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_DECORATIONS_API_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        write_lock(&MESSAGE_DECORATIONS_STATE).active = true;
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        let mut st = write_lock(&MESSAGE_DECORATIONS_STATE);
        st.active = false;
        st.decorations.clear();
        drop(st);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(MESSAGE_DECORATIONS_CSS.to_owned())
    }
}

#[allow(dead_code)]
pub fn register_message_decoration(decoration: MessageDecoration) -> bool {
    let mut st = write_lock(&MESSAGE_DECORATIONS_STATE);
    if !st.active || decoration.id.trim().is_empty() {
        return false;
    }
    if !st.decorations.contains_key(&decoration.id)
        && st.decorations.len() >= MAX_API_REGISTRY_ENTRIES
    {
        return false;
    }
    st.decorations.insert(decoration.id.clone(), decoration);
    true
}

#[allow(dead_code)]
pub fn unregister_message_decoration(id: &str) -> bool {
    write_lock(&MESSAGE_DECORATIONS_STATE)
        .decorations
        .remove(id)
        .is_some()
}

#[allow(dead_code)]
pub fn message_decorations() -> Vec<MessageDecoration> {
    let st = read_lock(&MESSAGE_DECORATIONS_STATE);
    if !st.active {
        return Vec::new();
    }
    let mut out: Vec<MessageDecoration> = st.decorations.values().cloned().collect();
    out.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
    out
}
