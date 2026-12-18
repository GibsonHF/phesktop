use std::collections::BTreeMap;
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, mutate_json_content,
};

static CUSTOM_COMMANDS_STORED_TAGS: LazyLock<RwLock<BTreeMap<String, String>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

pub(super) const MAX_CUSTOM_CMD_OUTPUT_BYTES: usize = 4096;

/// Parses custom tags from a JSON object, JSON string, or `name=response` lines.
fn parse_tags_from_value(val: &Value, out: &mut BTreeMap<String, String>) {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let key = normalize_tag_key(k);
                if key.is_empty() {
                    continue;
                }
                if let Some(resp) = extract_tag_response(v) {
                    out.insert(key, resp);
                }
            }
        }
        Value::String(s) => parse_tags_from_str(s, out),
        _ => {}
    }
}

fn extract_tag_response(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        }
        Value::Object(obj) => obj
            .get("message")
            .or_else(|| obj.get("response"))
            .or_else(|| obj.get("value"))
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        _ => None,
    }
}

fn normalize_tag_key(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('/')
        .trim_start_matches('!')
        .to_lowercase()
}

fn parse_tags_from_str(raw: &str, out: &mut BTreeMap<String, String>) {
    let mut trimmed = raw.trim();
    // The field used to start with `{}`; text typed after it is still meant as `name=answer`.
    if let Some(rest) = trimmed.strip_prefix("{}") {
        trimmed = rest.trim_start();
    }
    if trimmed.is_empty() {
        return;
    }
    if trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            if parsed.is_object() {
                parse_tags_from_value(&parsed, out);
                return;
            }
        }
    }
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // `name=answer` or `name: answer`, split at whichever comes first.
        let Some(sep) = line.find(['=', ':']) else {
            continue;
        };
        let (k, v) = (&line[..sep], &line[sep + 1..]);
        let key = normalize_tag_key(k);
        let val = v.trim();
        if !key.is_empty() && !val.is_empty() {
            out.insert(key, val.to_owned());
        }
    }
}

fn load_custom_tags(ctx: &PluginContext<'_>) -> BTreeMap<String, String> {
    let mut tags = CUSTOM_COMMANDS_STORED_TAGS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(raw) = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get("tagsList"))
    {
        parse_tags_from_value(raw, &mut tags);
    } else {
        parse_tags_from_str(ctx.str("tagsList"), &mut tags);
    }
    let quick_entry = ctx.str("tagComponent");
    if !quick_entry.trim().is_empty() {
        parse_tags_from_str(quick_entry, &mut tags);
    }
    tags
}

fn push_str_capped(out: &mut String, s: &str, max_bytes: usize) {
    let remaining = max_bytes.saturating_sub(out.len());
    if remaining == 0 {
        return;
    }
    if s.len() <= remaining {
        out.push_str(s);
        return;
    }
    let mut cut = remaining;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    out.push_str(&s[..cut]);
}

/// Single-pass template scanner that never re-scans substituted `{args}` / `{idx}` values
/// (eliminating O(2^k) expansion bombs) and enforces a hard `MAX_CUSTOM_CMD_OUTPUT_BYTES` cap.
pub(super) fn expand_custom_command(
    content: &str,
    tags: &BTreeMap<String, String>,
) -> Option<String> {
    let trimmed = content.trim();
    let (prefix, rest) = if let Some(r) = trimmed.strip_prefix('/') {
        ('/', r)
    } else {
        ('!', trimmed.strip_prefix('!')?)
    };
    let (cmd_raw, args_raw) = match rest.find(char::is_whitespace) {
        Some(pos) => (&rest[..pos], rest[pos..].trim()),
        None => (rest, ""),
    };
    let cmd = cmd_raw.to_lowercase();
    if cmd.is_empty() {
        return None;
    }
    if let Some(template) = tags.get(&cmd) {
        let parts: Vec<&str> = args_raw.split_whitespace().collect();
        let bytes = template.as_bytes();
        let mut out = String::with_capacity(template.len().min(MAX_CUSTOM_CMD_OUTPUT_BYTES));
        let mut i = 0usize;
        let mut had_placeholder = false;

        while i < bytes.len() && out.len() < MAX_CUSTOM_CMD_OUTPUT_BYTES {
            if bytes[i] == b'{' {
                // Bound search for `}` to avoid scanning arbitrarily far on unmatched `{`.
                let max_close = (i + 1 + 16).min(bytes.len());
                let mut close_pos = None;
                let mut k = i + 1;
                while k < max_close {
                    if bytes[k] == b'}' {
                        close_pos = Some(k);
                        break;
                    }
                    if bytes[k] == b'{' {
                        break;
                    }
                    k += 1;
                }
                if let Some(close) = close_pos {
                    let token = &template[i + 1..close];
                    if token == "args" {
                        had_placeholder = true;
                        push_str_capped(&mut out, args_raw, MAX_CUSTOM_CMD_OUTPUT_BYTES);
                        i = close + 1;
                        continue;
                    }
                    if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
                        had_placeholder = true;
                        // A missing argument becomes empty text, never a literal `{n}`.
                        if let Some(part) = token.parse::<usize>().ok().and_then(|idx| parts.get(idx))
                        {
                            push_str_capped(&mut out, part, MAX_CUSTOM_CMD_OUTPUT_BYTES);
                        }
                        i = close + 1;
                        continue;
                    }
                }
                push_str_capped(&mut out, "{", MAX_CUSTOM_CMD_OUTPUT_BYTES);
                i += 1;
                continue;
            }
            let next_brace = template[i..]
                .find('{')
                .map(|rel| i + rel)
                .unwrap_or(bytes.len());
            push_str_capped(&mut out, &template[i..next_brace], MAX_CUSTOM_CMD_OUTPUT_BYTES);
            i = next_brace;
        }

        if !had_placeholder && !args_raw.is_empty() && out.len() < MAX_CUSTOM_CMD_OUTPUT_BYTES {
            push_str_capped(&mut out, " ", MAX_CUSTOM_CMD_OUTPUT_BYTES);
            push_str_capped(&mut out, args_raw, MAX_CUSTOM_CMD_OUTPUT_BYTES);
        }
        return Some(out);
    }
    // Standard slash-command text fallbacks when not overridden by a user tag.
    if prefix == '/' {
        let builtin = match cmd.as_str() {
            "shrug" => Some(r"¯\_(ツ)_/¯"),
            "tableflip" => Some("(╯°□°)╯︵ ┻━┻"),
            "unflip" => Some("┬─┬ノ( º _ ºノ)"),
            _ => None,
        };
        if let Some(emoticon) = builtin {
            if args_raw.is_empty() {
                return Some(emoticon.to_owned());
            }
            let mut out = String::with_capacity(
                (args_raw.len() + 1 + emoticon.len()).min(MAX_CUSTOM_CMD_OUTPUT_BYTES),
            );
            push_str_capped(&mut out, args_raw, MAX_CUSTOM_CMD_OUTPUT_BYTES);
            push_str_capped(&mut out, " ", MAX_CUSTOM_CMD_OUTPUT_BYTES);
            push_str_capped(&mut out, emoticon, MAX_CUSTOM_CMD_OUTPUT_BYTES);
            return Some(out);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 7. CustomCommands
// ---------------------------------------------------------------------------

pub(super) struct CustomCommands;

static CUSTOM_COMMANDS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "tagsList",
        label: "Tags List",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "{\"tag\":\"response\"} or name=response lines",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "tagComponent",
        label: "Tag Component",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "Quick tag entry (name=response)",
        },
        requires_restart: false,
    },
];

static CUSTOM_COMMANDS_SPEC: PluginSpec = PluginSpec {
    id: "customCommands",
    name: "CustomCommands",
    description: "Allows you to create custom slash commands / tags",
    authors: &["GibsonHF"],
    tags: &["Commands", "Customisation", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0
            | HookCaps::EDIT_MESSAGE.0
            | HookCaps::DYNAMIC_THEME.0
            | HookCaps::LOCAL_STORE.0,
    ),
    settings: CUSTOM_COMMANDS_SETTINGS,
};

impl NativePlugin for CustomCommands {
    fn spec(&self) -> &'static PluginSpec {
        &CUSTOM_COMMANDS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let stored = ctx.load_store();
        let mut parsed = BTreeMap::new();
        if !stored.is_null() {
            parse_tags_from_value(&stored, &mut parsed);
        }
        *CUSTOM_COMMANDS_STORED_TAGS
            .write()
            .unwrap_or_else(PoisonError::into_inner) = parsed;
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        CUSTOM_COMMANDS_STORED_TAGS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ".vc-custom-commands-tag-list { display: flex; flex-direction: column; gap: 8px; }\n\
             .vc-custom-commands-row { display: flex; align-items: center; gap: 8px; }\n"
                .to_owned(),
        )
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let Some(raw) = msg.get("content").and_then(|v| v.as_str()) else {
            return false;
        };
        let trimmed = raw.trim_start();
        if !trimmed.starts_with('/') && !trimmed.starts_with('!') {
            return false;
        }
        let tags = load_custom_tags(ctx);
        mutate_json_content(msg, |c| expand_custom_command(c, &tags))
    }

    fn on_edit_message(&self, content: &mut String, ctx: &PluginContext<'_>) -> bool {
        let trimmed = content.trim_start();
        if !trimmed.starts_with('/') && !trimmed.starts_with('!') {
            return false;
        }
        let tags = load_custom_tags(ctx);
        if let Some(expanded) = expand_custom_command(content, &tags) {
            if expanded != *content {
                *content = expanded;
                return true;
            }
        }
        false
    }
}
