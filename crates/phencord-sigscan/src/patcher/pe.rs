//! Reversible PE32+ `.phnc` Import Table section injection and removal.

use std::fs;
use std::io::{self, SeekFrom};

use anyhow::{bail, Context, Result};

use super::pe_header::{
    read_stream_prefix, stream_pe_checksum, PeHeaderInfo, PeStream, LOAD_CONFIG_DEP_FLAGS_OFF,
    LOAD_CONFIG_MIN_SIZE_FOR_DEP_FLAGS, LOAD_LIBRARY_SEARCH_APPLICATION_DIR,
    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, MAX_PE_IMPORT_SCAN, PE_DIR_BOUND_IMPORT, PE_DIR_IMPORT,
    PE_DIR_LOAD_CONFIG, PE_DIR_SECURITY, PE_META_MAGIC, PE_META_SIZE, PE_SCN_RW_DATA,
    PE_SECTION_NAME,
};
use super::{align_up_u32, align_up_u64, align_up_usize, rd_u16, rd_u32, rd_u64, wr_u16, wr_u32, wr_u64};

/// Inspects a PE32+ header prefix (first 64 KiB) to check whether Phencord's `.phnc` import
/// section is present.
pub fn pe_has_phencord_section(header_bytes: &[u8]) -> bool {
    PeHeaderInfo::parse(header_bytes)
        .map(|info| info.sections.iter().any(|s| s.name == PE_SECTION_NAME))
        .unwrap_or(false)
}

fn pe_inject_import_stream<S: PeStream>(
    stream: &mut S,
    dll_name: &str,
    func_name: &str,
) -> Result<bool> {
    if dll_name.is_empty() || dll_name.as_bytes().contains(&0) {
        bail!("invalid Windows DLL name");
    }
    if func_name.is_empty() || func_name.as_bytes().contains(&0) {
        bail!("invalid Windows import symbol name");
    }

    let (mut hdr, orig_file_len) = read_stream_prefix(stream)?;
    let info = PeHeaderInfo::parse(&hdr)?;
    if info.sections.iter().any(|s| s.name == PE_SECTION_NAME) {
        return Ok(false);
    }

    let new_sect_hdr_off = info
        .sect_table_off
        .checked_add(
            info.sections
                .len()
                .checked_mul(40)
                .context("section table overflow")?,
        )
        .context("new section header offset overflow")?;
    let new_sect_hdr_end = new_sect_hdr_off
        .checked_add(40)
        .context("new section header end overflow")?;
    let min_raw_ptr = info
        .sections
        .iter()
        .filter(|s| s.raw_ptr > 0)
        .map(|s| s.raw_ptr as usize)
        .min()
        .unwrap_or(info.size_of_headers as usize);
    if new_sect_hdr_end > hdr.len()
        || new_sect_hdr_end > info.size_of_headers as usize
        || new_sect_hdr_end > min_raw_ptr
    {
        bail!(
            "insufficient PE header padding for new section header (need offset {new_sect_hdr_end:#x}, available {min_raw_ptr:#x})"
        );
    }
    if hdr[new_sect_hdr_off..new_sect_hdr_end]
        .iter()
        .any(|&b| b != 0)
    {
        bail!("non-zero bytes found in PE header padding at {new_sect_hdr_off:#x}");
    }

    let (orig_import_rva, orig_import_size) = info.data_dir(&hdr, PE_DIR_IMPORT);
    let (orig_sec_off, orig_sec_size) = info.data_dir(&hdr, PE_DIR_SECURITY);
    let (orig_bound_rva, orig_bound_size) = info.data_dir(&hdr, PE_DIR_BOUND_IMPORT);

    let mut existing_descs: Vec<[u8; 20]> = Vec::new();
    if orig_import_rva != 0 {
        let (imp_file_off, imp_avail) = info
            .rva_to_file_off(orig_import_rva)
            .context("PE Import Directory RVA does not map to any section")?;
        let scan_len = (imp_avail as usize).min(MAX_PE_IMPORT_SCAN);
        let max_read = usize::try_from(orig_file_len.saturating_sub(imp_file_off))
            .unwrap_or(scan_len)
            .min(scan_len);
        let mut raw_imp = vec![0u8; max_read];
        stream.seek(SeekFrom::Start(imp_file_off))?;
        stream.read_exact(&mut raw_imp)?;

        let mut terminated = false;
        let mut off = 0usize;
        while off + 20 <= raw_imp.len() {
            let mut desc = [0u8; 20];
            desc.copy_from_slice(&raw_imp[off..off + 20]);
            if desc.iter().all(|&b| b == 0) {
                terminated = true;
                break;
            }
            // Clear stale bound-import timestamps when BOUND_IMPORT is cleared.
            if orig_bound_rva != 0 || rd_u32(&desc, 4) == Some(u32::MAX) {
                wr_u32(&mut desc, 4, 0);
                wr_u32(&mut desc, 8, 0);
            }
            existing_descs.push(desc);
            off += 20;
        }
        if !terminated {
            bail!("unterminated PE Import Directory");
        }
    }

    // If LoadConfig restricts static DLL search strictly to System32, allow Application Dir
    // while patched and preserve the original 2-byte flag for bit-exact uninstall.
    let mut dep_flags_file_off: u64 = 0;
    let mut orig_dep_flags: u16 = 0;
    let mut new_dep_flags: u16 = 0;
    let (lc_rva, _) = info.data_dir(&hdr, PE_DIR_LOAD_CONFIG);
    if lc_rva != 0 {
        if let Some((lc_off, lc_avail)) = info.rva_to_file_off(lc_rva) {
            if lc_avail >= LOAD_CONFIG_MIN_SIZE_FOR_DEP_FLAGS
                && lc_off
                    .checked_add(u64::from(LOAD_CONFIG_MIN_SIZE_FOR_DEP_FLAGS))
                    .is_some_and(|end| end <= orig_file_len)
            {
                let mut lc_buf = [0u8; LOAD_CONFIG_MIN_SIZE_FOR_DEP_FLAGS as usize];
                stream.seek(SeekFrom::Start(lc_off))?;
                stream.read_exact(&mut lc_buf)?;
                let lc_size = rd_u32(&lc_buf, 0).unwrap_or(0);
                let flags = rd_u16(&lc_buf, LOAD_CONFIG_DEP_FLAGS_OFF).unwrap_or(0);
                if lc_size >= LOAD_CONFIG_MIN_SIZE_FOR_DEP_FLAGS
                    && flags != 0
                    && (flags
                        & (LOAD_LIBRARY_SEARCH_APPLICATION_DIR
                            | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS))
                        == 0
                {
                    dep_flags_file_off = lc_off + LOAD_CONFIG_DEP_FLAGS_OFF as u64;
                    orig_dep_flags = flags;
                    new_dep_flags = flags | LOAD_LIBRARY_SEARCH_APPLICATION_DIR;
                }
            }
        }
    }

    let max_va_end = info
        .sections
        .iter()
        .try_fold(info.size_of_headers, |acc, s| {
            let span = s.vsize.max(s.raw_size);
            let end = s.vaddr.checked_add(span)?;
            Some(acc.max(end))
        })
        .context("PE section virtual address overflow")?;
    let new_vaddr = align_up_u32(max_va_end.max(info.size_of_image), info.section_alignment)
        .context("PE new section VirtualAddress overflow")?;
    let new_raw_ptr_u64 = align_up_u64(orig_file_len, u64::from(info.file_alignment))
        .context("PE new section file offset overflow")?;
    let new_raw_ptr =
        u32::try_from(new_raw_ptr_u64).context("PE executable exceeds 4 GiB section limit")?;

    // Layout inside `.phnc`:
    //   [0..80]                  Reversibility metadata (`PHNCPE01`)
    //   [80..96]                 OriginalFirstThunk (ILT: [hint_name_rva, 0])
    //   [96..112]                FirstThunk (IAT: [hint_name_rva, 0])
    //   [112..hint_name_off]     NUL-terminated DLL name (8-byte aligned)
    //   [hint_name_off..desc]    IMAGE_IMPORT_BY_NAME (u16 hint=0 + NUL-terminated symbol)
    //   [desc_table_off..end]    Copied original descriptors + Phencord descriptor + null terminator
    let ilt_off = PE_META_SIZE;
    let iat_off = ilt_off + 16;
    let dll_name_off = iat_off + 16;
    let hint_name_off = align_up_usize(dll_name_off + dll_name.len() + 1, 8)
        .context("DLL name layout overflow")?;
    let desc_table_off = align_up_usize(hint_name_off + 2 + func_name.len() + 1, 8)
        .context("import symbol layout overflow")?;
    let desc_count_with_null = existing_descs
        .len()
        .checked_add(2)
        .context("import descriptor count overflow")?;
    let desc_table_bytes = desc_count_with_null
        .checked_mul(20)
        .context("import descriptor table overflow")?;
    let payload_len = desc_table_off
        .checked_add(desc_table_bytes)
        .context("new PE section size overflow")?;

    let new_vsize = u32::try_from(payload_len).context("new PE section exceeds u32")?;
    let new_raw_size = align_up_u32(new_vsize, info.file_alignment)
        .context("new PE section raw size overflow")?;
    let _ = new_raw_ptr
        .checked_add(new_raw_size)
        .context("new PE section end exceeds 4 GiB")?;
    let new_size_of_image = align_up_u32(
        new_vaddr
            .checked_add(new_vsize)
            .context("SizeOfImage overflow")?,
        info.section_alignment,
    )
    .context("aligned SizeOfImage overflow")?;
    let new_num_sections = info
        .num_sections
        .checked_add(1)
        .context("PE NumberOfSections overflow")?;

    let ilt_rva = new_vaddr
        .checked_add(ilt_off as u32)
        .context("ILT RVA overflow")?;
    let iat_rva = new_vaddr
        .checked_add(iat_off as u32)
        .context("IAT RVA overflow")?;
    let dll_name_rva = new_vaddr
        .checked_add(dll_name_off as u32)
        .context("DLL name RVA overflow")?;
    let hint_name_rva = new_vaddr
        .checked_add(hint_name_off as u32)
        .context("Hint/Name RVA overflow")?;
    let desc_table_rva = new_vaddr
        .checked_add(desc_table_off as u32)
        .context("Import table RVA overflow")?;

    let mut payload = vec![0u8; new_raw_size as usize];
    payload[0..8].copy_from_slice(&PE_META_MAGIC);
    wr_u32(&mut payload, 8, orig_import_rva);
    wr_u32(&mut payload, 12, orig_import_size);
    wr_u32(&mut payload, 16, orig_bound_rva);
    wr_u32(&mut payload, 20, orig_bound_size);
    wr_u32(&mut payload, 24, orig_sec_off);
    wr_u32(&mut payload, 28, orig_sec_size);
    wr_u32(&mut payload, 32, info.size_of_image);
    wr_u32(&mut payload, 36, info.checksum);
    wr_u64(&mut payload, 40, orig_file_len);
    wr_u64(&mut payload, 48, dep_flags_file_off);
    wr_u16(&mut payload, 56, orig_dep_flags);

    wr_u64(&mut payload, ilt_off, u64::from(hint_name_rva));
    wr_u64(&mut payload, iat_off, u64::from(hint_name_rva));
    payload[dll_name_off..dll_name_off + dll_name.len()].copy_from_slice(dll_name.as_bytes());
    wr_u16(&mut payload, hint_name_off, 0);
    payload[hint_name_off + 2..hint_name_off + 2 + func_name.len()]
        .copy_from_slice(func_name.as_bytes());

    let mut cur = desc_table_off;
    for d in &existing_descs {
        payload[cur..cur + 20].copy_from_slice(d);
        cur += 20;
    }
    wr_u32(&mut payload, cur, ilt_rva);
    wr_u32(&mut payload, cur + 4, 0);
    wr_u32(&mut payload, cur + 8, 0);
    wr_u32(&mut payload, cur + 12, dll_name_rva);
    wr_u32(&mut payload, cur + 16, iat_rva);
    // Final 20-byte null terminator is already zeroed.

    // Populate the new `.phnc` section header and updated PE directories in `hdr`.
    hdr[new_sect_hdr_off..new_sect_hdr_off + 8].copy_from_slice(&PE_SECTION_NAME);
    wr_u32(&mut hdr, new_sect_hdr_off + 8, new_vsize);
    wr_u32(&mut hdr, new_sect_hdr_off + 12, new_vaddr);
    wr_u32(&mut hdr, new_sect_hdr_off + 16, new_raw_size);
    wr_u32(&mut hdr, new_sect_hdr_off + 20, new_raw_ptr);
    wr_u32(&mut hdr, new_sect_hdr_off + 36, PE_SCN_RW_DATA);

    wr_u16(&mut hdr, info.coff + 2, new_num_sections);
    wr_u32(&mut hdr, info.opt + 56, new_size_of_image);
    info.set_data_dir(
        &mut hdr,
        PE_DIR_IMPORT,
        desc_table_rva,
        desc_table_bytes as u32,
    );
    info.set_data_dir(&mut hdr, PE_DIR_SECURITY, 0, 0);
    info.set_data_dir(&mut hdr, PE_DIR_BOUND_IMPORT, 0, 0);

    // 1. Append alignment padding and `.phnc` section at EOF.
    let pad_len = usize::try_from(new_raw_ptr_u64 - orig_file_len).context("padding overflow")?;
    stream.seek(SeekFrom::Start(orig_file_len))?;
    if pad_len > 0 {
        stream.write_all(&vec![0u8; pad_len])?;
    }
    stream.write_all(&payload)?;

    // 2. Commit updated PE header bytes only (`0..SizeOfHeaders`, never touching section data).
    let hdr_write_len = (info.size_of_headers as usize).min(hdr.len());
    stream.seek(SeekFrom::Start(0))?;
    stream.write_all(&hdr[..hdr_write_len])?;

    // 3. Patch `DependentLoadFlags` if LoadConfig restricted search strictly to System32.
    if dep_flags_file_off != 0 {
        stream.seek(SeekFrom::Start(dep_flags_file_off))?;
        stream.write_all(&new_dep_flags.to_le_bytes())?;
    }

    // 4. Recompute PE checksum when the original binary carried a non-zero checksum.
    if info.checksum != 0 {
        let new_checksum = stream_pe_checksum(stream, info.checksum_off)?;
        stream.seek(SeekFrom::Start(info.checksum_off as u64))?;
        stream.write_all(&new_checksum.to_le_bytes())?;
    }
    stream.flush()?;
    Ok(true)
}

fn pe_remove_import_stream<S: PeStream>(stream: &mut S) -> Result<bool> {
    let (mut hdr, cur_file_len) = read_stream_prefix(stream)?;
    let info = PeHeaderInfo::parse(&hdr)?;

    let Some(idx) = info.sections.iter().position(|s| s.name == PE_SECTION_NAME) else {
        return Ok(false);
    };
    if idx + 1 != info.sections.len() {
        bail!("cannot safely unpatch PE: .phnc is not the final section");
    }

    let sec = info.sections[idx];
    let meta_off = u64::from(sec.raw_ptr);
    if sec.raw_size < PE_META_SIZE as u32
        || meta_off
            .checked_add(PE_META_SIZE as u64)
            .is_none_or(|end| end > cur_file_len)
    {
        bail!("corrupted .phnc PE section metadata");
    }

    let mut meta = [0u8; PE_META_SIZE];
    stream.seek(SeekFrom::Start(meta_off))?;
    stream.read_exact(&mut meta)?;
    if meta[0..8] != PE_META_MAGIC {
        bail!("unexpected .phnc PE metadata magic");
    }

    let orig_import_rva = rd_u32(&meta, 8).unwrap_or(0);
    let orig_import_size = rd_u32(&meta, 12).unwrap_or(0);
    let orig_bound_rva = rd_u32(&meta, 16).unwrap_or(0);
    let orig_bound_size = rd_u32(&meta, 20).unwrap_or(0);
    let orig_sec_off = rd_u32(&meta, 24).unwrap_or(0);
    let orig_sec_size = rd_u32(&meta, 28).unwrap_or(0);
    let orig_size_of_image = rd_u32(&meta, 32).unwrap_or(0);
    let orig_checksum = rd_u32(&meta, 36).unwrap_or(0);
    let orig_file_len = rd_u64(&meta, 40).unwrap_or(0);
    let dep_flags_file_off = rd_u64(&meta, 48).unwrap_or(0);
    let orig_dep_flags = rd_u16(&meta, 56).unwrap_or(0);

    if orig_file_len == 0 || orig_file_len > meta_off || orig_file_len > cur_file_len {
        bail!("invalid original PE length {orig_file_len} in .phnc metadata");
    }

    let sect_hdr_off = info.sect_table_off + idx * 40;
    hdr[sect_hdr_off..sect_hdr_off + 40].fill(0);
    wr_u16(&mut hdr, info.coff + 2, info.num_sections - 1);
    wr_u32(&mut hdr, info.opt + 56, orig_size_of_image);
    wr_u32(&mut hdr, info.checksum_off, orig_checksum);
    info.set_data_dir(&mut hdr, PE_DIR_IMPORT, orig_import_rva, orig_import_size);
    info.set_data_dir(&mut hdr, PE_DIR_SECURITY, orig_sec_off, orig_sec_size);
    info.set_data_dir(
        &mut hdr,
        PE_DIR_BOUND_IMPORT,
        orig_bound_rva,
        orig_bound_size,
    );

    if dep_flags_file_off != 0
        && dep_flags_file_off
            .checked_add(2)
            .is_none_or(|end| end > orig_file_len)
    {
        bail!("invalid DependentLoadFlags restore offset in .phnc metadata");
    }

    let hdr_write_len = (info.size_of_headers as usize).min(hdr.len());
    stream.seek(SeekFrom::Start(0))?;
    stream.write_all(&hdr[..hdr_write_len])?;

    if dep_flags_file_off != 0 {
        stream.seek(SeekFrom::Start(dep_flags_file_off))?;
        stream.write_all(&orig_dep_flags.to_le_bytes())?;
    }

    stream.set_stream_len(orig_file_len)?;
    stream.flush()?;
    Ok(true)
}

/// Injects `dll_name!func_name` into an in-memory PE32+ executable buffer via a reversible `.phnc`
/// section. Idempotent if already patched.
pub fn pe_inject_import_dll(
    bytes: &mut Vec<u8>,
    dll_name: &str,
    func_name: &str,
) -> Result<bool> {
    let mut cursor = io::Cursor::new(bytes);
    pe_inject_import_stream(&mut cursor, dll_name, func_name)
}

/// Cleanly reverses [`pe_inject_import_dll`], restoring the PE32+ buffer bit-for-bit.
pub fn pe_remove_import_dll(bytes: &mut Vec<u8>) -> Result<bool> {
    let mut cursor = io::Cursor::new(bytes);
    pe_remove_import_stream(&mut cursor)
}

/// Streams a reversible `.phnc` PE32+ import injection directly onto a file on disk without
/// loading the entire executable into RAM.
pub fn pe_inject_import_file(
    file: &mut fs::File,
    dll_name: &str,
    func_name: &str,
) -> Result<bool> {
    let injected = pe_inject_import_stream(file, dll_name, func_name)?;
    if injected {
        file.sync_all()?;
    }
    Ok(injected)
}

/// Reverses [`pe_inject_import_file`] directly on disk, restoring the executable bit-for-bit.
pub fn pe_remove_import_file(file: &mut fs::File) -> Result<bool> {
    let removed = pe_remove_import_stream(file)?;
    if removed {
        file.sync_all()?;
    }
    Ok(removed)
}
