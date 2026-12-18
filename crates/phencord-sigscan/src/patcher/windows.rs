//! Windows Discord Phoenix side-by-side DLL and PE Import Table install/uninstall routines.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use super::{
    patch_media_core_krisp_file, pe_has_phencord_section, pe_inject_import_file,
    pe_remove_import_file, read_header_prefix, resolve_media_core, unpatch_media_core_krisp_file,
    KrispPatchOutcome, WINDOWS_DLL_NAME, WINDOWS_ENTRY_SYMBOL,
};

pub(super) fn is_patched(exe: &Path) -> bool {
    let dll_ok = exe
        .parent()
        .is_some_and(|d| d.join(WINDOWS_DLL_NAME).is_file());
    if !dll_ok {
        return false;
    }
    if let Ok(mut f) = fs::File::open(exe) {
        if let Ok(buf) = read_header_prefix(&mut f) {
            return pe_has_phencord_section(&buf);
        }
    }
    false
}

pub(super) fn patch_install(exe: &Path, exe_dir: &Path, loader_lib: &Path) -> Result<String> {
    let dst_dll = exe_dir.join(WINDOWS_DLL_NAME);
    let tmp_dll = exe_dir.join("phencord.dll.tmp");
    fs::copy(loader_lib, &tmp_dll).with_context(|| {
        format!(
            "failed to copy {} to {}",
            loader_lib.display(),
            tmp_dll.display()
        )
    })?;
    if let Err(e) = fs::rename(&tmp_dll, &dst_dll) {
        let _ = fs::remove_file(&tmp_dll);
        return Err(e).with_context(|| {
            format!(
                "failed to update {} (close Discord Phoenix first)",
                dst_dll.display()
            )
        });
    }

    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(exe)
        .with_context(|| {
            format!(
                "failed to open {} for patching (close Discord Phoenix first)",
                exe.display()
            )
        })?;
    pe_inject_import_file(&mut file, WINDOWS_DLL_NAME, WINDOWS_ENTRY_SYMBOL)?;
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

    Ok(format!(
        "Patched {} (PE Import Table + {}{krisp_note}). You can now launch Discord directly.",
        exe.display(),
        WINDOWS_DLL_NAME
    ))
}

pub(super) fn unpatch_install(exe: &Path, exe_dir: &Path) -> Result<String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(exe)
        .with_context(|| {
            format!(
                "failed to open {} for unpatching (close Discord Phoenix first)",
                exe.display()
            )
        })?;
    let removed = pe_remove_import_file(&mut file)?;
    drop(file);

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

    let dst_dll = exe_dir.join(WINDOWS_DLL_NAME);
    if dst_dll.exists() {
        fs::remove_file(&dst_dll).with_context(|| {
            format!(
                "failed to remove {} (close Discord Phoenix first)",
                dst_dll.display()
            )
        })?;
    }
    if removed || krisp_restored {
        Ok(format!(
            "Restored {} (removed PE Import Table patch and {}).",
            exe.display(),
            WINDOWS_DLL_NAME
        ))
    } else {
        Ok(format!(
            "Removed {} from {}.",
            WINDOWS_DLL_NAME,
            exe_dir.display()
        ))
    }
}
