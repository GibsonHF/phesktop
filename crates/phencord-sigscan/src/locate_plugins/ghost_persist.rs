use crate::image::BinaryImage;

use super::ghost_alive::ghost_update_function;

const STASH_HEAD: [u8; 5] = [0x48, 0x8d, 0x7b, 0x50, 0xe8];
const CLEAR_TAIL: [u8; 23] = [
    0x31, 0xc0, 0x48, 0x89, 0x43, 0x50, 0x48, 0xc7, 0x43, 0x58, 0x08, 0x00, 0x00, 0x00, 0x48,
    0x89, 0x43, 0x60, 0x4c, 0x89, 0xe7, 0xff, 0x15,
];
const RESTORE_SITE: [u8; 20] = [
    0xb8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x89, 0x03, 0x4c, 0x89, 0x73, 0x08, 0x48, 0x89, 0x43,
    0x10, 0x4c, 0x89, 0x7b, 0x18,
];
const GHOST_EXTEND_CALL: [u8; 9] = [0x48, 0x8d, 0x7b, 0x50, 0x48, 0x89, 0xc6, 0xff, 0x15];
const GHOST_RESERVE_CALL: [u8; 19] = [
    0xb9, 0x08, 0x00, 0x00, 0x00, 0x41, 0xb8, 0x30, 0x00, 0x00, 0x00, 0x4c, 0x89, 0xf7, 0x4c,
    0x89, 0xee, 0xff, 0x15,
];
const DISP_LEN: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GhostPersistRvas {
    pub stash_rva: u64,
    pub restore_rva: u64,
    pub reserve_slot_rva: u64,
}

pub(super) fn locate_ghost_persist(
    img: &BinaryImage<'_>,
    alive_rva: u64,
) -> Option<GhostPersistRvas> {
    let (_, update) = ghost_update_function(img, alive_rva)?;
    let bytes = img.text.slice_at(update.start, (update.end - update.start) as usize)?;
    let tail = unique_hit(bytes, &CLEAR_TAIL)?;
    let head = tail.checked_sub(STASH_HEAD.len() + DISP_LEN)?;
    let restore = tail + CLEAR_TAIL.len() + DISP_LEN;
    if !bytes[head..].starts_with(&STASH_HEAD)
        || !bytes.get(restore..)?.starts_with(&RESTORE_SITE)
    {
        return None;
    }
    let extend_slot = slot_after(img, bytes, update.start, &GHOST_EXTEND_CALL)?;
    let extend_fn = img.relocs.iter().find(|r| r.va == extend_slot)?.target_va;
    let reserve_slot = reserve_slot(img, extend_fn)?;
    Some(GhostPersistRvas {
        stash_rva: img.va_to_rva(update.start + head as u64),
        restore_rva: img.va_to_rva(update.start + restore as u64),
        reserve_slot_rva: img.va_to_rva(reserve_slot),
    })
}

fn reserve_slot(img: &BinaryImage<'_>, extend_fn: u64) -> Option<u64> {
    let range = img.find_function(extend_fn)?;
    let bytes = img.text.slice_at(range.start, (range.end - range.start) as usize)?;
    slot_after(img, bytes, range.start, &GHOST_RESERVE_CALL)
}

fn slot_after(img: &BinaryImage<'_>, bytes: &[u8], start: u64, call: &[u8]) -> Option<u64> {
    let hit = unique_hit(bytes, call)?;
    let disp_at = hit + call.len();
    let disp = i32::from_le_bytes(bytes.get(disp_at..disp_at + DISP_LEN)?.try_into().ok()?);
    let next = start + (disp_at + DISP_LEN) as u64;
    let slot = next.wrapping_add_signed(i64::from(disp));
    img.relocs.iter().any(|r| r.va == slot).then_some(slot)
}

fn unique_hit(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    let mut hits = memchr::memmem::find_iter(bytes, needle);
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}
