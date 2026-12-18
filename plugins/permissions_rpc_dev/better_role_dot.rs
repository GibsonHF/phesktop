//! Native `BetterRoleDot` plugin: click any RoleDot to copy its hex colour, with optional
//! `bothStyles` username colouring and profile popout gating.

use std::collections::HashMap;
use std::sync::{LazyLock, PoisonError, RwLock};

use crate::plugins::api::{
    DispatchPhase, HookCaps, MouseButton, NativePlugin, PluginContext, PluginSpec, SettingDef,
    SettingKind, UiAction, UiColor, UiMouseAction, UiNode, UiTarget, UiText,
};

use super::helpers::format_role_color_hex;

const BETTER_ROLE_DOT_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "bothStyles",
        label: "Both Styles",
        description: "Show both role dot and coloured names",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "copyRoleColorInProfilePopout",
        label: "Copy Role Color In Profile Popout",
        description: "Allow click on role dot in profile popout to copy role color",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

const BETTER_ROLE_DOT_SPEC: PluginSpec = PluginSpec {
    id: "betterRoleDot",
    name: "BetterRoleDot",
    description: "Copy role colour on RoleDot (accessibility setting) click. Also allows using both RoleDot and coloured names simultaneously",
    authors: &["GibsonHF"],
    tags: &["Roles", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::DYNAMIC_THEME.0),
    settings: BETTER_ROLE_DOT_SETTINGS,
};

const ROLE_DOT_COPY_KEY: u32 = 1;
const ROLE_DOT_POPOUT_COPY_KEY: u32 = 2;
const MAX_ROLE_DOT_CACHE: usize = 512;

const HOSTED_ROLE_DOT_TARGET: UiTarget = UiTarget::Id("leyline::hosted::role_dot::RoleDot");
pub(super) const HOSTED_ROLES_MSG_ID: &str =
    "discord_desktop_profile::nav::profile::pronouns::Hosted<discord_desktop_profile_view::roles::RolesMsg>";
const HOSTED_ROLES_MSG_TARGET: UiTarget = UiTarget::Id(HOSTED_ROLES_MSG_ID);
pub(super) const PROFILE_ROLES_WITHIN: UiTarget = UiTarget::Within(&HOSTED_ROLES_MSG_TARGET);
const ROLE_DOT_TARGETS: &[UiTarget] = &[
    HOSTED_ROLE_DOT_TARGET,
    UiTarget::ParentOf(&HOSTED_ROLE_DOT_TARGET),
    PROFILE_ROLES_WITHIN,
    UiTarget::IdPrefix("role-dot-"),
    UiTarget::IdPrefix("reply-role-dot-"),
    UiTarget::IdPrefix("member-role-dot-"),
    UiTarget::IdPrefix("thread-role-dot-"),
    UiTarget::IdPrefix("command-role-dot-"),
    UiTarget::IdPrefix("member-activity-role-dot-"),
    UiTarget::IdPrefix("pb-role-"),
];
const ROLE_DOT_TEXT_SCOPES: &[UiTarget] = &[UiTarget::Id("msg")];

/// Caches `msg_id -> role_rgb` observed on RoleDots for `bothStyles` name colouring.
static MSG_ROLE_DOT_COLORS: LazyLock<RwLock<HashMap<u64, u32>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
/// Caches `wrapper_el_hash -> role_rgb` so a hosted `RoleDot`'s interactive `Stateful<Div>`
/// wrapper attaches an `on_click` listener with the exact solid colour of its inner circle.
static WRAPPER_ROLE_DOT_COLORS: LazyLock<RwLock<HashMap<u64, u32>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn cache_role_color(cache: &LazyLock<RwLock<HashMap<u64, u32>>>, key: u64, rgb: u32) {
    let mut map = cache.write().unwrap_or_else(PoisonError::into_inner);
    if !map.contains_key(&key) && map.len() >= MAX_ROLE_DOT_CACHE {
        if let Some(evict) = map.keys().next().copied() {
            map.remove(&evict);
        }
    }
    map.insert(key, rgb);
}

/// Resolves the hex color copied when clicking a RoleDot, honoring `copyRoleColorInProfilePopout`.
pub fn role_dot_copy_color(
    role_color: u32,
    in_profile_popout: bool,
    ctx: &PluginContext<'_>,
) -> Option<String> {
    if in_profile_popout && !ctx.bool("copyRoleColorInProfilePopout") {
        return None;
    }
    format_role_color_hex(role_color)
}

fn is_profile_popout_role_dot(node: &UiNode<'_>) -> bool {
    node.id_name().is_some_and(|n| n.starts_with("pb-role-"))
        || node.has_ancestor(UiTarget::Id("pb-roles-list"))
        || node.has_ancestor(UiTarget::Id("popout-frame"))
        || node.has_ancestor(UiTarget::Id("profile-body"))
        || node.has_ancestor(HOSTED_ROLES_MSG_TARGET)
}

fn in_profile_surface(node: &UiNode<'_>) -> bool {
    node.has_ancestor(UiTarget::Id("profile-body"))
        || node.has_ancestor(UiTarget::Id("popout-frame"))
        || node.has_ancestor(UiTarget::Id("pb-roles-list"))
}

pub(super) struct BetterRoleDotPlugin;

impl NativePlugin for BetterRoleDotPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_ROLE_DOT_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        MSG_ROLE_DOT_COLORS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        WRAPPER_ROLE_DOT_COLORS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        ROLE_DOT_TARGETS
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        ROLE_DOT_TEXT_SCOPES
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if node.target() == PROFILE_ROLES_WITHIN {
            // Profile popout role pills place the colored 12x12 dot as an anonymous leaf `Div`
            // inside `profile-body > Hosted<RolesMsg> > el#<list> > el#<pill>`. Skip named pills,
            // buttons, and multi-child cards so unrelated elements in `profile-body` stay untouched.
            if !ctx.bool("copyRoleColorInProfilePopout")
                || node.id_name().is_some()
                || node.label().is_some()
                || node.automation_id().is_some()
                || node.len() > 1
                || node.ancestor_number("el").is_none()
                || !node.has_ancestor(HOSTED_ROLES_MSG_TARGET)
                || !in_profile_surface(node)
            {
                return;
            }
            let Some(rgb) = node.background().filter(|&c| c != 0) else {
                return;
            };
            if role_dot_copy_color(rgb, true, ctx).is_none() {
                return;
            }
            let action = UiAction::new(ROLE_DOT_POPOUT_COPY_KEY, u64::from(rgb));
            let _ = node.on_mouse_down(
                UiMouseAction::new(MouseButton::Left, DispatchPhase::Bubble, action)
                    .stop_propagation(),
            );
            return;
        }
        let rgb = match node.background().filter(|&c| c != 0) {
            Some(rgb) => {
                if node.target() == HOSTED_ROLE_DOT_TARGET {
                    if let Some(wrapper_id) = node.ancestor_number("el") {
                        cache_role_color(&WRAPPER_ROLE_DOT_COLORS, wrapper_id, rgb);
                    }
                    if ctx.bool("bothStyles") {
                        if let Some(msg_id) = node.ancestor_number("msg") {
                            cache_role_color(&MSG_ROLE_DOT_COLORS, msg_id, rgb);
                        }
                    }
                    // Hosted `RoleDot` paints its inner circle with a non-hovered hitbox; its
                    // enclosing `ParentOf` `Stateful<Div>` wrapper owns the hovered hitbox.
                    return;
                }
                rgb
            }
            None => {
                let Some(wrapper_id) = node.id_number() else {
                    return;
                };
                let Some(rgb) = WRAPPER_ROLE_DOT_COLORS
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&wrapper_id)
                    .copied()
                else {
                    return;
                };
                rgb
            }
        };
        if ctx.bool("bothStyles") {
            if let Some(msg_id) = node.ancestor_number("msg") {
                cache_role_color(&MSG_ROLE_DOT_COLORS, msg_id, rgb);
            }
        }
        let in_popout = is_profile_popout_role_dot(node);
        if role_dot_copy_color(rgb, in_popout, ctx).is_none() {
            return;
        }
        let key = if in_popout {
            ROLE_DOT_POPOUT_COPY_KEY
        } else {
            ROLE_DOT_COPY_KEY
        };
        let action = UiAction::new(key, u64::from(rgb));
        if !node.on_click(action) {
            let _ = node.on_mouse_down(
                UiMouseAction::new(MouseButton::Left, DispatchPhase::Bubble, action)
                    .stop_propagation(),
            );
        }
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, ctx: &PluginContext<'_>) {
        if !ctx.bool("bothStyles") {
            return;
        }
        let is_name = text.nearest_id().is_some_and(|id| {
            id == "name"
                || (id == "el"
                    && !text.text().is_empty()
                    && text.ancestor_label("el") == Some(text.text()))
        });
        if !is_name {
            return;
        }
        let Some(msg_id) = text.ancestor_number("msg") else {
            return;
        };
        let rgb = MSG_ROLE_DOT_COLORS
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&msg_id)
            .copied();
        if let Some(rgb) = rgb {
            let _ = text.set_color(UiColor::Rgb(rgb));
        }
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        let in_popout = match action.key {
            ROLE_DOT_COPY_KEY => false,
            ROLE_DOT_POPOUT_COPY_KEY => true,
            _ => return,
        };
        if let Some(hex) = role_dot_copy_color(action.arg as u32, in_popout, ctx) {
            let _ = ctx.copy_text(&hex);
        }
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let both_styles = ctx.bool("bothStyles");
        let copy_in_popout = ctx.bool("copyRoleColorInProfilePopout");

        let mut css = String::from(
            "/* Phencord: BetterRoleDot */\n\
             [class*=\"roleDot\"] { cursor: pointer; }\n",
        );
        if both_styles {
            css.push_str(
                ":root { --phencord-role-dot-both-styles: 1; }\n\
                 [class*=\"username\"][style*=\"color\"] + [class*=\"roleDot\"],\n\
                 [class*=\"roleDot\"] + [class*=\"username\"] {\n\
                   display: inline-flex !important;\n\
                   opacity: 1 !important;\n\
                 }\n",
            );
        }
        if copy_in_popout {
            css.push_str(
                ":root { --phencord-role-dot-popout-copy: 1; }\n\
                 [class*=\"userPopout\"] [class*=\"roleCircle\"],\n\
                 [class*=\"userPopout\"] [class*=\"roleDot\"] {\n\
                   cursor: copy !important;\n\
                 }\n",
            );
        }
        Some(css)
    }
}
