//! Focused regression tests for label deduplication, hosted-menu cap guards, target staleness
//! and locale independence, search-policy gating, RAII unwind cleanup, and live ARM64 motion ABI.

use std::collections::HashSet;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::gpui::SharedString;
use crate::plugins::api::menus::{
    clicked_target, MenuItemSpec, MenuKind, MenuTarget, SearchQueryPolicy, SearchSortMode,
};

use super::extras::{
    apply_search_query_policy, SearchQueryRestoreGuard, SEARCH_INCLUDE_NSFW_OFF, SEARCH_SORT_OFF,
};
use super::layout::{
    build_app_api_menu_item, drop_owned_shared_string, release_local_action_rc, AppMenuItemBuf,
    HOSTED_ITEM_SIZE, ROW_DATA_SIZE,
};
use super::pipeline2::{classify_hosted_menu, inject_into_hosted_menu};
use super::targets::{
    classify_app_menu, expire_guild_target_for_tests, inspect_app_items, record_channel_target,
    record_guild_target, record_msg_target, record_role_target, record_search_target,
    AppMenuSummary,
};
use super::tests::{
    test_discord_alloc, test_discord_dealloc, HostedMenuBuf, MenuTestGuard, LIVE_TEST_ALLOCS,
};
use super::{
    register_contributor, registry, requested_hook_mask_for_tests, set_search_query_policy,
};

#[test]
fn pipeline1_label_dedup_skips_native_auto_id_items() {
    let _g = MenuTestGuard::new();
    registry::set_active_override_for_tests("dedup_p1", Some(true));

    register_contributor(
        "dedup_p1",
        &[MenuKind::SearchResult],
        Arc::new(|_| {
            vec![
                MenuItemSpec::new("phencord-copy-link", "Copy Message Link", None, |_| {}),
                MenuItemSpec::new("phencord-copy-msg-id", "  copy message id ", None, |_| {}),
                MenuItemSpec::new("phencord-copy-author-id", "COPY AUTHOR ID", None, |_| {}),
                MenuItemSpec::new("phencord-jump", "Jump to Message", None, |_| {}),
            ]
        }),
    );

    // Native SearchResult items have `id = None` (0xFF at +0xC8) and visible labels at +0xB0.
    let mut native = [AppMenuItemBuf::zeroed(); 3];
    let labels = [
        SharedString::from_static("Copy Message Link"),
        SharedString::from_static("Copy Message ID"),
        SharedString::from_static("Copy Author ID"),
    ];
    // SAFETY: each `AppMenuItemBuf` is 8-byte aligned and `0x210` bytes.
    let sum = unsafe {
        for (slot, lbl) in native.iter_mut().zip(labels.iter()) {
            let p = slot.as_mut_ptr();
            p.cast::<u64>().write(2); // MenuItem::Action
            std::ptr::copy_nonoverlapping((lbl as *const SharedString).cast::<u8>(), p.add(0xB0), 24);
            *p.add(0xC8) = 0xFF; // id = None
        }
        inspect_app_items(native.as_ptr().cast::<u8>(), native.len())
    };
    assert!(!sum.has_named_item_ids);
    assert!(sum.existing_ids.is_empty());
    assert!(sum.existing_labels.contains("copy message link"));
    assert!(sum.existing_labels.contains("copy message id"));
    assert!(sum.existing_labels.contains("copy author id"));

    let target = MenuTarget::new(MenuKind::SearchResult);
    let prepared = registry::collect_prepared_items(&target, &sum.existing_ids, &sum.existing_labels);
    let ids: Vec<&str> = prepared.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["phencord-jump"]);
}

#[test]
fn pipeline2_deduplicates_native_labels_and_rejects_oversized_menus() {
    let _g = MenuTestGuard::new();
    registry::set_active_override_for_tests("dedup_p2", Some(true));

    register_contributor(
        "dedup_p2",
        &[MenuKind::User],
        Arc::new(|_| {
            vec![
                MenuItemSpec::new("phencord-copy-id", "Copy User ID", None, |_| {}),
                MenuItemSpec::new("phencord-view-raw", "View Raw", None, |_| {}),
            ]
        }),
    );

    // 1. Oversized menu (`len = 129 > 128`) must bail out immediately without appending.
    let mut big_menu = HostedMenuBuf::zeroed();
    let mid = SharedString::from_static("member-menu-777888");
    // SAFETY: `big_menu` is 8-byte aligned (`0xB0` bytes).
    unsafe {
        big_menu.as_mut_ptr().cast::<usize>().write(200);
        big_menu.as_mut_ptr().add(8).cast::<usize>().write(0x100000);
        big_menu.as_mut_ptr().add(0x10).cast::<usize>().write(129);
        std::ptr::copy_nonoverlapping((&raw const mid).cast::<u8>(), big_menu.as_mut_ptr().add(0x58), 24);
        assert_eq!(inject_into_hosted_menu(big_menu.as_mut_ptr()), 0);
        assert_eq!(big_menu.as_ptr().add(0x10).cast::<usize>().read(), 129);
    }

    // 2. Native Pipeline 2 row with `id = ""` and label `"Copy User ID"` suppresses duplicate.
    let mut menu = HostedMenuBuf::zeroed();
    // SAFETY: `menu` and Discord-heap buffers follow exact `Menu`/`HostedMenuItem`/`RowData` layouts.
    unsafe {
        let items_buf = test_discord_alloc(2 * HOSTED_ITEM_SIZE, 8);
        std::ptr::write_bytes(items_buf, 0, 2 * HOSTED_ITEM_SIZE);
        let native_row = test_discord_alloc(ROW_DATA_SIZE, 8);
        std::ptr::write_bytes(native_row, 0, ROW_DATA_SIZE);
        let native_lbl = SharedString::from_static("Copy User ID");
        *native_row.add(0x70) = 0xFF; // empty/no id
        std::ptr::copy_nonoverlapping(
            (&raw const native_lbl).cast::<u8>(),
            native_row.add(0x88),
            24,
        );
        *items_buf.add(0x30) = 0x1A; // Row
        items_buf.add(0x38).cast::<*mut u8>().write(native_row);

        menu.as_mut_ptr().cast::<usize>().write(2);
        menu.as_mut_ptr().add(8).cast::<*mut u8>().write(items_buf);
        menu.as_mut_ptr().add(0x10).cast::<usize>().write(1);
        std::ptr::copy_nonoverlapping((&raw const mid).cast::<u8>(), menu.as_mut_ptr().add(0x58), 24);

        assert_eq!(inject_into_hosted_menu(menu.as_mut_ptr()), 1);
        assert_eq!(menu.as_ptr().add(0x10).cast::<usize>().read(), 2);

        let ptr = menu.as_ptr().add(8).cast::<*mut u8>().read();
        let cap = menu.as_ptr().cast::<usize>().read();
        let injected_row = ptr.add(HOSTED_ITEM_SIZE + 0x38).cast::<*mut u8>().read();
        drop_owned_shared_string(injected_row.add(0x70));
        drop_owned_shared_string(injected_row.add(0x88));
        release_local_action_rc(injected_row.add(0x100).cast::<*mut u8>().read());
        test_discord_dealloc(injected_row, ROW_DATA_SIZE, 8);
        test_discord_dealloc(native_row, ROW_DATA_SIZE, 8);
        test_discord_dealloc(ptr, cap * HOSTED_ITEM_SIZE, 8);
    }
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 0);
}

#[test]
fn member_menu_prefix_and_explicit_nsfw_flag_are_handled_accurately() {
    let _g = MenuTestGuard::new();

    // `member-menu-<uid>` must classify as `MenuKind::User` with parsed `user_id`.
    let member = classify_hosted_menu("member-menu-777888", &HashSet::new()).expect("member menu");
    assert_eq!(member.kind, MenuKind::User);
    assert_eq!(member.user_id, Some(777888));
    assert_eq!(member.menu_id.as_deref(), Some("member-menu-777888"));

    // Explicit `orig_nsfw` (`0` = Some(false), `1` = Some(true)) must NOT be overwritten;
    // only `2` (`None`) accepts the plugin's default `include_nsfw` policy.
    let policy_include = SearchQueryPolicy {
        include_nsfw: Some(true),
        sort: SearchSortMode::Default,
    };
    let policy_exclude = SearchQueryPolicy {
        include_nsfw: Some(false),
        sort: SearchSortMode::Default,
    };
    let mut query = [0u8; 0x160];
    // SAFETY: `query` has `0x160` bytes covering `+0x140..+0x148`.
    unsafe {
        query[SEARCH_INCLUDE_NSFW_OFF] = 0; // explicit Some(false)
        let saved0 = apply_search_query_policy(query.as_mut_ptr(), policy_include);
        assert_eq!(saved0.1, 0);
        assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 0);

        query[SEARCH_INCLUDE_NSFW_OFF] = 1; // explicit Some(true)
        let saved1 = apply_search_query_policy(query.as_mut_ptr(), policy_exclude);
        assert_eq!(saved1.1, 1);
        assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 1);

        query[SEARCH_INCLUDE_NSFW_OFF] = 2; // unset None
        let saved2 = apply_search_query_policy(query.as_mut_ptr(), policy_include);
        assert_eq!(saved2.1, 2);
        assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 1);
    }
}

#[test]
fn inactive_search_policy_requests_zero_hooks_and_clears_fast_flag() {
    let _g = MenuTestGuard::new();

    // Default (inactive) policy must not set `has_search_policy()` or request hooks.
    set_search_query_policy("betterSearch", Some(SearchQueryPolicy::default()));
    assert!(!registry::has_search_policy());
    assert_eq!(requested_hook_mask_for_tests(), 0);

    // Activating sets both; resetting back to default clears `has_search_policy()`.
    set_search_query_policy(
        "betterSearch",
        Some(SearchQueryPolicy {
            include_nsfw: None,
            sort: SearchSortMode::Oldest,
        }),
    );
    assert!(registry::has_search_policy());
    set_search_query_policy("betterSearch", Some(SearchQueryPolicy::default()));
    assert!(!registry::has_search_policy());
}

#[test]
fn targets_enforce_freshness_superseded_sequence_and_locale_independence() {
    let _g = MenuTestGuard::new();

    // 1. Expired guild capture does not leak a stale guild ID into a later Guild menu.
    record_guild_target(9001);
    expire_guild_target_for_tests();
    let guild_sum = AppMenuSummary {
        has_guild_action: true,
        has_named_item_ids: true,
        ..AppMenuSummary::default()
    };
    let guild_targets = classify_app_menu(&guild_sum, 4);
    assert_eq!(guild_targets.len(), 1);
    assert_eq!(guild_targets[0].guild_id, None);

    // 2. Role target superseded by a later Message target must NOT match as Role.
    record_role_target(4444);
    record_msg_target(1, 2, 3);
    assert!(classify_app_menu(&AppMenuSummary::default(), 1).is_empty());

    // 3. Non-English Role, SearchResult, and Channel menus classify cleanly without English strings.
    record_role_target(8888);
    let mut ru_role = AppMenuSummary::default();
    ru_role.existing_labels.insert("скопировать id роли".to_owned());
    let got_role = classify_app_menu(&ru_role, 1);
    assert_eq!(got_role.len(), 1);
    assert_eq!(got_role[0].kind, MenuKind::Role);
    assert_eq!(got_role[0].role_id, Some(8888));

    record_search_target(101, 202, 303, 404);
    let mut ja_search = AppMenuSummary::default();
    ja_search.existing_labels.insert("メッセージリンクをコピー".to_owned());
    let got_search = classify_app_menu(&ja_search, 3);
    assert_eq!(got_search.len(), 1);
    assert_eq!(got_search[0].kind, MenuKind::SearchResult);
    assert_eq!(got_search[0].message_id, Some(101));

    record_channel_target(7070);
    let mut de_chan = AppMenuSummary::default();
    de_chan.existing_labels.insert("als gelesen markieren".to_owned());
    let got_chan = classify_app_menu(&de_chan, 6);
    assert_eq!(got_chan.len(), 1);
    assert_eq!(got_chan[0].kind, MenuKind::Channel);
    assert_eq!(got_chan[0].channel_id, Some(7070));
}

#[test]
fn raii_guards_release_allocations_and_restore_search_bytes_on_unwind() {
    let _g = MenuTestGuard::new();
    registry::set_active_override_for_tests("unwind_test", Some(true));

    // 1. `BuiltAppMenuItem` frees `Arc<str>` + `RcBox` + callback slot if `orig` unwinds.
    register_contributor(
        "unwind_test",
        &[MenuKind::Role],
        Arc::new(|_| {
            vec![MenuItemSpec::new(
                "phencord-unwind-id-exceeding-23-bytes",
                "Phencord Unwind Label Exceeding 23 Bytes",
                None,
                |_| {},
            )]
        }),
    );
    let mut target = MenuTarget::new(MenuKind::Role);
    target.role_id = Some(99);
    let prep = registry::collect_prepared_items(&target, &HashSet::new(), &HashSet::new());
    let res = panic::catch_unwind(AssertUnwindSafe(|| {
        let _built = build_app_api_menu_item(&prep[0]).expect("build item");
        assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 3);
        panic!("simulated C-unwind");
    }));
    assert!(res.is_err());
    assert_eq!(LIVE_TEST_ALLOCS.load(Ordering::SeqCst), 0);
    assert_eq!(registry::pending_slot_count(), 0);

    // 2. `SearchQueryRestoreGuard` restores original bytes if serializer unwinds.
    let mut query = [0u8; 0x160];
    query[SEARCH_SORT_OFF] = 0;
    query[SEARCH_INCLUDE_NSFW_OFF] = 2;
    let policy = SearchQueryPolicy {
        include_nsfw: Some(true),
        sort: SearchSortMode::Oldest,
    };
    let res2 = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `query` stays live until after `catch_unwind`.
        let _guard = unsafe {
            let saved = apply_search_query_policy(query.as_mut_ptr(), policy);
            SearchQueryRestoreGuard::new(query.as_mut_ptr(), saved)
        };
        assert_eq!(query[SEARCH_SORT_OFF], 1);
        assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 1);
        panic!("simulated serializer unwind");
    }));
    assert!(res2.is_err());
    assert_eq!(query[SEARCH_SORT_OFF], 0);
    assert_eq!(query[SEARCH_INCLUDE_NSFW_OFF], 2);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn arm64_motion_detour_abi_matches_explicit_x0_out_and_s0_progress() {
    use std::sync::atomic::AtomicUsize;

    use phencord_hook::InlineHook;

    static ORIG_ENTER: AtomicUsize = AtomicUsize::new(0);
    static ORIG_EXIT: AtomicUsize = AtomicUsize::new(0);
    static SEEN_ENTER_APP: AtomicUsize = AtomicUsize::new(0);
    static SEEN_EXIT_PROGRESS_BITS: AtomicUsize = AtomicUsize::new(0);

    #[inline(never)]
    extern "C" fn fake_motion_enter(
        out: *mut u8,
        a1: usize,
        a2: usize,
        kind: u8,
        a4: u8,
        a5: u8,
        elem: *const u8,
        win: usize,
        app: usize,
    ) {
        SEEN_ENTER_APP.store(app ^ win ^ a1 ^ a2 ^ (a4 as usize) ^ (a5 as usize), Ordering::SeqCst);
        // SAFETY: test buffers `out` and `elem` are 32-byte aligned arrays.
        unsafe {
            std::ptr::copy_nonoverlapping(elem, out, 32);
            *out = kind;
        }
    }

    #[inline(never)]
    extern "C" fn fake_motion_exit(
        out: *mut u8,
        a1: usize,
        a2: usize,
        kind: u8,
        progress: f32,
        b1: u8,
        b2: u8,
        elem: *const u8,
    ) {
        SEEN_EXIT_PROGRESS_BITS.store(
            (progress.to_bits() as usize) ^ a1 ^ a2 ^ (b1 as usize) ^ (b2 as usize),
            Ordering::SeqCst,
        );
        // SAFETY: test buffers `out` and `elem` are 32-byte aligned arrays.
        unsafe {
            std::ptr::copy_nonoverlapping(elem, out, 32);
            *out = kind;
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "C-unwind" fn enter_detour(
        out: *mut u8,
        a1: usize,
        a2: usize,
        kind: u8,
        a4: u8,
        a5: u8,
        elem: *const u8,
        win: usize,
        app: usize,
    ) {
        let eff = super::extras::effective_motion_kind(kind);
        type FnTy =
            unsafe extern "C-unwind" fn(*mut u8, usize, usize, u8, u8, u8, *const u8, usize, usize);
        // SAFETY: `ORIG_ENTER` holds the trampoline published by `attach_into`.
        unsafe {
            let orig: FnTy = std::mem::transmute(ORIG_ENTER.load(Ordering::Acquire));
            orig(out, a1, a2, eff, a4, a5, elem, win, app);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe extern "C-unwind" fn exit_detour(
        out: *mut u8,
        a1: usize,
        a2: usize,
        kind: u8,
        progress: f32,
        b1: u8,
        b2: u8,
        elem: *const u8,
    ) {
        let eff = super::extras::effective_motion_kind(kind);
        type FnTy = unsafe extern "C-unwind" fn(*mut u8, usize, usize, u8, f32, u8, u8, *const u8);
        // SAFETY: `ORIG_EXIT` holds the trampoline published by `attach_into`.
        unsafe {
            let orig: FnTy = std::mem::transmute(ORIG_EXIT.load(Ordering::Acquire));
            orig(out, a1, a2, eff, progress, b1, b2, elem);
        }
    }

    let _g = MenuTestGuard::new();
    super::set_motion_fade_disabled("betterSettings", true);

    // SAFETY: attaching temporary detours to local `#[inline(never)]` functions for ABI proof.
    let _h_enter = unsafe {
        InlineHook::attach_into(
            fake_motion_enter as *const () as usize,
            enter_detour as *const () as usize,
            &ORIG_ENTER,
        )
        .expect("attach fake_motion_enter")
    };
    // SAFETY: attaching temporary detour to local `#[inline(never)]` function.
    let _h_exit = unsafe {
        InlineHook::attach_into(
            fake_motion_exit as *const () as usize,
            exit_detour as *const () as usize,
            &ORIG_EXIT,
        )
        .expect("attach fake_motion_exit")
    };

    let elem = [0x5Au8; 32];
    let mut out_enter = [0u8; 32];
    fake_motion_enter(
        out_enter.as_mut_ptr(),
        0x11,
        0x22,
        2,
        0x03,
        0x04,
        elem.as_ptr(),
        0x7777,
        0x8888,
    );
    assert_eq!(out_enter[0], 0);
    assert_eq!(&out_enter[1..], &elem[1..]);
    assert_eq!(
        SEEN_ENTER_APP.load(Ordering::SeqCst),
        0x8888 ^ 0x7777 ^ 0x11 ^ 0x22 ^ 0x03 ^ 0x04
    );

    let mut out_exit = [0u8; 32];
    let prog = 0.625f32;
    fake_motion_exit(
        out_exit.as_mut_ptr(),
        0x33,
        0x44,
        2,
        prog,
        0x05,
        0x06,
        elem.as_ptr(),
    );
    assert_eq!(out_exit[0], 0);
    assert_eq!(&out_exit[1..], &elem[1..]);
    assert_eq!(
        SEEN_EXIT_PROGRESS_BITS.load(Ordering::SeqCst),
        (prog.to_bits() as usize) ^ 0x33 ^ 0x44 ^ 0x05 ^ 0x06
    );
}

#[test]
fn primary_id_prefers_the_most_specific_target() {
    let mut target = MenuTarget::new(MenuKind::User);
    assert_eq!(target.primary_id(), 0);
    target.guild_id = Some(1);
    assert_eq!(target.primary_id(), 1);
    target.channel_id = Some(2);
    assert_eq!(target.primary_id(), 2);
    target.role_id = Some(3);
    assert_eq!(target.primary_id(), 3);
    target.user_id = Some(4);
    assert_eq!(target.primary_id(), 4);
    target.message_id = Some(5);
    assert_eq!(target.primary_id(), 5);
}

#[test]
fn action_rows_remember_the_menu_they_were_clicked_in() {
    let _g = MenuTestGuard::new();
    let mut target = MenuTarget::new(MenuKind::Guild);
    target.guild_id = Some(42);
    let item = MenuItemSpec::action("server-info", "Server Info", None, "no_such_plugin", 7);
    assert_eq!(item.id, "server-info");
    (item.on_click)(target.clone());
    assert_eq!(clicked_target(), Some(target));
}
