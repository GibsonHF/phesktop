use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::{Value, json};

use crate::plugins::api::actions;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
    transform_outside_code,
};

use super::helpers::is_snowflake;

static STICKER_PASTE_ACTIVE: AtomicBool = AtomicBool::new(false);
static QUICK_REACTION_COUNT: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Returns the active quick-reaction count override (`0..=42`), or `None` when disabled.
pub fn quick_reaction_count_override() -> Option<usize> {
    let raw = QUICK_REACTION_COUNT.load(Ordering::Acquire);
    (raw != usize::MAX).then_some(raw.min(42))
}

/// Returns whether `StickerPaste` is currently active and intercepting sticker picker sends.
pub fn is_sticker_paste_active() -> bool {
    STICKER_PASTE_ACTIVE.load(Ordering::Acquire)
}

/// Validates a sticker snowflake ID and builds the composer marker converted back on send.
pub fn format_sticker_marker(sticker_id: u64) -> Option<String> {
    let id_str = sticker_id.to_string();
    is_snowflake(&id_str).then(|| format!("sticker:{id_str} "))
}

/// Validates a sticker ID from the picker send future and inserts its marker into the composer.
pub fn handle_sticker_picker_id(sticker_id: u64) -> bool {
    let Some(marker) = format_sticker_marker(sticker_id) else {
        return false;
    };
    actions::composer_insert(&marker, true)
}

const GREET_STICKER_IDS: [&str; 3] = [
    "749054660769218631",
    "816087132447178774",
    "816087792290529300",
];

// ---------------------------------------------------------------------------
// 12. GreetStickerPicker
// ---------------------------------------------------------------------------

pub(super) struct GreetStickerPicker;

static GREET_MODE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Greet (you can only greet 3 times)",
        value: "Greet",
    },
    SelectChoice {
        label: "Normal Message (you can greet spam)",
        value: "Message",
    },
];

static GREET_STICKER_PICKER_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "greetMode",
    label: "Greet Mode",
    description: "Choose the greet mode",
    kind: SettingKind::Select {
        default: "Greet",
        options: GREET_MODE_OPTIONS,
    },
    requires_restart: false,
}];

static GREET_STICKER_PICKER_SPEC: PluginSpec = PluginSpec {
    id: "greetStickerPicker",
    name: "GreetStickerPicker",
    description: "Allows you to use any greet sticker instead of only the random one by right-clicking the 'Wave to say hi!' button",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::OUTGOING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: GREET_STICKER_PICKER_SETTINGS,
};

impl NativePlugin for GreetStickerPicker {
    fn spec(&self) -> &'static PluginSpec {
        &GREET_STICKER_PICKER_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let mode = match ctx.str("greetMode") {
            "Message" => "Message",
            _ => "Greet",
        };
        Some(format!(
            ":root {{ --vc-greet-mode: \"{mode}\"; }}\n\
             [class*=\"welcomeCTA\"] {{ cursor: context-menu; }}\n"
        ))
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let Some(raw) = msg.get("content").and_then(|v| v.as_str()) else {
            return false;
        };
        let trimmed = raw.trim();
        let arg = if trimmed.eq_ignore_ascii_case("/greet") {
            ""
        } else if let Some(rest) = trimmed.strip_prefix("/greet ") {
            rest.trim()
        } else {
            return false;
        };

        let sticker_id = if arg.is_empty() || arg == "1" {
            GREET_STICKER_IDS[0].to_owned()
        } else if arg == "2" {
            GREET_STICKER_IDS[1].to_owned()
        } else if arg == "3" {
            GREET_STICKER_IDS[2].to_owned()
        } else if is_snowflake(arg) {
            arg.to_owned()
        } else {
            return false;
        };

        let Some(obj) = msg.as_object_mut() else {
            return false;
        };
        obj.insert("content".to_owned(), Value::String(String::new()));
        obj.insert("sticker_ids".to_owned(), json!([sticker_id]));
        if ctx.str("greetMode") == "Message" {
            // Normal message mode removes greet-only reference throttling metadata.
            obj.remove("message_reference");
        }
        true
    }
}

// ---------------------------------------------------------------------------
// 13. MoreQuickReactions
// ---------------------------------------------------------------------------

pub(super) struct MoreQuickReactions;

static MORE_QUICK_REACTIONS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "reactionCount",
    label: "Reaction Count",
    description: "Number of reactions (0-42)",
    kind: SettingKind::Number {
        default: 5.0,
        min: 0.0,
        max: 42.0,
        step: 1.0,
        unit: "",
    },
    requires_restart: false,
}];

static MORE_QUICK_REACTIONS_SPEC: PluginSpec = PluginSpec {
    id: "moreQuickReactions",
    name: "MoreQuickReactions",
    description: "Increases the number of reactions available in the Quick React hover menu",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Reactions", "Customisation", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::CLIENT_GATES,
    settings: MORE_QUICK_REACTIONS_SETTINGS,
};

impl NativePlugin for MoreQuickReactions {
    fn spec(&self) -> &'static PluginSpec {
        &MORE_QUICK_REACTIONS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        QUICK_REACTION_COUNT.store(ctx.usize("reactionCount").clamp(0, 42), Ordering::Release);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        QUICK_REACTION_COUNT.store(ctx.usize("reactionCount").clamp(0, 42), Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        QUICK_REACTION_COUNT.store(usize::MAX, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// 21. StickerPaste
// ---------------------------------------------------------------------------

pub(super) struct StickerPaste;

static STICKER_PASTE_SPEC: PluginSpec = PluginSpec {
    id: "stickerPaste",
    name: "StickerPaste",
    description: "Makes picking a sticker in the sticker picker insert it into the chatbox instead of instantly sending",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Chat"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::PICKER_SEND.0 | HookCaps::OUTGOING_MESSAGE.0),
    settings: &[],
};

impl NativePlugin for StickerPaste {
    fn spec(&self) -> &'static PluginSpec {
        &STICKER_PASTE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        STICKER_PASTE_ACTIVE.store(true, Ordering::Release);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        STICKER_PASTE_ACTIVE.store(false, Ordering::Release);
    }

    fn on_outgoing_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(raw) = msg.get("content").and_then(|v| v.as_str()) else {
            return false;
        };
        if !raw.contains("sticker:") && !raw.trim_start().starts_with("/sticker ") {
            return false;
        }

        let mut extracted_ids: Vec<String> = Vec::new();
        let mut found = false;

        // Preserve newlines, indentation, and Markdown code blocks while stripping `sticker:<id>`.
        let mut new_content = transform_outside_code(raw, |chunk| {
            let mut out = String::with_capacity(chunk.len());
            let mut i = 0usize;
            let bytes = chunk.as_bytes();
            while i < bytes.len() {
                let ch = chunk[i..].chars().next().unwrap_or(' ');
                if ch.is_whitespace() {
                    let ch_len = ch.len_utf8();
                    out.push_str(&chunk[i..i + ch_len]);
                    i += ch_len;
                    continue;
                }
                let tok_start = i;
                while i < bytes.len() {
                    let c = chunk[i..].chars().next().unwrap_or(' ');
                    if c.is_whitespace() {
                        break;
                    }
                    i += c.len_utf8();
                }
                let token = &chunk[tok_start..i];
                let maybe_id = token
                    .strip_prefix("sticker:")
                    .or_else(|| token.strip_prefix("/sticker:"));
                if let Some(id) = maybe_id.filter(|s| is_snowflake(s)) {
                    if extracted_ids.len() < 3 && !extracted_ids.iter().any(|x| x == id) {
                        extracted_ids.push(id.to_owned());
                    }
                    found = true;
                    // Remove at most one adjacent horizontal space (never strip newlines).
                    let next_byte = bytes.get(i).copied();
                    let next_is_line_end_or_hspace =
                        matches!(next_byte, None | Some(b' ' | b'\t' | b'\n' | b'\r'));
                    if next_is_line_end_or_hspace && matches!(out.as_bytes().last(), Some(b' ' | b'\t'))
                    {
                        out.pop();
                    } else if (out.is_empty()
                        || matches!(out.as_bytes().last(), Some(b'\n' | b'\r')))
                        && matches!(next_byte, Some(b' ' | b'\t'))
                    {
                        i += 1;
                    }
                } else {
                    out.push_str(token);
                }
            }
            out
        });

        // Also handle `/sticker <id> [text...]` prefix syntax without flattening newlines.
        if !found {
            let trimmed_start = raw.trim_start_matches([' ', '\t']);
            if let Some(rest) = trimmed_start.strip_prefix("/sticker ") {
                let rest = rest.trim_start_matches([' ', '\t']);
                let id_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                let id = &rest[..id_end];
                if is_snowflake(id) {
                    extracted_ids.push(id.to_owned());
                    let after_id = &rest[id_end..];
                    let stripped = after_id
                        .strip_prefix(' ')
                        .or_else(|| after_id.strip_prefix('\t'))
                        .unwrap_or(after_id);
                    new_content = stripped.to_owned();
                    found = true;
                }
            }
        }

        if !found || extracted_ids.is_empty() {
            return false;
        }

        let Some(obj) = msg.as_object_mut() else {
            return false;
        };
        obj.insert("content".to_owned(), Value::String(new_content));
        let sticker_arr = obj
            .entry("sticker_ids".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !sticker_arr.is_array() {
            *sticker_arr = Value::Array(Vec::new());
        }
        if let Some(arr) = sticker_arr.as_array_mut() {
            for id in extracted_ids {
                if arr.len() < 3 && !arr.iter().any(|v| v.as_str() == Some(id.as_str())) {
                    arr.push(Value::String(id));
                }
            }
        }
        true
    }
}
