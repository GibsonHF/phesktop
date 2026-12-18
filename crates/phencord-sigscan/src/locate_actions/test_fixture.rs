//! Synthetic ARM64 binary builder and 41-field fixture for `locate_actions` tests.

use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef, PointerMode, Section};

pub(super) fn arm64_b(pc: u64, target: u64) -> u32 {
    0x1400_0000 | ((((target as i64 - pc as i64) >> 2) & 0x03ff_ffff) as u32)
}
pub(super) fn arm64_bl(pc: u64, target: u64) -> u32 {
    0x9400_0000 | ((((target as i64 - pc as i64) >> 2) & 0x03ff_ffff) as u32)
}
pub(super) fn arm64_ldr32(rt: u32, rn: u32, off: u32) -> u32 {
    0xb940_0000 | ((off / 4) << 10) | (rn << 5) | rt
}
pub(super) fn arm64_ldr64(rt: u32, rn: u32, off: u32) -> u32 {
    0xf940_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
pub(super) fn arm64_str64(rt: u32, rn: u32, off: u32) -> u32 {
    0xf900_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
pub(super) fn arm64_add64(rd: u32, rn: u32, imm: u32) -> u32 {
    0x9100_0000 | (imm << 10) | (rn << 5) | rd
}
pub(super) fn arm64_movz(rd: u32, imm: u32) -> u32 {
    0x5280_0000 | (imm << 5) | rd
}
pub(super) fn arm64_ldp32(rt1: u32, rt2: u32, rn: u32, off: u32) -> u32 {
    0x2940_0000 | (((off / 4) & 0x7f) << 15) | (rt2 << 10) | (rn << 5) | rt1
}
pub(super) fn arm64_ldp64(rt1: u32, rt2: u32, rn: u32, off: u32) -> u32 {
    0xa940_0000 | (((off / 8) & 0x7f) << 15) | (rt2 << 10) | (rn << 5) | rt1
}
pub(super) fn arm64_adrp(rd: u32, pc: u64, target: u64) -> u32 {
    let imm = (((target & !0xfff) as i64 - (pc & !0xfff) as i64) >> 12) as i32;
    let immlo = (imm as u32) & 0x3;
    let immhi = ((imm as u32) >> 2) & 0x7ffff;
    0x9000_0000 | (immlo << 29) | (immhi << 5) | rd
}
pub(super) fn arm64_add_pageoff(rd: u32, rn: u32, target: u64) -> u32 {
    arm64_add64(rd, rn, (target & 0xfff) as u32)
}

pub(super) const ARM64_RET: u32 = 0xd65f_03c0;
pub(super) const ARM64_NOP: u32 = 0xd503_201f;
pub(super) const ARM64_BR_X3: u32 = 0xd61f_0060;
pub(super) const ARM64_BRK1: u32 = 0xd420_0020;
pub(super) const ARM64_ADD_LSL4: u32 = 0x8b14_1108;

pub(super) fn push_words(buf: &mut Vec<u8>, words: &[u32]) {
    for &w in words {
        buf.extend_from_slice(&w.to_le_bytes());
    }
}

pub(super) fn pad_to(buf: &mut Vec<u8>, len: usize) {
    while buf.len() < len {
        buf.extend_from_slice(&ARM64_NOP.to_le_bytes());
    }
}

pub(super) struct SyntheticArm64 {
    pub base: u64,
    pub text_va: u64,
    pub text: Vec<u8>,
    pub rodata_va: u64,
    pub rodata: Vec<u8>,
    pub data_va: u64,
    pub data: Vec<u8>,
    pub starts: Vec<u64>,
    pub refs: Vec<CodeRef>,
}

impl SyntheticArm64 {
    pub fn new() -> Self {
        Self {
            base: 0x1_0000_0000,
            text_va: 0x1_0000_1000,
            text: Vec::new(),
            rodata_va: 0x1_0010_0000,
            rodata: Vec::new(),
            data_va: 0x1_0020_0000,
            data: Vec::new(),
            starts: Vec::new(),
            refs: Vec::new(),
        }
    }

    pub fn add_rodata(&mut self, bytes: &[u8]) -> u64 {
        while !self.rodata.len().is_multiple_of(8) {
            self.rodata.push(0);
        }
        let va = self.rodata_va + self.rodata.len() as u64;
        self.rodata.extend_from_slice(bytes);
        while !self.rodata.len().is_multiple_of(8) {
            self.rodata.push(0);
        }
        va
    }

    pub fn add_data_u64s(&mut self, words: &[u64]) -> u64 {
        while !self.data.len().is_multiple_of(8) {
            self.data.push(0);
        }
        let va = self.data_va + self.data.len() as u64;
        for &w in words {
            self.data.extend_from_slice(&w.to_le_bytes());
        }
        va
    }

    pub fn add_location(&mut self, path: &str, line: u32, col: u32) -> u64 {
        let str_va = self.add_rodata(path.as_bytes());
        while !self.data.len().is_multiple_of(8) {
            self.data.push(0);
        }
        let slot_va = self.data_va + self.data.len() as u64;
        self.data.extend_from_slice(&str_va.to_le_bytes());
        self.data.extend_from_slice(&(path.len() as u64).to_le_bytes());
        self.data.extend_from_slice(&line.to_le_bytes());
        self.data.extend_from_slice(&col.to_le_bytes());
        slot_va
    }

    pub fn begin_fn(&mut self) -> u64 {
        let va = self.text_va + self.text.len() as u64;
        self.starts.push(va);
        va
    }

    pub fn add_fn(&mut self, words: &[u32], min_size: usize) -> u64 {
        let va = self.begin_fn();
        let target_len = self.text.len() + min_size.max(words.len() * 4);
        push_words(&mut self.text, words);
        pad_to(&mut self.text, target_len);
        va
    }

    pub fn add_try_global(&mut self, tid_va: u64, globals_off: u32, size_bytes: usize) -> u64 {
        let va = self.begin_fn();
        push_words(&mut self.text, &[
            arm64_adrp(8, va, tid_va),
            arm64_add_pageoff(8, 8, tid_va),
            arm64_add64(0, 0, globals_off),
            arm64_ldr64(9, 8, 0x18),
            ARM64_RET,
        ]);
        pad_to(&mut self.text, (va - self.text_va) as usize + size_bytes);
        va
    }

    pub fn add_rc_dyn_thunk(&mut self, slot: u32) -> u64 {
        self.add_fn(
            &[
                arm64_ldp64(8, 9, 0, 0),
                arm64_ldr64(10, 9, 0x10),
                arm64_ldr64(3, 9, slot),
                arm64_add64(0, 8, 0x10),
                ARM64_BR_X3,
            ],
            0x1c,
        )
    }

    pub fn add_ref(&mut self, fn_va: u64, target_va: u64) {
        self.refs.push(CodeRef { insn_va: fn_va, target_va });
    }

    pub fn image(&self) -> BinaryImage<'_> {
        BinaryImage {
            format: BinaryFormat::MachO,
            arch: Arch::Arm64,
            base_va: self.base,
            slide: 0,
            text: Section { name: "__text".to_owned(), va: self.text_va, bytes: &self.text, executable: true },
            rodata: vec![Section { name: "__const".to_owned(), va: self.rodata_va, bytes: &self.rodata, executable: false }],
            data: vec![Section { name: "__data".to_owned(), va: self.data_va, bytes: &self.data, executable: false }],
            function_starts: self.starts.clone(),
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        }
    }
}

pub(super) struct FullFixture {
    pub b: SyntheticArm64,
    pub translate_rva: u64,
    pub alloc_rva: u64,
    pub borrow_mut_va: u64,
    pub finish_va: u64,
    pub guard_drop_va: u64,
    pub loc_deep_links: u64,
    pub entity_read_va: u64,
    pub try_global_acct_va: u64,
    pub first_acct_va: u64,
    pub shared_client_va: u64,
    pub account_key_va: u64,
    pub deep_link_va: u64,
    pub try_global_plat_va: u64,
    pub win_ws_leaf_va: u64,
    pub mention_va: u64,
    pub toast_va: u64,
    pub confirm_va: u64,
    pub clip_new_va: u64,
    pub clip_write_va: u64,
    pub detach_va: u64,
    pub open_url_va: u64,
}

/// Builds a full line-shifted synthetic ARM64 image exercising all 41 `ActionSigs` fields.
pub(super) fn build_full_arm64_fixture(line_shift: u32) -> FullFixture {
    let mut b = SyntheticArm64::new();

    let loc_deep_links = b.add_location("desktop/discord-desktop-workspace/src/deep_links.rs", 127 + line_shift, 30);
    let loc_entity = b.add_location("desktop/vendor/gpui-pre/src/app/entity_map.rs", 303 + line_shift, 99);
    let str_strict = b.add_rodata(b"DISCORD_DESKTOP_STRICT_SCOPES");
    let str_nothing = b.add_rodata(b"deep link: nothing in the app");
    let loc_win_ws = b.add_location("desktop/src/window_workspaces.rs", 174 + line_shift, 8);
    let loc_overlay = b.add_location("desktop/src/nav/overlay_cover.rs", 121 + line_shift, 45);
    let str_copied = b.add_rodata(b"COPIED_TEXT");
    let str_okcancel = b.add_rodata(b"OKCANCEL");
    let loc_copy = b.add_location("desktop/src/chat/pane_message_actions.rs", 176 + line_shift, 14);
    let loc_ext_url = b.add_location("desktop/mana-foundation/src/external_url.rs", 110 + line_shift, 35);
    let str_active_win = b.add_rodata(b"active_window_id");
    let loc_stage = b.add_location("desktop/src/nav/orb_void/stage.rs", 256 + line_shift, 10);
    let str_win_nf = b.add_rodata(b"window not found");

    let tid_accounts = b.add_rodata(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x02]);
    let tid_plat = b.add_rodata(&[0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80]);

    let translate_va = b.add_fn(&[ARM64_RET], 0x20);
    let alloc_va = b.add_fn(&[ARM64_RET], 0x20);
    let helper_callee = b.add_fn(&[ARM64_RET], 0x20);

    // 1. App update wrapper.
    let flush_va = b.add_fn(&[ARM64_RET], 0x440);
    let borrow_mut_va = b.add_fn(
        &[arm64_str64(9, 0, 0x68), arm64_movz(9, 7), arm64_add64(0, 0, 0x70), ARM64_RET],
        0x60,
    );
    let finish_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 0, 0x5e0), arm64_bl(finish_va + 4, flush_va), arm64_str64(8, 19, 0x5e0), ARM64_RET]);
    pad_to(&mut b.text, (finish_va - b.text_va) as usize + 0x38);
    let guard_drop_va = b.add_fn(&[arm64_ldr64(8, 19, 8), ARM64_RET], 0x30);
    let handoff_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(handoff_va, borrow_mut_va),
        arm64_bl(handoff_va + 4, finish_va),
        arm64_bl(handoff_va + 8, guard_drop_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (handoff_va - b.text_va) as usize + 0x80);
    b.add_ref(handoff_va, loc_deep_links);

    // 2. EntityMap::read + 2 callers passing App + 0x28.
    let entity_read_va = b.add_fn(
        &[arm64_str64(8, 0, 0x48), arm64_ldr64(8, 0, 0x60), arm64_ldr64(9, 0, 0x58), arm64_add64(22, 0, 0xb8), ARM64_RET],
        0x80,
    );
    b.add_ref(entity_read_va, loc_entity);
    let mut entity_wrapper_va = 0;
    for i in 0..2 {
        let w = b.begin_fn();
        push_words(&mut b.text, &[arm64_add64(0, 1, 0x28), arm64_bl(w + 4, entity_read_va), ARM64_RET]);
        pad_to(&mut b.text, (w - b.text_va) as usize + 0x40);
        if i == 0 {
            entity_wrapper_va = w;
        }
    }

    // 3. Accounts, PlatformState try_global + deep_link helper.
    let try_global_acct_va = b.add_try_global(tid_accounts, 0x4b8, 0x44);
    let try_global_plat_va = b.add_try_global(tid_plat, 0x4b8, 0x44);
    let global_plat_va = b.add_try_global(tid_plat, 0x4b8, 0x80);
    let first_acct_va = b.add_fn(&[arm64_ldp64(1, 8, 0, 0x40), ARM64_RET], 0x44);
    let bridge_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(bridge_va, try_global_acct_va),
        arm64_bl(bridge_va + 4, first_acct_va),
        arm64_bl(bridge_va + 8, first_acct_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (bridge_va - b.text_va) as usize + 0x40);
    b.add_ref(bridge_va, str_strict);

    let fallback_acct_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(fallback_acct_va, try_global_acct_va), arm64_ldp64(8, 9, 0, 0x40), ARM64_RET]);
    pad_to(&mut b.text, (fallback_acct_va - b.text_va) as usize + 0x40);

    let dl_helper_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(dl_helper_va, try_global_plat_va),
        arm64_ldr64(8, 0, 0x10),
        arm64_ldr64(9, 0, 8),
        arm64_movz(10, 0x138),
        arm64_bl(dl_helper_va + 16, fallback_acct_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (dl_helper_va - b.text_va) as usize + 0x80);

    let key_inner_va = b.add_fn(&[ARM64_RET], 0x20);
    let shared_client_va = b.add_fn(&[arm64_add64(0, 0, 0x20), ARM64_RET], 8);
    let account_key_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldr64(8, 0, 0x30), arm64_add64(1, 0, 0x20), arm64_b(account_key_va + 8, key_inner_va)]);
    pad_to(&mut b.text, (account_key_va - b.text_va) as usize + 0x10);
    let nothing_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(nothing_va, account_key_va), arm64_bl(nothing_va + 4, shared_client_va), ARM64_RET]);
    pad_to(&mut b.text, (nothing_va - b.text_va) as usize + 0x40);
    b.add_ref(nothing_va, str_nothing);
    let deep_link_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(deep_link_va, dl_helper_va), arm64_bl(deep_link_va + 4, nothing_va), ARM64_RET]);
    pad_to(&mut b.text, (deep_link_va - b.text_va) as usize + 0x68);

    // 4. Composer: window_workspace, mention + 4 vtable slots + ChatPane vtable.
    let ws_tail_va = b.add_fn(&[ARM64_RET], 0x34);
    let win_ws_leaf_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_ldp32(9, 1, 0, 0xe8), arm64_b(win_ws_leaf_va + 4, ws_tail_va)]);
    pad_to(&mut b.text, (win_ws_leaf_va - b.text_va) as usize + 0x10);
    let win_ws_fn_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(win_ws_fn_va, global_plat_va), arm64_b(win_ws_fn_va + 4, win_ws_leaf_va)]);
    pad_to(&mut b.text, (win_ws_fn_va - b.text_va) as usize + 0x40);
    b.add_ref(win_ws_fn_va, loc_win_ws);

    let overlay_va = b.add_fn(&[ARM64_RET], 0x40);
    b.add_ref(overlay_va, loc_overlay);
    let ch_thunk_va = b.add_rc_dyn_thunk(0x40);
    let iw_thunk_va = b.add_rc_dyn_thunk(0x88);
    let ins_thunk_va = b.add_rc_dyn_thunk(0xc8);
    let filter_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(filter_va, ch_thunk_va), ARM64_RET]);
    pad_to(&mut b.text, (filter_va - b.text_va) as usize + 0x60);
    let mention_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_ldr64(0, 0, 0xd28),
        arm64_ldr64(8, 21, 0xd30),
        arm64_ldr64(9, 8, 0x38),
        arm64_bl(mention_va + 12, filter_va),
        arm64_bl(mention_va + 16, iw_thunk_va),
        arm64_bl(mention_va + 20, overlay_va),
        arm64_bl(mention_va + 24, ins_thunk_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (mention_va - b.text_va) as usize + 0x14c);

    let rich_text_va = b.add_fn(&[arm64_ldp64(9, 1, 0, 0x38), ARM64_RET], 0x30);
    let cp_drop_va = b.add_fn(&[ARM64_RET], 0x20);
    let cp_ch_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(cp_ch_va, entity_wrapper_va), ARM64_RET]);
    pad_to(&mut b.text, (cp_ch_va - b.text_va) as usize + 0x20);
    let cp_iw_va = b.add_fn(&[ARM64_RET], 0x40);
    let cp_ins_va = b.add_fn(&[ARM64_RET], 0x60);
    let cp_get_text_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(cp_get_text_va, entity_wrapper_va), arm64_b(cp_get_text_va + 4, rich_text_va)]);
    pad_to(&mut b.text, (cp_get_text_va - b.text_va) as usize + 0x24);
    let cp_replace_va = b.add_fn(&[arm64_ldr64(8, 1, 0x10), ARM64_RET], 0x70);
    let mut vt = vec![0u64; 0x130 / 8];
    vt[0] = cp_drop_va;
    vt[1] = 0x20;
    vt[2] = 8;
    vt[0x40 / 8] = cp_ch_va;
    vt[0x88 / 8] = cp_iw_va;
    vt[0xc8 / 8] = cp_ins_va;
    vt[0x118 / 8] = cp_get_text_va;
    vt[0x120 / 8] = cp_replace_va;
    let _vt_va = b.add_data_u64s(&vt);

    // 5. Notice: toast (voted across 2 COPIED_TEXT users) + confirm.
    let toast_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_movz(8, 1), arm64_str64(8, 31, 8), arm64_bl(toast_va + 8, helper_callee), ARM64_RET]);
    pad_to(&mut b.text, (toast_va - b.text_va) as usize + 0x30);
    for _ in 0..2 {
        let user_va = b.begin_fn();
        push_words(&mut b.text, &[arm64_bl(user_va, translate_va), arm64_bl(user_va + 4, toast_va), ARM64_RET]);
        pad_to(&mut b.text, (user_va - b.text_va) as usize + 0x40);
        b.add_ref(user_va, str_copied);
    }
    let confirm_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(confirm_va, translate_va), ARM64_RET]);
    pad_to(&mut b.text, (confirm_va - b.text_va) as usize + 0x300);
    b.add_ref(confirm_va, str_okcancel);

    // 6. Clipboard & open_url.
    let clip_new_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(clip_new_va, alloc_va), arm64_ldr64(8, 19, 0x10), arm64_str64(8, 20, 0x10), ARM64_RET]);
    pad_to(&mut b.text, (clip_new_va - b.text_va) as usize + 0x80);
    let clip_write_va = b.add_fn(&[arm64_ldr64(2, 10, 0x240), ARM64_BR_X3], 0x24);
    let detach_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(detach_va, helper_callee),
        arm64_movz(8, 1),
        arm64_ldr64(9, 19, 0x10),
        arm64_bl(detach_va + 12, helper_callee),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (detach_va - b.text_va) as usize + 0x70);
    let copy_va = b.begin_fn();
    push_words(&mut b.text, &[
        arm64_bl(copy_va, clip_new_va),
        arm64_bl(copy_va + 4, clip_write_va),
        arm64_bl(copy_va + 8, detach_va),
        ARM64_RET,
    ]);
    pad_to(&mut b.text, (copy_va - b.text_va) as usize + 0x60);
    b.add_ref(copy_va, loc_copy);

    let open_url_va = b.add_fn(&[arm64_ldr64(8, 0, 0x300), arm64_ldr64(9, 0, 0x308), arm64_ldr64(3, 9, 0xe0), ARM64_BR_X3], 0x24);
    let ext_url_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(ext_url_va, open_url_va), ARM64_RET]);
    pad_to(&mut b.text, (ext_url_va - b.text_va) as usize + 0x60);
    b.add_ref(ext_url_va, loc_ext_url);

    // 7. Derived App layout: windows, platform, weak_self.
    let upd_win_va = b.add_fn(
        &[arm64_ldr64(8, 0, 0x5e0), arm64_ldr64(9, 0, 0x110), arm64_ldr64(10, 0, 0x108), ARM64_ADD_LSL4, ARM64_RET],
        0x200,
    );
    let win_nf_caller = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(win_nf_caller, upd_win_va), ARM64_RET]);
    pad_to(&mut b.text, (win_nf_caller - b.text_va) as usize + 0x40);
    b.add_ref(win_nf_caller, str_win_nf);

    let active_win_fn = b.add_fn(
        &[arm64_ldr64(8, 20, 0x300), arm64_ldr64(9, 20, 0x308), arm64_ldr64(10, 9, 0x10), arm64_ldr64(9, 9, 0xa0), ARM64_RET],
        0x60,
    );
    b.add_ref(active_win_fn, str_active_win);

    let to_async_va = b.add_fn(&[arm64_ldr64(9, 0, 0x2f8), arm64_ldr64(10, 9, 8), arm64_str64(10, 9, 8), ARM64_RET], 0x80);
    let stage_va = b.begin_fn();
    push_words(&mut b.text, &[arm64_bl(stage_va, to_async_va), ARM64_RET]);
    pad_to(&mut b.text, (stage_va - b.text_va) as usize + 0x40);
    b.add_ref(stage_va, loc_stage);

    let translate_rva = translate_va - b.base;
    let alloc_rva = alloc_va - b.base;
    FullFixture {
        b,
        translate_rva,
        alloc_rva,
        borrow_mut_va,
        finish_va,
        guard_drop_va,
        loc_deep_links,
        entity_read_va,
        try_global_acct_va,
        first_acct_va,
        shared_client_va,
        account_key_va,
        deep_link_va,
        try_global_plat_va,
        win_ws_leaf_va,
        mention_va,
        toast_va,
        confirm_va,
        clip_new_va,
        clip_write_va,
        detach_va,
        open_url_va,
    }
}
