use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Component, Path};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use super::{is_platform_archive_asset, ReleaseInfo};

const MAX_CHECKSUMS_BYTES: usize = 1024 * 1024;
const MAX_RELEASE_ASSET_BYTES: usize = 128 * 1024 * 1024;
const MAX_GITHUB_REDIRECTS: usize = 3;
const DOWNLOAD_CHUNK_BYTES: usize = 32 * 1024;
const PROGRESS_NOTIFY_STEP_BYTES: u64 = 48 * 1024;

/// Validates that a GitHub release asset filename is a single plain filename
/// (no path separators, traversal segments, leading `-`, drive/ADS `:`, or control/whitespace).
pub fn validate_release_asset_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 255 {
        bail!("invalid release asset filename length: {name:?}");
    }
    if name.starts_with('-')
        || name.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || name.contains(['/', '\\', ':', '\0'])
    {
        bail!("unsafe release asset filename: {name:?}");
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => bail!("release asset filename must be a single normal path component: {name:?}"),
    }
}

/// Validates that `repo` matches `^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$` (and has no `.` / `..` segments).
pub fn validate_github_repo(repo: &str) -> Result<()> {
    let Some((owner, name)) = repo.split_once('/') else {
        bail!("invalid GitHub repository slug: {repo:?}");
    };
    if name.contains('/') {
        bail!("invalid GitHub repository slug: {repo:?}");
    }
    for seg in [owner, name] {
        if seg.is_empty()
            || seg.len() > 100
            || seg == "."
            || seg == ".."
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            bail!("invalid GitHub repository slug: {repo:?}");
        }
    }
    Ok(())
}

/// Verifies a release or download URL is `https://` on an expected GitHub host.
pub fn validate_github_url(url: &str) -> Result<()> {
    if url.is_empty() || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        bail!("invalid GitHub URL: contains control or whitespace characters");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        bail!("GitHub URL must use https://: {url}");
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    let tail = &rest[host_end..];
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || (!tail.is_empty() && !tail.starts_with('/'))
    {
        bail!("invalid GitHub URL authority: {url}");
    }
    let host = authority.to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com"
    ) {
        bail!("unexpected GitHub release host '{host}' in URL: {url}");
    }
    Ok(())
}

/// Parses standard `sha256sum` output (`<hex>  <filename>`) into a map.
pub fn parse_checksums(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        if let (Some(hex), Some(name)) = (parts.next(), parts.next()) {
            let hex = hex.to_ascii_lowercase();
            let clean_name = name.trim_start_matches('*').to_owned();
            if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                map.insert(clean_name, hex);
            }
        }
    }
    map
}

pub fn verify_bytes_sha256(bytes: &[u8], expected_hex: &str) -> Result<()> {
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    let mut actual = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(actual, "{b:02x}");
    }
    if actual != expected_hex.trim().to_ascii_lowercase() {
        bail!("SHA-256 mismatch: expected {expected_hex}, got {actual}");
    }
    Ok(())
}

fn read_response_with_progress(
    resp: ureq::Response,
    url: &str,
    max_bytes: usize,
    on_progress: &dyn Fn(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let content_len = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(len) = content_len {
        if len > max_bytes as u64 {
            bail!("download Content-Length ({len} bytes) exceeded {max_bytes} byte safety limit");
        }
    }

    let initial_cap = content_len
        .map(|n| (n as usize).min(4 * 1024 * 1024))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);
    let mut chunk = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut reader = resp.into_reader();
    let mut downloaded: u64 = 0;
    let mut last_notified: u64 = 0;

    on_progress(0, content_len);
    loop {
        let n = reader
            .read(&mut chunk)
            .with_context(|| format!("failed reading response body from {url}"))?;
        if n == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(n as u64);
        if downloaded > max_bytes as u64 {
            bail!("downloaded file exceeded {max_bytes} byte safety limit");
        }
        buf.extend_from_slice(&chunk[..n]);
        if downloaded.saturating_sub(last_notified) >= PROGRESS_NOTIFY_STEP_BYTES {
            on_progress(downloaded, content_len);
            last_notified = downloaded;
        }
    }
    if downloaded != last_notified {
        on_progress(downloaded, content_len);
    }
    Ok(buf)
}

fn download_github_bytes_with_progress(
    initial_url: &str,
    max_bytes: usize,
    on_progress: &dyn Fn(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .redirects(0)
        .user_agent(concat!("Phencord/", env!("CARGO_PKG_VERSION")))
        .build();

    let mut current_url = initial_url.to_owned();
    for _ in 0..=MAX_GITHUB_REDIRECTS {
        validate_github_url(&current_url)?;
        let resp = agent
            .get(&current_url)
            .call()
            .with_context(|| format!("GitHub download failed for {current_url}"))?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .header("Location")
                .context("GitHub redirect response missing Location header")?;
            validate_github_url(loc)?;
            current_url = loc.to_owned();
            continue;
        }
        if !(200..300).contains(&status) {
            bail!("GitHub download returned HTTP {status} for {current_url}");
        }
        return read_response_with_progress(resp, &current_url, max_bytes, on_progress);
    }
    bail!("too many redirects while downloading from GitHub")
}

/// Single shared verified-download implementation used by both production GitHub downloads
/// and local HTTP E2E tests (guarantees SHA-256 verification and asset-name validation are
/// never duplicated or bypassed in tests).
fn download_verified_named_asset_with<F>(
    asset_name: &str,
    asset_url: &str,
    checksums_url: &str,
    on_progress: &dyn Fn(u64, Option<u64>),
    mut fetch: F,
) -> Result<(String, Vec<u8>)>
where
    F: FnMut(&str, usize, &dyn Fn(u64, Option<u64>)) -> Result<Vec<u8>>,
{
    validate_release_asset_name(asset_name)?;
    let noop = |_, _| {};
    let checksums_bytes = fetch(checksums_url, MAX_CHECKSUMS_BYTES, &noop)
        .context("Failed to download checksums.sha256")?;
    let checksums_text =
        std::str::from_utf8(&checksums_bytes).context("checksums.sha256 is not valid UTF-8")?;
    let checksums = parse_checksums(checksums_text);
    let expected_sha = checksums
        .get(asset_name)
        .with_context(|| format!("checksums.sha256 does not list {asset_name}"))?;

    let bytes = fetch(asset_url, MAX_RELEASE_ASSET_BYTES, on_progress)
        .with_context(|| format!("Failed to download {asset_name}"))?;
    verify_bytes_sha256(&bytes, expected_sha)?;
    Ok((asset_name.to_owned(), bytes))
}

fn download_verified_named_asset(
    asset_name: &str,
    asset_url: &str,
    checksums_url: &str,
    on_progress: &dyn Fn(u64, Option<u64>),
) -> Result<(String, Vec<u8>)> {
    download_verified_named_asset_with(
        asset_name,
        asset_url,
        checksums_url,
        on_progress,
        download_github_bytes_with_progress,
    )
}

/// Downloads the platform release asset for `rel` and strictly verifies its SHA-256 against
/// the release's `checksums.sha256` before returning `(asset_name, verified_bytes)`.
pub fn download_verified_release_asset(rel: &ReleaseInfo) -> Result<(String, Vec<u8>)> {
    let asset_name = rel
        .platform_asset_name
        .as_deref()
        .context("Release does not contain a matching installer asset for this platform")?;
    let asset_url = rel
        .platform_asset_url
        .as_deref()
        .context("Release is missing platform asset download URL")?;
    let checksums_url = rel
        .checksums_url
        .as_deref()
        .context("Release is missing checksums.sha256; refusing unverified download")?;

    download_verified_named_asset(asset_name, asset_url, checksums_url, &|_, _| {})
}

/// Downloads the platform archive asset (`.tar.gz` on macOS/Linux, `.zip` on Windows) for `rel`
/// while streaming `(downloaded_bytes, total_bytes)` progress updates, and strictly verifies its
/// SHA-256 against `checksums.sha256` BEFORE returning.
pub fn download_verified_archive_asset_with_progress(
    rel: &ReleaseInfo,
    on_progress: impl Fn(u64, Option<u64>),
) -> Result<(String, Vec<u8>)> {
    let asset_name = rel
        .archive_asset_name
        .as_deref()
        .context("Release does not contain a matching archive asset for this platform")?;
    validate_release_asset_name(asset_name)?;
    if !is_platform_archive_asset(asset_name) {
        bail!("Refusing non-archive release asset for in-place update: {asset_name}");
    }
    let asset_url = rel
        .archive_asset_url
        .as_deref()
        .context("Release is missing archive asset download URL")?;
    let checksums_url = rel
        .checksums_url
        .as_deref()
        .context("Release is missing checksums.sha256; refusing unverified download")?;

    download_verified_named_asset(asset_name, asset_url, checksums_url, &on_progress)
}

/// Downloads the platform archive asset for `rel` and strictly verifies its SHA-256 against
/// `checksums.sha256` before returning `(archive_name, verified_bytes)`.
pub fn download_verified_archive_asset(rel: &ReleaseInfo) -> Result<(String, Vec<u8>)> {
    download_verified_archive_asset_with_progress(rel, |_, _| {})
}

#[cfg(test)]
pub(crate) fn fetch_local_test_url_capped(
    url: &str,
    max_bytes: usize,
    on_progress: &dyn Fn(u64, Option<u64>),
) -> Result<Vec<u8>> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(10))
        .redirects(0)
        .build();
    let resp = agent
        .get(url)
        .call()
        .with_context(|| format!("test server GET failed for {url}"))?;
    read_response_with_progress(resp, url, max_bytes, on_progress)
}

#[cfg(test)]
pub(crate) fn download_verified_asset_from_local_test_server(
    asset_name: &str,
    asset_url: &str,
    checksums_url: &str,
    on_progress: impl Fn(u64, Option<u64>),
) -> Result<(String, Vec<u8>)> {
    download_verified_named_asset_with(
        asset_name,
        asset_url,
        checksums_url,
        &on_progress,
        fetch_local_test_url_capped,
    )
}
