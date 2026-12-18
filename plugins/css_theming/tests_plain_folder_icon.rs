//! Unit tests for `PlainFolderIcon` UI-tap rendering, folder colour decoding, and ancestor gating.

use std::sync::{Mutex, PoisonError};

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, Ui, UiColor};
use crate::ui_tap::{
    with_test_ui_node, with_test_ui_node_failing_push, TestNodeSpec, TestPathEntry,
};

use super::code_and_folders::{plain_folder_icon_ui, PlainFolderIconPlugin, BLOB_MASK_TARGET};
use super::folder_colors;

static FOLDER_TEST_LOCK: Mutex<()> = Mutex::new(());

fn pb_varint(mut n: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n != 0 {
            out.push(byte | 0x80);
        } else {
            out.push(byte);
            break;
        }
    }
}

fn pb_var(field: u64, n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    pb_varint(field << 3, &mut out);
    pb_varint(n, &mut out);
    out
}

fn pb_len(field: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    pb_varint((field << 3) | 2, &mut out);
    pb_varint(body.len() as u64, &mut out);
    out.extend_from_slice(body);
    out
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn encode_preloaded_folders(folders: &[(Option<u64>, Option<&str>, Option<u32>)]) -> String {
    let mut folders_msg = Vec::new();
    for &(fid, name, color) in folders {
        let mut entry = pb_len(1, &120_000_000_000_000_001u64.to_le_bytes());
        if let Some(id) = fid {
            entry.extend_from_slice(&pb_len(2, &pb_var(1, id)));
        }
        if let Some(label) = name {
            entry.extend_from_slice(&pb_len(3, &pb_len(1, label.as_bytes())));
        }
        if let Some(rgb) = color {
            entry.extend_from_slice(&pb_len(4, &pb_var(1, u64::from(rgb))));
        }
        folders_msg.extend_from_slice(&pb_len(1, &entry));
    }
    let mut root = pb_len(1, &pb_var(1, 20));
    root.extend_from_slice(&pb_len(14, &folders_msg));
    encode_base64(&root)
}

#[test]
fn plain_folder_icon_spec_uses_ui_tap_and_gateway_without_restart() {
    let plugin = PlainFolderIconPlugin;
    let spec = plugin.spec();
    assert!(!spec.requires_restart);
    assert!(spec.capabilities.contains(HookCaps::UI));
    assert!(spec.capabilities.contains(HookCaps::GATEWAY));
    assert_eq!(plugin.ui_targets(), &[BLOB_MASK_TARGET]);
}

#[test]
fn plain_folder_icon_builds_non_interactive_folder_icon_with_optional_tint() {
    assert_eq!(
        plain_folder_icon_ui(None),
        Ui::Icon {
            icon: "Folder",
            size: 24.0,
            color: Some(UiColor::Normal),
        }
    );
    assert_eq!(
        plain_folder_icon_ui(Some(0)),
        Ui::Icon {
            icon: "Folder",
            size: 24.0,
            color: Some(UiColor::Normal),
        }
    );
    assert_eq!(
        plain_folder_icon_ui(Some(0x57f287)),
        Ui::Icon {
            icon: "Folder",
            size: 24.0,
            color: Some(UiColor::Rgb(0x57f287)),
        }
    );
}

#[test]
fn plain_folder_icon_replaces_closed_mini_grid_preserves_bg_and_skips_non_folders_and_expanded() {
    let _guard = FOLDER_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    folder_colors::clear_folder_colors();

    let plugin = PlainFolderIconPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Feed `READY` `user_settings_proto` with folder #777 tinted `0x57F287`.
    let proto = encode_preloaded_folders(&[
        (None, None, None),
        (Some(777), Some("Lab Folder"), Some(0x57f287)),
    ]);
    plugin.on_gateway_event("READY", &json!({ "user_settings_proto": proto }), &ctx);

    // Closed folder (`child_count = 3`: child 0 rounded tile bg + 2 mini-guild icons) keeps
    // child 0 intact, drops both mini-guild tiles, and pushes the tinted `Folder` icon.
    let closed = with_test_ui_node(
        &TestNodeSpec {
            target: BLOB_MASK_TARGET,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: None,
            own_path: &[],
            around_path: &[
                TestPathEntry::NamedInt("folder", 777),
                TestPathEntry::Name("mana_gpui::components::blob_mask::BlobMask"),
            ],
            child_count: 3,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert!(!closed.hidden);
    assert_eq!(closed.child_count, 2, "must preserve child 0 bg + push 1 folder icon");
    assert_eq!(closed.pushed_ui, vec![(3, plain_folder_icon_ui(Some(0x57f287)))]);

    // Non-folder `BlobMask` (standalone guild icon with 3 children) must stay completely untouched.
    let guild = with_test_ui_node(
        &TestNodeSpec {
            target: BLOB_MASK_TARGET,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x5865f2),
            own_path: &[],
            around_path: &[
                TestPathEntry::NamedInt("guild", 100),
                TestPathEntry::Name("mana_gpui::components::blob_mask::BlobMask"),
            ],
            child_count: 3,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert!(!guild.hidden);
    assert_eq!(guild.click_listeners, 0);
    assert_eq!(guild.child_count, 3, "non-folder tile children must be preserved");
    assert!(guild.pushed_ui.is_empty(), "must not push folder icon onto guild tile");

    // Expanded folder (`child_count == 1`, Discord's native open-folder SVG) stays untouched.
    let expanded = with_test_ui_node(
        &TestNodeSpec {
            target: BLOB_MASK_TARGET,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x57f287),
            own_path: &[],
            around_path: &[
                TestPathEntry::NamedInt("folder", 777),
                TestPathEntry::Name("mana_gpui::components::blob_mask::BlobMask"),
            ],
            child_count: 1,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert!(!expanded.hidden);
    assert_eq!(expanded.child_count, 1, "expanded folder must stay untouched");
    assert!(expanded.pushed_ui.is_empty());

    // If building/pushing the icon fails, zero existing children may be removed.
    let failed = with_test_ui_node_failing_push(
        &TestNodeSpec {
            target: BLOB_MASK_TARGET,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x57f287),
            own_path: &[],
            around_path: &[TestPathEntry::NamedInt("folder", 777)],
            child_count: 3,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(failed.child_count, 3, "failed push must never leave an empty folder");
    assert!(failed.pushed_ui.is_empty());

    folder_colors::clear_folder_colors();
}

#[test]
fn plain_folder_icon_reads_json_fallback_proto_updates_and_background_fallback() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = FOLDER_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    folder_colors::clear_folder_colors();

    let plugin = PlainFolderIconPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // 1. Legacy/JSON `READY.user_settings.guild_folders` populates colours.
    plugin.on_gateway_event(
        "READY",
        &json!({
            "user_settings": {
                "guild_folders": [
                    { "id": 888, "color": 0xe67e22 }
                ]
            }
        }),
        &ctx,
    );
    let from_json = with_test_ui_node(
        &TestNodeSpec {
            target: BLOB_MASK_TARGET,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: None,
            own_path: &[],
            around_path: &[TestPathEntry::NamedInt("folder", 888)],
            child_count: 2,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(from_json.pushed_ui, vec![(2, plain_folder_icon_ui(Some(0xe67e22)))]);

    // 2. Partial `USER_SETTINGS_PROTO_UPDATE` without field 14 preserves existing colours.
    let locale_only = encode_base64(&pb_len(12, &pb_len(1, b"en-US")));
    plugin.on_gateway_event(
        "USER_SETTINGS_PROTO_UPDATE",
        &json!({ "settings": { "type": 1, "proto": locale_only }, "partial": true }),
        &ctx,
    );
    assert_eq!(folder_colors::folder_color(888), Some(0xe67e22));

    // 3. `USER_SETTINGS_PROTO_UPDATE` with field 14 updates folder colour live.
    let updated_proto = encode_preloaded_folders(&[(Some(888), Some("Updated"), Some(0x9b59b6))]);
    plugin.on_gateway_event(
        "USER_SETTINGS_PROTO_UPDATE",
        &json!({ "settings": { "type": 1, "proto": updated_proto }, "partial": true }),
        &ctx,
    );
    assert_eq!(folder_colors::folder_color(888), Some(0x9b59b6));

    // 4. Disabling clears cached colours; uncached folder falls back to `node.background()`.
    plugin.on_disable(&ctx);
    assert_eq!(folder_colors::folder_color(888), None);
    let from_bg = with_test_ui_node(
        &TestNodeSpec {
            target: BLOB_MASK_TARGET,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x3498db),
            own_path: &[],
            around_path: &[TestPathEntry::NamedInt("folder", 888)],
            child_count: 2,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(from_bg.pushed_ui, vec![(2, plain_folder_icon_ui(Some(0x3498db)))]);
}
