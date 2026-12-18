//! Synthetic line-shift and decoy tests for `locate_menus`.

use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef, PointerMode, Section};

use super::{MenuAnchors, MenuSigs};

const ARM64_RET: u32 = 0xd65f_03c0;
const ARM64_NOP: u32 = 0xd503_201f;
/// `add x8, x21, x21, lsl #5` (`x21 * 33`)
const ARM64_ADD_MUL33: u32 = 0x8b15_16a8;
/// `lsl x24, x8, #4` (`x8 * 16` -> `x21 * 0x210`)
const ARM64_LSL4: u32 = 0xd37c_ed18;

fn arm64_bl(pc: u64, target: u64) -> u32 {
    0x9400_0000 | ((((target as i64 - pc as i64) >> 2) & 0x03ff_ffff) as u32)
}

fn arm64_b(pc: u64, target: u64) -> u32 {
    0x1400_0000 | ((((target as i64 - pc as i64) >> 2) & 0x03ff_ffff) as u32)
}

struct SyntheticImg {
    arch: Arch,
    format: BinaryFormat,
    base: u64,
    text_va: u64,
    text: Vec<u8>,
    rodata_va: u64,
    rodata: Vec<u8>,
    data_va: u64,
    data: Vec<u8>,
    starts: Vec<u64>,
    refs: Vec<CodeRef>,
}

impl SyntheticImg {
    fn arm64() -> Self {
        Self {
            arch: Arch::Arm64,
            format: BinaryFormat::MachO,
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

    fn x64_pe() -> Self {
        Self {
            arch: Arch::X64,
            format: BinaryFormat::Pe,
            base: 0x0001_4000_0000,
            text_va: 0x0001_4000_1000,
            text: Vec::new(),
            rodata_va: 0x0001_4010_0000,
            rodata: Vec::new(),
            data_va: 0x0001_4020_0000,
            data: Vec::new(),
            starts: Vec::new(),
            refs: Vec::new(),
        }
    }

    fn add_rodata(&mut self, bytes: &[u8]) -> u64 {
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

    fn add_location(&mut self, path: &str, line: u32, col: u32) -> u64 {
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

    fn add_func_bytes(&mut self, body: &[u8], targets: &[u64]) -> u64 {
        while !self.text.len().is_multiple_of(16) {
            self.text.push(0);
        }
        let va = self.text_va + self.text.len() as u64;
        self.starts.push(va);
        self.text.extend_from_slice(body);
        for &t in targets {
            self.refs.push(CodeRef {
                insn_va: va,
                target_va: t,
            });
        }
        va
    }

    fn add_arm64_func(&mut self, words: &[u32], min_bytes: usize, targets: &[u64]) -> u64 {
        let mut body = Vec::with_capacity(min_bytes.max(words.len() * 4));
        for &w in words {
            body.extend_from_slice(&w.to_le_bytes());
        }
        while body.len() + 4 < min_bytes {
            body.extend_from_slice(&ARM64_NOP.to_le_bytes());
        }
        if words.last() != Some(&ARM64_RET) {
            body.extend_from_slice(&ARM64_RET.to_le_bytes());
        }
        self.add_func_bytes(&body, targets)
    }

    fn add_x64_func(&mut self, code: &[u8], min_bytes: usize, targets: &[u64]) -> u64 {
        let mut body = Vec::with_capacity(min_bytes.max(code.len() + 1));
        body.extend_from_slice(code);
        while body.len() + 1 < min_bytes {
            body.push(0x90);
        }
        body.push(0xc3);
        self.add_func_bytes(&body, targets)
    }

    fn build(&self) -> BinaryImage<'_> {
        BinaryImage {
            format: self.format,
            arch: self.arch,
            base_va: self.base,
            slide: 0,
            text: Section {
                name: "__text".to_owned(),
                va: self.text_va,
                bytes: &self.text,
                executable: true,
            },
            rodata: vec![Section {
                name: "__const".to_owned(),
                va: self.rodata_va,
                bytes: &self.rodata,
                executable: false,
            }],
            data: vec![Section {
                name: "__data".to_owned(),
                va: self.data_va,
                bytes: &self.data,
                executable: false,
            }],
            function_starts: self.starts.clone(),
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        }
    }
}

struct ExpectedMenuRvas {
    sigs: MenuSigs,
}

fn build_arm64_fixture(line_delta: u32, with_decoys: bool) -> (SyntheticImg, ExpectedMenuRvas) {
    let mut img = SyntheticImg::arm64();
    let loc_menu = img.add_location("desktop/discord-desktop-workspace/src/menu.rs", 919 + line_delta, 1);
    let loc_chat = img.add_location("desktop/discord-desktop-chat/src/chat/context_menu.rs", 170 + line_delta, 1);
    let loc_guild = img.add_location("desktop/discord-desktop-channel-list-view/src/guild_menu.rs", 103 + line_delta, 1);
    let loc_chan = img.add_location("desktop/discord-desktop-channel-list/src/channel_menu.rs", 385 + line_delta, 1);
    let loc_roles_pg = img.add_location(
        "desktop/discord-desktop-guild-settings/src/nav/settings/guild/roles_page.rs",
        1055 + line_delta,
        1,
    );
    let loc_dmenus = img.add_location("desktop/discord-desktop/src/nav/menus.rs", 262 + line_delta, 1);
    let loc_smenu = img.add_location("desktop/discord-desktop-search/src/nav/menus/message_search.rs", 27 + line_delta, 1);
    let loc_sres = img.add_location("desktop/discord-desktop-search/src/nav/search/results.rs", 1838 + line_delta, 1);
    let loc_hosted = img.add_location("desktop/leyline/src/hosted/menu.rs", 1439 + line_delta, 1);
    let loc_umenu = img.add_location("desktop/discord-desktop-profile/src/nav/user_menu.rs", 337 + line_delta, 1);
    let loc_mview = img.add_location("desktop/discord-desktop-media-viewer/src/viewer/view.rs", 436 + line_delta, 1);
    let loc_query = img.add_location("crates/search-query/src/query.rs", 222 + line_delta, 1);
    let loc_motion = img.add_location("desktop/mana-gpui/src/components/floating/motion.rs", 175 + line_delta, 1);

    let s_msg_ctx = img.add_rodata(b"MessageContextMenu");
    let s_copy_img = img.add_rodata(b"COPY_IMAGE_MENU_ITEM");
    let s_mark_read = img.add_rodata(b"mark-guild-read");
    let s_edit_sec = img.add_rodata(b"Edit Security Actions");
    let s_spoiler = img.add_rodata(b"SPOILER_CHANNEL_CLEAR_AGREE");
    let s_copy_id_role = img.add_rodata(b"COPY_ID_ROLE");
    let s_copy_role_lbl = img.add_rodata(b"Copy Role ID");
    let s_copy_id_auth = img.add_rodata(b"COPY_ID_AUTHOR");
    let s_parts = img.add_rodata(b"leyline::hosted::menu::Parts");
    let s_surface = img.add_rodata(b"ManaMenuSurface");
    let s_expr_title = img.add_rodata(b"Expression Picker Actions");
    let s_copy_id_em = img.add_rodata(b"COPY_ID_EMOJI");
    let s_user_ovf = img.add_rodata(b"user_profile_overflow_menu");
    let s_mv_more = img.add_rodata(b"media-viewer-more");
    let s_mv_popout = img.add_rodata(b"media-viewer-more-popout");
    let s_img_ctx = img.add_rodata(b"image-context");
    let s_img_act = img.add_rodata(b"IMAGE_ACTIONS_MENU_LABEL");
    let s_replied = img.add_rodata(b"replied_to_user_id");
    let s_appear = img.add_rodata(b"appear");
    let s_scale = img.add_rodata(b"scale");

    // Pipeline 1 choke point (`0x210` stride via `add mul33; lsl4`, >= 0x300 B) + outlined stub + 4 callers.
    let convert_va = img.add_arm64_func(&[ARM64_ADD_MUL33, ARM64_LSL4], 0x320, &[]);
    let stub_pc = img.text_va + img.text.len().next_multiple_of(16) as u64;
    let stub_va = img.add_arm64_func(&[ARM64_NOP, arm64_b(stub_pc + 4, convert_va)], 12, &[]);
    let decoy_callee = img.add_arm64_func(&[ARM64_NOP], 0x340, &[]);
    for i in 0..4 {
        let caller_pc = img.text_va + img.text.len().next_multiple_of(16) as u64;
        let target = if i % 2 == 0 { stub_va } else { convert_va };
        let mut words = vec![arm64_bl(caller_pc, target)];
        if with_decoys {
            // Decoy callee with 4 callers in menu.rs but NO 0x210 stride must be ignored.
            words.push(arm64_bl(caller_pc + 4, decoy_callee));
        }
        img.add_arm64_func(&words, 0x40, &[loc_menu]);
    }

    let msg_va = img.add_arm64_func(&[], 0x80, &[s_msg_ctx, loc_chat, s_copy_img]);
    let guild_va = img.add_arm64_func(&[], 0x80, &[loc_guild, s_mark_read, s_edit_sec]);
    let chan_va = img.add_arm64_func(&[], 0x80, &[loc_chan, s_spoiler]);
    let role_prof_va = img.add_arm64_func(&[], 0x40, &[s_copy_id_role, s_copy_role_lbl]);
    let role_set_va = img.add_arm64_func(&[], 0x40, &[s_copy_id_role, s_copy_role_lbl]);
    let pc_prof_caller = img.text_va + img.text.len().next_multiple_of(16) as u64;
    img.add_arm64_func(&[arm64_bl(pc_prof_caller, role_prof_va)], 0x40, &[]);
    let pc_set_caller = img.text_va + img.text.len().next_multiple_of(16) as u64;
    img.add_arm64_func(&[arm64_bl(pc_set_caller, role_set_va)], 0x40, &[loc_roles_pg]);

    let smenu_va = img.add_arm64_func(&[], 0x80, &[loc_smenu, s_copy_id_auth]);
    let pc_sopen = img.text_va + img.text.len().next_multiple_of(16) as u64;
    let sopen_va = img.add_arm64_func(&[arm64_bl(pc_sopen, smenu_va)], 0x40, &[loc_sres]);

    let hosted_va = img.add_arm64_func(&[], 0x80, &[loc_hosted, s_parts, s_surface]);
    let expr_va = img.add_arm64_func(&[], 0x80, &[s_expr_title, s_copy_id_em]);
    let user_va = img.add_arm64_func(&[], 0x80, &[loc_umenu, s_user_ovf]);
    let mv_more_va = img.add_arm64_func(&[], 0x80, &[loc_mview, s_mv_more]);
    let mv_img_va = img.add_arm64_func(&[], 0x80, &[loc_mview, s_img_ctx, s_img_act]);

    let sq_core_va = img.add_arm64_func(&[], 0x80, &[loc_query, s_replied]);
    let pc_sq_params = img.text_va + img.text.len().next_multiple_of(16) as u64;
    let sq_params_va = img.add_arm64_func(&[arm64_bl(pc_sq_params, sq_core_va)], 0x40, &[loc_query]);
    let sq_ser_va = img.add_arm64_func(&[], 0x80, &[s_replied]);

    let motion_exit_va = img.add_arm64_func(&[], 0x80, &[loc_motion, s_scale]);
    let pc_menter = img.text_va + img.text.len().next_multiple_of(16) as u64;
    let motion_enter_va =
        img.add_arm64_func(&[arm64_bl(pc_menter, motion_exit_va)], 0x80, &[loc_motion, s_appear]);

    if with_decoys {
        // Partial-anchor decoys that must NOT break unique resolution.
        img.add_arm64_func(&[], 0x80, &[s_msg_ctx]); // missing chat/context_menu.rs & COPY_IMAGE
        img.add_arm64_func(&[], 0x80, &[loc_guild, s_mark_read]); // action dispatcher without Edit Security Actions
        img.add_arm64_func(&[], 0x180, &[s_copy_id_role, s_copy_role_lbl]); // oversized >= 0x100B
        // Chat-mention role builder (< 0x100 B) whose caller is in discord-desktop/src/nav/menus.rs.
        let role_mention_va = img.add_arm64_func(&[], 0xc0, &[s_copy_id_role, s_copy_role_lbl]);
        let pc_mention_caller = img.text_va + img.text.len().next_multiple_of(16) as u64;
        img.add_arm64_func(&[arm64_bl(pc_mention_caller, role_mention_va)], 0x40, &[loc_dmenus]);
        img.add_arm64_func(&[], 0x80, &[loc_mview, s_mv_more, s_mv_popout]); // popout container
        img.add_arm64_func(&[], 0x80, &[s_parts]); // missing ManaMenuSurface & hosted/menu.rs
        img.add_arm64_func(&[], 0x80, &[loc_query]); // tabs helper that does NOT call sq_core_va
        img.add_arm64_func(&[], 0x80, &[s_expr_title]); // GIF picker without COPY_ID_EMOJI
        img.add_arm64_func(&[], 0x80, &[s_user_ovf]); // helper without user_menu.rs
        // Floating motion helper in `floating/motion.rs` that calls `motion_exit` WITHOUT
        // referencing `"appear"` — ensures `locate_floating_motion` requires `"appear"`.
        let pc_motion_decoy = img.text_va + img.text.len().next_multiple_of(16) as u64;
        img.add_arm64_func(
            &[arm64_bl(pc_motion_decoy, motion_exit_va)],
            0x80,
            &[loc_motion],
        );
    }

    let rva = |va: u64| Some(va - img.base);
    let sigs = MenuSigs {
        convert_app_menu_rva: rva(convert_va),
        msg_menu_items_rva: rva(msg_va),
        guild_menu_items_rva: rva(guild_va),
        channel_menu_items_rva: rva(chan_va),
        role_menu_items_rva: rva(role_prof_va),
        role_settings_menu_items_rva: rva(role_set_va),
        search_result_menu_rva: rva(smenu_va),
        search_result_open_rva: rva(sopen_va),
        alloc_rva: Some(0x1111),
        dealloc_rva: Some(0x2222),
        hosted_menu_render_rva: rva(hosted_va),
        expr_picker_menu_rva: rva(expr_va),
        user_menu_rva: rva(user_va),
        media_viewer_more_rva: rva(mv_more_va),
        media_viewer_image_menu_rva: rva(mv_img_va),
        search_query_serialize_rva: rva(sq_ser_va),
        search_query_params_rva: rva(sq_params_va),
        search_query_core_rva: rva(sq_core_va),
        motion_enter_rva: rva(motion_enter_va),
        motion_exit_rva: rva(motion_exit_va),
        menu_item_stride: Some(0x210),
        msg_target_msg_off: None,
        hosted_item_stride: None,
    };
    (img, ExpectedMenuRvas { sigs })
}

#[test]
fn locates_all_20_fields_invariant_to_line_shifts_and_decoys() {
    let (base_syn, base_exp) = build_arm64_fixture(0, true);
    let base_img = base_syn.build();
    let base_anchors = MenuAnchors::collect(&base_img);
    let base_got = base_anchors
        .locate(&base_img, &base_syn.refs, Some(0x1111), Some(0x2222))
        .expect("all menu anchors resolve");
    assert_eq!(base_got, base_exp.sigs);
    assert_eq!(base_got.resolved_count(), MenuSigs::TOTAL_FIELDS);
    assert!(base_got.has_pipeline1());
    assert!(base_got.has_pipeline2());
    assert!(base_got.has_search_serializer());
    assert!(base_got.has_motion_fade());

    // Shift every Location line number by +37 and +411; every RVA must stay identical.
    for delta in [37u32, 411u32] {
        let (shifted_syn, shifted_exp) = build_arm64_fixture(delta, true);
        let shifted_img = shifted_syn.build();
        let shifted_anchors = MenuAnchors::collect(&shifted_img);
        let shifted_got = shifted_anchors
            .locate(&shifted_img, &shifted_syn.refs, Some(0x1111), Some(0x2222))
            .expect("line-shifted fixture resolves identically");
        assert_eq!(shifted_got, shifted_exp.sigs);
        assert_eq!(shifted_got, base_got);
    }
}

#[test]
fn detects_x64_pe_convert_app_menu_with_0x210_imul_stride_and_backslash_paths() {
    let mut img = SyntheticImg::x64_pe();
    let loc_menu = img.add_location(r"desktop\discord-desktop-workspace\src\menu.rs", 999, 1);

    // `imul r12, rsi, 0x210` (`4c 69 e6 10 02 00 00`) inside a >= 0x300 B x64 function.
    let convert_va = img.add_x64_func(&[0x4c, 0x69, 0xe6, 0x10, 0x02, 0x00, 0x00], 0x320, &[]);
    // Decoy callee lacking `0x210` stride.
    let decoy_va = img.add_x64_func(&[0x48, 0x89, 0xc8], 0x320, &[]);

    for _ in 0..4 {
        let pc = img.text_va + img.text.len().next_multiple_of(16) as u64;
        let rel1 = (convert_va as i64 - (pc + 5) as i64) as i32;
        let rel2 = (decoy_va as i64 - (pc + 10) as i64) as i32;
        let mut code = Vec::with_capacity(12);
        code.push(0xe8);
        code.extend_from_slice(&rel1.to_le_bytes());
        code.push(0xe8);
        code.extend_from_slice(&rel2.to_le_bytes());
        img.add_x64_func(&code, 0x20, &[loc_menu]);
    }

    let built = img.build();
    let anchors = MenuAnchors::collect(&built);
    let sigs = anchors
        .locate(&built, &img.refs, Some(0x10), Some(0x20))
        .expect("x64 convert_app_menu resolves");
    assert_eq!(sigs.convert_app_menu_rva, Some(convert_va - img.base));
    assert!(sigs.has_pipeline1());
}

#[test]
fn detects_x64_convert_app_menu_with_0x218_imul_stride() {
    let mut img = SyntheticImg::x64_pe();
    let loc_menu = img.add_location(r"desktop\discord-desktop-workspace\src\menu.rs", 999, 1);

    let convert_va = img.add_x64_func(&[0x48, 0x69, 0xc3, 0x18, 0x02, 0x00, 0x00], 0x320, &[]);
    let decoy_va = img.add_x64_func(&[0x48, 0x89, 0xc8], 0x320, &[]);

    for _ in 0..4 {
        let pc = img.text_va + img.text.len().next_multiple_of(16) as u64;
        let rel1 = (convert_va as i64 - (pc + 5) as i64) as i32;
        let rel2 = (decoy_va as i64 - (pc + 10) as i64) as i32;
        let mut code = Vec::with_capacity(12);
        code.push(0xe8);
        code.extend_from_slice(&rel1.to_le_bytes());
        code.push(0xe8);
        code.extend_from_slice(&rel2.to_le_bytes());
        img.add_x64_func(&code, 0x20, &[loc_menu]);
    }

    let built = img.build();
    let anchors = MenuAnchors::collect(&built);
    let sigs = anchors
        .locate(&built, &img.refs, Some(0x10), Some(0x20))
        .expect("x64 convert_app_menu resolves");
    assert_eq!(sigs.convert_app_menu_rva, Some(convert_va - img.base));
    assert_eq!(sigs.menu_item_stride, Some(0x218));
}

#[test]
fn refuses_a_converter_with_two_menu_item_strides() {
    let mut img = SyntheticImg::x64_pe();
    let loc_menu = img.add_location(r"desktop\discord-desktop-workspace\src\menu.rs", 999, 1);

    let convert_va = img.add_x64_func(
        &[
            0x48, 0x69, 0xc3, 0x18, 0x02, 0x00, 0x00, 0x48, 0x69, 0xc3, 0x10, 0x02, 0x00, 0x00,
        ],
        0x320,
        &[],
    );

    for _ in 0..4 {
        let pc = img.text_va + img.text.len().next_multiple_of(16) as u64;
        let rel = (convert_va as i64 - (pc + 5) as i64) as i32;
        let mut code = vec![0xe8];
        code.extend_from_slice(&rel.to_le_bytes());
        img.add_x64_func(&code, 0x20, &[loc_menu]);
    }

    let built = img.build();
    let anchors = MenuAnchors::collect(&built);
    let sigs = anchors
        .locate(&built, &img.refs, Some(0x10), Some(0x20))
        .expect("other anchors still resolve");
    assert_eq!(sigs.convert_app_menu_rva, None);
    assert_eq!(sigs.menu_item_stride, None);
}

#[test]
fn refuses_ambiguous_duplicate_candidates() {
    let (mut syn, _) = build_arm64_fixture(0, false);
    // Add a second identical `MessageContextMenu` + `context_menu.rs` + `COPY_IMAGE_MENU_ITEM`
    // function so `only(...)` refuses ambiguity instead of picking arbitrarily.
    let loc_chat = syn.add_location("desktop/discord-desktop-chat/src/chat/context_menu.rs", 999, 1);
    let s_msg = syn.add_rodata(b"MessageContextMenu");
    let s_img = syn.add_rodata(b"COPY_IMAGE_MENU_ITEM");
    syn.add_arm64_func(&[], 0x80, &[loc_chat, s_msg, s_img]);

    let built = syn.build();
    let anchors = MenuAnchors::collect(&built);
    let sigs = anchors
        .locate(&built, &syn.refs, Some(0x1111), Some(0x2222))
        .expect("other anchors still resolve");
    assert_eq!(sigs.msg_menu_items_rva, None);
    assert!(sigs.convert_app_menu_rva.is_some());
    assert!(sigs.hosted_menu_render_rva.is_some());
}
