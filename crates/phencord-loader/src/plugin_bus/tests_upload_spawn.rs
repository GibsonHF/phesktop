use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugins::api::{NativePlugin, PluginContext, Ui, UiAction};
use crate::plugins::chat_input::anonymise_test_support::{
    reset_anonymise_state_for_tests, toggle_button, AnonymiseFileNames,
};
use crate::plugins::chat_input::anonymise_upload_filename;

use super::{note_upload, UPLOAD_ID_OFF};

const ID_OFF: usize = 0x400;
const FILENAME_OFF: usize = 0x1e8;

#[test]
fn toggle_slot_and_send_agree_on_the_upload() {
    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    reset_anonymise_state_for_tests();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("anonymiseFileNames", "anonymiseByDefault", Value::Bool(true));
    let ctx = PluginContext::new(AnonymiseFileNames.spec(), &cfg);
    AnonymiseFileNames.on_enable(&ctx);

    let name = "photo.png";
    let mut upload = [0u64; 0x418 / 8];
    upload[FILENAME_OFF / 8] = name.len() as u64;
    upload[FILENAME_OFF / 8 + 1] = name.as_ptr() as u64;
    upload[FILENAME_OFF / 8 + 2] = name.len() as u64;
    upload[ID_OFF / 8] = 41;
    UPLOAD_ID_OFF.store(ID_OFF, std::sync::atomic::Ordering::Release);
    crate::plugin_bus::message_gates::set_filename_off_for_tests(FILENAME_OFF);

    unsafe { note_upload(upload.as_ptr().cast()) };
    let anon = anonymise_upload_filename(name).expect("renamed");
    let Ui::IconButton { action, .. } = toggle_button(41, true) else {
        panic!("not an icon button");
    };
    AnonymiseFileNames.on_ui_action(UiAction::new(action.key, action.arg), &ctx);
    let mut msg = json!({
        "attachments": [{ "filename": name, "uploaded_filename": format!("a/{anon}") }]
    });
    AnonymiseFileNames.on_outgoing_message(&mut msg, &ctx);
    assert_eq!(msg["attachments"][0]["filename"], name);

    UPLOAD_ID_OFF.store(0, std::sync::atomic::Ordering::Release);
    crate::plugin_bus::message_gates::set_filename_off_for_tests(0);
    reset_anonymise_state_for_tests();
}
