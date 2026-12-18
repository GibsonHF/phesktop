//! Line-shift-invariant unit tests for store, REST, and ops/files signature locators.

use crate::locate::SCAN_SCHEMA_VERSION;
use crate::locate_actions::{ActionAnchors, ActionSigs, OpsActionSigs, RestActionSigs, StoreActionSigs};

use super::test_fixture::{
    arm64_add64, arm64_add_pageoff, arm64_adrp, arm64_b, arm64_bl, arm64_ldr64, arm64_movz,
    pad_to, push_words, SyntheticArm64, ARM64_NOP, ARM64_RET,
};

pub(super) fn arm64_sub64(rd: u32, rn: u32, imm: u32) -> u32 {
    0xd100_0000 | (imm << 10) | (rn << 5) | rd
}
pub(super) fn arm64_cmp64(rn: u32, imm: u32) -> u32 {
    0xf100_001f | (imm << 10) | (rn << 5)
}
pub(super) fn arm64_eor_bit63(rd: u32, rn: u32) -> u32 {
    0xd241_0000 | (rn << 5) | rd
}
pub(super) fn arm64_ldaddl(rs: u32, rt: u32, rn: u32) -> u32 {
    0xf860_0000 | (rs << 16) | (rn << 5) | rt
}
pub(super) fn arm64_umaddl(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 {
    0x9ba0_0000 | (rm << 16) | (ra << 10) | (rn << 5) | rd
}
pub(super) fn arm64_mov_reg(rd: u32, rm: u32) -> u32 {
    0xaa00_03e0 | (rm << 16) | rd
}

pub(super) fn emit_adrp_add_ref(b: &mut SyntheticArm64, rd: u32, target: u64) {
    let pc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_adrp(rd, pc, target), arm64_add_pageoff(rd, rd, target)]);
    b.add_ref(pc, target);
}

pub(super) fn add_fn_sized(b: &mut SyntheticArm64, head: &[u32], total_bytes: usize) -> u64 {
    let va = b.begin_fn();
    push_words(&mut b.text, head);
    let end_without_ret = (va - b.text_va) as usize + total_bytes.saturating_sub(4);
    pad_to(&mut b.text, end_without_ret);
    push_words(&mut b.text, &[ARM64_RET]);
    va
}

pub(super) fn finish_fn_sized(b: &mut SyntheticArm64, va: u64, total_bytes: usize) {
    let end_without_ret = (va - b.text_va) as usize + total_bytes.saturating_sub(4);
    pad_to(&mut b.text, end_without_ret);
    push_words(&mut b.text, &[ARM64_RET]);
}

fn add_gw_entry(b: &mut SyntheticArm64, name: &str, handler_va: u64) {
    let s_va = b.add_rodata(name.as_bytes());
    b.add_data_u64s(&[s_va, name.len() as u64, handler_va]);
}

struct FullStoreFixture {
    b: SyntheticArm64,
    alloc_rva: u64,
    parse_json_rva: u64,
    trigger_typing_rva: u64,
    // Expected REST
    request_va: u64,
    opts_default_va: u64,
    opts_drop_va: u64,
    boxed_drop_va: u64,
    resp_drop_va: u64,
    json_drop_va: u64,
    http_err_drop_va: u64,
    client_spawn_va: u64,
    join_drop_va: u64,
    // Expected store
    read_lock_va: u64,
    read_unlock_va: u64,
    user_get_va: u64,
    chan_get_va: u64,
    guild_get_va: u64,
    // Expected ops
    save_dl_va: u64,
    fetch_att_va: u64,
    ch_spawn_va: u64,
    ch_detach_va: u64,
    guild_spawn_va: u64,
    guild_detach_va: u64,
    pick_status_va: u64,
    status_label_va: u64,
}

fn build_store_rest_ops_arm64_fixture(line_shift: u32) -> FullStoreFixture {
    let mut b = SyntheticArm64::new();

    let s_users = b.add_rodata(b"/users/@me/meaningfully-online");
    let s_debug = b.add_rodata(b"/auth/sessions/debug/notifications");
    let loc_sku = b.add_location("crates/api/src/checkout_sku_record.rs", 42 + line_shift, 1);
    let s_lock_order =
        b.add_rodata(b"a cache lock while this thread holds a lock ordered after the cache");
    let loc_cm_get = b.add_location("crates/state-core/src/channel_map.rs", 247 + line_shift, 25);
    let loc_cm_mut = b.add_location("crates/state-core/src/channel_map.rs", 258 + line_shift, 61);
    let s_dl = b.add_rodata(b"no Downloads folder");
    let s_okcancel = b.add_rodata(b"OKCANCEL");
    let s_nothing = b.add_rodata(b"deep link: nothing in the app");
    let loc_mv_a = b.add_location("desktop/discord-desktop-app-api/src/media_viewer.rs", 965 + line_shift, 5);
    let loc_mv_decoy = b.add_location("desktop/discord-desktop-app-api/src/media_viewer.rs", 576 + line_shift, 5);
    let loc_ch_a = b.add_location("desktop/discord-desktop-channel-list/src/channel_menu.rs", 1048 + line_shift, 9);
    let loc_ch_b = b.add_location("desktop/discord-desktop-channel-list/src/channel_menu.rs", 1051 + line_shift, 9);
    let loc_ch_decoy = b.add_location("desktop/discord-desktop-channel-list/src/channel_menu.rs", 400 + line_shift, 9);
    let loc_read_ack = b.add_location("crates/client/src/ops/read_ack.rs", 88 + line_shift, 5);
    let loc_rail_a = b.add_location("desktop/discord-desktop-guild-rail/src/rail/menus.rs", 44 + line_shift, 9);
    let loc_rail_b = b.add_location("desktop/discord-desktop-guild-rail/src/rail/menus.rs", 47 + line_shift, 9);
    let loc_read_states = b.add_location("crates/client/src/ops/read_states.rs", 60 + line_shift, 5);
    let loc_nav_a = b.add_location("desktop/discord-desktop-app-api/src/nav.rs", 1650 + line_shift, 5);
    let loc_nav_b = b.add_location("desktop/discord-desktop-app-api/src/nav.rs", 1656 + line_shift, 5);
    let s_st_mob = b.add_rodata(b"STATUS_ONLINE_MOBILE");
    let s_st_inv = b.add_rodata(b"STATUS_INVISIBLE");

    let alloc_va = add_fn_sized(&mut b, &[], 0x20);
    let parse_json_va = add_fn_sized(&mut b, &[], 0x40);
    let ret_snip = b.add_fn(&[ARM64_NOP, ARM64_RET], 8);
    let drop_noop = add_fn_sized(&mut b, &[], 0x20);

    // Core anchors needed by ops (confirm, account_key, shared_client).
    let confirm_va = add_fn_sized(&mut b, &[], 0x280);
    b.add_ref(confirm_va, s_okcancel);
    let key_inner = add_fn_sized(&mut b, &[], 0x20);
    let shared_client_va = b.add_fn(&[arm64_add64(0, 0, 0x20), ARM64_RET], 8);
    let account_key_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 0, 0x30), arm64_add64(1, 0, 0x20), arm64_b(account_key_va + 8, key_inner)]);
    pad_to(&mut b.text, (account_key_va - b.text_va) as usize + 0x10);
    let nothing_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(nothing_va, account_key_va), arm64_bl(nothing_va + 4, shared_client_va)]);
    finish_fn_sized(&mut b, nothing_va, 0x40);
    b.add_ref(nothing_va, s_nothing);

    // Store: lock-order enter + read_lock / read_unlock.
    let enter_va = add_fn_sized(&mut b, &[], 0x60);
    b.add_ref(enter_va, s_lock_order);
    let read_unlock_va = add_fn_sized(&mut b, &[arm64_ldaddl(8, 8, 0), arm64_cmp64(8, 0x12)], 0x90);
    let read_lock_va = b.begin_fn();
    let p1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_add64(9, 8, 0x10), arm64_bl(p1 + 4, enter_va), arm64_bl(p1 + 8, read_unlock_va)]);
    finish_fn_sized(&mut b, read_lock_va, 0xc0);
    // Write-lock decoy (sets nonzero mode in x1 before enter_va) must be ignored.
    let write_lock_decoy = b.begin_fn();
    let wp = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_movz(1, 1), arm64_add64(9, 8, 0x10), arm64_bl(wp + 8, enter_va), arm64_bl(wp + 12, read_unlock_va)]);
    finish_fn_sized(&mut b, write_lock_decoy, 0xc0);

    // Store: user_get (0x90), channel_get (0xc0, same loc), and get_mut decoy (0xc0, different loc).
    let user_get_va = add_fn_sized(
        &mut b,
        &[arm64_ldr64(8, 0, 0x30), arm64_movz(9, 0x90), arm64_umaddl(8, 10, 9, 11)],
        0x100,
    );
    b.add_ref(user_get_va, loc_cm_get);
    let chan_get_va = add_fn_sized(
        &mut b,
        &[arm64_ldr64(8, 0, 0x30), arm64_movz(9, 0xc0), arm64_umaddl(8, 10, 9, 11)],
        0x100,
    );
    b.add_ref(chan_get_va, loc_cm_get);
    let chan_get_mut_decoy = add_fn_sized(
        &mut b,
        &[arm64_ldr64(8, 0, 0x30), arm64_movz(9, 0xc0), arm64_umaddl(8, 10, 9, 11)],
        0x100,
    );
    b.add_ref(chan_get_mut_decoy, loc_cm_mut);

    // Store: guild_get + gateway handlers + State offsets.
    let guild_get_va = add_fn_sized(&mut b, &[arm64_sub64(0, 8, 0x3b8)], 0x100);
    let gw_guild_member = b.begin_fn();
    push_words(&mut b.text, &[arm64_movz(8, 0xac40)]);
    let gpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(gpc, guild_get_va), arm64_movz(8, 0x1ad0)]);
    let cpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(cpc, chan_get_va)]);
    finish_fn_sized(&mut b, gw_guild_member, 0x90);

    let gw_msg_ack = add_fn_sized(&mut b, &[arm64_movz(8, 0xad80)], 0x90);
    let gw_rel_add = b.begin_fn();
    push_words(&mut b.text, &[arm64_movz(8, 0xadd0), arm64_movz(9, 0x1a90)]);
    let upc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(upc, user_get_va)]);
    finish_fn_sized(&mut b, gw_rel_add, 0x90);

    let gw_user_upd = add_fn_sized(
        &mut b,
        &[arm64_ldr64(8, 19, 0x1450), arm64_ldr64(9, 19, 0x1478)],
        0x90,
    );
    let gw_voice = add_fn_sized(&mut b, &[arm64_movz(8, 0x2dd0)], 0x90);
    add_gw_entry(&mut b, "GUILD_MEMBER_ADD", gw_guild_member);
    add_gw_entry(&mut b, "MESSAGE_ACK", gw_msg_ack);
    add_gw_entry(&mut b, "RELATIONSHIP_ADD", gw_rel_add);
    add_gw_entry(&mut b, "USER_UPDATE", gw_user_upd);
    add_gw_entry(&mut b, "VOICE_STATE_UPDATE", gw_voice);

    // REST: routes, json_value_drop, typing_poll, trigger_typing.
    let opts_default_va = add_fn_sized(&mut b, &[], 0x30);
    let request_va = add_fn_sized(&mut b, &[], 0x48);
    let boxed_drop_va = add_fn_sized(&mut b, &[], 0x38);
    let resp_drop_va = add_fn_sized(&mut b, &[], 0x34);
    let debug_only_va = add_fn_sized(&mut b, &[], 0x40);
    let opts_drop_va = add_fn_sized(&mut b, &[], 0x100);
    let users_route = b.begin_fn();
    for dst in [ret_snip, opts_default_va, request_va, boxed_drop_va, resp_drop_va, opts_drop_va] {
        let pc = b.text_va + b.text.len() as u64;
        push_words(&mut b.text, &[arm64_bl(pc, dst)]);
    }
    finish_fn_sized(&mut b, users_route, 0x80);
    b.add_ref(users_route, s_users);

    let debug_route = b.begin_fn();
    for dst in [ret_snip, opts_default_va, request_va, boxed_drop_va, debug_only_va, opts_drop_va] {
        let pc = b.text_va + b.text.len() as u64;
        push_words(&mut b.text, &[arm64_bl(pc, dst)]);
    }
    finish_fn_sized(&mut b, debug_route, 0x80);
    b.add_ref(debug_route, s_debug);

    let json_drop_va = add_fn_sized(
        &mut b,
        &[arm64_eor_bit63(8, 8), arm64_cmp64(8, 3), arm64_cmp64(8, 4)],
        0x34,
    );
    let sku_fn = b.begin_fn();
    let skpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(skpc, json_drop_va)]);
    finish_fn_sized(&mut b, sku_fn, 0x40);
    b.add_ref(sku_fn, loc_sku);

    let http_err_drop_va = add_fn_sized(
        &mut b,
        &[arm64_sub64(8, 8, 2), arm64_cmp64(8, 1), arm64_cmp64(8, 3)],
        0x140,
    );
    let typing_poll_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 19, 0x788)]);
    let lpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(lpc, read_lock_va), arm64_movz(9, 0x780)]);
    let rpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(rpc, request_va), arm64_bl(rpc + 4, http_err_drop_va)]);
    finish_fn_sized(&mut b, typing_poll_va, 0x80);
    let typing_vt = b.add_data_u64s(&[drop_noop, 0x40, 8, typing_poll_va]);

    let client_spawn_va = add_fn_sized(&mut b, &[], 0x50);
    let join_drop_va = add_fn_sized(&mut b, &[], 0x50);
    let trigger_typing_va = b.begin_fn();
    let apc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(apc, alloc_va)]);
    emit_adrp_add_ref(&mut b, 3, typing_vt);
    let tpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(tpc, client_spawn_va), arm64_bl(tpc + 4, join_drop_va)]);
    finish_fn_sized(&mut b, trigger_typing_va, 0x80);

    // Ops: save_to_downloads, fetch_attachment (via host table builder), mark_channel_read,
    // mark_guilds_read, pick_status (via register-shuffle stub), status_label.
    let save_dl_va = add_fn_sized(&mut b, &[], 0x60);
    b.add_ref(save_dl_va, s_dl);
    let mv_target = add_fn_sized(&mut b, &[], 0x60);
    b.add_ref(mv_target, loc_mv_a);
    let mv_decoy_target = add_fn_sized(&mut b, &[], 0x60);
    b.add_ref(mv_decoy_target, loc_mv_decoy);
    // Unrelated caller of `media_viewer.rs` NOT registered in host table must be ignored.
    let mv_unrelated = b.begin_fn();
    let mupc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(mupc, mv_decoy_target)]);
    finish_fn_sized(&mut b, mv_unrelated, 0x38);
    // Real host-table thunk calling `mv_target`.
    let fetch_att_va = b.begin_fn();
    let fpc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(fpc, mv_target)]);
    finish_fn_sized(&mut b, fetch_att_va, 0x38);
    // Decoy host-table thunk not calling `media_viewer.rs` must be ignored.
    let other_host_cb = add_fn_sized(&mut b, &[], 0x38);
    let host_builder = b.begin_fn();
    emit_adrp_add_ref(&mut b, 8, confirm_va);
    emit_adrp_add_ref(&mut b, 9, save_dl_va);
    emit_adrp_add_ref(&mut b, 10, fetch_att_va);
    emit_adrp_add_ref(&mut b, 11, other_host_cb);
    finish_fn_sized(&mut b, host_builder, 0x80);

    // mark_channel_read: poll in channel_menu ∩ read_ack, vtable +0x08 == 0x198.
    let ch_poll_va = add_fn_sized(&mut b, &[], 0x80);
    b.add_ref(ch_poll_va, loc_ch_a);
    b.add_ref(ch_poll_va, loc_read_ack);
    let ch_vt = b.add_data_u64s(&[drop_noop, 0x198, 8, ch_poll_va]);
    let ch_bridge = b.begin_fn();
    emit_adrp_add_ref(&mut b, 8, ch_vt);
    finish_fn_sized(&mut b, ch_bridge, 0x60);
    let ch_spawn_va = b.begin_fn();
    let cspc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(cspc, ch_bridge)]);
    finish_fn_sized(&mut b, ch_spawn_va, 0x60);
    let ch_detach_va = add_fn_sized(&mut b, &[], 0x60);
    let ch_handler = b.begin_fn();
    emit_adrp_add_ref(&mut b, 4, loc_ch_a);
    let cp1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(cp1, ch_spawn_va)]);
    emit_adrp_add_ref(&mut b, 4, loc_ch_b);
    let cp2 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(cp2, ch_detach_va)]);
    finish_fn_sized(&mut b, ch_handler, 0x90);
    // Decoy click handler in channel_menu.rs referencing different loc & unrelated spawn.
    let decoy_spawn = add_fn_sized(&mut b, &[], 0x60);
    let ch_decoy_handler = b.begin_fn();
    emit_adrp_add_ref(&mut b, 4, loc_ch_decoy);
    let dcp1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(dcp1, decoy_spawn)]);
    emit_adrp_add_ref(&mut b, 4, loc_ch_b);
    let dcp2 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(dcp2, ch_detach_va)]);
    finish_fn_sized(&mut b, ch_decoy_handler, 0x90);

    // mark_guilds_read: poll in rail/menus ∩ read_states, vtable +0x08 == 0x48.
    let guild_poll_va = add_fn_sized(&mut b, &[], 0x80);
    b.add_ref(guild_poll_va, loc_rail_a);
    b.add_ref(guild_poll_va, loc_read_states);
    let guild_vt = b.add_data_u64s(&[drop_noop, 0x48, 8, guild_poll_va]);
    let guild_spawn_va = b.begin_fn();
    emit_adrp_add_ref(&mut b, 8, guild_vt);
    finish_fn_sized(&mut b, guild_spawn_va, 0x60);
    let guild_detach_va = add_fn_sized(&mut b, &[], 0x60);
    let rail_handler = b.begin_fn();
    emit_adrp_add_ref(&mut b, 4, loc_rail_a);
    let rp1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(rp1, guild_spawn_va)]);
    emit_adrp_add_ref(&mut b, 4, loc_rail_b);
    let rp2 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(rp2, guild_detach_va)]);
    finish_fn_sized(&mut b, rail_handler, 0x90);

    // pick_status: calls account_key through a register-shuffle stub + shared_client.
    let key_shuffle_stub = b.begin_fn();
    let kspc = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_mov_reg(0, 2), arm64_b(kspc + 4, account_key_va)]);
    pad_to(&mut b.text, (key_shuffle_stub - b.text_va) as usize + 8);
    let pick_status_va = b.begin_fn();
    emit_adrp_add_ref(&mut b, 4, loc_nav_a);
    let psp1 = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(psp1, key_shuffle_stub), arm64_bl(psp1 + 4, shared_client_va)]);
    emit_adrp_add_ref(&mut b, 4, loc_nav_b);
    finish_fn_sized(&mut b, pick_status_va, 0x140);
    // Decoy nav.rs function with 2 locs calling only shared_client (no account_key).
    let nav_decoy = b.begin_fn();
    emit_adrp_add_ref(&mut b, 4, loc_nav_a);
    let ndp = b.text_va + b.text.len() as u64;
    push_words(&mut b.text, &[arm64_bl(ndp, shared_client_va)]);
    emit_adrp_add_ref(&mut b, 4, loc_nav_b);
    finish_fn_sized(&mut b, nav_decoy, 0x140);

    // status_label: STATUS_ONLINE_MOBILE ∩ STATUS_INVISIBLE.
    let status_label_va = add_fn_sized(&mut b, &[], 0x80);
    b.add_ref(status_label_va, s_st_mob);
    b.add_ref(status_label_va, s_st_inv);

    let alloc_rva = alloc_va - b.base;
    let parse_json_rva = parse_json_va - b.base;
    let trigger_typing_rva = trigger_typing_va - b.base;
    FullStoreFixture {
        b,
        alloc_rva,
        parse_json_rva,
        trigger_typing_rva,
        request_va,
        opts_default_va,
        opts_drop_va,
        boxed_drop_va,
        resp_drop_va,
        json_drop_va,
        http_err_drop_va,
        client_spawn_va,
        join_drop_va,
        read_lock_va,
        read_unlock_va,
        user_get_va,
        chan_get_va,
        guild_get_va,
        save_dl_va,
        fetch_att_va,
        ch_spawn_va,
        ch_detach_va,
        guild_spawn_va,
        guild_detach_va,
        pick_status_va,
        status_label_va,
    }
}

#[test]
fn schema_version_bumped_for_store_rest_ops() {
    const { assert!(SCAN_SCHEMA_VERSION >= 29) };
}

#[test]
fn resolved_counts_and_default_fail_closed() {
    assert_eq!(RestActionSigs::default().resolved_count(), 0);
    assert_eq!(StoreActionSigs::default().resolved_count(), 0);
    assert_eq!(OpsActionSigs::default().resolved_count(), 0);
    assert_eq!(ActionSigs::TOTAL_FIELDS, 75);
    assert_eq!(ActionSigs::default().all_fields().len(), ActionSigs::TOTAL_FIELDS);
}

#[test]
fn locates_all_34_store_rest_ops_fields_and_survives_line_shifts() {
    let f0 = build_store_rest_ops_arm64_fixture(0);
    let f37 = build_store_rest_ops_arm64_fixture(37);

    let run = |fx: &FullStoreFixture| {
        let img = fx.b.image();
        let anchors = ActionAnchors::collect(&img);
        anchors
            .locate_all_actions(
                &img,
                &fx.b.refs,
                None,
                None,
                Some(fx.alloc_rva),
                None,
                Some(fx.parse_json_rva),
                Some(fx.trigger_typing_rva),
            )
            .expect("store/rest/ops scan succeeds")
    };

    let s0 = run(&f0);
    let s37 = run(&f37);
    assert_eq!(s0.rest, s37.rest, "REST sigs must be invariant to source line shifts");
    assert_eq!(s0.store, s37.store, "store sigs must be invariant to source line shifts");
    assert_eq!(s0.ops, s37.ops, "ops sigs must be invariant to source line shifts");

    let img = f0.b.image();
    assert_eq!(s0.rest.resolved_count(), 12);
    assert_eq!(s0.store.resolved_count(), 12);
    assert_eq!(s0.ops.resolved_count(), 10);

    assert_eq!(s0.rest.request_rva, Some(img.va_to_rva(f0.request_va)));
    assert_eq!(s0.rest.options_default_rva, Some(img.va_to_rva(f0.opts_default_va)));
    assert_eq!(s0.rest.options_drop_rva, Some(img.va_to_rva(f0.opts_drop_va)));
    assert_eq!(s0.rest.boxed_future_drop_rva, Some(img.va_to_rva(f0.boxed_drop_va)));
    assert_eq!(s0.rest.response_drop_rva, Some(img.va_to_rva(f0.resp_drop_va)));
    assert_eq!(s0.rest.json_parse_rva, Some(f0.parse_json_rva));
    assert_eq!(s0.rest.json_value_drop_rva, Some(img.va_to_rva(f0.json_drop_va)));
    assert_eq!(s0.rest.http_error_drop_rva, Some(img.va_to_rva(f0.http_err_drop_va)));
    assert_eq!(s0.rest.client_spawn_rva, Some(img.va_to_rva(f0.client_spawn_va)));
    assert_eq!(s0.rest.join_handle_drop_rva, Some(img.va_to_rva(f0.join_drop_va)));
    assert_eq!(s0.rest.client_http_off, Some(0x780));
    assert_eq!(s0.rest.client_store_off, Some(0x788));

    assert_eq!(s0.store.read_lock_rva, Some(img.va_to_rva(f0.read_lock_va)));
    assert_eq!(s0.store.read_unlock_rva, Some(img.va_to_rva(f0.read_unlock_va)));
    assert_eq!(s0.store.user_get_rva, Some(img.va_to_rva(f0.user_get_va)));
    assert_eq!(s0.store.channel_get_rva, Some(img.va_to_rva(f0.chan_get_va)));
    assert_eq!(s0.store.guild_get_rva, Some(img.va_to_rva(f0.guild_get_va)));
    assert_eq!(s0.store.current_user_off, Some(0x1450));
    assert_eq!(s0.store.users_off, Some(0x1a90));
    assert_eq!(s0.store.channels_off, Some(0x1ad0));
    assert_eq!(s0.store.guilds_off, Some(0xac40));
    assert_eq!(s0.store.read_states_off, Some(0xad80));
    assert_eq!(s0.store.relationships_off, Some(0xadd0));
    assert_eq!(s0.store.voice_guilds_off, Some(0x2dd0));

    assert_eq!(s0.ops.save_to_downloads_rva, Some(img.va_to_rva(f0.save_dl_va)));
    assert_eq!(s0.ops.fetch_attachment_rva, Some(img.va_to_rva(f0.fetch_att_va)));
    assert_eq!(s0.ops.mark_channel_read_spawn_rva, Some(img.va_to_rva(f0.ch_spawn_va)));
    assert_eq!(s0.ops.mark_channel_read_detach_rva, Some(img.va_to_rva(f0.ch_detach_va)));
    assert_eq!(s0.ops.mark_channel_read_fut_size, Some(0x198));
    assert_eq!(s0.ops.mark_guilds_read_spawn_rva, Some(img.va_to_rva(f0.guild_spawn_va)));
    assert_eq!(s0.ops.mark_guilds_read_detach_rva, Some(img.va_to_rva(f0.guild_detach_va)));
    assert_eq!(s0.ops.mark_guilds_read_fut_size, Some(0x48));
    assert_eq!(s0.ops.pick_status_rva, Some(img.va_to_rva(f0.pick_status_va)));
    assert_eq!(s0.ops.status_label_rva, Some(img.va_to_rva(f0.status_label_va)));
}
