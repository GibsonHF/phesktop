use std::collections::BTreeSet;

use crate::image::{Arch, BinaryFormat, BinaryImage};

const WRAPPER_HEAD: [u8; 21] = [
    0x41, 0x56, 0x53, 0x48, 0x81, 0xec, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xfb, 0x49, 0x89,
    0xe6, 0x4c, 0x89, 0xf7, 0xff, 0x15,
];
const WRAPPER_MIDDLE: [u8; 32] = [
    0x41, 0x83, 0x3e, 0x02, 0x75, 0x12, 0x48, 0x8b, 0x44, 0x24, 0x08, 0x48, 0x89, 0x43, 0x08,
    0x48, 0xc7, 0x03, 0x02, 0x00, 0x00, 0x00, 0xeb, 0x0c, 0x48, 0x89, 0xe6, 0x48, 0x89, 0xdf,
    0xff, 0x15,
];
const WRAPPER_RETURN: [u8; 14] = [
    0x48, 0x89, 0xd8, 0x48, 0x81, 0xc4, 0x08, 0x01, 0x00, 0x00, 0x5b, 0x41, 0x5e, 0xc3,
];
const DISP_LEN: usize = 4;
const THEME_COLORS_FIELD: &[u8] = b"theme_colors";

pub(super) fn locate_profile_body_return(img: &BinaryImage<'_>) -> Option<u64> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let mut hooks = memchr::memmem::find_iter(img.text.bytes, &WRAPPER_HEAD)
        .filter_map(|off| wrapper_return(img, off));
    let hook_va = hooks.next()?;
    if hooks.next().is_some() {
        return None;
    }
    Some(img.va_to_rva(hook_va))
}

fn wrapper_return(img: &BinaryImage<'_>, head: usize) -> Option<u64> {
    let bytes = img.text.bytes;
    let first_disp = head + WRAPPER_HEAD.len();
    let middle = first_disp + DISP_LEN;
    let second_disp = middle + WRAPPER_MIDDLE.len();
    let tail = second_disp + DISP_LEN;
    if !bytes.get(middle..)?.starts_with(&WRAPPER_MIDDLE)
        || !bytes.get(tail..)?.starts_with(&WRAPPER_RETURN)
    {
        return None;
    }
    let slot = slot_of(img, first_disp)?;
    let visitor = img.relocs.iter().find(|r| r.va == slot)?.target_va;
    reads_theme_colors(img, visitor).then_some(img.text.va + tail as u64)
}

fn slot_of(img: &BinaryImage<'_>, disp_at: usize) -> Option<u64> {
    let disp = img.text.bytes.get(disp_at..disp_at + DISP_LEN)?;
    let disp = i32::from_le_bytes(disp.try_into().ok()?);
    let next_insn = img.text.va + (disp_at + DISP_LEN) as u64;
    Some(next_insn.wrapping_add_signed(i64::from(disp)))
}

fn reads_theme_colors(img: &BinaryImage<'_>, visitor: u64) -> bool {
    let fields: BTreeSet<u64> = img
        .find_bytes_in_rodata(THEME_COLORS_FIELD)
        .into_iter()
        .collect();
    let Some(range) = img.find_function(visitor) else {
        return false;
    };
    if range.start != visitor {
        return false;
    }
    let Some(bytes) = img.text.slice_at(range.start, (range.end - range.start) as usize) else {
        return false;
    };
    bytes.windows(7).enumerate().any(|(off, insn)| {
        let is_lea = matches!(insn[0], 0x48 | 0x4c) && insn[1] == 0x8d && insn[2] & 0xc7 == 0x05;
        let disp = i32::from_le_bytes([insn[3], insn[4], insn[5], insn[6]]);
        is_lea && fields.contains(&(range.start + off as u64 + 7).wrapping_add_signed(i64::from(disp)))
    })
}
