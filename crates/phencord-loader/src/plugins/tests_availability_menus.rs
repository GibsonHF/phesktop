//! Focused availability tests for context-menu, search-query, and floating-motion plugins:
//! `betterRoleContext`, `fullSearchContext`, `betterSearch`, `betterSettings`, `viewRaw`,
//! and `serverInfo`.

use phencord_sigscan::MenuSigs;

use super::availability::{support_entry, ScanAvailability, TargetPlatform, UnavailabilityKind};
use super::tests_availability::sample_scan_report_full;
use super::*;

pub(super) fn sample_menu_sigs_full() -> MenuSigs {
    MenuSigs {
        convert_app_menu_rva: Some(0xA00),
        msg_menu_items_rva: Some(0xA04),
        guild_menu_items_rva: Some(0xA08),
        channel_menu_items_rva: Some(0xA0C),
        role_menu_items_rva: Some(0xA10),
        role_settings_menu_items_rva: Some(0xA14),
        search_result_menu_rva: Some(0xA18),
        search_result_open_rva: Some(0xA1C),
        alloc_rva: Some(0x840),
        dealloc_rva: Some(0x850),
        menu_item_stride: Some(0x210),
        msg_target_msg_off: Some(0x70),
        hosted_item_stride: Some(0xe0),
        hosted_menu_render_rva: Some(0xA20),
        expr_picker_menu_rva: Some(0xA24),
        user_menu_rva: Some(0xA28),
        media_viewer_more_rva: Some(0xA2C),
        media_viewer_image_menu_rva: Some(0xA30),
        search_query_serialize_rva: Some(0xA34),
        search_query_params_rva: Some(0xA38),
        search_query_core_rva: Some(0xA3C),
        motion_enter_rva: Some(0xA40),
        motion_exit_rva: Some(0xA44),
    }
}

#[test]
fn scan_availability_projects_each_menu_search_and_motion_group_independently() {
    let full = sample_scan_report_full();
    let avail = ScanAvailability::from_report(&full);
    assert!(avail.menus_pipeline1);
    assert!(avail.menus_pipeline2);
    assert!(avail.search_serializer);
    assert!(avail.motion_fade);

    let mut no_p1 = full.clone();
    no_p1.menus.as_mut().unwrap().convert_app_menu_rva = None;
    let a = ScanAvailability::from_report(&no_p1);
    assert!(!a.menus_pipeline1);
    assert!(a.menus_pipeline2 && a.search_serializer && a.motion_fade);

    let mut no_p2 = full.clone();
    no_p2.menus.as_mut().unwrap().hosted_menu_render_rva = None;
    let a = ScanAvailability::from_report(&no_p2);
    assert!(!a.menus_pipeline2);
    assert!(a.menus_pipeline1 && a.search_serializer && a.motion_fade);

    let mut no_search = full.clone();
    no_search.menus.as_mut().unwrap().search_query_serialize_rva = None;
    let a = ScanAvailability::from_report(&no_search);
    assert!(!a.search_serializer);
    assert!(a.menus_pipeline1 && a.menus_pipeline2 && a.motion_fade);

    let mut no_motion = full;
    no_motion.menus.as_mut().unwrap().motion_exit_rva = None;
    let a = ScanAvailability::from_report(&no_motion);
    assert!(!a.motion_fade);
    assert!(a.menus_pipeline1 && a.menus_pipeline2 && a.search_serializer);
}

#[test]
fn new_menu_search_and_motion_plugins_respect_os_and_arch_matrix() {
    let full = ScanAvailability::all_present();
    for id in [
        "betterRoleContext",
        "fullSearchContext",
        "betterSearch",
        "betterSettings",
    ] {
        let spec = find_spec(id).expect("spec exists");
        // Fully Native with zero partial notice on Windows x64, macOS arm64 and Linux x64.
        for plat in [
            TargetPlatform::WINDOWS_X64,
            TargetPlatform::MACOS_ARM64,
            TargetPlatform::LINUX_X64,
        ] {
            let entry = support_entry(spec, plat, Some(&full));
            assert_eq!(entry.support, PluginSupport::Native, "{id} on {plat:?}");
            assert!(entry.partial.is_none(), "{id} on {plat:?}: {:?}", entry.partial);
        }
        // OS-unavailable on Linux arm64.
        {
            let plat = TargetPlatform::LINUX_ARM64;
            let entry = support_entry(spec, plat, Some(&full));
            assert!(
                matches!(
                    entry.support,
                    PluginSupport::UnavailableOnPlatform {
                        kind: UnavailabilityKind::Os,
                        ..
                    }
                ),
                "{id} must be OS-unavailable on {plat:?}, got {:?}",
                entry.support
            );
        }
        // Arch-unavailable on Intel Mac and Windows arm64.
        for plat in [TargetPlatform::MACOS_X64, TargetPlatform::WINDOWS_ARM64] {
            let entry = support_entry(spec, plat, Some(&full));
            assert!(
                matches!(
                    entry.support,
                    PluginSupport::UnavailableOnPlatform {
                        kind: UnavailabilityKind::Arch,
                        ..
                    }
                ),
                "{id} must be Arch-unavailable on {plat:?}, got {:?}",
                entry.support
            );
        }
    }
}

#[test]
fn missing_scan_targets_produce_truthful_unavailability_and_partial_notices() {
    let plat = TargetPlatform::MACOS_ARM64;

    // 1. betterRoleContext & fullSearchContext require menus_pipeline1 + actions_view_raw,
    //    and stay Native with a partial notice when actions_store is missing.
    for id in ["betterRoleContext", "fullSearchContext"] {
        let spec = find_spec(id).unwrap();

        let mut no_p1 = ScanAvailability::all_present();
        no_p1.menus_pipeline1 = false;
        assert!(support_entry(spec, plat, Some(&no_p1))
            .support
            .is_unavailable_on_platform());

        let mut no_copy = ScanAvailability::all_present();
        no_copy.actions_view_raw = false;
        assert!(support_entry(spec, plat, Some(&no_copy))
            .support
            .is_unavailable_on_platform());

        let mut no_store = ScanAvailability::all_present();
        no_store.actions_store = false;
        let entry = support_entry(spec, plat, Some(&no_store));
        assert_eq!(entry.support, PluginSupport::Native);
        assert!(
            entry.partial.is_some(),
            "{id} should report partial notice when actions_store is missing"
        );
    }

    // 2. betterSearch degrades gracefully when either search_serializer or ui_tap_div is missing,
    //    and becomes unavailable only when BOTH paths are absent.
    let bs = find_spec("betterSearch").unwrap();
    let mut no_ser = ScanAvailability::all_present();
    no_ser.search_serializer = false;
    let e_no_ser = support_entry(bs, plat, Some(&no_ser));
    assert_eq!(e_no_ser.support, PluginSupport::Native);
    assert!(e_no_ser.partial.is_some());

    let mut no_ui = ScanAvailability::all_present();
    no_ui.ui_tap_div = false;
    let e_no_ui = support_entry(bs, plat, Some(&no_ui));
    assert_eq!(e_no_ui.support, PluginSupport::Native);
    assert!(e_no_ui.partial.is_some());

    let mut no_both = ScanAvailability::all_present();
    no_both.search_serializer = false;
    no_both.ui_tap_div = false;
    assert!(support_entry(bs, plat, Some(&no_both))
        .support
        .is_unavailable_on_platform());

    // 3. betterSettings requires motion_fade.
    let bset = find_spec("betterSettings").unwrap();
    let mut no_motion = ScanAvailability::all_present();
    no_motion.motion_fade = false;
    assert!(support_entry(bset, plat, Some(&no_motion))
        .support
        .is_unavailable_on_platform());

    // 4. viewRaw & serverInfo stay Native with partial notices when menu hooks are missing.
    let vr = find_spec("viewRaw").unwrap();
    let mut no_p1 = ScanAvailability::all_present();
    no_p1.menus_pipeline1 = false;
    let vr_no_p1 = support_entry(vr, plat, Some(&no_p1));
    assert_eq!(vr_no_p1.support, PluginSupport::Native);
    assert!(vr_no_p1
        .partial
        .as_ref()
        .is_some_and(|p| p.body.contains("Pipeline 1")));

    let mut no_p2 = ScanAvailability::all_present();
    no_p2.menus_pipeline2 = false;
    let vr_no_p2 = support_entry(vr, plat, Some(&no_p2));
    assert_eq!(vr_no_p2.support, PluginSupport::Native);
    assert!(vr_no_p2
        .partial
        .as_ref()
        .is_some_and(|p| p.body.contains("User context-menu")));

    let si = find_spec("serverInfo").unwrap();
    let si_no_p1 = support_entry(si, plat, Some(&no_p1));
    assert_eq!(si_no_p1.support, PluginSupport::Native);
    assert!(si_no_p1
        .partial
        .as_ref()
        .is_some_and(|p| p.body.contains("Guild context-menu")));
}
