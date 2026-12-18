use std::sync::{Mutex, PoisonError};

use crate::plugins::api::{
    DispatchPhase, MouseButton, PluginContext, Ui, UiAction, UiMouseAction, UiNode,
};

use super::message_logger::{MessageLoggerPlugin, KEY_HISTORY};
use super::message_logger_state::MessageLoggerState;

const KEY_DELETED_MENU: u32 = 3;
const KEY_COPY_TEXT: u32 = 4;
const KEY_REMOVE_DELETED: u32 = 5;
const KEY_CLOSE_MENU: u32 = 6;

pub(super) fn is_menu_key(key: u32) -> bool {
    matches!(
        key,
        KEY_DELETED_MENU | KEY_COPY_TEXT | KEY_REMOVE_DELETED | KEY_CLOSE_MENU
    )
}

pub(super) fn attach_deleted_menu(
    state: &Mutex<MessageLoggerState>,
    id: u64,
    node: &mut UiNode<'_>,
) {
    let deleted = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .deleted_entry(&id.to_string())
        .is_some();
    if !deleted {
        return;
    }
    let action = UiMouseAction::new(
        MouseButton::Right,
        DispatchPhase::Capture,
        UiAction::new(KEY_DELETED_MENU, id),
    )
    .by_bounds()
    .stop_propagation();
    node.on_mouse_down(action);
}

pub(super) fn logged_text(state: &MessageLoggerState, id: u64) -> Option<String> {
    state
        .deleted_entry(&id.to_string())
        .map(|entry| entry.latest_content.clone())
}

pub(super) fn remove_deleted(state: &mut MessageLoggerState, id: u64) -> bool {
    state.remove_deleted(&id.to_string()).is_some()
}

pub(super) fn handle_menu_action(
    plugin: &MessageLoggerPlugin,
    action: UiAction,
    ctx: &PluginContext<'_>,
) {
    match action.key {
        KEY_DELETED_MENU => open_menu(plugin, action.arg, ctx),
        KEY_COPY_TEXT => {
            let text = {
                let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
                logged_text(&st, action.arg)
            };
            if let Some(text) = text {
                ctx.copy_text(&text);
            }
            ctx.close_modal();
        }
        KEY_REMOVE_DELETED => {
            let mut st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
            if remove_deleted(&mut st, action.arg) {
                ctx.save_store_async(st.deleted_store());
            }
            drop(st);
            ctx.close_modal();
            ctx.refresh_ui();
        }
        KEY_CLOSE_MENU => ctx.close_modal(),
        _ => {}
    }
}

fn open_menu(plugin: &MessageLoggerPlugin, id: u64, ctx: &PluginContext<'_>) {
    let has_edits = {
        let st = plugin.state.lock().unwrap_or_else(PoisonError::into_inner);
        match st.deleted_entry(&id.to_string()) {
            Some(entry) => !entry.edits.is_empty(),
            None => return,
        }
    };
    let mut rows = vec![Ui::button("Copy Text", UiAction::new(KEY_COPY_TEXT, id))];
    if has_edits && ctx.bool("logEdits") {
        rows.push(Ui::button("View Edit History", UiAction::new(KEY_HISTORY, id)));
    }
    rows.push(Ui::button(
        "Remove Message (Deleted)",
        UiAction::new(KEY_REMOVE_DELETED, id),
    ));
    rows.push(Ui::button("Close", UiAction::new(KEY_CLOSE_MENU, id)));
    ctx.open_modal("Deleted Message", Ui::column(8.0, rows));
}
