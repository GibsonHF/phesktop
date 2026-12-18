//! QuickReply plugin.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use serde_json::{json, Value};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

use super::helpers::{
    is_blocked_message_flag, is_ignored_message_flag, is_msg_self, json_str_id, msg_author_id,
};

const QUICK_REPLY_PER_CHANNEL_CAP: usize = 64;
const QUICK_REPLY_CHANNEL_CAP: usize = 128;

// ===========================================================================
// 9. QuickReply
// ===========================================================================

static SHOULD_MENTION_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Follow NoReplyMention plugin (if enabled)",
        value: "2",
    },
    SelectChoice {
        label: "Enabled",
        value: "1",
    },
    SelectChoice {
        label: "Disabled",
        value: "0",
    },
];

static QUICK_REPLY_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "shouldMention",
        label: "Should Mention",
        description: "Ping reply by default",
        kind: SettingKind::Select {
            default: "2",
            options: SHOULD_MENTION_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "ignoreBlockedAndIgnored",
        label: "Ignore Blocked And Ignored",
        description: "Ignore messages by blocked/ignored users when navigating",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static QUICK_REPLY_SPEC: PluginSpec = PluginSpec {
    id: "quickReply",
    name: "QuickReply",
    description: "Reply to (ctrl + up/down) and edit (ctrl + shift + up/down) messages via keybinds",
    authors: &["GibsonHF"],
    tags: &["Chat", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0
            | HookCaps::INCOMING_MESSAGE.0
            | HookCaps::DYNAMIC_THEME.0
            | HookCaps::LOCAL_STORE.0,
    ),
    settings: QUICK_REPLY_SETTINGS,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickReplyTarget {
    pub message_id: String,
    pub author_id: String,
    pub is_own: bool,
}

#[derive(Default)]
struct QuickReplyHistory {
    by_channel: HashMap<String, VecDeque<QuickReplyTarget>>,
    channel_order: VecDeque<String>,
}

impl QuickReplyHistory {
    fn clear(&mut self) {
        self.by_channel.clear();
        self.channel_order.clear();
    }

    fn record(&mut self, channel_id: String, target: QuickReplyTarget) {
        if !self.by_channel.contains_key(&channel_id) {
            self.channel_order.push_back(channel_id.clone());
            while self.channel_order.len() > QUICK_REPLY_CHANNEL_CAP {
                if let Some(oldest) = self.channel_order.pop_front() {
                    self.by_channel.remove(&oldest);
                }
            }
        }
        let ring = self.by_channel.entry(channel_id).or_default();
        if ring.iter().any(|t| t.message_id == target.message_id) {
            return;
        }
        ring.push_back(target);
        while ring.len() > QUICK_REPLY_PER_CHANNEL_CAP {
            ring.pop_front();
        }
    }

    /// Selects the next message ID when cycling replies (step < 0 = older / Up, step > 0 = newer / Down).
    pub(super) fn navigate(
        &self,
        channel_id: &str,
        current_msg_id: Option<&str>,
        older: bool,
        only_own: bool,
    ) -> Option<String> {
        let ring = self.by_channel.get(channel_id)?;
        let filtered: Vec<&QuickReplyTarget> = ring
            .iter()
            .filter(|t| !only_own || t.is_own)
            .collect();
        if filtered.is_empty() {
            return None;
        }
        let Some(cur) = current_msg_id else {
            return if older {
                filtered.last().map(|t| t.message_id.clone())
            } else {
                None
            };
        };
        let pos = filtered.iter().position(|t| t.message_id == cur)?;
        if older {
            if pos > 0 {
                Some(filtered[pos - 1].message_id.clone())
            } else {
                Some(filtered[0].message_id.clone())
            }
        } else if pos + 1 < filtered.len() {
            Some(filtered[pos + 1].message_id.clone())
        } else {
            None
        }
    }
}

pub(super) struct QuickReplyPlugin {
    history: Mutex<QuickReplyHistory>,
}

impl QuickReplyPlugin {
    pub(super) fn new() -> Self {
        Self {
            history: Mutex::new(QuickReplyHistory::default()),
        }
    }

    fn should_ping_reply(ctx: &PluginContext<'_>) -> bool {
        match ctx.str("shouldMention") {
            "0" => false,
            "1" => true,
            _ => {
                // "2": Follow NoReplyMention plugin (if enabled, disable ping by default).
                let no_reply_mention = ctx
                    .config
                    .plugins
                    .get("noReplyMention")
                    .copied()
                    .unwrap_or(false);
                !no_reply_mention
            }
        }
    }

    #[cfg(test)]
    pub(super) fn navigate(
        &self,
        channel_id: &str,
        current_msg_id: Option<&str>,
        older: bool,
        only_own: bool,
    ) -> Option<String> {
        self.history
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .navigate(channel_id, current_msg_id, older, only_own)
    }
}

impl NativePlugin for QuickReplyPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &QUICK_REPLY_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        ctx.save_store(&json!({
            "shouldMention": ctx.str("shouldMention"),
            "ignoreBlockedAndIgnored": ctx.bool("ignoreBlockedAndIgnored"),
        }));
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
            history.clear();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        ctx.save_store(&json!({
            "shouldMention": ctx.str("shouldMention"),
            "ignoreBlockedAndIgnored": ctx.bool("ignoreBlockedAndIgnored"),
        }));
        self.sync_theme(ctx);
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let ping = Self::should_ping_reply(ctx);
        Some(format!(
            ":root {{\n\
               --phencord-quickreply-ping: {};\n\
               --phencord-quickreply-skip-blocked: {};\n\
             }}\n\
             [class*=\"replying\"] {{ outline: 1px solid var(--brand-experiment, #5865f2); }}",
            u8::from(ping),
            u8::from(ctx.bool("ignoreBlockedAndIgnored")),
        ))
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        if ctx.bool("ignoreBlockedAndIgnored")
            && (is_blocked_message_flag(msg) || is_ignored_message_flag(msg))
        {
            return false;
        }
        let (Some(cid), Some(mid)) = (
            msg.get("channel_id").and_then(json_str_id),
            msg.get("id").and_then(json_str_id),
        ) else {
            return false;
        };
        let target = QuickReplyTarget {
            message_id: mid,
            author_id: msg_author_id(msg).unwrap_or_default(),
            is_own: is_msg_self(msg, None),
        };
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        history.record(cid, target);
        false
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        // Only a reply this plugin creates gets its ping set here. Discord's own replies already
        // carry the user's choice from the reply bar (no `allowed_mentions` = ping on), and
        // changing it would ping, or silence, someone against that visible choice.
        if msg.get("message_reference").is_some() {
            return false;
        }

        // `/reply <text>` answers the latest message of the channel. A normal send body has no
        // `channel_id` (only scheduled messages carry it), so this works only where it is known.
        let Some(rest) = msg
            .get("content")
            .and_then(Value::as_str)
            .and_then(|c| c.strip_prefix("/reply "))
            .map(str::to_owned)
        else {
            return false;
        };
        let Some(cid) = msg.get("channel_id").and_then(json_str_id) else {
            return false;
        };
        let target_mid = {
            let history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
            history.navigate(&cid, None, true, false)
        };
        let (Some(mid), Some(obj)) = (target_mid, msg.as_object_mut()) else {
            return false;
        };
        obj.insert("content".to_owned(), Value::String(rest));
        obj.insert(
            "message_reference".to_owned(),
            json!({ "channel_id": cid, "message_id": mid }),
        );
        obj.insert(
            "allowed_mentions".to_owned(),
            json!({
                "parse": ["users", "roles", "everyone"],
                "replied_user": Self::should_ping_reply(ctx),
            }),
        );
        true
    }
}
