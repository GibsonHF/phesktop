use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use phencord_updater::{
    current_discord_arch, current_discord_platform, download_and_extract_phoenix,
    fetch_phoenix_manifest_for_channel, PhoenixManifest,
};
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = ".phencord-install.json";
const RELEASE_CHANNEL: &str = "stable";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallState {
    pub version: String,
    pub sha256: String,
    pub channel: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    Available { installed: String, latest: String },
}

pub fn default_install_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .context("HOME environment variable is not set")?;
    Ok(PathBuf::from(home).join(".local/opt/discord-phoenix"))
}

pub fn read_state(dir: &Path) -> Result<Option<InstallState>> {
    let path = dir.join(STATE_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let state = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    Ok(Some(state))
}

fn write_state(dir: &Path, state: &InstallState) -> Result<()> {
    let path = dir.join(STATE_FILE);
    let mut payload = serde_json::to_string_pretty(state)?;
    payload.push('\n');
    fs::write(&path, payload).with_context(|| format!("failed to write {}", path.display()))
}

pub fn update_status(state: &InstallState, manifest: &PhoenixManifest) -> UpdateStatus {
    if state.sha256.eq_ignore_ascii_case(&manifest.sha256) {
        UpdateStatus::UpToDate
    } else {
        UpdateStatus::Available {
            installed: state.version.clone(),
            latest: manifest.version.clone(),
        }
    }
}

fn ensure_replaceable(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    if dir.join(STATE_FILE).exists() {
        return Ok(());
    }
    let is_empty = fs::read_dir(dir)
        .with_context(|| format!("failed to read {}", dir.display()))?
        .next()
        .is_none();
    if is_empty {
        return Ok(());
    }
    bail!(
        "{} exists and was not created by Phencord; refusing to replace it",
        dir.display()
    );
}

fn fetch_stable_manifest() -> Result<PhoenixManifest> {
    fetch_phoenix_manifest_for_channel(
        current_discord_platform(),
        current_discord_arch(),
        RELEASE_CHANNEL,
    )
}

fn install_manifest(manifest: &PhoenixManifest, dir: &Path) -> Result<()> {
    println!(
        "Downloading Discord Phoenix v{} ({:.1} MiB), verifying SHA-256 before extracting...",
        manifest.version,
        manifest.size as f64 / (1024.0 * 1024.0)
    );
    download_and_extract_phoenix(manifest, dir)?;
    write_state(
        dir,
        &InstallState {
            version: manifest.version.clone(),
            sha256: manifest.sha256.clone(),
            channel: RELEASE_CHANNEL.to_owned(),
        },
    )?;
    println!(
        "Discord Phoenix v{} installed at {}",
        manifest.version,
        dir.display()
    );
    Ok(())
}

pub fn cmd_install_phoenix(dir_arg: Option<PathBuf>) -> Result<()> {
    let dir = match dir_arg {
        Some(dir) => dir,
        None => default_install_dir()?,
    };
    if let Some(state) = read_state(&dir)? {
        bail!(
            "Discord Phoenix v{} is already installed at {}; use `phencord update-phoenix`",
            state.version,
            dir.display()
        );
    }
    ensure_replaceable(&dir)?;
    println!("Checking the official stable manifest...");
    let manifest = fetch_stable_manifest()?;
    install_manifest(&manifest, &dir)
}

pub fn cmd_update_phoenix(
    dir_arg: Option<PathBuf>,
    check_only: bool,
    assume_yes: bool,
) -> Result<()> {
    let dir = match dir_arg {
        Some(dir) => dir,
        None => default_install_dir()?,
    };
    let Some(state) = read_state(&dir)? else {
        bail!(
            "no Phencord-managed Discord Phoenix at {}; run `phencord install-phoenix` first",
            dir.display()
        );
    };
    println!("Checking the official stable manifest...");
    let manifest = fetch_stable_manifest()?;
    match update_status(&state, &manifest) {
        UpdateStatus::UpToDate => {
            println!("Discord Phoenix v{} is up to date.", state.version);
            Ok(())
        }
        UpdateStatus::Available { installed, latest } => {
            println!("Update available: v{installed} -> v{latest}");
            if check_only {
                return Ok(());
            }
            if !assume_yes && !confirm("Download and install it now?")? {
                println!("Not updated.");
                return Ok(());
            }
            install_manifest(&manifest, &dir)
        }
    }
}

fn confirm(question: &str) -> Result<bool> {
    if !io::stdin().is_terminal() {
        bail!("cannot prompt without a terminal; rerun with --yes to confirm");
    }
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

#[cfg(test)]
#[path = "phoenix_install_tests.rs"]
mod tests;
