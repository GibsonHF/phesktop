//! Synthetic arm64 (Mach-O), x86-64 (PE), and ELF unit tests for line-free `locate_actions`.


use super::test_fixture::build_full_arm64_fixture;
use super::*;
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};
#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
use crate::image::CodeRef;

#[test]
fn locates_all_41_fields_even_when_every_line_number_is_shifted() {
    let f = build_full_arm64_fixture(73);
    let img = f.b.image();
    let sigs = ActionAnchors::collect(&img)
        .locate(
            &img,
            &f.b.refs,
            Some(0x9999),
            Some(f.translate_rva),
            Some(f.alloc_rva),
            Some(0x2222),
        )
        .expect("shifted arm64 scan succeeds");

    assert_eq!(sigs.app_borrow_mut_rva, Some(img.va_to_rva(f.borrow_mut_va)));
    assert_eq!(sigs.app_finish_update_rva, Some(img.va_to_rva(f.finish_va)));
    assert_eq!(sigs.app_guard_drop_rva, Some(img.va_to_rva(f.guard_drop_va)));
    assert_eq!(sigs.pending_updates_off, Some(0x5e0));
    assert_eq!(sigs.location_rva, Some(img.va_to_rva(f.loc_deep_links)));
    assert_eq!(sigs.entity_map_read_rva, Some(img.va_to_rva(f.entity_read_va)));
    assert_eq!(sigs.try_global_accounts_rva, Some(img.va_to_rva(f.try_global_acct_va)));
    assert_eq!(sigs.first_account_rva, Some(img.va_to_rva(f.first_acct_va)));
    assert_eq!(sigs.shared_client_rva, Some(img.va_to_rva(f.shared_client_va)));
    assert_eq!(sigs.account_key_rva, Some(img.va_to_rva(f.account_key_va)));
    assert_eq!(sigs.deep_link_rva, Some(img.va_to_rva(f.deep_link_va)));
    assert_eq!(sigs.platform_state_rva, Some(img.va_to_rva(f.try_global_plat_va)));
    assert_eq!(sigs.window_workspace_rva, Some(img.va_to_rva(f.win_ws_leaf_va)));
    assert_eq!(sigs.entry_window_off, Some(0xe8));
    assert_eq!(sigs.composer_mention_rva, Some(img.va_to_rva(f.mention_va)));
    assert_eq!(sigs.workspace_panes_off, Some(0xd28));
    assert_eq!(sigs.toast_rva, Some(img.va_to_rva(f.toast_va)));
    assert_eq!(sigs.confirm_rva, Some(img.va_to_rva(f.confirm_va)));
    assert_eq!(sigs.clipboard_new_string_rva, Some(img.va_to_rva(f.clip_new_va)));
    assert_eq!(sigs.write_to_clipboard_rva, Some(img.va_to_rva(f.clip_write_va)));
    assert_eq!(sigs.task_detach_rva, Some(img.va_to_rva(f.detach_va)));
    assert_eq!(sigs.open_url_rva, Some(img.va_to_rva(f.open_url_va)));
    assert_eq!(sigs.entity_map_off, Some(0x28));
    assert_eq!(sigs.app_windows_ptr_off, Some(0x108));
    assert_eq!(sigs.app_windows_len_off, Some(0x110));
    assert_eq!(sigs.app_windows_slot_size, Some(16));
    assert_eq!(sigs.app_weak_self_off, Some(0x2f8));
    assert_eq!(sigs.app_platform_off, Some(0x300));
    assert_eq!(sigs.platform_active_window_slot, Some(0xa0));
    assert_eq!(sigs.platform_state_ptr_off, Some(8));
    assert_eq!(sigs.platform_state_len_off, Some(0x10));
    assert_eq!(sigs.platform_state_entry_stride, Some(0x138));
    assert_eq!(sigs.panes_host_list_slot, Some(0x38));
    assert_eq!(sigs.chat_pane_channel_slot, Some(0x40));
    assert_eq!(sigs.chat_pane_in_window_slot, Some(0x88));
    assert_eq!(sigs.chat_pane_insert_slot, Some(0xc8));
    assert_eq!(sigs.chat_pane_get_text_slot, Some(0x118));
    assert_eq!(sigs.chat_pane_replace_slot, Some(0x120));
    assert_eq!(sigs.core_and_layout_resolved_count(), ActionSigs::CORE_AND_LAYOUT_FIELDS);
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn pe_x64_handles_mixed_slash_locations_and_leaf_thunks() {
    let (base, text_va, rodata_va, data_va) = (
        0x1_4000_0000u64,
        0x1_4000_1000u64,
        0x1_4010_0000u64,
        0x1_4020_0000u64,
    );
    let (mut rodata, mut data, mut text, mut starts) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    let push_rel = |buf: &mut Vec<u8>, op: u8, target: u64| {
        let next = text_va + buf.len() as u64 + 5;
        buf.push(op);
        buf.extend_from_slice(&((target as i64 - next as i64) as i32).to_le_bytes());
    };
    let path = b"desktop/mana-foundation/src\\external_url.rs";
    let path_va = rodata_va;
    rodata.extend_from_slice(path);
    while !rodata.len().is_multiple_of(8) {
        rodata.push(0);
    }
    let loc_ext = data_va;
    data.extend_from_slice(&path_va.to_le_bytes());
    data.extend_from_slice(&(path.len() as u64).to_le_bytes());
    data.extend_from_slice(&999u32.to_le_bytes());
    data.extend_from_slice(&35u32.to_le_bytes());
    let str_nothing_va = rodata_va + rodata.len() as u64;
    rodata.extend_from_slice(b"deep link: nothing in the app");

    let shared_va = text_va;
    starts.push(shared_va);
    text.extend_from_slice(&[0x48, 0x8d, 0x41, 0x20, 0xc3]);
    let key_va = text_va + text.len() as u64;
    starts.push(key_va);
    text.extend_from_slice(&[0x48, 0x8b, 0x41, 0x30, 0x48, 0x8d, 0x51, 0x20, 0x48, 0x89, 0xc1]);
    starts.push(text_va + text.len() as u64);
    push_rel(&mut text, 0xe9, text_va + 0x200);
    text.resize(0x40, 0x90);

    let open_url_va = text_va + text.len() as u64;
    starts.push(open_url_va);
    text.extend_from_slice(&[0x48, 0x8b, 0x80, 0xe0, 0x00, 0x00, 0x00, 0xff, 0xe0]);
    text.resize(0x80, 0x90);

    let nothing_va = text_va + text.len() as u64;
    starts.push(nothing_va);
    push_rel(&mut text, 0xe8, key_va);
    push_rel(&mut text, 0xe8, shared_va);
    text.push(0xc3);
    text.resize(0xc0, 0x90);

    let ext_va = text_va + text.len() as u64;
    starts.push(ext_va);
    push_rel(&mut text, 0xe8, open_url_va);
    text.push(0xc3);
    text.resize(0x210, 0x90);

    let img = BinaryImage {
        format: BinaryFormat::Pe,
        arch: Arch::X64,
        base_va: base,
        slide: 0,
        text: Section { name: ".text".to_owned(), va: text_va, bytes: &text, executable: true },
        rodata: vec![Section {
            name: ".rdata".to_owned(),
            va: rodata_va,
            bytes: &rodata,
            executable: false,
        }],
        data: vec![Section {
            name: ".rdata".to_owned(),
            va: data_va,
            bytes: &data,
            executable: false,
        }],
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    };
    let refs = vec![
        CodeRef { insn_va: nothing_va, target_va: str_nothing_va },
        CodeRef { insn_va: ext_va, target_va: loc_ext },
    ];
    let sigs = ActionAnchors::collect(&img)
        .locate(&img, &refs, None, None, None, None)
        .expect("PE x64 scan succeeds");
    assert_eq!(sigs.shared_client_rva, Some(img.va_to_rva(shared_va)));
    assert_eq!(sigs.account_key_rva, Some(img.va_to_rva(key_va)));
    assert_eq!(sigs.open_url_rva, Some(img.va_to_rva(open_url_va)));
}
