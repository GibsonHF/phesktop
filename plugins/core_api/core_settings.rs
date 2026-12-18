use std::sync::atomic::{AtomicBool, Ordering};

use phencord_common::health::{self, SubsystemStatus};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

// ---------------------------------------------------------------------------
// 1. AccessGate (`_core/accessGate`) — opt-in via `access_gate_bypass`
// ---------------------------------------------------------------------------

static ACCESS_GATE_ACTIVE: AtomicBool = AtomicBool::new(false);

const ACCESS_GATE_SPEC: PluginSpec = PluginSpec {
    id: "_core/accessGate",
    name: "AccessGate",
    description: "Unlocks Discord Phoenix client access and disables beta locks",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct AccessGatePlugin;

impl NativePlugin for AccessGatePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ACCESS_GATE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        ACCESS_GATE_ACTIVE.store(true, Ordering::Release);
        if let Some(status) = access_gate_status() {
            log::debug!(
                "core_api/accessGate: active (state={:?}, detail={})",
                status.state,
                status.detail
            );
        }
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        ACCESS_GATE_ACTIVE.store(false, Ordering::Release);
    }
}

#[allow(dead_code)]
pub fn is_access_gate_active() -> bool {
    ACCESS_GATE_ACTIVE.load(Ordering::Acquire)
}

#[allow(dead_code)]
pub fn access_gate_status() -> Option<SubsystemStatus> {
    health::snapshot().subsystems.remove("access_gate")
}

// ---------------------------------------------------------------------------
// 2. Settings (`_core/settings`) — Required Core
// ---------------------------------------------------------------------------

const SETTINGS_LOCATIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "At the very top",
        value: "top",
    },
    SelectChoice {
        label: "Above the Nitro section",
        value: "aboveNitro",
    },
    SelectChoice {
        label: "Below the Nitro section",
        value: "belowNitro",
    },
    SelectChoice {
        label: "Above Activity Settings",
        value: "aboveActivity",
    },
    SelectChoice {
        label: "Below Activity Settings",
        value: "belowActivity",
    },
    SelectChoice {
        label: "At the very bottom",
        value: "bottom",
    },
];

const SETTINGS_DEFS: &[SettingDef] = &[SettingDef {
    key: "settingsLocation",
    label: "Settings Location",
    description: "Where to put the Phencord settings section",
    kind: SettingKind::Select {
        default: "aboveNitro",
        options: SETTINGS_LOCATIONS,
    },
    requires_restart: false,
}];

const SETTINGS_SPEC: PluginSpec = PluginSpec {
    id: "_core/settings",
    name: "Settings",
    description: "Adds Settings UI and debug info",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: SETTINGS_DEFS,
};

/// The Phencord section in Discord's settings is installed by the loader (`settings/`) and
/// placed at the configured location. QuickCSS is switched on the Phencord page.
pub(super) struct SettingsPlugin;

impl NativePlugin for SettingsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SETTINGS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        crate::settings::set_location(ctx.str("settingsLocation"));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        crate::settings::set_location(ctx.str("settingsLocation"));
    }
}
