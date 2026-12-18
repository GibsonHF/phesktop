#[cfg(not(target_os = "macos"))]
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_updater::{
    check_release, download_verified_release_asset, ensure_update_target,
    is_standalone_installer_asset, is_update_available, ReleaseInfo, UpdateChannel, BUILD_CHANNEL,
    BUILD_COMMIT, CURRENT_VERSION,
};

static UPDATE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns `true` only when `rel` carries a verified standalone installer binary for this platform
/// alongside `checksums.sha256` (never allowing `.tar.gz`/`.zip` archive fallbacks to self-update).
pub(super) fn can_self_update_release(rel: &ReleaseInfo) -> bool {
    rel.platform_asset_url.is_some()
        && rel.checksums_url.is_some()
        && rel
            .platform_asset_name
            .as_deref()
            .is_some_and(is_standalone_installer_asset)
}

/// Resolves `asset_name` strictly inside `paths.cache_dir` via `PhencordPaths::resolve_contained`,
/// rejecting traversal, non-plain filenames, and symlinks (both intra-root and escaping).
#[cfg(any(not(target_os = "macos"), test))]
pub(super) fn resolve_contained_cache_asset(
    paths: &PhencordPaths,
    asset_name: &str,
) -> Result<PathBuf> {
    phencord_updater::validate_release_asset_name(asset_name)?;
    let canon_cache = paths
        .resolve_contained("cache")
        .context("Refusing to use cache directory outside Phencord home")?;
    let candidate = canon_cache.join(asset_name);
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if meta.file_type().is_symlink() {
            bail!(
                "Refusing to overwrite symlink in cache directory: {}",
                candidate.display()
            );
        }
    }
    let resolved = paths
        .resolve_contained(&format!("cache/{asset_name}"))
        .with_context(|| {
            format!("Refusing to write release asset outside cache directory: {asset_name}")
        })?;
    if resolved.parent() != Some(canon_cache.as_path()) {
        bail!(
            "Refusing to write release asset outside cache directory: {}",
            resolved.display()
        );
    }
    Ok(resolved)
}

/// Creates a unique exclusive temporary file in `dir` via `OpenOptions::create_new(true)` so
/// pre-existing symlinks or races cannot redirect the write.
pub(super) fn write_exclusive_temp(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    bytes: &[u8],
    #[cfg_attr(not(unix), allow(unused_variables))] executable: bool,
) -> Result<PathBuf> {
    let pid = std::process::id();
    let seq = UPDATE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{prefix}-{pid}-{seq}{suffix}"));

    let write_res = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(if executable { 0o755 } else { 0o600 });
        }
        let mut f = opts
            .open(&tmp_path)
            .with_context(|| format!("Failed to create temporary file {}", tmp_path.display()))?;
        f.write_all(bytes)
            .with_context(|| format!("Failed to write {}", tmp_path.display()))?;
        f.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if executable { 0o755 } else { 0o600 };
            let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode));
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(tmp_path)
}

/// Validates an external URL strictly before passing it to the OS URL opener.
/// Requires `https://`, rejects leading `-`, control characters, whitespace, quotes,
/// and shell / `cmd.exe` metacharacters (`&`, `|`, `^`, `%`, etc.).
pub fn validate_external_url(url: &str) -> Result<()> {
    if url.is_empty() || url.len() > 2048 {
        bail!("Invalid URL length");
    }
    if url.starts_with('-') {
        bail!("URL cannot start with '-'");
    }
    if !url.starts_with("https://") {
        bail!("Only https:// URLs are allowed");
    }
    for c in url.chars() {
        if !c.is_ascii()
            || c.is_control()
            || c.is_whitespace()
            || matches!(
                c,
                '"' | '\''
                    | '`'
                    | '&'
                    | '|'
                    | '^'
                    | '%'
                    | '<'
                    | '>'
                    | ';'
                    | '$'
                    | '\\'
                    | '('
                    | ')'
                    | '{'
                    | '}'
            )
        {
            bail!("URL contains a disallowed character");
        }
    }

    let rest = &url["https://".len()..];
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..host_end];
    if authority.is_empty() || authority.contains('@') {
        bail!("Invalid URL host");
    }
    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        bail!("Invalid URL domain");
    }
    if let Some(port) = port_opt {
        if port.is_empty() || port.parse::<u16>().ok().filter(|&p| p > 0).is_none() {
            bail!("Invalid URL port");
        }
    }
    Ok(())
}

fn spawn_url_opener(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .arg("--")
            .arg(url)
            .spawn()
            .context("Failed to execute /usr/bin/open")?;
    }
    #[cfg(target_os = "windows")]
    {
        let rundll = env::var_os("SystemRoot")
            .map(|sr| PathBuf::from(sr).join("System32").join("rundll32.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("rundll32.exe"));
        Command::new(rundll)
            .arg("url.dll,FileProtocolHandler")
            .arg(url)
            .spawn()
            .context("Failed to open URL via rundll32")?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // `xdg-open` does not accept `--`; `validate_external_url` already enforces `https://`.
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .context("Failed to execute xdg-open")?;
    }
    Ok(())
}

pub fn open_external_url(url: &str) -> Result<()> {
    validate_external_url(url)?;
    spawn_url_opener(url)
}

/// Removes any leftover `.old` executable left behind by a previous Windows self-update.
pub fn cleanup_old_installer_backup() {
    #[cfg(target_os = "windows")]
    if let Ok(exe) = env::current_exe() {
        let clean = phencord_common::windows_shell::strip_verbatim_prefix(&exe);
        let mut old_name = clean.as_os_str().to_os_string();
        old_name.push(".old");
        let old_path = PathBuf::from(old_name);
        if old_path.is_file() {
            let _ = fs::remove_file(old_path);
        }
    }
}

pub struct SelfUpdateOutcome {
    pub relaunched: bool,
    pub message: String,
    pub detail: String,
}

/// Downloads and SHA-256-verifies the latest Phencord Installer for this platform,
/// then atomically replaces and relaunches the installer automatically (including mounting,
/// swapping, unmounting, and relaunching from `.dmg` on macOS).
pub fn self_update_installer() -> Result<SelfUpdateOutcome> {
    let paths = PhencordPaths::resolve()?;
    paths.ensure_dirs()?;
    let cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
    let channel = UpdateChannel::parse(&cfg.updates.channel);
    let rel = check_release(&cfg.updates.github_repo, channel)?;
    ensure_update_target(CURRENT_VERSION, BUILD_COMMIT, BUILD_CHANNEL, channel, &rel)?;
    if !can_self_update_release(&rel) {
        bail!("Release does not contain a verified standalone installer for this platform");
    }
    let (asset_name, bytes) = download_verified_release_asset(&rel)?;
    if !is_standalone_installer_asset(&asset_name) {
        bail!("Refusing to self-update from non-installer release asset: {asset_name}");
    }

    #[cfg(target_os = "macos")]
    {
        super::macos_self_update::install_and_relaunch_from_dmg(&paths, &bytes, &rel.version)
    }

    #[cfg(target_os = "windows")]
    {
        let cur_exe = phencord_common::windows_shell::strip_verbatim_prefix(
            &env::current_exe().context("Cannot resolve current installer path")?,
        );
        if let Some(dir) = cur_exe.parent() {
            if let Ok(tmp_path) =
                write_exclusive_temp(dir, "phencord-update", ".exe", &bytes, true)
            {
                let mut old_os = cur_exe.as_os_str().to_os_string();
                old_os.push(".old");
                let old_path = PathBuf::from(old_os);
                let _ = fs::remove_file(&old_path);
                if fs::rename(&cur_exe, &old_path).is_ok() {
                    if fs::rename(&tmp_path, &cur_exe).is_ok() {
                        Command::new(&cur_exe)
                            .spawn()
                            .context("Updated installer saved, but failed to launch it")?;
                        return Ok(SelfUpdateOutcome {
                            relaunched: true,
                            message: format!("Updated installer to v{}.", rel.version),
                            detail: cur_exe.display().to_string(),
                        });
                    }
                    // Roll back original exe name if swap failed.
                    let _ = fs::rename(&old_path, &cur_exe);
                }
                let _ = fs::remove_file(&tmp_path);
            }
        }
        // Fallback when current folder is read-only: save verified exe in cache and launch it.
        let fallback = resolve_contained_cache_asset(&paths, &asset_name)?;
        let tmp_fb =
            write_exclusive_temp(&paths.cache_dir, "phencord-update", ".exe.tmp", &bytes, true)?;
        let _ = fs::remove_file(&fallback);
        if let Err(err) = fs::rename(&tmp_fb, &fallback) {
            let _ = fs::remove_file(&tmp_fb);
            return Err(err).with_context(|| format!("Failed to save {}", fallback.display()));
        }
        let clean_fb = phencord_common::windows_shell::strip_verbatim_prefix(&fallback);
        Command::new(&clean_fb)
            .spawn()
            .context("Failed to launch updated installer")?;
        Ok(SelfUpdateOutcome {
            relaunched: true,
            message: format!("Updated installer to v{}.", rel.version),
            detail: clean_fb.display().to_string(),
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let cur_exe = env::current_exe().context("Cannot resolve current installer path")?;
        if let Some(dir) = cur_exe.parent() {
            if let Ok(tmp_path) =
                write_exclusive_temp(dir, "phencord-update", ".tmp", &bytes, true)
            {
                if fs::rename(&tmp_path, &cur_exe).is_ok() {
                    Command::new(&cur_exe)
                        .spawn()
                        .context("Updated installer saved, but failed to launch it")?;
                    return Ok(SelfUpdateOutcome {
                        relaunched: true,
                        message: format!("Updated installer to v{}.", rel.version),
                        detail: cur_exe.display().to_string(),
                    });
                }
                let _ = fs::remove_file(&tmp_path);
            }
        }
        let fallback = resolve_contained_cache_asset(&paths, &asset_name)?;
        let tmp_fb =
            write_exclusive_temp(&paths.cache_dir, "phencord-update", ".tmp", &bytes, true)?;
        if let Err(err) = fs::rename(&tmp_fb, &fallback) {
            let _ = fs::remove_file(&tmp_fb);
            return Err(err).with_context(|| format!("Failed to save {}", fallback.display()));
        }
        Command::new(&fallback)
            .spawn()
            .context("Failed to launch updated installer")?;
        Ok(SelfUpdateOutcome {
            relaunched: true,
            message: format!("Updated installer to v{}.", rel.version),
            detail: fallback.display().to_string(),
        })
    }
}

pub fn check_updates_summary() -> Result<serde_json::Value> {
    let paths = PhencordPaths::resolve()?;
    let cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
    let channel = UpdateChannel::parse(&cfg.updates.channel);
    let rel = check_release(&cfg.updates.github_repo, channel)?;
    let has_update = is_update_available(
        CURRENT_VERSION,
        BUILD_COMMIT,
        BUILD_CHANNEL,
        channel,
        &rel,
    );
    Ok(serde_json::json!({
        "current": CURRENT_VERSION,
        "channel": channel.as_str(),
        "latest": rel.version,
        "has_update": has_update,
        "url": rel.html_url,
        "can_self_update": can_self_update_release(&rel),
    }))
}
