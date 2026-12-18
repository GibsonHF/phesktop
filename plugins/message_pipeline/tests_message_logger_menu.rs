use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::{
    set_current_user_id, take_test_clipboard, NativePlugin, PluginContext, UiAction, UiTarget,
};
use crate::plugins::tests_lifecycle::TestEnvGuard;
use crate::ui_tap::{with_test_ui_node, TestNodeSpec};

use super::message_logger::MessageLoggerPlugin;
use super::message_logger_menu::{
    attach_deleted_menu, handle_menu_action, logged_text, remove_deleted,
};

const COPY: u32 = 4;
const REMOVE: u32 = 5;

fn plugin_with_deleted(content: &str) -> MessageLoggerPlugin {
    set_current_user_id(42);
    let plugin = MessageLoggerPlugin::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut msg = json!({
        "id": "1001",
        "channel_id": "5",
        "author": { "id": "7", "username": "u" },
        "content": content,
        "attachments": [],
    });
    plugin.on_incoming_message(&mut msg, &ctx);
    plugin.on_gateway_event("MESSAGE_DELETE", &json!({ "id": "1001", "channel_id": "5" }), &ctx);
    plugin
}

#[test]
fn copy_action_puts_the_logged_text_on_the_clipboard() {
    let _env = TestEnvGuard::acquire();
    let _actions = crate::actions::tests::ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = plugin_with_deleted("gone soon");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    take_test_clipboard();
    handle_menu_action(&plugin, UiAction::new(COPY, 1001), &ctx);
    assert_eq!(take_test_clipboard().as_deref(), Some("gone soon"));
}

#[test]
fn copy_action_ignores_messages_that_are_not_logged() {
    let _env = TestEnvGuard::acquire();
    let _actions = crate::actions::tests::ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = plugin_with_deleted("gone soon");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    take_test_clipboard();
    handle_menu_action(&plugin, UiAction::new(COPY, 999), &ctx);
    assert_eq!(take_test_clipboard(), None);
}

#[test]
fn remove_action_drops_the_deleted_entry() {
    let _env = TestEnvGuard::acquire();
    let plugin = plugin_with_deleted("gone soon");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    handle_menu_action(&plugin, UiAction::new(REMOVE, 1001), &ctx);
    let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(st.deleted_entry("1001").is_none());
    assert!(st.deleted_ids().is_empty());
}

#[test]
fn remove_reports_whether_anything_was_removed() {
    let _env = TestEnvGuard::acquire();
    let plugin = plugin_with_deleted("gone soon");
    let mut st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(logged_text(&st, 1001).as_deref(), Some("gone soon"));
    assert!(remove_deleted(&mut st, 1001));
    assert!(!remove_deleted(&mut st, 1001));
    assert_eq!(logged_text(&st, 1001), None);
}

fn mouse_down_listeners(plugin: &MessageLoggerPlugin, id: u64) -> usize {
    with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::Id("msg"),
            id_name: Some("msg"),
            id_number: Some(id),
            label: None,
            background_rgb: None,
            own_path: &[],
            around_path: &[],
            child_count: 1,
        },
        |node| attach_deleted_menu(&plugin.state, id, node),
    )
    .mouse_down_listeners
}

#[test]
fn deleted_rows_get_one_mouse_down_listener_and_other_rows_none() {
    let _env = TestEnvGuard::acquire();
    let plugin = plugin_with_deleted("gone soon");
    assert_eq!(mouse_down_listeners(&plugin, 1001), 1);
    assert_eq!(mouse_down_listeners(&plugin, 999), 0);
}
