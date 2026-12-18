//! ViewRaw JSON inspection plugin and sensitive field redactor.

use std::collections::VecDeque;
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::{Map, Value};

use crate::plugins::api::actions::{self, ToastKind};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind, Ui,
    UiAction, UiNode, UiTarget,
};

// ============================================================================
// 28. ViewRaw
// ============================================================================

const VIEW_RAW_CLICK_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Left Click to view the raw content.",
        value: "Left",
    },
    SelectChoice {
        label: "Right click to view the raw content.",
        value: "Right",
    },
];

const VIEW_RAW_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "clickMethod",
        label: "Click Method",
        description: "Change the button to view the raw content/data of any message.",
        kind: SettingKind::Select {
            default: "Left",
            options: VIEW_RAW_CLICK_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "messageContextMenu",
        label: "Message Context Menu",
        description: "Show in message context menu",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "sortKeys",
        label: "Sort Keys",
        description: "Alphabetically sort the keys of the raw data.",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "stripSensitiveData",
        label: "Strip Sensitive Data",
        description: "Remove sensitive data from the raw data, such as your email and phone number.",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showRawMessage",
        label: "Show Raw Message",
        description: "Allow viewing raw JSON data of messages",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showRawGuild",
        label: "Show Raw Guild",
        description: "Allow viewing raw JSON data of servers",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showRawUser",
        label: "Show Raw User",
        description: "Allow viewing raw JSON data of users",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

const VIEW_RAW_SPEC: PluginSpec = PluginSpec {
    id: "viewRaw",
    name: "ViewRaw",
    description: "Copy and view the raw content/data of any message, channel or guild",
    authors: &["GibsonHF"],
    tags: &["Chat", "Developers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0 | HookCaps::DYNAMIC_THEME.0,
    ),
    settings: VIEW_RAW_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum RawInspectKind {
    Message,
    Guild,
    User,
}

const MAX_RAW_MESSAGE_CACHE_ENTRIES: usize = 256;
const MAX_RAW_MESSAGE_COMPACT_BYTES: usize = 64 * 1024;

/// Serializes every test that reads or mutates `RAW_MESSAGE_CACHE`.
#[cfg(test)]
pub(super) static RAW_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hover bar around the hidden button-text elements inside a message (same anchor as HideMedia).
const BAR_TEXT: UiTarget = UiTarget::Id("bar-text-{}-{}");
pub(super) const HOVER_BAR: UiTarget = UiTarget::ParentOf(&BAR_TEXT);
const TARGETS: &[UiTarget] = &[HOVER_BAR];
pub(super) const COPY_RAW: u32 = 1;

#[derive(Clone, Debug)]
struct CachedRawMessage {
    id: String,
    compact_json: String,
    sort_keys: bool,
    strip_sensitive: bool,
}

static RAW_MESSAGE_CACHE: LazyLock<RwLock<VecDeque<CachedRawMessage>>> =
    LazyLock::new(|| RwLock::new(VecDeque::new()));

fn is_sensitive_json_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "email"
            | "phone"
            | "token"
            | "access_token"
            | "refresh_token"
            | "webhook_token"
            | "authorization"
            | "cookie"
            | "cookies"
            | "session_id"
            | "backup_codes"
            | "totp"
            | "billing"
            | "payment"
            | "password"
            | "secret"
            | "mfa_enabled"
            | "authenticator_types"
            | "personal_connection_id"
            | "analytics_token"
            | "ip"
    )
}

/// Recursively strips sensitive personal fields (email, phone, tokens, etc.) from a JSON value.
pub fn strip_sensitive_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if !is_sensitive_json_key(k) {
                    out.insert(k.clone(), strip_sensitive_json(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(strip_sensitive_json).collect()),
        other => other.clone(),
    }
}

/// Recursively sorts all JSON object keys alphabetically.
pub fn sort_json_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                if let Some(v) = map.get(k) {
                    out.insert(k.clone(), sort_json_keys(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json_keys).collect()),
        other => other.clone(),
    }
}

/// Formats a pretty-printed raw JSON inspection string honoring `sortKeys` and `stripSensitiveData`.
pub fn format_raw_json(value: &Value, sort_keys: bool, strip_sensitive: bool) -> String {
    let mut processed = if strip_sensitive {
        strip_sensitive_json(value)
    } else {
        value.clone()
    };
    if sort_keys {
        processed = sort_json_keys(&processed);
    }
    serde_json::to_string_pretty(&processed).unwrap_or_else(|_| "{}".to_owned())
}

/// Formats raw JSON inspection for a Discord message, guild, or user object honoring all
/// `ViewRaw` settings (`showRawMessage`, `showRawGuild`, `showRawUser`, `sortKeys`, `stripSensitiveData`).
pub fn inspect_raw_object(
    kind: RawInspectKind,
    value: &Value,
    ctx: &PluginContext<'_>,
) -> Option<String> {
    let allowed = match kind {
        RawInspectKind::Message => ctx.bool("showRawMessage"),
        RawInspectKind::Guild => ctx.bool("showRawGuild"),
        RawInspectKind::User => ctx.bool("showRawUser"),
    };
    if !allowed {
        return None;
    }
    Some(format_raw_json(
        value,
        ctx.bool("sortKeys"),
        ctx.bool("stripSensitiveData"),
    ))
}

/// Lazily formats the most recent raw JSON captured for `message_id`.
pub fn cached_raw_message(message_id: &str) -> Option<String> {
    let entry = RAW_MESSAGE_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .rev()
        .find(|e| e.id == message_id)
        .cloned()?;
    let parsed: Value = serde_json::from_str(&entry.compact_json).ok()?;
    Some(format_raw_json(
        &parsed,
        entry.sort_keys,
        entry.strip_sensitive,
    ))
}

/// Formats the cached raw JSON for `message_id` using explicit sort/strip flags.
pub(super) fn cached_raw_message_with_options(
    message_id: &str,
    sort_keys: bool,
    strip_sensitive: bool,
) -> Option<String> {
    let compact = RAW_MESSAGE_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .rev()
        .find(|e| e.id == message_id)
        .map(|e| e.compact_json.clone())?;
    let parsed: Value = serde_json::from_str(&compact).ok()?;
    Some(format_raw_json(&parsed, sort_keys, strip_sensitive))
}

/// Formats the cached raw JSON for `message_id` using the live `sortKeys` and `stripSensitiveData`
/// settings from `ctx`.
pub(super) fn cached_raw_message_for_ctx(
    message_id: &str,
    ctx: &PluginContext<'_>,
) -> Option<String> {
    cached_raw_message_with_options(
        message_id,
        ctx.bool("sortKeys"),
        ctx.bool("stripSensitiveData"),
    )
}

/// Formats `n` into a stack buffer with zero heap allocations for the `on_ui` hot path.
fn format_u64_stack(mut n: u64, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    if n == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while n > 0 {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    std::str::from_utf8(&buf[i..]).unwrap_or("")
}

/// Returns `true` iff `message_id` is currently present in `RAW_MESSAGE_CACHE`.
pub(super) fn has_cached_raw_message(message_id: u64) -> bool {
    if message_id == 0 {
        return false;
    }
    let mut buf = [0u8; 20];
    let id = format_u64_stack(message_id, &mut buf);
    RAW_MESSAGE_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .rev()
        .any(|e| e.id == id)
}

/// Hover bar button for copying a message's raw JSON; `None` when `showRawMessage` is off or the
/// message is not cached.
pub(super) fn hover_button(msg: u64, show_raw_message: bool) -> Option<Ui> {
    if !show_raw_message || !has_cached_raw_message(msg) {
        return None;
    }
    Some(Ui::icon_button(
        "AngleBrackets",
        "Copy Raw JSON",
        UiAction::new(COPY_RAW, msg),
    ))
}

/// Decides whether and where to insert the ViewRaw button into a message hover bar.
pub(super) fn apply_hover_bar_insert(
    target: UiTarget,
    msg: Option<u64>,
    len: usize,
    ctx: &PluginContext<'_>,
    insert: impl FnOnce(usize, &Ui),
) {
    if target != HOVER_BAR {
        return;
    }
    let Some(msg) = msg else {
        return;
    };
    if let Some(button) = hover_button(msg, ctx.bool("showRawMessage")) {
        // Before the last button (More), where Vencord places its popover buttons.
        insert(len.saturating_sub(1), &button);
    }
}

pub(super) struct ViewRawPlugin;

impl NativePlugin for ViewRawPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VIEW_RAW_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        super::view_raw_menu::sync_view_raw_menus(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        super::view_raw_menu::sync_view_raw_menus(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        crate::plugins::api::menus::unregister_plugin("viewRaw");
        RAW_MESSAGE_CACHE
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let click = match ctx.str("clickMethod") {
            "Right" => "right",
            _ => "left",
        };
        let ctx_menu = usize::from(ctx.bool("messageContextMenu"));
        Some(format!(
            "/* Phencord: ViewRaw (click={click}, contextMenu={ctx_menu}) */\n\
             :root {{\n\
               --phencord-viewraw-click: \"{click}\";\n\
               --phencord-viewraw-context-menu: {ctx_menu};\n\
             }}\n\
             .phencord-viewraw-modal pre {{\n\
               font-family: var(--font-code);\n\
               white-space: pre-wrap;\n\
               word-break: break-word;\n\
             }}\n"
        ))
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        if !ctx.bool("showRawMessage") {
            return false;
        }
        let Some(id) = msg
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 64)
        else {
            return false;
        };
        // Store compact JSON lazily on the hot path; sorting/stripping/pretty-printing happen
        // only on demand when the user copies raw JSON.
        if let Ok(compact_json) = serde_json::to_string(msg) {
            if compact_json.len() <= MAX_RAW_MESSAGE_COMPACT_BYTES {
                let mut ring = RAW_MESSAGE_CACHE
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(pos) = ring.iter().position(|e| e.id == id) {
                    ring.remove(pos);
                } else if ring.len() >= MAX_RAW_MESSAGE_CACHE_ENTRIES {
                    ring.pop_front();
                }
                ring.push_back(CachedRawMessage {
                    id: id.to_owned(),
                    compact_json,
                    sort_keys: ctx.bool("sortKeys"),
                    strip_sensitive: ctx.bool("stripSensitiveData"),
                });
            }
        }
        false
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let target = node.target();
        let msg = node.ancestor_number("msg");
        let len = node.len();
        apply_hover_bar_insert(target, msg, len, ctx, |idx, button| {
            node.insert(idx, button);
        });
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        if action.key != COPY_RAW || !ctx.bool("showRawMessage") {
            return;
        }
        let id = action.arg.to_string();
        let Some(json) = cached_raw_message_for_ctx(&id, ctx) else {
            actions::toast("Raw message JSON not cached yet", ToastKind::Error);
            return;
        };
        actions::copy_text(&json);
        actions::toast("Copied to clipboard!", ToastKind::Success);
    }
}
