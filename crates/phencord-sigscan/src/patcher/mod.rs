//! Direct, reversible installation patching for Discord Phoenix across Desktop OSes:
//! - macOS (`arm64` / Intel `x86_64`): injects `LC_LOAD_DYLIB @executable_path/libphencord.dylib`
//!   into the Mach-O 64 header padding, copies `libphencord.dylib` beside the binary, and ad-hoc signs
//!   the bundle (so launching `Discord Development.app` directly from Finder/Dock/Spotlight loads Phencord).
//! - Linux (`x86_64` / `arm64`): wraps `DiscordDevelopment` with an `LD_PRELOAD` launcher while
//!   backing up the original to `DiscordDevelopment.phencord-orig`.
//! - Windows (`x86_64` / `arm64`): copies `phencord.dll` beside `DiscordDevelopment.exe` and injects
//!   a reversible `.phnc` PE32+ Import Table section referencing `phencord.dll!phencord_entry` so
//!   launching `DiscordDevelopment.exe` directly loads Phencord natively via `ntdll`.

mod krisp;
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
mod linux;
mod macho;
mod pe;
mod pe_header;
#[cfg(test)]
mod tests;
#[cfg(target_os = "windows")]
mod windows;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

pub use krisp::{
    locate_krisp_patch_plan, media_core_patch_krisp_bytes, media_core_unpatch_krisp_bytes,
    patch_media_core_krisp_file, resolve_media_core, unpatch_media_core_krisp_file,
    KrispByteEdit, KrispPatchOutcome, KrispPatchPlan, KrispVerdictState,
};
pub use macho::{macho_has_load_dylib, macho_inject_load_dylib, macho_remove_load_dylib};
pub use pe::{
    pe_has_phencord_section, pe_inject_import_dll, pe_inject_import_file, pe_remove_import_dll,
    pe_remove_import_file,
};

pub const MACOS_DYLIB_LOAD_PATH: &str = "@executable_path/libphencord.dylib";
pub const WINDOWS_DLL_NAME: &str = "phencord.dll";
pub const WINDOWS_ENTRY_SYMBOL: &str = "phencord_entry";

pub(super) const MAX_HEADER_READ: usize = 64 * 1024;

pub(super) fn rd_u16(b: &[u8], o: usize) -> Option<u16> {
    let end = o.checked_add(2)?;
    Some(u16::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}

pub(super) fn wr_u16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

pub(super) fn rd_u32(b: &[u8], o: usize) -> Option<u32> {
    let end = o.checked_add(4)?;
    Some(u32::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}

pub(super) fn wr_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

pub(super) fn rd_u64(b: &[u8], o: usize) -> Option<u64> {
    let end = o.checked_add(8)?;
    Some(u64::from_le_bytes(b.get(o..end)?.try_into().ok()?))
}

pub(super) fn wr_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

pub(super) fn align_up_usize(val: usize, align: usize) -> Option<usize> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    Some(val.checked_add(align - 1)? & !(align - 1))
}

pub(super) fn align_up_u32(val: u32, align: u32) -> Option<u32> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    Some(val.checked_add(align - 1)? & !(align - 1))
}

pub(super) fn align_up_u64(val: u64, align: u64) -> Option<u64> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    Some(val.checked_add(align - 1)? & !(align - 1))
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn read_header_prefix(file: &mut fs::File) -> Result<Vec<u8>> {
    let file_len = file.metadata()?.len();
    let want = usize::try_from(file_len)
        .unwrap_or(MAX_HEADER_READ)
        .min(MAX_HEADER_READ);
    let mut buf = vec![0u8; want];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

/// Returns `true` when `path` is a small Linux shell wrapper script (not an ELF binary and not a
/// Phencord `LD_PRELOAD` wrapper) that launches a sibling `bin/discord-phoenix` binary (`2.0.101686+`).
fn resolve_linux_wrapper_target(path: &Path) -> Option<PathBuf> {
    const MAX_WRAPPER_PEEK: u64 = 4096;
    let name = path.file_name().and_then(|n| n.to_str())?;
    if !matches!(name, "DiscordDevelopment" | "DiscordPhoenix") {
        return None;
    }
    let candidate = path.parent()?.join("bin/discord-phoenix");
    if !candidate.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut head = Vec::new();
    file.take(MAX_WRAPPER_PEEK).read_to_end(&mut head).ok()?;
    if !head.starts_with(b"#!") {
        return None;
    }
    let text = std::str::from_utf8(&head).ok()?;
    if !text.contains("libphencord.so") && text.contains("discord-phoenix") {
        return Some(candidate);
    }
    None
}

/// Resolves the main executable file inside a Discord Phoenix bundle or directory.
pub fn resolve_executable(app_path: &Path) -> Result<PathBuf> {
    if app_path.is_file() {
        if let Some(real_exe) = resolve_linux_wrapper_target(app_path) {
            return Ok(real_exe);
        }
        return Ok(app_path.to_path_buf());
    }
    for c in [
        app_path.join("Contents/MacOS/Discord Development"),
        app_path.join("Contents/MacOS/Discord"),
        app_path.join("Discord Development.app/Contents/MacOS/Discord Development"),
        app_path.join("bin/discord-phoenix"),
        app_path.join("bin/DiscordDevelopment"),
        app_path.join("DiscordDevelopment.exe"),
        app_path.join("DiscordDevelopment"),
    ] {
        if c.is_file() {
            if let Some(real_exe) = resolve_linux_wrapper_target(&c) {
                return Ok(real_exe);
            }
            return Ok(c);
        }
    }
    bail!(
        "Discord Phoenix executable not found inside {}",
        app_path.display()
    )
}

/// Returns true if the given Discord Phoenix installation is currently patched with Phencord.
pub fn is_patched(app_path: &Path) -> bool {
    let Ok(exe) = resolve_executable(app_path) else {
        return false;
    };

    #[cfg(target_os = "macos")]
    {
        macho::is_patched(&exe)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::is_patched(&exe)
    }

    #[cfg(target_os = "windows")]
    {
        windows::is_patched(&exe)
    }
}

/// Directly patches `app_path` in place so launching Discord Phoenix normally loads Phencord.
pub fn patch_install(app_path: &Path, loader_lib: &Path) -> Result<String> {
    let exe = resolve_executable(app_path)?;
    let exe_dir = exe.parent().context("executable has no parent directory")?;

    #[cfg(target_os = "macos")]
    {
        macho::patch_install(app_path, &exe, exe_dir, loader_lib)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::patch_install(&exe, exe_dir, loader_lib)
    }

    #[cfg(target_os = "windows")]
    {
        windows::patch_install(&exe, exe_dir, loader_lib)
    }
}

/// Cleanly reverses `patch_install` and restores Discord Phoenix to stock.
pub fn unpatch_install(app_path: &Path) -> Result<String> {
    let exe = resolve_executable(app_path)?;
    let exe_dir = exe.parent().context("executable has no parent directory")?;

    #[cfg(target_os = "macos")]
    {
        macho::unpatch_install(app_path, &exe, exe_dir)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::unpatch_install(&exe, exe_dir)
    }

    #[cfg(target_os = "windows")]
    {
        windows::unpatch_install(&exe, exe_dir)
    }
}
