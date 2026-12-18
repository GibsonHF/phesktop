//! Shared cross-platform focus state, UTF-8 length bounds, sanitization, and key-edit reducer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

/// Maximum UTF-8 byte length accepted by any native Phencord text input (prevents OOM / huge `config.json`).
pub const MAX_INPUT_BYTES: usize = 16_384;

fn truncate_utf8_to_max(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
fn collect_sanitized_capped(src: &str, multiline: bool, strip_pua: bool, max_bytes: usize) -> String {
    if max_bytes == 0 || src.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(src.len().min(max_bytes));
    let mut chars = src.chars().peekable();
    while let Some(mut c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            c = '\n';
        }
        if strip_pua && ('\u{F700}'..='\u{F8FF}').contains(&c) {
            continue;
        }
        if c.is_control() && !(multiline && c == '\n') {
            continue;
        }
        if out.len() + c.len_utf8() > max_bytes {
            break;
        }
        out.push(c);
    }
    out
}

/// Decodes a Windows UTF-16 `WM_CHAR` / `WM_IME_CHAR` code unit stream (including surrogate pairs).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(super) fn decode_win_utf16_unit(unit: u16, pending_high: &mut u16) -> Option<char> {
    if (0xD800..=0xDBFF).contains(&unit) {
        *pending_high = unit;
        return None;
    }
    if (0xDC00..=0xDFFF).contains(&unit) {
        let hi = std::mem::take(pending_high);
        if (0xD800..=0xDBFF).contains(&hi) {
            return char::decode_utf16([hi, unit]).next().and_then(Result::ok);
        }
        return None;
    }
    *pending_high = 0;
    char::from_u32(u32::from(unit))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputField {
    PluginSearch,
    FakeNitroHyperlinkText,
    OnlineThemeUrl,
    CloudBackendUrl,
    PluginSettingText,
}

#[derive(Default)]
struct InputState {
    focused: Option<InputField>,
    buffer: String,
    select_all: bool,
    /// Active `(plugin_id, setting_key)` when `InputField::PluginSettingText` is focused.
    active_plugin_setting: Option<(String, String)>,
    /// Persisted live search query for the Plugins page filter bar.
    plugin_search_query: String,
}

static STATE: LazyLock<Mutex<InputState>> = LazyLock::new(|| Mutex::new(InputState::default()));
static HAS_FOCUS: AtomicBool = AtomicBool::new(false);

pub fn is_focused(field: InputField) -> bool {
    HAS_FOCUS.load(Ordering::Acquire)
        && STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .focused
            == Some(field)
}

pub fn has_any_focus() -> bool {
    HAS_FOCUS.load(Ordering::Acquire)
}

pub fn is_select_all(field: InputField) -> bool {
    let st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    st.focused == Some(field) && st.select_all
}

/// Focuses `field` with `initial` value so subsequent keystrokes edit it live.
pub fn focus(field: InputField, initial: &str) {
    super::ensure_ui_thread_hook();
    let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if st.focused == Some(field) && field != InputField::PluginSettingText {
        st.select_all = false;
        return;
    }
    st.focused = Some(field);
    st.buffer = if field == InputField::PluginSearch {
        truncate_utf8_to_max(&st.plugin_search_query, MAX_INPUT_BYTES)
    } else {
        truncate_utf8_to_max(initial, MAX_INPUT_BYTES)
    };
    if field != InputField::PluginSettingText {
        st.active_plugin_setting = None;
    }
    st.select_all = false;
    HAS_FOCUS.store(true, Ordering::Release);
}

pub fn focus_plugin_setting(plugin_id: &str, setting_key: &str, initial: &str) {
    super::ensure_ui_thread_hook();
    let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let target = (plugin_id.to_owned(), setting_key.to_owned());
    if st.focused == Some(InputField::PluginSettingText)
        && st.active_plugin_setting.as_ref() == Some(&target)
    {
        st.select_all = false;
        return;
    }
    st.focused = Some(InputField::PluginSettingText);
    st.active_plugin_setting = Some(target);
    st.buffer = truncate_utf8_to_max(initial, MAX_INPUT_BYTES);
    st.select_all = false;
    HAS_FOCUS.store(true, Ordering::Release);
}

pub fn is_plugin_setting_focused(plugin_id: &str, setting_key: &str) -> bool {
    if !HAS_FOCUS.load(Ordering::Acquire) {
        return false;
    }
    let st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    st.focused == Some(InputField::PluginSettingText)
        && st
            .active_plugin_setting
            .as_ref()
            .is_some_and(|(p, k)| p == plugin_id && k == setting_key)
}

#[cfg_attr(test, allow(dead_code))]
pub fn active_plugin_setting() -> Option<(String, String)> {
    STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .active_plugin_setting
        .clone()
}

pub fn display_plugin_setting(plugin_id: &str, setting_key: &str, saved: &str) -> String {
    let st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if st.focused == Some(InputField::PluginSettingText)
        && st
            .active_plugin_setting
            .as_ref()
            .is_some_and(|(p, k)| p == plugin_id && k == setting_key)
    {
        st.buffer.clone()
    } else {
        saved.to_owned()
    }
}

pub fn blur() {
    let had_focus = {
        let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let was_focused = st.focused.is_some();
        if st.focused == Some(InputField::PluginSearch) {
            st.plugin_search_query = st.buffer.clone();
        }
        st.focused = None;
        st.active_plugin_setting = None;
        st.select_all = false;
        HAS_FOCUS.store(false, Ordering::Release);
        was_focused
    };
    #[cfg(not(test))]
    if had_focus {
        crate::gpui::flush_pending_config_save();
    }
    #[cfg(test)]
    let _ = had_focus;
}

/// Ensures keyboard capture is only active while Phencord Settings is open.
/// If Settings is closed, automatically blurs any lingering focus and returns `false`.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(super) fn ensure_settings_open_for_key_event() -> bool {
    if !crate::settings::is_open() {
        if has_any_focus() {
            blur();
        }
        return false;
    }
    true
}

/// Returns the current display text for `field` (live buffer while focused, else `saved`).
pub fn display_value(field: InputField, saved: &str) -> String {
    let st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if st.focused == Some(field) {
        st.buffer.clone()
    } else if field == InputField::PluginSearch {
        st.plugin_search_query.clone()
    } else {
        saved.to_owned()
    }
}

pub fn plugin_search_query() -> String {
    let st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if st.focused == Some(InputField::PluginSearch) {
        st.buffer.clone()
    } else {
        st.plugin_search_query.clone()
    }
}

pub fn clear_field_if_focused(field: InputField, new_val: &str) {
    let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if st.focused == Some(field) {
        st.buffer = truncate_utf8_to_max(new_val, MAX_INPUT_BYTES);
        st.select_all = false;
    }
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Clone, Debug)]
pub(super) enum KeyEdit {
    Insert(String),
    Backspace { all: bool },
    SelectAll,
    Submit,
    Escape,
    Copy,
    Cut,
    Paste(String),
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(super) fn apply_edit(edit: KeyEdit) -> Option<String> {
    let (field, updated, submitted, copied) = {
        let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let field = st.focused?;
        let mut changed = false;
        let mut submitted = false;
        let mut copied: Option<String> = None;

        match edit {
            KeyEdit::Insert(text) => {
                let budget = if st.select_all {
                    MAX_INPUT_BYTES
                } else {
                    MAX_INPUT_BYTES.saturating_sub(st.buffer.len())
                };
                let clean = collect_sanitized_capped(&text, false, true, budget);
                if !clean.is_empty() {
                    if st.select_all {
                        st.buffer.clear();
                        st.select_all = false;
                    }
                    st.buffer.push_str(&clean);
                    changed = true;
                }
            }
            KeyEdit::Paste(text) => {
                let multiline = field == InputField::OnlineThemeUrl;
                let budget = if st.select_all {
                    MAX_INPUT_BYTES
                } else {
                    MAX_INPUT_BYTES.saturating_sub(st.buffer.len())
                };
                let clean = collect_sanitized_capped(&text, multiline, false, budget);
                if !clean.is_empty() {
                    if st.select_all {
                        st.buffer.clear();
                        st.select_all = false;
                    }
                    st.buffer.push_str(&clean);
                    changed = true;
                }
            }
            KeyEdit::Backspace { all } => {
                if all || st.select_all {
                    if !st.buffer.is_empty() || st.select_all {
                        st.buffer.clear();
                        st.select_all = false;
                        changed = true;
                    }
                } else if st.buffer.pop().is_some() {
                    changed = true;
                }
            }
            KeyEdit::SelectAll => {
                st.select_all = !st.buffer.is_empty();
            }
            KeyEdit::Copy => {
                copied = Some(st.buffer.clone());
            }
            KeyEdit::Cut => {
                copied = Some(st.buffer.clone());
                if !st.buffer.is_empty() {
                    st.buffer.clear();
                    st.select_all = false;
                    changed = true;
                }
            }
            KeyEdit::Submit => {
                if field == InputField::OnlineThemeUrl {
                    if st.select_all {
                        st.buffer.clear();
                        st.select_all = false;
                        changed = true;
                    }
                    if st.buffer.len() < MAX_INPUT_BYTES {
                        st.buffer.push('\n');
                        changed = true;
                    }
                } else {
                    submitted = true;
                    if field == InputField::PluginSearch {
                        st.plugin_search_query = st.buffer.clone();
                    }
                    st.focused = None;
                    st.select_all = false;
                    HAS_FOCUS.store(false, Ordering::Release);
                }
            }
            KeyEdit::Escape => {
                if field == InputField::PluginSearch {
                    st.plugin_search_query = st.buffer.clone();
                }
                st.focused = None;
                st.active_plugin_setting = None;
                st.select_all = false;
                HAS_FOCUS.store(false, Ordering::Release);
            }
        }

        if field == InputField::PluginSearch && changed {
            st.plugin_search_query = st.buffer.clone();
        }
        let val = if changed || submitted {
            Some(st.buffer.clone())
        } else {
            None
        };
        (field, val, submitted, copied)
    };

    #[cfg(not(test))]
    {
        if let Some(val) = updated {
            crate::gpui::on_native_input_changed(field, &val, submitted);
        }
        if submitted {
            let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
            if st.focused.is_none() {
                st.active_plugin_setting = None;
            }
        } else if !has_any_focus() {
            // Escape blurred the input: flush any pending debounced config save cleanly.
            crate::gpui::flush_pending_config_save();
        }
        crate::settings::refresh_cached_ui();
    }
    #[cfg(test)]
    {
        if submitted {
            let mut st = STATE.lock().unwrap_or_else(PoisonError::into_inner);
            if st.focused.is_none() {
                st.active_plugin_setting = None;
            }
        }
        let _ = (field, updated);
    }
    copied
}
