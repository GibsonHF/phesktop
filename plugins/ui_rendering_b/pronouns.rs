//! `UserMessagesPronouns` native plugin (`userMessagesPronouns`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::helpers::{
    MAX_CACHE_ENTRIES, MAX_ID_LEN, MAX_PRONOUNS_CHARS, non_empty_str, setting_select_value,
    truncate_chars,
};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

const PRONOUNS_FORMAT_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Lowercase",
        value: "LOWERCASE",
    },
    SelectChoice {
        label: "Capitalized",
        value: "CAPITALIZED",
    },
];

const USER_MESSAGES_PRONOUNS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "pronounsFormat",
        label: "Pronouns Format",
        description: "The format for pronouns to appear in chat",
        kind: SettingKind::Select {
            default: "LOWERCASE",
            options: PRONOUNS_FORMAT_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "showSelf",
        label: "Show Self",
        description: "Enable or disable showing pronouns for yourself",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct PronounsCache {
    pub(super) self_user_id: Option<String>,
    pub(super) by_user: BTreeMap<String, String>,
    #[serde(skip)]
    order: VecDeque<String>,
}

impl PronounsCache {
    fn insert(&mut self, user_id: String, pronouns: String) -> bool {
        if let Some(existing) = self.by_user.get_mut(&user_id) {
            if *existing == pronouns {
                return false;
            }
            *existing = pronouns;
            return true;
        }
        while self.by_user.len() >= MAX_CACHE_ENTRIES {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.by_user.remove(&oldest);
                }
                None => {
                    if self.by_user.pop_first().is_none() {
                        break;
                    }
                }
            }
        }
        self.order.push_back(user_id.clone());
        self.by_user.insert(user_id, pronouns);
        true
    }

    fn remove(&mut self, user_id: &str) -> bool {
        let removed = self.by_user.remove(user_id).is_some();
        if removed {
            self.order.retain(|k| k != user_id);
        }
        removed
    }

    fn clear(&mut self) {
        self.self_user_id = None;
        self.by_user.clear();
        self.order.clear();
    }
}

pub(super) static PRONOUNS_CACHE: LazyLock<RwLock<PronounsCache>> =
    LazyLock::new(|| RwLock::new(PronounsCache::default()));

/// Formats a pronouns string according to `"LOWERCASE"` or `"CAPITALIZED"`.
pub fn format_pronouns(raw: &str, format_mode: &str) -> String {
    let trimmed = truncate_chars(raw.trim(), MAX_PRONOUNS_CHARS);
    if trimmed.is_empty() {
        return String::new();
    }
    if format_mode.eq_ignore_ascii_case("CAPITALIZED") {
        let mut out = String::with_capacity(trimmed.len());
        let mut cap_next = true;
        for ch in trimmed.chars() {
            if ch == '/' || ch == '-' || ch.is_whitespace() {
                out.push(ch);
                cap_next = true;
            } else if cap_next {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                cap_next = false;
            } else {
                for lo in ch.to_lowercase() {
                    out.push(lo);
                }
            }
        }
        out
    } else {
        trimmed.to_lowercase()
    }
}

pub(super) fn cache_user_pronouns_in_memory(user_id: &str, pronouns: &str) -> bool {
    if user_id.is_empty() || user_id.len() > MAX_ID_LEN {
        return false;
    }
    let trimmed = truncate_chars(pronouns.trim(), MAX_PRONOUNS_CHARS);
    let mut cache = PRONOUNS_CACHE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    if trimmed.is_empty() {
        cache.remove(user_id)
    } else {
        cache.insert(user_id.to_owned(), trimmed)
    }
}

/// Caches pronouns for `user_id` in memory for `UserMessagesPronouns`, returning a store snapshot
/// when the cache changed.
#[allow(dead_code)]
pub fn cache_user_pronouns(user_id: &str, pronouns: &str) -> Option<Value> {
    if !cache_user_pronouns_in_memory(user_id, pronouns) {
        return None;
    }
    let cache = PRONOUNS_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    serde_json::to_value(&*cache).ok()
}

/// Records the local user ID so `showSelf: false` suppresses self-pronoun annotations.
#[allow(dead_code)]
pub fn set_pronouns_self_user(user_id: Option<&str>) {
    let mut cache = PRONOUNS_CACHE
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    cache.self_user_id = user_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
}

pub struct UserMessagesPronounsPlugin;

pub const USER_MESSAGES_PRONOUNS_SPEC: PluginSpec = PluginSpec {
    id: "userMessagesPronouns",
    name: "UserMessagesPronouns",
    description: "Adds pronouns to chat user messages",
    authors: &["GibsonHF"],
    tags: &["Chat", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0 | HookCaps::LOCAL_STORE.0,
    ),
    settings: USER_MESSAGES_PRONOUNS_SETTINGS,
};

impl NativePlugin for UserMessagesPronounsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &USER_MESSAGES_PRONOUNS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let saved = ctx.load_store();
        if let Ok(parsed) = serde_json::from_value::<PronounsCache>(saved) {
            let mut cache = PRONOUNS_CACHE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            if cache.self_user_id.is_none() {
                cache.self_user_id = parsed
                    .self_user_id
                    .filter(|s| !s.is_empty() && s.len() <= MAX_ID_LEN);
            }
            for (uid, p) in parsed.by_user {
                if !uid.is_empty() && uid.len() <= MAX_ID_LEN {
                    let capped = truncate_chars(p.trim(), MAX_PRONOUNS_CHARS);
                    if !capped.is_empty() {
                        cache.insert(uid, capped);
                    }
                }
            }
        }
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        PRONOUNS_CACHE
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let (fmt, transform) = if setting_select_value(ctx, "pronounsFormat")
            .eq_ignore_ascii_case("CAPITALIZED")
        {
            ("CAPITALIZED", "capitalize")
        } else {
            ("LOWERCASE", "lowercase")
        };
        let show_self = ctx.bool("showSelf");
        let self_rule = if show_self {
            ".vc-pronouns-self { display: inline; }\n"
        } else {
            ".vc-pronouns-self { display: none !important; }\n"
        };
        Some(format!(
            ":root {{ --phencord-pronouns-format: \"{fmt}\"; --phencord-pronouns-show-self: {}; }}\n\
             .vc-pronouns {{ margin-left: 0.25rem; font-size: 0.75rem; color: var(--text-muted); text-transform: {transform}; }}\n\
             {self_rule}",
            u8::from(show_self),
        ))
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let show_self = ctx.bool("showSelf");
        let format_mode = setting_select_value(ctx, "pronounsFormat");

        let author_id = msg
            .get("author")
            .and_then(|a| non_empty_str(a, "id"))
            .map(str::to_owned);
        // Never allow untrusted incoming `author.is_self` to overwrite global `PRONOUNS_CACHE.self_user_id`.
        let explicit_self = msg
            .get("author")
            .and_then(|a| a.get("is_self"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let is_self = explicit_self
            || author_id.as_deref().is_some_and(|uid| {
                PRONOUNS_CACHE
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .self_user_id
                    .as_deref()
                    == Some(uid)
            });

        // Cache any raw pronouns arriving on the payload before checking `showSelf`.
        let incoming_raw = msg
            .get("author")
            .and_then(|a| non_empty_str(a, "pronouns"))
            .or_else(|| msg.get("member").and_then(|m| non_empty_str(m, "pronouns")))
            .map(str::to_owned);

        if let (Some(uid), Some(raw)) = (author_id.as_deref(), incoming_raw.as_deref()) {
            // Update bounded in-memory cache only; persisted in `on_disable()` to avoid
            // synchronous disk writes or JSON snapshot serialization on Discord's parser thread.
            let _ = cache_user_pronouns_in_memory(uid, raw);
        }

        if is_self && !show_self {
            if let Some(author) = msg.get_mut("author").and_then(Value::as_object_mut) {
                let removed_badge = author.remove("pronouns_badge").is_some();
                let removed_raw = author.remove("pronouns").is_some();
                return removed_badge || removed_raw;
            }
            return false;
        }

        let resolved_raw = incoming_raw.or_else(|| {
            author_id.as_deref().and_then(|uid| {
                PRONOUNS_CACHE
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .by_user
                    .get(uid)
                    .cloned()
            })
        });
        let Some(raw) = resolved_raw else {
            return false;
        };

        let formatted = format_pronouns(&raw, &format_mode);
        if formatted.is_empty() {
            return false;
        }

        let Some(author) = msg.get_mut("author").and_then(Value::as_object_mut) else {
            return false;
        };
        let mut modified = false;
        if author.get("pronouns").and_then(Value::as_str) != Some(formatted.as_str()) {
            author.insert("pronouns".to_owned(), Value::String(formatted.clone()));
            modified = true;
        }
        if author.get("pronouns_badge").and_then(Value::as_str) != Some(formatted.as_str()) {
            author.insert("pronouns_badge".to_owned(), Value::String(formatted));
            modified = true;
        }
        modified
    }
}
