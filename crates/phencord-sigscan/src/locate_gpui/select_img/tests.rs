use super::*;
use crate::image::{Arch, BinaryFormat, PointerMode, Section};

const TEXT_VA: u64 = 0x1_0000_1000;

fn store_byte(offset: u32) -> Vec<u8> {
    let mut code = vec![0x40, 0x88, 0xab];
    code.extend_from_slice(&offset.to_le_bytes());
    code.push(0xc3);
    code
}

fn image(bytes: &[u8], starts: Vec<u64>) -> BinaryImage<'_> {
    BinaryImage {
        format: BinaryFormat::Elf,
        arch: Arch::X64,
        base_va: 0x1_0000_0000,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT_VA,
            bytes,
            executable: true,
        },
        rodata: Vec::new(),
        data: Vec::new(),
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn selected_store_near_select_new_needs_no_match() {
    let mut text = store_byte(0x288);
    text.resize(0x40, 0x90);
    text.extend(store_byte(0x290));
    let img = image(&text, vec![TEXT_VA, TEXT_VA + 0x40]);
    assert_eq!(
        decode_selected_off(&img, TEXT_VA + 0x40, TEXT_VA, &[0x288]),
        Some(0x290)
    );
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn selected_store_far_from_select_new_must_hit_a_field_it_initialises() {
    let mut text = store_byte(0x290);
    text.resize(0x1000, 0x90);
    text.extend(store_byte(0x290));
    text.resize(0x1040, 0x90);
    text.extend(store_byte(0x2f0));
    let img = image(&text, vec![TEXT_VA, TEXT_VA + 0x1000, TEXT_VA + 0x1040]);
    assert_eq!(
        decode_selected_off(&img, TEXT_VA + 0x1000, TEXT_VA, &[0x290]),
        Some(0x290)
    );
    assert_eq!(
        decode_selected_off(&img, TEXT_VA + 0x1040, TEXT_VA, &[0x290]),
        None
    );
}
