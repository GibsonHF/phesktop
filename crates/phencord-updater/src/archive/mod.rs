//! Pure-safe release archive extractor (`.tar.gz` for macOS/Linux and `.zip` for Windows)
//! with strict path containment, symlink/hardlink blocking, decompression-bomb caps, and
//! platform binary magic validation.

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_http;
mod zip;

use std::io::{self, Cursor, Read};

use anyhow::{bail, Context, Result};
use flate2::read::GzDecoder;
use tar::EntryType;

/// Maximum uncompressed size allowed for the injected loader library (`libphencord.{dylib,so}` / `phencord.dll`).
pub const MAX_LOADER_BYTES: usize = 64 * 1024 * 1024;
/// Maximum uncompressed size allowed for the optional launcher CLI binary.
pub const MAX_LAUNCHER_BYTES: usize = 32 * 1024 * 1024;
/// Maximum decompressed tar stream size read across an entire `.tar.gz` archive (guards against gzip bombs).
pub const MAX_TAR_STREAM_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum number of entries allowed in a release archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveTarget {
    MacOs,
    Windows,
    Linux,
}

impl ArchiveTarget {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Verified binaries extracted from a Phencord release archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedUpdate {
    pub loader_bytes: Vec<u8>,
    pub launcher_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EntryRole {
    Ignore,
    Loader,
    Launcher,
}

/// Validates that `bytes` begins with the expected native executable/library magic for `target`.
pub fn validate_binary_magic(bytes: &[u8], target: ArchiveTarget) -> Result<()> {
    match target {
        ArchiveTarget::MacOs => {
            if bytes.len() < 4 {
                bail!("macOS binary payload too small ({} bytes)", bytes.len());
            }
            let magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let valid = matches!(
                magic,
                0xCAFE_BABE // Universal fat (big-endian)
                    | 0xCAFE_BABF // Universal fat64 (big-endian)
                    | 0xBEBA_FECA // Universal fat (swapped)
                    | 0xBFBA_FECA // Universal fat64 (swapped)
                    | 0xFEED_FACF // Mach-O 64-bit (big-endian)
                    | 0xCFFA_EDFE // Mach-O 64-bit (little-endian, arm64/x86_64)
            );
            if !valid {
                bail!("unexpected macOS Mach-O magic {magic:#010x}");
            }
            Ok(())
        }
        ArchiveTarget::Windows => {
            if bytes.len() < 64 {
                bail!("Windows PE payload too small ({} bytes)", bytes.len());
            }
            if &bytes[0..2] != b"MZ" {
                bail!("missing Windows MZ DOS header");
            }
            let pe_off = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]) as usize;
            let pe_end = pe_off
                .checked_add(4)
                .context("Windows PE header offset overflow")?;
            if pe_end > bytes.len() || &bytes[pe_off..pe_end] != b"PE\0\0" {
                bail!("missing Windows PE signature at offset {pe_off:#x}");
            }
            Ok(())
        }
        ArchiveTarget::Linux => {
            if bytes.len() < 16 {
                bail!("Linux ELF payload too small ({} bytes)", bytes.len());
            }
            if &bytes[0..4] != b"\x7fELF" {
                bail!("missing Linux ELF magic header");
            }
            Ok(())
        }
    }
}

/// Validates and normalizes an archive entry path, rejecting NUL bytes, absolute paths,
/// Windows drive/UNC prefixes, and `..` traversal components.
pub(super) fn normalize_entry_path(raw: &str, allow_backslash_sep: bool) -> Result<Vec<String>> {
    if raw.is_empty() || raw.contains('\0') {
        bail!("archive entry has empty or NUL-containing path");
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        bail!("archive entry has absolute path: {raw:?}");
    }
    let normalized = if allow_backslash_sep {
        raw.replace('\\', "/")
    } else {
        if raw.contains('\\') {
            bail!("archive entry contains disallowed backslash: {raw:?}");
        }
        raw.to_owned()
    };
    let trimmed = normalized.trim_end_matches('/');
    let mut segments = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => continue,
            ".." => bail!("archive entry contains path traversal: {raw:?}"),
            s => {
                if s.contains(':') {
                    bail!("archive entry contains disallowed drive/stream marker: {raw:?}");
                }
                segments.push(s.to_owned());
            }
        }
    }
    Ok(segments)
}

/// Classifies a normalized archive entry path as loader, launcher, or ignored metadata,
/// rejecting ambiguous or unexpected nested copies of the loader or launcher binary.
pub(super) fn classify_payload_entry(
    segments: &[String],
    target: ArchiveTarget,
) -> Result<EntryRole> {
    let Some(last) = segments.last().map(String::as_str) else {
        return Ok(EntryRole::Ignore);
    };
    match target {
        ArchiveTarget::MacOs => {
            // Official macOS release tarballs pack both `Phencord.app` and `Phencord Installer.app`;
            // extract strictly from `Phencord.app` (or flat archive root) and ignore the installer app.
            if segments.first().map(String::as_str) == Some("Phencord Installer.app") {
                return Ok(EntryRole::Ignore);
            }
            let is_app_loader = segments.len() == 4
                && segments[0] == "Phencord.app"
                && segments[1] == "Contents"
                && segments[2] == "MacOS"
                && segments[3] == "libphencord.dylib";
            if is_app_loader || (segments.len() == 1 && last == "libphencord.dylib") {
                return Ok(EntryRole::Loader);
            }
            if last == "libphencord.dylib" {
                bail!(
                    "ambiguous macOS loader path in archive: {}",
                    segments.join("/")
                );
            }
            let is_app_launcher = segments.len() == 4
                && segments[0] == "Phencord.app"
                && segments[1] == "Contents"
                && segments[2] == "MacOS"
                && segments[3] == "phencord-bin";
            if is_app_launcher || (segments.len() == 1 && (last == "phencord" || last == "phencord-bin"))
            {
                return Ok(EntryRole::Launcher);
            }
            if last == "phencord-bin" {
                bail!(
                    "ambiguous macOS launcher path in archive: {}",
                    segments.join("/")
                );
            }
            Ok(EntryRole::Ignore)
        }
        ArchiveTarget::Linux => {
            if segments.len() == 1 && last == "libphencord.so" {
                return Ok(EntryRole::Loader);
            }
            if last == "libphencord.so" {
                bail!(
                    "ambiguous Linux loader path in archive: {}",
                    segments.join("/")
                );
            }
            if segments.len() == 1 && last == "phencord" {
                return Ok(EntryRole::Launcher);
            }
            if last == "phencord" {
                bail!(
                    "ambiguous Linux launcher path in archive: {}",
                    segments.join("/")
                );
            }
            Ok(EntryRole::Ignore)
        }
        ArchiveTarget::Windows => {
            if segments.len() == 1 && last.eq_ignore_ascii_case("phencord.dll") {
                return Ok(EntryRole::Loader);
            }
            if last.eq_ignore_ascii_case("phencord.dll") {
                bail!(
                    "ambiguous Windows loader path in archive: {}",
                    segments.join("/")
                );
            }
            if segments.len() == 1 && last.eq_ignore_ascii_case("phencord.exe") {
                return Ok(EntryRole::Launcher);
            }
            if last.eq_ignore_ascii_case("phencord.exe") {
                bail!(
                    "ambiguous Windows launcher path in archive: {}",
                    segments.join("/")
                );
            }
            Ok(EntryRole::Ignore)
        }
    }
}

struct BoundedReader<R> {
    inner: R,
    read_so_far: u64,
    limit: u64,
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read_so_far = self.read_so_far.saturating_add(n as u64);
        if self.read_so_far > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "decompressed archive stream exceeded {} byte safety limit",
                    self.limit
                ),
            ));
        }
        Ok(n)
    }
}

fn read_entry_capped<R: Read>(reader: R, declared_size: u64, cap: usize, label: &str) -> Result<Vec<u8>> {
    if declared_size > cap as u64 {
        bail!("{label} exceeds {cap} byte safety limit ({declared_size} bytes)");
    }
    let mut out = Vec::with_capacity((declared_size as usize).min(1024 * 1024));
    reader
        .take((cap as u64).saturating_add(1))
        .read_to_end(&mut out)
        .with_context(|| format!("failed reading {label} from archive"))?;
    if out.len() > cap {
        bail!("{label} decompressed payload exceeded {cap} byte safety limit");
    }
    Ok(out)
}

fn extract_tar_gz(bytes: &[u8], target: ArchiveTarget) -> Result<ExtractedUpdate> {
    extract_tar_gz_with_limit(bytes, target, MAX_TAR_STREAM_BYTES)
}

fn extract_tar_gz_with_limit(
    bytes: &[u8],
    target: ArchiveTarget,
    stream_limit: u64,
) -> Result<ExtractedUpdate> {
    let gz = GzDecoder::new(Cursor::new(bytes));
    let bounded = BoundedReader {
        inner: gz,
        read_so_far: 0,
        limit: stream_limit,
    };
    let mut archive = tar::Archive::new(bounded);

    let mut loader_bytes: Option<Vec<u8>> = None;
    let mut launcher_bytes: Option<Vec<u8>> = None;
    let mut count: usize = 0;

    for raw_entry in archive.entries().context("failed to read tar.gz stream")? {
        count += 1;
        if count > MAX_ARCHIVE_ENTRIES {
            bail!("release archive exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})");
        }
        let entry = raw_entry.context("corrupted entry in tar.gz archive")?;
        let entry_type = entry.header().entry_type();
        let raw_path_bytes = entry.path_bytes();
        let raw_path = std::str::from_utf8(raw_path_bytes.as_ref())
            .context("archive entry path is not valid UTF-8")?
            .to_owned();
        let segments = normalize_entry_path(&raw_path, false)?;

        match entry_type {
            EntryType::Directory => continue,
            EntryType::Regular => {}
            other => {
                bail!("disallowed tar entry type {other:?} at {raw_path:?}");
            }
        }

        let declared = entry.size();
        match classify_payload_entry(&segments, target)? {
            EntryRole::Ignore => {}
            EntryRole::Loader => {
                if loader_bytes.is_some() {
                    bail!("duplicate loader entry in release archive: {raw_path:?}");
                }
                loader_bytes = Some(read_entry_capped(entry, declared, MAX_LOADER_BYTES, "loader")?);
            }
            EntryRole::Launcher => {
                if launcher_bytes.is_some() {
                    bail!("duplicate launcher entry in release archive: {raw_path:?}");
                }
                launcher_bytes = Some(read_entry_capped(
                    entry,
                    declared,
                    MAX_LAUNCHER_BYTES,
                    "launcher",
                )?);
            }
        }
    }

    finalize_extracted(loader_bytes, launcher_bytes, target)
}

pub(super) fn finalize_extracted(
    loader_bytes: Option<Vec<u8>>,
    launcher_bytes: Option<Vec<u8>>,
    target: ArchiveTarget,
) -> Result<ExtractedUpdate> {
    let loader_bytes =
        loader_bytes.context("release archive does not contain the expected loader library")?;
    validate_binary_magic(&loader_bytes, target)
        .context("extracted loader library failed binary magic validation")?;
    if let Some(ref launcher) = launcher_bytes {
        validate_binary_magic(launcher, target)
            .context("extracted launcher binary failed binary magic validation")?;
    }
    Ok(ExtractedUpdate {
        loader_bytes,
        launcher_bytes,
    })
}

/// Extracts and validates the loader library (and optional launcher binary) for `target`
/// from a SHA-256-verified `.tar.gz` or `.zip` release archive.
pub fn extract_release_archive_for_target(
    asset_name: &str,
    bytes: &[u8],
    target: ArchiveTarget,
) -> Result<ExtractedUpdate> {
    if asset_name.ends_with(".tar.gz") {
        extract_tar_gz(bytes, target)
    } else if asset_name.ends_with(".zip") {
        zip::extract_zip(bytes, target)
    } else {
        bail!("unsupported release archive format: {asset_name:?}");
    }
}

/// Extracts and validates the loader library (and optional launcher binary) for the current OS
/// from a SHA-256-verified `.tar.gz` or `.zip` release archive.
pub fn extract_release_archive(asset_name: &str, bytes: &[u8]) -> Result<ExtractedUpdate> {
    extract_release_archive_for_target(asset_name, bytes, ArchiveTarget::current())
}
