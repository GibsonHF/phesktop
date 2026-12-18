//! Unit tests for `AnonymiseFileNames` upload-slot + forum-post consistency and
//! `CopyFileContents` UI tap + `fetch_attachment` -> `copy_text` + `toast` flow.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::actions::tests_store::StoreActionsTestGuard;
use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, Ui, UiAction};
use crate::plugins::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};

use super::attachments::{
    anonymise_upload_filename, is_anonymise_file_names_active, reset_anonymise_state_for_tests,
    slot_rename_key_count_for_tests, AnonymiseFileNames,
};
use super::copy_file_contents::{
    decode_copyable_text, match_attachment_for_row, CopyFileContents, ACTION_COPY_FILE_BASE,
    MAX_COPY_FILE_BYTES,
};

struct AnonResetGuard;
impl Drop for AnonResetGuard {
    fn drop(&mut self) {
        reset_anonymise_state_for_tests();
    }
}

#[test]
fn anonymise_upload_slot_renames_and_matches_outgoing_and_forum_posts() {
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let plugin = AnonymiseFileNames;

    // Disabled plugin never renames upload slots.
    assert!(!is_anonymise_file_names_active());
    assert_eq!(anonymise_upload_filename("secret_report.pdf"), None);

    // Random method: preserves SPOILER_ + extension and keeps upload slot == message POST name.
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("anonymiseFileNames", "anonymiseByDefault", Value::Bool(true));
    cfg.set_plugin_setting("anonymiseFileNames", "method", Value::String("0".to_owned()));
    cfg.set_plugin_setting("anonymiseFileNames", "randomisedLength", json!(9.0));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    assert!(is_anonymise_file_names_active());

    let slot_name = anonymise_upload_filename("SPOILER_private_photo.png").expect("renamed");
    assert!(slot_name.starts_with("SPOILER_"));
    assert!(slot_name.ends_with(".png"));
    assert_ne!(slot_name, "SPOILER_private_photo.png");
    let stem = slot_name
        .strip_prefix("SPOILER_")
        .unwrap()
        .strip_suffix(".png")
        .unwrap();
    assert_eq!(stem.len(), 9);

    // Subsequent outgoing message POST with the same original filename reuses the exact slot name.
    let mut msg = json!({
        "content": "hi",
        "attachments": [{ "id": "0", "filename": "SPOILER_private_photo.png" }]
    });
    assert!(plugin.on_outgoing_message(&mut msg, &ctx));
    assert_eq!(msg["attachments"][0]["filename"], slot_name);

    // Already-anonymized filename from upload slot is NOT double-randomized if passed directly.
    let mut already = json!({
        "content": "hi",
        "attachments": [{ "id": "0", "filename": slot_name }]
    });
    assert!(!plugin.on_outgoing_message(&mut already, &ctx));
    assert_eq!(already["attachments"][0]["filename"], slot_name);

    // Consistent method sanitizes traversal/separators and updates via on_settings_changed.
    cfg.set_plugin_setting("anonymiseFileNames", "method", Value::String("1".to_owned()));
    cfg.set_plugin_setting(
        "anonymiseFileNames",
        "consistent",
        Value::String("../clean/name".to_owned()),
    );
    let ctx2 = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_settings_changed(&ctx2);
    assert_eq!(
        anonymise_upload_filename("notes.txt").as_deref(),
        Some("cleanname.txt")
    );

    // Trailing spaces and dots exposed after stripping `/` and `..` are trimmed cleanly.
    cfg.set_plugin_setting(
        "anonymiseFileNames",
        "consistent",
        Value::String("foo/ ".to_owned()),
    );
    plugin.on_settings_changed(&PluginContext::new(plugin.spec(), &cfg));
    assert_eq!(
        anonymise_upload_filename("notes.txt").as_deref(),
        Some("foo.txt")
    );
    cfg.set_plugin_setting(
        "anonymiseFileNames",
        "consistent",
        Value::String(".. .".to_owned()),
    );
    plugin.on_settings_changed(&PluginContext::new(plugin.spec(), &cfg));
    assert_eq!(
        anonymise_upload_filename("notes.txt").as_deref(),
        Some("image.txt")
    );

    // Total unique keys in `slot_renames` remain bounded at 64 within TTL.
    for i in 0..80 {
        let _ = anonymise_upload_filename(&format!("file_{i}.txt"));
    }
    assert!(slot_rename_key_count_for_tests() <= 64);

    // anonymiseByDefault=false turns upload-slot rename into a no-op.
    cfg.set_plugin_setting("anonymiseFileNames", "anonymiseByDefault", Value::Bool(false));
    let ctx3 = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_settings_changed(&ctx3);
    assert_eq!(anonymise_upload_filename("notes.txt"), None);

    plugin.on_disable(&ctx3);
    assert!(!is_anonymise_file_names_active());
}

#[test]
fn forum_post_dispatch_runs_outgoing_plugins_on_nested_message() {
    let _env = TestEnvGuard::acquire();
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;

    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.fake_nitro.enabled = false;
    crate::fakenitro::apply_config(&cfg.fake_nitro);
    cfg.plugins.insert("anonymiseFileNames".to_owned(), true);
    cfg.set_plugin_setting("anonymiseFileNames", "method", Value::String("1".to_owned()));
    cfg.set_plugin_setting(
        "anonymiseFileNames",
        "consistent",
        Value::String("anon".to_owned()),
    );
    cfg.plugins.insert("unindent".to_owned(), true);
    crate::plugins::init_at_boot(&cfg);

    let payload = json!({
        "name": "Forum Thread Title",
        "applied_tags": ["1"],
        "message": {
            "content": "```rs\n    fn main() {}\n```",
            "attachments": [{ "id": "0", "filename": "secret.rs" }]
        }
    });
    let raw = serde_json::to_vec(&payload).unwrap();
    let rewritten = crate::plugin_bus::dispatch_forum_post_json(&raw).expect("forum post rewritten");
    let out: Value = serde_json::from_slice(&rewritten).unwrap();
    assert_eq!(out["name"], "Forum Thread Title");
    assert_eq!(out["applied_tags"], json!(["1"]));
    assert_eq!(out["message"]["content"], "```rs\nfn main() {}\n```");
    assert_eq!(out["message"]["attachments"][0]["filename"], "anon.rs");

    // Disable `anonymiseFileNames` while still holding `_det` so `TestEnvGuard::drop` has no race.
    cfg.plugins.insert("anonymiseFileNames".to_owned(), false);
    crate::plugins::apply_config(&cfg);
}

#[test]
fn copy_file_contents_button_fetches_validates_utf8_copies_and_toasts() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_fetch_intercept();
    g.set_plugin_active("copyFileContents", true);

    let plugin = CopyFileContents::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    assert!(!plugin.spec().capabilities.contains(HookCaps::DYNAMIC_THEME));
    assert!(plugin.dynamic_css(&ctx).is_none());

    // Binary image attachment is ignored; text attachment is cached.
    let mut img_only = json!({
        "id": "140000000000000010",
        "attachments": [{
            "id": "150000000000000010",
            "filename": "photo.png",
            "content_type": "image/png",
            "size": 1200,
            "url": "https://cdn.discordapp.com/attachments/1/10/photo.png"
        }]
    });
    assert!(!plugin.on_incoming_message(&mut img_only, &ctx));
    assert!(plugin.cached_attachments(140000000000000010).is_none());

    let mut text_msg = json!({
        "id": "140000000000000011",
        "attachments": [
            {
                "id": "150000000000000011",
                "filename": "notes.txt",
                "content_type": "text/plain; charset=utf-8",
                "size": 64,
                "url": "https://cdn.discordapp.com/attachments/130000000000000002/150000000000000011/notes.txt"
            },
            {
                "id": "150000000000000012",
                "filename": "huge.log",
                "content_type": "text/plain",
                "size": (MAX_COPY_FILE_BYTES as u64) + 10,
                "url": "https://cdn.discordapp.com/attachments/130000000000000002/150000000000000012/huge.log"
            }
        ]
    });
    assert!(!plugin.on_incoming_message(&mut text_msg, &ctx));
    let cached = plugin.cached_attachments(140000000000000011).unwrap();
    assert_eq!(cached.len(), 2);
    assert_eq!(
        match_attachment_for_row(&cached, Some("chat-row-150000000000000012")).map(|(i, _)| i),
        Some(1)
    );
    assert_eq!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000011-0")).map(|(i, _)| i),
        Some(0)
    );
    // Phoenix `.ktext-<idx>.1` (controls bar) matches while `.ktext-<idx>.0` (preview body),
    // `.kembed-` rows, and `.r<N>` inline link rows are rejected cleanly.
    assert_eq!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000011.3.0.0.0.0.ktext-0.1"))
            .map(|(i, _)| i),
        Some(0)
    );
    assert_eq!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000011.3.0.0.0.0.ktext-1.1"))
            .map(|(i, _)| i),
        Some(1)
    );
    assert!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000011.3.0.0.0.0.ktext-0.0"))
            .is_none()
    );
    assert!(
        match_attachment_for_row(
            &cached,
            Some("chat-row-140000000000000011.2.0.0.kembed-0.1.0.r3")
        )
        .is_none()
    );
    assert!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000011.1.0.0.0.r1")).is_none()
    );

    let btn = plugin
        .copy_button_for(140000000000000011, Some("chat-row-140000000000000011-0"))
        .expect("copy button");
    assert!(matches!(
        btn,
        Ui::IconButton {
            icon: "Copy",
            action: UiAction {
                key: ACTION_COPY_FILE_BASE,
                arg: 140000000000000011,
                ..
            },
            ..
        }
    ));

    // Clicking fetches via Discord's signed-URL downloader, copies UTF-8 text, and toasts success.
    crate::actions::with_plugin_scope("copyFileContents", || {
        plugin.on_ui_action(
            UiAction::new(ACTION_COPY_FILE_BASE, 140000000000000011),
            &ctx,
        );
    });
    g.drain();
    let fetches = g.take_fetch_calls();
    assert_eq!(fetches.len(), 1);
    assert!(fetches[0].0.ends_with("/notes.txt"));

    // Deliver Discord's FetchedMedia header string (which is MIME content_type, not filename):
    // toast must still display the cached attachment filename (`notes.txt`), never the MIME type.
    g.deliver_fetch(
        fetches[0].1,
        Ok((
            "text/plain; charset=utf-8".to_owned(),
            b"Lab text file\nsecond line\n".to_vec(),
        )),
    );
    g.drain();
    let actions = g.take_action_calls();
    assert!(actions
        .iter()
        .any(|(k, v)| k == "copy_text" && v == "Lab text file\nsecond line\n"));
    assert!(actions
        .iter()
        .any(|(k, v)| k == "toast" && v.contains("Copied notes.txt") && !v.contains("text/plain")));

    // Oversized attachment is rejected before issuing any network fetch.
    crate::actions::with_plugin_scope("copyFileContents", || {
        plugin.on_ui_action(
            UiAction::new(ACTION_COPY_FILE_BASE + 1, 140000000000000011),
            &ctx,
        );
    });
    g.drain();
    assert!(g.take_fetch_calls().is_empty());
    let oversize_toasts = g.take_action_calls();
    assert!(oversize_toasts
        .iter()
        .any(|(k, v)| k == "toast" && v.contains("too large")));

    // Size cap and invalid UTF-8 decoding helpers fail closed.
    assert!(decode_copyable_text(vec![b'a'; MAX_COPY_FILE_BYTES + 1]).is_err());
    assert!(decode_copyable_text(vec![0xff, 0xfe, 0xfd]).is_err());

    // Disabling clears cache cleanly.
    plugin.on_disable(&ctx);
    assert!(plugin.cached_attachments(140000000000000011).is_none());
}

#[test]
fn copy_file_contents_hardens_urls_row_matching_and_omitted_size() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_fetch_intercept();
    g.set_plugin_active("copyFileContents", true);

    let plugin = CopyFileContents::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // 1. Non-Discord HTTPS attachment URLs are rejected at parse time (never cached).
    let mut non_discord = json!({
        "id": "140000000000000021",
        "attachments": [{
            "id": "150000000000000021",
            "filename": "evil.txt",
            "content_type": "text/plain",
            "size": 16,
            "url": "https://evil.example.com/attachments/1/2/evil.txt"
        }]
    });
    assert!(!plugin.on_incoming_message(&mut non_discord, &ctx));
    assert!(plugin.cached_attachments(140000000000000021).is_none());

    // 2. Omitted `"size"` is stored as `None` and rejected before issuing a network fetch.
    let mut missing_size = json!({
        "id": "140000000000000022",
        "attachments": [{
            "id": "150000000000000022",
            "filename": "nosize.txt",
            "content_type": "text/plain",
            "url": "https://cdn.discordapp.com/attachments/130000000000000002/150000000000000022/nosize.txt"
        }]
    });
    assert!(!plugin.on_incoming_message(&mut missing_size, &ctx));
    let cached = plugin.cached_attachments(140000000000000022).expect("cached");
    assert_eq!(cached[0].size, None);

    // 3. Unrecognized `chat-row-*` IDs, `None`, and non-matching `.ktext-<idx>.1` return `None`.
    assert!(match_attachment_for_row(&cached, None).is_none());
    assert!(match_attachment_for_row(&cached, Some("chat-row-140000000000000022")).is_none());
    assert!(match_attachment_for_row(&cached, Some("chat-row-140000000000000022.2.0")).is_none());
    assert!(match_attachment_for_row(&cached, Some("chat-row-unrelated-0")).is_none());
    assert!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000022.3.0.0.ktext-5.1"))
            .is_none()
    );
    assert!(
        match_attachment_for_row(&cached, Some("chat-row-140000000000000022.3.0.0.ktext-0.1"))
            .is_some()
    );

    crate::actions::with_plugin_scope("copyFileContents", || {
        plugin.on_ui_action(
            UiAction::new(ACTION_COPY_FILE_BASE, 140000000000000022),
            &ctx,
        );
    });
    g.drain();
    assert!(
        g.take_fetch_calls().is_empty(),
        "omitted size must not trigger unbounded fetch_attachment"
    );
    let toasts = g.take_action_calls();
    assert!(toasts
        .iter()
        .any(|(k, v)| k == "toast" && v.contains("unknown size")));
}
