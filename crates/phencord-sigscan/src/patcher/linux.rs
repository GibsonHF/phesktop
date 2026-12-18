//! Linux `LD_PRELOAD` wrapper installation and restoration helpers.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

#[cfg(all(unix, not(target_os = "macos")))]
use anyhow::bail;
use anyhow::Result;

pub(super) fn phencord_orig_path(exe: &Path) -> PathBuf {
    let mut os = exe.as_os_str().to_os_string();
    os.push(".phencord-orig");
    PathBuf::from(os)
}

pub(super) fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(super) fn is_elf_file(path: &Path) -> Result<bool> {
    let mut f = fs::File::open(path)?;
    let mut magic = [0u8; 4];
    match f.read_exact(&mut magic) {
        Ok(()) => Ok(&magic == b"\x7fELF"),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn is_patched(exe: &Path) -> bool {
    phencord_orig_path(exe).is_file()
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn patch_install(exe: &Path, exe_dir: &Path, loader_lib: &Path) -> Result<String> {
    use std::os::unix::fs::PermissionsExt;

    let orig = phencord_orig_path(exe);
    if orig.exists() {
        if !is_elf_file(&orig)? {
            bail!("expected an ELF binary at {}", orig.display());
        }
    } else if !is_elf_file(exe)? {
        bail!("expected an ELF binary at {}", exe.display());
    }

    let dst_so = exe_dir.join("libphencord.so");
    fs::copy(loader_lib, &dst_so)?;
    fs::set_permissions(&dst_so, fs::Permissions::from_mode(0o755))?;

    if !orig.exists() {
        fs::rename(exe, &orig)?;
    }
    let orig_name = orig
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow::anyhow!("invalid filename: {}", orig.display()))?;
    let quoted_orig = shell_single_quote(orig_name);
    let wrapper = format!(
        "#!/bin/sh\nDIR=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\nexport LD_PRELOAD=\"$DIR/libphencord.so${{LD_PRELOAD:+:$LD_PRELOAD}}\"\nexec \"$DIR\"/{quoted_orig} \"$@\"\n"
    );
    fs::write(exe, wrapper)?;
    fs::set_permissions(exe, fs::Permissions::from_mode(0o755))?;
    Ok(format!(
        "Installed LD_PRELOAD wrapper at {}. You can now launch Discord directly.",
        exe.display()
    ))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn unpatch_install(exe: &Path, exe_dir: &Path) -> Result<String> {
    let orig = phencord_orig_path(exe);
    if orig.exists() {
        if !is_elf_file(&orig)? {
            bail!("backup {} is not a valid ELF binary", orig.display());
        }
        fs::rename(&orig, exe)?;
    }
    let _ = fs::remove_file(exe_dir.join("libphencord.so"));
    Ok(format!("Restored original binary at {}.", exe.display()))
}
