use std::env;
#[cfg(any(phencord_embedded_payload, test))]
use std::fs::{self, OpenOptions};
#[cfg(any(phencord_embedded_payload, test))]
use std::io::{Read as _, Write as _};
#[cfg(any(phencord_embedded_payload, test))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(phencord_embedded_payload, test))]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(any(phencord_embedded_payload, test))]
use anyhow::{Context, Result};
#[cfg(phencord_embedded_payload)]
use phencord_common::PhencordPaths;
#[cfg(any(phencord_embedded_payload, test))]
use sha2::{Digest, Sha256};

#[cfg(phencord_embedded_payload)]
use super::launcher_name;
use super::loader_name;

#[cfg(any(phencord_embedded_payload, test))]
static PAYLOAD_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(phencord_embedded_payload)]
mod embedded_payload {
    pub const LOADER_BYTES: &[u8] = include_bytes!(env!("PHENCORD_EMBED_LOADER_ABS"));
    pub const LAUNCHER_BYTES: &[u8] = include_bytes!(env!("PHENCORD_EMBED_LAUNCHER_ABS"));
}

#[cfg(any(phencord_embedded_payload, test))]
fn bytes_sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

#[cfg(any(phencord_embedded_payload, test))]
fn file_matches_sha256(path: &Path, expected: &[u8; 32]) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    let actual: [u8; 32] = h.finalize().into();
    &actual == expected
}

/// Atomically writes an embedded binary payload into `bin_dir/filename` if missing or changed.
#[cfg(any(phencord_embedded_payload, test))]
pub(super) fn materialize_payload_file(
    bin_dir: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    fs::create_dir_all(bin_dir)
        .with_context(|| format!("Failed to create directory {}", bin_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(bin_dir, fs::Permissions::from_mode(0o700));
    }

    let dest = bin_dir.join(filename);
    let expected = bytes_sha256(bytes);
    if dest.is_file() && file_matches_sha256(&dest, &expected) {
        return Ok(dest);
    }

    let pid = std::process::id();
    let seq = PAYLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = bin_dir.join(format!(".{filename}.{pid}.{seq}.tmp"));

    let write_res = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o755);
        }
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("Failed to create temporary file {}", tmp.display()))?;
        f.write_all(bytes)
            .with_context(|| format!("Failed to write {}", tmp.display()))?;
        f.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    #[cfg(windows)]
    {
        if dest.exists() {
            let bak = bin_dir.join(format!(".{filename}.{pid}.{seq}.bak"));
            if fs::rename(&dest, &bak).is_ok() {
                if let Err(err) = fs::rename(&tmp, &dest) {
                    let _ = fs::rename(&bak, &dest);
                    let _ = fs::remove_file(&tmp);
                    return Err(err.into());
                }
                let _ = fs::remove_file(&bak);
                return Ok(dest);
            }
        }
    }

    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err)
            .with_context(|| format!("Failed to save binary {}", dest.display()));
    }
    Ok(dest)
}

#[cfg(phencord_embedded_payload)]
fn extract_embedded_binary(filename: &str) -> Option<PathBuf> {
    let bytes = if filename == loader_name() {
        embedded_payload::LOADER_BYTES
    } else if filename == launcher_name() {
        embedded_payload::LAUNCHER_BYTES
    } else {
        return None;
    };
    let paths = PhencordPaths::resolve().ok()?;
    let bin_dir = paths.root.join("bin");
    materialize_payload_file(&bin_dir, filename, bytes).ok()
}

#[cfg(not(phencord_embedded_payload))]
fn extract_embedded_binary(_filename: &str) -> Option<PathBuf> {
    None
}

pub fn has_bundled_loader() -> bool {
    cfg!(phencord_embedded_payload) || find_sibling_binary(loader_name()).is_some()
}

/// Resolves a companion binary (`libphencord`/`phencord.dll` or `phencord`/`phencord.exe`),
/// preferring sibling files next to the installer and falling back to embedded standalone payload.
pub fn resolve_bundled_binary(filename: &str) -> Option<PathBuf> {
    find_sibling_binary(filename).or_else(|| extract_embedded_binary(filename))
}

pub fn find_sibling_binary(filename: &str) -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join(filename),
        dir.join("deps").join(filename),
        dir.join("../Resources").join(filename),
    ]
    .into_iter()
    .find(|cand| cand.is_file())
}
