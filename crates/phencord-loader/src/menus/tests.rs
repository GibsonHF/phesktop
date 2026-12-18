//! Unit tests for the shared native context-menu runtime: lazy hook isolation, contributor
//! deduplication, plugin-disable click guard, Pipeline 1 & Pipeline 2 memory layout / `RcBox`
//! zero-leak drop accounting, search-query policy rewriting, and floating motion fade override.

use std::alloc::{alloc as std_alloc, dealloc as std_dealloc, Layout};
use std::collections::HashSet;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::gpui::SharedString;
use crate::plugins::api::menus::{
    MenuItemSpec, MenuKind, MenuTarget, SearchQueryPolicy, SearchSortMode,
};

use super::extras::{
    apply_search_query_policy, effective_motion_kind, restore_search_query_bytes,
    SEARCH_INCLUDE_NSFW_OFF, SEARCH_MENTION_EVERYONE_OFF, SEARCH_OFFSET_OFF, SEARCH_SORT_OFF,
};
use super::layout::{
    self, build_app_api_menu_item, drop_owned_shared_string, read_shared_str,
    release_local_action_rc, AppActionFnVtable, AppMenuItemBuf, HostedActionFnVtable,
    APP_ITEM_SIZE, HOSTED_ITEM_SIZE, MAX_APP_ITEM_SIZE, MAX_HOSTED_ITEM_SIZE, ROW_DATA_SIZE,
};
use super::targets::{
    classify_app_menu, inspect_app_items, record_msg_target, record_role_target,
    record_search_target, AppMenuSummary,
};
use super::pipeline2::{classify_hosted_menu, inject_into_hosted_menu};
use super::{
    register_contributor, registry, requested_hook_mask_for_tests, reset_for_tests,
    set_motion_fade_disabled, set_search_query_policy, unregister_plugin, HOOK_BIT_MOTION,
    HOOK_BIT_P1, HOOK_BIT_P2, HOOK_BIT_SEARCH,
};

pub(super) static LIVE_TEST_ALLOCS: AtomicIsize = AtomicIsize::new(0);
static MENU_TEST_LOCK: Mutex<()> = Mutex::new(());

#[repr(C, align(8))]
pub(super) struct HostedMenuBuf(pub(super) [u8; 0xB0]);

impl HostedMenuBuf {
    pub(super) const fn zeroed() -> Self {
        Self([0u8; 0xB0])
    }

    pub(super) fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }
}

pub(super) unsafe extern "C" fn test_discord_alloc(size: usize, align: usize) -> *mut u8 {
    let layout = Layout::from_size_align(size, align).expect("valid test layout");
    // SAFETY: `layout` has non-zero size and valid power-of-two alignment.
    let ptr = unsafe { std_alloc(layout) };
    if !ptr.is_null() {
        LIVE_TEST_ALLOCS.fetch_add(1, Ordering::SeqCst);
    }
    ptr
}

pub(super) unsafe extern "C" fn test_discord_dealloc(ptr: *mut u8, size: usize, align: usize) {
    if ptr.is_null() {
        return;
    }
    let layout = Layout::from_size_align(size, align).expect("valid test layout");
    LIVE_TEST_ALLOCS.fetch_sub(1, Ordering::SeqCst);
    // SAFETY: `ptr` was allocated with `test_discord_alloc(size, align)`.
    unsafe { std_dealloc(ptr, layout) };
}

pub(super) struct MenuTestGuard {
    _theme: std::sync::MutexGuard<'static, ()>,
    _local: std::sync::MutexGuard<'static, ()>,
}

impl MenuTestGuard {
    pub(super) fn new() -> Self {
        let _theme = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _local = MENU_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        reset_for_tests();
        LIVE_TEST_ALLOCS.store(0, Ordering::SeqCst);
        // SAFETY: `test_discord_alloc` and `test_discord_dealloc` match Discord's allocator ABI.
        unsafe {
            layout::set_allocator(
                test_discord_alloc as *const () as usize,
                test_discord_dealloc as *const () as usize,
            );
        }
        Self { _theme, _local }
    }
}

impl Drop for MenuTestGuard {
    fn drop(&mut self) {
        reset_for_tests();
    }
}

#[test]
fn lazy_hooks_stay_zero_until_each_subsystem_is_subscribed() {
    let _g = MenuTestGuard::new();
    assert_eq!(requested_hook_mask_for_tests(), 0);

    register_contributor("p1_only", &[MenuKind::Role], Arc::new(|_| Vec::new()));
    assert_eq!(requested_hook_mask_for_tests(), HOOK_BIT_P1);

    register_contributor("p2_only", &[MenuKind::User], Arc::new(|_| Vec::new()));
    assert_eq!(requested_hook_mask_for_tests(), HOOK_BIT_P1 | HOOK_BIT_P2);

    set_search_query_policy(
        "search_only",
        Some(SearchQueryPolicy {
            include_nsfw: Some(true),
            sort: SearchSortMode::Oldest,
        }),
    );
    assert_eq!(
        requested_hook_mask_for_tests(),
        HOOK_BIT_P1 | HOOK_BIT_P2 | HOOK_BIT_SEARCH
    );

    set_motion_fade_disabled("motion_only", true);
    assert_eq!(
        requested_hook_mask_for_tests(),
        HOOK_BIT_P1 | HOOK_BIT_P2 | HOOK_BIT_SEARCH | HOOK_BIT_MOTION
    );
}

#[test]
fn contributor_dispatch_deduplicates_and_blocks_click_after_plugin_disable() {
    let _g = MenuTestGuard::new();
    registry::set_active_override_for_tests("alpha", Some(true));
    registry::set_active_override_for_tests("beta", Some(true));

    let clicks_a = Arc::new(AtomicUsize::new(0));
    let clicks_b = Arc::new(AtomicUsize::new(0));
    let ca = Arc::clone(&clicks_a);
    let cb = Arc::clone(&clicks_b);

    register_contributor(
        "alpha",
        &[MenuKind::Guild],
        Arc::new(move |_| {
            let ca = Arc::clone(&ca);
            vec![
                MenuItemSpec::new("already-present", "Ignored Existing", None, |_| {}),
                MenuItemSpec::new("shared-id", "Alpha Label", Some("Copy"), move |t| {
                    assert_eq!(t.guild_id, Some(42));
                    ca.fetch_add(1, Ordering::SeqCst);
                }),
            ]
        }),
    );
    register_contributor(
        "beta",
        &[MenuKind::Guild],
        Arc::new(move |_| {
            let cb = Arc::clone(&cb);
            vec![
                MenuItemSpec::new("shared-id", "Duplicate Across Plugins", None, |_| {}),
                MenuItemSpec::new("beta-item", "Beta Label", None, move |_| {
                    cb.fetch_add(1, Ordering::SeqCst);
                }),
            ]
        }),
    );

    let mut target = MenuTarget::new(MenuKind::Guild);
    target.guild_id = Some(42);
    let existing: HashSet<String> = ["already-present".to_owned()].into_iter().collect();
    let prepared = registry::collect_prepared_items(&target, &existing, &HashSet::new());
    assert_eq!(prepared.len(), 2);
    assert_eq!(prepared[0].id, "shared-id");
    assert_eq!(prepared[1].id, "beta-item");
    assert_eq!(registry::pending_slot_count(), 2);

    // Active plugin fires on click.
    assert!(registry::invoke_slot(prepared[0].slot_id));
    assert_eq!(clicks_a.load(Ordering::SeqCst), 1);

    // Disabling `beta` before click blocks execution EVEN IF the slot was still referenced.
    registry::set_active_override_for_tests("beta", Some(false));
    assert!(!registry::invoke_slot(prepared[1].slot_id));
    assert_eq!(clicks_b.load(Ordering::SeqCst), 0);

    // `unregister_plugin` drops pending slots owned by that plugin.
    unregister_plugin("alpha");
    assert!(!registry::invoke_slot(prepared[0].slot_id));
    assert_eq!(registry::pending_slot_count(), 1);
    unregister_plugin("beta");
    assert_eq!(registry::pending_slot_count(), 0);
}

#[test]
fn pipeline1_item_layout_click_and_zero_leak_drop() {
    let _g = MenuTestGuard::new();
    registry::set_active_override_for_tests("p1_test", Some(true));
    let fired_role = Arc::new(AtomicUsize::new(0));
    let fr = Arc::clone(&fired_role);

    register_contributor(
        "p1_test",
        &[MenuKind::Role],
        Arc::new(move |_| {
            let fr = Arc::clone(&fr);
            vec![MenuItemSpec::new(
                "phencord-role-very-long-dynamic-id-over-23-bytes",
                "Copy Role Color (#5865F2 — Dynamic Label Over 23 Bytes)",
                None,
                move |t| {
                    fr.store(t.role_id.unwrap_or(0) as usize, Ordering::SeqCst);
                },
            )
            .danger()]
        }),
    );

    let mut target = MenuTarget::new(MenuKind::Role);
    target.role_id = Some(998877);
    let prepared = registry::collect_prepared_items(&target, &HashSet::new(), &HashSet::new());
    assert_eq!(prepared.len(), 1);

    let built = build_app_api_menu_item(&prepared[0]).expect("build Pipeline 1 item");
    assert_eq!(built.buf.0.len(), MAX_APP_ITEM_SIZE);
    assert_eq!(layout::app_item_stride(), APP_ITEM_SIZE);
    // Label + ID (>23 bytes each -> 2 Arc<str> allocs) + 1 RcBox alloc = 3 live allocs.
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 3);

    // SAFETY: `built.buf` is 8-byte aligned and initialized by `build_app_api_menu_item`.
    unsafe {
        let base = built.buf.as_ptr();
        assert_eq!(base.cast::<u64>().read(), 2); // MenuItem::Action
        assert_eq!(base.add(8).cast::<u64>().read(), 1); // Action::WithWindow
        assert_eq!(*base.add(0x1F8), 1); // danger = true
        assert_eq!(
            read_shared_str(base.add(0xB0)),
            Some("Copy Role Color (#5865F2 — Dynamic Label Over 23 Bytes)")
        );
        assert_eq!(
            read_shared_str(base.add(0xC8)),
            Some("phencord-role-very-long-dynamic-id-over-23-bytes")
        );

        // Simulate `convert_app_menu` cloning `Rc` (strong 1 -> 2) before returning.
        let rc_ptr = base.add(0x10).cast::<*mut u8>().read();
        let vt_ptr = base.add(0x18).cast::<*const AppActionFnVtable>().read();
        *rc_ptr.cast::<usize>() += 1;

        // Dropping `built` releases Phencord's local refs via RAII `Drop` (even on unwind).
        // Arc<str> strings were NOT cloned by our fake orig -> freed now; Rc strong drops 2 -> 1.
        drop(built);
        assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 1);
        assert_eq!(registry::pending_slot_count(), 1);

        // Discord fires click via vtable `call`.
        ((*vt_ptr).call)(rc_ptr.add(16), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(fired_role.load(Ordering::SeqCst), 998877);

        // Discord drops its final Rc ref -> `menu_action_drop` releases slot and frees RcBox.
        release_local_action_rc(rc_ptr);
    }

    assert_eq!(registry::pending_slot_count(), 0);
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 0);
}

#[test]
fn pipeline2_hosted_menu_append_growth_click_and_zero_leak_drop() {
    let _g = MenuTestGuard::new();
    registry::set_active_override_for_tests("p2_test", Some(true));
    let fired_uid = Arc::new(AtomicUsize::new(0));
    let fu = Arc::clone(&fired_uid);

    register_contributor(
        "p2_test",
        &[MenuKind::User],
        Arc::new(move |_| {
            let fu = Arc::clone(&fu);
            vec![
                MenuItemSpec::new(
                    "phencord-user-view-raw-dynamic-id",
                    "View Raw User Payload (Dynamic Long Label)",
                    None,
                    move |t| {
                        fu.store(t.user_id.unwrap_or(0) as usize, Ordering::SeqCst);
                    },
                )
                .danger(),
                MenuItemSpec::new("short-id", "Short Label", None, |_| {}),
            ]
        }),
    );

    // Construct a synthetic 8-byte-aligned `leyline::hosted::menu::Menu` (0xB0 B) with empty
    // `items` Vec and `id = "user-menu-424242"` at `+0x58`.
    let mut menu = HostedMenuBuf::zeroed();
    let menu_id_ss = SharedString::from_static("user-menu-424242");
    // SAFETY: `+0x58..+0x70` is inside `menu` (`0xB0` bytes).
    unsafe {
        std::ptr::copy_nonoverlapping(
            (&raw const menu_id_ss).cast::<u8>(),
            menu.as_mut_ptr().add(0x58),
            24,
        );
        let added = inject_into_hosted_menu(menu.as_mut_ptr());
        assert_eq!(added, 2);
        // Second render on the same Menu must deduplicate and inject 0 additional rows.
        assert_eq!(inject_into_hosted_menu(menu.as_mut_ptr()), 0);

        let cap = menu.as_ptr().cast::<usize>().read();
        let ptr = menu.as_ptr().add(8).cast::<*mut u8>().read();
        let len = menu.as_ptr().add(0x10).cast::<usize>().read();
        assert_eq!(len, 2);
        assert!(cap >= 2 && !ptr.is_null());

        // Inspect row 0, invoke its `on_select` vtable, then simulate Discord dropping every item.
        let row0 = ptr.add(0x38).cast::<*mut u8>().read();
        assert_eq!(*ptr.add(0x30), 0x1A);
        assert_eq!(
            read_shared_str(row0.add(0x70)),
            Some("phencord-user-view-raw-dynamic-id")
        );
        assert_eq!(*row0.add(0x16F), 2); // auto-dismiss
        assert_eq!(*row0.add(0x170), 2); // danger tone

        let rc0 = row0.add(0x100).cast::<*mut u8>().read();
        let vt0 = row0.add(0x108).cast::<*const HostedActionFnVtable>().read();
        ((*vt0).call)(
            rc0.add(16),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(fired_uid.load(Ordering::SeqCst), 424242);

        // Drop all `RowData` + their owned strings/RcBoxes + the `Menu.items` backing Vec.
        for i in 0..len {
            let it = ptr.add(i * HOSTED_ITEM_SIZE);
            let row = it.add(0x38).cast::<*mut u8>().read();
            drop_owned_shared_string(row.add(0x70));
            drop_owned_shared_string(row.add(0x88));
            let rc = row.add(0x100).cast::<*mut u8>().read();
            release_local_action_rc(rc);
            test_discord_dealloc(row, ROW_DATA_SIZE, 8);
        }
        test_discord_dealloc(ptr, cap * HOSTED_ITEM_SIZE, 8);
    }

    assert_eq!(registry::pending_slot_count(), 0);
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 0);
}

#[test]
fn search_query_policy_rewrites_records_and_restores_bytes() {
    let _g = MenuTestGuard::new();
    let mut query = [0u8; 0x160];
    query[SEARCH_OFFSET_OFF..SEARCH_OFFSET_OFF + 4].copy_from_slice(&25u32.to_le_bytes());
    query[SEARCH_MENTION_EVERYONE_OFF] = 1; // Some(true)
    query[SEARCH_SORT_OFF] = 0; // newest
    query[SEARCH_INCLUDE_NSFW_OFF] = 2; // None

    let policy = SearchQueryPolicy {
        include_nsfw: Some(true),
        sort: SearchSortMode::Oldest,
    };
    // SAFETY: `query` has `0x160` writable bytes covering `+0x140..+0x148`.
    let saved = unsafe { apply_search_query_policy(query.as_mut_ptr(), policy) };
    assert_eq!(saved, (0, 2));
    assert_eq!(query[SEARCH_SORT_OFF], 1);
    assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 1);

    let snap = super::last_search_snapshot().expect("snapshot recorded");
    assert_eq!(snap.offset, 25);
    assert_eq!(snap.sort, 1);
    assert_eq!(snap.include_nsfw, Some(true));
    assert_eq!(snap.mention_everyone, Some(true));
    assert_eq!(snap.total_queries, 1);

    // SAFETY: restore original query bytes after serialization.
    unsafe { restore_search_query_bytes(query.as_mut_ptr(), saved) };
    assert_eq!(query[SEARCH_SORT_OFF], 0);
    assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 2);
}

#[test]
fn motion_fade_override_and_pipeline_classifiers_behave_accurately() {
    let _g = MenuTestGuard::new();
    assert_eq!(effective_motion_kind(2), 2);
    set_motion_fade_disabled("betterSettings", true);
    assert_eq!(effective_motion_kind(2), 0);
    unregister_plugin("betterSettings");
    assert_eq!(effective_motion_kind(2), 2);

    // Pipeline 1 classifier: ChatImage matches both Message and ChatImage.
    record_msg_target(111, 222, 333);
    let mut items = [AppMenuItemBuf::zeroed(); 2];
    let s_reply = SharedString::from_static("reply");
    let s_copy_img = SharedString::from_static("copy-image");
    // SAFETY: `items` is 8-byte aligned; offsets `+0x00` and `+0xC8` are valid within `APP_ITEM_SIZE`.
    unsafe {
        items[0].as_mut_ptr().cast::<u64>().write(2);
        std::ptr::copy_nonoverlapping((&raw const s_reply).cast::<u8>(), items[0].as_mut_ptr().add(0xC8), 24);
        items[1].as_mut_ptr().cast::<u64>().write(2);
        std::ptr::copy_nonoverlapping((&raw const s_copy_img).cast::<u8>(), items[1].as_mut_ptr().add(0xC8), 24);
        let sum = inspect_app_items(items.as_ptr().cast::<u8>(), 2);
        let targets = classify_app_menu(&sum, 2);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].kind, MenuKind::Message);
        assert_eq!(targets[0].message_id, Some(111));
        assert_eq!(targets[1].kind, MenuKind::ChatImage);
    }

    // Pipeline 1 Role & SearchResult classification (auto-ID native items).
    record_role_target(5555);
    let role_sum = AppMenuSummary::default();
    let role_targets = classify_app_menu(&role_sum, 1);
    assert_eq!(role_targets.len(), 1);
    assert_eq!(role_targets[0].kind, MenuKind::Role);
    assert_eq!(role_targets[0].role_id, Some(5555));

    record_search_target(777, 888, 999, 123);
    let search_sum = AppMenuSummary::default();
    let search_targets = classify_app_menu(&search_sum, 3);
    assert_eq!(search_targets.len(), 1);
    assert_eq!(search_targets[0].kind, MenuKind::SearchResult);
    assert_eq!(search_targets[0].message_id, Some(777));
    assert_eq!(search_targets[0].guild_id, Some(999));

    // Pipeline 2 classifiers.
    let expr_ids: HashSet<String> = ["devmode-copy-id-808080".to_owned()].into_iter().collect();
    let expr = classify_hosted_menu("expression-picker", &expr_ids).expect("expr menu");
    assert_eq!(expr.kind, MenuKind::ExpressionPicker);
    assert_eq!(expr.message_id, Some(808080));
    let mv = classify_hosted_menu("media-viewer-more", &HashSet::new()).expect("media viewer");
    assert_eq!(mv.kind, MenuKind::MediaViewer);
}

#[test]
fn pipeline1_and_pipeline2_support_2_0_101686_strides() {
    let _g = MenuTestGuard::new();
    // SAFETY: test allocator matches `set_allocator` layout contract.
    unsafe {
        layout::set_allocator(
            test_discord_alloc as *const () as usize,
            test_discord_dealloc as *const () as usize,
        )
    };
    layout::set_layout_strides(Some(MAX_APP_ITEM_SIZE), Some(MAX_HOSTED_ITEM_SIZE), Some(0x80));
    assert_eq!((layout::app_item_stride(), layout::hosted_item_stride(), layout::msg_target_msg_off()), (0x220, 0xE8, 0x80));
    registry::set_active_override_for_tests("test_101686", Some(true));
    register_contributor("test_101686", &[MenuKind::Role, MenuKind::User], Arc::new(|_| {
        vec![MenuItemSpec::new("p16-danger-item", "Danger Action", None, |_| {}).danger()]
    }));

    let mut target = MenuTarget::new(MenuKind::Role);
    target.role_id = Some(42);
    let prepared = registry::collect_prepared_items(&target, &HashSet::new(), &HashSet::new());
    let built = build_app_api_menu_item(&prepared[0]).expect("build 0x220 Pipeline 1 item");
    // SAFETY: `built.buf` holds a `0x220`-byte `2.0.101686` `MenuItem::Action`.
    unsafe {
        let meta = built.buf.as_ptr().add(0x20);
        assert_eq!((meta.add(0x1D8).cast::<u64>().read(), *meta.add(0x1E9), *meta.add(0x1EF)), (u64::MAX, 1, 0xFF));
    }
    drop(built);

    let mut menu = HostedMenuBuf::zeroed();
    let menu_id = SharedString::from_static("user-menu-12345");
    // SAFETY: `menu` is 8-byte aligned and sized `0xB0` (`leyline::hosted::menu::Menu`).
    unsafe {
        std::ptr::copy_nonoverlapping((&raw const menu_id).cast::<u8>(), menu.as_mut_ptr().add(0x58), 24);
        assert_eq!(inject_into_hosted_menu(menu.as_mut_ptr()), 1);
        let (items_cap, items_ptr) = (menu.as_ptr().cast::<usize>().read(), menu.as_ptr().add(8).cast::<*mut u8>().read());
        assert_eq!((*items_ptr.add(0x18), *items_ptr.add(0x38), *items_ptr.add(0x70), *items_ptr.add(0xE0)), (2, 0x1A, 0xFF, 0xFF));
        let row = items_ptr.add(0x40).cast::<*mut u8>().read();
        assert_eq!(read_shared_str(row.add(0x70)), Some("p16-danger-item"));
        assert_eq!(inject_into_hosted_menu(menu.as_mut_ptr()), 0);
        release_local_action_rc(row.add(0x100).cast::<*mut u8>().read());
        test_discord_dealloc(row, ROW_DATA_SIZE, 8);
        test_discord_dealloc(items_ptr, items_cap * MAX_HOSTED_ITEM_SIZE, 8);
    }
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 0);
}
