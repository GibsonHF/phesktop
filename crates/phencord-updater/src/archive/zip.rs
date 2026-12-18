//! Pure-safe minimal ZIP Central Directory extractor supporting Store (method 0) and
//! Deflate (method 8) with CRC-32 verification, Data Descriptor (bit 3) support, and
//! strict Zip-Slip / symlink / decompression-bomb protection.

use std::io::Read as _;

use anyhow::{bail, Context, Result};
use flate2::read::DeflateDecoder;

use super::{
    classify_payload_entry, finalize_extracted, normalize_entry_path, ArchiveTarget, EntryRole,
    ExtractedUpdate, MAX_ARCHIVE_ENTRIES, MAX_LAUNCHER_BYTES, MAX_LOADER_BYTES,
};

const EOCD_SIG: u32 = 0x0605_4b50;
const CD_SIG: u32 = 0x0201_4b50;
const LFH_SIG: u32 = 0x0403_4b50;
const METHOD_STORE: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16> {
    let end = off.checked_add(2).context("zip u16 offset overflow")?;
    let slice = buf.get(off..end).context("zip truncated reading u16")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32> {
    let end = off.checked_add(4).context("zip u32 offset overflow")?;
    let slice = buf.get(off..end).context("zip truncated reading u32")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

struct Eocd {
    entry_count: usize,
    cd_size: usize,
    cd_offset: usize,
}

fn find_eocd(bytes: &[u8]) -> Result<Eocd> {
    if bytes.len() < 22 {
        bail!("zip archive too small ({} bytes)", bytes.len());
    }
    let min_pos = bytes.len().saturating_sub(22 + 65_535);
    let max_pos = bytes.len() - 22;
    let mut pos = max_pos;
    loop {
        if read_u32_le(bytes, pos)? == EOCD_SIG {
            let comment_len = read_u16_le(bytes, pos + 20)? as usize;
            if pos + 22 + comment_len == bytes.len() {
                let disk_no = read_u16_le(bytes, pos + 4)?;
                let cd_disk = read_u16_le(bytes, pos + 6)?;
                if disk_no != 0 || cd_disk != 0 {
                    bail!("multi-disk zip archives are not supported");
                }
                let entries_disk = read_u16_le(bytes, pos + 8)?;
                let entries_total = read_u16_le(bytes, pos + 10)?;
                let cd_size = read_u32_le(bytes, pos + 12)?;
                let cd_offset = read_u32_le(bytes, pos + 16)?;
                if entries_total == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
                    bail!("ZIP64 archives are not supported for release packages");
                }
                if entries_disk != entries_total {
                    bail!("inconsistent zip entry counts ({entries_disk} != {entries_total})");
                }
                let cd_offset = cd_offset as usize;
                let cd_size = cd_size as usize;
                let cd_end = cd_offset
                    .checked_add(cd_size)
                    .context("zip central directory overflow")?;
                if cd_end > pos {
                    bail!("zip central directory extends past EOCD");
                }
                return Ok(Eocd {
                    entry_count: entries_total as usize,
                    cd_size,
                    cd_offset,
                });
            }
        }
        if pos == min_pos {
            break;
        }
        pos -= 1;
    }
    bail!("zip End of Central Directory record not found")
}

fn check_unix_mode_not_special(version_made_by: u16, external_attrs: u32, raw_name: &str) -> Result<()> {
    let host_os = version_made_by >> 8;
    // Host OS 3 (Unix) and 19 (macOS/OSX) store POSIX file type in the upper 16 bits.
    if matches!(host_os, 3 | 19) {
        let mode = (external_attrs >> 16) & 0o170_000;
        if mode != 0 && mode != 0o100_000 && mode != 0o040_000 {
            bail!("disallowed special/symlink zip entry mode {mode:#o} at {raw_name:?}");
        }
    }
    Ok(())
}

struct ZipEntryMeta {
    lfh_offset: usize,
    method: u16,
    comp_size: usize,
    uncomp_size: usize,
    crc32: u32,
}

fn decompress_zip_entry(
    bytes: &[u8],
    meta: &ZipEntryMeta,
    cap: usize,
    label: &str,
) -> Result<Vec<u8>> {
    if meta.uncomp_size > cap {
        bail!("{label} exceeds {cap} byte safety limit ({} bytes)", meta.uncomp_size);
    }
    if read_u32_le(bytes, meta.lfh_offset)? != LFH_SIG {
        bail!("invalid zip local file header signature at {:#x}", meta.lfh_offset);
    }
    let lfh_name_len = read_u16_le(bytes, meta.lfh_offset + 26)? as usize;
    let lfh_extra_len = read_u16_le(bytes, meta.lfh_offset + 28)? as usize;
    let data_start = meta
        .lfh_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(lfh_name_len))
        .and_then(|v| v.checked_add(lfh_extra_len))
        .context("zip local header offset overflow")?;
    let data_end = data_start
        .checked_add(meta.comp_size)
        .context("zip payload range overflow")?;
    let comp_slice = bytes
        .get(data_start..data_end)
        .context("zip compressed entry payload out of bounds")?;

    let out = match meta.method {
        METHOD_STORE => {
            if meta.comp_size != meta.uncomp_size {
                bail!(
                    "zip Store entry size mismatch ({} != {})",
                    meta.comp_size,
                    meta.uncomp_size
                );
            }
            comp_slice.to_vec()
        }
        METHOD_DEFLATE => {
            let mut decoded = Vec::with_capacity(meta.uncomp_size.min(1024 * 1024));
            DeflateDecoder::new(comp_slice)
                .take((cap as u64).saturating_add(1))
                .read_to_end(&mut decoded)
                .with_context(|| format!("failed to inflate {label} from zip archive"))?;
            if decoded.len() > cap {
                bail!("{label} decompressed payload exceeded {cap} byte safety limit");
            }
            if decoded.len() != meta.uncomp_size {
                bail!(
                    "{label} inflated size mismatch: expected {}, got {}",
                    meta.uncomp_size,
                    decoded.len()
                );
            }
            decoded
        }
        other => bail!("unsupported zip compression method {other} for {label}"),
    };

    let actual_crc = crc32fast::hash(&out);
    if actual_crc != meta.crc32 {
        bail!(
            "{label} zip CRC-32 mismatch: expected {:#010x}, got {actual_crc:#010x}",
            meta.crc32
        );
    }
    Ok(out)
}

pub(super) fn extract_zip(bytes: &[u8], target: ArchiveTarget) -> Result<ExtractedUpdate> {
    let eocd = find_eocd(bytes)?;
    if eocd.entry_count > MAX_ARCHIVE_ENTRIES {
        bail!(
            "zip archive exceeds maximum entry count ({} > {MAX_ARCHIVE_ENTRIES})",
            eocd.entry_count
        );
    }

    let cd_end = eocd.cd_offset + eocd.cd_size;
    let mut cursor = eocd.cd_offset;
    let mut loader_bytes: Option<Vec<u8>> = None;
    let mut launcher_bytes: Option<Vec<u8>> = None;

    for _ in 0..eocd.entry_count {
        if cursor + 46 > cd_end {
            bail!("zip central directory truncated before expected entry count");
        }
        if read_u32_le(bytes, cursor)? != CD_SIG {
            bail!("invalid zip central directory signature at {cursor:#x}");
        }
        let version_made_by = read_u16_le(bytes, cursor + 4)?;
        let flags = read_u16_le(bytes, cursor + 8)?;
        let method = read_u16_le(bytes, cursor + 10)?;
        let crc32 = read_u32_le(bytes, cursor + 16)?;
        let comp_size = read_u32_le(bytes, cursor + 20)? as usize;
        let uncomp_size = read_u32_le(bytes, cursor + 24)? as usize;
        let name_len = read_u16_le(bytes, cursor + 28)? as usize;
        let extra_len = read_u16_le(bytes, cursor + 30)? as usize;
        let comment_len = read_u16_le(bytes, cursor + 32)? as usize;
        let external_attrs = read_u32_le(bytes, cursor + 38)?;
        let lfh_offset = read_u32_le(bytes, cursor + 42)? as usize;

        let name_start = cursor + 46;
        let name_end = name_start
            .checked_add(name_len)
            .context("zip filename length overflow")?;
        let next_cursor = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .context("zip central directory entry length overflow")?;
        if next_cursor > cd_end {
            bail!("zip central directory entry extends past central directory end");
        }

        let raw_name = std::str::from_utf8(&bytes[name_start..name_end])
            .context("zip entry filename is not valid UTF-8")?;
        if (flags & 0x0001) != 0 {
            bail!("encrypted zip entry is not supported: {raw_name:?}");
        }
        check_unix_mode_not_special(version_made_by, external_attrs, raw_name)?;
        let segments = normalize_entry_path(raw_name, true)?;
        let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');

        cursor = next_cursor;
        if is_dir {
            continue;
        }
        if lfh_offset >= eocd.cd_offset {
            bail!("zip local header offset out of bounds for {raw_name:?}");
        }

        let meta = ZipEntryMeta {
            lfh_offset,
            method,
            comp_size,
            uncomp_size,
            crc32,
        };
        match classify_payload_entry(&segments, target)? {
            EntryRole::Ignore => {}
            EntryRole::Loader => {
                if loader_bytes.is_some() {
                    bail!("duplicate loader entry in zip archive: {raw_name:?}");
                }
                loader_bytes = Some(decompress_zip_entry(bytes, &meta, MAX_LOADER_BYTES, "loader")?);
            }
            EntryRole::Launcher => {
                if launcher_bytes.is_some() {
                    bail!("duplicate launcher entry in zip archive: {raw_name:?}");
                }
                launcher_bytes = Some(decompress_zip_entry(
                    bytes,
                    &meta,
                    MAX_LAUNCHER_BYTES,
                    "launcher",
                )?);
            }
        }
    }

    finalize_extracted(loader_bytes, launcher_bytes, target)
}
