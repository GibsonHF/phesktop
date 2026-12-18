//! MessageLogger plugin implementation.

use std::sync::{Mutex, PoisonError};

use serde_json::{json, Value};

use crate::plugins::api::{
    is_own_account, menus, parse_id_list, trailing_snowflake, NativePlugin, PluginContext,
    PluginSpec, Ui, UiAction, UiNode, UiTarget, UiText,
};
use crate::plugins::api::menus::{MenuItemSpec, MenuKind};

use crate::plugin_bus::ghost_keep;
use super::helpers::{
    format_iso8601_from_ms, is_foreign_author, is_msg_self, json_str_id, msg_author_id,
    msg_author_name, truncate_chars, truncate_utf8_bytes, unix_now_ms, MSG_FLAG_EPHEMERAL,
};
use super::message_logger_ghost::{
    insert_ghost_rows, note_row_message, row_message_id, style_deleted_node, tint_deleted_text,
    CHAT_ITEM, CHAT_ROWS, CHAT_ROW_BODY,
};
use super::message_logger_menu::{attach_deleted_menu, handle_menu_action, is_menu_key};
use super::message_logger_history::{is_history_embed, render_history_embed, render_history_lines};
pub(super) use super::message_logger_history::strip_rendered_history;
use super::message_logger_state::{
    EditHistoryEntry, LoggedMessage, MessageLoggerState, MESSAGE_LOGGER_SPEC,
};

const MESSAGE_ROW: UiTarget = UiTarget::Id("msg");
const MESSAGE_CONTENT: UiTarget = UiTarget::IdPrefix("message-content-");
const MESSAGE_TARGETS: &[UiTarget] = &[MESSAGE_ROW, MESSAGE_CONTENT];
const DELETED_TEXT_SCOPES: &[UiTarget] = &[MESSAGE_CONTENT];
pub(super) const DELETED_OVERLAY_BACKGROUND: u32 = 0x3b1f21;
pub(super) const KEY_HISTORY: u32 = 1;
const KEY_CLOSE_HISTORY: u32 = 2;
const MESSAGE_LOGGER_CAPACITY: usize = 1024;
pub(super) const MESSAGE_LOGGER_MAX_EDITS_PER_MSG: usize = 32;
const MESSAGE_LOGGER_MAX_ENTRY_BYTES: usize = 4096;
pub(super) const MESSAGE_LOGGER_MAX_HISTORY_CHARS: usize = 2000;

pub(super) struct MessageLoggerPlugin {
    pub(super) state: Mutex<MessageLoggerState>,
}

struct Origin<'a> {
    author_id: Option<&'a str>,
    author_bot: bool,
    channel_id: Option<&'a str>,
    guild_id: Option<&'a str>,
}

impl MessageLoggerPlugin {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(MessageLoggerState::with_capacity(MESSAGE_LOGGER_CAPACITY)),
        }
    }

    #[cfg(test)]
    pub(super) fn with_capacity(cap: usize) -> Self {
        Self {
            state: Mutex::new(MessageLoggerState::with_capacity(cap)),
        }
    }

    fn is_ignored(origin: &Origin<'_>, ctx: &PluginContext<'_>) -> bool {
        let listed = |setting: &str, id: Option<&str>| {
            id.is_some_and(|id| parse_id_list(ctx.str(setting)).contains(&id))
        };
        (ctx.bool("ignoreBots") && origin.author_bot)
            || (ctx.bool("ignoreSelf")
                && origin
                    .author_id
                    .and_then(|id| id.parse::<u64>().ok())
                    .is_some_and(is_own_account))
            || listed("ignoreUsers", origin.author_id)
            || listed("ignoreChannels", origin.channel_id)
            || listed("ignoreGuilds", origin.guild_id)
    }

    fn is_entry_ignored(entry: &LoggedMessage, ctx: &PluginContext<'_>) -> bool {
        let origin = Origin {
            author_id: Some(entry.author_id.as_str()),
            author_bot: entry.author_bot,
            channel_id: Some(entry.channel_id.as_str()),
            guild_id: entry.guild_id.as_deref(),
        };
        Self::is_ignored(&origin, ctx)
    }

    fn should_ignore(msg: &Value, ctx: &PluginContext<'_>) -> bool {
        let author_id = msg_author_id(msg);
        let channel_id = msg.get("channel_id").and_then(json_str_id);
        let guild_id = msg.get("guild_id").and_then(json_str_id);
        let origin = Origin {
            author_id: author_id.as_deref(),
            author_bot: msg.pointer("/author/bot").and_then(Value::as_bool) == Some(true),
            channel_id: channel_id.as_deref(),
            guild_id: guild_id.as_deref(),
        };
        (ctx.bool("ignoreSelf") && is_msg_self(msg, None)) || Self::is_ignored(&origin, ctx)
    }

    fn sync_menu(&self, ctx: &PluginContext<'_>) {
        if !ctx.bool("logEdits") {
            menus::unregister_plugin("messageLogger");
            return;
        }
        menus::register_contributor("messageLogger", &[MenuKind::Message], |_target| {
            vec![MenuItemSpec::action(
                "phencord-message-logger-history",
                "View Edit History",
                Some("Clock"),
                "messageLogger",
                KEY_HISTORY,
            )]
        });
    }

    pub(super) fn open_history(&self, message_id: u64, ctx: &PluginContext<'_>) {
        let id = message_id.to_string();
        let (current, edits) = {
            let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = st.entries.get(&id).or_else(|| st.deleted_entry(&id));
            match entry {
                Some(entry) => (entry.latest_content.clone(), entry.edits.clone()),
                None => (String::new(), Vec::new()),
            }
        };
        let mut rows: Vec<Ui> = edits
            .iter()
            .map(|edit| Ui::text(format!("{}  {}", edit.timestamp, truncate_chars(&edit.content, 300))))
            .collect();
        if rows.is_empty() {
            rows.push(Ui::text("No edit history for this message"));
        } else {
            rows.push(Ui::text(format!("Current  {}", truncate_chars(&current, 300))));
        }
        rows.push(Ui::button("Close", UiAction::new(KEY_CLOSE_HISTORY, 0)));
        ctx.open_modal("Edit history", Ui::column(8.0, rows));
    }

    fn deleted_ids(event: &str, data: &Value) -> Vec<String> {
        match event {
            "MESSAGE_DELETE" => data.get("id").and_then(json_str_id).into_iter().collect(),
            "MESSAGE_DELETE_BULK" => data
                .get("ids")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(json_str_id).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn log_deletions(&self, ids: &[String], ctx: &PluginContext<'_>) {
        if !ctx.bool("logDeletes") {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut logged = false;
        for id in ids {
            let Some(entry) = st.entries.get(id) else {
                continue;
            };
            if Self::is_entry_ignored(entry, ctx) {
                continue;
            }
            let channel = entry.channel_id.clone();
            if st.move_to_deleted(id).is_some() {
                if let Ok(message_id) = id.parse() {
                    ghost_keep::keep(message_id);
                }
                log::info!("[messageLogger] logged deletion {id} in channel {channel}");
                logged = true;
            }
        }
        if logged {
            ctx.save_store_async(st.deleted_store());
            ctx.refresh_ui();
        }
    }

    fn sync_ghost_keep(&self, ctx: &PluginContext<'_>) {
        if !ctx.bool("logDeletes") {
            ghost_keep::clear();
            return;
        }
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let known = st
            .entries
            .values()
            .filter(|entry| !Self::is_entry_ignored(entry, ctx))
            .filter_map(|entry| entry.id.parse().ok());
        ghost_keep::replace(st.deleted_ids(), known);
    }

    fn show_deleted(msg: &mut Value, entry: &LoggedMessage, ctx: &PluginContext<'_>) -> bool {
        let mut modified = false;
        if ctx.bool("logDeletedAttachments") {
            modified |= restore_attachments(msg, &entry.attachments);
        }
        let Some(obj) = msg.as_object_mut() else {
            return modified;
        };
        if ctx.str("deleteStyle") == "overlay" {
            let embeds = obj
                .entry("embeds".to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = embeds.as_array_mut() {
                if !arr.iter().any(is_deleted_embed) {
                    arr.push(deleted_embed());
                    modified = true;
                }
            }
        } else if let Some(content) = obj.get("content").and_then(Value::as_str) {
            if !content.starts_with(DELETED_PREFIX) {
                let marked = format!("{DELETED_PREFIX}{content}");
                obj.insert("content".to_owned(), Value::String(marked));
                modified = true;
            }
        }
        modified
    }
}

impl NativePlugin for MessageLoggerPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_LOGGER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .restore_deleted(&ctx.load_store());
        ghost_keep::set_wanted(true);
        self.sync_ghost_keep(ctx);
        self.sync_theme(ctx);
        self.sync_menu(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.sync_ghost_keep(ctx);
        self.sync_theme(ctx);
        self.sync_menu(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.clear();
        }
        ghost_keep::set_wanted(false);
        ghost_keep::clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
        menus::unregister_plugin("messageLogger");
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let edit_rule = if ctx.bool("inlineEdits") {
            ".messagelogger-edited, [data-ml-edited=\"true\"] { opacity: 0.75; text-decoration: line-through; }"
        } else {
            ".messagelogger-edited, [data-ml-edited=\"true\"] { border-left: 2px solid #faa61a; padding-left: 6px; }"
        };
        Some(edit_rule.to_owned())
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        let ids = Self::deleted_ids(event, data);
        if !ids.is_empty() {
            self.log_deletions(&ids, ctx);
        }
    }

    fn keeps_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) -> bool {
        if !ctx.bool("logDeletes") {
            return false;
        }
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        Self::deleted_ids(event, data).iter().any(|id| {
            st.entries
                .get(id)
                .is_some_and(|entry| !Self::is_entry_ignored(entry, ctx))
        })
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        match action.key {
            KEY_HISTORY => self.open_history(action.arg, ctx),
            KEY_CLOSE_HISTORY => ctx.close_modal(),
            key if is_menu_key(key) => handle_menu_action(self, action, ctx),
            _ => {}
        }
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        MESSAGE_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        match node.target() {
            CHAT_ROWS => return insert_ghost_rows(&self.state, node, ctx),
            CHAT_ITEM => {
                self.state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .ghosts
                    .enter_item();
                return;
            }
            CHAT_ROW_BODY => {
                if let Some(id) = node.id_name().and_then(row_message_id) {
                    note_row_message(&self.state, id);
                }
                return;
            }
            _ => {}
        }
        let id = if node.target() == MESSAGE_CONTENT {
            node.id_name().and_then(trailing_snowflake)
        } else {
            node.id_number()
        };
        if let Some(id) = id {
            style_deleted_node(&self.state, id, node, ctx);
            if node.target() == MESSAGE_ROW {
                attach_deleted_menu(&self.state, id, node);
            }
        }
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        DELETED_TEXT_SCOPES
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, ctx: &PluginContext<'_>) {
        tint_deleted_text(&self.state, text, ctx);
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        if Self::should_ignore(msg, ctx) {
            return false;
        }
        let flags = msg.get("flags").and_then(Value::as_u64).unwrap_or(0);
        if flags & MSG_FLAG_EPHEMERAL != 0 {
            return false;
        }
        let Some(id) = msg.get("id").and_then(json_str_id) else {
            return false;
        };
        let foreign = is_foreign_author(msg);
        let deleted_entry = {
            let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.deleted_entry(&id).cloned()
        };
        if let Some(entry) = deleted_entry {
            return foreign && Self::show_deleted(msg, &entry, ctx);
        }
        let channel_id = msg
            .get("channel_id")
            .and_then(json_str_id)
            .unwrap_or_default();
        let guild_id = msg.get("guild_id").and_then(json_str_id);
        let author_id = msg_author_id(msg).unwrap_or_default();
        let author_name = truncate_utf8_bytes(&msg_author_name(msg), 64);
        let author_bot = msg.pointer("/author/bot").and_then(Value::as_bool) == Some(true);
        let attachments = msg
            .get("attachments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Text as the server sent it: a copy from Discord's disk cache may carry our earlier rendering.
        let raw_content_opt = msg
            .get("content")
            .and_then(Value::as_str)
            .map(|s| strip_rendered_history(s).to_owned());
        let incoming_content = raw_content_opt
            .as_deref()
            .map(|s| truncate_utf8_bytes(s, MESSAGE_LOGGER_MAX_ENTRY_BYTES))
            .unwrap_or_default();

        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Skip edit recording when `"content"` field is absent (e.g. embed-only `MESSAGE_UPDATE`).
        let Some(raw_content) = raw_content_opt else {
            if st.entries.contains_key(&id) {
                st.touch(&id);
            }
            return false;
        };
        let Some(existing) = st.entries.get_mut(&id) else {
            st.upsert(LoggedMessage {
                id,
                channel_id,
                guild_id,
                author_id,
                author_name,
                author_bot,
                latest_content: incoming_content,
                edits: Vec::new(),
                attachments,
            });
            return false;
        };
        let mut attachments_restored = false;
        if msg.get("attachments").is_some_and(Value::is_array) {
            if ctx.bool("logDeletedAttachments") {
                attachments_restored = restore_attachments(msg, &existing.attachments);
            }
            existing.attachments = msg
                .get("attachments")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
        }
        if existing.latest_content != incoming_content {
            let prev_content = std::mem::replace(&mut existing.latest_content, incoming_content);
            let edit_ts = msg
                .get("edited_timestamp")
                .and_then(Value::as_str)
                .map(|s| truncate_utf8_bytes(s, 64))
                .unwrap_or_else(|| format_iso8601_from_ms(unix_now_ms()));
            if ctx.bool("logEdits")
                && !prev_content.trim().is_empty()
                && existing.edits.last().is_none_or(|e| e.content != prev_content)
            {
                if existing.edits.len() >= MESSAGE_LOGGER_MAX_EDITS_PER_MSG {
                    let excess = existing.edits.len() + 1 - MESSAGE_LOGGER_MAX_EDITS_PER_MSG;
                    existing.edits.drain(..excess);
                }
                existing.edits.push(EditHistoryEntry {
                    timestamp: edit_ts,
                    content: prev_content,
                });
            }
        }
        let edits = existing.edits.clone();
        st.touch(&id);
        drop(st);
        // Shown only where we know the author is someone else, and again on every parse
        // (channel reload, disk cache) so the history does not vanish.
        if edits.is_empty() || !ctx.bool("logEdits") || !foreign {
            return attachments_restored;
        }
        let Some(obj) = msg.as_object_mut() else {
            return attachments_restored;
        };
        if ctx.bool("inlineEdits") {
            let rendered = format!("{}{raw_content}", render_history_lines(&edits));
            obj.insert("content".to_owned(), Value::String(rendered));
        } else {
            let history = render_history_embed(&edits);
            let embeds = obj
                .entry("embeds".to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = embeds.as_array_mut() {
                arr.retain(|e| !is_history_embed(e));
                arr.push(history);
            }
        }
        true
    }
}

const DELETED_PREFIX: &str = "**(deleted)** ";
const DELETED_EMBED_TITLE: &str = "Deleted Message";
const DELETED_EMBED_COLOR: u64 = 0xF04747;

fn deleted_embed() -> Value {
    json!({
        "type": "rich",
        "title": DELETED_EMBED_TITLE,
        "color": DELETED_EMBED_COLOR,
    })
}

fn is_deleted_embed(embed: &Value) -> bool {
    embed.get("title").and_then(Value::as_str) == Some(DELETED_EMBED_TITLE)
        && embed.get("color").and_then(Value::as_u64) == Some(DELETED_EMBED_COLOR)
}

fn restore_attachments(msg: &mut Value, logged: &[Value]) -> bool {
    let Some(current) = msg.get_mut("attachments").and_then(Value::as_array_mut) else {
        return false;
    };
    let missing: Vec<Value> = logged
        .iter()
        .filter(|old| {
            let old_id = old.get("id").and_then(json_str_id);
            !current
                .iter()
                .any(|a| a.get("id").and_then(json_str_id) == old_id)
        })
        .cloned()
        .collect();
    let restored = !missing.is_empty();
    current.extend(missing);
    restored
}
