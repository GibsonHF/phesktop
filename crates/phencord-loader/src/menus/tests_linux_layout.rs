use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::plugins::api::menus::{MenuItemSpec, MenuKind, MenuTarget};

use super::layout::{self, build_app_api_menu_item, read_shared_str, LINUX_APP_ITEM_SIZE};
use super::registry;
use super::register_contributor;
use super::tests::{MenuTestGuard, LIVE_TEST_ALLOCS};

#[test]
fn pipeline1_builds_the_0x218_linux_item_with_its_own_defaults() {
    let _g = MenuTestGuard::new();
    layout::set_layout_strides(Some(LINUX_APP_ITEM_SIZE), None, None);
    assert_eq!(layout::app_item_stride(), 0x218);
    registry::set_active_override_for_tests("test_linux_layout", Some(true));
    register_contributor(
        "test_linux_layout",
        &[MenuKind::Guild],
        Arc::new(|_| vec![MenuItemSpec::new("linux-danger", "Danger", None, |_| {}).danger()]),
    );

    let mut target = MenuTarget::new(MenuKind::Guild);
    target.guild_id = Some(7);
    let prepared = registry::collect_prepared_items(&target, &HashSet::new(), &HashSet::new());
    let built = build_app_api_menu_item(&prepared[0]).expect("build 0x218 item");

    // SAFETY: `built.buf` holds an initialised `0x218`-byte `MenuItem::Action`.
    unsafe {
        let base = built.buf.as_ptr();
        assert_eq!(base.cast::<u64>().read(), 2);
        assert_eq!(base.add(8).cast::<u64>().read(), 0);
        let meta = base.add(0x20);
        assert_eq!(meta.cast::<u64>().read(), 0xFFFF_FFFF_FFFF_FFFE);
        assert_eq!(read_shared_str(meta.add(0x90)), Some("Danger"));
        assert_eq!(read_shared_str(meta.add(0xA8)), Some("linux-danger"));
        assert_eq!(meta.add(0x1D0).cast::<u16>().read(), u16::MAX);
        assert_eq!(meta.add(0x1D2).cast::<u32>().read_unaligned(), u32::MAX);
        assert_eq!(meta.add(0x1D6).cast::<u16>().read(), u16::MAX);
        assert_eq!((*meta.add(0x1D8), *meta.add(0x1D9), *meta.add(0x1E7)), (1, 0, 0xFF));
        assert_eq!(meta.add(0x1C8).cast::<u64>().read(), 0);
    }
    drop(built);
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unsupported_stride_builds_nothing() {
    let _g = MenuTestGuard::new();
    layout::set_layout_strides(Some(0x230), None, None);
    assert_eq!(layout::app_item_stride(), 0);
}
