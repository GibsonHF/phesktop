use crate::image::{Arch, BinaryFormat, BinaryImage, ParseError, PointerMode, Section};

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;

fn rd_u16(b: &[u8], o: usize) -> Option<u16> {
    let end = o.checked_add(2)?;
    Some(u16::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}
fn rd_u32(b: &[u8], o: usize) -> Option<u32> {
    let end = o.checked_add(4)?;
    Some(u32::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}
fn rd_u64(b: &[u8], o: usize) -> Option<u64> {
    let end = o.checked_add(8)?;
    Some(u64::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn parse_pdata_starts(pdata: &[u8], base_va: u64, arch: Arch, text: &Section<'_>) -> Vec<u64> {
    match arch {
        Arch::X64 => {
            let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(pdata.len() / 12);
            for chunk in pdata.as_chunks::<12>().0 {
                let begin_rva =
                    u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64;
                let end_rva = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as u64;
                if begin_rva != 0 && end_rva > begin_rva {
                    if let (Some(b), Some(e)) =
                        (base_va.checked_add(begin_rva), base_va.checked_add(end_rva))
                    {
                        ranges.push((b, e));
                    }
                }
            }
            ranges.sort_unstable_by_key(|&(b, _)| b);

            let text_end = text.end_va();
            let mut starts = Vec::with_capacity(ranges.len() + ranges.len() / 8);
            for i in 0..ranges.len() {
                let (b, e) = ranges[i];
                starts.push(b);
                // x64 PE leaf functions (no stack frame / no calls) have no `.pdata` entry;
                // they live in gaps `[end_va .. next_begin_va)` right after `int3`/`nop` padding.
                let next_b = ranges
                    .get(i + 1)
                    .map(|&(nb, _)| nb)
                    .unwrap_or(text_end)
                    .min(text_end);
                if e < next_b && e >= text.va {
                    let gap_len = (next_b - e) as usize;
                    if let Some(gap) = text.slice_at(e, gap_len) {
                        if let Some(rel) = gap.iter().position(|&byte| byte != 0xcc && byte != 0x90)
                        {
                            starts.push(e + rel as u64);
                        }
                    }
                }
            }
            starts.sort_unstable();
            starts.dedup();
            starts
        }
        Arch::Arm64 => {
            let mut starts = Vec::with_capacity(pdata.len() / 8);
            for chunk in pdata.as_chunks::<8>().0 {
                let begin_rva =
                    u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64;
                if begin_rva != 0 {
                    if let Some(va) = base_va.checked_add(begin_rva) {
                        starts.push(va);
                    }
                }
            }
            starts.sort_unstable();
            starts.dedup();
            starts
        }
    }
}

/// The headers are mapped at the image base like a section, so lookups can follow data directories.
fn header_section(image_base: u64, bytes: &[u8]) -> Section<'_> {
    Section {
        name: "header".to_owned(),
        va: image_base,
        bytes,
        executable: false,
    }
}

pub fn parse_offline<'a>(bytes: &'a [u8]) -> Result<BinaryImage<'a>, ParseError> {
    if bytes.get(0..2) != Some(b"MZ") {
        return Err(ParseError::UnknownFormat);
    }
    let pe_off = rd_u32(bytes, 0x3c).ok_or(ParseError::Malformed("e_lfanew"))? as usize;
    let coff = pe_off
        .checked_add(4)
        .ok_or(ParseError::Malformed("e_lfanew overflow"))?;
    if bytes.get(pe_off..coff) != Some(b"PE\0\0") {
        return Err(ParseError::Malformed("PE signature"));
    }
    let machine = rd_u16(bytes, coff).ok_or(ParseError::Malformed("machine"))?;
    let arch = match machine {
        IMAGE_FILE_MACHINE_AMD64 => Arch::X64,
        IMAGE_FILE_MACHINE_ARM64 => Arch::Arm64,
        other => return Err(ParseError::UnsupportedArch(format!("PE {other:#x}"))),
    };
    let num_sections = rd_u16(bytes, coff.checked_add(2).ok_or(ParseError::Malformed("num_sections off"))?)
        .ok_or(ParseError::Malformed("num_sections"))? as usize;
    let opt_size = rd_u16(bytes, coff.checked_add(16).ok_or(ParseError::Malformed("opt_size off"))?)
        .ok_or(ParseError::Malformed("opt_size"))? as usize;
    let opt = coff
        .checked_add(20)
        .ok_or(ParseError::Malformed("opt offset overflow"))?;
    let opt_magic = rd_u16(bytes, opt).ok_or(ParseError::Malformed("opt_magic"))?;
    if opt_magic != 0x20b {
        return Err(ParseError::Malformed("expected PE32+ (64-bit)"));
    }
    let image_base = rd_u64(bytes, opt.checked_add(24).ok_or(ParseError::Malformed("ImageBase off"))?)
        .ok_or(ParseError::Malformed("ImageBase"))?;

    let mut text_sec: Option<Section<'a>> = None;
    let mut rodata = Vec::new();
    let mut data = Vec::new();
    let mut pdata_slice: Option<&'a [u8]> = None;

    let header = opt
        .checked_add(60)
        .and_then(|off| bytes.get(..rd_u32(bytes, off)? as usize));
    data.extend(header.map(|bytes| header_section(image_base, bytes)));

    let mut soff = opt
        .checked_add(opt_size)
        .ok_or(ParseError::Malformed("section table offset overflow"))?;
    for _ in 0..num_sections {
        let Some(next_soff) = soff.checked_add(40) else {
            break;
        };
        if next_soff > bytes.len() {
            break;
        }
        let name = cstr(&bytes[soff..soff + 8]);
        let vsize = rd_u32(bytes, soff + 8).unwrap_or(0) as usize;
        let vaddr = rd_u32(bytes, soff + 12).unwrap_or(0) as u64;
        let raw_size = rd_u32(bytes, soff + 16).unwrap_or(0) as usize;
        let raw_ptr = rd_u32(bytes, soff + 20).unwrap_or(0) as usize;
        let chars = rd_u32(bytes, soff + 36).unwrap_or(0);
        let len = if vsize > 0 {
            raw_size.min(vsize)
        } else {
            raw_size
        };

        if let Some(slice) = raw_ptr
            .checked_add(len)
            .and_then(|end| bytes.get(raw_ptr..end))
        {
            if let Some(va) = image_base.checked_add(vaddr) {
                if name == ".text" {
                    text_sec = Some(Section {
                        name,
                        va,
                        bytes: slice,
                        executable: true,
                    });
                } else if name == ".pdata" {
                    pdata_slice = Some(slice);
                } else if name == ".rdata" {
                    rodata.push(Section {
                        name: name.clone(),
                        va,
                        bytes: slice,
                        executable: false,
                    });
                    data.push(Section {
                        name,
                        va,
                        bytes: slice,
                        executable: false,
                    });
                } else if (chars & IMAGE_SCN_MEM_EXECUTE) == 0 && !slice.is_empty() {
                    data.push(Section {
                        name,
                        va,
                        bytes: slice,
                        executable: false,
                    });
                }
            }
        }
        soff = next_soff;
    }

    let text = text_sec.ok_or(ParseError::MissingSection(".text"))?;
    let function_starts = pdata_slice
        .map(|s| parse_pdata_starts(s, image_base, arch, &text))
        .unwrap_or_default();

    Ok(BinaryImage {
        format: BinaryFormat::Pe,
        arch,
        base_va: image_base,
        slide: 0,
        text,
        rodata,
        data,
        function_starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    })
}

/// Parses the live Windows PE32+ main module in memory into a `'static` image view.
///
/// # Safety
/// Assumes the main executable module stays mapped for the lifetime of the process.
#[cfg(target_os = "windows")]
pub unsafe fn parse_live_main() -> Result<BinaryImage<'static>, ParseError> {
    const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *const u8;
    }

    // SAFETY: Passing NULL retrieves the live base address of the current main executable.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) };
    if base.is_null() {
        return Err(ParseError::Malformed("GetModuleHandleW returned null"));
    }
    let base_va = base as u64;
    // SAFETY: Every loaded PE image maps at least its first 4 KiB header page read-only.
    let initial_hdr = unsafe { std::slice::from_raw_parts(base, 4096) };
    if initial_hdr.get(0..2) != Some(b"MZ") {
        return Err(ParseError::UnknownFormat);
    }
    let pe_off = rd_u32(initial_hdr, 0x3c).ok_or(ParseError::Malformed("live e_lfanew"))? as usize;
    let coff = pe_off
        .checked_add(4)
        .ok_or(ParseError::Malformed("live e_lfanew overflow"))?;
    if initial_hdr.get(pe_off..coff) != Some(b"PE\0\0") {
        return Err(ParseError::Malformed("live PE signature"));
    }
    let machine = rd_u16(initial_hdr, coff).ok_or(ParseError::Malformed("live machine"))?;
    let arch = match machine {
        IMAGE_FILE_MACHINE_AMD64 => Arch::X64,
        IMAGE_FILE_MACHINE_ARM64 => Arch::Arm64,
        other => return Err(ParseError::UnsupportedArch(format!("PE {other:#x}"))),
    };
    let num_sections = rd_u16(
        initial_hdr,
        coff.checked_add(2)
            .ok_or(ParseError::Malformed("live num_sections off"))?,
    )
    .ok_or(ParseError::Malformed("live num_sections"))? as usize;
    let opt_size = rd_u16(
        initial_hdr,
        coff.checked_add(16)
            .ok_or(ParseError::Malformed("live opt_size off"))?,
    )
    .ok_or(ParseError::Malformed("live opt_size"))? as usize;
    let opt = coff
        .checked_add(20)
        .ok_or(ParseError::Malformed("live opt offset overflow"))?;
    let opt_magic = rd_u16(initial_hdr, opt).ok_or(ParseError::Malformed("live opt_magic"))?;
    if opt_magic != 0x20b {
        return Err(ParseError::Malformed("expected PE32+ (64-bit)"));
    }
    let size_of_image = rd_u32(
        initial_hdr,
        opt.checked_add(56)
            .ok_or(ParseError::Malformed("live SizeOfImage off"))?,
    )
    .ok_or(ParseError::Malformed("live SizeOfImage"))? as u64;
    let size_of_headers = rd_u32(
        initial_hdr,
        opt.checked_add(60)
            .ok_or(ParseError::Malformed("live SizeOfHeaders off"))?,
    )
    .ok_or(ParseError::Malformed("live SizeOfHeaders"))? as usize;

    let sect_table_start = opt
        .checked_add(opt_size)
        .ok_or(ParseError::Malformed("live section table offset overflow"))?;
    let sect_table_bytes = num_sections
        .checked_mul(40)
        .ok_or(ParseError::Malformed("live section table size overflow"))?;
    let sect_table_end = sect_table_start
        .checked_add(sect_table_bytes)
        .ok_or(ParseError::Malformed("live section table end overflow"))?;
    if size_of_headers < sect_table_end
        || size_of_headers > 16 * 1024 * 1024
        || (size_of_headers as u64) > size_of_image
    {
        return Err(ParseError::Malformed("live SizeOfHeaders out of bounds"));
    }

    // SAFETY: `size_of_headers` was validated against `sect_table_end`, `size_of_image`, and 16 MiB.
    let hdr = unsafe { std::slice::from_raw_parts(base, size_of_headers) };

    let mut text_sec: Option<Section<'static>> = None;
    let mut rodata = Vec::new();
    let mut data = vec![header_section(base_va, hdr)];
    let mut pdata_slice: Option<&'static [u8]> = None;

    let mut soff = sect_table_start;
    for _ in 0..num_sections {
        let Some(next_soff) = soff.checked_add(40) else {
            break;
        };
        if next_soff > hdr.len() {
            break;
        }
        let name = cstr(&hdr[soff..soff + 8]);
        let vsize = rd_u32(hdr, soff + 8).unwrap_or(0) as usize;
        let vaddr = rd_u32(hdr, soff + 12).unwrap_or(0) as u64;
        let chars = rd_u32(hdr, soff + 36).unwrap_or(0);
        let readable = (chars & IMAGE_SCN_MEM_READ) != 0;
        let in_image = vaddr
            .checked_add(vsize as u64)
            .is_some_and(|end| end <= size_of_image);
        let keep_section = name == ".text"
            || name == ".pdata"
            || name == ".rdata"
            || (chars & IMAGE_SCN_MEM_EXECUTE) == 0;
        if vsize > 0 && readable && in_image && keep_section {
            if let Some(va) = base_va.checked_add(vaddr) {
                // SAFETY: `vaddr..vaddr+vsize` lies within `SizeOfImage`, has `IMAGE_SCN_MEM_READ`,
                // and belongs to the main executable image which stays mapped for `'static`.
                let slice = unsafe { std::slice::from_raw_parts(va as *const u8, vsize) };
                if name == ".text" {
                    text_sec = Some(Section {
                        name,
                        va,
                        bytes: slice,
                        executable: true,
                    });
                } else if name == ".pdata" {
                    pdata_slice = Some(slice);
                } else if name == ".rdata" {
                    rodata.push(Section {
                        name: name.clone(),
                        va,
                        bytes: slice,
                        executable: false,
                    });
                    data.push(Section {
                        name,
                        va,
                        bytes: slice,
                        executable: false,
                    });
                } else if (chars & IMAGE_SCN_MEM_EXECUTE) == 0 {
                    data.push(Section {
                        name,
                        va,
                        bytes: slice,
                        executable: false,
                    });
                }
            }
        }
        soff = next_soff;
    }

    let text = text_sec.ok_or(ParseError::MissingSection(".text"))?;
    let function_starts = pdata_slice
        .map(|s| parse_pdata_starts(s, base_va, arch, &text))
        .unwrap_or_default();

    Ok(BinaryImage {
        format: BinaryFormat::Pe,
        arch,
        base_va,
        slide: 0,
        text,
        rodata,
        data,
        function_starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pdata_starts_discovers_x64_leaf_functions_in_gaps() {
        let base_va = 0x1_4000_0000u64;
        let text_va = base_va + 0x1000;
        // Layout inside `.text` (0x40 bytes):
        //   0x00..0x08: pdata func #1
        //   0x08..0x10: padding (0xcc, 0x90) + leaf func at 0x0b (`mov rax, rcx; ret`) + 0xcc
        //   0x10..0x18: pdata func #2
        //   0x18..0x20: pure 0xcc padding (no leaf function)
        //   0x20..0x28: pdata func #3
        let mut text_bytes = vec![0xccu8; 0x30];
        text_bytes[0x00] = 0x55; // push rbp
        text_bytes[0x07] = 0xc3; // ret
        text_bytes[0x08] = 0xcc;
        text_bytes[0x09] = 0xcc;
        text_bytes[0x0a] = 0x90;
        text_bytes[0x0b..0x0f].copy_from_slice(&[0x48, 0x89, 0xc8, 0xc3]);
        text_bytes[0x10] = 0x55;
        text_bytes[0x17] = 0xc3;
        text_bytes[0x20] = 0x55;
        text_bytes[0x27] = 0xc3;

        let text = Section {
            name: ".text".to_owned(),
            va: text_va,
            bytes: &text_bytes,
            executable: true,
        };

        let mut pdata = Vec::new();
        for &(begin_rva, end_rva) in &[
            (0x1000u32, 0x1008u32),
            (0x1010u32, 0x1018u32),
            (0x1020u32, 0x1028u32),
        ] {
            pdata.extend_from_slice(&begin_rva.to_le_bytes());
            pdata.extend_from_slice(&end_rva.to_le_bytes());
            pdata.extend_from_slice(&0u32.to_le_bytes());
        }

        let starts = parse_pdata_starts(&pdata, base_va, Arch::X64, &text);
        assert_eq!(
            starts,
            vec![
                text_va,
                text_va + 0x0b, // discovered leaf function after int3/nop padding
                text_va + 0x10,
                text_va + 0x20,
            ]
        );
    }
}
