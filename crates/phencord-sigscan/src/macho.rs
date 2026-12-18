use crate::image::{Arch, BinaryFormat, BinaryImage, ParseError, PointerMode, Section};

const MH_MAGIC_64: u32 = 0xfeed_facf;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;

const LC_SEGMENT_64: u32 = 0x19;
const LC_FUNCTION_STARTS: u32 = 0x26;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x8000_0034;

const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x0000_0400;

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

fn decode_function_starts(table: &[u8], text_base: u64) -> Vec<u64> {
    let mut starts = Vec::new();
    let mut addr = text_base;
    let mut i = 0usize;
    while i < table.len() && table[i] != 0 {
        let mut delta = 0u64;
        let mut shift = 0u32;
        loop {
            if i >= table.len() {
                return starts;
            }
            let byte = table[i];
            i += 1;
            delta |= ((byte & 0x7f) as u64) << shift;
            shift += 7;
            if (byte & 0x80) == 0 || shift >= 64 {
                break;
            }
        }
        addr = addr.wrapping_add(delta);
        starts.push(addr);
    }
    starts
}

fn parse_chained_pointer_format(fixups: &[u8]) -> Option<u16> {
    let starts_offset = rd_u32(fixups, 4)? as usize;
    let seg_count = rd_u32(fixups, starts_offset)? as usize;
    for i in 0..seg_count {
        let seg_entry = i
            .checked_mul(4)?
            .checked_add(4)?
            .checked_add(starts_offset)?;
        let seg_off = rd_u32(fixups, seg_entry)? as usize;
        if seg_off == 0 {
            continue;
        }
        let info_off = starts_offset.checked_add(seg_off)?;
        let fmt = rd_u16(fixups, info_off.checked_add(6)?)?;
        if fmt == 2 || fmt == 6 {
            return Some(fmt);
        }
    }
    None
}

pub fn parse_offline<'a>(bytes: &'a [u8]) -> Result<BinaryImage<'a>, ParseError> {
    let magic = rd_u32(bytes, 0).ok_or(ParseError::Malformed("mach_header_64"))?;
    if magic != MH_MAGIC_64 {
        return Err(ParseError::UnknownFormat);
    }
    let cputype = rd_u32(bytes, 4).ok_or(ParseError::Malformed("cputype"))?;
    let arch = match cputype {
        CPU_TYPE_ARM64 => Arch::Arm64,
        CPU_TYPE_X86_64 => Arch::X64,
        other => return Err(ParseError::UnsupportedArch(format!("Mach-O {other:#x}"))),
    };
    let ncmds = rd_u32(bytes, 16).ok_or(ParseError::Malformed("ncmds"))? as usize;

    let mut text_sec: Option<Section<'a>> = None;
    let mut rodata = Vec::new();
    let mut data = Vec::new();
    let mut text_base = 0u64;
    let mut func_starts_loc: Option<(usize, usize)> = None;
    let mut fixups_loc: Option<(usize, usize)> = None;

    let mut off = 32usize; // sizeof(mach_header_64)
    for _ in 0..ncmds {
        let cmd = rd_u32(bytes, off).ok_or(ParseError::Malformed("load command"))?;
        let cmdsize = rd_u32(bytes, off.checked_add(4).ok_or(ParseError::Malformed("cmdsize off"))?)
            .ok_or(ParseError::Malformed("cmdsize"))? as usize;
        let cmd_end = off
            .checked_add(cmdsize)
            .ok_or(ParseError::Malformed("load command overflow"))?;
        if cmdsize < 8 || cmd_end > bytes.len() {
            return Err(ParseError::Malformed("load command out of bounds"));
        }

        match cmd {
            LC_SEGMENT_64 => {
                if cmdsize < 72 {
                    return Err(ParseError::Malformed("LC_SEGMENT_64 cmdsize < 72"));
                }
                let segname = cstr(&bytes[off + 8..off + 24]);
                let vmaddr = rd_u64(bytes, off + 24).ok_or(ParseError::Malformed("vmaddr"))?;
                let fileoff = usize::try_from(
                    rd_u64(bytes, off + 40).ok_or(ParseError::Malformed("fileoff"))?,
                )
                .map_err(|_| ParseError::Malformed("fileoff overflow"))?;
                let filesize = usize::try_from(
                    rd_u64(bytes, off + 48).ok_or(ParseError::Malformed("filesize"))?,
                )
                .map_err(|_| ParseError::Malformed("filesize overflow"))?;
                let initprot = rd_u32(bytes, off + 60).ok_or(ParseError::Malformed("initprot"))?;
                let nsects =
                    rd_u32(bytes, off + 64).ok_or(ParseError::Malformed("nsects"))? as usize;

                if segname == "__TEXT" {
                    text_base = vmaddr;
                } else if (initprot & 0x4) == 0 && filesize > 0 && segname != "__LINKEDIT" {
                    if let Some(slice) = fileoff
                        .checked_add(filesize)
                        .and_then(|end| bytes.get(fileoff..end))
                    {
                        data.push(Section {
                            name: segname.clone(),
                            va: vmaddr,
                            bytes: slice,
                            executable: false,
                        });
                    }
                }

                let mut soff = off
                    .checked_add(72)
                    .ok_or(ParseError::Malformed("section offset overflow"))?; // sizeof(segment_command_64)
                for _ in 0..nsects {
                    let Some(next_soff) = soff.checked_add(80) else {
                        break;
                    };
                    if next_soff > cmd_end {
                        break;
                    }
                    let sectname = cstr(&bytes[soff..soff + 16]);
                    let s_seg = cstr(&bytes[soff + 16..soff + 32]);
                    let s_addr = rd_u64(bytes, soff + 32).ok_or(ParseError::Malformed("s_addr"))?;
                    let s_size = usize::try_from(
                        rd_u64(bytes, soff + 40).ok_or(ParseError::Malformed("s_size"))?,
                    )
                    .map_err(|_| ParseError::Malformed("s_size overflow"))?;
                    let s_off =
                        rd_u32(bytes, soff + 48).ok_or(ParseError::Malformed("s_off"))? as usize;
                    let s_flags =
                        rd_u32(bytes, soff + 64).ok_or(ParseError::Malformed("s_flags"))?;
                    let exec =
                        (s_flags & (S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS)) != 0;

                    if s_size > 0 {
                        if let Some(slice) = s_off
                            .checked_add(s_size)
                            .and_then(|end| bytes.get(s_off..end))
                        {
                            let full_name = format!("{s_seg},{sectname}");
                            if full_name == "__TEXT,__text" {
                                text_sec = Some(Section {
                                    name: full_name,
                                    va: s_addr,
                                    bytes: slice,
                                    executable: true,
                                });
                            } else if full_name == "__TEXT,__cstring"
                                || full_name == "__TEXT,__const"
                                || full_name == "__DATA_CONST,__const"
                            {
                                rodata.push(Section {
                                    name: full_name,
                                    va: s_addr,
                                    bytes: slice,
                                    executable: exec,
                                });
                            }
                        }
                    }
                    soff = next_soff; // sizeof(section_64)
                }
            }
            LC_FUNCTION_STARTS => {
                if cmdsize < 16 {
                    return Err(ParseError::Malformed("LC_FUNCTION_STARTS cmdsize < 16"));
                }
                let dataoff =
                    rd_u32(bytes, off + 8).ok_or(ParseError::Malformed("func_starts off"))?
                        as usize;
                let datasize =
                    rd_u32(bytes, off + 12).ok_or(ParseError::Malformed("func_starts size"))?
                        as usize;
                func_starts_loc = Some((dataoff, datasize));
            }
            LC_DYLD_CHAINED_FIXUPS => {
                if cmdsize < 16 {
                    return Err(ParseError::Malformed("LC_DYLD_CHAINED_FIXUPS cmdsize < 16"));
                }
                let dataoff = rd_u32(bytes, off + 8).ok_or(ParseError::Malformed("fixups off"))?
                    as usize;
                let datasize =
                    rd_u32(bytes, off + 12).ok_or(ParseError::Malformed("fixups size"))? as usize;
                fixups_loc = Some((dataoff, datasize));
            }
            _ => {}
        }

        off = cmd_end;
    }

    let text = text_sec.ok_or(ParseError::MissingSection("__TEXT,__text"))?;
    let function_starts = func_starts_loc
        .and_then(|(o, s)| o.checked_add(s).and_then(|end| bytes.get(o..end)))
        .map(|tbl| decode_function_starts(tbl, text_base))
        .unwrap_or_default();

    let pointer_mode = fixups_loc
        .and_then(|(o, s)| o.checked_add(s).and_then(|end| bytes.get(o..end)))
        .and_then(parse_chained_pointer_format)
        .map(|format| PointerMode::MachOChained { format, text_base })
        .unwrap_or(PointerMode::Direct);

    Ok(BinaryImage {
        format: BinaryFormat::MachO,
        arch,
        base_va: text_base,
        slide: 0,
        text,
        rodata,
        data,
        function_starts,
        pointer_mode,
        relocs: Vec::new(),
    })
}

/// Parses the live macOS `MH_EXECUTE` main executable via dyld into a `'static` image view.
///
/// # Safety
/// Assumes the main executable segments reported by dyld stay mapped for the lifetime of the process.
#[cfg(target_os = "macos")]
pub unsafe fn parse_live_main() -> Result<BinaryImage<'static>, ParseError> {
    const MH_EXECUTE: u32 = 2;

    extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_header(image_index: u32) -> *const u8;
        fn _dyld_get_image_vmaddr_slide(image_index: u32) -> isize;
    }

    // With DYLD_INSERT_LIBRARIES, index 0 can be the injected dylib itself; find MH_EXECUTE (2).
    let count = unsafe { _dyld_image_count() };
    let mut found: Option<(*const u8, i64)> = None;
    for idx in 0..count {
        let hdr_ptr = unsafe { _dyld_get_image_header(idx) };
        if hdr_ptr.is_null() {
            continue;
        }
        let hdr = unsafe { std::slice::from_raw_parts(hdr_ptr, 32) };
        let magic = rd_u32(hdr, 0).unwrap_or(0);
        let filetype = rd_u32(hdr, 12).unwrap_or(0);
        if magic == MH_MAGIC_64 && filetype == MH_EXECUTE {
            let slide = unsafe { _dyld_get_image_vmaddr_slide(idx) } as i64;
            found = Some((hdr_ptr, slide));
            break;
        }
    }

    let (header, slide) = found.ok_or(ParseError::Malformed("no MH_EXECUTE image in dyld"))?;
    let hdr = unsafe { std::slice::from_raw_parts(header, 32) };
    let magic = rd_u32(hdr, 0).ok_or(ParseError::Malformed("live mach header"))?;
    if magic != MH_MAGIC_64 {
        return Err(ParseError::UnknownFormat);
    }
    let cputype = rd_u32(hdr, 4).ok_or(ParseError::Malformed("live cputype"))?;
    let arch = match cputype {
        CPU_TYPE_ARM64 => Arch::Arm64,
        CPU_TYPE_X86_64 => Arch::X64,
        other => return Err(ParseError::UnsupportedArch(format!("Mach-O {other:#x}"))),
    };
    let ncmds = rd_u32(hdr, 16).ok_or(ParseError::Malformed("live ncmds"))? as usize;
    let sizeofcmds = rd_u32(hdr, 20).ok_or(ParseError::Malformed("live sizeofcmds"))? as usize;
    let cmds = unsafe { std::slice::from_raw_parts(header.add(32), sizeofcmds) };

    let mut text_sec: Option<Section<'static>> = None;
    let mut rodata = Vec::new();
    let mut data = Vec::new();
    let mut text_base = 0u64;
    let mut linkedit_base = 0u64;
    let mut linkedit_fileoff = 0u64;
    let mut linkedit_vmsize = 0usize;
    let mut func_starts_loc: Option<(u64, usize)> = None;

    let mut off = 0usize;
    for _ in 0..ncmds {
        let cmd = rd_u32(cmds, off).ok_or(ParseError::Malformed("live load cmd"))?;
        let cmdsize = rd_u32(
            cmds,
            off.checked_add(4)
                .ok_or(ParseError::Malformed("live cmdsize off"))?,
        )
        .ok_or(ParseError::Malformed("live cmdsize"))? as usize;
        let Some(cmd_end) = off.checked_add(cmdsize) else {
            break;
        };
        if cmdsize < 8 || cmd_end > cmds.len() {
            break;
        }
        match cmd {
            LC_SEGMENT_64 => {
                if cmdsize < 72 {
                    return Err(ParseError::Malformed("live LC_SEGMENT_64 cmdsize < 72"));
                }
                let segname = cstr(&cmds[off + 8..off + 24]);
                let vmaddr = rd_u64(cmds, off + 24).unwrap_or(0);
                let vmsize = usize::try_from(rd_u64(cmds, off + 32).unwrap_or(0)).unwrap_or(0);
                let fileoff = rd_u64(cmds, off + 40).unwrap_or(0);
                let filesize = usize::try_from(rd_u64(cmds, off + 48).unwrap_or(0)).unwrap_or(0);
                let initprot = rd_u32(cmds, off + 60).unwrap_or(0);
                let nsects = rd_u32(cmds, off + 64).unwrap_or(0) as usize;
                let live_vm = (vmaddr as i64).wrapping_add(slide) as u64;

                if segname == "__TEXT" {
                    text_base = live_vm;
                } else if segname == "__LINKEDIT" {
                    linkedit_base = live_vm;
                    linkedit_fileoff = fileoff;
                    linkedit_vmsize = vmsize;
                } else if (initprot & 0x4) == 0 && (initprot & 0x1) != 0 && filesize > 0 {
                    let len = filesize.min(vmsize);
                    if len > 0 {
                        let slice = unsafe { std::slice::from_raw_parts(live_vm as *const u8, len) };
                        data.push(Section {
                            name: segname.clone(),
                            va: live_vm,
                            bytes: slice,
                            executable: false,
                        });
                    }
                }

                let Some(mut soff) = off.checked_add(72) else {
                    break;
                };
                for _ in 0..nsects {
                    let Some(next_soff) = soff.checked_add(80) else {
                        break;
                    };
                    if next_soff > cmd_end {
                        break;
                    }
                    let sectname = cstr(&cmds[soff..soff + 16]);
                    let s_seg = cstr(&cmds[soff + 16..soff + 32]);
                    let s_addr = rd_u64(cmds, soff + 32).unwrap_or(0);
                    let s_size = usize::try_from(rd_u64(cmds, soff + 40).unwrap_or(0)).unwrap_or(0);
                    let s_live = (s_addr as i64).wrapping_add(slide) as u64;
                    if s_size > 0 {
                        let full_name = format!("{s_seg},{sectname}");
                        if full_name == "__TEXT,__text" {
                            let slice =
                                unsafe { std::slice::from_raw_parts(s_live as *const u8, s_size) };
                            text_sec = Some(Section {
                                name: full_name,
                                va: s_live,
                                bytes: slice,
                                executable: true,
                            });
                        } else if full_name == "__TEXT,__cstring"
                            || full_name == "__TEXT,__const"
                            || full_name == "__DATA_CONST,__const"
                        {
                            let slice =
                                unsafe { std::slice::from_raw_parts(s_live as *const u8, s_size) };
                            rodata.push(Section {
                                name: full_name,
                                va: s_live,
                                bytes: slice,
                                executable: false,
                            });
                        }
                    }
                    soff = next_soff;
                }
            }
            LC_FUNCTION_STARTS => {
                if cmdsize < 16 {
                    return Err(ParseError::Malformed("live LC_FUNCTION_STARTS cmdsize < 16"));
                }
                let dataoff = rd_u32(cmds, off + 8).unwrap_or(0) as u64;
                let datasize = rd_u32(cmds, off + 12).unwrap_or(0) as usize;
                func_starts_loc = Some((dataoff, datasize));
            }
            _ => {}
        }
        off = cmd_end;
    }

    let text = text_sec.ok_or(ParseError::MissingSection("__TEXT,__text"))?;
    let function_starts = if let Some((dataoff, datasize)) = func_starts_loc {
        if linkedit_base != 0 && datasize > 0 {
            let rel_off = dataoff
                .checked_sub(linkedit_fileoff)
                .and_then(|r| usize::try_from(r).ok());
            if let Some(rel) = rel_off {
                if rel
                    .checked_add(datasize)
                    .is_some_and(|end| end <= linkedit_vmsize)
                {
                    if let Some(live_addr) = linkedit_base.checked_add(rel as u64) {
                        let ptr = live_addr as *const u8;
                        let tbl = unsafe { std::slice::from_raw_parts(ptr, datasize) };
                        decode_function_starts(tbl, text_base)
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    Ok(BinaryImage {
        format: BinaryFormat::MachO,
        arch,
        base_va: text_base,
        slide,
        text,
        rodata,
        data,
        function_starts,
        pointer_mode: PointerMode::Direct, // dyld already rebased pointers in RAM
        relocs: Vec::new(),
    })
}
