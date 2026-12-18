//! Extra synthetic tests for ARM64 outlined upload-slot thunks, leaf `ret` helpers,
//! non-NUL trailing rodata bytes, and decoy rejection across vtables, forum serializers,
//! and sibling upload-slot builders.

use super::tests_message_gates::{archs, full_program, scan_fixture, Op, Program, VtableDef};
use crate::image::Arch;

#[test]
fn arm64_upload_slots_handle_non_nul_trailing_bytes_outlined_len_thunk_and_leaf_rets() {
    // Models LLVM ARM64 outlining in Discord Phoenix:
    // - `"filename"` followed immediately by non-NUL, non-identifier table bytes
    // - `mov w1, #8; b str_from` outlined into a tail-jump thunk behind a branch island
    // - tiny leaf `ret` helpers (size <= 32, zero calls/branches) between `"id"`/`"filename"`
    //   and after `str_clone`
    const RAW_FILENAME: &[u8] = b"filename\x06\x05\x08\x07\x0e\x0c\n\x05";

    let program: Program = vec![
        ("str_from", vec![Op::Pad(48)]),
        ("val_from_str", vec![Op::Pad(48)]),
        ("map_insert", vec![Op::Pad(48)]),
        ("drop_opt_val", vec![Op::Pad(48)]),
        ("str_clone", vec![Op::Pad(48)]),
        ("val_from_id_alt", vec![Op::Pad(48)]),
        // Tiny leaf outlined `ret` helpers (<= 32 bytes, straight-line + `ret`).
        ("leaf_copy_regs", vec![Op::Pad(8)]),
        ("leaf_copy_vec", vec![Op::Pad(16)]),
        // Branch island -> leaf helper.
        ("island_leaf_1", vec![Op::Jump("leaf_copy_regs")]),
        ("island_leaf_2", vec![Op::Jump("leaf_copy_vec")]),
        // Branch island -> outlined `mov w1, #8; b island_str_from` -> `str_from`.
        ("island_str_from", vec![Op::Jump("str_from")]),
        (
            "thunk_len8_str_from",
            vec![Op::LenImm(8), Op::Jump("island_str_from")],
        ),
        ("island_len8_str_from", vec![Op::Jump("thunk_len8_str_from")]),
        (
            "upload_slot_primary",
            vec![
                Op::Pad(0x180),
                Op::Text("id"),
                Op::LenImm(2),
                Op::Call("str_from"),
                Op::Call("val_from_str"),
                Op::Call("map_insert"),
                Op::Call("drop_opt_val"),
                Op::Call("island_leaf_1"),
                Op::RawBytes(RAW_FILENAME),
                Op::Call("island_len8_str_from"),
                Op::StackAddr(0x30),
                Op::FieldAddr(0x1e8),
                Op::Call("str_clone"),
                Op::Call("island_leaf_2"),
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
                Op::RawBytes(RAW_FILENAME),
                Op::Call("island_len8_str_from"),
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

    let (sigs, at) = scan_fixture(Arch::Arm64, &program, &[], None, None, None);
    assert_eq!(sigs.upload_slot_req_rva, at("upload_slot_primary"));
    assert_eq!(sigs.upload_slot_req_alt_rva, at("upload_slot_alt"));
    assert_eq!(sigs.upload_filename_off, Some(0x1e8));
    assert_eq!(sigs.upload_string_from_rva, at("str_from"));
    assert_eq!(sigs.upload_value_from_str_rva, at("val_from_str"));
    assert_eq!(sigs.upload_map_insert_rva, at("map_insert"));
    assert_eq!(sigs.upload_drop_opt_val_rva, at("drop_opt_val"));
    assert!(sigs.has_upload_slot_rename());
}

#[test]
fn rejects_mismatched_vtable_create_sched_serializers_and_wrong_offset_alt_sibling() {
    for arch in archs() {
        let (mut program, mut vtables) = full_program(0);

        // 1. Mismatched `call_mut != call_fn` vtable pointing to a competing defer helper must be ignored.
        program.push((
            "decoy_defer_helper",
            vec![Op::Pad(24), Op::Call("alloc_fn"), Op::Jump("app_defer")],
        ));
        program.push((
            "decoy_mismatch_cb",
            vec![Op::Pad(32), Op::Call("str_clone"), Op::Jump("decoy_defer_helper")],
        ));
        vtables.push(VtableDef {
            name: "mismatched_fn_vt",
            size: 0x70,
            align: 8,
            drop_fn: "drop_stub",
            call_once: "decoy_mismatch_cb",
            call_mut: "decoy_mismatch_cb",
            call_fn: "decoy_dialog_cb",
        });
        if let Some((_, ops)) = program.iter_mut().find(|(n, _)| *n == "jump_gate") {
            ops.push(Op::Vtable("mismatched_fn_vt"));
        }

        // 2. `create_msg_to_val` and `sched_msg_to_val` calling `forum_ser` + `parse_json_value`
        //    must still be excluded from `locate_forum_post_to_value`.
        if let Some((_, ops)) = program.iter_mut().find(|(n, _)| *n == "create_msg_to_val") {
            ops.push(Op::Call("forum_ser"));
        }
        program.push((
            "sched_msg_to_val",
            vec![
                Op::Pad(128),
                Op::Call("forum_ser"),
                Op::Call("parse_json_value"),
            ],
        ));
        if let Some((_, ops)) = program.iter_mut().find(|(n, _)| *n == "forum_post_caller") {
            ops.push(Op::Call("sched_msg_to_val"));
        }

        // 3. Sibling callee of `upload_slot_caller` matching strings & helpers but using the wrong
        //    struct field offset (`0x240 != 0x1e8`) must be rejected by `locate_upload_slot_alt`.
        program.push((
            "upload_slot_alt_wrong_off",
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
                Op::FieldAddr(0x240),
                Op::Call("str_clone"),
                Op::Call("map_insert"),
                Op::Call("drop_opt_val"),
                Op::Text("file_size"),
            ],
        ));
        if let Some((_, ops)) = program.iter_mut().find(|(n, _)| *n == "upload_slot_caller") {
            ops.push(Op::Call("upload_slot_alt_wrong_off"));
        }

        let (sigs, at) = scan_fixture(
            arch,
            &program,
            &vtables,
            Some("parse_json_value"),
            Some("create_msg_to_val"),
            Some("sched_msg_to_val"),
        );
        assert_eq!(sigs.jump_confirm_defer_rva, at("defer_confirm"), "{arch:?}");
        assert_eq!(sigs.forum_post_to_value_rva, at("forum_post_to_val"), "{arch:?}");
        assert_eq!(sigs.upload_slot_req_alt_rva, at("upload_slot_alt"), "{arch:?}");
    }
}

#[test]
fn forum_post_fallback_works_without_attachment_pointer_anchor() {
    for arch in archs() {
        let (mut program, vtables) = full_program(0);
        program.retain(|(n, _)| *n != "forum_post_caller");
        let (sigs, at) = scan_fixture(
            arch,
            &program,
            &vtables,
            Some("parse_json_value"),
            Some("create_msg_to_val"),
            None,
        );
        assert_eq!(
            sigs.forum_post_to_value_rva,
            at("forum_post_to_val"),
            "{arch:?}"
        );
    }
}

#[test]
fn detects_upload_insert_full_and_bare_value_drop_vs_map_insert_option_drop() {
    for arch in archs() {
        // 1. 2.0.101081 layout: `Map::insert` wrapper (no `+0x38`) + unconditional `drop_in_place::<Option<Value>>`.
        let (legacy_prog, vtables) = full_program(0);
        let (legacy_sigs, _) = scan_fixture(
            arch,
            &legacy_prog,
            &vtables,
            Some("parse_json_value"),
            Some("create_msg_to_val"),
            None,
        );
        assert!(!legacy_sigs.upload_insert_returns_full, "{arch:?}");
        assert!(!legacy_sigs.upload_drop_is_bare_value, "{arch:?}");

        // 2. 2.0.101686 layout: `IndexMap::insert_full` (reads `hash_builder` at `+0x38`) +
        //    `CondBranch`-gated bare `drop_in_place::<Value>`.
        let (mut new_prog, vtables2) = full_program(0);
        if let Some((_, ops)) = new_prog.iter_mut().find(|(n, _)| *n == "map_insert") {
            *ops = vec![Op::FieldAddr(0x38), Op::Pad(48)];
        }
        if let Some((_, ops)) = new_prog
            .iter_mut()
            .find(|(n, _)| *n == "upload_slot_primary")
        {
            let mut updated = Vec::with_capacity(ops.len() + 2);
            for op in ops.iter().copied() {
                if matches!(op, Op::Call("drop_opt_val")) {
                    updated.push(Op::CondBranch);
                }
                updated.push(op);
            }
            *ops = updated;
        }
        let (new_sigs, _) = scan_fixture(
            arch,
            &new_prog,
            &vtables2,
            Some("parse_json_value"),
            Some("create_msg_to_val"),
            None,
        );
        assert!(new_sigs.upload_insert_returns_full, "{arch:?}");
        assert!(new_sigs.upload_drop_is_bare_value, "{arch:?}");
    }
}
