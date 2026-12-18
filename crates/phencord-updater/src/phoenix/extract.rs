use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use brotli::Decompressor;
use sha2::{Digest, Sha256};
use tar::EntryType;

use super::paths::{
    classify_tar_path, prepare_contained_out_path, validate_symlink_target_lexical,
    verify_symlinks_canonical, ClassifiedTarEntry, LimitedReader, TempPathGuard,
};
use super::{unique_tag, validate_sha256_hex};

/// Streams a compressed archive from `reader` into `archive_tmp`, enforcing `max_compressed_bytes`
/// and exact `expected_size` (when > 0), and verifying `SHA-256 == expected_sha256` strictly
/// BEFORE any decompression occurs.
fn download_and_verify_archive_to_file<R: Read>(
    mut reader: R,
    archive_tmp: &Path,
    expected_sha256: &str,
    expected_size: u64,
    max_compressed_bytes: u64,
) -> Result<()> {
    let expected_sha = validate_sha256_hex(expected_sha256)?;
    if expected_size > max_compressed_bytes {
        bail!(
            "manifest package_size {} exceeds maximum allowed {} bytes",
            expected_size,
            max_compressed_bytes
        );
    }
    let hard_cap = if expected_size > 0 {
        expected_size
    } else {
        max_compressed_bytes
    };

    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(archive_tmp)
        .with_context(|| format!("failed to create temp archive {}", archive_tmp.display()))?;

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;

    loop {
        let n = reader
            .read(&mut buf)
            .context("failed while reading compressed Phoenix archive")?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > hard_cap {
            bail!("compressed Phoenix archive exceeds size limit ({hard_cap} bytes)");
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .with_context(|| format!("failed writing temp archive {}", archive_tmp.display()))?;
    }
    out.flush()?;
    drop(out);

    if expected_size > 0 && total != expected_size {
        bail!("compressed archive size mismatch: expected {expected_size} bytes, got {total}");
    }

    let digest = hasher.finalize();
    let mut actual_hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(actual_hex, "{b:02x}");
    }
    if actual_hex != expected_sha {
        bail!(
            "Discord Phoenix SHA-256 verification failed: expected {expected_sha}, got {actual_hex}"
        );
    }
    Ok(())
}

/// Decompresses a SHA-256-verified brotli tar archive into `staging`, enforcing strict entry-type
/// allowlist, canonical path containment, symlink safety, decompressed byte cap, and entry cap.
fn extract_verified_brotli_tar(
    archive_path: &Path,
    staging: &Path,
    max_decompressed_bytes: u64,
    max_entries: usize,
) -> Result<()> {
    let canon_staging = fs::canonicalize(staging)?;
    let file = File::open(archive_path)
        .with_context(|| format!("failed to open verified archive {}", archive_path.display()))?;
    let decompressed = Decompressor::new(file, 64 * 1024);
    let limited = LimitedReader {
        inner: decompressed,
        read_so_far: 0,
        limit: max_decompressed_bytes,
    };
    let mut archive = tar::Archive::new(limited);

    let mut entry_count: usize = 0;
    let mut extracted_bytes: u64 = 0;
    let mut created_symlinks: Vec<PathBuf> = Vec::new();

    for entry in archive.entries().context("failed to read Phoenix tar stream")? {
        entry_count += 1;
        if entry_count > max_entries {
            bail!("Phoenix archive exceeds maximum entry count ({max_entries})");
        }

        let mut entry = entry?;
        let entry_type = entry.header().entry_type();
        let raw_path = entry.path()?.into_owned();

        let rel = match classify_tar_path(&raw_path, entry_type)? {
            ClassifiedTarEntry::SkipMetadata => continue,
            ClassifiedTarEntry::ExtractRel(r) => r,
        };

        match entry_type {
            EntryType::Directory => {
                let out_path = prepare_contained_out_path(&canon_staging, &rel)?;
                match fs::symlink_metadata(&out_path) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() || !meta.is_dir() {
                            bail!(
                                "cannot extract directory over non-directory {}",
                                out_path.display()
                            );
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        fs::create_dir(&out_path)?;
                    }
                    Err(e) => return Err(e.into()),
                }
                let canon_dir = fs::canonicalize(&out_path)?;
                if !canon_dir.starts_with(&canon_staging) {
                    bail!("extracted directory escaped staging: {}", out_path.display());
                }
            }
            EntryType::Regular => {
                let declared_size = entry.size();
                if extracted_bytes.saturating_add(declared_size) > max_decompressed_bytes {
                    bail!("extracted archive exceeds {} byte limit", max_decompressed_bytes);
                }
                let out_path = prepare_contained_out_path(&canon_staging, &rel)?;
                if let Ok(meta) = fs::symlink_metadata(&out_path) {
                    if meta.is_file() && !meta.file_type().is_symlink() {
                        fs::remove_file(&out_path)?;
                    } else {
                        bail!("cannot overwrite non-regular file at {}", out_path.display());
                    }
                }

                let mut out_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&out_path)
                    .with_context(|| format!("failed to create {}", out_path.display()))?;
                let copied = io::copy(&mut entry, &mut out_file)?;
                extracted_bytes = extracted_bytes.saturating_add(copied);
                if extracted_bytes > max_decompressed_bytes {
                    bail!("extracted archive exceeds {} byte limit", max_decompressed_bytes);
                }
                drop(out_file);

                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let raw_mode = entry.header().mode().unwrap_or(0o644);
                    // Strip setuid/setgid/sticky and world-writable bits; keep owner rw and exec bits.
                    let safe_mode = (raw_mode & 0o755) | 0o600;
                    fs::set_permissions(&out_path, fs::Permissions::from_mode(safe_mode))?;
                }

                let canon_out = fs::canonicalize(&out_path)?;
                if !canon_out.starts_with(&canon_staging) {
                    bail!("extracted file escaped staging: {}", out_path.display());
                }
            }
            EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .context("symlink tar entry missing target")?
                    .into_owned();
                validate_symlink_target_lexical(&rel, &target)?;
                let out_path = prepare_contained_out_path(&canon_staging, &rel)?;

                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&target, &out_path).with_context(|| {
                        format!(
                            "failed to create symlink {} -> {}",
                            out_path.display(),
                            target.display()
                        )
                    })?;
                }
                #[cfg(windows)]
                {
                    let win_target = PathBuf::from(target.to_string_lossy().replace('/', "\\"));
                    let resolved_hint = out_path
                        .parent()
                        .map(|p| p.join(&win_target))
                        .unwrap_or_else(|| win_target.clone());
                    if resolved_hint.is_dir() {
                        std::os::windows::fs::symlink_dir(&win_target, &out_path)?;
                    } else {
                        std::os::windows::fs::symlink_file(&win_target, &out_path)?;
                    }
                }
                created_symlinks.push(out_path);
            }
            other => {
                bail!(
                    "disallowed tar entry type {:?} at {}",
                    other,
                    raw_path.display()
                );
            }
        }
    }

    verify_symlinks_canonical(&canon_staging, &created_symlinks)?;
    Ok(())
}

pub(super) fn swap_staged_into_dest(staging: &Path, dest_dir: &Path, backup: &Path) -> Result<()> {
    let had_existing = dest_dir.exists();
    if had_existing {
        fs::rename(dest_dir, backup).with_context(|| {
            format!(
                "failed to move existing {} to backup {}",
                dest_dir.display(),
                backup.display()
            )
        })?;
    }

    if let Err(err) = fs::rename(staging, dest_dir) {
        if had_existing {
            let _ = fs::rename(backup, dest_dir);
        }
        return Err(err).with_context(|| {
            format!(
                "failed to replace {} with staged build {}",
                dest_dir.display(),
                staging.display()
            )
        });
    }

    if had_existing {
        let _ = fs::remove_dir_all(backup);
    }
    Ok(())
}

pub(super) fn verify_extract_and_swap_from_reader<R: Read>(
    reader: R,
    expected_sha256: &str,
    expected_size: u64,
    dest_dir: &Path,
    max_compressed_bytes: u64,
    max_decompressed_bytes: u64,
    max_entries: usize,
) -> Result<PathBuf> {
    let parent = dest_dir
        .parent()
        .context("dest_dir must have a parent directory")?;
    fs::create_dir_all(parent)?;

    let tag = unique_tag();
    let archive_tmp = parent.join(format!(".phencord-phoenix-download-{tag}.tmp"));
    let staging = parent.join(format!(".phencord-phoenix-staging-{tag}"));
    let backup = parent.join(format!(".phencord-phoenix-old-{tag}"));

    let _archive_guard = TempPathGuard::file(archive_tmp.clone());

    // Step 1: Download compressed bytes to temp file, enforce size cap, verify SHA-256 BEFORE decompressing.
    download_and_verify_archive_to_file(
        reader,
        &archive_tmp,
        expected_sha256,
        expected_size,
        max_compressed_bytes,
    )?;

    // Step 2: Create unique fresh staging directory and extract verified archive safely.
    fs::create_dir(&staging)
        .with_context(|| format!("failed to create staging dir {}", staging.display()))?;
    let mut staging_guard = TempPathGuard::dir(staging.clone());

    extract_verified_brotli_tar(&archive_tmp, &staging, max_decompressed_bytes, max_entries)?;

    // Step 3: Safe backup swap with rollback on failure.
    swap_staged_into_dest(&staging, dest_dir, &backup)?;
    staging_guard.disarm();

    Ok(dest_dir.to_path_buf())
}
