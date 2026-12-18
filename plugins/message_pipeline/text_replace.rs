//! TextReplace plugin, rule parser, and bounded replacement expander.

use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use serde_json::Value;

use crate::plugins::api::{
    mutate_json_content, transform_outside_code, HookCaps, NativePlugin, PluginContext, PluginSpec,
    SettingDef, SettingKind,
};

use super::helpers::truncate_utf8_bytes;
use super::regex_vm::{split_regex_spec, CompiledRegex};

pub(super) const MAX_TEXT_REPLACE_OUTPUT_BYTES: usize = 16 * 1024;

// ===========================================================================
// 12. TextReplace (+ Pure-Rust Bounded Regex VM)
// ===========================================================================

static TEXT_REPLACE_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "stringRules",
        label: "String Rules",
        description: "Rules for replacing text using string matching.",
        kind: SettingKind::String {
            default: "",
            placeholder: "find=>replace (one per line) or JSON array",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "regexRules",
        label: "Regex Rules",
        description: "Rules for replacing text using regular expressions.",
        kind: SettingKind::String {
            default: "",
            placeholder: "/pattern/gi=>replace (one per line) or JSON array",
        },
        requires_restart: false,
    },
];

static TEXT_REPLACE_SPEC: PluginSpec = PluginSpec {
    id: "textReplace",
    name: "TextReplace",
    description: "Replace text in your messages. You can find pre-made rules in the #textreplace-rules channel in Vencord's Server",
    authors: &["GibsonHF"],
    tags: &["Chat", "Customisation", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    // Like Vencord, rules run on send only: an edit starts from already replaced text, so
    // running them again would replace the replacements.
    capabilities: HookCaps(HookCaps::OUTGOING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: TEXT_REPLACE_SETTINGS,
};

#[derive(Clone, Debug, Deserialize)]
struct ReplaceRule {
    #[serde(default)]
    find: String,
    #[serde(default)]
    replace: String,
    #[serde(default, rename = "onlyIfIncludes")]
    only_if_includes: String,
}

fn unescape_replacement(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_replace_rules(raw: &str) -> Vec<ReplaceRule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('[') {
        if let Ok(rules) = serde_json::from_str::<Vec<ReplaceRule>>(trimmed) {
            return rules.into_iter().filter(|r| !r.find.is_empty()).collect();
        }
    } else if trimmed.starts_with('{') {
        if let Ok(rule) = serde_json::from_str::<ReplaceRule>(trimmed) {
            return if rule.find.is_empty() {
                Vec::new()
            } else {
                vec![rule]
            };
        }
    }

    let mut rules = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((find_part, rest)) = line.split_once("=>") else {
            continue;
        };
        // The settings field keeps one line, so pasted rules arrive glued together
        // ("a=>bc=>d"). Such a line has no single meaning and must not reach a chat.
        if rest.contains("=>") {
            log::warn!("TextReplace: skipped a rule line with more than one =>");
            continue;
        }
        let find_part = find_part.trim();
        if find_part.is_empty() {
            continue;
        }
        let (replace_part, only_if) = match rest.split_once("||") {
            Some((rep, inc)) => (rep, inc),
            None => (rest, ""),
        };
        rules.push(ReplaceRule {
            find: find_part.to_owned(),
            replace: unescape_replacement(replace_part.trim()),
            only_if_includes: only_if.trim().to_owned(),
        });
    }
    rules
}

// --- Pure-Rust Safe Bounded Regex Engine ---

pub(super) fn push_char_capped(out: &mut String, c: char, max_bytes: usize) -> bool {
    if out.len().saturating_add(c.len_utf8()) > max_bytes {
        return false;
    }
    out.push(c);
    true
}

pub(super) fn push_str_capped(out: &mut String, s: &str, max_bytes: usize) {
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

/// What a rule may change besides words. A find text without `.`, `/` or `:` is about
/// words, so links stay as typed; one without `<` leaves Discord tags (mentions, custom
/// emoji, timestamps, channel and command links) as typed.
#[derive(Clone, Copy, Debug)]
struct Reach {
    links: bool,
    tags: bool,
}

impl Reach {
    fn of(find: &str) -> Self {
        Self {
            links: find.contains(['.', '/', ':']),
            tags: find.contains('<'),
        }
    }
}

const TAG_STARTS: &[&str] = &["<@", "<#", "<:", "<a:", "<t:", "</", "<id:", "<sound:"];
const MAX_TAG_BYTES: usize = 200;

/// Byte ranges of `text` that a rule with this reach must leave as typed.
fn protected_ranges(text: &str, reach: Reach) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while let Some(found) = text[i..].find(['h', '<']) {
        let start = i + found;
        let rest = &text[start..];
        let len = if !reach.links && (rest.starts_with("https://") || rest.starts_with("http://")) {
            rest.find(|c: char| c.is_whitespace() || c == '<' || c == '>')
                .unwrap_or(rest.len())
        } else if !reach.tags && TAG_STARTS.iter().any(|p| rest.starts_with(p)) {
            match rest[1..].find(['>', '<', '\n']) {
                Some(end) if end < MAX_TAG_BYTES && rest[1 + end..].starts_with('>') => end + 2,
                _ => 0,
            }
        } else {
            0
        };
        if len > 0 {
            ranges.push((start, start + len));
        }
        i = start + len.max(1);
    }
    ranges
}

fn capped_string_replace(
    chunk: &str,
    find: &str,
    replace: &str,
    max_bytes: usize,
    protected: &[(usize, usize)],
) -> String {
    if find.is_empty() || !chunk.contains(find) {
        return truncate_utf8_bytes(chunk, max_bytes);
    }
    let mut out = String::with_capacity(chunk.len().min(max_bytes));
    let mut copied = 0;
    for (pos, _) in chunk.match_indices(find) {
        if out.len() >= max_bytes {
            break;
        }
        let end = pos + find.len();
        if protected.iter().any(|&(p0, p1)| pos < p1 && p0 < end) {
            continue;
        }
        push_str_capped(&mut out, &chunk[copied..pos], max_bytes);
        push_str_capped(&mut out, replace, max_bytes);
        copied = end;
    }
    push_str_capped(&mut out, &chunk[copied..], max_bytes);
    out
}

pub(super) fn expand_regex_replacement(
    template: &str,
    chars: &[char],
    slots: &[Option<usize>],
    out: &mut String,
    max_bytes: usize,
) {
    let mut it = template.chars().peekable();
    while let Some(c) = it.next() {
        if out.len() >= max_bytes {
            break;
        }
        if c == '$' {
            match it.peek().copied() {
                Some('$') => {
                    it.next();
                    let _ = push_char_capped(out, '$', max_bytes);
                }
                Some('&') => {
                    it.next();
                    append_capture(chars, slots, 0, out, max_bytes);
                }
                Some(d) if d.is_ascii_digit() => {
                    it.next();
                    let group = (d as u8 - b'0') as usize;
                    append_capture(chars, slots, group, out, max_bytes);
                }
                _ => {
                    let _ = push_char_capped(out, '$', max_bytes);
                }
            }
        } else {
            let _ = push_char_capped(out, c, max_bytes);
        }
    }
}

fn append_capture(
    chars: &[char],
    slots: &[Option<usize>],
    group: usize,
    out: &mut String,
    max_bytes: usize,
) {
    if let (Some(Some(s)), Some(Some(e))) = (slots.get(group * 2), slots.get(group * 2 + 1)) {
        if *s <= *e && *e <= chars.len() {
            for &ch in &chars[*s..*e] {
                if !push_char_capped(out, ch, max_bytes) {
                    break;
                }
            }
        }
    }
}

struct CompiledTextReplaceRules {
    raw_string_rules: String,
    raw_regex_rules: String,
    string_rules: Vec<(ReplaceRule, Reach)>,
    regex_rules: Vec<(ReplaceRule, CompiledRegex, Reach)>,
}

impl CompiledTextReplaceRules {
    fn compile(raw_string_rules: &str, raw_regex_rules: &str) -> Self {
        let string_rules = parse_replace_rules(raw_string_rules)
            .into_iter()
            .map(|r| {
                let reach = Reach::of(&r.find);
                (r, reach)
            })
            .collect();
        let regex_rules = parse_replace_rules(raw_regex_rules)
            .into_iter()
            .filter_map(|r| {
                let Some(compiled) = CompiledRegex::parse_spec(&r.find) else {
                    log::warn!("TextReplace: skipped a regex rule with unsupported syntax");
                    return None;
                };
                let reach = Reach::of(split_regex_spec(&r.find).0);
                Some((r, compiled, reach))
            })
            .collect();
        Self {
            raw_string_rules: raw_string_rules.to_owned(),
            raw_regex_rules: raw_regex_rules.to_owned(),
            string_rules,
            regex_rules,
        }
    }
}

pub(super) struct TextReplacePlugin {
    cache: Mutex<Option<Arc<CompiledTextReplaceRules>>>,
}

impl TextReplacePlugin {
    pub(super) fn new() -> Self {
        Self {
            cache: Mutex::new(None),
        }
    }

    fn get_or_compile_rules(&self, ctx: &PluginContext<'_>) -> Arc<CompiledTextReplaceRules> {
        let raw_str = ctx.str("stringRules");
        let raw_re = ctx.str("regexRules");
        {
            let guard = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = guard.as_ref() {
                if existing.raw_string_rules == raw_str && existing.raw_regex_rules == raw_re {
                    return Arc::clone(existing);
                }
            }
        }
        let compiled = Arc::new(CompiledTextReplaceRules::compile(raw_str, raw_re));
        let mut guard = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some(Arc::clone(&compiled));
        compiled
    }

    fn apply_rules(&self, content: &str, ctx: &PluginContext<'_>) -> Option<String> {
        let rules = self.get_or_compile_rules(ctx);
        if rules.string_rules.is_empty() && rules.regex_rules.is_empty() {
            return None;
        }

        let mut current = content.to_owned();

        for (rule, reach) in &rules.string_rules {
            if !rule.only_if_includes.is_empty() && !current.contains(&rule.only_if_includes) {
                continue;
            }
            // Like Vencord, the text gets a space on both ends while the rule runs, so a find
            // text such as " u " also matches the first and the last word.
            let replaced = transform_outside_code(&format!(" {current} "), |chunk| {
                let protected = protected_ranges(chunk, *reach);
                capped_string_replace(
                    chunk,
                    &rule.find,
                    &rule.replace,
                    MAX_TEXT_REPLACE_OUTPUT_BYTES,
                    &protected,
                )
            });
            let unpadded = replaced.strip_prefix(char::is_whitespace).unwrap_or(&replaced);
            current = unpadded
                .strip_suffix(char::is_whitespace)
                .unwrap_or(unpadded)
                .to_owned();
            if current.len() > MAX_TEXT_REPLACE_OUTPUT_BYTES {
                current = truncate_utf8_bytes(&current, MAX_TEXT_REPLACE_OUTPUT_BYTES);
            }
        }

        for (rule, re, reach) in &rules.regex_rules {
            if !rule.only_if_includes.is_empty() && !current.contains(&rule.only_if_includes) {
                continue;
            }
            current = transform_outside_code(&current, |chunk| {
                re.replace_in(chunk, &rule.replace, &protected_ranges(chunk, *reach))
            });
            if current.len() > MAX_TEXT_REPLACE_OUTPUT_BYTES {
                current = truncate_utf8_bytes(&current, MAX_TEXT_REPLACE_OUTPUT_BYTES);
            }
        }

        if current == content {
            None
        } else {
            Some(current)
        }
    }
}

impl NativePlugin for TextReplacePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &TEXT_REPLACE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let _ = self.get_or_compile_rules(ctx);
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let _ = self.get_or_compile_rules(ctx);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = None;
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(".vc-textreplace-rule { display: flex; gap: 8px; align-items: center; }".to_owned())
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |c| self.apply_rules(c, ctx))
    }
}

#[cfg(test)]
#[path = "tests_text_replace.rs"]
mod tests;
