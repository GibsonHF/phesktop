//! ValidReply plugin: fetches replied-to messages Discord could not load and draws them in the
//! reply preview where Discord would show "Message could not be loaded".

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions::{self, Method};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, UiTarget, UiText};

use super::helpers::{json_str_id, truncate_chars};

const NOT_LOADED_TEXT: &str = "Message could not be loaded";
const DELETED_TEXT: &str = "Original message was deleted";
const ATTACHMENT_TEXT: &str = "Click to see attachment";
const MAX_PREVIEW_CHARS: usize = 120;
const MAX_TRACKED_REPLIES: usize = 512;
const MAX_IN_FLIGHT: usize = 3;

const MESSAGE_ROW: UiTarget = UiTarget::Id("msg");
const SCOPES: &[UiTarget] = &[MESSAGE_ROW];

static VALID_REPLY_SPEC: PluginSpec = PluginSpec {
    id: "validReply",
    name: "ValidReply",
    description: "Fixes \"Message could not be loaded\" upon hovering over the reply",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0),
    settings: &[],
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReplyState {
    Fetching,
    Loaded(String),
    Deleted,
    Failed,
}

#[derive(Default)]
pub(super) struct ReplyCache {
    pub(super) targets: HashMap<u64, (String, String)>,
    pub(super) states: HashMap<String, ReplyState>,
    pub(super) in_flight: HashSet<String>,
}

impl ReplyCache {
    fn clear(&mut self) {
        self.targets.clear();
        self.states.clear();
        self.in_flight.clear();
    }

    pub(super) fn finish(&mut self, message_id: String, state: ReplyState) {
        self.in_flight.remove(&message_id);
        if self.states.len() >= MAX_TRACKED_REPLIES {
            self.states.retain(|_, known| *known == ReplyState::Fetching);
        }
        self.states.insert(message_id, state);
    }
}

static REPLIES: LazyLock<Mutex<ReplyCache>> = LazyLock::new(Mutex::default);

fn replies() -> MutexGuard<'static, ReplyCache> {
    REPLIES.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct ValidReplyPlugin;

impl ValidReplyPlugin {
    pub(super) fn new() -> Self {
        Self
    }
}

pub(super) fn reply_preview(message: &Value) -> String {
    let author = message
        .pointer("/author/global_name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .or_else(|| message.pointer("/author/username").and_then(Value::as_str))
        .unwrap_or("Unknown");
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if content.is_empty() {
        return format!("{author}: {ATTACHMENT_TEXT}");
    }
    format!("{author}: {}", truncate_chars(&content, MAX_PREVIEW_CHARS))
}

pub(super) fn state_from_response(body: &Value, message_id: &str) -> Option<ReplyState> {
    let found = body.as_array()?.first()?;
    if found.get("id").and_then(json_str_id).as_deref() == Some(message_id) {
        Some(ReplyState::Loaded(reply_preview(found)))
    } else {
        Some(ReplyState::Deleted)
    }
}

fn fetch_reply(channel_id: String, message_id: String) {
    let path = format!("/channels/{channel_id}/messages?limit=1&around={message_id}");
    let key = message_id.clone();
    let queued = actions::rest(Method::Get, &path, None, move |res| {
        let state = res
            .ok()
            .filter(|resp| (200..300).contains(&resp.status))
            .and_then(|resp| serde_json::from_slice::<Value>(&resp.body).ok())
            .and_then(|body| state_from_response(&body, &message_id))
            .unwrap_or(ReplyState::Failed);
        replies().finish(message_id, state);
        #[cfg(not(test))]
        crate::ui_tap::request_refresh();
    });
    if !queued {
        replies().finish(key, ReplyState::Failed);
    }
}

impl NativePlugin for ValidReplyPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VALID_REPLY_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        replies().clear();
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let reference = msg.get("message_reference");
        let target = reference
            .and_then(|r| r.get("message_id"))
            .and_then(json_str_id)
            .zip(
                reference
                    .and_then(|r| r.get("channel_id"))
                    .and_then(json_str_id)
                    .or_else(|| msg.get("channel_id").and_then(json_str_id)),
            );
        let id = msg
            .get("id")
            .and_then(json_str_id)
            .and_then(|id| id.parse::<u64>().ok());
        let (Some(id), Some((message_id, channel_id))) = (id, target) else {
            return false;
        };
        if msg.get("referenced_message").is_some_and(|r| !r.is_null()) {
            return false;
        }
        let mut cache = replies();
        if cache.targets.len() >= MAX_TRACKED_REPLIES {
            cache.targets.clear();
        }
        cache.targets.insert(id, (channel_id, message_id));
        false
    }

    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        SCOPES
    }

    fn on_ui_text(&self, text: &mut UiText<'_>, _ctx: &PluginContext<'_>) {
        if text.text() != NOT_LOADED_TEXT {
            return;
        }
        let Some(msg_id) = text.ancestor_number("msg") else {
            return;
        };
        let mut cache = replies();
        let Some((channel_id, message_id)) = cache.targets.get(&msg_id).cloned() else {
            return;
        };
        match cache.states.get(&message_id).cloned() {
            Some(ReplyState::Loaded(preview)) => {
                drop(cache);
                text.set_text(&preview);
            }
            Some(ReplyState::Deleted) => {
                drop(cache);
                text.set_text(DELETED_TEXT);
            }
            Some(ReplyState::Fetching | ReplyState::Failed) => {}
            None => {
                if cache.in_flight.len() >= MAX_IN_FLIGHT {
                    return;
                }
                cache.in_flight.insert(message_id.clone());
                cache.states.insert(message_id.clone(), ReplyState::Fetching);
                drop(cache);
                fetch_reply(channel_id, message_id);
            }
        }
    }
}
