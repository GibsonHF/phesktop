use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::plugins::api::{
    transform_outside_code, HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice,
    SettingDef, SettingKind,
};

use super::helpers::{random_filename_chars, read_setting_string_tolerant, split_filename_parts};

const MAX_RECENT_UPLOAD_RENAMES: usize = 64;
const RECENT_UPLOAD_TTL: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------------
// 1. AddAttachments
// ---------------------------------------------------------------------------

pub(super) struct AddAttachments;

static ADD_ATTACHMENTS_SPEC: PluginSpec = PluginSpec {
    id: "addAttachments",
    name: "AddAttachments",
    description: "Allows you to add new attachments while editing messages",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::EDIT_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: &[],
};

impl NativePlugin for AddAttachments {
    fn spec(&self) -> &'static PluginSpec {
        &ADD_ATTACHMENTS_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --vc-add-attachments: 1; }\n\
             [class*=\"operations\"] .vc-add-attachments-btn { display: inline-flex; align-items: center; gap: 4px; cursor: pointer; }\n"
                .to_owned(),
        )
    }

    fn on_edit_message(&self, content: &mut String, _ctx: &PluginContext<'_>) -> bool {
        let mut changed = false;
        let updated = transform_outside_code(content, |chunk| {
            let mut out_lines = Vec::new();
            for line in chunk.split('\n') {
                let trimmed = line.trim();
                if let Some(url) = trimmed.strip_prefix("/attach ").map(str::trim) {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        out_lines.push(url.to_owned());
                        changed = true;
                        continue;
                    }
                }
                if let Some(rest) = trimmed
                    .strip_prefix("[attach:")
                    .and_then(|s| s.strip_suffix(']'))
                    .map(str::trim)
                {
                    if rest.starts_with("http://") || rest.starts_with("https://") {
                        out_lines.push(rest.to_owned());
                        changed = true;
                        continue;
                    }
                }
                out_lines.push(line.to_owned());
            }
            out_lines.join("\n")
        });
        if changed && updated != *content {
            *content = updated;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------
// 2. AnonymiseFileNames
// ---------------------------------------------------------------------------

pub(super) struct AnonymiseFileNames;

static ANON_METHOD_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Random Characters",
        value: "0",
    },
    SelectChoice {
        label: "Consistent",
        value: "1",
    },
    SelectChoice {
        label: "Timestamp",
        value: "2",
    },
];

static ANONYMISE_FILE_NAMES_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "anonymiseByDefault",
        label: "Anonymise By Default",
        description: "Whether to anonymise file names by default",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "method",
        label: "Method",
        description: "Anonymising method",
        kind: SettingKind::Select {
            default: "0",
            options: ANON_METHOD_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "randomisedLength",
        label: "Randomised Length",
        description: "Random characters length",
        kind: SettingKind::Number {
            default: 7.0,
            min: 1.0,
            max: 64.0,
            step: 1.0,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "consistent",
        label: "Consistent",
        description: "Consistent filename",
        kind: SettingKind::String {
            default: "image",
            placeholder: "image",
        },
        requires_restart: false,
    },
];

static ANONYMISE_FILE_NAMES_SPEC: PluginSpec = PluginSpec {
    id: "anonymiseFileNames",
    name: "AnonymiseFileNames",
    description: "Anonymise uploaded file names",
    authors: &["GibsonHF"],
    tags: &["Privacy", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE,
    settings: ANONYMISE_FILE_NAMES_SETTINGS,
};

#[derive(Clone, Debug)]
struct AnonSettingsSnapshot {
    enabled_by_default: bool,
    method: String,
    rand_len: usize,
    consistent: String,
}

impl Default for AnonSettingsSnapshot {
    fn default() -> Self {
        Self {
            enabled_by_default: true,
            method: "0".to_owned(),
            rand_len: 7,
            consistent: "image".to_owned(),
        }
    }
}

impl AnonSettingsSnapshot {
    fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        let cleaned: String = ctx
            .str("consistent")
            .chars()
            .filter(|&c| {
                !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            })
            .collect();
        let cleaned = cleaned.replace("..", "");
        let cleaned = cleaned
            .trim_matches(|c: char| c.is_whitespace() || c == '.')
            .to_owned();
        let consistent = if cleaned.is_empty() {
            "image".to_owned()
        } else {
            cleaned
        };
        Self {
            enabled_by_default: ctx.bool("anonymiseByDefault"),
            method: read_setting_string_tolerant(ctx, "method").trim().to_owned(),
            rand_len: ctx.usize("randomisedLength").clamp(1, 64),
            consistent,
        }
    }

    fn anonymise_one(&self, orig_name: &str, ts_offset: u128) -> Option<String> {
        if !self.enabled_by_default || orig_name.is_empty() {
            return None;
        }
        let (spoiler, orig_stem, ext) = split_filename_parts(orig_name);
        let new_stem = match self.method.as_str() {
            "1" => self.consistent.clone(),
            "2" => {
                let base_ts_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                (base_ts_ms + ts_offset).to_string()
            }
            _ => {
                let mut candidate = random_filename_chars(self.rand_len);
                if candidate == orig_stem {
                    candidate = random_filename_chars(self.rand_len);
                }
                candidate
            }
        };
        let new_name = format!("{spoiler}{new_stem}{ext}");
        (new_name != orig_name).then_some(new_name)
    }
}

#[derive(Default)]
struct AnonRuntimeState {
    settings: AnonSettingsSnapshot,
    /// Maps original filename -> anonymized filename generated at upload-slot time so the
    /// subsequent message POST uses the exact same anonymized name.
    slot_renames: HashMap<String, VecDeque<(String, Instant)>>,
    slot_rename_order: VecDeque<String>,
    generated_names: HashSet<String>,
    generated_order: VecDeque<(String, Instant)>,
}

impl AnonRuntimeState {
    fn clear_cache(&mut self) {
        self.slot_renames.clear();
        self.slot_rename_order.clear();
        self.generated_names.clear();
        self.generated_order.clear();
    }

    fn prune(&mut self, now: Instant) {
        while let Some((name, ts)) = self.generated_order.front() {
            if now.saturating_duration_since(*ts) >= RECENT_UPLOAD_TTL
                || self.generated_order.len() > MAX_RECENT_UPLOAD_RENAMES
            {
                let old = name.clone();
                self.generated_order.pop_front();
                self.generated_names.remove(&old);
            } else {
                break;
            }
        }
        self.slot_renames.retain(|_, q| {
            while let Some((_, ts)) = q.front() {
                if now.saturating_duration_since(*ts) >= RECENT_UPLOAD_TTL {
                    q.pop_front();
                } else {
                    break;
                }
            }
            !q.is_empty()
        });
        self.slot_rename_order
            .retain(|k| self.slot_renames.contains_key(k));
    }

    fn remember_slot_rename(&mut self, orig: &str, anon: &str, now: Instant) {
        self.prune(now);
        if !self.slot_renames.contains_key(orig) {
            self.slot_rename_order.push_back(orig.to_owned());
            while self.slot_rename_order.len() > MAX_RECENT_UPLOAD_RENAMES {
                if let Some(old_key) = self.slot_rename_order.pop_front() {
                    self.slot_renames.remove(&old_key);
                }
            }
        }
        let q = self.slot_renames.entry(orig.to_owned()).or_default();
        if q.len() >= 8 {
            q.pop_front();
        }
        q.push_back((anon.to_owned(), now));
        self.generated_names.insert(anon.to_owned());
        self.generated_order.push_back((anon.to_owned(), now));
        while self.generated_order.len() > MAX_RECENT_UPLOAD_RENAMES {
            if let Some((old, _)) = self.generated_order.pop_front() {
                self.generated_names.remove(&old);
            }
        }
    }

    fn take_slot_rename(&mut self, orig: &str, now: Instant) -> Option<String> {
        self.prune(now);
        let q = self.slot_renames.get_mut(orig)?;
        let (anon, _) = q.pop_front()?;
        if q.is_empty() {
            self.slot_renames.remove(orig);
            self.slot_rename_order.retain(|k| k != orig);
        }
        Some(anon)
    }

    fn is_already_generated(&mut self, name: &str, now: Instant) -> bool {
        self.prune(now);
        self.generated_names.contains(name)
    }
}

static ANONYMISE_ACTIVE: AtomicBool = AtomicBool::new(false);
static UPLOAD_SLOT_SEQ: AtomicU64 = AtomicU64::new(0);
static ANON_STATE: LazyLock<Mutex<AnonRuntimeState>> = LazyLock::new(Mutex::default);

/// Returns whether `AnonymiseFileNames` is currently enabled.
pub fn is_anonymise_file_names_active() -> bool {
    ANONYMISE_ACTIVE.load(Ordering::Acquire)
}

/// Computes an anonymized upload-slot filename using the active `AnonymiseFileNames` settings
/// and records the `(orig -> anon)` pair so the follow-up message POST stays consistent.
pub fn anonymise_upload_filename(orig_name: &str) -> Option<String> {
    if !is_anonymise_file_names_active() || orig_name.is_empty() {
        return None;
    }
    let seq = UPLOAD_SLOT_SEQ.fetch_add(1, Ordering::Relaxed) as u128;
    let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let new_name = st.settings.anonymise_one(orig_name, seq)?;
    st.remember_slot_rename(orig_name, &new_name, Instant::now());
    Some(new_name)
}

#[cfg(test)]
pub(super) fn slot_rename_key_count_for_tests() -> usize {
    ANON_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .slot_renames
        .len()
}

#[cfg(test)]
pub(super) fn reset_anonymise_state_for_tests() {
    ANONYMISE_ACTIVE.store(false, Ordering::Release);
    let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    st.settings = AnonSettingsSnapshot::default();
    st.clear_cache();
}

impl NativePlugin for AnonymiseFileNames {
    fn spec(&self) -> &'static PluginSpec {
        &ANONYMISE_FILE_NAMES_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
            st.settings = AnonSettingsSnapshot::from_ctx(ctx);
            st.clear_cache();
        }
        ANONYMISE_ACTIVE.store(true, Ordering::Release);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
        st.settings = AnonSettingsSnapshot::from_ctx(ctx);
        st.clear_cache();
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        ANONYMISE_ACTIVE.store(false, Ordering::Release);
        {
            let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
            st.clear_cache();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let snap = AnonSettingsSnapshot::from_ctx(ctx);
        if !snap.enabled_by_default {
            return false;
        }
        let Some(attachments) = msg.get_mut("attachments").and_then(|v| v.as_array_mut()) else {
            return false;
        };
        if attachments.is_empty() {
            return false;
        }

        let now = Instant::now();
        let mut modified = false;
        for (idx, att) in attachments.iter_mut().enumerate() {
            let Some(obj) = att.as_object_mut() else {
                continue;
            };
            let Some(orig_name) = obj.get("filename").and_then(|v| v.as_str()).map(str::to_owned)
            else {
                continue;
            };
            if orig_name.is_empty() {
                continue;
            }
            let mapped = {
                let mut st = ANON_STATE.lock().unwrap_or_else(PoisonError::into_inner);
                if st.is_already_generated(&orig_name, now) {
                    continue;
                }
                st.take_slot_rename(&orig_name, now)
            };
            let new_name = match mapped {
                Some(n) => Some(n),
                None => snap.anonymise_one(&orig_name, idx as u128),
            };
            if let Some(new_name) = new_name {
                if new_name != orig_name {
                    obj.insert("filename".to_owned(), Value::String(new_name));
                    modified = true;
                }
            }
        }
        modified
    }
}

// ---------------------------------------------------------------------------
// 3. BetterUploadButton
// ---------------------------------------------------------------------------

pub(super) struct BetterUploadButton;

static BETTER_UPLOAD_BUTTON_SPEC: PluginSpec = PluginSpec {
    id: "betterUploadButton",
    name: "BetterUploadButton",
    description: "Upload with a single click, open menu with right click",
    authors: &["GibsonHF"],
    tags: &["Utility", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

impl NativePlugin for BetterUploadButton {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_UPLOAD_BUTTON_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --vc-better-upload-button: 1; }\n\
             [class*=\"attachButton\"]:hover { cursor: pointer; filter: brightness(1.1); }\n"
                .to_owned(),
        )
    }
}
