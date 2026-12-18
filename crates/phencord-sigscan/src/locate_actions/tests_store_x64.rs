//! x64 unit tests for the `2.0.101989` store layout: thin `ChannelMap` getters, `r12`-based current
//! user compare and `rbp`-based `State` table loads.

use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef, PointerMode, Section};
use crate::locate_actions::ActionAnchors;

const BASE: u64 = 0x1_4000_0000;
const TEXT_VA: u64 = BASE + 0x1000;
const RO_VA: u64 = BASE + 0x10_0000;
const DATA_VA: u64 = BASE + 0x20_0000;

fn thin_getter(callee_rel: i32, lea: [u8; 4], shl: u8, entries_off: u8) -> Vec<u8> {
    let mut code = vec![0x53, 0x48, 0x89, 0xfb, 0xe8];
    code.extend_from_slice(&callee_rel.to_le_bytes());
    code.extend_from_slice(&[0x48, 0x8d, 0x0c]);
    code.push(lea[3]);
    code.extend_from_slice(&[0x48, 0xc1, 0xe1, shl]);
    code.extend_from_slice(&[0x48, 0x03, 0x4b, entries_off, 0x31, 0xf6]);
    code.extend_from_slice(&[0x48, 0x3b, 0x53, entries_off + 8]);
    code.extend_from_slice(&[0x48, 0x0f, 0x43, 0xce, 0xa8, 0x01, 0x48, 0x0f, 0x44, 0xce]);
    code.extend_from_slice(&[0x48, 0x89, 0xc8, 0x5b, 0xc3]);
    code
}

fn pad_fn(text: &mut Vec<u8>, starts: &mut Vec<u64>, body: &[u8], size: usize) -> u64 {
    let va = TEXT_VA + text.len() as u64;
    starts.push(va);
    text.extend_from_slice(body);
    text.resize(text.len() + size - body.len(), 0xcc);
    va
}

fn image<'a>(
    text: &'a [u8],
    rodata: &'a [u8],
    data: &'a [u8],
    function_starts: Vec<u64>,
) -> BinaryImage<'a> {
    BinaryImage {
        format: BinaryFormat::Pe,
        arch: Arch::X64,
        base_va: BASE,
        slide: 0,
        text: Section { name: ".text".to_owned(), va: TEXT_VA, bytes: text, executable: true },
        rodata: vec![Section { name: ".rdata".to_owned(), va: RO_VA, bytes: rodata, executable: false }],
        data: vec![Section { name: ".data".to_owned(), va: DATA_VA, bytes: data, executable: false }],
        function_starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

#[test]
fn x64_thin_channel_map_getters_resolve_next_to_push_anchors_with_entries_offset() {
    let path = b"crates\\state-core\\src\\channel_map.rs";
    let mut rodata = path.to_vec();
    rodata.resize(0x40, 0);
    let mut data = Vec::new();
    data.extend_from_slice(&RO_VA.to_le_bytes());
    data.extend_from_slice(&(path.len() as u64).to_le_bytes());
    data.extend_from_slice(&[0x2a, 0, 0, 0, 0x19, 0, 0, 0]);
    let loc = DATA_VA;

    let mut text = Vec::new();
    let mut starts = Vec::new();
    let mut refs = Vec::new();
    let callee = pad_fn(&mut text, &mut starts, &[0xc3], 0x20);
    let rel = |at: u64| (callee as i64 - (at + 9) as i64) as i32;

    let user_va = TEXT_VA + text.len() as u64;
    let user = thin_getter(rel(user_va + 4), [0, 0, 0, 0xd2], 4, 0x28);
    pad_fn(&mut text, &mut starts, &user, 0x30);
    pad_fn(&mut text, &mut starts, &[0xc3], 0x10);
    let push_user = pad_fn(&mut text, &mut starts, &[0xc3], 0x40);
    refs.push(CodeRef { insn_va: push_user, target_va: loc });

    let chan_va = TEXT_VA + text.len() as u64;
    let chan = thin_getter(rel(chan_va + 4), [0, 0, 0, 0x52], 6, 0x28);
    pad_fn(&mut text, &mut starts, &chan, 0x30);
    let push_chan = pad_fn(&mut text, &mut starts, &[0xc3], 0x40);
    refs.push(CodeRef { insn_va: push_chan, target_va: loc });

    let img = image(&text, &rodata, &data, starts);
    let sigs = ActionAnchors::collect(&img)
        .locate_all_actions(&img, &refs, None, None, None, None, None, None)
        .expect("PE x64 thin getter scan succeeds");
    assert_eq!(sigs.store.user_get_rva, Some(img.va_to_rva(user_va)));
    assert_eq!(sigs.store.channel_get_rva, Some(img.va_to_rva(chan_va)));
    assert_eq!(sigs.store.channel_map_entries_off, Some(0x28));
}

#[test]
fn x64_thin_channel_map_getters_stay_unresolved_when_two_wrappers_share_a_stride() {
    let path = b"crates\\state-core\\src\\channel_map.rs";
    let mut rodata = path.to_vec();
    rodata.resize(0x40, 0);
    let mut data = Vec::new();
    data.extend_from_slice(&RO_VA.to_le_bytes());
    data.extend_from_slice(&(path.len() as u64).to_le_bytes());
    data.extend_from_slice(&[0x2a, 0, 0, 0, 0x19, 0, 0, 0]);

    let mut text = Vec::new();
    let mut starts = Vec::new();
    let mut refs = Vec::new();
    for _ in 0..2 {
        let getter = thin_getter(0x100, [0, 0, 0, 0xd2], 4, 0x28);
        pad_fn(&mut text, &mut starts, &getter, 0x30);
        let push = pad_fn(&mut text, &mut starts, &[0xc3], 0x40);
        refs.push(CodeRef { insn_va: push, target_va: DATA_VA });
    }

    let img = image(&text, &rodata, &data, starts);
    let result = ActionAnchors::collect(&img)
        .locate_all_actions(&img, &refs, None, None, None, None, None, None);
    if let Ok(sigs) = result {
        assert_eq!(sigs.store.user_get_rva, None);
        assert_eq!(sigs.store.channel_map_entries_off, None);
    }
}

#[test]
fn x64_current_user_and_relationships_offsets_accept_r12_and_rbp_bases() {
    let names = [(b"USER_UPDATE".as_slice(), 0x3870u32), (b"RELATIONSHIP_ADD".as_slice(), 0)];
    let mut rodata = Vec::new();
    let mut name_vas = Vec::new();
    for (name, _) in names {
        name_vas.push(RO_VA + rodata.len() as u64);
        rodata.extend_from_slice(name);
        rodata.push(0);
    }

    let mut text = Vec::new();
    let mut starts = Vec::new();

    let mut user_update = vec![0x41, 0x83, 0xbc, 0x24];
    user_update.extend_from_slice(&0x3870u32.to_le_bytes());
    user_update.push(2);
    user_update.extend_from_slice(&[0x4d, 0x39, 0xb4, 0x24]);
    user_update.extend_from_slice(&0x3898u32.to_le_bytes());
    let user_update_va = pad_fn(&mut text, &mut starts, &user_update, 0x90);

    let mut relationship_add = vec![0x4c, 0x8b, 0xb5];
    relationship_add.extend_from_slice(&0xbf78u32.to_le_bytes());
    relationship_add.extend_from_slice(&[0x48, 0x8b, 0x95]);
    relationship_add.extend_from_slice(&0xbf80u32.to_le_bytes());
    relationship_add.extend_from_slice(&[0x48, 0x8b, 0xbd]);
    relationship_add.extend_from_slice(&0xbf98u32.to_le_bytes());
    let relationship_add_va = pad_fn(&mut text, &mut starts, &relationship_add, 0x90);

    let mut data = Vec::new();
    for (i, (name, _)) in names.iter().enumerate() {
        let handler = [user_update_va, relationship_add_va][i];
        data.extend_from_slice(&name_vas[i].to_le_bytes());
        data.extend_from_slice(&(name.len() as u64).to_le_bytes());
        data.extend_from_slice(&handler.to_le_bytes());
    }

    let img = image(&text, &rodata, &data, starts);
    let sigs = ActionAnchors::collect(&img)
        .locate_all_actions(&img, &[], None, None, None, None, None, None)
        .expect("PE x64 gateway handler scan succeeds");
    assert_eq!(sigs.store.current_user_off, Some(0x3870));
    assert_eq!(sigs.store.relationships_off, Some(0xbf78));
}
