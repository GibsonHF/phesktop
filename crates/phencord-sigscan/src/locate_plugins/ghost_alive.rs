use std::collections::BTreeSet;
use std::ops::Range;

use crate::image::{Arch, BinaryFormat, BinaryImage};

const DURATION_ADD_NANOS: [u8; 6] = [0x81, 0xc7, 0x80, 0xf0, 0xfa, 0x02];
const DURATION_LIMIT_NANOS: [u8; 5] = [0xb9, 0x80, 0xfe, 0x21, 0x0a];
const CALL_THROUGH_SLOT: [u8; 2] = [0xff, 0x15];
const ALIVE_PROLOGUE: [u8; 14] = [
    0x55, 0x53, 0x48, 0x83, 0xec, 0x18, 0x48, 0x8d, 0x44, 0x24, 0x08, 0x48, 0x89, 0x30,
];
const MAX_ALIVE_BYTES: u64 = 0x60;
const ANIMATE_GATE: [u8; 28] = [
    0x80, 0xfb, 0x01, 0x4c, 0x89, 0x74, 0x24, 0x50, 0x4c, 0x89, 0xa4, 0x24, 0xd0, 0x00, 0x00,
    0x00, 0x75, 0x11, 0x48, 0x8b, 0x48, 0x60, 0x48, 0xc1, 0xe1, 0x04, 0x4c, 0x8d,
];
const CALL_REL32: u8 = 0xe8;
const ROW_ID_HEAD: [u8; 8] = [0x49, 0x8b, 0x44, 0x1e, 0x10, 0x48, 0x8b, 0x80];
const ROW_ID_TAIL: [u8; 8] = [0xc6, 0x44, 0x24, 0x18, 0x18, 0x48, 0x8d, 0x0d];
const ROW_ID_DISP_LEN: usize = 4;

pub(super) fn locate_ghost_alive(img: &BinaryImage<'_>) -> Option<u64> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let duration = duration_function(img)?;
    let slots: BTreeSet<u64> = img
        .relocs
        .iter()
        .filter(|r| r.target_va == duration)
        .map(|r| r.va)
        .collect();
    if slots.is_empty() {
        return None;
    }
    let mut candidates = BTreeSet::new();
    for (start, end) in functions_calling_slots(img, &slots) {
        let head = img.text.slice_at(start, ALIVE_PROLOGUE.len());
        if end - start <= MAX_ALIVE_BYTES && head == Some(&ALIVE_PROLOGUE[..]) {
            candidates.insert(start);
        }
    }
    if candidates.len() != 1 {
        return None;
    }
    candidates.first().map(|&va| img.va_to_rva(va))
}

pub(super) fn locate_ghost_row_id_off(img: &BinaryImage<'_>) -> Option<u32> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let mut hits = memchr::memmem::find_iter(img.text.bytes, &ROW_ID_HEAD).filter_map(|off| {
        let disp_at = off + ROW_ID_HEAD.len();
        let tail_at = disp_at + ROW_ID_DISP_LEN;
        let tail = img.text.bytes.get(tail_at..tail_at + ROW_ID_TAIL.len())?;
        let disp = img.text.bytes.get(disp_at..tail_at)?;
        (tail == ROW_ID_TAIL).then(|| u32::from_le_bytes(disp.try_into().unwrap()))
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

pub(super) fn ghost_update_function(
    img: &BinaryImage<'_>,
    alive_rva: u64,
) -> Option<(u64, Range<u64>)> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let alive_va = img.base_va + alive_rva;
    let mut hits = memchr::memmem::find_iter(img.text.bytes, &ANIMATE_GATE);
    let gate_va = img.text.va + hits.next()? as u64;
    if hits.next().is_some() {
        return None;
    }
    let range = img.find_function(gate_va)?;
    let bytes = img.text.slice_at(range.start, (range.end - range.start) as usize)?;
    let calls_alive = memchr::memchr_iter(CALL_REL32, bytes).any(|off| {
        let Some(disp) = bytes.get(off + 1..off + 5) else {
            return false;
        };
        let disp = i32::from_le_bytes(disp.try_into().unwrap());
        (range.start + off as u64 + 5).wrapping_add_signed(i64::from(disp)) == alive_va
    });
    calls_alive.then_some((gate_va, range))
}

pub(super) fn locate_ghost_animate_gate(img: &BinaryImage<'_>, alive_rva: u64) -> Option<u64> {
    let (gate_va, _) = ghost_update_function(img, alive_rva)?;
    Some(img.va_to_rva(gate_va))
}

fn duration_function(img: &BinaryImage<'_>) -> Option<u64> {
    let containing = |needle: &[u8]| -> BTreeSet<u64> {
        memchr::memmem::find_iter(img.text.bytes, needle)
            .filter_map(|off| img.find_function(img.text.va + off as u64))
            .map(|range| range.start)
            .collect()
    };
    let mut both = containing(&DURATION_ADD_NANOS);
    let limit = containing(&DURATION_LIMIT_NANOS);
    both.retain(|start| limit.contains(start));
    if both.len() != 1 {
        return None;
    }
    both.first().copied()
}

fn functions_calling_slots(
    img: &BinaryImage<'_>,
    slots: &BTreeSet<u64>,
) -> BTreeSet<(u64, u64)> {
    let bytes = img.text.bytes;
    let mut out = BTreeSet::new();
    for off in memchr::memmem::find_iter(bytes, &CALL_THROUGH_SLOT) {
        let Some(disp) = bytes.get(off + 2..off + 6) else {
            continue;
        };
        let disp = i32::from_le_bytes(disp.try_into().unwrap());
        let insn_va = img.text.va + off as u64;
        let slot = (insn_va + 6).wrapping_add_signed(i64::from(disp));
        if !slots.contains(&slot) {
            continue;
        }
        if let Some(range) = img.find_function(insn_va) {
            out.insert((range.start, range.end));
        }
    }
    out
}
