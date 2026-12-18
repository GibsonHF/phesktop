//! `PlatformIndicators` native plugin.

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef,
    SettingKind, UiNode, UiTarget,
};
use crate::plugins::people::anchors::{self, Surface};
use crate::plugins::people::decor;

// ===========================================================================
// 6. PlatformIndicators (`platformIndicators`)
// ===========================================================================

const PLATFORM_INDICATORS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "list",
        label: "List",
        description: "Show indicators in the member list",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "badges",
        label: "Badges",
        description: "Show indicators in user profiles, as badges",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "colorMobileIndicator",
        label: "Color Mobile Indicator",
        description: "Whether to make the mobile indicator match the color of the user status.",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

pub struct PlatformIndicatorsPlugin;

pub const PLATFORM_INDICATORS_SPEC: PluginSpec = PluginSpec {
    id: "platformIndicators",
    name: "PlatformIndicators",
    description: "Adds platform indicators (Desktop, Mobile, Web...) to users",
    authors: &["GibsonHF"],
    tags: &["Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/messageDecorations", "_api/memberListDecorators"],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0 | HookCaps::INCOMING_MESSAGE.0),
    settings: PLATFORM_INDICATORS_SETTINGS,
};

const PLATFORM_TARGETS: &[UiTarget] = &[
    anchors::MEMBER_ROW,
    anchors::PROFILE_FRAME,
    anchors::PROFILE_BADGES,
];

impl NativePlugin for PlatformIndicatorsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &PLATFORM_INDICATORS_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        PLATFORM_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let Some(subject) = anchors::subject(node) else {
            return;
        };
        let (enabled, small) = match subject.surface {
            Surface::MemberList => (ctx.bool("list"), true),
            Surface::Profile => (ctx.bool("badges"), false),
            Surface::Message => return,
        };
        if !enabled {
            return;
        }
        if let Some(ui) = decor::platform_indicators(subject.user_id, small) {
            let _ = anchors::place_indicator(node, subject.surface, ui);
        }
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        crate::plugins::people::directory::note_message(msg);
        false
    }
}
