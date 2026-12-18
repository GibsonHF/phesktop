//! PE32+ header metadata, section mapping, stream abstraction, and streaming checksum helper.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};

use anyhow::{bail, Context, Result};

use super::{rd_u16, rd_u32, wr_u32, MAX_HEADER_READ};

pub(super) const PE_SECTION_NAME: [u8; 8] = *b".phnc\0\0\0";
pub(super) const PE_META_MAGIC: [u8; 8] = *b"PHNCPE01";
pub(super) const PE_META_SIZE: usize = 80;
pub(super) const PE_MACHINE_AMD64: u16 = 0x8664;
pub(super) const PE_MACHINE_ARM64: u16 = 0xaa64;
pub(super) const PE_OPT_MAGIC_64: u16 = 0x20b;
pub(super) const PE_DIR_IMPORT: usize = 1;
pub(super) const PE_DIR_SECURITY: usize = 4;
pub(super) const PE_DIR_LOAD_CONFIG: usize = 10;
pub(super) const PE_DIR_BOUND_IMPORT: usize = 11;
pub(super) const PE_SCN_RW_DATA: u32 = 0xC000_0040;
pub(super) const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u16 = 0x0200;
pub(super) const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u16 = 0x1000;
pub(super) const LOAD_CONFIG_DEP_FLAGS_OFF: usize = 0x4E;
pub(super) const LOAD_CONFIG_MIN_SIZE_FOR_DEP_FLAGS: u32 = 0x50;
pub(super) const MAX_PE_IMPORT_SCAN: usize = 256 * 1024;

#[derive(Clone, Copy)]
pub(super) struct PeSectionInfo {
    pub(super) name: [u8; 8],
    pub(super) vsize: u32,
    pub(super) vaddr: u32,
    pub(super) raw_size: u32,
    pub(super) raw_ptr: u32,
}

pub(super) struct PeHeaderInfo {
    pub(super) coff: usize,
    pub(super) num_sections: u16,
    pub(super) opt: usize,
    pub(super) section_alignment: u32,
    pub(super) file_alignment: u32,
    pub(super) size_of_image: u32,
    pub(super) size_of_headers: u32,
    pub(super) checksum_off: usize,
    pub(super) checksum: u32,
    pub(super) num_rva_and_sizes: usize,
    pub(super) data_dir_off: usize,
    pub(super) sect_table_off: usize,
    pub(super) sections: Vec<PeSectionInfo>,
}

impl PeHeaderInfo {
    pub(super) fn parse(hdr: &[u8]) -> Result<Self> {
        if hdr.get(0..2) != Some(b"MZ") {
            bail!("expected PE executable (missing MZ signature)");
        }
        let pe_off = rd_u32(hdr, 0x3c).context("truncated PE e_lfanew")? as usize;
        let coff = pe_off.checked_add(4).context("e_lfanew overflow")?;
        if hdr.get(pe_off..coff) != Some(b"PE\0\0") {
            bail!("invalid PE signature at {pe_off:#x}");
        }
        let machine = rd_u16(hdr, coff).context("truncated PE machine")?;
        if !matches!(machine, PE_MACHINE_AMD64 | PE_MACHINE_ARM64) {
            bail!("unsupported PE machine {machine:#x} (expected AMD64 or ARM64)");
        }
        let num_sections = rd_u16(hdr, coff + 2).context("truncated PE NumberOfSections")?;
        let opt_size = rd_u16(hdr, coff + 16).context("truncated PE SizeOfOptionalHeader")? as usize;
        let opt = coff.checked_add(20).context("PE optional header overflow")?;
        if opt_size < 112 {
            bail!("PE optional header too small ({opt_size} bytes)");
        }
        let opt_magic = rd_u16(hdr, opt).context("truncated PE optional magic")?;
        if opt_magic != PE_OPT_MAGIC_64 {
            bail!("expected 64-bit PE32+ executable (magic {opt_magic:#x})");
        }
        let section_alignment = rd_u32(hdr, opt + 32).context("missing SectionAlignment")?;
        let file_alignment = rd_u32(hdr, opt + 36).context("missing FileAlignment")?;
        if section_alignment == 0
            || !section_alignment.is_power_of_two()
            || file_alignment == 0
            || !file_alignment.is_power_of_two()
        {
            bail!(
                "invalid PE alignment (section={section_alignment:#x}, file={file_alignment:#x})"
            );
        }
        let size_of_image = rd_u32(hdr, opt + 56).context("missing SizeOfImage")?;
        let size_of_headers = rd_u32(hdr, opt + 60).context("missing SizeOfHeaders")?;
        let checksum_off = opt + 64;
        let checksum = rd_u32(hdr, checksum_off).context("missing CheckSum")?;
        let num_rva_and_sizes =
            rd_u32(hdr, opt + 108).context("missing NumberOfRvaAndSizes")? as usize;
        let data_dir_off = opt + 112;
        let sect_table_off = opt
            .checked_add(opt_size)
            .context("PE section table offset overflow")?;
        let dir_bytes = num_rva_and_sizes
            .min(16)
            .checked_mul(8)
            .context("PE data directory size overflow")?;
        if data_dir_off
            .checked_add(dir_bytes)
            .is_none_or(|end| end > sect_table_off)
        {
            bail!("PE data directory exceeds SizeOfOptionalHeader");
        }
        if num_rva_and_sizes <= PE_DIR_IMPORT {
            bail!("PE executable has no Import DataDirectory");
        }

        let sect_bytes = usize::from(num_sections)
            .checked_mul(40)
            .context("PE section table size overflow")?;
        let sect_end = sect_table_off
            .checked_add(sect_bytes)
            .context("PE section table end overflow")?;
        if sect_end > hdr.len() {
            bail!("PE section table extends past header buffer");
        }

        let mut sections = Vec::with_capacity(usize::from(num_sections));
        for i in 0..usize::from(num_sections) {
            let off = sect_table_off + i * 40;
            let mut name = [0u8; 8];
            name.copy_from_slice(&hdr[off..off + 8]);
            sections.push(PeSectionInfo {
                name,
                vsize: rd_u32(hdr, off + 8).unwrap_or(0),
                vaddr: rd_u32(hdr, off + 12).unwrap_or(0),
                raw_size: rd_u32(hdr, off + 16).unwrap_or(0),
                raw_ptr: rd_u32(hdr, off + 20).unwrap_or(0),
            });
        }

        Ok(Self {
            coff,
            num_sections,
            opt,
            section_alignment,
            file_alignment,
            size_of_image,
            size_of_headers,
            checksum_off,
            checksum,
            num_rva_and_sizes,
            data_dir_off,
            sect_table_off,
            sections,
        })
    }

    pub(super) fn data_dir(&self, hdr: &[u8], idx: usize) -> (u32, u32) {
        if idx >= self.num_rva_and_sizes {
            return (0, 0);
        }
        let off = self.data_dir_off + idx * 8;
        (
            rd_u32(hdr, off).unwrap_or(0),
            rd_u32(hdr, off + 4).unwrap_or(0),
        )
    }

    pub(super) fn set_data_dir(&self, hdr: &mut [u8], idx: usize, rva: u32, size: u32) {
        if idx < self.num_rva_and_sizes {
            let off = self.data_dir_off + idx * 8;
            wr_u32(hdr, off, rva);
            wr_u32(hdr, off + 4, size);
        }
    }

    pub(super) fn rva_to_file_off(&self, rva: u32) -> Option<(u64, u32)> {
        for s in &self.sections {
            let span = s.vsize.max(s.raw_size);
            let end = s.vaddr.checked_add(span)?;
            if rva >= s.vaddr && rva < end {
                let delta = rva - s.vaddr;
                if delta >= s.raw_size {
                    return None;
                }
                let file_off = u64::from(s.raw_ptr).checked_add(u64::from(delta))?;
                return Some((file_off, s.raw_size - delta));
            }
        }
        None
    }
}

pub(super) trait PeStream: Read + Write + Seek {
    fn stream_len_bytes(&mut self) -> io::Result<u64>;
    fn set_stream_len(&mut self, len: u64) -> io::Result<()>;
}

impl PeStream for fs::File {
    fn stream_len_bytes(&mut self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    fn set_stream_len(&mut self, len: u64) -> io::Result<()> {
        self.set_len(len)
    }
}

impl PeStream for io::Cursor<&mut Vec<u8>> {
    fn stream_len_bytes(&mut self) -> io::Result<u64> {
        Ok(self.get_ref().len() as u64)
    }

    fn set_stream_len(&mut self, len: u64) -> io::Result<()> {
        let new_len = usize::try_from(len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "length overflow"))?;
        self.get_mut().resize(new_len, 0);
        Ok(())
    }
}

pub(super) fn read_stream_prefix<S: PeStream>(stream: &mut S) -> Result<(Vec<u8>, u64)> {
    let file_len = stream.stream_len_bytes()?;
    let want = usize::try_from(file_len)
        .unwrap_or(MAX_HEADER_READ)
        .min(MAX_HEADER_READ);
    let mut buf = vec![0u8; want];
    stream.seek(SeekFrom::Start(0))?;
    stream.read_exact(&mut buf)?;
    Ok((buf, file_len))
}

pub(super) fn stream_pe_checksum<S: PeStream>(stream: &mut S, checksum_off: usize) -> Result<u32> {
    let total_len = stream.stream_len_bytes()?;
    stream.seek(SeekFrom::Start(0))?;

    let skip_start = checksum_off as u64;
    let skip_end = skip_start + 4;
    let mut sum: u32 = 0;
    let mut pos: u64 = 0;
    let mut carry: Option<u8> = None;
    let mut chunk = [0u8; 64 * 1024];

    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        for &raw_b in &chunk[..n] {
            let b = if pos >= skip_start && pos < skip_end {
                0
            } else {
                raw_b
            };
            pos += 1;
            if let Some(lo) = carry.take() {
                sum = sum.wrapping_add(u32::from(u16::from_le_bytes([lo, b])));
                sum = (sum & 0xffff) + (sum >> 16);
            } else {
                carry = Some(b);
            }
        }
    }
    if let Some(lo) = carry {
        sum = sum.wrapping_add(u32::from(u16::from_le_bytes([lo, 0])));
        sum = (sum & 0xffff) + (sum >> 16);
    }
    sum = (sum & 0xffff) + (sum >> 16);
    Ok(sum.wrapping_add(total_len as u32))
}
