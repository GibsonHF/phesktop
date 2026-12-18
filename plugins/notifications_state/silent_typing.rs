//! SilentTyping plugin.

use std::collections::HashSet;
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::actions::{self, ToastKind};
use crate::plugins::api::{
    mutate_json_content, parse_id_list, HookCaps, NativePlugin, PluginContext, PluginSpec,
    SettingDef, SettingKind, Ui, UiAction, UiNode, UiTarget, CHAT_BAR_BUTTONS,
};

const SILENT_TYPING_ACTION: u32 = 1;
const SILENT_TYPING_TARGETS: &[UiTarget] = &[CHAT_BAR_BUTTONS];

// ---------------------------------------------------------------------------
// 15. SilentTyping
// ---------------------------------------------------------------------------

static SILENT_TYPING_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "showIcon",
        label: "Show Icon",
        description: "Show an icon for toggling the plugin",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "isEnabled",
        label: "Is Enabled",
        description: "Toggle functionality",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showTypingIn",
        label: "Show Typing In",
        description: "Comma-separated list of channel IDs to always show typing in",
        kind: SettingKind::String {
            default: "",
            placeholder: "channel_id_1, channel_id_2",
        },
        requires_restart: false,
    },
];

pub static SILENT_TYPING_SPEC: PluginSpec = PluginSpec {
    id: "silentTyping",
    name: "SilentTyping",
    description: "Hide that you are typing",
    authors: &["GibsonHF"],
    tags: &["Chat", "Privacy"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::TYPING
        .union(HookCaps::UI)
        .union(HookCaps::OUTGOING_MESSAGE),
    settings: SILENT_TYPING_SETTINGS,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SilentTypingPolicy {
    pub active: bool,
    pub show_icon: bool,
    pub context_menu: bool,
    pub is_enabled: bool,
    pub excluded_locations: HashSet<String>,
}

impl SilentTypingPolicy {
    pub fn from_context(ctx: &PluginContext<'_>, active: bool) -> Self {
        let mut excluded_locations: HashSet<String> = parse_id_list(ctx.str("showTypingIn"))
            .into_iter()
            .map(str::to_owned)
            .collect();
        // Also honor legacy `disabledLocations` key if present in user config.
        let legacy = ctx
            .config
            .plugin_setting_str(SILENT_TYPING_SPEC.id, "disabledLocations", "");
        for id in parse_id_list(legacy) {
            excluded_locations.insert(id.to_owned());
        }
        Self {
            active,
            show_icon: ctx.bool("showIcon"),
            context_menu: ctx.bool("contextMenu"),
            is_enabled: ctx.bool("isEnabled"),
            excluded_locations,
        }
    }

    pub fn should_suppress(&self, channel_id: &str, guild_id: Option<&str>) -> bool {
        if !self.active || !self.is_enabled {
            return false;
        }
        let cid = channel_id.trim();
        if !cid.is_empty() && self.excluded_locations.contains(cid) {
            return false;
        }
        if let Some(gid) = guild_id.map(str::trim).filter(|s| !s.is_empty()) {
            if self.excluded_locations.contains(gid) {
                return false;
            }
        }
        true
    }
}

static SILENT_TYPING_STATE: LazyLock<RwLock<SilentTypingPolicy>> =
    LazyLock::new(|| RwLock::new(SilentTypingPolicy::default()));

/// Returns whether outbound typing indicators should be suppressed for `(channel_id, guild_id)`
/// according to the active `SilentTyping` policy.
pub fn should_suppress_typing(channel_id: &str, guild_id: Option<&str>) -> bool {
    SILENT_TYPING_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .should_suppress(channel_id, guild_id)
}

/// Evaluates typing suppression directly against an explicit `PluginContext`.
pub fn should_suppress_typing_with_ctx(
    channel_id: &str,
    guild_id: Option<&str>,
    ctx: &PluginContext<'_>,
) -> bool {
    SilentTypingPolicy::from_context(ctx, true).should_suppress(channel_id, guild_id)
}

/// Returns a snapshot of the active `SilentTyping` policy (`showIcon`, `contextMenu`, `isEnabled`,
/// excluded channel/guild IDs).
pub fn silent_typing_policy() -> SilentTypingPolicy {
    SILENT_TYPING_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Toggles the live `SilentTyping` suppression switch and returns the new `is_enabled` state.
pub fn silent_typing_toggle() -> bool {
    let mut st = SILENT_TYPING_STATE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    st.is_enabled = !st.is_enabled;
    st.is_enabled
}

fn silent_typing_set(enabled: bool) {
    SILENT_TYPING_STATE
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .is_enabled = enabled;
}

fn silent_typing_command_value(content: &str) -> Option<Option<bool>> {
    let rest = content.trim().strip_prefix("/silenttype")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let value = rest
        .trim()
        .strip_prefix("value:")
        .unwrap_or_else(|| rest.trim())
        .trim();
    Some(match value.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" => Some(true),
        "false" | "off" | "no" => Some(false),
        _ => None,
    })
}

pub(super) struct SilentTypingPlugin;

impl NativePlugin for SilentTypingPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SILENT_TYPING_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        *SILENT_TYPING_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = SilentTypingPolicy::from_context(ctx, true);
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        *SILENT_TYPING_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = SilentTypingPolicy::from_context(ctx, true);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *SILENT_TYPING_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = SilentTypingPolicy::default();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        SILENT_TYPING_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if !ctx.bool("showIcon") {
            return;
        }
        let button = if silent_typing_policy().is_enabled {
            Ui::icon_button(
                "EyeSlash",
                "Disable Silent Typing",
                UiAction::new(SILENT_TYPING_ACTION, 0),
            )
        } else {
            Ui::icon_button(
                "Keyboard",
                "Enable Silent Typing",
                UiAction::new(SILENT_TYPING_ACTION, 0),
            )
        };
        node.push(&button);
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        if action.key == SILENT_TYPING_ACTION {
            silent_typing_toggle();
            ctx.refresh_ui();
        }
    }

    fn on_outgoing_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |content| {
            let value = silent_typing_command_value(content)?;
            let enabled = value.unwrap_or_else(|| !silent_typing_policy().is_enabled);
            silent_typing_set(enabled);
            let text = if enabled {
                "Silent typing enabled!"
            } else {
                "Silent typing disabled!"
            };
            actions::toast(text, ToastKind::Plain);
            Some(String::new())
        })
    }
}
