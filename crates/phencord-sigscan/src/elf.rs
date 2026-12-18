use crate::image::{
    Arch, BinaryFormat, BinaryImage, ParseError, PointerMode, RelativeReloc, Section,
};

const EM_X86_64: u16 = 0x3e;
const EM_AARCH64: u16 = 0xb7;
const SHT_RELA: u32 = 4;
const SHF_EXECINSTR: u64 = 0x4;
const R_X86_64_RELATIVE: u32 = 8;
const R_AARCH64_RELATIVE: u32 = 1027;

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
fn rd_i64(b: &[u8], o: usize) -> Option<i64> {
    let end = o.checked_add(8)?;
    Some(i64::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}

fn cstr_at(tbl: &[u8], off: usize) -> String {
    if off >= tbl.len() {
        return String::new();
    }
    let slice = &tbl[off..];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

/// Parses `.eh_frame_hdr` binary search table to extract sorted function start VAs.
fn parse_eh_frame_hdr(sec: &Section<'_>) -> Vec<u64> {
    let b = sec.bytes;
    if b.len() < 12 || b[0] != 1 {
        return Vec::new();
    }
    let eh_frame_ptr_enc = b[1];
    let fde_count_enc = b[2];
    let table_enc = b[3];

    let mut pos = 4usize;
    let skip_size = |enc: u8| -> Option<usize> {
        match enc & 0x0f {
            0x02 => Some(2),
            0x03 | 0x0b => Some(4),
            0x04 | 0x0c => Some(8),
            _ => None,
        }
    };

    let Some(s1) = skip_size(eh_frame_ptr_enc) else {
        return Vec::new();
    };
    let Some(next_pos) = pos.checked_add(s1) else {
        return Vec::new();
    };
    pos = next_pos;

    let fde_count = match fde_count_enc & 0x0f {
        0x03 | 0x0b => rd_u32(b, pos).unwrap_or(0) as usize,
        _ => return Vec::new(),
    };
    let Some(next_pos) = pos.checked_add(4) else {
        return Vec::new();
    };
    pos = next_pos;

    // Only standard datarel sdata4 (0x3b) table is needed for modern ld/lld ELF64 binaries.
    if table_enc != 0x3b {
        return Vec::new();
    }
    let Some(remaining) = b.len().checked_sub(pos) else {
        return Vec::new();
    };
    let clamped_count = fde_count.min(remaining / 8).min(2_000_000);
    let mut starts = Vec::with_capacity(clamped_count);
    for _ in 0..clamped_count {
        let Some(end) = pos.checked_add(8) else {
            break;
        };
        if end > b.len() {
            break;
        }
        let rel = i32::from_le_bytes(b[pos..pos + 4].try_into().unwrap()) as i64;
        let va = (sec.va as i64).wrapping_add(rel) as u64;
        starts.push(va);
        pos = end;
    }
    starts.sort_unstable();
    starts.dedup();
    starts
}

pub fn parse_offline<'a>(bytes: &'a [u8]) -> Result<BinaryImage<'a>, ParseError> {
    if bytes.get(0..4) != Some(b"\x7fELF") || bytes.get(4) != Some(&2) {
        return Err(ParseError::UnknownFormat);
    }
    if bytes.get(5) != Some(&1) {
        return Err(ParseError::Malformed("expected little-endian ELF (EI_DATA == 1)"));
    }
    let machine = rd_u16(bytes, 18).ok_or(ParseError::Malformed("e_machine"))?;
    let arch = match machine {
        EM_X86_64 => Arch::X64,
        EM_AARCH64 => Arch::Arm64,
        other => return Err(ParseError::UnsupportedArch(format!("ELF {other:#x}"))),
    };
    let shoff = usize::try_from(rd_u64(bytes, 40).ok_or(ParseError::Malformed("e_shoff"))?)
        .map_err(|_| ParseError::Malformed("e_shoff overflow"))?;
    let shentsize = rd_u16(bytes, 58).ok_or(ParseError::Malformed("e_shentsize"))? as usize;
    let shnum = rd_u16(bytes, 60).ok_or(ParseError::Malformed("e_shnum"))? as usize;
    let shstrndx = rd_u16(bytes, 62).ok_or(ParseError::Malformed("e_shstrndx"))? as usize;

    if shnum > 0 && shentsize < 64 {
        return Err(ParseError::Malformed("e_shentsize < 64"));
    }

    let shstr = shstrndx
        .checked_mul(shentsize)
        .and_then(|off| shoff.checked_add(off))
        .and_then(|shstr_hdr| {
            let shstr_off = usize::try_from(rd_u64(bytes, shstr_hdr.checked_add(24)?)?).ok()?;
            let shstr_size = usize::try_from(rd_u64(bytes, shstr_hdr.checked_add(32)?)?).ok()?;
            let shstr_end = shstr_off.checked_add(shstr_size)?;
            bytes.get(shstr_off..shstr_end)
        })
        .unwrap_or(&[]);

    let mut text_sec: Option<Section<'a>> = None;
    let mut rodata = Vec::new();
    let mut data = Vec::new();
    let mut eh_hdr: Option<Section<'a>> = None;
    let mut relocs = Vec::new();
    let rel_type = match arch {
        Arch::Arm64 => R_AARCH64_RELATIVE,
        Arch::X64 => R_X86_64_RELATIVE,
    };

    for i in 0..shnum {
        let Some(h) = i.checked_mul(shentsize).and_then(|off| shoff.checked_add(off)) else {
            break;
        };
        if h.checked_add(64).is_none_or(|end| end > bytes.len()) {
            break;
        }
        let name_off = rd_u32(bytes, h).unwrap_or(0) as usize;
        let sh_type = rd_u32(bytes, h + 4).unwrap_or(0);
        let sh_flags = rd_u64(bytes, h + 8).unwrap_or(0);
        let sh_addr = rd_u64(bytes, h + 16).unwrap_or(0);
        let Ok(sh_offset) = usize::try_from(rd_u64(bytes, h + 24).unwrap_or(0)) else {
            continue;
        };
        let Ok(sh_size) = usize::try_from(rd_u64(bytes, h + 32).unwrap_or(0)) else {
            continue;
        };
        let name = cstr_at(shstr, name_off);

        let Some(sh_end) = sh_offset.checked_add(sh_size) else {
            continue;
        };
        let Some(slice) = bytes.get(sh_offset..sh_end) else {
            continue;
        };

        if sh_type == SHT_RELA {
            for entry in slice.as_chunks::<24>().0 {
                let r_offset = rd_u64(entry, 0).unwrap_or(0);
                let r_info = rd_u64(entry, 8).unwrap_or(0);
                let r_addend = rd_i64(entry, 16).unwrap_or(0);
                if (r_info as u32) == rel_type && r_addend > 0 {
                    relocs.push(RelativeReloc {
                        va: r_offset,
                        target_va: r_addend as u64,
                    });
                }
            }
            continue;
        }

        if name == ".text" {
            text_sec = Some(Section {
                name,
                va: sh_addr,
                bytes: slice,
                executable: true,
            });
        } else if name == ".eh_frame_hdr" {
            eh_hdr = Some(Section {
                name,
                va: sh_addr,
                bytes: slice,
                executable: false,
            });
        } else if name == ".rodata" {
            rodata.push(Section {
                name: name.clone(),
                va: sh_addr,
                bytes: slice,
                executable: false,
            });
            data.push(Section {
                name,
                va: sh_addr,
                bytes: slice,
                executable: false,
            });
        } else if (sh_flags & SHF_EXECINSTR) == 0
            && sh_addr != 0
            && (name == ".data" || name == ".data.rel.ro" || name == ".got")
        {
            data.push(Section {
                name,
                va: sh_addr,
                bytes: slice,
                executable: false,
            });
        }
    }

    let text = text_sec.ok_or(ParseError::MissingSection(".text"))?;
    let function_starts = eh_hdr.as_ref().map(parse_eh_frame_hdr).unwrap_or_default();
    relocs.sort_unstable_by_key(|r| r.va);

    Ok(BinaryImage {
        format: BinaryFormat::Elf,
        arch,
        base_va: 0,
        slide: 0,
        text,
        rodata,
        data,
        function_starts,
        pointer_mode: PointerMode::Direct,
        relocs,
    })
}

/// Parses the currently executing Linux ELF binary into a live `'static` image view without
/// leaking `/proc/self/exe` bytes.
///
/// # Safety
/// Assumes the main executable segments remain mapped for the lifetime of the process.
#[cfg(all(unix, not(target_os = "macos")))]
pub unsafe fn parse_live_main() -> Result<BinaryImage<'static>, ParseError> {
    // On Linux, read `/proc/self/exe` headers + combine with `dl_iterate_phdr` load base.
    let mut base_addr: u64 = 0;
    unsafe extern "C" fn cb(
        info: *mut libc::dl_phdr_info,
        _size: libc::size_t,
        data: *mut libc::c_void,
    ) -> libc::c_int {
        let info = unsafe { &*info };
        let out = unsafe { &mut *(data as *mut u64) };
        *out = info.dlpi_addr;
        1 // stop on first entry (main executable)
    }
    unsafe {
        libc::dl_iterate_phdr(Some(cb), &mut base_addr as *mut u64 as *mut libc::c_void);
    }

    // Parse offline headers from a temporary buffer, then rebind every section slice to live
    // mapped memory so `exe_bytes` drops immediately instead of leaking ~200 MiB.
    let exe_bytes =
        std::fs::read("/proc/self/exe").map_err(|_| ParseError::Malformed("read /proc/self/exe"))?;
    let offline = parse_offline(&exe_bytes)?;

    let rebase_sec = |sec: Section<'_>| -> Section<'static> {
        let va = sec.va.wrapping_add(base_addr);
        let len = sec.bytes.len();
        let bytes = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(va as *const u8, len) }
        };
        Section {
            name: sec.name,
            va,
            bytes,
            executable: sec.executable,
        }
    };

    let text = rebase_sec(offline.text);
    let rodata = offline.rodata.into_iter().map(rebase_sec).collect();
    let data = offline.data.into_iter().map(rebase_sec).collect();
    let function_starts = offline
        .function_starts
        .into_iter()
        .map(|s| s.wrapping_add(base_addr))
        .collect();
    let mut relocs: Vec<RelativeReloc> = offline
        .relocs
        .into_iter()
        .map(|r| RelativeReloc {
            va: r.va.wrapping_add(base_addr),
            target_va: r.target_va.wrapping_add(base_addr),
        })
        .collect();
    relocs.sort_unstable_by_key(|r| r.va);

    Ok(BinaryImage {
        format: offline.format,
        arch: offline.arch,
        base_va: base_addr,
        slide: base_addr as i64,
        text,
        rodata,
        data,
        function_starts,
        pointer_mode: offline.pointer_mode,
        relocs,
    })
}
