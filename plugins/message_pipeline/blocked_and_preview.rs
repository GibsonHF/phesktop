//! NoBlockedMessages, NoUnblockToJump, and PreviewMessage plugins.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::plugins::api::{
    transform_outside_code, HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef,
    SettingKind,
};

use super::helpers::{is_snowflake, json_str_id};

// ===========================================================================
// 6. NoBlockedMessages
// ===========================================================================

static NO_BLOCKED_MESSAGES_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "ignoreMessages",
        label: "Ignore Messages",
        description: "Completely ignores incoming messages from blocked and ignored (if enabled) users",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
    SettingDef {
        key: "applyToIgnoredUsers",
        label: "Apply To Ignored Users",
        description: "Additionally apply to 'ignored' users",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static NO_BLOCKED_MESSAGES_SPEC: PluginSpec = PluginSpec {
    id: "noBlockedMessages",
    name: "NoBlockedMessages",
    description: "Hides all blocked/ignored messages from chat completely",
    authors: &["GibsonHF"],
    tags: &["Accessibility", "Chat"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    // Discord already knows who is blocked and builds the collapsed row itself (row classifier
    // 0xeff1d16 / 0xeff35d1). Hiding needs a hook there; blanking the message JSON only left an empty
    // row behind, so the plugin attaches nothing until that hook exists.
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0),
    settings: NO_BLOCKED_MESSAGES_SETTINGS,
};

pub(super) struct NoBlockedMessagesPlugin;

impl NoBlockedMessagesPlugin {
    pub(super) fn new() -> Self {
        Self
    }
}

impl NativePlugin for NoBlockedMessagesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_BLOCKED_MESSAGES_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let mut css = String::from(
            "[class*=\"blockedSystemMessage\"], [class*=\"groupStart\"]:has([class*=\"blockedSystemMessage\"]) { display: none !important; }",
        );
        if ctx.bool("applyToIgnoredUsers") {
            css.push_str(
                "\n[class*=\"ignoredMessage\"], [class*=\"ignoredSystemMessage\"], [class*=\"groupStart\"]:has([class*=\"ignoredMessage\"]) { display: none !important; }",
            );
        }
        Some(css)
    }
}

// ===========================================================================
// 7. NoUnblockToJump
// ===========================================================================

static NO_UNBLOCK_TO_JUMP_SPEC: PluginSpec = PluginSpec {
    id: "noUnblockToJump",
    name: "NoUnblockToJump",
    description: "Allows you to jump to messages of blocked or ignored users and likely spammers without unblocking them",
    authors: &["GibsonHF"],
    tags: &["Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::CLIENT_GATES,
    settings: &[],
};

static NO_UNBLOCK_TO_JUMP_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns whether `NoUnblockToJump` is currently enabled so the lazy jump-gate detour can
/// bypass the blocked/ignored/spam jump modal directly.
pub fn is_no_unblock_to_jump_active() -> bool {
    NO_UNBLOCK_TO_JUMP_ACTIVE.load(Ordering::Acquire)
}

pub(super) struct NoUnblockToJumpPlugin;

/// Builds a validated Discord message jump URL from a `message_reference` object.
#[allow(dead_code)]
pub fn build_direct_jump_url(mref: &Map<String, Value>) -> Option<String> {
    let cid = mref.get("channel_id").and_then(json_str_id)?;
    let mid = mref.get("message_id").and_then(json_str_id)?;
    if !is_snowflake(&cid) || !is_snowflake(&mid) {
        return None;
    }
    let gid = match mref.get("guild_id").and_then(json_str_id) {
        Some(g) => {
            if g != "@me" && !is_snowflake(&g) {
                return None;
            }
            g
        }
        None => "@me".to_owned(),
    };
    Some(format!("https://discord.com/channels/{gid}/{cid}/{mid}"))
}

impl NativePlugin for NoUnblockToJumpPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_UNBLOCK_TO_JUMP_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        NO_UNBLOCK_TO_JUMP_ACTIVE.store(true, Ordering::Release);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        NO_UNBLOCK_TO_JUMP_ACTIVE.store(false, Ordering::Release);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }
}

// ===========================================================================
// 8. PreviewMessage
// ===========================================================================

static PREVIEW_MESSAGE_SPEC: PluginSpec = PluginSpec {
    id: "previewMessage",
    name: "PreviewMessage",
    description: "Lets you preview your message before sending it.",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0 | HookCaps::LOCAL_STORE.0,
    ),
    settings: &[],
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePreview {
    pub raw: String,
    pub char_count: usize,
    pub exceeds_standard_limit: bool,
    pub code_block_count: usize,
    pub mention_count: usize,
    pub link_count: usize,
    pub timestamp_count: usize,
}

/// Analyzes a draft message into a local ephemeral preview descriptor.
pub fn build_message_preview(draft: &str) -> MessagePreview {
    let char_count = draft.chars().count();
    let code_block_count = draft.matches("```").count() / 2;
    let mut mention_count = 0usize;
    let mut link_count = 0usize;
    let mut timestamp_count = 0usize;

    let _ = transform_outside_code(draft, |chunk| {
        let mut i = 0usize;
        while i < chunk.len() {
            let tail = &chunk[i..];
            if tail.starts_with('<') {
                if let Some(rel_end) = tail.find('>') {
                    let tag = &tail[..rel_end + 1];
                    if tag.starts_with("<@") {
                        mention_count += 1;
                    } else if tag.starts_with("<t:") {
                        timestamp_count += 1;
                    }
                    i += rel_end + 1;
                    continue;
                }
            }
            if tail.starts_with("http://") || tail.starts_with("https://") {
                link_count += 1;
                let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
                i += end;
                continue;
            }
            let Some(ch) = tail.chars().next() else {
                break;
            };
            i += ch.len_utf8();
        }
        String::new()
    });

    MessagePreview {
        raw: draft.to_owned(),
        char_count,
        exceeds_standard_limit: char_count > 2000,
        code_block_count,
        mention_count,
        link_count,
        timestamp_count,
    }
}

pub(super) struct PreviewMessagePlugin {
    last_preview: Mutex<Option<MessagePreview>>,
}

impl PreviewMessagePlugin {
    pub(super) fn new() -> Self {
        Self {
            last_preview: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(super) fn latest_preview(&self) -> Option<MessagePreview> {
        self.last_preview
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl NativePlugin for PreviewMessagePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &PREVIEW_MESSAGE_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *self
            .last_preview
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "[data-phencord-preview=\"true\"], .vc-preview-message {\n\
               border-left: 3px solid var(--brand-experiment, #5865f2);\n\
               background: rgba(88, 101, 242, 0.08);\n\
             }"
            .to_owned(),
        )
    }

    fn on_outgoing_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(content) = msg.get("content").and_then(Value::as_str) else {
            return false;
        };
        let Some(draft) = content
            .strip_prefix("/preview ")
            .or_else(|| content.strip_prefix("!preview "))
        else {
            return false;
        };

        let preview = build_message_preview(draft);
        {
            let mut slot = self
                .last_preview
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *slot = Some(preview);
        }

        // Never strip `/preview` and broadcast private drafts as plain messages over live REST POST,
        // and never perform synchronous disk I/O (`save_store`) on the outgoing hot path.
        false
    }
}
