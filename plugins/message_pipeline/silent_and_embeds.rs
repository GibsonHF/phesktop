//! SilentMessageToggle plugin.

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
    Ui, UiAction, UiNode, UiTarget, CHAT_BAR_BUTTONS,
};

use super::helpers::{
    json_str_id, set_u64_flag_field, MSG_FLAG_SUPPRESS_NOTIFICATIONS,
};

// ===========================================================================
// 11. SilentMessageToggle
// ===========================================================================

static SILENT_MESSAGE_TOGGLE_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "persistState",
        label: "Persist State",
        description: "Whether to persist the state of the silent message toggle when changing channels",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "autoDisable",
        label: "Auto Disable",
        description: "Automatically disable the silent message toggle again after sending one",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static SILENT_MESSAGE_TOGGLE_SPEC: PluginSpec = PluginSpec {
    id: "silentMessageToggle",
    name: "SilentMessageToggle",
    description: "Adds a button to the chat bar to toggle sending a silent message.",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE.union(HookCaps::UI),
    settings: SILENT_MESSAGE_TOGGLE_SETTINGS,
};

const SILENT_TOGGLE_ACTION: u32 = 1;
const SILENT_TOGGLE_TARGETS: &[UiTarget] = &[CHAT_BAR_BUTTONS];

struct SilentToggleState {
    armed: bool,
    armed_channel: Option<String>,
    last_pane: Option<String>,
}

pub(super) struct SilentMessageTogglePlugin {
    state: Arc<Mutex<SilentToggleState>>,
}

impl SilentMessageTogglePlugin {
    pub(super) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(SilentToggleState {
                armed: false,
                armed_channel: None,
                last_pane: None,
            })),
        }
    }

    pub fn set_armed(&self, armed: bool, _ctx: &PluginContext<'_>) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.armed = armed;
        st.armed_channel = None;
    }

    pub fn is_armed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .armed
    }

    fn remember_armed_channel(&self) {
        let state = Arc::clone(&self.state);
        actions::visible_channel(move |channel| {
            let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
            if st.armed {
                st.armed_channel = channel.map(|id| id.to_string());
            }
        });
    }

    fn toggle_button(armed: bool) -> Ui {
        if armed {
            Ui::icon_button(
                "BellZ",
                "Disable Silent Message",
                UiAction::new(SILENT_TOGGLE_ACTION, 0),
            )
        } else {
            Ui::icon_button(
                "Bell",
                "Enable Silent Message",
                UiAction::new(SILENT_TOGGLE_ACTION, 0),
            )
        }
    }
}

impl NativePlugin for SilentMessageTogglePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SILENT_MESSAGE_TOGGLE_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        SILENT_TOGGLE_TARGETS
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.armed = false;
        st.armed_channel = None;
        st.last_pane = None;
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.armed = false;
            st.armed_channel = None;
            st.last_pane = None;
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let pane = node.ancestor_label("chat-pane").map(str::to_owned);
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if pane.is_some() && st.last_pane != pane {
                st.last_pane = pane;
                if !ctx.bool("persistState") {
                    st.armed = false;
                }
            }
        }
        node.push(&Self::toggle_button(self.is_armed()));
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        if action.key != SILENT_TOGGLE_ACTION {
            return;
        }
        let armed = !self.is_armed();
        self.set_armed(armed, ctx);
        if armed {
            self.remember_armed_channel();
        }
        ctx.refresh_ui();
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let persist = ctx.bool("persistState");
        let auto_disable = ctx.bool("autoDisable");
        let current_channel = msg.get("channel_id").and_then(json_str_id);

        // Explicit `@silent ` prefix triggers silent mode and is stripped cleanly from REST content.
        let explicit_prefix = msg
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|c| c.starts_with("@silent "));

        let (should_silence, disarmed) = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if !persist {
                if let (Some(armed_in), Some(curr)) = (&st.armed_channel, &current_channel) {
                    if armed_in != curr {
                        st.armed = false;
                    }
                }
            }
            let active = st.armed || explicit_prefix;
            let disarm = st.armed && auto_disable;
            if disarm {
                st.armed = false;
                st.armed_channel = None;
            } else if st.armed && st.armed_channel.is_none() {
                st.armed_channel = current_channel;
            }
            (active, disarm)
        };
        if disarmed {
            ctx.refresh_ui();
        }

        if !should_silence {
            return false;
        }

        let Some(obj) = msg.as_object_mut() else {
            return false;
        };
        let mut modified = set_u64_flag_field(obj, "flags", MSG_FLAG_SUPPRESS_NOTIFICATIONS);
        if let Some(stripped) = obj
            .get("content")
            .and_then(Value::as_str)
            .and_then(|c| c.strip_prefix("@silent "))
            .map(str::to_owned)
        {
            obj.insert("content".to_owned(), Value::String(stripped));
            modified = true;
        }
        modified
    }
}
