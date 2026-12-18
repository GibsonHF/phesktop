use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::locks::{MAX_API_REGISTRY_ENTRIES, MAX_NOTICES_QUEUE, read_lock, write_lock};

// ---------------------------------------------------------------------------
// 7. NoticesAPI (`_api/notices`) — Required API
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub enum NoticeType {
    Generic,
    Danger,
    Warning,
    Info,
    Brand,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct NoticeEntry {
    pub id: u64,
    pub plugin_id: String,
    pub notice_type: NoticeType,
    pub message: String,
    pub button_text: Option<String>,
    pub persistent: bool,
}

#[derive(Default)]
struct NoticesState {
    active: bool,
    queue: VecDeque<NoticeEntry>,
}

static NOTICES_STATE: LazyLock<RwLock<NoticesState>> =
    LazyLock::new(|| RwLock::new(NoticesState::default()));
static NOTICE_SEQ: AtomicU64 = AtomicU64::new(1);

const NOTICES_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/notices",
    name: "NoticesAPI",
    description: "Fixes notices being automatically dismissed",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::NOTIFICATIONS,
    settings: &[],
};

pub(super) struct NoticesApiPlugin;

impl NativePlugin for NoticesApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NOTICES_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&NOTICES_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&NOTICES_STATE);
        st.active = false;
        st.queue.clear();
    }
}

#[allow(dead_code)]
pub fn push_notice(
    plugin_id: &str,
    notice_type: NoticeType,
    message: &str,
    button_text: Option<&str>,
    persistent: bool,
) -> Option<u64> {
    let mut st = write_lock(&NOTICES_STATE);
    if !st.active || message.trim().is_empty() {
        return None;
    }
    while st.queue.len() >= MAX_NOTICES_QUEUE {
        st.queue.pop_front();
    }
    let id = NOTICE_SEQ.fetch_add(1, Ordering::Relaxed);
    st.queue.push_back(NoticeEntry {
        id,
        plugin_id: plugin_id.to_owned(),
        notice_type,
        message: message.to_owned(),
        button_text: button_text.map(str::to_owned),
        persistent,
    });
    Some(id)
}

#[allow(dead_code)]
pub fn current_notice() -> Option<NoticeEntry> {
    let st = read_lock(&NOTICES_STATE);
    if !st.active {
        return None;
    }
    st.queue.front().cloned()
}

#[allow(dead_code)]
pub fn dismiss_notice(id: u64) -> bool {
    let mut st = write_lock(&NOTICES_STATE);
    let before = st.queue.len();
    st.queue.retain(|n| n.id != id);
    st.queue.len() != before
}

#[allow(dead_code)]
pub fn pending_notice_count() -> usize {
    let st = read_lock(&NOTICES_STATE);
    if !st.active {
        return 0;
    }
    st.queue.len()
}

// ---------------------------------------------------------------------------
// 8. BadgeAPI (`_api/badges`) — Required API
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub enum BadgePosition {
    #[default]
    Start,
    End,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct UserBadge {
    pub id: String,
    pub plugin_id: String,
    pub description: String,
    pub icon_url: Option<String>,
    pub link: Option<String>,
    pub position: BadgePosition,
    /// `None` applies globally; `Some(user_id)` applies only to that Discord user ID.
    pub target_user_id: Option<String>,
}

#[derive(Default)]
struct BadgeState {
    active: bool,
    badges: BTreeMap<String, UserBadge>,
}

static BADGE_STATE: LazyLock<RwLock<BadgeState>> =
    LazyLock::new(|| RwLock::new(BadgeState::default()));

const BADGE_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/badges",
    name: "BadgeAPI",
    description: "API to add badges to users",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct BadgeApiPlugin;

impl NativePlugin for BadgeApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BADGE_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&BADGE_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&BADGE_STATE);
        st.active = false;
        st.badges.clear();
    }
}

#[allow(dead_code)]
pub fn register_badge(badge: UserBadge) -> bool {
    let mut st = write_lock(&BADGE_STATE);
    if !st.active || badge.id.trim().is_empty() {
        return false;
    }
    if !st.badges.contains_key(&badge.id) && st.badges.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.badges.insert(badge.id.clone(), badge);
    true
}

#[allow(dead_code)]
pub fn unregister_badge(id: &str) -> bool {
    write_lock(&BADGE_STATE).badges.remove(id).is_some()
}

#[allow(dead_code)]
pub fn badges_for_user(user_id: &str) -> Vec<UserBadge> {
    let st = read_lock(&BADGE_STATE);
    if !st.active {
        return Vec::new();
    }
    st.badges
        .values()
        .filter(|b| {
            b.target_user_id
                .as_deref()
                .is_none_or(|target| target == user_id)
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// 9. ContextMenuAPI (`_api/contextMenu`) — Required API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ContextMenuItem {
    pub id: String,
    pub plugin_id: String,
    pub nav_id: String,
    pub label: String,
    pub danger: bool,
    pub priority: i32,
}

#[derive(Default)]
pub(super) struct ContextMenuState {
    pub(super) active: bool,
    pub(super) items: BTreeMap<String, Vec<ContextMenuItem>>,
}

pub(super) static CONTEXT_MENU_STATE: LazyLock<RwLock<ContextMenuState>> =
    LazyLock::new(|| RwLock::new(ContextMenuState::default()));

const CONTEXT_MENU_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/contextMenu",
    name: "ContextMenuAPI",
    description: "API for adding/removing items to/from context menus.",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct ContextMenuApiPlugin;

impl NativePlugin for ContextMenuApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CONTEXT_MENU_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&CONTEXT_MENU_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&CONTEXT_MENU_STATE);
        st.active = false;
        st.items.clear();
    }
}

#[allow(dead_code)]
pub fn add_context_menu_patch(item: ContextMenuItem) -> bool {
    let mut st = write_lock(&CONTEXT_MENU_STATE);
    if !st.active || item.nav_id.trim().is_empty() || item.id.trim().is_empty() {
        return false;
    }
    let already_exists = st
        .items
        .get(&item.nav_id)
        .is_some_and(|list| list.iter().any(|existing| existing.id == item.id));
    if !already_exists {
        let total_items: usize = st.items.values().map(Vec::len).sum();
        if total_items >= MAX_API_REGISTRY_ENTRIES
            || (!st.items.contains_key(&item.nav_id) && st.items.len() >= MAX_API_REGISTRY_ENTRIES)
        {
            return false;
        }
    }
    let list = st.items.entry(item.nav_id.clone()).or_default();
    list.retain(|existing| existing.id != item.id);
    list.push(item);
    list.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
    true
}

#[allow(dead_code)]
pub fn remove_context_menu_patch(nav_id: &str, item_id: &str) -> bool {
    let mut st = write_lock(&CONTEXT_MENU_STATE);
    let removed = {
        let Some(list) = st.items.get_mut(nav_id) else {
            return false;
        };
        let before = list.len();
        list.retain(|item| item.id != item_id);
        list.len() != before
    };
    if st.items.get(nav_id).is_some_and(Vec::is_empty) {
        st.items.remove(nav_id);
    }
    removed
}

#[allow(dead_code)]
pub fn context_menu_items(nav_id: &str) -> Vec<ContextMenuItem> {
    let st = read_lock(&CONTEXT_MENU_STATE);
    if !st.active {
        return Vec::new();
    }
    st.items.get(nav_id).cloned().unwrap_or_default()
}
