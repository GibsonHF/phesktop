use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, LazyLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::locks::{MAX_API_REGISTRY_ENTRIES, read_lock, write_lock};

// ---------------------------------------------------------------------------
// 16. MessageEventsAPI (`_api/messageEvents`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[allow(dead_code)]
pub type PreSendListener = Arc<dyn Fn(&mut serde_json::Value) -> bool + Send + Sync>;
#[allow(dead_code)]
pub type PreEditListener = Arc<dyn Fn(&mut String) -> bool + Send + Sync>;
#[allow(dead_code)]
pub type MessageClickListener = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Default)]
struct MessageEventsState {
    active: bool,
    pre_send: BTreeMap<String, PreSendListener>,
    pre_edit: BTreeMap<String, PreEditListener>,
    click: BTreeMap<String, MessageClickListener>,
}

static MESSAGE_EVENTS_STATE: LazyLock<RwLock<MessageEventsState>> =
    LazyLock::new(|| RwLock::new(MessageEventsState::default()));

const MESSAGE_EVENTS_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/messageEvents",
    name: "MessageEventsAPI",
    description: "Api required by anything using message events.",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE.union(HookCaps::EDIT_MESSAGE),
    settings: &[],
};

pub(super) struct MessageEventsApiPlugin;

impl NativePlugin for MessageEventsApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_EVENTS_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&MESSAGE_EVENTS_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&MESSAGE_EVENTS_STATE);
        st.active = false;
        st.pre_send.clear();
        st.pre_edit.clear();
        st.click.clear();
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        let listeners: Vec<PreSendListener> = {
            let st = read_lock(&MESSAGE_EVENTS_STATE);
            if !st.active || st.pre_send.is_empty() {
                return false;
            }
            st.pre_send.values().cloned().collect()
        };
        let mut modified = false;
        for listener in listeners {
            if listener(msg) {
                modified = true;
            }
        }
        modified
    }

    fn on_edit_message(&self, content: &mut String, _ctx: &PluginContext<'_>) -> bool {
        let listeners: Vec<PreEditListener> = {
            let st = read_lock(&MESSAGE_EVENTS_STATE);
            if !st.active || st.pre_edit.is_empty() {
                return false;
            }
            st.pre_edit.values().cloned().collect()
        };
        let mut modified = false;
        for listener in listeners {
            if listener(content) {
                modified = true;
            }
        }
        modified
    }
}

#[allow(dead_code)]
pub fn add_message_pre_send_listener(id: &str, listener: PreSendListener) -> bool {
    let mut st = write_lock(&MESSAGE_EVENTS_STATE);
    if !st.active || id.trim().is_empty() {
        return false;
    }
    if !st.pre_send.contains_key(id) && st.pre_send.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.pre_send.insert(id.to_owned(), listener);
    true
}

#[allow(dead_code)]
pub fn remove_message_pre_send_listener(id: &str) -> bool {
    write_lock(&MESSAGE_EVENTS_STATE).pre_send.remove(id).is_some()
}

#[allow(dead_code)]
pub fn add_message_pre_edit_listener(id: &str, listener: PreEditListener) -> bool {
    let mut st = write_lock(&MESSAGE_EVENTS_STATE);
    if !st.active || id.trim().is_empty() {
        return false;
    }
    if !st.pre_edit.contains_key(id) && st.pre_edit.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.pre_edit.insert(id.to_owned(), listener);
    true
}

#[allow(dead_code)]
pub fn remove_message_pre_edit_listener(id: &str) -> bool {
    write_lock(&MESSAGE_EVENTS_STATE).pre_edit.remove(id).is_some()
}

#[allow(dead_code)]
pub fn add_message_click_listener(id: &str, listener: MessageClickListener) -> bool {
    let mut st = write_lock(&MESSAGE_EVENTS_STATE);
    if !st.active || id.trim().is_empty() {
        return false;
    }
    if !st.click.contains_key(id) && st.click.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.click.insert(id.to_owned(), listener);
    true
}

#[allow(dead_code)]
pub fn emit_message_click(channel_id: &str, message_id: &str) {
    let listeners: Vec<MessageClickListener> = {
        let st = read_lock(&MESSAGE_EVENTS_STATE);
        if !st.active || st.click.is_empty() {
            return;
        }
        st.click.values().cloned().collect()
    };
    for listener in listeners {
        listener(channel_id, message_id);
    }
}

// ---------------------------------------------------------------------------
// 17. MessagePopoverAPI (`_api/messagePopover`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct MessagePopoverButton {
    pub id: String,
    pub plugin_id: String,
    pub label: String,
    pub icon_name: String,
    pub priority: i32,
}

#[derive(Default)]
struct MessagePopoverState {
    active: bool,
    buttons: BTreeMap<String, MessagePopoverButton>,
}

static MESSAGE_POPOVER_STATE: LazyLock<RwLock<MessagePopoverState>> =
    LazyLock::new(|| RwLock::new(MessagePopoverState::default()));

const MESSAGE_POPOVER_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/messagePopover",
    name: "MessagePopoverAPI",
    description: "API to add buttons to message popovers.",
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

pub(super) struct MessagePopoverApiPlugin;

impl NativePlugin for MessagePopoverApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_POPOVER_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&MESSAGE_POPOVER_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&MESSAGE_POPOVER_STATE);
        st.active = false;
        st.buttons.clear();
    }
}

#[allow(dead_code)]
pub fn register_message_popover_button(button: MessagePopoverButton) -> bool {
    let mut st = write_lock(&MESSAGE_POPOVER_STATE);
    if !st.active || button.id.trim().is_empty() {
        return false;
    }
    if !st.buttons.contains_key(&button.id) && st.buttons.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.buttons.insert(button.id.clone(), button);
    true
}

#[allow(dead_code)]
pub fn unregister_message_popover_button(id: &str) -> bool {
    write_lock(&MESSAGE_POPOVER_STATE).buttons.remove(id).is_some()
}

#[allow(dead_code)]
pub fn message_popover_buttons() -> Vec<MessagePopoverButton> {
    let st = read_lock(&MESSAGE_POPOVER_STATE);
    if !st.active {
        return Vec::new();
    }
    let mut out: Vec<MessagePopoverButton> = st.buttons.values().cloned().collect();
    out.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
    out
}

// ---------------------------------------------------------------------------
// 18. MessageUpdaterAPI (`_api/messageUpdater`) — Lazy Hidden API
// ---------------------------------------------------------------------------

pub(super) const MAX_TRACKED_MESSAGES: usize = 4096;

#[derive(Default)]
pub(super) struct MessageUpdaterState {
    pub(super) active: bool,
    pub(super) revisions: BTreeMap<(String, String), u64>,
    pub(super) order: VecDeque<(String, String)>,
    pub(super) pending: VecDeque<(String, String)>,
}

pub(super) static MESSAGE_UPDATER_STATE: LazyLock<RwLock<MessageUpdaterState>> =
    LazyLock::new(|| RwLock::new(MessageUpdaterState::default()));

const MESSAGE_UPDATER_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/messageUpdater",
    name: "MessageUpdaterAPI",
    description: "API for updating and re-rendering messages.",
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

pub(super) struct MessageUpdaterApiPlugin;

impl NativePlugin for MessageUpdaterApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_UPDATER_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&MESSAGE_UPDATER_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&MESSAGE_UPDATER_STATE);
        st.active = false;
        st.revisions.clear();
        st.order.clear();
        st.pending.clear();
    }
}

#[allow(dead_code)]
pub fn request_message_update(channel_id: &str, message_id: &str) -> Option<u64> {
    let mut st = write_lock(&MESSAGE_UPDATER_STATE);
    if !st.active || channel_id.trim().is_empty() || message_id.trim().is_empty() {
        return None;
    }
    let key = (channel_id.to_owned(), message_id.to_owned());
    if !st.revisions.contains_key(&key) {
        while st.revisions.len() >= MAX_TRACKED_MESSAGES {
            if let Some(oldest) = st.order.pop_front() {
                st.revisions.remove(&oldest);
            } else {
                st.revisions.clear();
                break;
            }
        }
        st.order.push_back(key.clone());
    }
    let rev = st.revisions.entry(key.clone()).or_insert(0);
    *rev = rev.saturating_add(1);
    let next = *rev;
    if !st.pending.contains(&key) {
        while st.pending.len() >= MAX_TRACKED_MESSAGES {
            st.pending.pop_front();
        }
        st.pending.push_back(key);
    }
    Some(next)
}

#[allow(dead_code)]
pub fn message_update_revision(channel_id: &str, message_id: &str) -> u64 {
    let st = read_lock(&MESSAGE_UPDATER_STATE);
    if !st.active {
        return 0;
    }
    st.revisions
        .get(&(channel_id.to_owned(), message_id.to_owned()))
        .copied()
        .unwrap_or(0)
}

#[allow(dead_code)]
pub fn take_pending_message_updates() -> Vec<(String, String)> {
    let mut st = write_lock(&MESSAGE_UPDATER_STATE);
    if !st.active {
        return Vec::new();
    }
    st.pending.drain(..).collect()
}
