//! Cloud Integrations & Settings Sync tab renderer.

use phencord_common::PhencordConfig;

use crate::native_input::InputField;

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::style::{BtnSize, BtnVariant};

pub(super) fn render_cloud_page(b: &Builder, mut root: RawDiv, cfg: &PhencordConfig) -> RawDiv {
    let ic = b.sym.icons.as_ref();
    let cloud_on = cfg.cloud.enabled;

    let mut intro = b.v_stack(6.0);
    intro = b.push_div(intro, b.major_heading("Cloud Integrations"));
    intro = b.push_div(
        intro,
        b.body_text("Phencord supports self-hosted cloud sync to keep your settings synchronized across devices. Point Backend URL to your own JSON sync endpoint."),
    );
    root = b.push_div(root, intro);

    root = b.push_div(
        root,
        b.switch_row(
            "pc-cld-enable",
            "Enable Cloud Integrations",
            "This will request authorisation if you have not yet set up cloud integrations",
            cloud_on,
            Action::ToggleCloudEnabled,
        ),
    );

    // Backend URL native in-Discord text input + full-width blurple Reauthorise button (1-to-1 with Vencord)
    let mut backend_sec = b.v_stack(8.0);
    backend_sec = b.push_div(backend_sec, b.section_heading("Backend URL"));
    backend_sec = b.push_div(
        backend_sec,
        b.body_text("Which backend to use when using cloud integrations"),
    );
    backend_sec = b.push_div(
        backend_sec,
        b.text_input(
            InputField::CloudBackendUrl,
            cfg.cloud.backend_url.trim(),
            "https://your-sync-server.example/settings",
        ),
    );
    let mut reauth_wrap = b.v_stack(0.0);
    if !cloud_on {
        reauth_wrap = b.style_div(reauth_wrap, |s| {
            s.opacity(0.5);
        });
    }
    reauth_wrap = b.push_button(
        reauth_wrap,
        b.button_with_icon(
            "pc-cld-reauth",
            "Reauthorise",
            ic.map(|i| i.retry),
            BtnVariant::Primary,
            BtnSize::Md,
            Action::CloudReauthorise,
        ),
    );
    backend_sec = b.push_div(backend_sec, reauth_wrap);
    root = b.push_div(root, backend_sec);

    root = b.push_div(root, b.divider());

    // Settings Sync section (dimmed when Cloud Integrations is OFF, 1-to-1 with Vencord Cloud!)
    let mut sync_sec = b.v_stack(12.0);
    sync_sec = b.push_div(sync_sec, b.major_heading("Settings Sync"));

    let mut sync_controls = b.v_stack(12.0);
    if !cloud_on {
        sync_controls = b.style_div(sync_controls, |s| {
            s.opacity(0.5);
        });
    }
    sync_controls = b.push_div(
        sync_controls,
        b.switch_row(
            "pc-cld-sync",
            "Enable Settings Sync",
            "Save your Phencord settings to the cloud so you can easily keep them the same on all your devices",
            cfg.cloud.sync_enabled,
            Action::ToggleCloudSync,
        ),
    );

    // Sync Rules for This Device + native Mana::Select
    let mut rules_sec = b.v_stack(6.0);
    rules_sec = b.push_div(rules_sec, b.section_heading("Sync Rules for This Device"));
    rules_sec = b.push_div(
        rules_sec,
        b.body_text("Choose how settings sync should behave on this device"),
    );
    let sync_opts = vec![
        (
            "both".to_owned(),
            "Two-way sync (changes go both directions)".to_owned(),
        ),
        (
            "push".to_owned(),
            "Upload only (push from this device)".to_owned(),
        ),
        (
            "pull".to_owned(),
            "Download only (pull to this device)".to_owned(),
        ),
    ];
    let sync_dir = match cfg.cloud.sync_direction.as_str() {
        "push" => "push",
        "pull" => "pull",
        _ => "both",
    };
    if let Some(sel) = b.native_select(
        "pc-cld-sync-dir",
        "Two-way sync (changes go both directions)",
        sync_dir,
        &sync_opts,
        Action::SelectCloudSyncDirection,
    ) {
        rules_sec = b.push_div(rules_sec, sel);
    }
    sync_controls = b.push_div(sync_controls, rules_sec);

    let mut sync_btns = b.h_row(12.0, false, false);
    sync_btns = b.push_div(
        sync_btns,
        b.button_slot_icon(
            "pc-cld-up",
            "Upload Settings",
            ic.map(|i| i.cloud_upload),
            BtnVariant::Active,
            BtnSize::Md,
            Action::CloudUpload,
            0.5,
        ),
    );
    sync_btns = b.push_div(
        sync_btns,
        b.button_slot_icon(
            "pc-cld-down",
            "Download Settings",
            ic.map(|i| i.cloud_download),
            BtnVariant::CriticalPrimary,
            BtnSize::Md,
            Action::CloudDownload,
            0.5,
        ),
    );
    sync_controls = b.push_div(sync_controls, sync_btns);
    sync_sec = b.push_div(sync_sec, sync_controls);
    root = b.push_div(root, sync_sec);

    root = b.push_div(root, b.divider());

    // Reset Cloud Data section
    let mut reset_sec = b.v_stack(10.0);
    reset_sec = b.push_div(reset_sec, b.section_heading("Reset Cloud Data"));
    let mut reset_row = b.h_row(12.0, false, true);
    reset_row = b.push_button(
        reset_row,
        b.button(
            "pc-cld-reset",
            "Clear Cloud Settings",
            BtnVariant::CriticalPrimary,
            BtnSize::Md,
            Action::CloudReset,
        ),
    );
    reset_sec = b.push_div(reset_sec, reset_row);
    root = b.push_div(root, reset_sec);

    root
}
