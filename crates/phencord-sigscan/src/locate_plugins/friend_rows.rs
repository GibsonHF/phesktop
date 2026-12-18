use crate::image::{Arch, BinaryFormat, BinaryImage};

const ROW_FETCH: [u8; 24] = [
    0x48, 0x6b, 0xc3, 0x70, 0x49, 0x03, 0x86, 0x78, 0x03, 0x00, 0x00, 0x31, 0xf6, 0x49, 0x3b,
    0x9e, 0x80, 0x03, 0x00, 0x00, 0x48, 0x0f, 0x42, 0xf0,
];

pub(super) fn locate_friend_rows_site(img: &BinaryImage<'_>) -> Option<u64> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let mut hits = memchr::memmem::find_iter(img.text.bytes, &ROW_FETCH);
    let site_va = img.text.va + hits.next()? as u64;
    if hits.next().is_some() {
        return None;
    }
    img.find_function(site_va)?;
    Some(img.va_to_rva(site_va))
}
