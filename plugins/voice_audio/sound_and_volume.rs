use std::sync::{LazyLock, PoisonError, RwLock};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::shared::{
    DEFAULT_DISCORD_MAX_VOLUME_PCT, MAX_VOLUME_MULTIPLIER, MIN_VOLUME_MULTIPLIER,
};

// ===========================================================================
// 4. NotificationVolume (`notificationVolume`)
// ===========================================================================

const NOTIFICATION_VOLUME_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "notificationVolume",
    label: "Notification Volume",
    description: "Notification volume",
    kind: SettingKind::Number {
        default: 100.0,
        min: 0.0,
        max: 100.0,
        step: 1.0,
        unit: "%",
    },
    requires_restart: false,
}];

const NOTIFICATION_VOLUME_SPEC: PluginSpec = PluginSpec {
    id: "notificationVolume",
    name: "NotificationVolume",
    description: "Save your ears and set a separate volume for notifications and in-app sounds",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Voice"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::NOTIFICATIONS.0 | HookCaps::SOUND.0),
    settings: NOTIFICATION_VOLUME_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotificationVolumeState {
    pub enabled: bool,
    pub volume_percent: f64,
}

impl Default for NotificationVolumeState {
    fn default() -> Self {
        Self {
            enabled: false,
            volume_percent: 100.0,
        }
    }
}

static NOTIFICATION_VOLUME_STATE: LazyLock<RwLock<NotificationVolumeState>> =
    LazyLock::new(|| RwLock::new(NotificationVolumeState::default()));

/// Clamps a raw notification volume percentage to `0.0..=100.0` (default `100.0` if non-finite).
pub fn clamp_notification_volume_percent(raw_percent: f64) -> f64 {
    if !raw_percent.is_finite() {
        return 100.0;
    }
    raw_percent.clamp(0.0, 100.0)
}

/// Scales a base audio playback volume (`0.0..=1.0`) by the configured `notificationVolume`
/// percentage (`0.0..=100.0`), returning a clamped linear scalar in `0.0..=1.0`.
#[allow(dead_code)]
pub fn scale_notification_volume(base_volume: f64, setting_percent: f64) -> f64 {
    let base = if base_volume.is_finite() {
        base_volume.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let factor = clamp_notification_volume_percent(setting_percent) / 100.0;
    (base * factor).clamp(0.0, 1.0)
}

/// Reads the live notification volume scalar (`0.0..=1.0`) from `PluginContext`.
pub fn notification_volume_scalar_from_ctx(ctx: &PluginContext<'_>) -> f64 {
    clamp_notification_volume_percent(ctx.f64("notificationVolume")) / 100.0
}

/// Returns the current global `NotificationVolumeState` snapshot.
#[allow(dead_code)]
pub fn notification_volume_state() -> NotificationVolumeState {
    *NOTIFICATION_VOLUME_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct NotificationVolumePlugin;

impl NativePlugin for NotificationVolumePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NOTIFICATION_VOLUME_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let pct = clamp_notification_volume_percent(ctx.f64("notificationVolume"));
        let mut st = NOTIFICATION_VOLUME_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        st.enabled = true;
        st.volume_percent = pct;
        let _ = notification_volume_scalar_from_ctx(ctx);
        log::debug!("voice_audio: notificationVolume enabled ({pct:.0}%)");
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let pct = clamp_notification_volume_percent(ctx.f64("notificationVolume"));
        let mut st = NOTIFICATION_VOLUME_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        st.volume_percent = pct;
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = NOTIFICATION_VOLUME_STATE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            *st = NotificationVolumeState::default();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }
}

// ===========================================================================
// 6. SecretRingToneEnabler (`secretRingTone`)
// ===========================================================================

const SECRET_RINGTONE_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "onlySnow",
    label: "Only Snow",
    description: "Only play the Snow Halation Theme",
    kind: SettingKind::Bool { default: false },
    requires_restart: false,
}];

const SECRET_RINGTONE_SPEC: PluginSpec = PluginSpec {
    id: "secretRingTone",
    name: "SecretRingToneEnabler",
    description: "Always play the secret version of the discord ringtone (except during special ringtone events)",
    authors: &["GibsonHF"],
    tags: &["Notifications", "Fun"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::NOTIFICATIONS.0 | HookCaps::SOUND.0),
    settings: SECRET_RINGTONE_SETTINGS,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SecretRingtoneState {
    pub enabled: bool,
    pub only_snow: bool,
}

static SECRET_RINGTONE_STATE: LazyLock<RwLock<SecretRingtoneState>> =
    LazyLock::new(|| RwLock::new(SecretRingtoneState::default()));

/// Resolves the effective Discord call ringtone sound key.
///
/// - When `only_snow` is `true`, always selects `"call_ringing_snow_halation"` for any call ringtone.
/// - When `only_snow` is `false`, replaces standard `"call_ringing"` with `"call_ringing_beat"`
///   while preserving special seasonal event ringtones (e.g. `"call_ringing_halloween"`).
#[allow(dead_code)]
pub fn resolve_ringtone_sound(requested: &str, only_snow: bool) -> String {
    let key = requested.trim();
    if !key.starts_with("call_ringing") {
        return key.to_owned();
    }
    if only_snow {
        return "call_ringing_snow_halation".to_owned();
    }
    if key == "call_ringing" {
        "call_ringing_beat".to_owned()
    } else {
        key.to_owned()
    }
}

/// Returns the live `SecretRingtoneState`.
#[allow(dead_code)]
pub fn secret_ringtone_state() -> SecretRingtoneState {
    *SECRET_RINGTONE_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct SecretRingTonePlugin;

impl NativePlugin for SecretRingTonePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SECRET_RINGTONE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let only_snow = ctx.bool("onlySnow");
        let mut st = SECRET_RINGTONE_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        st.enabled = true;
        st.only_snow = only_snow;
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let only_snow = ctx.bool("onlySnow");
        let mut st = SECRET_RINGTONE_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        st.only_snow = only_snow;
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = SECRET_RINGTONE_STATE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            *st = SecretRingtoneState::default();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }
}

// ===========================================================================
// 13. VolumeBooster (`volumeBooster`)
// ===========================================================================

const VOLUME_BOOSTER_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "multiplier",
    label: "Multiplier",
    description: "Volume Multiplier",
    kind: SettingKind::Number {
        default: 2.0,
        min: MIN_VOLUME_MULTIPLIER,
        max: MAX_VOLUME_MULTIPLIER,
        step: 1.0,
        unit: "x",
    },
    requires_restart: false,
}];

const VOLUME_BOOSTER_SPEC: PluginSpec = PluginSpec {
    id: "volumeBooster",
    name: "VolumeBooster",
    description: "Allows you to set the user and stream volume above the default maximum",
    authors: &["GibsonHF"],
    tags: &["Voice", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::VOICE_VOLUME.0),
    settings: VOLUME_BOOSTER_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeBoosterState {
    pub enabled: bool,
    pub multiplier: f64,
    pub max_volume_percent: f64,
    pub max_gain_factor: f64,
}

impl Default for VolumeBoosterState {
    fn default() -> Self {
        Self {
            enabled: false,
            multiplier: MIN_VOLUME_MULTIPLIER,
            max_volume_percent: DEFAULT_DISCORD_MAX_VOLUME_PCT,
            max_gain_factor: DEFAULT_DISCORD_MAX_VOLUME_PCT / 100.0,
        }
    }
}

static VOLUME_BOOSTER_STATE: LazyLock<RwLock<VolumeBoosterState>> =
    LazyLock::new(|| RwLock::new(VolumeBoosterState::default()));

/// Validates and clamps a `VolumeBooster` multiplier into `1.0..=5.0` (default `2.0` if non-finite).
pub fn clamp_volume_multiplier(raw: f64) -> f64 {
    if !raw.is_finite() {
        return 2.0;
    }
    raw.clamp(MIN_VOLUME_MULTIPLIER, MAX_VOLUME_MULTIPLIER)
}

/// Computes the boosted maximum slider percentage (`200%` at 1x up to `1000%` at 5x).
pub fn boosted_max_volume_percent(multiplier: f64) -> f64 {
    DEFAULT_DISCORD_MAX_VOLUME_PCT * clamp_volume_multiplier(multiplier)
}

/// Computes the maximum linear gain factor (`2.0` at 1x up to `10.0` at 5x).
pub fn boosted_max_gain_factor(multiplier: f64) -> f64 {
    boosted_max_volume_percent(multiplier) / 100.0
}

/// Computes the clamped linear audio gain factor for a user/stream volume slider value in percent
/// (`0.0..=boosted_max_volume_percent(multiplier)` -> linear `0.0..=10.0`).
#[allow(dead_code)]
pub fn compute_boosted_gain(slider_percent: f64, multiplier: f64) -> f64 {
    if !slider_percent.is_finite() {
        return 0.0;
    }
    let max_pct = boosted_max_volume_percent(multiplier);
    slider_percent.clamp(0.0, max_pct) / 100.0
}

/// Returns the live `VolumeBoosterState` snapshot.
#[allow(dead_code)]
pub fn volume_booster_state() -> VolumeBoosterState {
    *VOLUME_BOOSTER_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct VolumeBoosterPlugin;

impl NativePlugin for VolumeBoosterPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VOLUME_BOOSTER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let mult = clamp_volume_multiplier(ctx.f64("multiplier"));
        let max_pct = boosted_max_volume_percent(mult);
        let max_gain = boosted_max_gain_factor(mult);
        {
            let mut st = VOLUME_BOOSTER_STATE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            *st = VolumeBoosterState {
                enabled: true,
                multiplier: mult,
                max_volume_percent: max_pct,
                max_gain_factor: max_gain,
            };
        }
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = VOLUME_BOOSTER_STATE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            *st = VolumeBoosterState::default();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let mult = clamp_volume_multiplier(ctx.f64("multiplier"));
        let max_pct = boosted_max_volume_percent(mult);
        let max_gain = boosted_max_gain_factor(mult);
        Some(format!(
            ":root {{\n\
               --phencord-volume-booster-multiplier: {mult:.2};\n\
               --phencord-volume-booster-max-percent: {max_pct:.0};\n\
               --phencord-volume-booster-max-gain: {max_gain:.2};\n\
               --phencord-volume-slider-scale: {mult:.2};\n\
             }}\n\
             .vc-volume-booster-slider {{\n\
               --slider-max-percent: {max_pct:.0}%;\n\
             }}\n"
        ))
    }
}
