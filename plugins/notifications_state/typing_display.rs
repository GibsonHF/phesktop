//! TypingIndicator and TypingTweaks plugins.

use serde_json::Value;

use crate::plugins::api::{
    parse_hex_color, HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef,
    SettingKind, Ui, UiColor, UiNode, UiTarget, UiText,
};

use super::helpers::read_select_u8;
use super::{typing_roles, typing_state};

// ---------------------------------------------------------------------------
// 17. TypingIndicator
// ---------------------------------------------------------------------------

static TYPING_INDICATOR_MODE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Avatars and animated dots",
        value: "3",
    },
    SelectChoice {
        label: "Animated dots",
        value: "1",
    },
    SelectChoice {
        label: "Avatars",
        value: "2",
    },
];

static TYPING_INDICATOR_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "includeCurrentChannel",
        label: "Include Current Channel",
        description: "Whether to show the typing indicator for the currently selected channel",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "includeMutedChannels",
        label: "Include Muted Channels",
        description: "Whether to show the typing indicator for muted channels.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "includeIgnoredUsers",
        label: "Include Ignored Users",
        description: "Whether to show the typing indicator for ignored users.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "includeBlockedUsers",
        label: "Include Blocked Users",
        description: "Whether to show the typing indicator for blocked users.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "indicatorMode",
        label: "Indicator Mode",
        description: "How should the indicator be displayed?",
        kind: SettingKind::Select {
            default: "3",
            options: TYPING_INDICATOR_MODE_OPTIONS,
        },
        requires_restart: false,
    },
];

pub static TYPING_INDICATOR_SPEC: PluginSpec = PluginSpec {
    id: "typingIndicator",
    name: "TypingIndicator",
    description: "Adds an indicator if someone is typing on a channel.",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Appearance", "Servers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: TYPING_INDICATOR_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingIndicatorMode {
    Dots = 1,
    Avatars = 2,
    DotsAndAvatars = 3,
}

impl TypingIndicatorMode {
    pub fn show_dots(self) -> bool {
        matches!(self, Self::Dots | Self::DotsAndAvatars)
    }

    pub fn show_avatars(self) -> bool {
        matches!(self, Self::Avatars | Self::DotsAndAvatars)
    }
}

/// Shared metadata for a user currently typing in a channel (used by `TypingIndicator` and `TypingTweaks`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypingUserInfo {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub role_color: Option<String>,
    pub is_blocked: bool,
    pub is_ignored: bool,
}

/// Resolves the configured `TypingIndicatorMode` from `indicatorMode`.
pub fn typing_indicator_mode(ctx: &PluginContext<'_>) -> TypingIndicatorMode {
    match read_select_u8(ctx, "indicatorMode", 3) {
        1 => TypingIndicatorMode::Dots,
        2 => TypingIndicatorMode::Avatars,
        _ => TypingIndicatorMode::DotsAndAvatars,
    }
}

/// Filters active channel typers honoring `includeCurrentChannel`, `includeMutedChannels`,
/// `includeIgnoredUsers`, and `includeBlockedUsers`.
pub fn filter_channel_typers(
    channel_id: &str,
    current_channel_id: Option<&str>,
    is_channel_muted: bool,
    typers: &[TypingUserInfo],
    ctx: &PluginContext<'_>,
) -> Vec<TypingUserInfo> {
    if is_channel_muted && !ctx.bool("includeMutedChannels") {
        return Vec::new();
    }
    if current_channel_id.is_some_and(|cur| cur == channel_id)
        && !ctx.bool("includeCurrentChannel")
    {
        return Vec::new();
    }
    let allow_blocked = ctx.bool("includeBlockedUsers");
    let allow_ignored = ctx.bool("includeIgnoredUsers");

    typers
        .iter()
        .filter(|u| (allow_blocked || !u.is_blocked) && (allow_ignored || !u.is_ignored))
        .cloned()
        .collect()
}

const INDICATOR_TARGETS: &[UiTarget] = &[
    UiTarget::Id("thread-channel-spine"),
    UiTarget::Id("el"),
    UiTarget::Id("ch-wrap"),
    UiTarget::Id("dm-wrap"),
    UiTarget::Id("chat-typing-channel"),
];
const INDICATOR_TEXT_SCOPES: &[UiTarget] = &[
    UiTarget::Id("channel-list-box"),
    UiTarget::Id("typing-row"),
];

/// Returns live user IDs currently typing in `channel_id` (within Discord's 10s typing window).
#[allow(dead_code)]
pub fn active_typers_in_channel(channel_id: &str) -> Vec<String> {
    typing_state::active_typers_str(channel_id)
}

const MAX_INDICATOR_AVATARS: usize = 3;

/// Sentence in the indicator tooltip for the people currently typing.
fn typing_tooltip(typers: &[TypingUserInfo]) -> String {
    let names: Vec<&str> = typers.iter().map(|u| u.display_name.as_str()).collect();
    match names.as_slice() {
        [] => String::new(),
        [a] => format!("{a} is typing..."),
        [a, b] => format!("{a} and {b} are typing..."),
        [a, b, c] => format!("{a}, {b}, and {c} are typing..."),
        [a, b, rest @ ..] if crate::plugins::is_active("typingTweaks") => {
            format!("{a}, {b}, and {} others are typing...", rest.len())
        }
        _ => "Several people are typing...".to_owned(),
    }
}

/// Builds the indicator element pushed onto a channel row with active typers.
pub(super) fn typing_indicator_ui(mode: TypingIndicatorMode, typers: &[TypingUserInfo]) -> Ui {
    let mut parts: Vec<Ui> = Vec::new();
    if mode.show_avatars() {
        parts.extend(
            typers
                .iter()
                .take(MAX_INDICATOR_AVATARS)
                .filter_map(|u| u.avatar_url.clone())
                .map(|url| Ui::avatar(url, 16.0)),
        );
    }
    if mode.show_dots() {
        parts.push(
            Ui::icon_tip("ChatDots", typing_tooltip(typers)).color(UiColor::Strong),
        );
    }
    Ui::row(2.0, parts)
}

pub(super) struct TypingIndicatorPlugin;

impl NativePlugin for TypingIndicatorPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &TYPING_INDICATOR_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        typing_state::clear_indicator_state();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        if let Some(channel_id) = typing_state::ingest_indicator_gateway(event, data) {
            let notified = typing_state::tracked_channel_view(channel_id)
                .is_some_and(crate::plugins::api::actions::notify_view);
            if !notified {
                ctx.refresh_ui();
            }
        }
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        INDICATOR_TARGETS
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        INDICATOR_TEXT_SCOPES
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, ctx: &PluginContext<'_>) {
        if let Some(cid) = text.ancestor_number("chat-typing-channel") {
            typing_state::record_current_channel(cid);
        }
        if let (Some(gid), Some(el_hash)) = (
            text.ancestor_number("channel-list-box"),
            text.ancestor_number("el"),
        ) {
            let had_mapping = typing_state::resolve_el_channel(gid, el_hash, None).is_some();
            match typing_state::learn_channel_el(gid, text.text(), el_hash) {
                Some(cid) => {
                    if !had_mapping
                        && !typing_state::visible_typers_for_channel(cid, ctx).is_empty()
                    {
                        ctx.refresh_ui();
                    }
                }
                None if !had_mapping => typing_state::request_guild_channels(gid),
                None => {}
            }
        }
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let Some(id_name) = node.id_name() else {
            return;
        };
        if id_name == "chat-typing-channel" {
            if let Some(cid) = node.id_number() {
                typing_state::record_current_channel(cid);
            }
            return;
        }
        let channel_id = match id_name {
            "dm-wrap" | "ch-wrap" | "thread-channel-spine" => node.id_number(),
            "el" => {
                let Some(gid) = node.ancestor_number("channel-list-box") else {
                    return;
                };
                let Some(el_hash) = node.id_number() else {
                    return;
                };
                let resolved = typing_state::resolve_el_channel(gid, el_hash, node.label());
                if let Some(cid) = resolved {
                    if node.automation_id() == Some("sidebar-channel") {
                        typing_state::record_current_channel(cid);
                    }
                }
                resolved
            }
            _ => None,
        };
        let Some(cid) = channel_id else {
            return;
        };
        if let Some(view_id) = node.view_id() {
            typing_state::record_channel_view(cid, view_id);
        }
        let typers = typing_state::visible_typers_for_channel(cid, ctx);
        if typers.is_empty() {
            return;
        }
        let mode = typing_indicator_mode(ctx);
        let _ = node.push(&typing_indicator_ui(mode, &typers));
    }
}

// ---------------------------------------------------------------------------
// 18. TypingTweaks
// ---------------------------------------------------------------------------

static TYPING_TWEAKS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "showAvatars",
        label: "Show Avatars",
        description: "Show avatars in the typing indicator",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showRoleColors",
        label: "Show Role Colors",
        description: "Show role colors in the typing indicator",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "alternativeFormatting",
        label: "Alternative Formatting",
        description: "Show a more useful message when several users are typing",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

pub static TYPING_TWEAKS_SPEC: PluginSpec = PluginSpec {
    id: "typingTweaks",
    name: "TypingTweaks",
    description: "Show avatars and role colours in the typing indicator",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: TYPING_TWEAKS_SETTINGS,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypingUserDisplay {
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub role_color_hex: Option<String>,
}

/// Formats the typing bar status text honoring `alternativeFormatting`.
pub fn format_typing_users(typers: &[TypingUserInfo], ctx: &PluginContext<'_>) -> String {
    match typers {
        [] => String::new(),
        [a] => format!("{} is typing...", a.display_name),
        [a, b] => format!("{} and {} are typing...", a.display_name, b.display_name),
        [a, b, c] => format!(
            "{}, {}, and {} are typing...",
            a.display_name, b.display_name, c.display_name
        ),
        [a, b, rest @ ..] => {
            if ctx.bool("alternativeFormatting") {
                format!(
                    "{}, {}, and {} others are typing...",
                    a.display_name,
                    b.display_name,
                    rest.len()
                )
            } else {
                "Several people are typing...".to_owned()
            }
        }
    }
}

/// Resolves per-user typing display styling honoring `showAvatars` and `showRoleColors`.
pub fn format_typing_user_style(
    typer: &TypingUserInfo,
    ctx: &PluginContext<'_>,
) -> TypingUserDisplay {
    let avatar_url = if ctx.bool("showAvatars") {
        typer.avatar_url.clone().filter(|u| !u.trim().is_empty())
    } else {
        None
    };
    let role_color_hex = if ctx.bool("showRoleColors") {
        typer.role_color.as_deref().and_then(|raw| {
            let c = parse_hex_color(raw)?;
            Some(format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b))
        })
    } else {
        None
    };
    TypingUserDisplay {
        display_name: typer.display_name.clone(),
        avatar_url,
        role_color_hex,
    }
}

const TWEAKS_TARGETS: &[UiTarget] = &[UiTarget::Id("typing-row")];
const TWEAKS_TEXT_SCOPES: &[UiTarget] = &[UiTarget::Id("typing-row")];
const SEVERAL_USERS_THRESHOLD: usize = 3;

pub(super) struct TypingTweaksPlugin;

impl NativePlugin for TypingTweaksPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &TYPING_TWEAKS_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        typing_roles::clear_tweaks_state();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        typing_roles::ingest_tweaks_gateway(event, data);
        if typing_state::ingest_indicator_gateway(event, data).is_some() {
            ctx.refresh_ui();
        }
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TWEAKS_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if !ctx.bool("showAvatars") {
            return;
        }
        let Some(channel_id) = node.ancestor_number("chat-typing-channel") else {
            return;
        };
        let avatars: Vec<Ui> = typing_state::tweaks_typers(channel_id)
            .into_iter()
            .filter_map(|u| u.avatar_url)
            .map(|url| Ui::avatar(url, 16.0))
            .collect();
        if !avatars.is_empty() {
            let _ = node.insert(0, &Ui::row(2.0, avatars));
        }
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        TWEAKS_TEXT_SCOPES
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, ctx: &PluginContext<'_>) {
        if ctx.bool("alternativeFormatting") {
            let typers = text
                .ancestor_number("chat-typing-channel")
                .map(typing_state::tweaks_typers)
                .unwrap_or_default();
            if typers.len() > SEVERAL_USERS_THRESHOLD {
                let _ = text.set_text(&format_typing_users(&typers, ctx));
            }
        }
        if !ctx.bool("showRoleColors") {
            return;
        }
        let Some(guild_id) = text.ancestor_number("chat-typing-guild") else {
            return;
        };
        let typers = text
            .ancestor_number("chat-typing-channel")
            .map(typing_state::tweaks_typers)
            .unwrap_or_default();
        let run_count = text.runs();
        for i in 0..run_count {
            let Some(range) = text.run_range(i) else {
                continue;
            };
            let Some(slice) = text.text().get(range) else {
                continue;
            };
            if let Some(rgb) = typing_roles::typing_name_color(&typers, guild_id, slice) {
                let _ = text.set_run_color(i, UiColor::Rgb(rgb));
            }
        }
    }
}
