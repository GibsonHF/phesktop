//! Calls into active `HookCaps::UI` plugins for the live UI tap (`crate::ui_tap`).

use std::sync::Arc;

use phencord_common::PhencordConfig;

use super::api::{PluginContext, UiAction, UiNode, UiTarget, UiText};
use super::lifecycle::STATE;
use super::registry::REGISTRY;

/// An active UI plugin. `index` is its place in the registry, which never changes while Discord
/// runs, so it can travel inside Discord's elements (button clicks).
#[derive(Clone, Copy)]
pub struct UiPlugin {
    pub index: usize,
    /// `PluginSpec::id`, the key of its settings.
    pub id: &'static str,
    pub targets: &'static [UiTarget],
    pub text_scopes: &'static [UiTarget],
}

/// Active UI plugins in registration order, with the configuration they run under.
pub fn ui_plugins() -> (Vec<UiPlugin>, Arc<PhencordConfig>) {
    let Ok(st) = STATE.read() else {
        return (Vec::new(), Arc::default());
    };
    let plugins = st
        .active_ui
        .iter()
        .map(|&index| {
            let p = &REGISTRY.plugins[index];
            UiPlugin {
                index,
                id: p.spec().id,
                targets: p.ui_targets(),
                text_scopes: p.ui_text_scopes(),
            }
        })
        .collect();
    (plugins, Arc::clone(&st.last_config))
}

#[allow(dead_code)]
pub fn ui_plugin_index(id: &str) -> Option<usize> {
    let st = STATE.read().ok()?;
    st.active_ui
        .iter()
        .copied()
        .find(|&index| REGISTRY.plugins[index].spec().id == id)
}

pub fn call_on_ui(index: usize, node: &mut UiNode<'_>, cfg: &PhencordConfig) {
    let _hook = crate::actions::enter_hook_scope();
    let p = &REGISTRY.plugins[index];
    let ctx = PluginContext::new(p.spec(), cfg);
    crate::actions::with_plugin_scope(p.spec().id, || p.on_ui(node, &ctx));
}

pub fn call_on_ui_text(index: usize, text: &mut UiText<'_>, cfg: &PhencordConfig) {
    let _hook = crate::actions::enter_hook_scope();
    let p = &REGISTRY.plugins[index];
    let ctx = PluginContext::new(p.spec(), cfg);
    crate::actions::with_plugin_scope(p.spec().id, || p.on_ui_text(text, &ctx));
}

/// Reports whether the plugin at registry `index` is currently active for UI callbacks.
pub fn is_ui_plugin_active(index: usize) -> bool {
    STATE
        .read()
        .is_ok_and(|st| st.active_ui.contains(&index))
}

/// A click on a button or element listener the plugin attached. Dropped when the plugin is no
/// longer active, as the element may still be on screen until the next frame.
pub fn call_on_ui_action(index: usize, action: UiAction) {
    let cfg = {
        let Ok(st) = STATE.read() else {
            return;
        };
        if !st.active_ui.contains(&index) {
            return;
        }
        Arc::clone(&st.last_config)
    };
    let _hook = crate::actions::enter_hook_scope();
    let p = &REGISTRY.plugins[index];
    let ctx = PluginContext::new(p.spec(), &cfg);
    crate::actions::with_plugin_scope(p.spec().id, || p.on_ui_action(action, &ctx));
}
