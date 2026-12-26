use std::collections::BTreeSet;

use super::locate_upload_id_off;
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const TEXT_VA: u64 = 0x10_0000;
const ACTION_BAR: u64 = TEXT_VA;
const WRAPPER: u64 = TEXT_VA + 0x10;
const TRAY: u64 = TEXT_VA + 0x20;

const LOAD_ID: [u8; 7] = [0x49, 0x8b, 0x86, 0x00, 0x04, 0x00, 0x00];
const SPILL_ID: [u8; 5] = [0x48, 0x89, 0x44, 0x24, 0x58];
const LOAD_NAME_PTR: [u8; 7] = [0x49, 0x8b, 0xbe, 0xf0, 0x01, 0x00, 0x00];
const LOAD_NAME_LEN: [u8; 7] = [0x49, 0x8b, 0xb6, 0xf8, 0x01, 0x00, 0x00];
const RELOAD_ID: [u8; 5] = [0x48, 0x8b, 0x74, 0x24, 0x58];
const RELOAD_OTHER: [u8; 5] = [0x48, 0x8b, 0x74, 0x24, 0x60];

fn call(at: u64, target: u64) -> Vec<u8> {
    let rel = (target as i64 - (at as i64 + 5)) as i32;
    [&[0xe8][..], &rel.to_le_bytes()].concat()
}

fn locate(tray_body: &[&[u8]], filename_off: usize) -> Option<usize> {
    let mut text = vec![0xc3u8; 0x10];
    let mut wrapper = call(WRAPPER, ACTION_BAR);
    wrapper.resize(0x10, 0xc3);
    text.extend(wrapper);
    let body = tray_body.concat();
    let call_at = TRAY + body.len() as u64;
    text.extend(body);
    text.extend(call(call_at, WRAPPER));
    text.push(0xc3);
    let img = BinaryImage {
        format: BinaryFormat::Pe,
        arch: Arch::X64,
        base_va: 0,
        slide: 0,
        pointer_mode: PointerMode::Direct,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT_VA,
            bytes: &text,
            executable: true,
        },
        rodata: Vec::new(),
        data: Vec::new(),
        function_starts: vec![ACTION_BAR, WRAPPER, TRAY],
        relocs: Vec::new(),
    };
    locate_upload_id_off(&img, &BTreeSet::from([ACTION_BAR]), filename_off)
}

#[test]
fn id_offset_comes_from_the_struct_that_holds_the_filename() {
    let body: [&[u8]; 5] = [
        &LOAD_ID,
        &SPILL_ID,
        &LOAD_NAME_PTR,
        &LOAD_NAME_LEN,
        &RELOAD_ID,
    ];
    assert_eq!(locate(&body, 0x1e8), Some(0x400));
}

#[test]
fn id_offset_is_rejected_without_matching_filename_or_slot() {
    let body: [&[u8]; 5] = [
        &LOAD_ID,
        &SPILL_ID,
        &LOAD_NAME_PTR,
        &LOAD_NAME_LEN,
        &RELOAD_ID,
    ];
    assert_eq!(locate(&body, 0x200), None);
    let other_slot: [&[u8]; 5] = [
        &LOAD_ID,
        &SPILL_ID,
        &LOAD_NAME_PTR,
        &LOAD_NAME_LEN,
        &RELOAD_OTHER,
    ];
    assert_eq!(locate(&other_slot, 0x1e8), None);
}
