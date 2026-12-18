use std::collections::BTreeSet;

use crate::image::{Arch, BinaryFormat, BinaryImage};

const FEATURE_NAME: &[u8] = b"INVITES_DISABLED";
const LEA_RDX_RIP: [u8; 3] = [0x48, 0x8d, 0x15];
const MOV_ECX_FEATURE_LEN: [u8; 5] = [0xb9, 0x10, 0x00, 0x00, 0x00];
const CALL_THROUGH_SLOT: [u8; 2] = [0xff, 0x15];
const MOV_EBX_EAX: [u8; 2] = [0x89, 0xc3];
const MOV_BPL_FROM_RSP: [u8; 4] = [0x40, 0x8a, 0x6c, 0x24];
const MAX_PREDICATE_BYTES: u64 = 0x80;
const MAX_SITE_DISTANCE: usize = 0x40;

pub(super) fn locate_invites_paused(img: &BinaryImage<'_>) -> Option<u64> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let predicate = predicate_function(img)?;
    let slots: BTreeSet<u64> = img
        .relocs
        .iter()
        .filter(|r| r.target_va == predicate)
        .map(|r| r.va)
        .collect();
    if slots.is_empty() {
        return None;
    }
    let bytes = img.text.bytes;
    let mut sites = BTreeSet::new();
    for off in memchr::memmem::find_iter(bytes, &CALL_THROUGH_SLOT) {
        let Some(disp) = bytes.get(off + 2..off + 6) else {
            continue;
        };
        let disp = i32::from_le_bytes(disp.try_into().unwrap());
        let insn_va = img.text.va + off as u64;
        if !slots.contains(&(insn_va + 6).wrapping_add_signed(i64::from(disp))) {
            continue;
        }
        if let Some(site) = permission_read_after_call(bytes, off + 6) {
            sites.insert(img.text.va + site as u64);
        }
    }
    if sites.len() != 1 {
        return None;
    }
    sites.first().map(|&va| img.va_to_rva(va))
}

fn permission_read_after_call(bytes: &[u8], after_call: usize) -> Option<usize> {
    if bytes.get(after_call..after_call + MOV_EBX_EAX.len())? != MOV_EBX_EAX {
        return None;
    }
    let window = bytes.get(after_call..(after_call + MAX_SITE_DISTANCE).min(bytes.len()))?;
    let found = memchr::memmem::find(window, &MOV_BPL_FROM_RSP)?;
    let disp = *window.get(found + MOV_BPL_FROM_RSP.len())?;
    (disp < 0x80).then_some(after_call + found)
}

fn predicate_function(img: &BinaryImage<'_>) -> Option<u64> {
    let names: BTreeSet<u64> = img.find_bytes_in_rodata(FEATURE_NAME).into_iter().collect();
    if names.is_empty() {
        return None;
    }
    let bytes = img.text.bytes;
    let mut candidates = BTreeSet::new();
    for off in memchr::memmem::find_iter(bytes, &LEA_RDX_RIP) {
        let Some(disp) = bytes.get(off + 3..off + 7) else {
            continue;
        };
        if bytes.get(off + 7..off + 12) != Some(&MOV_ECX_FEATURE_LEN[..]) {
            continue;
        }
        let disp = i32::from_le_bytes(disp.try_into().unwrap());
        let insn_va = img.text.va + off as u64;
        if !names.contains(&(insn_va + 7).wrapping_add_signed(i64::from(disp))) {
            continue;
        }
        if let Some(range) = img.find_function(insn_va) {
            if range.end - range.start <= MAX_PREDICATE_BYTES {
                candidates.insert(range.start);
            }
        }
    }
    if candidates.len() != 1 {
        return None;
    }
    candidates.first().copied()
}
