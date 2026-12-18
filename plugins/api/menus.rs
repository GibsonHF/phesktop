//! Safe native context-menu, search-query, and floating-motion API for built-in plugins.
//!
//! All hooks behind this API are strictly lazy: if no enabled plugin registers a menu
//! contributor, search policy, or motion fade override, zero hooks are attached.

use std::sync::{Arc, Mutex, PoisonError};

use super::ui::UiAction;

/// Which Discord context menu is being opened.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuKind {
    /// Right-click or hover-bar "More" menu on a chat message.
    Message,
    /// Chat message menu opened on an image or attachment (`copy-image` / `save-image`).
    ChatImage,
    /// Server icon / server header context menu.
    Guild,
    /// Channel list / thread / DM channel context menu.
    Channel,
    /// Role pill or Guild Settings role row context menu.
    Role,
    /// Right-click context menu on a search result row.
    SearchResult,
    /// Member list, chat author, or profile user context menu.
    User,
    /// Expression picker (emoji / sticker) context menu.
    ExpressionPicker,
    /// Media viewer overflow or image context menu.
    MediaViewer,
}

impl MenuKind {
    /// Returns `true` if this menu kind flows through Discord's `app_api::menu` pipeline.
    pub const fn is_pipeline1(self) -> bool {
        matches!(
            self,
            Self::Message
                | Self::ChatImage
                | Self::Guild
                | Self::Channel
                | Self::Role
                | Self::SearchResult
        )
    }

    /// Returns `true` if this menu kind flows through Discord's `leyline::hosted::menu` pipeline.
    pub const fn is_pipeline2(self) -> bool {
        matches!(
            self,
            Self::User | Self::ExpressionPicker | Self::MediaViewer
        )
    }
}

/// Target metadata captured for the context menu currently being built.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuTarget {
    pub kind: MenuKind,
    pub message_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub guild_id: Option<u64>,
    pub user_id: Option<u64>,
    pub role_id: Option<u64>,
    pub url: Option<String>,
    pub menu_id: Option<String>,
}

static CLICKED_TARGET: Mutex<Option<MenuTarget>> = Mutex::new(None);

impl MenuTarget {
    #[allow(dead_code)]
    pub fn primary_id(&self) -> u64 {
        self.message_id
            .or(self.user_id)
            .or(self.role_id)
            .or(self.channel_id)
            .or(self.guild_id)
            .unwrap_or(0)
    }

    /// Creates an empty target for `kind`.
    #[allow(dead_code)]
    pub fn new(kind: MenuKind) -> Self {
        Self {
            kind,
            message_id: None,
            channel_id: None,
            guild_id: None,
            user_id: None,
            role_id: None,
            url: None,
            menu_id: None,
        }
    }
}

/// Click handler invoked when the user activates an injected native menu item.
pub type MenuClickHandler = Arc<dyn Fn(MenuTarget) + Send + Sync + 'static>;

/// Contributor callback that returns zero or more native items for an opening context menu.
pub type MenuContributor = Arc<dyn Fn(&MenuTarget) -> Vec<MenuItemSpec> + Send + Sync + 'static>;

/// Specification for one native context-menu row.
#[allow(dead_code)]
#[derive(Clone)]
pub struct MenuItemSpec {
    /// Stable unique item identifier (used for deduplication and accessibility IDs).
    pub id: String,
    /// Visible menu row label.
    pub label: String,
    /// Optional Mana icon name (e.g. `"Copy"`, `"Code"`, `"CircleInformation"`, `"Link"`).
    pub icon: Option<&'static str>,
    /// Render row with Discord's red danger styling.
    pub danger: bool,
    /// Callback executed on click (only while the owning plugin remains active).
    pub on_click: MenuClickHandler,
}

impl MenuItemSpec {
    /// Constructs a normal (non-danger) menu item specification.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        icon: Option<&'static str>,
        on_click: impl Fn(MenuTarget) + Send + Sync + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon,
            danger: false,
            on_click: Arc::new(on_click),
        }
    }

    #[allow(dead_code)]
    pub fn action(
        id: impl Into<String>,
        label: impl Into<String>,
        icon: Option<&'static str>,
        plugin_id: &'static str,
        key: u32,
    ) -> Self {
        Self::new(id, label, icon, move |target| {
            let arg = target.primary_id();
            *CLICKED_TARGET
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(target);
            if let Some(index) = crate::plugins::ui_plugin_index(plugin_id) {
                crate::plugins::call_on_ui_action(index, UiAction::new(key, arg));
            }
        })
    }

    /// Marks this item with Discord's danger styling.
    #[allow(dead_code)]
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

#[allow(dead_code)]
pub fn clicked_target() -> Option<MenuTarget> {
    CLICKED_TARGET
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Preferred sort override for Discord search queries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchSortMode {
    /// Leave Discord's selected sort order untouched.
    #[default]
    Default,
    /// Sort by newest (`timestamp` descending, wire value `0`).
    Newest,
    /// Sort by oldest (`timestamp` ascending, wire value `1`).
    Oldest,
    /// Sort by relevance (`relevance` descending, wire value `2`).
    Relevant,
}

/// Query-level overrides applied when Discord serializes a guild/channel search request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchQueryPolicy {
    /// When `Some(v)`, sets `include_nsfw` when the query leaves it unset.
    pub include_nsfw: Option<bool>,
    /// Preferred sort mode applied when not `Default`.
    pub sort: SearchSortMode,
}

impl SearchQueryPolicy {
    /// Returns `true` when this policy applies at least one query override.
    pub const fn is_active(self) -> bool {
        self.include_nsfw.is_some() || !matches!(self.sort, SearchSortMode::Default)
    }
}

/// Snapshot of the last search query serialized by Discord.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchQuerySnapshot {
    pub offset: u32,
    pub sort: u8,
    pub include_nsfw: Option<bool>,
    pub mention_everyone: Option<bool>,
    pub total_queries: u64,
}

/// Registers (or replaces) the context-menu contributor owned by `plugin_id`.
///
/// Hooks for the required menu pipeline(s) are attached lazily on first registration.
pub fn register_contributor(
    plugin_id: &'static str,
    kinds: &[MenuKind],
    contributor: impl Fn(&MenuTarget) -> Vec<MenuItemSpec> + Send + Sync + 'static,
) {
    crate::menus::register_contributor(plugin_id, kinds, Arc::new(contributor));
}

/// Removes all context-menu contributors, search policies, and motion overrides owned by `plugin_id`.
pub fn unregister_plugin(plugin_id: &'static str) {
    crate::menus::unregister_plugin(plugin_id);
}

/// Installs or clears a lazy search-query serialization policy owned by `plugin_id`.
pub fn set_search_query_policy(plugin_id: &'static str, policy: Option<SearchQueryPolicy>) {
    crate::menus::set_search_query_policy(plugin_id, policy);
}

/// Returns the most recently observed search query snapshot, if any.
#[allow(dead_code)]
pub fn last_search_snapshot() -> Option<SearchQuerySnapshot> {
    crate::menus::last_search_snapshot()
}

/// Enables or disables floating overlay/modal fade suppression for `plugin_id`.
///
/// Attaches Discord's floating motion hooks lazily only when at least one plugin requests it.
pub fn set_motion_fade_disabled(plugin_id: &'static str, disabled: bool) {
    crate::menus::set_motion_fade_disabled(plugin_id, disabled);
}

#[cfg(test)]
pub(crate) fn collect_items_for_tests(target: &MenuTarget) -> Vec<MenuItemSpec> {
    crate::menus::collect_items_for_tests(target)
}
