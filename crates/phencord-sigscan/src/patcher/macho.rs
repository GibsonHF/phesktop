//! Mach-O 64 `LC_LOAD_DYLIB` header patcher and macOS bundle install/uninstall routines.

#[cfg(target_os = "macos")]
use std::fs;
#[cfg(target_os = "macos")]
use std::io::{Seek, SeekFrom, Write};
#[cfg(target_os = "macos")]
use std::path::Path;

use anyhow::{bail, Context, Result};

#[cfg(target_os = "macos")]
use super::{
    patch_media_core_krisp_file, read_header_prefix, resolve_media_core,
    unpatch_media_core_krisp_file, KrispPatchOutcome, MACOS_DYLIB_LOAD_PATH,
};
use super::{rd_u32, wr_u32};

pub(super) const MH_MAGIC_64: u32 = 0xfeed_facf;
const LC_LOAD_DYLIB: u32 = 0x0c;
pub(super) const LC_SEGMENT_64: u32 = 0x19;

/// Inspects a Mach-O 64 binary buffer to check whether `LC_LOAD_DYLIB` for `dylib_path` is present.
pub fn macho_has_load_dylib(bytes: &[u8], dylib_path: &str) -> bool {
    let Some(magic) = rd_u32(bytes, 0) else {
        return false;
    };
    if magic != MH_MAGIC_64 {
        return false;
    }
    let Some(ncmds) = rd_u32(bytes, 16) else {
        return false;
    };
    let mut off = 32usize;
    for _ in 0..ncmds {
        let (Some(cmd), Some(cmdsize)) = (
            rd_u32(bytes, off),
            off.checked_add(4).and_then(|o| rd_u32(bytes, o)),
        ) else {
            break;
        };
        let cmdsize = cmdsize as usize;
        let Some(cmd_end) = off.checked_add(cmdsize) else {
            break;
        };
        if cmdsize < 8 || cmd_end > bytes.len() {
            break;
        }
        if cmd == LC_LOAD_DYLIB && cmdsize >= 24 {
            let name_off = rd_u32(bytes, off + 8).unwrap_or(24) as usize;
            if name_off < cmdsize {
                if let Some(name_start) = off.checked_add(name_off) {
                    let raw = &bytes[name_start..cmd_end];
                    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                    if &raw[..end] == dylib_path.as_bytes() {
                        return true;
                    }
                }
            }
        }
        off = cmd_end;
    }
    false
}

/// Appends an `LC_LOAD_DYLIB` command for `dylib_path` into the free zero padding after
/// existing load commands in a Mach-O 64 executable. Idempotent if already present.
pub fn macho_inject_load_dylib(bytes: &mut [u8], dylib_path: &str) -> Result<bool> {
    if macho_has_load_dylib(bytes, dylib_path) {
        return Ok(false);
    }
    let magic = rd_u32(bytes, 0).context("truncated mach_header_64")?;
    if magic != MH_MAGIC_64 {
        bail!("expected 64-bit Mach-O executable (magic {magic:#x})");
    }
    let ncmds = rd_u32(bytes, 16).context("missing ncmds")?;
    let sizeofcmds = rd_u32(bytes, 20).context("missing sizeofcmds")? as usize;
    let insert_at = 32usize
        .checked_add(sizeofcmds)
        .context("sizeofcmds overflow")?;
    if insert_at > bytes.len() {
        bail!("sizeofcmds out of bounds");
    }

    // Determine earliest non-zero file offset of any section in __TEXT to verify free header space.
    let mut min_sect_off = usize::MAX;
    let mut off = 32usize;
    for _ in 0..ncmds {
        let cmd = rd_u32(bytes, off).context("truncated load command")?;
        let cmdsize = rd_u32(bytes, off.checked_add(4).context("cmdsize overflow")?)
            .context("truncated cmdsize")? as usize;
        let cmd_end = off
            .checked_add(cmdsize)
            .context("load command offset overflow")?;
        if cmdsize < 8 || cmd_end > bytes.len() || cmd_end > insert_at {
            bail!("malformed Mach-O load command at {off:#x}");
        }
        if cmd == LC_SEGMENT_64 {
            if cmdsize < 72 {
                bail!("malformed LC_SEGMENT_64 (cmdsize {cmdsize} < 72) at {off:#x}");
            }
            let seg = &bytes[off + 8..off + 24];
            let seg_end = seg.iter().position(|&c| c == 0).unwrap_or(seg.len());
            if &seg[..seg_end] == b"__TEXT" {
                let nsects = rd_u32(bytes, off + 64).unwrap_or(0) as usize;
                let mut soff = off + 72;
                for _ in 0..nsects {
                    let Some(next_soff) = soff.checked_add(80) else {
                        break;
                    };
                    if next_soff > cmd_end {
                        break;
                    }
                    let s_off = rd_u32(bytes, soff + 48).unwrap_or(0) as usize;
                    if s_off > 0 && s_off < min_sect_off {
                        min_sect_off = s_off;
                    }
                    soff = next_soff;
                }
            }
        }
        off = cmd_end;
    }

    let name_bytes = dylib_path.as_bytes();
    // dylib_command header is 24 bytes; align total cmdsize to 8 bytes including NUL terminator.
    let raw_size = 24usize
        .checked_add(name_bytes.len())
        .and_then(|v| v.checked_add(1))
        .context("dylib path too long")?;
    let cmdsize = (raw_size.checked_add(7).context("cmdsize align overflow")?) & !7;
    let insert_end = insert_at
        .checked_add(cmdsize)
        .context("insert_end overflow")?;

    if insert_end > min_sect_off || insert_end > bytes.len() {
        bail!(
            "insufficient Mach-O header padding (need {cmdsize} bytes, available {})",
            min_sect_off.saturating_sub(insert_at)
        );
    }
    if bytes[insert_at..insert_end].iter().any(|&b| b != 0) {
        bail!("non-zero bytes found in Mach-O header padding at {insert_at:#x}");
    }

    let new_ncmds = ncmds.checked_add(1).context("ncmds overflow")?;
    let new_sizeofcmds = u32::try_from(
        sizeofcmds
            .checked_add(cmdsize)
            .context("sizeofcmds overflow")?,
    )
    .context("sizeofcmds exceeds u32")?;

    // Write `struct dylib_command`.
    wr_u32(bytes, insert_at, LC_LOAD_DYLIB);
    wr_u32(
        bytes,
        insert_at + 4,
        u32::try_from(cmdsize).context("cmdsize exceeds u32")?,
    );
    wr_u32(bytes, insert_at + 8, 24); // dylib.name.offset
    wr_u32(bytes, insert_at + 12, 2); // timestamp
    wr_u32(bytes, insert_at + 16, 0x0001_0000); // current_version 1.0.0
    wr_u32(bytes, insert_at + 20, 0x0001_0000); // compatibility_version 1.0.0
    bytes[insert_at + 24..insert_at + 24 + name_bytes.len()].copy_from_slice(name_bytes);
    bytes[insert_at + 24 + name_bytes.len()..insert_end].fill(0);

    wr_u32(bytes, 16, new_ncmds);
    wr_u32(bytes, 20, new_sizeofcmds);
    Ok(true)
}

/// Removes an injected `LC_LOAD_DYLIB` command matching `dylib_path` from a Mach-O 64 binary,
/// compacting subsequent load commands and zero-filling the reclaimed tail padding.
pub fn macho_remove_load_dylib(bytes: &mut [u8], dylib_path: &str) -> Result<bool> {
    let magic = rd_u32(bytes, 0).context("truncated mach_header_64")?;
    if magic != MH_MAGIC_64 {
        bail!("expected 64-bit Mach-O executable");
    }
    let ncmds = rd_u32(bytes, 16).context("missing ncmds")?;
    let sizeofcmds = rd_u32(bytes, 20).context("missing sizeofcmds")? as usize;
    let end_of_cmds = 32usize
        .checked_add(sizeofcmds)
        .context("sizeofcmds overflow")?;
    if end_of_cmds > bytes.len() {
        bail!("sizeofcmds out of bounds");
    }

    let mut off = 32usize;
    for _ in 0..ncmds {
        let cmd = rd_u32(bytes, off).context("truncated load command")?;
        let cmdsize = rd_u32(bytes, off.checked_add(4).context("cmdsize overflow")?)
            .context("truncated cmdsize")? as usize;
        let cmd_end = off
            .checked_add(cmdsize)
            .context("load command offset overflow")?;
        if cmdsize < 8 || cmd_end > end_of_cmds || cmd_end > bytes.len() {
            bail!("malformed Mach-O load command at {off:#x}");
        }
        if cmd == LC_SEGMENT_64 && cmdsize < 72 {
            bail!("malformed LC_SEGMENT_64 (cmdsize {cmdsize} < 72) at {off:#x}");
        }
        if cmd == LC_LOAD_DYLIB && cmdsize >= 24 {
            let name_off = rd_u32(bytes, off + 8).unwrap_or(24) as usize;
            if name_off < cmdsize {
                if let Some(name_start) = off.checked_add(name_off) {
                    let raw = &bytes[name_start..cmd_end];
                    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                    if &raw[..end] == dylib_path.as_bytes() {
                        // Shift trailing load commands down and zero the reclaimed bytes.
                        bytes.copy_within(cmd_end..end_of_cmds, off);
                        bytes[end_of_cmds - cmdsize..end_of_cmds].fill(0);
                        wr_u32(bytes, 16, ncmds - 1);
                        wr_u32(bytes, 20, (sizeofcmds - cmdsize) as u32);
                        return Ok(true);
                    }
                }
            }
        }
        off = cmd_end;
    }

    Ok(false)
}

#[cfg(target_os = "macos")]
pub(super) fn is_patched(exe: &Path) -> bool {
    let dylib_ok = exe
        .parent()
        .is_some_and(|d| d.join("libphencord.dylib").is_file());
    if !dylib_ok {
        return false;
    }
    // Only read the first 64 KiB (covers the Mach-O header and all load commands).
    if let Ok(mut f) = fs::File::open(exe) {
        if let Ok(buf) = read_header_prefix(&mut f) {
            return macho_has_load_dylib(&buf, MACOS_DYLIB_LOAD_PATH);
        }
    }
    false
}

#[cfg(target_os = "macos")]
pub(super) fn patch_install(
    app_path: &Path,
    exe: &Path,
    exe_dir: &Path,
    loader_lib: &Path,
) -> Result<String> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let dst_dylib = exe_dir.join("libphencord.dylib");
    let tmp_dylib = exe_dir.join("libphencord.dylib.tmp");
    fs::copy(loader_lib, &tmp_dylib).with_context(|| {
        format!(
            "failed to copy {} to {}",
            loader_lib.display(),
            tmp_dylib.display()
        )
    })?;
    fs::set_permissions(&tmp_dylib, fs::Permissions::from_mode(0o755))?;
    fs::rename(&tmp_dylib, &dst_dylib)
        .with_context(|| format!("failed to replace {}", dst_dylib.display()))?;

    // Patch only the first 64 KiB header in place (avoiding copying 340 MiB into RAM).
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(exe)
        .with_context(|| format!("missing write permission for {}", exe.display()))?;
    let mut hdr = read_header_prefix(&mut file)?;

    let injected = macho_inject_load_dylib(&mut hdr, MACOS_DYLIB_LOAD_PATH)?;
    if injected {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&hdr)?;
        file.sync_all()?;
    }
    drop(file);

    let krisp_note = match resolve_media_core(exe) {
        Some(media_core) => match patch_media_core_krisp_file(&media_core) {
            Ok(KrispPatchOutcome::Modified | KrispPatchOutcome::AlreadyInState) => {
                " + Krisp".to_owned()
            }
            Ok(KrispPatchOutcome::NotApplicable) => String::new(),
            Err(e) => format!(" (Krisp skipped: {e})"),
        },
        None => String::new(),
    };

    // Re-sign ad-hoc WITHOUT Hardened Runtime so macOS loads `@executable_path/libphencord.dylib`.
    let bundle =
        if app_path.is_dir() && app_path.extension().and_then(|e| e.to_str()) == Some("app") {
            app_path.to_path_buf()
        } else {
            exe.to_path_buf()
        };
    let status = Command::new("/usr/bin/codesign")
        .args(["--force", "--deep", "--sign", "-", "--"])
        .arg(&bundle)
        .status()
        .context("failed to execute /usr/bin/codesign")?;
    if !status.success() {
        bail!("codesign failed with status ({status})");
    }
    Ok(format!(
        "Patched {} (LC_LOAD_DYLIB{krisp_note} + ad-hoc codesign). You can now launch Discord directly.",
        bundle.display()
    ))
}

#[cfg(target_os = "macos")]
pub(super) fn unpatch_install(app_path: &Path, exe: &Path, exe_dir: &Path) -> Result<String> {
    use std::process::Command;

    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(exe)
        .with_context(|| format!("missing write permission for {}", exe.display()))?;
    let mut hdr = read_header_prefix(&mut file)?;

    let removed = macho_remove_load_dylib(&mut hdr, MACOS_DYLIB_LOAD_PATH)?;
    if removed {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&hdr)?;
        file.sync_all()?;
    }
    drop(file);

    let dst_dylib = exe_dir.join("libphencord.dylib");
    if dst_dylib.exists() {
        let _ = fs::remove_file(&dst_dylib);
    }

    let krisp_restored = match resolve_media_core(exe) {
        Some(media_core) => match unpatch_media_core_krisp_file(&media_core) {
            Ok(KrispPatchOutcome::Modified) => true,
            Ok(KrispPatchOutcome::AlreadyInState | KrispPatchOutcome::NotApplicable) => false,
            Err(e) => {
                eprintln!(
                    "Warning: Krisp restore skipped for {}: {e}",
                    media_core.display()
                );
                false
            }
        },
        None => false,
    };

    let bundle =
        if app_path.is_dir() && app_path.extension().and_then(|e| e.to_str()) == Some("app") {
            app_path.to_path_buf()
        } else {
            exe.to_path_buf()
        };
    if !removed && !krisp_restored {
        return Ok(format!(
            "Phencord was not installed in {} (app signature left untouched).",
            bundle.display()
        ));
    }

    let status = Command::new("/usr/bin/codesign")
        .args(["--force", "--deep", "--sign", "-", "--"])
        .arg(&bundle)
        .status()
        .context("failed to re-sign bundle after uninstall")?;
    if !status.success() {
        bail!("codesign failed after uninstall ({status})");
    }
    Ok(format!(
        "Uninstalled Phencord from {} (removed LC_LOAD_DYLIB and libphencord.dylib).",
        bundle.display()
    ))
}
