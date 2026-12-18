//! Synthetic AArch64 and x86-64 tests for line-free `message_gates` locators, including decoy
//! rejection and address/layout shift resilience.

use std::collections::HashSet;

use super::message_gates::{locate_message_gates, MessageGateAnchors, MessageGateSigs};
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};
use crate::locate::find_code_refs;

const TEXT_VA: u64 = 0x10_0000;
const RODATA_VA: u64 = 0x20_0000;
const DATA_VA: u64 = 0x30_0000;

#[derive(Clone, Copy)]
pub(super) enum Op {
    Call(&'static str),
    Jump(&'static str),
    Text(&'static str),
    /// Raw rodata bytes placed verbatim (without a trailing NUL byte).
    RawBytes(&'static [u8]),
    Vtable(&'static str),
    /// Loads a small immediate length into an argument register (`r8` on x64, `x1` on arm64).
    LenImm(u8),
    /// Computes `&base + off` into a non-stack register (`rsi`/`x19`).
    FieldAddr(u16),
    /// Computes `&sp + off` (must be ignored by field-offset decoding).
    StackAddr(u16),
    /// Conditional branch skipping over a bare `drop_in_place::<Value>` when `Option` is `None`.
    CondBranch,
    Pad(usize),
}

pub(super) struct VtableDef {
    pub(super) name: &'static str,
    pub(super) size: u64,
    pub(super) align: u64,
    pub(super) drop_fn: &'static str,
    pub(super) call_once: &'static str,
    pub(super) call_mut: &'static str,
    pub(super) call_fn: &'static str,
}

pub(super) type Program = Vec<(&'static str, Vec<Op>)>;

pub(super) fn archs() -> Vec<Arch> {
    if cfg!(any(target_arch = "x86_64", feature = "all-targets")) {
        vec![Arch::Arm64, Arch::X64]
    } else {
        vec![Arch::Arm64]
    }
}

fn encode(arch: Arch, op: Op, pc: u64, target: u64) -> Vec<u8> {
    let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let rel32 = |len: u64| ((target as i64 - (pc + len) as i64) as i32).to_le_bytes();
    match (arch, op) {
        (Arch::Arm64, Op::Call(_)) => {
            words(&[0x9400_0000 | (((target as i64 - pc as i64) >> 2) as u32 & 0x03ff_ffff)])
        }
        (Arch::Arm64, Op::Jump(_)) => {
            words(&[0x1400_0000 | (((target as i64 - pc as i64) >> 2) as u32 & 0x03ff_ffff)])
        }
        (Arch::Arm64, Op::Text(_) | Op::RawBytes(_) | Op::Vtable(_)) => {
            let pages = ((target >> 12) as i64 - (pc >> 12) as i64) as u32;
            words(&[
                0x9000_0000 | ((pages & 3) << 29) | (((pages >> 2) & 0x7_ffff) << 5),
                0x9100_0000 | (((target & 0xfff) as u32) << 10),
            ])
        }
        (Arch::Arm64, Op::LenImm(n)) => words(&[0x5280_0001 | ((n as u32) << 5)]), // mov w1, #n
        (Arch::Arm64, Op::FieldAddr(off)) => {
            // add x1, x19, #off
            words(&[0x9100_0261 | (((off as u32) & 0xfff) << 10)])
        }
        (Arch::Arm64, Op::StackAddr(off)) => {
            // add x1, sp, #off
            words(&[0x9100_03e1 | (((off as u32) & 0xfff) << 10)])
        }
        (Arch::Arm64, Op::CondBranch) => words(&[0x5400_0040]), // b.eq +8
        (Arch::Arm64, Op::Pad(n)) => words(&vec![0xd503_201f; n / 4]),
        (Arch::X64, Op::Call(_)) => [&[0xe8][..], &rel32(5)].concat(),
        (Arch::X64, Op::Jump(_)) => [&[0xe9][..], &rel32(5)].concat(),
        (Arch::X64, Op::Text(_) | Op::RawBytes(_) | Op::Vtable(_)) => {
            [&[0x48, 0x8d, 0x15][..], &rel32(7)].concat()
        }
        (Arch::X64, Op::LenImm(n)) => vec![0x6a, n, 0x41, 0x58], // push imm8; pop r8
        (Arch::X64, Op::FieldAddr(off)) => {
            // leaq disp32(%rsi), %rdx
            [&[0x48, 0x8d, 0x96][..], &(off as u32).to_le_bytes()].concat()
        }
        (Arch::X64, Op::StackAddr(off)) => {
            // leaq disp32(%rbp), %rdx
            [&[0x48, 0x8d, 0x95][..], &(off as u32).to_le_bytes()].concat()
        }
        (Arch::X64, Op::CondBranch) => vec![0x74, 0x05], // je +5
        (Arch::X64, Op::Pad(n)) => vec![0x90; n],
    }
}

fn ret(arch: Arch) -> &'static [u8] {
    match arch {
        Arch::Arm64 => &[0xc0, 0x03, 0x5f, 0xd6],
        Arch::X64 => &[0xc3],
    }
}

pub(super) fn scan_fixture(
    arch: Arch,
    program: &Program,
    vtables: &[VtableDef],
    parse_name: Option<&str>,
    create_name: Option<&str>,
    sched_name: Option<&str>,
) -> (MessageGateSigs, impl Fn(&str) -> Option<u64>) {
    let mut starts = Vec::new();
    let mut va = TEXT_VA;
    for (_, ops) in program {
        starts.push(va);
        va += ops
            .iter()
            .map(|op| encode(arch, *op, va, va).len() as u64)
            .sum::<u64>();
        va += ret(arch).len() as u64;
    }
    let names: Vec<&'static str> = program.iter().map(|(n, _)| *n).collect();
    let fn_va = |name: &str| -> u64 {
        let idx = names.iter().position(|n| *n == name).unwrap();
        starts[idx]
    };

    let mut rodata = Vec::new();
    let mut texts: Vec<(&'static [u8], u64)> = Vec::new();
    for (_, ops) in program {
        for op in ops {
            match *op {
                Op::Text(s) => {
                    let b = s.as_bytes();
                    if !texts.iter().any(|(k, _)| *k == b) {
                        let tva = RODATA_VA + rodata.len() as u64;
                        rodata.extend_from_slice(b);
                        rodata.push(0);
                        texts.push((b, tva));
                    }
                }
                Op::RawBytes(b) if !texts.iter().any(|(k, _)| *k == b) => {
                    let tva = RODATA_VA + rodata.len() as u64;
                    rodata.extend_from_slice(b);
                    texts.push((b, tva));
                }
                _ => {}
            }
        }
    }

    let mut data = Vec::new();
    let mut vt_vas: Vec<(&'static str, u64)> = Vec::new();
    for vt in vtables {
        let vva = DATA_VA + data.len() as u64;
        for w in [
            fn_va(vt.drop_fn),
            vt.size,
            vt.align,
            fn_va(vt.call_once),
            fn_va(vt.call_mut),
            fn_va(vt.call_fn),
        ] {
            data.extend_from_slice(&w.to_le_bytes());
        }
        vt_vas.push((vt.name, vva));
    }

    let mut text = Vec::new();
    for (idx, (_, ops)) in program.iter().enumerate() {
        let mut pc = starts[idx];
        for op in ops {
            let target = match *op {
                Op::Call(n) | Op::Jump(n) => fn_va(n),
                Op::Text(s) => texts.iter().find(|(k, _)| *k == s.as_bytes()).unwrap().1,
                Op::RawBytes(b) => texts.iter().find(|(k, _)| *k == b).unwrap().1,
                Op::Vtable(n) => vt_vas.iter().find(|(k, _)| *k == n).unwrap().1,
                Op::LenImm(_)
                | Op::FieldAddr(_)
                | Op::StackAddr(_)
                | Op::CondBranch
                | Op::Pad(_) => pc,
            };
            let bytes = encode(arch, *op, pc, target);
            pc += bytes.len() as u64;
            text.extend_from_slice(&bytes);
        }
        text.extend_from_slice(ret(arch));
    }

    let format = match arch {
        Arch::Arm64 => BinaryFormat::MachO,
        Arch::X64 => BinaryFormat::Pe,
    };
    let img = BinaryImage {
        format,
        arch,
        base_va: 0,
        slide: 0,
        pointer_mode: PointerMode::Direct,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT_VA,
            bytes: &text,
            executable: true,
        },
        rodata: vec![Section {
            name: ".rdata".to_owned(),
            va: RODATA_VA,
            bytes: &rodata,
            executable: false,
        }],
        data: vec![Section {
            name: ".data".to_owned(),
            va: DATA_VA,
            bytes: &data,
            executable: false,
        }],
        function_starts: starts.clone(),
        relocs: Vec::new(),
    };

    let anchors = MessageGateAnchors::collect(&img);
    let mut targets = HashSet::new();
    anchors.extend_targets(&mut targets);
    let refs = find_code_refs(&img, &targets);
    let sigs = locate_message_gates(
        &img,
        &anchors,
        &refs,
        parse_name.map(&fn_va),
        create_name.map(&fn_va),
        sched_name.map(&fn_va),
    );
    let lookup_starts = starts;
    let lookup = move |name: &str| {
        let idx = names.iter().position(|n| *n == name)?;
        Some(lookup_starts[idx])
    };
    (sigs, lookup)
}

pub(super) fn full_program(pad: usize) -> (Program, Vec<VtableDef>) {
    let program: Program = vec![
        ("alloc_fn", vec![Op::Pad(48)]),
        ("app_defer", vec![Op::Pad(48)]),
        ("drop_stub", vec![Op::Pad(48)]),
        ("parse_json_value", vec![Op::Pad(48)]),
        ("str_from", vec![Op::Pad(48)]),
        ("val_from_str", vec![Op::Pad(48)]),
        ("map_insert", vec![Op::Pad(48)]),
        ("drop_opt_val", vec![Op::Pad(48)]),
        ("str_clone", vec![Op::Pad(48)]),
        ("val_from_id_alt", vec![Op::Pad(48)]),
        (
            "defer_confirm",
            vec![Op::Pad(24), Op::Call("alloc_fn"), Op::Jump("app_defer")],
        ),
        (
            "dialog_btn_cb",
            vec![Op::Pad(32), Op::Call("str_clone"), Op::Jump("defer_confirm")],
        ),
        (
            "decoy_dialog_cb",
            vec![Op::Pad(128), Op::Call("str_clone")],
        ),
        (
            "jump_alert_decoy",
            vec![Op::Text("UNBLOCK_TO_JUMP_TITLE"), Op::Pad(32)],
        ),
        (
            "jump_alert",
            vec![
                Op::Pad(pad),
                Op::Text("UNBLOCK_TO_JUMP_TITLE"),
                Op::Text("UNBLOCK_TO_JUMP_BODY"),
                Op::Text("UNIGNORE_TO_JUMP_TITLE"),
                Op::Text("JUMP_REJECTED_SPAM_TITLE"),
            ],
        ),
        (
            "jump_gate",
            vec![
                Op::Pad(128 + pad),
                Op::Call("jump_alert"),
                Op::Vtable("decoy_vt"),
                Op::Vtable("confirm_vt"),
            ],
        ),
        (
            "forum_ser",
            vec![
                Op::Pad(64),
                Op::Text("auto_archive_duration"),
                Op::Text("applied_tags"),
            ],
        ),
        (
            "create_msg_to_val",
            vec![Op::Pad(128), Op::Call("parse_json_value")],
        ),
        (
            "forum_post_to_val",
            vec![
                Op::Pad(128 + pad),
                Op::Call("forum_ser"),
                Op::Call("parse_json_value"),
            ],
        ),
        (
            "forum_post_caller",
            vec![
                Op::Pad(64),
                Op::Call("create_msg_to_val"),
                Op::Call("forum_post_to_val"),
                Op::Text("/message/attachments"),
            ],
        ),
        (
            "upload_slot_decoy",
            vec![
                Op::Pad(0x200),
                Op::Text("filename"),
                Op::Text("file_size"),
                Op::Call("str_from"),
            ],
        ),
        (
            "upload_slot_primary",
            vec![
                Op::Pad(0x180 + pad),
                Op::Text("id"),
                Op::LenImm(2),
                Op::Call("str_from"),
                Op::Call("val_from_str"),
                Op::Call("map_insert"),
                Op::Call("drop_opt_val"),
                Op::Text("filename"),
                Op::LenImm(8),
                Op::Call("str_from"),
                Op::StackAddr(0x30),
                Op::FieldAddr(0x1e8),
                Op::Call("str_clone"),
                Op::Call("map_insert"),
                Op::Call("drop_opt_val"),
                Op::Text("file_size"),
                Op::Text("is_clip"),
                Op::Text("original_content_type"),
            ],
        ),
        (
            "upload_slot_alt",
            vec![
                Op::Pad(0x120),
                Op::Text("id"),
                Op::LenImm(2),
                Op::Call("str_from"),
                Op::Call("val_from_id_alt"),
                Op::Call("map_insert"),
                Op::Call("drop_opt_val"),
                Op::Text("filename"),
                Op::LenImm(8),
                Op::Call("str_from"),
                Op::FieldAddr(0x1e8),
                Op::Call("str_clone"),
                Op::Call("map_insert"),
                Op::Call("drop_opt_val"),
                Op::Text("file_size"),
            ],
        ),
        (
            "upload_slot_caller",
            vec![
                Op::Pad(64),
                Op::Call("upload_slot_alt"),
                Op::Call("upload_slot_primary"),
            ],
        ),
    ];
    let vtables = vec![
        VtableDef {
            name: "decoy_vt",
            size: 0x68,
            align: 8,
            drop_fn: "drop_stub",
            call_once: "decoy_dialog_cb",
            call_mut: "decoy_dialog_cb",
            call_fn: "decoy_dialog_cb",
        },
        VtableDef {
            name: "confirm_vt",
            size: 0x70,
            align: 8,
            drop_fn: "drop_stub",
            call_once: "dialog_btn_cb",
            call_mut: "dialog_btn_cb",
            call_fn: "dialog_btn_cb",
        },
    ];
    (program, vtables)
}

#[test]
fn resolves_all_message_gates_and_survives_layout_shift() {
    for arch in archs() {
        for pad in [0usize, 64] {
            let (program, vtables) = full_program(pad);
            let (sigs, at) = scan_fixture(
                arch,
                &program,
                &vtables,
                Some("parse_json_value"),
                Some("create_msg_to_val"),
                None,
            );
            assert_eq!(sigs.jump_alert_rva, at("jump_alert"), "{arch:?} pad={pad}");
            assert_eq!(sigs.jump_gate_rva, at("jump_gate"), "{arch:?} pad={pad}");
            assert_eq!(
                sigs.jump_confirm_defer_rva,
                at("defer_confirm"),
                "{arch:?} pad={pad}"
            );
            assert!(sigs.has_jump_gate());
            assert_eq!(
                sigs.forum_post_to_value_rva,
                at("forum_post_to_val"),
                "{arch:?} pad={pad}"
            );
            assert_eq!(
                sigs.upload_slot_req_rva,
                at("upload_slot_primary"),
                "{arch:?} pad={pad}"
            );
            assert_eq!(
                sigs.upload_slot_req_alt_rva,
                at("upload_slot_alt"),
                "{arch:?} pad={pad}"
            );
            assert_eq!(sigs.upload_filename_off, Some(0x1e8), "{arch:?} pad={pad}");
            assert_eq!(sigs.upload_string_from_rva, at("str_from"));
            assert_eq!(sigs.upload_value_from_str_rva, at("val_from_str"));
            assert_eq!(sigs.upload_map_insert_rva, at("map_insert"));
            assert_eq!(sigs.upload_drop_opt_val_rva, at("drop_opt_val"));
            assert!(sigs.has_upload_slot_rename());
        }
    }
}

#[test]
fn rejects_ambiguous_or_mismatched_decoys() {
    for arch in archs() {
        let (mut program, vtables) = full_program(0);
        // Duplicate jump alert with the same 4 strings must fail closed.
        program.push((
            "jump_alert_dup",
            vec![
                Op::Text("UNBLOCK_TO_JUMP_TITLE"),
                Op::Text("UNBLOCK_TO_JUMP_BODY"),
                Op::Text("UNIGNORE_TO_JUMP_TITLE"),
                Op::Text("JUMP_REJECTED_SPAM_TITLE"),
            ],
        ));
        // Break upload_slot_primary's second Map::insert so cross-check rejects it.
        if let Some((_, ops)) = program.iter_mut().find(|(n, _)| *n == "upload_slot_primary") {
            if let Some(last_ins) = ops
                .iter_mut()
                .rev()
                .find(|op| matches!(op, Op::Call("map_insert")))
            {
                *last_ins = Op::Call("val_from_id_alt");
            }
        }
        let (sigs, _) = scan_fixture(
            arch,
            &program,
            &vtables,
            Some("parse_json_value"),
            Some("create_msg_to_val"),
            None,
        );
        assert_eq!(sigs.jump_alert_rva, None, "{arch:?}");
        assert_eq!(sigs.jump_gate_rva, None, "{arch:?}");
        assert_eq!(sigs.jump_confirm_defer_rva, None, "{arch:?}");
        assert!(!sigs.has_jump_gate());
        assert_eq!(sigs.upload_slot_req_rva, None, "{arch:?}");
        assert!(!sigs.has_upload_slot_rename());
    }
}
