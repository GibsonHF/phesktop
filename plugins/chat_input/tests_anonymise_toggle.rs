use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugins::api::{NativePlugin, PluginContext, Ui, UiAction};

use super::anonymise_files::{
    anonymise_upload_filename, note_upload_spawn, reset_anonymise_state_for_tests, toggle_button,
    upload_is_anonymised, AnonymiseFileNames, TOGGLE_UPLOAD,
};

struct AnonResetGuard;
impl Drop for AnonResetGuard {
    fn drop(&mut self) {
        reset_anonymise_state_for_tests();
    }
}

fn config(by_default: bool) -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "anonymiseFileNames",
        "anonymiseByDefault",
        Value::Bool(by_default),
    );
    cfg
}

fn slot(name: &str, upload_id: u64) -> Option<String> {
    note_upload_spawn(upload_id, name);
    anonymise_upload_filename(name)
}

fn toggle(ctx: &PluginContext<'_>, upload_id: u64) {
    AnonymiseFileNames.on_ui_action(UiAction::new(TOGGLE_UPLOAD, upload_id), ctx);
}

fn post(ctx: &PluginContext<'_>, attachments: Value) -> Vec<String> {
    let mut msg = json!({ "content": "", "attachments": attachments });
    AnonymiseFileNames.on_outgoing_message(&mut msg, ctx);
    msg["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["filename"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn upload_choice_follows_the_default_until_toggled() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    for by_default in [true, false] {
        reset_anonymise_state_for_tests();
        let cfg = config(by_default);
        let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
        AnonymiseFileNames.on_enable(&ctx);

        assert_eq!(upload_is_anonymised(7), by_default);
        toggle(&ctx, 7);
        assert_eq!(upload_is_anonymised(7), !by_default);
        assert_eq!(upload_is_anonymised(8), by_default);
        toggle(&ctx, 7);
        assert_eq!(upload_is_anonymised(7), by_default);
    }
}

#[test]
fn removed_upload_leaves_no_choice_on_a_later_upload() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let cfg = config(true);
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);
    toggle(&ctx, 1);

    let anon = slot("photo.png", 2).expect("renamed");
    let sent = post(
        &ctx,
        json!([{ "filename": "photo.png", "uploaded_filename": format!("a/{anon}") }]),
    );
    assert_eq!(sent, [anon]);
}

#[test]
fn send_still_renames_an_upload_the_slot_hook_missed() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let cfg = config(true);
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);

    let sent = post(
        &ctx,
        json!([{ "filename": "photo.png", "uploaded_filename": "a/photo.png" }]),
    );
    assert_ne!(sent, ["photo.png"]);
}

#[test]
fn toggled_off_after_the_slot_sends_the_original_name() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let cfg = config(true);
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);

    let anon = slot("photo.png", 1).expect("renamed");
    toggle(&ctx, 1);
    let attachments =
        json!([{ "filename": "photo.png", "uploaded_filename": format!("a/{anon}") }]);
    assert_eq!(post(&ctx, attachments.clone()), ["photo.png"]);
    assert_eq!(post(&ctx, attachments), ["photo.png"]);
}

#[test]
fn upload_stored_under_its_real_name_never_shows_anonymous() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let cfg = config(false);
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);

    assert_eq!(slot("photo.png", 1), None);
    toggle(&ctx, 1);
    assert!(!upload_is_anonymised(1));
    let attachments = json!([{ "filename": "photo.png", "uploaded_filename": "a/photo.png" }]);
    assert_eq!(post(&ctx, attachments), ["photo.png"]);
}

#[test]
fn toggle_before_the_slot_names_the_upload_in_storage_and_message() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let cfg = config(false);
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);

    toggle(&ctx, 3);
    let anon = slot("photo.png", 3).expect("renamed");
    let attachments =
        json!([{ "filename": "photo.png", "uploaded_filename": format!("a/{anon}") }]);
    assert_eq!(post(&ctx, attachments), [anon]);
}

#[test]
fn same_named_uploads_toggled_after_the_slot_stay_apart() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _reset = AnonResetGuard;
    let cfg = config(true);
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);

    let second = slot("photo.png", 2).expect("renamed");
    let first = slot("photo.png", 1).expect("renamed");
    toggle(&ctx, 2);
    let sent = post(
        &ctx,
        json!([
            { "filename": "photo.png", "uploaded_filename": format!("a/{first}") },
            { "filename": "photo.png", "uploaded_filename": format!("b/{second}") },
        ]),
    );
    assert_eq!(sent, [first.as_str(), "photo.png"]);
}

#[test]
fn toggle_button_matches_the_vencord_tooltips() {
    for (anonymise, expected) in [
        (true, "Using anonymous file name"),
        (false, "Using normal file name"),
    ] {
        let Ui::IconButton {
            tooltip, action, ..
        } = toggle_button(9, anonymise)
        else {
            panic!("not an icon button");
        };
        assert_eq!(tooltip, expected);
        assert_eq!(action, UiAction::new(TOGGLE_UPLOAD, 9));
    }
}
