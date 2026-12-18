#[cfg(feature = "phoenix-download")]
mod extract;
#[cfg(all(feature = "phoenix-download", target_os = "macos"))]
mod macos_install;
#[cfg(feature = "phoenix-download")]
mod paths;
#[cfg(all(test, feature = "phoenix-download"))]
mod tests;

use std::io::Read;
#[cfg(feature = "phoenix-download")]
use std::path::{Path, PathBuf};
#[cfg(feature = "phoenix-download")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[cfg(feature = "phoenix-download")]
use extract::verify_extract_and_swap_from_reader;

const MAX_MANIFEST_JSON_BYTES: u64 = 1024 * 1024;
pub(super) const MAX_COMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(feature = "phoenix-download")]
pub(super) const MAX_DECOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
#[cfg(feature = "phoenix-download")]
pub(super) const MAX_ARCHIVE_ENTRIES: usize = 100_000;
const MAX_REDIRECT_HOPS: usize = 5;

#[cfg(feature = "phoenix-download")]
static UNIQUE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PhoenixManifest {
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Deserialize)]
struct ManifestResponse {
    full: FullPackage,
}

#[derive(Deserialize)]
struct FullPackage {
    host_version: Vec<u64>,
    package_sha256: String,
    package_size: u64,
    url: String,
}

pub fn current_discord_platform() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "osx"
    }
    #[cfg(target_os = "windows")]
    {
        "win"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "linux"
    }
}

pub fn current_discord_arch() -> &'static str {
    #[cfg(target_arch = "aarch64")]
    {
        "arm64"
    }
    #[cfg(target_arch = "x86_64")]
    {
        "x64"
    }
}

pub fn validate_platform_arch(platform: &str, arch: &str) -> Result<()> {
    if !matches!(platform, "osx" | "win" | "linux") {
        bail!("unsupported Discord Phoenix platform: {platform:?}");
    }
    if !matches!(arch, "arm64" | "x64") {
        bail!("unsupported Discord Phoenix arch: {arch:?}");
    }
    Ok(())
}

/// Normalizes and validates a Discord Phoenix release channel (`development`, `stable`, `ptb`, `canary`).
pub fn validate_discord_channel(channel: &str) -> Result<&'static str> {
    match channel.trim().to_ascii_lowercase().as_str() {
        "development" | "dev" => Ok("development"),
        "stable" => Ok("stable"),
        "ptb" => Ok("ptb"),
        "canary" => Ok("canary"),
        other => bail!("unsupported Discord Phoenix channel: {other:?}"),
    }
}

/// Validates that `url` is an `https://` URL on an expected Discord CDN host.
pub fn validate_discord_cdn_url(url: &str) -> Result<()> {
    if url.is_empty() || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        bail!("invalid Discord download URL: contains whitespace or control characters");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        bail!("Discord download URL must use https://: {url}");
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    let tail = &rest[host_end..];
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        bail!("invalid Discord download URL authority: {url}");
    }
    if !tail.starts_with('/') {
        bail!("Discord download URL must include a path: {url}");
    }
    let host = authority.to_ascii_lowercase();
    if host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
    {
        bail!("malformed host in Discord download URL: {url}");
    }
    let valid_host = matches!(
        host.as_str(),
        "dl-development.discordapp.net" | "dl.discordapp.net" | "updates.discord.com"
    ) || host.ends_with(".discordapp.net")
        || host.ends_with(".discord.com");
    if !valid_host {
        bail!("unexpected Discord CDN host '{host}' in URL: {url}");
    }
    Ok(())
}

pub(super) fn validate_sha256_hex(hex: &str) -> Result<String> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("malformed SHA-256 hex digest in manifest");
    }
    Ok(trimmed.to_ascii_lowercase())
}

#[cfg(feature = "phoenix-download")]
pub(super) fn unique_tag() -> String {
    let seq = UNIQUE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

fn fetch_with_verified_redirects(agent: &ureq::Agent, initial_url: &str) -> Result<ureq::Response> {
    let mut current_url = initial_url.to_owned();
    for _ in 0..=MAX_REDIRECT_HOPS {
        validate_discord_cdn_url(&current_url)?;
        let resp = agent
            .get(&current_url)
            .call()
            .with_context(|| format!("failed to request {current_url}"))?;
        let status = resp.status();
        if (200..300).contains(&status) {
            return Ok(resp);
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = resp
                .header("Location")
                .context("redirect response missing Location header")?;
            validate_discord_cdn_url(location)?;
            current_url = location.to_owned();
            continue;
        }
        bail!("unexpected HTTP status {status} from {current_url}");
    }
    bail!("too many redirects while downloading from Discord CDN");
}

/// Queries Discord's official Phoenix manifest endpoint for a specific channel and validates the URL.
pub fn fetch_phoenix_manifest_for_channel(
    platform: &str,
    arch: &str,
    channel: &str,
) -> Result<PhoenixManifest> {
    validate_platform_arch(platform, arch)?;
    let norm_channel = validate_discord_channel(channel)?;

    let url = format!(
        "https://updates.discord.com/distributions/phoenix/manifests/latest?platform={platform}&arch={arch}&channel={norm_channel}"
    );
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(10))
        .redirects(0)
        .user_agent(concat!("Phencord/", env!("CARGO_PKG_VERSION")))
        .build();

    let resp = fetch_with_verified_redirects(&agent, &url)
        .context("failed to fetch Discord Phoenix manifest")?;

    let limited = resp.into_reader().take(MAX_MANIFEST_JSON_BYTES);
    let resp: ManifestResponse =
        serde_json::from_reader(limited).context("invalid JSON in Discord Phoenix manifest")?;

    let full = resp.full;
    if full.host_version.is_empty()
        || full.package_size == 0
        || full.package_size > MAX_COMPRESSED_BYTES
    {
        bail!("malformed full package metadata in Discord Phoenix manifest");
    }
    let sha256 = validate_sha256_hex(&full.package_sha256)?;
    validate_discord_cdn_url(&full.url)?;
    if !full.url.ends_with("/full.distro") {
        bail!("unexpected Discord download URL path: {}", full.url);
    }

    let version = full
        .host_version
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(".");

    Ok(PhoenixManifest {
        version,
        platform: platform.to_owned(),
        arch: arch.to_owned(),
        url: full.url,
        sha256,
        size: full.package_size,
    })
}

/// Queries Discord's official Phoenix development manifest endpoint and validates the URL.
pub fn fetch_phoenix_manifest(platform: &str, arch: &str) -> Result<PhoenixManifest> {
    fetch_phoenix_manifest_for_channel(platform, arch, "development")
}

/// Downloads Discord's official brotli-compressed `full.distro`, verifies exact `SHA-256`
/// strictly before decompressing, and extracts into `dest_dir` safely via backup swap.
#[cfg(feature = "phoenix-download")]
pub fn download_and_extract_phoenix(
    manifest: &PhoenixManifest,
    dest_dir: &Path,
) -> Result<PathBuf> {
    validate_platform_arch(&manifest.platform, &manifest.arch)?;
    validate_discord_cdn_url(&manifest.url)?;
    let expected_sha = validate_sha256_hex(&manifest.sha256)?;
    if manifest.size > MAX_COMPRESSED_BYTES {
        bail!(
            "manifest package_size {} exceeds maximum allowed {} bytes",
            manifest.size,
            MAX_COMPRESSED_BYTES
        );
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .redirects(0)
        .user_agent(concat!("Phencord/", env!("CARGO_PKG_VERSION")))
        .build();

    let resp = fetch_with_verified_redirects(&agent, &manifest.url)
        .with_context(|| format!("failed to download {}", manifest.url))?;

    verify_extract_and_swap_from_reader(
        resp.into_reader(),
        &expected_sha,
        manifest.size,
        dest_dir,
        MAX_COMPRESSED_BYTES,
        MAX_DECOMPRESSED_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
}

/// Downloads Discord's official `full.distro`, verifies exact `SHA-256`, and installs it into the
/// platform's default location. On macOS, installs the extracted `.app` bundle into `/Applications`
/// (falling back to `~/Applications`, then `managed_dir`); on Windows and Linux, extracts directly
/// into `managed_dir`.
#[cfg(feature = "phoenix-download")]
pub fn download_and_install_phoenix(
    manifest: &PhoenixManifest,
    managed_dir: &Path,
) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        macos_install::download_and_install_macos(manifest, managed_dir)
    }
    #[cfg(not(target_os = "macos"))]
    {
        download_and_extract_phoenix(manifest, managed_dir)
    }
}
