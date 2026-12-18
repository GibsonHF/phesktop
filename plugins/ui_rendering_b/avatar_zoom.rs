use crate::plugin_bus::avatar_zoom;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

const DEFAULT_MULTIPLIER: f64 = 4.0;
const MIN_MULTIPLIER: f64 = 2.0;
const MAX_MULTIPLIER: f64 = 16.0;

const UNLOCKED_AVATAR_ZOOM_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "zoomMultiplier",
    label: "Zoom Multiplier",
    description: "Zoom multiplier",
    kind: SettingKind::Number {
        default: DEFAULT_MULTIPLIER,
        min: MIN_MULTIPLIER,
        max: MAX_MULTIPLIER,
        step: 1.0,
        unit: "x",
    },
    requires_restart: false,
}];

pub const UNLOCKED_AVATAR_ZOOM_SPEC: PluginSpec = PluginSpec {
    id: "unlockedAvatarZoom",
    name: "UnlockedAvatarZoom",
    description: "Allows you to zoom in further in the image crop tool when changing your avatar",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: UNLOCKED_AVATAR_ZOOM_SETTINGS,
};

pub fn avatar_max_zoom(multiplier: f64) -> f32 {
    if multiplier.is_finite() {
        multiplier.clamp(MIN_MULTIPLIER, MAX_MULTIPLIER) as f32
    } else {
        DEFAULT_MULTIPLIER as f32
    }
}

pub struct UnlockedAvatarZoomPlugin;

impl UnlockedAvatarZoomPlugin {
    fn publish(&self, wanted: bool, ctx: &PluginContext<'_>) {
        avatar_zoom::set_wanted(wanted, avatar_max_zoom(ctx.f64("zoomMultiplier")));
    }
}

impl NativePlugin for UnlockedAvatarZoomPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &UNLOCKED_AVATAR_ZOOM_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.publish(true, ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        self.publish(false, ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.publish(true, ctx);
    }
}
