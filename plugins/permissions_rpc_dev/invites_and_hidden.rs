//! PauseInvitesForever and PermissionFreeWill plugins.

use serde_json::{json, Value};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

// ============================================================================
// 16. PauseInvitesForever
// ============================================================================

const PAUSE_INVITES_FOREVER_SPEC: PluginSpec = PluginSpec {
    id: "pauseInvitesForever",
    name: "PauseInvitesForever",
    description: "Brings back the option to pause invites indefinitely that stupit Discord removed.",
    authors: &["GibsonHF"],
    tags: &["Servers"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

/// Builds a Discord guild PATCH payload toggling the `INVITES_DISABLED` feature flag cleanly.
pub fn build_pause_invites_payload(existing_features: &[&str], pause: bool) -> Value {
    let mut features: Vec<String> = existing_features
        .iter()
        .map(|s| (*s).to_owned())
        .filter(|s| s != "INVITES_DISABLED")
        .collect();
    if pause {
        features.push("INVITES_DISABLED".to_owned());
    }
    json!({ "features": features })
}

pub(super) struct PauseInvitesForeverPlugin;

impl NativePlugin for PauseInvitesForeverPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &PAUSE_INVITES_FOREVER_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: PauseInvitesForever */\n\
             :root { --phencord-pause-invites-forever: 1; }\n"
                .to_owned(),
        )
    }
}

// ============================================================================
// 17. PermissionFreeWill
// ============================================================================

const PERMISSION_FREE_WILL_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "lockout",
        label: "Lockout",
        description: "Bypass the permission lockout prevention (\"Pretty sure you don't want to do this\")",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "onboarding",
        label: "Onboarding",
        description: "Bypass the onboarding requirements (\"Making this change will make your server incompatible [...]\")",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
];

const PERMISSION_FREE_WILL_SPEC: PluginSpec = PluginSpec {
    id: "permissionFreeWill",
    name: "PermissionFreeWill",
    description: "Disables the client-side restrictions for channel permission management.",
    authors: &["GibsonHF"],
    tags: &["Servers", "Roles"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: PERMISSION_FREE_WILL_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermissionEditorUiPolicy {
    pub suppress_lockout_prompt: bool,
    pub suppress_onboarding_prompt: bool,
}

/// Evaluates client-side UI prompt preferences for channel permission editing.
pub fn permission_editor_ui_policy(ctx: &PluginContext<'_>) -> PermissionEditorUiPolicy {
    PermissionEditorUiPolicy {
        suppress_lockout_prompt: ctx.bool("lockout"),
        suppress_onboarding_prompt: ctx.bool("onboarding"),
    }
}

pub(super) struct PermissionFreeWillPlugin;

impl NativePlugin for PermissionFreeWillPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &PERMISSION_FREE_WILL_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let policy = permission_editor_ui_policy(ctx);
        let lockout = usize::from(policy.suppress_lockout_prompt);
        let onboarding = usize::from(policy.suppress_onboarding_prompt);
        Some(format!(
            "/* Phencord: PermissionFreeWill (lockout={lockout}, onboarding={onboarding}) */\n\
             :root {{\n\
               --phencord-perm-freewill-lockout: {lockout};\n\
               --phencord-perm-freewill-onboarding: {onboarding};\n\
             }}\n"
        ))
    }
}
