mod download;
mod semver;
#[cfg(test)]
mod tests;
mod web_fallback;

use std::io::Read as _;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub use download::{
    download_verified_archive_asset, download_verified_archive_asset_with_progress,
    download_verified_release_asset, parse_checksums, validate_github_repo, validate_github_url,
    validate_release_asset_name, verify_bytes_sha256,
};
#[cfg(test)]
pub(crate) use download::{
    download_verified_asset_from_local_test_server, fetch_local_test_url_capped,
};
pub use semver::{
    compare_phoenix_versions, extract_supported_phoenix_version, is_newer_semver,
    parse_phoenix_version,
};

use semver::{is_nightly_tag, parse_semver, SemVer};

const MAX_RELEASE_JSON_BYTES: u64 = 1024 * 1024;
const MAX_RELEASES_LIST_JSON_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    #[serde(alias = "stable")]
    Beta,
    Nightly,
}

impl UpdateChannel {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "nightly" | "canary" | "dev" => Self::Nightly,
            _ => Self::Beta,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Beta => "beta",
            Self::Nightly => "nightly",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Beta => "Beta",
            Self::Nightly => "Nightly",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub body: String,
    pub prerelease: bool,
    pub channel: UpdateChannel,
    pub commit: Option<String>,
    pub published_at: Option<String>,
    pub platform_asset_name: Option<String>,
    pub platform_asset_url: Option<String>,
    #[serde(default)]
    pub archive_asset_name: Option<String>,
    #[serde(default)]
    pub archive_asset_url: Option<String>,
    pub checksums_url: Option<String>,
    #[serde(default)]
    pub supported_phoenix_version: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

pub fn expected_release_asset_pattern() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos-universal"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(unix, not(target_os = "macos"), target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(unix, not(target_os = "macos"), target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
}

/// Returns `true` when `name` is a safe platform archive asset for in-place self-updating
/// (`.tar.gz` on macOS/Linux, `.zip` on Windows).
pub fn is_platform_archive_asset(name: &str) -> bool {
    if validate_release_asset_name(name).is_err() || !name.contains(expected_release_asset_pattern())
    {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        name.ends_with(".zip")
    }
    #[cfg(not(target_os = "windows"))]
    {
        name.ends_with(".tar.gz")
    }
}

/// Returns `true` when `name` is a safe standalone installer asset for the current platform
/// (`.dmg` on macOS, `.exe` on Windows, `PhencordInstaller-*` non-archive binary on Linux).
pub fn is_standalone_installer_asset(name: &str) -> bool {
    if validate_release_asset_name(name).is_err() || !name.contains(expected_release_asset_pattern())
    {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        name.ends_with(".dmg")
    }
    #[cfg(target_os = "windows")]
    {
        name.ends_with(".exe")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        name.starts_with("PhencordInstaller-")
            && !name.ends_with(".tar.gz")
            && !name.ends_with(".zip")
            && !name.ends_with(".sha256")
    }
}

fn build_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .redirects(0)
        .user_agent(concat!("Phencord/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Extracts a 7..40 hex commit SHA from nightly release metadata (`Commit: <sha>` in body
/// or `(<sha>)` / `nightly-<sha>` in release name or tag).
pub fn extract_nightly_commit(tag_name: &str, name: &str, body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("Commit:")
            .or_else(|| trimmed.strip_prefix("commit:"))
            .or_else(|| trimmed.strip_prefix("- Commit:"))
            .map(str::trim);
        if let Some(val) = rest {
            let tok = val
                .trim_matches('`')
                .split(|c: char| !c.is_ascii_hexdigit())
                .next()
                .unwrap_or("");
            if tok.len() >= 7 && tok.len() <= 40 {
                return Some(tok[..7].to_ascii_lowercase());
            }
        }
    }
    for source in [name, tag_name] {
        for raw_tok in source.split(|c: char| !c.is_ascii_hexdigit()) {
            if raw_tok.len() >= 7
                && raw_tok.len() <= 40
                && raw_tok.bytes().any(|b| b.is_ascii_alphabetic())
            {
                return Some(raw_tok[..7].to_ascii_lowercase());
            }
        }
    }
    None
}

fn gh_release_to_info(gh: GhRelease, channel: UpdateChannel) -> Result<ReleaseInfo> {
    validate_github_url(&gh.html_url)?;

    let commit = if channel == UpdateChannel::Nightly {
        extract_nightly_commit(&gh.tag_name, &gh.name, &gh.body)
    } else {
        None
    };

    let version = if channel == UpdateChannel::Nightly {
        if parse_semver(&gh.tag_name).is_some() {
            gh.tag_name.trim_start_matches(['v', 'V']).to_owned()
        } else if let Some(ref sha) = commit {
            format!("nightly-{sha}")
        } else if let Some(ref pub_at) = gh.published_at {
            let date = pub_at.split('T').next().unwrap_or("latest");
            format!("nightly-{date}")
        } else {
            gh.tag_name.clone()
        }
    } else {
        gh.tag_name.trim_start_matches(['v', 'V']).to_owned()
    };

    let pat = expected_release_asset_pattern();
    let mut platform_asset_name = None;
    let mut platform_asset_url = None;
    let mut archive_asset_name = None;
    let mut archive_asset_url = None;
    let mut checksums_url = None;

    for a in gh.assets {
        if a.name == "checksums.sha256" {
            validate_github_url(&a.browser_download_url)?;
            checksums_url = Some(a.browser_download_url);
        } else if a.name.contains(pat) && !a.name.ends_with(".sha256") {
            validate_release_asset_name(&a.name)?;
            validate_github_url(&a.browser_download_url)?;
            if is_platform_archive_asset(&a.name) && archive_asset_name.is_none() {
                archive_asset_name = Some(a.name.clone());
                archive_asset_url = Some(a.browser_download_url.clone());
            }
            // Prefer standalone installer binaries on macOS/Windows/Linux when available alongside archives.
            let is_preferred =
                platform_asset_name.is_none() || is_standalone_installer_asset(&a.name);
            if is_preferred {
                platform_asset_name = Some(a.name);
                platform_asset_url = Some(a.browser_download_url);
            }
        }
    }

    let supported_phoenix_version = extract_supported_phoenix_version(&gh.body);

    Ok(ReleaseInfo {
        version,
        tag_name: gh.tag_name,
        html_url: gh.html_url,
        body: gh.body,
        prerelease: gh.prerelease,
        channel,
        commit,
        published_at: gh.published_at,
        platform_asset_name,
        platform_asset_url,
        archive_asset_name,
        archive_asset_url,
        checksums_url,
        supported_phoenix_version,
    })
}

fn select_beta_release(releases: Vec<GhRelease>) -> Option<GhRelease> {
    releases
        .into_iter()
        .filter(|r| !r.draft && !is_nightly_tag(&r.tag_name))
        .filter_map(|r| {
            let sv = parse_semver(&r.tag_name)?;
            Some((sv, r))
        })
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

fn select_nightly_release(releases: Vec<GhRelease>) -> Option<GhRelease> {
    let mut best_semver: Option<(SemVer, GhRelease)> = None;
    let mut legacy_fallback: Option<GhRelease> = None;

    for r in releases
        .into_iter()
        .filter(|r| !r.draft && is_nightly_tag(&r.tag_name))
    {
        if let Some(sv) = parse_semver(&r.tag_name) {
            let replace = best_semver.as_ref().is_none_or(|(cur, _)| sv > *cur);
            if replace {
                best_semver = Some((sv, r));
            }
        } else if legacy_fallback.is_none() {
            legacy_fallback = Some(r);
        }
    }

    best_semver.map(|(_, r)| r).or(legacy_fallback)
}

/// Returns `true` when `rel` represents a newer build for `channel` than the running binary.
pub fn is_update_available(
    current_version: &str,
    current_commit: &str,
    current_build_channel: &str,
    channel: UpdateChannel,
    rel: &ReleaseInfo,
) -> bool {
    match channel {
        UpdateChannel::Nightly => {
            if rel.channel != UpdateChannel::Nightly && !is_nightly_tag(&rel.tag_name) {
                return false;
            }
            if let (Some(cur), Some(cand)) =
                (parse_semver(current_version), parse_semver(&rel.version))
            {
                if cand < cur {
                    return false;
                }
            }
            if !current_build_channel.eq_ignore_ascii_case("nightly") {
                return true;
            }
            match (rel.commit.as_deref(), current_commit.trim()) {
                (Some(remote), local) if !local.is_empty() => {
                    let r = &remote[..remote.len().min(7)];
                    let l = &local[..local.len().min(7)];
                    !r.eq_ignore_ascii_case(l)
                }
                _ => true,
            }
        }
        UpdateChannel::Beta => {
            // Beta channel must never notify or update to a Nightly release.
            if rel.channel == UpdateChannel::Nightly
                || is_nightly_tag(&rel.tag_name)
                || is_nightly_tag(&rel.version)
            {
                return false;
            }
            if current_build_channel.eq_ignore_ascii_case("nightly") {
                return true;
            }
            is_newer_semver(current_version, &rel.version)
        }
    }
}

/// Validates that `rel` is an allowed update target and refuses accidental downgrades.
pub fn ensure_update_target(
    current_version: &str,
    current_commit: &str,
    current_build_channel: &str,
    channel: UpdateChannel,
    rel: &ReleaseInfo,
) -> Result<()> {
    if is_update_available(
        current_version,
        current_commit,
        current_build_channel,
        channel,
        rel,
    ) {
        return Ok(());
    }
    bail!(
        "Already up to date (latest {} release {} is not newer than v{current_version})",
        channel.label(),
        rel.version
    );
}

fn is_api_fallback_status(code: u16) -> bool {
    matches!(code, 403 | 429 | 500..=599)
}

fn fetch_github_api_or_fallback(
    agent: &ureq::Agent,
    url: &str,
    context_msg: &str,
) -> Result<Option<ureq::Response>> {
    match agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(resp) => Ok(Some(resp)),
        Err(ureq::Error::Status(code, _)) if is_api_fallback_status(code) => Ok(None),
        Err(err) => Err(err).with_context(|| context_msg.to_owned()),
    }
}

fn fetch_latest_non_nightly_release(agent: &ureq::Agent, repo: &str) -> Result<GhRelease> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let ctx = format!("GitHub beta release check failed for {repo}");
    let Some(resp) = fetch_github_api_or_fallback(agent, &url, &ctx)? else {
        return web_fallback::fetch_release_via_web(agent, repo, UpdateChannel::Beta);
    };
    if !(200..300).contains(&resp.status()) {
        bail!("GitHub release check returned HTTP {}", resp.status());
    }
    let limited = resp.into_reader().take(MAX_RELEASE_JSON_BYTES);
    let gh: GhRelease = serde_json::from_reader(limited)
        .context("failed to parse GitHub release JSON (or response exceeded 1 MiB)")?;
    if gh.draft || is_nightly_tag(&gh.tag_name) {
        bail!("no published beta release found on GitHub");
    }
    Ok(gh)
}

/// Fetches the latest GitHub release metadata for `owner/repo` on the requested `channel`.
/// Falls back to `github.com` web feeds when `api.github.com` is rate-limited (HTTP 403/429).
pub fn check_release(repo: &str, channel: UpdateChannel) -> Result<ReleaseInfo> {
    if !crate::github_updates_enabled(repo) {
        bail!(crate::LOCAL_BUILD_NOTICE);
    }
    validate_github_repo(repo)?;
    let agent = build_http_agent();

    match channel {
        UpdateChannel::Beta => {
            let url = format!("https://api.github.com/repos/{repo}/releases?per_page=100");
            let ctx = format!("GitHub beta release check failed for {repo}");
            let Some(resp) = fetch_github_api_or_fallback(&agent, &url, &ctx)? else {
                let gh = web_fallback::fetch_release_via_web(&agent, repo, UpdateChannel::Beta)?;
                return gh_release_to_info(gh, UpdateChannel::Beta);
            };
            if !(200..300).contains(&resp.status()) {
                bail!("GitHub beta release check returned HTTP {}", resp.status());
            }
            let limited = resp.into_reader().take(MAX_RELEASES_LIST_JSON_BYTES);
            let releases: Vec<GhRelease> = serde_json::from_reader(limited)
                .context("failed to parse GitHub releases list (or response exceeded 4 MiB)")?;
            let best = match select_beta_release(releases) {
                Some(r) => r,
                None => fetch_latest_non_nightly_release(&agent, repo)
                    .context("no published beta SemVer release found on GitHub")?,
            };
            gh_release_to_info(best, UpdateChannel::Beta)
        }
        UpdateChannel::Nightly => {
            let url = format!("https://api.github.com/repos/{repo}/releases?per_page=30");
            let ctx = format!("GitHub nightly release check failed for {repo}");
            let Some(resp) = fetch_github_api_or_fallback(&agent, &url, &ctx)? else {
                let gh =
                    web_fallback::fetch_release_via_web(&agent, repo, UpdateChannel::Nightly)?;
                return gh_release_to_info(gh, UpdateChannel::Nightly);
            };
            if !(200..300).contains(&resp.status()) {
                bail!(
                    "GitHub nightly release check returned HTTP {}",
                    resp.status()
                );
            }
            let limited = resp.into_reader().take(MAX_RELEASES_LIST_JSON_BYTES);
            let releases: Vec<GhRelease> = serde_json::from_reader(limited)
                .context("failed to parse GitHub releases list (or response exceeded 4 MiB)")?;
            let best = select_nightly_release(releases)
                .context("no published nightly release found on GitHub")?;
            gh_release_to_info(best, UpdateChannel::Nightly)
        }
    }
}

/// Fetches the latest Beta GitHub release metadata for `owner/repo`.
pub fn check_latest_release(repo: &str) -> Result<ReleaseInfo> {
    check_release(repo, UpdateChannel::Beta)
}
