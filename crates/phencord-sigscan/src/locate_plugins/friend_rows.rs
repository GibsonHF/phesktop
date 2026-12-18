use crate::image::{Arch, BinaryFormat, BinaryImage};

const ROW_FETCH_HEAD: [u8; 7] = [0x48, 0x6b, 0xc3, 0x70, 0x49, 0x03, 0x86];
const ROW_FETCH_MIDDLE: [u8; 5] = [0x31, 0xf6, 0x49, 0x3b, 0x9e];
const ROW_FETCH_TAIL: [u8; 4] = [0x48, 0x0f, 0x42, 0xf0];
const VEC_LEN_DELTA: u32 = 8;

pub(super) fn locate_friend_rows_site(img: &BinaryImage<'_>) -> Option<(u64, u32)> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let mut hits = memchr::memmem::find_iter(img.text.bytes, &ROW_FETCH_HEAD)
        .filter_map(|off| row_fetch_vec_off(img.text.bytes, off).map(|vec_off| (off, vec_off)));
    let (off, vec_off) = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    let site_va = img.text.va + off as u64;
    img.find_function(site_va)?;
    Some((img.va_to_rva(site_va), vec_off))
}

fn row_fetch_vec_off(code: &[u8], off: usize) -> Option<u32> {
    let ptr_at = off + ROW_FETCH_HEAD.len();
    let middle_at = ptr_at + 4;
    let len_at = middle_at + ROW_FETCH_MIDDLE.len();
    let tail_at = len_at + 4;
    let disp = |at: usize| code.get(at..at + 4)?.try_into().ok().map(u32::from_le_bytes);
    let tail_ok = code.get(tail_at..tail_at + ROW_FETCH_TAIL.len())? == ROW_FETCH_TAIL;
    let middle_ok = code.get(middle_at..len_at)? == ROW_FETCH_MIDDLE;
    let vec_off = disp(ptr_at)?;
    (tail_ok && middle_ok && disp(len_at)? == vec_off + VEC_LEN_DELTA).then_some(vec_off)
}
