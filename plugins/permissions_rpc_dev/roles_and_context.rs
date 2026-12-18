//! Role display, owner crown, and context menu plugins.

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, UiNode, UiTarget};
use crate::plugins::people::{anchors, decor, directory};

use super::helpers::{format_role_color_hex, validate_snowflake};

// ============================================================================
// 1. AlwaysExpandRoles
// ============================================================================

const ALWAYS_EXPAND_ROLES_SPEC: PluginSpec = PluginSpec {
    id: "alwaysExpandRoles",
    name: "AlwaysExpandRoles",
    description: "Always expands the role list in profile popouts",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Roles"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME.union(HookCaps::EXPAND_ROLES),
    settings: &[],
};

pub(super) struct AlwaysExpandRolesPlugin;

impl NativePlugin for AlwaysExpandRolesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ALWAYS_EXPAND_ROLES_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: AlwaysExpandRoles */\n\
             [class*=\"userPopout\"] [class*=\"rolesList\"],\n\
             [class*=\"profile\"] [class*=\"roles\"] {\n\
               max-height: none !important;\n\
               overflow: visible !important;\n\
               flex-wrap: wrap !important;\n\
             }\n\
             [class*=\"userPopout\"] [class*=\"expandButton\"] {\n\
               display: none !important;\n\
             }\n"
            .to_owned(),
        )
    }
}

// ============================================================================
// 3. BetterRoleContext
// ============================================================================

const BETTER_ROLE_CONTEXT_SPEC: PluginSpec = PluginSpec {
    id: "betterRoleContext",
    name: "BetterRoleContext",
    description: "Adds options to copy role ID, copy role color, and view role permissions when right-clicking roles",
    authors: &["GibsonHF"],
    tags: &["Roles", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/userSettings"],
    capabilities: HookCaps::NONE,
    settings: &[],
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleContextActions {
    pub copy_role_color: Option<String>,
    pub view_role_icon_url: Option<String>,
    pub can_edit_role: bool,
}

/// Builds a Discord CDN role icon URL in the requested format (`png`, `webp`, `jpg`).
pub fn build_role_icon_url(role_id: &str, icon_hash: &str, format: &str) -> Option<String> {
    let rid = validate_snowflake(role_id)?;
    let hash = icon_hash.trim();
    if hash.is_empty() || !hash.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let ext = match format.trim().to_ascii_lowercase().as_str() {
        "webp" => "webp",
        "jpg" | "jpeg" => "jpg",
        _ => "png",
    };
    Some(format!(
        "https://cdn.discordapp.com/role-icons/{rid}/{hash}.{ext}?size=4096"
    ))
}

/// Builds available role context menu actions for a guild role.
pub fn build_role_context_actions(
    role_id: &str,
    color: u32,
    icon_hash: Option<&str>,
    can_manage_roles: bool,
    icon_format: &str,
) -> RoleContextActions {
    RoleContextActions {
        copy_role_color: format_role_color_hex(color),
        view_role_icon_url: icon_hash.and_then(|h| build_role_icon_url(role_id, h, icon_format)),
        can_edit_role: can_manage_roles && validate_snowflake(role_id).is_some(),
    }
}

pub(super) struct BetterRoleContextPlugin;

impl NativePlugin for BetterRoleContextPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_ROLE_CONTEXT_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        super::context_menus::register_better_role_context_menu();
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        crate::plugins::api::menus::unregister_plugin("betterRoleContext");
    }
}

// ============================================================================
// 11. ForceOwnerCrown
// ============================================================================

const FORCE_OWNER_CROWN_SPEC: PluginSpec = PluginSpec {
    id: "forceOwnerCrown",
    name: "ForceOwnerCrown",
    description: "Force the owner crown next to usernames even if the server is large.",
    authors: &["GibsonHF"],
    tags: &["Roles", "Appearance", "Servers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: &[],
};

const OWNER_CROWN_TARGETS: &[UiTarget] = &[anchors::MEMBER_ROW];

/// Determines whether the guild owner crown should be displayed next to `user_id`.
pub fn should_show_owner_crown(
    user_id: &str,
    guild_owner_id: &str,
    force_enabled: bool,
    has_hoisted_admin_role: bool,
) -> bool {
    let Some(uid) = validate_snowflake(user_id) else {
        return false;
    };
    let Some(oid) = validate_snowflake(guild_owner_id) else {
        return false;
    };
    if uid != oid {
        return false;
    }
    force_enabled || !has_hoisted_admin_role
}

pub(super) struct ForceOwnerCrownPlugin;

impl NativePlugin for ForceOwnerCrownPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FORCE_OWNER_CROWN_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        OWNER_CROWN_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        let Some(subject) = anchors::subject(node) else {
            return;
        };
        let Some(guild_id) = subject.guild_id else {
            return;
        };
        match directory::owner_of(guild_id) {
            Some(owner) if owner == subject.user_id => {
                let _ = node.push(&decor::owner_crown());
            }
            Some(_) => {}
            None => directory::ensure_owner(guild_id),
        }
    }
}

// ============================================================================
// 12. FullSearchContext
// ============================================================================

const FULL_SEARCH_CONTEXT_SPEC: PluginSpec = PluginSpec {
    id: "fullSearchContext",
    name: "FullSearchContext",
    description: "Makes the message context menu in message search results have all options you'd expect",
    authors: &["GibsonHF"],
    tags: &["Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

/// Returns the complete set of message context menu actions exposed for search result messages.
pub fn full_search_context_actions(is_own_message: bool, can_manage_messages: bool) -> Vec<&'static str> {
    let mut actions = vec![
        "add-reaction",
        "reply",
        "copy-text",
        "copy-link",
        "copy-id",
        "mark-unread",
        "jump-to-message",
    ];
    if can_manage_messages {
        actions.push("pin-message");
    }
    if is_own_message {
        actions.push("edit-message");
    }
    if is_own_message || can_manage_messages {
        actions.push("delete-message");
    }
    actions
}

pub(super) struct FullSearchContextPlugin;

impl NativePlugin for FullSearchContextPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FULL_SEARCH_CONTEXT_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        super::context_menus::register_full_search_context_menu();
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        crate::plugins::api::menus::unregister_plugin("fullSearchContext");
        ctx.clear_css();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: FullSearchContext */\n\
             [class*=\"searchResult\"] [class*=\"buttons\"] {\n\
               display: flex !important;\n\
             }\n"
            .to_owned(),
        )
    }
}
