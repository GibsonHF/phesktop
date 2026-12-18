//! MessageLogger specification and bounded in-memory LRU state.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::plugin_bus::ghost_keep;

use super::message_logger_ghost::GhostLayout;
use crate::plugins::api::{HookCaps, PluginSpec, SelectChoice, SettingDef, SettingKind};

const MESSAGE_LOGGER_MAX_DELETED: usize = 500;

static DELETE_STYLE_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Red text",
        value: "text",
    },
    SelectChoice {
        label: "Red overlay",
        value: "overlay",
    },
];

// ===========================================================================
// 5. MessageLogger
// ===========================================================================

static MESSAGE_LOGGER_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "deleteStyle",
        label: "Delete Style",
        description: "The style of deleted messages",
        kind: SettingKind::Select {
            default: "text",
            options: DELETE_STYLE_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "logDeletes",
        label: "Log Deletes",
        description: "Whether to log deleted messages",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "logEdits",
        label: "Log Edits",
        description: "Whether to log edited messages",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "logDeletedAttachments",
        label: "Log Deleted Attachments",
        description: "Whether to log deleted attachments",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "inlineEdits",
        label: "Inline Edits",
        description: "Whether to display edit history as part of message content",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreBots",
        label: "Ignore Bots",
        description: "Whether to ignore messages by bots",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreSelf",
        label: "Ignore Self",
        description: "Whether to ignore messages by yourself",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreUsers",
        label: "Ignore Users",
        description: "Comma-separated list of user IDs to ignore",
        kind: SettingKind::String {
            default: "",
            placeholder: "123456789012345678, ...",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreChannels",
        label: "Ignore Channels",
        description: "Comma-separated list of channel IDs to ignore",
        kind: SettingKind::String {
            default: "",
            placeholder: "123456789012345678, ...",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreGuilds",
        label: "Ignore Guilds",
        description: "Comma-separated list of guild IDs to ignore",
        kind: SettingKind::String {
            default: "",
            placeholder: "123456789012345678, ...",
        },
        requires_restart: false,
    },
];

pub(super) static MESSAGE_LOGGER_SPEC: PluginSpec = PluginSpec {
    id: "messageLogger",
    name: "MessageLogger",
    description: "Temporarily logs deleted and edited messages.",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/messageUpdater"],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0
            | HookCaps::GATEWAY.0
            | HookCaps::LOCAL_STORE.0
            | HookCaps::UI.0
            | HookCaps::DYNAMIC_THEME.0,
    ),
    settings: MESSAGE_LOGGER_SETTINGS,
};

pub(super) fn escape_logger_markdown(s: &str) -> String {
    s.replace("```", "\\`\\`\\`")
        .replace("||", "\\|\\|")
        .replace("~~", "\\~\\~")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct EditHistoryEntry {
    #[allow(dead_code)]
    pub(super) timestamp: String,
    pub(super) content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct LoggedMessage {
    pub(super) id: String,
    pub(super) channel_id: String,
    pub(super) guild_id: Option<String>,
    pub(super) author_id: String,
    pub(super) author_name: String,
    pub(super) author_bot: bool,
    pub(super) latest_content: String,
    pub(super) edits: Vec<EditHistoryEntry>,
    pub(super) attachments: Vec<Value>,
}

#[derive(Default)]
pub(super) struct MessageLoggerState {
    capacity: usize,
    pub(super) entries: HashMap<String, LoggedMessage>,
    pub(super) order: VecDeque<String>,
    pub(super) deleted: VecDeque<LoggedMessage>,
    pub(super) ghosts: GhostLayout,
}

impl MessageLoggerState {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
            deleted: VecDeque::new(),
            ghosts: GhostLayout::default(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.deleted.clear();
        self.ghosts = GhostLayout::default();
    }

    pub(super) fn deleted_entry(&self, id: &str) -> Option<&LoggedMessage> {
        self.deleted.iter().find(|entry| entry.id == id)
    }

    pub(super) fn move_to_deleted(&mut self, id: &str) -> Option<LoggedMessage> {
        let entry = self.entries.remove(id)?;
        Self::forget_known(id);
        self.order.retain(|x| x != id);
        self.deleted.push_back(entry.clone());
        while self.deleted.len() > MESSAGE_LOGGER_MAX_DELETED {
            self.deleted.pop_front();
        }
        Some(entry)
    }

    pub(super) fn remove_deleted(&mut self, id: &str) -> Option<LoggedMessage> {
        let index = self.deleted.iter().position(|entry| entry.id == id)?;
        let entry = self.deleted.remove(index)?;
        if let Ok(message_id) = id.parse() {
            ghost_keep::unkeep(message_id);
        }
        Some(entry)
    }

    fn forget_known(id: &str) {
        if let Ok(id) = id.parse() {
            ghost_keep::forget(id);
        }
    }

    pub(super) fn deleted_ids(&self) -> Vec<u64> {
        self.deleted
            .iter()
            .filter_map(|entry| entry.id.parse().ok())
            .collect()
    }

    pub(super) fn deleted_store(&self) -> Value {
        json!({ "deleted": self.deleted })
    }

    pub(super) fn restore_deleted(&mut self, stored: &Value) {
        let Some(list) = stored.get("deleted") else {
            return;
        };
        let Ok(entries) = serde_json::from_value::<Vec<LoggedMessage>>(list.clone()) else {
            return;
        };
        let skip = entries.len().saturating_sub(MESSAGE_LOGGER_MAX_DELETED);
        self.deleted = entries.into_iter().skip(skip).collect();
    }

    pub(super) fn touch(&mut self, id: &str) {
        if let Some(pos) = self.order.iter().position(|x| x == id) {
            self.order.remove(pos);
        }
        self.order.push_back(id.to_owned());
        while self.order.len() > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
                Self::forget_known(&evicted);
            }
        }
    }

    pub(super) fn upsert(&mut self, entry: LoggedMessage) {
        let id = entry.id.clone();
        if let Ok(known) = id.parse() {
            ghost_keep::know(known);
        }
        self.entries.insert(id.clone(), entry);
        self.touch(&id);
    }
}
