//! Unit tests for `ShowAllMessageButtons` native hover-bar configuration and lifecycle.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use super::buttons_and_connections::{
    ShowAllButtonsConfig, ShowAllMessageButtonsPlugin, show_all_buttons_config,
};
use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext};

#[test]
fn show_all_message_buttons_declares_client_gates_and_syncs_no_reactions_setting() {
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let plugin = ShowAllMessageButtonsPlugin;
    let spec = plugin.spec();
    assert_eq!(spec.capabilities, HookCaps::CLIENT_GATES);
    assert!(!spec.requires_restart);
    assert!(spec.settings.iter().any(|s| s.key == "noReactions"));

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);
    assert_eq!(show_all_buttons_config(), ShowAllButtonsConfig::default());

    // Default (`noReactions = false`): enabled and preserves quick reactions.
    plugin.on_enable(&ctx);
    assert_eq!(
        show_all_buttons_config(),
        ShowAllButtonsConfig {
            enabled: true,
            no_reactions: false,
        }
    );

    // Toggling `noReactions = true` updates atomic state immediately without restart.
    let mut cfg_hide = PhencordConfig::default();
    cfg_hide.set_plugin_setting("showAllMessageButtons", "noReactions", json!(true));
    plugin.on_settings_changed(&PluginContext::new(plugin.spec(), &cfg_hide));
    assert_eq!(
        show_all_buttons_config(),
        ShowAllButtonsConfig {
            enabled: true,
            no_reactions: true,
        }
    );

    plugin.on_disable(&ctx);
    assert_eq!(show_all_buttons_config(), ShowAllButtonsConfig::default());
}
