use std::sync::{Mutex, PoisonError};

use super::state::{
    apply_edit, decode_win_utf16_unit, ensure_settings_open_for_key_event, KeyEdit,
};
use super::*;

pub(crate) static INPUT_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn editing_utf8_select_all_paste_and_blur() {
    let _guard = INPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    blur();
    focus(InputField::PluginSearch, "");
    assert!(is_focused(InputField::PluginSearch));

    // Insert English + Russian UTF-8, strip macOS PUA function-key chars and control chars.
    let _ = apply_edit(KeyEdit::Insert("https://ex.io/\u{F700}тест\n".into()));
    assert_eq!(
        display_value(InputField::PluginSearch, ""),
        "https://ex.io/тест"
    );

    // Backspace pops one UTF-8 scalar cleanly.
    let _ = apply_edit(KeyEdit::Backspace { all: false });
    assert_eq!(
        display_value(InputField::PluginSearch, ""),
        "https://ex.io/тес"
    );

    // SelectAll + Paste replaces entire buffer and strips newlines for single-line fields.
    let _ = apply_edit(KeyEdit::SelectAll);
    assert!(is_select_all(InputField::PluginSearch));
    let _ = apply_edit(KeyEdit::Paste("https://raw.example/a.theme.css\r\n".into()));
    assert!(!is_select_all(InputField::PluginSearch));
    assert_eq!(
        display_value(InputField::PluginSearch, ""),
        "https://raw.example/a.theme.css"
    );

    // Copy returns buffer without clearing; Cut returns buffer and clears.
    assert_eq!(
        apply_edit(KeyEdit::Copy).as_deref(),
        Some("https://raw.example/a.theme.css")
    );
    assert_eq!(
        apply_edit(KeyEdit::Cut).as_deref(),
        Some("https://raw.example/a.theme.css")
    );
    assert_eq!(display_value(InputField::PluginSearch, ""), "");

    // Escape blurs while persisting plugin search query.
    let _ = apply_edit(KeyEdit::Insert("fakenitro".into()));
    let _ = apply_edit(KeyEdit::Escape);
    assert!(!has_any_focus());
    assert_eq!(plugin_search_query(), "fakenitro");

    // OnlineThemeUrl is multi-line: Paste & Submit preserve newlines.
    focus(InputField::OnlineThemeUrl, "https://a.css");
    let _ = apply_edit(KeyEdit::Submit);
    let _ = apply_edit(KeyEdit::Paste("https://b.css\r\nhttps://c.css".into()));
    assert_eq!(
        display_value(InputField::OnlineThemeUrl, ""),
        "https://a.css\nhttps://b.css\nhttps://c.css"
    );
    blur();

    // PluginSettingText isolates per-(plugin_id, setting_key) state.
    focus_plugin_setting("demo", "template", "{{NAME}}");
    assert!(is_plugin_setting_focused("demo", "template"));
    assert!(!is_plugin_setting_focused("demo", "other"));
    let _ = apply_edit(KeyEdit::Insert("!".into()));
    assert_eq!(display_plugin_setting("demo", "template", ""), "{{NAME}}!");
    assert_eq!(display_plugin_setting("demo", "other", "saved"), "saved");
    blur();
}

#[test]
fn length_cap_bounds_insert_and_paste_on_utf8_boundaries() {
    let _guard = INPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    blur();
    focus(InputField::CloudBackendUrl, "");

    // Paste 3x MAX_INPUT_BYTES of 3-byte UTF-8 chars (`€`) -> capped cleanly <= MAX_INPUT_BYTES.
    let huge_paste = "€".repeat(MAX_INPUT_BYTES);
    let _ = apply_edit(KeyEdit::Paste(huge_paste));
    let val = display_value(InputField::CloudBackendUrl, "");
    assert!(val.len() <= MAX_INPUT_BYTES);
    assert_eq!(val.len(), (MAX_INPUT_BYTES / 3) * 3);

    // Additional Insert at cap must not exceed MAX_INPUT_BYTES.
    let _ = apply_edit(KeyEdit::Insert("abcdef".into()));
    let val2 = display_value(InputField::CloudBackendUrl, "");
    assert!(val2.len() <= MAX_INPUT_BYTES);

    // SelectAll + Insert replaces buffer up to MAX_INPUT_BYTES cleanly.
    let _ = apply_edit(KeyEdit::SelectAll);
    let _ = apply_edit(KeyEdit::Insert("x".repeat(MAX_INPUT_BYTES + 500)));
    assert_eq!(
        display_value(InputField::CloudBackendUrl, "").len(),
        MAX_INPUT_BYTES
    );
    blur();
}

#[test]
fn auto_blurs_when_settings_is_closed() {
    let _guard = INPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    blur();
    crate::settings::set_open_for_tests(true);
    focus(InputField::FakeNitroHyperlinkText, "{{NAME}}");
    assert!(has_any_focus());
    assert!(ensure_settings_open_for_key_event());
    assert!(has_any_focus());

    // Simulate User Settings closing: key-event gate must auto-blur and pass event through.
    crate::settings::set_open_for_tests(false);
    assert!(!ensure_settings_open_for_key_event());
    assert!(!has_any_focus());
    assert!(!is_focused(InputField::FakeNitroHyperlinkText));
}

#[test]
fn win_utf16_decoder_handles_bmp_cyrillic_and_surrogate_pairs() {
    let mut pending = 0u16;
    assert_eq!(decode_win_utf16_unit('f' as u16, &mut pending), Some('f'));
    assert_eq!(decode_win_utf16_unit('п' as u16, &mut pending), Some('п'));
    assert_eq!(decode_win_utf16_unit('Ё' as u16, &mut pending), Some('Ё'));
    // UTF-16 surrogate pair for '🔥' (U+1F525 -> 0xD83D, 0xDD25)
    assert_eq!(decode_win_utf16_unit(0xD83D, &mut pending), None);
    assert_eq!(pending, 0xD83D);
    assert_eq!(decode_win_utf16_unit(0xDD25, &mut pending), Some('🔥'));
    assert_eq!(pending, 0);
    // Orphan low surrogate is ignored cleanly.
    assert_eq!(decode_win_utf16_unit(0xDD25, &mut pending), None);
    // Control chars still decode so caller can filter with `!c.is_control()`.
    assert_eq!(decode_win_utf16_unit(0x0008, &mut pending), Some('\u{0008}'));
}
