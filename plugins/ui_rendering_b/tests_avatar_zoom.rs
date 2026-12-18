use phencord_common::PhencordConfig;
use serde_json::json;

use super::avatar_zoom::{UNLOCKED_AVATAR_ZOOM_SPEC, UnlockedAvatarZoomPlugin, avatar_max_zoom};
use crate::plugin_bus::avatar_zoom::requested;
use crate::plugins::api::{NativePlugin, PluginContext, SettingKind};
use crate::plugins::{PluginSupport, plugin_support};

fn with_multiplier(value: f64) -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("unlockedAvatarZoom", "zoomMultiplier", json!(value));
    cfg
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn max_zoom_follows_the_multiplier_inside_vencords_slider_range() {
    assert_eq!(avatar_max_zoom(4.0), 4.0);
    assert_eq!(avatar_max_zoom(7.0), 7.0);
    assert_eq!(avatar_max_zoom(0.5), 2.0);
    assert_eq!(avatar_max_zoom(100.0), 16.0);
    assert_eq!(avatar_max_zoom(f64::NAN), 4.0);
    assert_eq!(avatar_max_zoom(f64::INFINITY), 4.0);
}

#[test]
fn setting_matches_vencord_slider_definition() {
    let SettingKind::Number {
        default,
        min,
        max,
        step,
        ..
    } = UNLOCKED_AVATAR_ZOOM_SPEC.settings[0].kind
    else {
        panic!("zoomMultiplier must be a number setting");
    };
    assert_eq!((default, min, max, step), (4.0, 2.0, 16.0, 1.0));
}

#[test]
fn plugin_is_supported_and_hot_reloadable() {
    let _guard = lock();
    assert_eq!(plugin_support("unlockedAvatarZoom"), PluginSupport::Native);
    let spec = crate::plugins::find_spec("unlockedAvatarZoom").expect("registered spec");
    assert!(!spec.requires_restart);
    assert!(!spec.default_enabled);
}

#[test]
fn lifecycle_publishes_the_configured_max_to_the_bus() {
    let _guard = lock();
    let plugin = UnlockedAvatarZoomPlugin;

    let default_cfg = PhencordConfig::default();
    plugin.on_enable(&PluginContext::new(plugin.spec(), &default_cfg));
    assert_eq!(requested(), (true, 4.0));

    let custom = with_multiplier(12.0);
    plugin.on_settings_changed(&PluginContext::new(plugin.spec(), &custom));
    assert_eq!(requested(), (true, 12.0));

    plugin.on_disable(&PluginContext::new(plugin.spec(), &custom));
    assert!(!requested().0);
}

#[test]
fn out_of_range_settings_are_clamped_before_reaching_the_bus() {
    let _guard = lock();
    let plugin = UnlockedAvatarZoomPlugin;
    let cfg = with_multiplier(99.0);
    plugin.on_enable(&PluginContext::new(plugin.spec(), &cfg));
    assert_eq!(requested(), (true, 16.0));
    plugin.on_disable(&PluginContext::new(plugin.spec(), &cfg));
}
