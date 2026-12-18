//! Reversible Krisp `host_check` bypass for `libdiscord_media_core.dylib` (macOS) and
//! `discord_media_core.dll` (Windows).
//!
//! Discord Phoenix verifies the host binary's code signature (Apple Developer ID on macOS,
//! Authenticode with pinned Discord Inc. key on Windows) inside `krisp/src/host_check.rs` before
//! loading the bundled Krisp SDK. Because installing Phencord modifies the host binary, that check
//! marks the host unsigned (`4`) and forces noise suppression back to Standard (WebRTC).
//!
//! Primary strategy patches the atomic `0 -> 1` (`NotStarted -> Pending`) compare-and-swap in
//! `start_host_check` to transition straight to `2` (`Signed`) and branch to the compiler's own
//! already-started fast path (cleanly dropping the check payload, spawning zero background threads,
//! and avoiding startup `HostCheckPending` races). A fallback strategy patches the `4 -> 2` return
//! value in `log_and_classify_verdict` if the CAS pattern changes. Both strategies are strictly
//! idempotent and bit-for-bit reversible on uninstall.

mod apply;
mod arm64;
#[cfg(test)]
mod tests;
mod x64;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::image::{Arch, BinaryImage};

pub use apply::{
    media_core_patch_krisp_bytes, media_core_unpatch_krisp_bytes, patch_media_core_krisp_file,
    unpatch_media_core_krisp_file,
};

const KRISP_HOST_CHECK_THREAD_STR: &[u8] = b"krisp-host-check";
const KRISP_HOST_NOT_VERIFIED_STR: &[u8] = b"krisp: host not verified as signed by Discord";
const KRISP_HOST_SIGNED_STR: &[u8] = b"krisp: host is signed by Discord";
const KRISP_STATE_PENDING: u8 = 1;
const KRISP_STATE_SIGNED: u8 = 2;
const KRISP_STATE_UNSIGNED: u8 = 4;
const KRISP_SCAN_WINDOW_BYTES: u64 = 512;

/// Current state of the Krisp `host_check` gate inside `libdiscord_media_core`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KrispVerdictState {
    /// Stock binary: rejects unsigned/patched host binaries (`Unsigned`).
    StockUnsigned,
    /// Patched binary: reports `Signed` (`2`) so Krisp initializes normally.
    PatchedSigned,
}

/// Result of attempting to patch or restore Krisp `host_check` in `libdiscord_media_core`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KrispPatchOutcome {
    /// Bytes were modified on disk or in memory.
    Modified,
    /// Already in the requested state (idempotent no-op).
    AlreadyInState,
    /// This media core binary does not contain the Krisp host signature check.
    NotApplicable,
}

/// Single in-file byte edit inside `libdiscord_media_core` for reversible Krisp patching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KrispByteEdit {
    pub file_offset: usize,
    pub insn_va: u64,
    pub patch_bytes: [u8; 4],
    pub stock_bytes: [u8; 4],
    pub len: usize,
}

impl KrispByteEdit {
    pub fn patch_slice(&self) -> &[u8] {
        &self.patch_bytes[..self.len]
    }

    pub fn stock_slice(&self) -> &[u8] {
        &self.stock_bytes[..self.len]
    }
}

/// Complete reversible patch plan for the Krisp `host_check` gate inside `libdiscord_media_core`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KrispPatchPlan {
    pub state: KrispVerdictState,
    pub edits: Vec<KrispByteEdit>,
}

/// Resolves the Discord media-core shared library paired with `exe`, if present.
pub fn resolve_media_core(exe: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let candidate = exe
            .parent()?
            .parent()?
            .join("Frameworks/libdiscord_media_core.dylib");
        candidate.is_file().then_some(candidate)
    }
    #[cfg(target_os = "windows")]
    {
        let candidate = exe.parent()?.join("discord_media_core.dll");
        candidate.is_file().then_some(candidate)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = exe;
        None
    }
}

fn find_standalone_rodata_vas(img: &BinaryImage<'_>, needle: &[u8]) -> HashSet<u64> {
    let mut out = HashSet::new();
    for sec in &img.rodata {
        for idx in memchr::memmem::find_iter(sec.bytes, needle) {
            // Exclude compound identifiers such as `discord-krisp-host-check-`.
            let preceded_by_ident = idx > 0
                && matches!(
                    sec.bytes[idx - 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_'
                );
            let followed_by_dash = sec.bytes.get(idx + needle.len()) == Some(&b'-');
            if !preceded_by_ident && !followed_by_dash {
                out.insert(sec.va + idx as u64);
            }
        }
    }
    out
}

/// Locates the reversible Krisp `host_check` bypass inside a `libdiscord_media_core.dylib` /
/// `discord_media_core.dll` image buffer.
///
/// Returns `Ok(None)` when the binary does not contain the Krisp host signature check.
pub fn locate_krisp_patch_plan(bytes: &[u8]) -> Result<Option<KrispPatchPlan>> {
    let img = BinaryImage::from_bytes(bytes)
        .map_err(|e| anyhow::anyhow!("failed to parse media core image: {e}"))?;

    let base_ptr = bytes.as_ptr() as usize;
    let text_ptr = img.text.bytes.as_ptr() as usize;
    if text_ptr < base_ptr
        || text_ptr.saturating_add(img.text.bytes.len()) > base_ptr.saturating_add(bytes.len())
    {
        bail!("media core text section pointer outside backing buffer");
    }
    let text_file_off = text_ptr - base_ptr;

    // Strategy 1: Immediate `Signed (2)` CAS fast-path in `start_host_check` (`"krisp-host-check"`).
    let thread_vas = find_standalone_rodata_vas(&img, KRISP_HOST_CHECK_THREAD_STR);
    if !thread_vas.is_empty() {
        let refs = match img.arch {
            Arch::Arm64 => crate::arch_arm64::find_references(&img.text, &thread_vas),
            Arch::X64 => crate::arch_x64::find_references(&img.text, &thread_vas),
        };
        if refs.len() == 1 {
            let ref_va = refs[0].insn_va;
            let func_range = img.find_function(ref_va).unwrap_or_else(|| {
                let start = ref_va.saturating_sub(192).max(img.text.va);
                let end = ref_va
                    .saturating_add(KRISP_SCAN_WINDOW_BYTES)
                    .min(img.text.end_va());
                start..end
            });
            let plan = match img.arch {
                Arch::Arm64 => arm64::locate_krisp_start_arm64(
                    &img,
                    text_file_off,
                    func_range.start,
                    ref_va,
                    func_range.end,
                ),
                Arch::X64 => x64::locate_krisp_start_x64(
                    &img,
                    bytes,
                    text_file_off,
                    func_range.start,
                    ref_va,
                    func_range.end,
                ),
            };
            if let Ok(plan) = plan {
                return Ok(Some(plan));
            }
        }
    }

    // Strategy 2 (fallback): Patch `Unsigned (4)` -> `Signed (2)` in `log_and_classify_verdict`.
    let not_verified_vas: HashSet<u64> = img
        .find_bytes_in_rodata(KRISP_HOST_NOT_VERIFIED_STR)
        .into_iter()
        .collect();
    if not_verified_vas.is_empty() {
        return Ok(None);
    }

    let refs = match img.arch {
        Arch::Arm64 => crate::arch_arm64::find_references(&img.text, &not_verified_vas),
        Arch::X64 => crate::arch_x64::find_references(&img.text, &not_verified_vas),
    };
    if refs.len() != 1 {
        bail!(
            "expected exactly 1 reference to Krisp host-check verdict string, found {}",
            refs.len()
        );
    }

    let ref_va = refs[0].insn_va;
    let func_range = img.find_function(ref_va).unwrap_or_else(|| {
        ref_va..ref_va
            .saturating_add(KRISP_SCAN_WINDOW_BYTES)
            .min(img.text.end_va())
    });
    let mut scan_end = func_range
        .end
        .min(ref_va.saturating_add(KRISP_SCAN_WINDOW_BYTES));

    let signed_vas: HashSet<u64> = img
        .find_bytes_in_rodata(KRISP_HOST_SIGNED_STR)
        .into_iter()
        .collect();
    if !signed_vas.is_empty() {
        let signed_refs = match img.arch {
            Arch::Arm64 => crate::arch_arm64::find_references(&img.text, &signed_vas),
            Arch::X64 => crate::arch_x64::find_references(&img.text, &signed_vas),
        };
        for sr in signed_refs {
            if sr.insn_va > ref_va && sr.insn_va < scan_end {
                scan_end = sr.insn_va;
            }
        }
    }

    let plan = match img.arch {
        Arch::Arm64 => arm64::locate_krisp_verdict_arm64(
            &img,
            text_file_off,
            ref_va,
            scan_end,
            func_range.start,
            func_range.end,
        )?,
        Arch::X64 => x64::locate_krisp_verdict_x64(
            &img,
            bytes,
            text_file_off,
            ref_va,
            scan_end,
            func_range.start,
            func_range.end,
        )?,
    };
    Ok(Some(plan))
}
