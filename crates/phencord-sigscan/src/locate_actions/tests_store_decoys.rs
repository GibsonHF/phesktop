//! Ambiguity and decoy fail-closed unit tests for store, REST, and ops/files locators.


use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef, PointerMode, Section};
use crate::locate_actions::ActionAnchors;

use super::test_fixture::{
    arm64_add64, arm64_bl, arm64_ldr64, arm64_movz, pad_to, push_words, SyntheticArm64, ARM64_RET,
};
use super::tests_store::{
    add_fn_sized, arm64_cmp64, arm64_eor_bit63, arm64_ldaddl, arm64_sub64, arm64_umaddl,
    emit_adrp_add_ref, finish_fn_sized,
};

#[test]
fn rest_locators_fail_closed_on_ambiguous_routes_json_drop_and_store_offset() {
    let mut b = SyntheticArm64::new();
    let s_users = b.add_rodata(b"/users/@me/meaningfully-online");
    let s_debug = b.add_rodata(b"/auth/sessions/debug/notifications");
    let loc_sku = b.add_location("crates/api/src/checkout_sku_record.rs", 99, 1);
    let s_lock_order =
        b.add_rodata(b"a cache lock while this thread holds a lock ordered after the cache");
    let s_dl = b.add_rodata(b"no Downloads folder");

    let alloc_va = b.add_fn(&[ARM64_RET], 0x20);
    let drop_noop = b.add_fn(&[ARM64_RET], 0x20);
    let save_va = b.add_fn(&[ARM64_RET], 0x40);
    b.add_ref(save_va, s_dl);

    // Ambiguous `/users/@me/meaningfully-online`: two distinct callers -> route helpers must be None.
    for _ in 0..2 {
        let f = b.add_fn(&[ARM64_RET], 0x40);
        b.add_ref(f, s_users);
    }
    let dbg_f = b.add_fn(&[ARM64_RET], 0x40);
    b.add_ref(dbg_f, s_debug);

    // Ambiguous `serde_json::Value::drop`: two distinct matching callees -> must return None.
    let drop_a = add_fn_sized(
        &mut b,
        &[arm64_eor_bit63(8, 8), arm64_cmp64(8, 3), arm64_cmp64(8, 4)],
        0x34,
    );
    let drop_b = add_fn_sized(
        &mut b,
        &[arm64_eor_bit63(9, 9), arm64_cmp64(9, 3), arm64_cmp64(9, 4)],
        0x34,
    );
    let sku = b.begin_fn();
    let p = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(p, drop_a), arm64_bl(p + 4, drop_b)]);
    finish_fn_sized(&mut b, sku, 0x40);
    b.add_ref(sku, loc_sku);

    // Valid lock pair, but `typing_poll` loads TWO different `client_store_off` candidates before
    // `read_lock` (`0x788` and `0x798`) -> `only(store_offs)` must fail closed to None!
    let enter_va = add_fn_sized(&mut b, &[], 0x40);
    b.add_ref(enter_va, s_lock_order);
    let read_unlock = add_fn_sized(&mut b, &[arm64_ldaddl(8, 8, 0), arm64_cmp64(8, 0x12)], 0x90);
    let read_lock = b.begin_fn();
    let lp = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_add64(9, 8, 0x10), arm64_bl(lp + 4, enter_va), arm64_bl(lp + 8, read_unlock)]);
    finish_fn_sized(&mut b, read_lock, 0xc0);

    let err_drop = add_fn_sized(
        &mut b,
        &[arm64_sub64(8, 8, 2), arm64_cmp64(8, 1), arm64_cmp64(8, 3)],
        0x140,
    );
    let typing_poll = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 19, 0x788)]);
    let c1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(c1, read_lock), arm64_ldr64(8, 19, 0x798)]);
    let c2 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(c2, read_lock), arm64_bl(c2 + 4, err_drop)]);
    finish_fn_sized(&mut b, typing_poll, 0x80);
    let vt = b.add_data_u64s(&[drop_noop, 0x40, 8, typing_poll]);
    let spawn = add_fn_sized(&mut b, &[], 0x50);
    let join_drop = add_fn_sized(&mut b, &[], 0x50);
    let trigger = b.begin_fn();
    let ap = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(ap, alloc_va)]);
    emit_adrp_add_ref(&mut b, 3, vt);
    let sp = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(sp, spawn), arm64_bl(sp + 4, join_drop)]);
    finish_fn_sized(&mut b, trigger, 0x80);

    let img = b.image();
    let anchors = ActionAnchors::collect(&img);
    let sigs = anchors
        .locate_all_actions(
            &img,
            &b.refs,
            None,
            None,
            Some(alloc_va - b.base),
            None,
            None,
            Some(trigger - b.base),
        )
        .expect("scan succeeds via save_to_downloads");

    assert_eq!(sigs.rest.request_rva, None);
    assert_eq!(sigs.rest.options_default_rva, None);
    assert_eq!(sigs.rest.json_value_drop_rva, None);
    assert_eq!(sigs.rest.client_store_off, None);
    assert_eq!(sigs.rest.client_http_off, None);
    assert_eq!(sigs.rest.http_error_drop_rva, Some(img.va_to_rva(err_drop)));
}

#[test]
fn store_locators_fail_closed_on_ambiguous_lock_and_tied_caller_offsets() {
    let mut b = SyntheticArm64::new();
    let s_lock_order =
        b.add_rodata(b"a cache lock while this thread holds a lock ordered after the cache");
    let loc_cm_get = b.add_location("crates/state-core/src/channel_map.rs", 500, 25);

    // Two functions referencing `CACHE_LOCK_ORDER_MSG` -> lock/unlock must both be None.
    for _ in 0..2 {
        let f = b.add_fn(&[ARM64_RET], 0x40);
        b.add_ref(f, s_lock_order);
    }

    // Valid `user_get`, but callers vote 3 vs 3 for two different offsets -> `users_off` must be None.
    let user_get = b.add_fn(
        &[arm64_ldr64(8, 0, 0x30), arm64_movz(9, 0x90), arm64_umaddl(8, 10, 9, 11), ARM64_RET],
        0x100,
    );
    b.add_ref(user_get, loc_cm_get);
    for off in [0x1aa0u32, 0x1aa0, 0x1aa0, 0x1ab0, 0x1ab0, 0x1ab0] {
        let caller = b.begin_fn();
        push_words(&mut b.text, &[arm64_movz(8, off)]);
        let pc = b.text_va + b.text.len() as u64;
        push_words(&mut b.text, &[arm64_bl(pc, user_get), ARM64_RET]);
        pad_to(&mut b.text, (caller - b.text_va) as usize + 0x40);
    }

    let img = b.image();
    let anchors = ActionAnchors::collect(&img);
    let sigs = anchors
        .locate_all_actions(&img, &b.refs, None, None, None, None, None, None)
        .expect("scan succeeds via user_get");

    assert_eq!(sigs.store.read_lock_rva, None);
    assert_eq!(sigs.store.read_unlock_rva, None);
    assert_eq!(sigs.store.user_get_rva, Some(img.va_to_rva(user_get)));
    assert_eq!(sigs.store.users_off, None, "tied caller votes must fail closed");
}

#[test]
fn ops_locators_fail_closed_on_ambiguous_downloads_host_thunks_vtable_and_nav() {
    let mut b = SyntheticArm64::new();
    let s_dl = b.add_rodata(b"no Downloads folder");
    let s_okcancel = b.add_rodata(b"OKCANCEL");
    let s_nothing = b.add_rodata(b"deep link: nothing in the app");
    let loc_mv = b.add_location("desktop/discord-desktop-app-api/src/media_viewer.rs", 999, 5);
    let loc_ch_a = b.add_location("desktop/discord-desktop-channel-list/src/channel_menu.rs", 10, 1);
    let loc_ch_b = b.add_location("desktop/discord-desktop-channel-list/src/channel_menu.rs", 20, 1);
    let loc_read_ack = b.add_location("crates/client/src/ops/read_ack.rs", 30, 1);
    let loc_nav_a = b.add_location("desktop/discord-desktop-app-api/src/nav.rs", 40, 1);
    let loc_nav_b = b.add_location("desktop/discord-desktop-app-api/src/nav.rs", 50, 1);
    let s_st_mob = b.add_rodata(b"STATUS_ONLINE_MOBILE");
    let s_st_inv = b.add_rodata(b"STATUS_INVISIBLE");

    let confirm_va = b.add_fn(&[ARM64_RET], 0x280);
    b.add_ref(confirm_va, s_okcancel);
    let drop_noop = b.add_fn(&[ARM64_RET], 0x20);
    let key_inner = b.add_fn(&[ARM64_RET], 0x20);
    let shared_client = b.add_fn(&[arm64_add64(0, 0, 0x20), ARM64_RET], 8);
    let account_key = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 0, 0x30), arm64_add64(1, 0, 0x20), super::test_fixture::arm64_b(account_key + 8, key_inner)]);
    pad_to(&mut b.text, (account_key - b.text_va) as usize + 0x10);
    let nothing = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(nothing, account_key), arm64_bl(nothing + 4, shared_client), ARM64_RET]);
    pad_to(&mut b.text, (nothing - b.text_va) as usize + 0x40);
    b.add_ref(nothing, s_nothing);

    // 1. Ambiguous `no Downloads folder` -> save_to_downloads_rva == None.
    for _ in 0..2 {
        let dup = b.add_fn(&[ARM64_RET], 0x40);
        b.add_ref(dup, s_dl);
    }

    // 2. Host table registering TWO `media_viewer.rs` thunks -> fetch_attachment_rva == None.
    let mv_fn = b.add_fn(&[ARM64_RET], 0x50);
    b.add_ref(mv_fn, loc_mv);
    let mut thunks = Vec::new();
    for _ in 0..2 {
        let th = b.begin_fn();
        let p = b.text_va + b.text.len() as u64;
        push_words(&mut b.text, &[arm64_bl(p, mv_fn), ARM64_RET]);
        pad_to(&mut b.text, (th - b.text_va) as usize + 0x38);
        thunks.push(th);
    }
    let host_builder = b.begin_fn();
    emit_adrp_add_ref(&mut b, 8, confirm_va);
    emit_adrp_add_ref(&mut b, 9, thunks[0]);
    emit_adrp_add_ref(&mut b, 10, thunks[1]);
    push_words(&mut b.text, &[ARM64_RET]);
    pad_to(&mut b.text, (host_builder - b.text_va) as usize + 0x60);

    // 3. `mark_channel_read` vtable with non-power-of-two align (12) -> must reject!
    let ch_poll = b.add_fn(&[ARM64_RET], 0x80);
    b.add_ref(ch_poll, loc_ch_a);
    b.add_ref(ch_poll, loc_read_ack);
    let bad_vt = b.add_data_u64s(&[drop_noop, 0x198, 12, ch_poll]);
    let ch_spawn = b.begin_fn();
    emit_adrp_add_ref(&mut b, 8, bad_vt);
    push_words(&mut b.text, &[ARM64_RET]);
    pad_to(&mut b.text, (ch_spawn - b.text_va) as usize + 0x60);
    let ch_detach = b.add_fn(&[ARM64_RET], 0x60);
    let ch_handler = b.begin_fn();
    emit_adrp_add_ref(&mut b, 4, loc_ch_a);
    let p1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(p1, ch_spawn)]);
    emit_adrp_add_ref(&mut b, 4, loc_ch_b);
    let p2 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(p2, ch_detach), ARM64_RET]);
    pad_to(&mut b.text, (ch_handler - b.text_va) as usize + 0x90);

    // 4. Two `nav.rs` functions calling both `account_key` and `shared_client` -> pick_status == None.
    for _ in 0..2 {
        let nav_fn = b.begin_fn();
        emit_adrp_add_ref(&mut b, 4, loc_nav_a);
        let p = b.text_va + b.text.len() as u64;
        push_words(&mut b.text, &[arm64_bl(p, account_key), arm64_bl(p + 4, shared_client)]);
        emit_adrp_add_ref(&mut b, 4, loc_nav_b);
        push_words(&mut b.text, &[ARM64_RET]);
        pad_to(&mut b.text, (nav_fn - b.text_va) as usize + 0x140);
    }

    // Valid status_label so scan succeeds overall.
    let status_label = b.add_fn(&[ARM64_RET], 0x60);
    b.add_ref(status_label, s_st_mob);
    b.add_ref(status_label, s_st_inv);

    let img = b.image();
    let anchors = ActionAnchors::collect(&img);
    let sigs = anchors
        .locate_all_actions(&img, &b.refs, None, None, None, None, None, None)
        .expect("scan succeeds via status_label");

    assert_eq!(sigs.ops.save_to_downloads_rva, None);
    assert_eq!(sigs.ops.fetch_attachment_rva, None);
    assert_eq!(sigs.ops.mark_channel_read_spawn_rva, None);
    assert_eq!(sigs.ops.mark_channel_read_detach_rva, None);
    assert_eq!(sigs.ops.mark_channel_read_fut_size, None);
    assert_eq!(sigs.ops.pick_status_rva, None);
    assert_eq!(sigs.ops.status_label_rva, Some(img.va_to_rva(status_label)));
}

#[test]
fn x64_channel_map_rejects_insert_and_get_mut_decoys_even_with_shifted_lines() {
    let run = |line_shift: u32| {
        let base = 0x1_4000_0000u64;
        let text_va = base + 0x1000;
        let ro_va = base + 0x10_0000;
        let data_va = base + 0x20_0000;
        let path = b"crates\\state-core\\src\\channel_map.rs";
        let mut rodata = Vec::new();
        let str_va = ro_va;
        rodata.extend_from_slice(path);
        while !rodata.len().is_multiple_of(8) {
            rodata.push(0);
        }

        let mut data = Vec::new();
        let mut add_loc = |line: u32| -> u64 {
            let va = data_va + data.len() as u64;
            data.extend_from_slice(&str_va.to_le_bytes());
            data.extend_from_slice(&(path.len() as u64).to_le_bytes());
            data.extend_from_slice(&line.to_le_bytes());
            data.extend_from_slice(&25u32.to_le_bytes());
            va
        };
        let loc_get = add_loc(247 + line_shift);
        let loc_mut = add_loc(258 + line_shift);
        let loc_ins = add_loc(273 + line_shift);

        let mut text = Vec::new();
        let mut starts = Vec::new();
        let mut refs = Vec::new();
        let mut add_x64_fn = |head: &[u8], stride_seq: &[u8], loc: u64| -> u64 {
            let va = text_va + text.len() as u64;
            starts.push(va);
            text.extend_from_slice(head);
            text.extend_from_slice(stride_seq);
            while (text_va + text.len() as u64 - va) < 0x13b {
                text.push(0x90);
            }
            text.push(0xc3);
            refs.push(CodeRef { insn_va: va, target_va: loc });
            va
        };

        let cmp_items_30 = [0x48, 0x83, 0x79, 0x30, 0x00]; // cmp qword ptr [rcx+0x30], 0
        let insert_head = [0x48, 0x8b, 0x71, 0x10]; // mov rsi, [rcx+0x10] (no +0x30 check!)
        let stride_90 = [0x48, 0x8d, 0x0c, 0xc9, 0x48, 0xc1, 0xe1, 0x04]; // lea rcx,[rcx+rcx*8]; shl rcx,4
        let stride_c0 = [0x48, 0x8d, 0x0c, 0x49, 0x48, 0xc1, 0xe1, 0x06]; // lea rcx,[rcx+rcx*2]; shl rcx,6

        let user_get = add_x64_fn(&cmp_items_30, &stride_90, loc_get);
        let chan_get = add_x64_fn(&cmp_items_30, &stride_c0, loc_get);
        let _chan_mut_decoy = add_x64_fn(&cmp_items_30, &stride_c0, loc_mut);
        let _user_ins_decoy = add_x64_fn(&insert_head, &stride_90, loc_ins);
        let _chan_ins_decoy = add_x64_fn(&insert_head, &stride_c0, loc_ins);

        let img = BinaryImage {
            format: BinaryFormat::Pe,
            arch: Arch::X64,
            base_va: base,
            slide: 0,
            text: Section { name: ".text".to_owned(), va: text_va, bytes: &text, executable: true },
            rodata: vec![Section { name: ".rdata".to_owned(), va: ro_va, bytes: &rodata, executable: false }],
            data: vec![Section { name: ".data".to_owned(), va: data_va, bytes: &data, executable: false }],
            function_starts: starts,
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        };
        let anchors = ActionAnchors::collect(&img);
        let sigs = anchors
            .locate_all_actions(&img, &refs, None, None, None, None, None, None)
            .expect("PE x64 channel_map scan succeeds");
        (sigs.store.user_get_rva, sigs.store.channel_get_rva, img.va_to_rva(user_get), img.va_to_rva(chan_get))
    };

    let (u0, c0, eu, ec) = run(0);
    let (u37, c37, _, _) = run(37);
    assert_eq!(u0, Some(eu));
    assert_eq!(c0, Some(ec));
    assert_eq!((u0, c0), (u37, c37));
}

#[test]
fn voice_guilds_off_picks_unique_hashmap_cluster_when_sibling_callee_has_other_offsets() {
    let mut b = SyntheticArm64::new();
    let s_vsu = b.add_rodata(b"VOICE_STATE_UPDATE");
    let s_other = b.add_rodata(b"MESSAGE_ACK");

    // Sibling large callee touching an unrelated pair (`0x2d38`, `0x2d48`).
    let decoy_d1 = add_fn_sized(
        &mut b,
        &[arm64_ldr64(8, 19, 0x2d38), arm64_ldr64(9, 19, 0x2d48)],
        0x440,
    );
    // Real `voice_guilds` HashMap callee touching 4 consecutive `u64` fields (`0x2f48..=0x2f60`).
    let vg_d1 = add_fn_sized(
        &mut b,
        &[
            arm64_ldr64(8, 19, 0x2f48),
            arm64_ldr64(9, 19, 0x2f50),
            arm64_ldr64(10, 19, 0x2f58),
            arm64_ldr64(11, 19, 0x2f60),
        ],
        0x440,
    );
    let gw_voice = b.begin_fn();
    let p = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(p, decoy_d1), arm64_bl(p + 4, vg_d1)]);
    finish_fn_sized(&mut b, gw_voice, 0x90);
    let gw_other = add_fn_sized(&mut b, &[], 0x40);

    b.add_data_u64s(&[s_other, 11, gw_other, s_vsu, 18, gw_voice]);

    let img = b.image();
    let anchors = ActionAnchors::collect(&img);
    let sigs = anchors
        .locate_all_actions(&img, &b.refs, None, None, None, None, None, None)
        .expect("voice_guilds scan succeeds");
    assert_eq!(sigs.store.voice_guilds_off, Some(0x2f48));
}
