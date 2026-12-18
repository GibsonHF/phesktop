//! In-memory and on-disk reversible Krisp patch application and restoration.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{bail, Context, Result};

use super::{locate_krisp_patch_plan, KrispPatchOutcome, KrispVerdictState};

/// Patches the Krisp `host_check` gate in an in-memory `libdiscord_media_core` buffer.
/// Strictly idempotent.
pub fn media_core_patch_krisp_bytes(bytes: &mut [u8]) -> Result<KrispPatchOutcome> {
    let Some(plan) = locate_krisp_patch_plan(bytes)? else {
        return Ok(KrispPatchOutcome::NotApplicable);
    };
    if plan.state == KrispVerdictState::PatchedSigned {
        return Ok(KrispPatchOutcome::AlreadyInState);
    }
    for edit in &plan.edits {
        let end = edit
            .file_offset
            .checked_add(edit.len)
            .context("Krisp patch end overflow")?;
        let slot = bytes
            .get(edit.file_offset..end)
            .context("Krisp patch offset out of bounds")?;
        if slot != edit.stock_slice() {
            bail!("unexpected bytes at Krisp site {:#x}", edit.file_offset);
        }
    }
    for edit in &plan.edits {
        let end = edit.file_offset + edit.len;
        bytes[edit.file_offset..end].copy_from_slice(edit.patch_slice());
    }
    Ok(KrispPatchOutcome::Modified)
}

/// Reverses [`media_core_patch_krisp_bytes`], restoring the stock bytes bit-for-bit.
pub fn media_core_unpatch_krisp_bytes(bytes: &mut [u8]) -> Result<KrispPatchOutcome> {
    let Some(plan) = locate_krisp_patch_plan(bytes)? else {
        return Ok(KrispPatchOutcome::NotApplicable);
    };
    if plan.state == KrispVerdictState::StockUnsigned {
        return Ok(KrispPatchOutcome::AlreadyInState);
    }
    for edit in &plan.edits {
        let end = edit
            .file_offset
            .checked_add(edit.len)
            .context("Krisp unpatch end overflow")?;
        let slot = bytes
            .get(edit.file_offset..end)
            .context("Krisp unpatch offset out of bounds")?;
        if slot != edit.patch_slice() {
            bail!(
                "unexpected patched bytes at Krisp site {:#x}",
                edit.file_offset
            );
        }
    }
    for edit in &plan.edits {
        let end = edit.file_offset + edit.len;
        bytes[edit.file_offset..end].copy_from_slice(edit.stock_slice());
    }
    Ok(KrispPatchOutcome::Modified)
}

fn apply_media_core_krisp_file(path: &Path, enable_patch: bool) -> Result<KrispPatchOutcome> {
    let bytes =
        fs::read(path).with_context(|| format!("failed to read media core {}", path.display()))?;
    let Some(plan) = locate_krisp_patch_plan(&bytes)? else {
        return Ok(KrispPatchOutcome::NotApplicable);
    };
    if enable_patch && plan.state == KrispVerdictState::PatchedSigned {
        return Ok(KrispPatchOutcome::AlreadyInState);
    }
    if !enable_patch && plan.state == KrispVerdictState::StockUnsigned {
        return Ok(KrispPatchOutcome::AlreadyInState);
    }

    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| {
            format!(
                "failed to open {} for Krisp update (close Discord Phoenix first)",
                path.display()
            )
        })?;
    for edit in &plan.edits {
        let expected = if enable_patch {
            edit.stock_slice()
        } else {
            edit.patch_slice()
        };
        let mut current = [0u8; 4];
        file.seek(SeekFrom::Start(edit.file_offset as u64))?;
        file.read_exact(&mut current[..edit.len])?;
        if &current[..edit.len] != expected {
            bail!(
                "media core changed on disk at {:#x} before Krisp patch could be written",
                edit.file_offset
            );
        }
    }
    for edit in &plan.edits {
        let replacement = if enable_patch {
            edit.patch_slice()
        } else {
            edit.stock_slice()
        };
        file.seek(SeekFrom::Start(edit.file_offset as u64))?;
        file.write_all(replacement)?;
    }
    file.sync_all()?;
    Ok(KrispPatchOutcome::Modified)
}

/// Enables Krisp on a patched Phoenix install by updating `libdiscord_media_core` in place.
pub fn patch_media_core_krisp_file(path: &Path) -> Result<KrispPatchOutcome> {
    apply_media_core_krisp_file(path, true)
}

/// Restores `libdiscord_media_core` on disk bit-for-bit to its stock Krisp `host_check` bytes.
pub fn unpatch_media_core_krisp_file(path: &Path) -> Result<KrispPatchOutcome> {
    apply_media_core_krisp_file(path, false)
}
