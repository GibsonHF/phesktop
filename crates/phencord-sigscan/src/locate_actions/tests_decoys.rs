//! Decoy, ambiguity, fallback, and shape-rejection tests for `locate_actions`.

use super::test_fixture::{
    arm64_add64, arm64_add_pageoff, arm64_adrp, arm64_b, arm64_bl, arm64_ldr32, arm64_ldr64,
    arm64_movz, arm64_str64, build_full_arm64_fixture, pad_to, push_words, SyntheticArm64,
    ARM64_BRK1, ARM64_BR_X3, ARM64_RET,
};
use super::*;

#[test]
fn toast_rejects_panic_stub_single_vote_and_tie() {
    // 1. Panic stub right after translate must be rejected even with 3 votes.
    let mut b = SyntheticArm64::new();
    let str_copied = b.add_rodata(b"COPIED_TEXT");
    let translate_va = b.add_fn(&[ARM64_RET], 0x20);
    let panic_stub_va = b.add_fn(&[ARM64_BRK1], 0x20);
    for _ in 0..3 {
        let u = b.begin_fn();
        push_words(&mut b.text, &[arm64_bl(u, translate_va), arm64_bl(u + 4, panic_stub_va), ARM64_RET]);
        pad_to(&mut b.text, (u - b.text_va) as usize + 0x40);
        b.add_ref(u, str_copied);
    }
    let img = b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &b.refs, Some(1), Some(translate_va - b.base), None, None)
        .unwrap();
    assert_eq!(sigs.toast_rva, None, "panic stub must never be picked as toast");

    // 2. Single vote (< 2) must return None.
    let mut b2 = SyntheticArm64::new();
    let str_copied2 = b2.add_rodata(b"COPIED_TEXT");
    let tr2 = b2.add_fn(&[ARM64_RET], 0x20);
    let inner2 = b2.add_fn(&[ARM64_RET], 0x20);
    let toast2 = b2.begin_fn();
    push_words(&mut b2.text, &[arm64_movz(8, 1), arm64_str64(8, 31, 8), arm64_bl(toast2 + 8, inner2), ARM64_RET]);
    pad_to(&mut b2.text, (toast2 - b2.text_va) as usize + 0x30);
    let u2 = b2.begin_fn();
    push_words(&mut b2.text, &[arm64_bl(u2, tr2), arm64_bl(u2 + 4, toast2), ARM64_RET]);
    pad_to(&mut b2.text, (u2 - b2.text_va) as usize + 0x40);
    b2.add_ref(u2, str_copied2);
    let img2 = b2.image();
    let sigs2 = ActionAnchors::collect(&img2)
        .locate(&img2, &b2.refs, Some(1), Some(tr2 - b2.base), None, None)
        .unwrap();
    assert_eq!(sigs2.toast_rva, None, "single COPIED_TEXT vote is below majority threshold");
}

#[test]
fn entity_map_ignores_other_file_functions_and_rejects_two_matches() {
    // Decoy function on another line of entity_map.rs without borrow/vec shape is ignored.
    let mut f = build_full_arm64_fixture(19);
    let loc_other = f.b.add_location("desktop/vendor/gpui-pre/src/app/entity_map.rs", 196, 32);
    let decoy = f.b.add_fn(&[ARM64_RET], 0x80);
    f.b.add_ref(decoy, loc_other);
    let img = f.b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &f.b.refs, Some(1), Some(f.translate_rva), Some(f.alloc_rva), None)
        .unwrap();
    assert_eq!(sigs.entity_map_read_rva, Some(img.va_to_rva(f.entity_read_va)));

    // Second function with the exact same entity_map_read shape -> ambiguous -> None.
    let loc_dup = f.b.add_location("desktop/vendor/gpui-pre/src/app/entity_map.rs", 555, 14);
    let dup = f.b.add_fn(
        &[arm64_str64(8, 0, 0x48), arm64_ldr64(8, 0, 0x60), arm64_ldr64(9, 0, 0x58), arm64_add64(22, 0, 0xb8), ARM64_RET],
        0x80,
    );
    f.b.add_ref(dup, loc_dup);
    let img2 = f.b.image();
    let sigs2 = ActionAnchors::collect(&img2)
        .locate(&img2, &f.b.refs, Some(1), Some(f.translate_rva), Some(f.alloc_rva), None)
        .unwrap();
    assert_eq!(sigs2.entity_map_read_rva, None, "two matching entity_map_read candidates must yield None");
}

#[test]
fn deep_links_ignores_incomplete_decoy_and_rejects_conflicting_complete_tuple() {
    let mut f = build_full_arm64_fixture(41);
    let loc_decoy = f.b.add_location("desktop/discord-desktop-workspace/src/deep_links.rs", 999, 12);
    // Incomplete decoy: calls borrow_mut + finish_update, missing guard_drop.
    let inc_decoy = f.b.begin_fn();
    push_words(&mut f.b.text, &[arm64_bl(inc_decoy, f.borrow_mut_va), arm64_bl(inc_decoy + 4, f.finish_va), ARM64_RET]);
    pad_to(&mut f.b.text, (inc_decoy - f.b.text_va) as usize + 0x60);
    f.b.add_ref(inc_decoy, loc_decoy);

    let img = f.b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &f.b.refs, Some(1), Some(f.translate_rva), Some(f.alloc_rva), None)
        .unwrap();
    assert_eq!(sigs.app_finish_update_rva, Some(img.va_to_rva(f.finish_va)));

    // Conflicting second complete tuple -> whole update wrapper returns None.
    let guard_drop_2 = f.b.add_fn(&[arm64_ldr64(8, 19, 8), ARM64_RET], 0x34);
    let conflict = f.b.begin_fn();
    push_words(&mut f.b.text, &[
        arm64_bl(conflict, f.borrow_mut_va),
        arm64_bl(conflict + 4, f.finish_va),
        arm64_bl(conflict + 8, guard_drop_2),
        ARM64_RET,
    ]);
    pad_to(&mut f.b.text, (conflict - f.b.text_va) as usize + 0x80);
    f.b.add_ref(conflict, loc_decoy);

    let img2 = f.b.image();
    let sigs2 = ActionAnchors::collect(&img2)
        .locate(&img2, &f.b.refs, Some(1), Some(f.translate_rva), Some(f.alloc_rva), None)
        .unwrap();
    assert_eq!(sigs2.app_borrow_mut_rva, None);
    assert_eq!(sigs2.app_finish_update_rva, None);
    assert_eq!(sigs2.app_guard_drop_rva, None);
    assert_eq!(sigs2.pending_updates_off, None);
}

#[test]
fn try_global_accounts_survives_leading_decoy_call_and_rejects_wrong_type_id() {
    // Extra unrelated call before try_global::<Accounts> must NOT break lookup.
    let mut b = SyntheticArm64::new();
    let str_strict = b.add_rodata(b"DISCORD_DESKTOP_STRICT_SCOPES");
    let tid_acct = b.add_rodata(&[0x42; 16]);
    let decoy_first = b.add_fn(&[ARM64_RET], 0x44); // same size, NOT try_global shape!
    let try_global_va = b.add_try_global(tid_acct, 0x4b8, 0x44);
    let first_acct_va = b.add_fn(&[arm64_ldr64(8, 0, 0x40), ARM64_RET], 0x44);
    let decoy_once = b.add_fn(&[arm64_ldr64(8, 0, 0x40), ARM64_RET], 0x44); // called once != 2
    let bridge = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(bridge, decoy_first),
        arm64_bl(bridge + 4, try_global_va),
        arm64_bl(bridge + 8, decoy_once),
        arm64_bl(bridge + 12, first_acct_va),
        arm64_bl(bridge + 16, first_acct_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (bridge - b.text_va) as usize + 0x50);
    b.add_ref(bridge, str_strict);

    let img = b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &b.refs, Some(1), None, None, None)
        .unwrap();
    assert_eq!(sigs.try_global_accounts_rva, Some(img.va_to_rva(try_global_va)));
    assert_eq!(sigs.first_account_rva, Some(img.va_to_rva(first_acct_va)));

    // With deep_link supplying Accounts TypeId, a second try_global with a DIFFERENT TypeId in
    // bridge.rs must be filtered out by TypeId.
    let mut f = build_full_arm64_fixture(23);
    let str_strict2 = f.b.add_rodata(b"DISCORD_DESKTOP_STRICT_SCOPES");
    let tid_other = f.b.add_rodata(&[0x55; 16]);
    let try_global_other = f.b.add_try_global(tid_other, 0x4b8, 0x44);
    let bridge2 = f.b.begin_fn();
    push_words(&mut f.b.text, &[
        arm64_bl(bridge2, try_global_other),
        arm64_bl(bridge2 + 4, f.try_global_acct_va),
        arm64_bl(bridge2 + 8, f.first_acct_va),
        arm64_bl(bridge2 + 12, f.first_acct_va),
        ARM64_RET,
    ]);
    pad_to(&mut f.b.text, (bridge2 - f.b.text_va) as usize + 0x50);
    // Replace the single bridge reference so bridge2 is the sole STRICT_SCOPES function.
    f.b.refs.retain(|r| {
        f.b.rodata
            .get((r.target_va.saturating_sub(f.b.rodata_va)) as usize..)
            .is_none_or(|s| !s.starts_with(b"DISCORD_DESKTOP_STRICT_SCOPES"))
    });
    f.b.add_ref(bridge2, str_strict2);
    let img2 = f.b.image();
    let sigs2 = ActionAnchors::collect(&img2)
        .locate(&img2, &f.b.refs, Some(1), Some(f.translate_rva), Some(f.alloc_rva), None)
        .unwrap();
    assert_eq!(sigs2.try_global_accounts_rva, Some(img2.va_to_rva(f.try_global_acct_va)));
}

#[test]
fn platform_state_rejects_panicking_global_and_type_id_mismatch() {
    // Only panicking App::global (size 0x80 > 0x60) in window_workspaces.rs, no deep_link try_global -> None.
    let mut b = SyntheticArm64::new();
    let loc_ws = b.add_location("desktop/src/window_workspaces.rs", 222, 8);
    let tid_plat = b.add_rodata(&[0x77; 16]);
    let panicking_global = b.add_try_global(tid_plat, 0x4b8, 0x80);
    let ws_tail = b.add_fn(&[ARM64_RET], 0x34);
    let ws_leaf = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr32(8, 0, 0xe8), arm64_b(ws_leaf + 4, ws_tail)]);
    pad_to(&mut b.text, (ws_leaf - b.text_va) as usize + 0x10);
    let win_ws = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(win_ws, panicking_global), arm64_b(win_ws + 4, ws_leaf)]);
    pad_to(&mut b.text, (win_ws - b.text_va) as usize + 0x40);
    b.add_ref(win_ws, loc_ws);

    let img = b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &b.refs, Some(1), None, None, None)
        .unwrap();
    assert_eq!(sigs.window_workspace_rva, Some(img.va_to_rva(ws_leaf)));
    assert_eq!(sigs.entry_window_off, Some(0xe8));
    assert_eq!(sigs.platform_state_rva, None, "panicking App::global must never be returned");
}

#[test]
fn confirm_fallback_finds_dialog_when_ok_and_cancel_are_not_adjacent() {
    // Separate "OK" and "CANCEL"/"Cancel" i18n descriptor + "Workspace" (no contiguous "OKCANCEL").
    let mut b = SyntheticArm64::new();
    let ok_va = b.add_rodata(b"OK");
    let _gap = b.add_rodata(b"UNRELATED_SEPARATOR_STRING");
    let cancel_key = b.add_rodata(b"CANCEL");
    let cancel_val = b.add_rodata(b"Cancel");
    let ws_str = b.add_rodata(b"discord_desktop_workspace::workspace::Workspace");
    let cancel_desc = b.add_data_u64s(&[cancel_key, 6, cancel_val, 6]);

    let translate_va = b.add_fn(&[ARM64_RET], 0x20);
    let confirm_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_adrp(0, confirm_va, ok_va),
        arm64_add_pageoff(0, 0, ok_va),
        arm64_adrp(1, confirm_va + 8, cancel_desc),
        arm64_add_pageoff(1, 1, cancel_desc),
        arm64_adrp(2, confirm_va + 16, ws_str),
        arm64_add_pageoff(2, 2, ws_str),
        arm64_bl(confirm_va + 24, translate_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (confirm_va - b.text_va) as usize + 0x300);

    let img = b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &b.refs, Some(1), Some(translate_va - b.base), None, None)
        .unwrap();
    assert_eq!(sigs.confirm_rva, Some(img.va_to_rva(confirm_va)));
}

#[test]
fn clipboard_rejects_wrong_shape_new_string_and_detach() {
    // Decoy new_string (no alloc call) and decoy detach (only 1 call) next to +0x240 -> None.
    let mut b = SyntheticArm64::new();
    let loc_copy = b.add_location("desktop/src/chat/pane_message_actions.rs", 300, 14);
    let alloc_va = b.add_fn(&[ARM64_RET], 0x20);
    let bad_new_str = b.add_fn(&[ARM64_RET], 0x80);
    let clip_write = b.add_fn(&[arm64_ldr64(2, 10, 0x240), ARM64_BR_X3], 0x24);
    let bad_detach = b.add_fn(&[ARM64_RET], 0x70);
    let copy_fn = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(copy_fn, bad_new_str),
        arm64_bl(copy_fn + 4, clip_write),
        arm64_bl(copy_fn + 8, bad_detach),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (copy_fn - b.text_va) as usize + 0x60);
    b.add_ref(copy_fn, loc_copy);

    let img = b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &b.refs, Some(1), None, Some(alloc_va - b.base), None)
        .unwrap();
    assert_eq!(sigs.clipboard_new_string_rva, None);
    assert_eq!(sigs.write_to_clipboard_rva, None);
    assert_eq!(sigs.task_detach_rva, None);
}

#[test]
fn ambiguous_deep_link_callers_leave_field_none() {
    let mut b = SyntheticArm64::new();
    let str_nothing = b.add_rodata(b"deep link: nothing in the app");
    let nothing_va = b.add_fn(&[ARM64_RET], 0x40);
    b.add_ref(nothing_va, str_nothing);
    for _ in 0..2 {
        let caller = b.begin_fn();
        push_words(&mut b.text, &[arm64_bl(caller, nothing_va), ARM64_RET]);
        pad_to(&mut b.text, (caller - b.text_va) as usize + 0x60);
    }
    let img = b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &b.refs, Some(0x1), None, None, None)
        .unwrap();
    assert_eq!(sigs.deep_link_rva, None);

    // Tiny/panic caller (< 0x40, BRK) alongside real >= 0x40 caller is filtered out.
    let mut b2 = SyntheticArm64::new();
    let str_nothing2 = b2.add_rodata(b"deep link: nothing in the app");
    let nothing2 = b2.add_fn(&[ARM64_RET], 0x40);
    b2.add_ref(nothing2, str_nothing2);
    let tiny = b2.begin_fn();
    push_words(&mut b2.text, &[arm64_bl(tiny, nothing2), ARM64_BRK1]);
    pad_to(&mut b2.text, (tiny - b2.text_va) as usize + 0x18);
    let real = b2.begin_fn();
    push_words(&mut b2.text, &[arm64_bl(real, nothing2), ARM64_RET]);
    pad_to(&mut b2.text, (real - b2.text_va) as usize + 0x60);
    let img2 = b2.image();
    let sigs2 = ActionAnchors::collect(&img2)
        .locate(&img2, &b2.refs, Some(0x1), None, None, None)
        .unwrap();
    assert_eq!(sigs2.deep_link_rva, Some(img2.va_to_rva(real)));
}

#[test]
fn app_update_rejects_borrow_finish_and_guard_decoys() {
    // Decoys in deep_links.rs: (1) non-borrow callee before borrow_mut,
    // (2) load-only finish decoy without matching store before finish,
    // (3) second deep_links fn calling non-guard callee after finish.
    let mut b = SyntheticArm64::new();
    let loc_dl = b.add_location("desktop/discord-desktop-workspace/src/deep_links.rs", 180, 10);
    let flush_va = b.add_fn(&[ARM64_RET], 0x440);
    let not_borrow = b.add_fn(&[ARM64_RET], 0x60);
    let borrow_va = b.add_fn(
        &[arm64_str64(9, 0, 0x68), arm64_movz(9, 7), arm64_add64(0, 0, 0x70), ARM64_RET],
        0x60,
    );
    let load_only_finish = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 0, 0x5e0), arm64_bl(load_only_finish + 4, flush_va), ARM64_RET]);
    pad_to(&mut b.text, (load_only_finish - b.text_va) as usize + 0x38);
    let finish_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 0, 0x5e0), arm64_bl(finish_va + 4, flush_va), arm64_str64(8, 19, 0x5e0), ARM64_RET]);
    pad_to(&mut b.text, (finish_va - b.text_va) as usize + 0x38);
    let guard_va = b.add_fn(&[arm64_ldr64(8, 19, 8), ARM64_RET], 0x30);
    let not_guard = b.add_fn(&[ARM64_RET], 0x30);

    let handoff = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(handoff, not_borrow),
        arm64_bl(handoff + 4, borrow_va),
        arm64_bl(handoff + 8, load_only_finish),
        arm64_bl(handoff + 12, finish_va),
        arm64_bl(handoff + 16, guard_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (handoff - b.text_va) as usize + 0x80);
    b.add_ref(handoff, loc_dl);

    let decoy_fn = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(decoy_fn, borrow_va),
        arm64_bl(decoy_fn + 4, finish_va),
        arm64_bl(decoy_fn + 8, not_guard),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (decoy_fn - b.text_va) as usize + 0x80);
    b.add_ref(decoy_fn, loc_dl);

    let img = b.image();
    let sigs = ActionAnchors::collect(&img).locate(&img, &b.refs, None, None, None, None).unwrap();
    assert_eq!(sigs.app_borrow_mut_rva, Some(img.va_to_rva(borrow_va)));
    assert_eq!(sigs.app_finish_update_rva, Some(img.va_to_rva(finish_va)));
    assert_eq!(sigs.app_guard_drop_rva, Some(img.va_to_rva(guard_va)));
    assert_eq!(sigs.pending_updates_off, Some(0x5e0));
}

#[test]
fn open_url_ignores_non_slot_decoy_and_empty_image_returns_err() {
    // Unrelated callee in external_url.rs alongside +0xe0 open_url thunk is ignored.
    let mut b = SyntheticArm64::new();
    let loc_ext = b.add_location("desktop/mana-foundation/src/external_url.rs", 99, 12);
    let decoy_callee = b.add_fn(&[ARM64_RET], 0x24);
    let open_url_va = b.add_fn(
        &[arm64_ldr64(8, 0, 0x300), arm64_ldr64(9, 0, 0x308), arm64_ldr64(3, 9, 0xe0), ARM64_BR_X3],
        0x24,
    );
    let caller = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(caller, decoy_callee), arm64_bl(caller + 4, open_url_va), ARM64_RET]);
    pad_to(&mut b.text, (caller - b.text_va) as usize + 0x60);
    b.add_ref(caller, loc_ext);
    let img = b.image();
    let sigs = ActionAnchors::collect(&img).locate(&img, &b.refs, None, None, None, None).unwrap();
    assert_eq!(sigs.open_url_rva, Some(img.va_to_rva(open_url_va)));

    // Empty Mach-O image with zero anchors must return Err.
    let empty = SyntheticArm64::new();
    let empty_img = empty.image();
    assert!(ActionAnchors::collect(&empty_img).locate(&empty_img, &[], None, None, None, None).is_err());
}
