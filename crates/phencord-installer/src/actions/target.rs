use std::env;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use phencord_common::PhencordPaths;
use phencord_sigscan::patcher;
use phencord_updater::CURRENT_VERSION;

use super::payload::has_bundled_loader;
use super::{DetectedInstall, EnvSnapshot};

#[derive(Clone, Debug)]
pub struct ValidatedPhoenixTarget {
    #[cfg(not(target_os = "macos"))]
    pub canon_app: PathBuf,
    pub canon_exe: PathBuf,
    #[cfg(target_os = "macos")]
    pub macos_bundle: PathBuf,
}

fn read_magic(path: &Path) -> Result<[u8; 4]> {
    let mut f = fs::File::open(path)
        .with_context(|| format!("Failed to open file {}", path.display()))?;
    let mut magic = [0u8; 4];
    let n = f.read(&mut magic)?;
    if n < 4 {
        bail!("File {} is too small to be a valid executable", path.display());
    }
    Ok(magic)
}

#[cfg(target_os = "macos")]
fn is_macho_magic(magic: [u8; 4]) -> bool {
    let le = u32::from_le_bytes(magic);
    matches!(le, 0xfeed_facf | 0xcffa_edfe | 0xcafe_babe | 0xbeba_feca)
}

/// Strictly validates that `app_path` refers to a genuine Discord Phoenix / Discord Development
/// bundle or executable, blocking arbitrary binaries, scripts, and symlink tricks.
pub fn validate_phoenix_target(app_path: &Path) -> Result<ValidatedPhoenixTarget> {
    if app_path.as_os_str().is_empty() {
        bail!("Discord Phoenix path is empty");
    }
    if app_path.to_string_lossy().contains('\0') {
        bail!("Invalid Discord Phoenix path");
    }
    for comp in app_path.components() {
        if matches!(comp, Component::ParentDir) {
            bail!(
                "Discord Phoenix path cannot contain '..': {}",
                app_path.display()
            );
        }
    }

    let canon_app = fs::canonicalize(app_path)
        .with_context(|| format!("Discord Phoenix path not found: {}", app_path.display()))?;
    let exe = patcher::resolve_executable(&canon_app)?;
    let canon_exe = fs::canonicalize(&exe)
        .with_context(|| format!("Executable not found: {}", exe.display()))?;

    if !canon_exe.is_file() {
        bail!("Target path is not a regular file: {}", canon_exe.display());
    }
    if canon_app.is_dir() {
        if !canon_exe.starts_with(&canon_app) {
            bail!(
                "Executable {} escapes target directory {}",
                canon_exe.display(),
                canon_app.display()
            );
        }
    } else if canon_exe != canon_app
        && !canon_app
            .parent()
            .is_some_and(|dir| canon_exe.starts_with(dir))
    {
        bail!(
            "Executable {} escapes target root {}",
            canon_exe.display(),
            canon_app.display()
        );
    }

    let exe_name = canon_exe
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid executable filename")?;

    #[cfg(target_os = "macos")]
    {
        if !matches!(exe_name, "Discord Development" | "Discord") {
            bail!(
                "Only Discord Phoenix / Discord Development apps are allowed (got '{}')",
                exe_name
            );
        }
        let macos_dir = canon_exe
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("MacOS"))
            .context("Executable must reside inside Contents/MacOS of a .app bundle")?;
        let contents_dir = macos_dir
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("Contents"))
            .context("Invalid .app bundle structure (missing Contents)")?;
        let bundle_dir = contents_dir
            .parent()
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
            .context("Executable must reside inside a .app bundle")?;
        let bundle_name = bundle_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !bundle_name.starts_with("discord") {
            bail!(
                "Only Discord*.app bundles are allowed (got '{}')",
                bundle_dir.display()
            );
        }
        if !contents_dir.join("Info.plist").is_file() {
            bail!("Missing Contents/Info.plist in {}", bundle_dir.display());
        }
        let magic = read_magic(&canon_exe)?;
        if !is_macho_magic(magic) {
            bail!(
                "File {} is not a valid Mach-O executable",
                canon_exe.display()
            );
        }
        let macos_bundle = bundle_dir.to_path_buf();
        Ok(ValidatedPhoenixTarget {
            canon_exe,
            macos_bundle,
        })
    }

    #[cfg(target_os = "windows")]
    {
        if !exe_name.eq_ignore_ascii_case("DiscordDevelopment.exe")
            && !exe_name.eq_ignore_ascii_case("DiscordPhoenix.exe")
        {
            bail!(
                "Only DiscordDevelopment.exe / DiscordPhoenix.exe is allowed (got '{}')",
                exe_name
            );
        }
        let magic = read_magic(&canon_exe)?;
        if &magic[..2] != b"MZ" {
            bail!(
                "File {} is not a valid PE executable",
                canon_exe.display()
            );
        }
        Ok(ValidatedPhoenixTarget {
            canon_app,
            canon_exe,
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if !matches!(
            exe_name,
            "DiscordDevelopment" | "DiscordPhoenix" | "discord-phoenix"
        ) {
            bail!(
                "Only DiscordDevelopment / DiscordPhoenix / discord-phoenix is allowed (got '{}')",
                exe_name
            );
        }
        let magic = read_magic(&canon_exe)?;
        let is_elf = &magic == b"\x7fELF";
        let is_phencord_wrapper = if !is_elf {
            let mut orig_os = canon_exe.as_os_str().to_os_string();
            orig_os.push(".phencord-orig");
            let orig = PathBuf::from(orig_os);
            orig.is_file()
                && read_magic(&orig).is_ok_and(|m| &m == b"\x7fELF")
                && fs::read_to_string(&canon_exe)
                    .is_ok_and(|s| s.starts_with("#!/bin/sh\n") && s.contains("libphencord.so"))
        } else {
            false
        };
        if !is_elf && !is_phencord_wrapper {
            bail!(
                "File {} is not a valid Discord Phoenix ELF binary",
                canon_exe.display()
            );
        }
        Ok(ValidatedPhoenixTarget {
            canon_app,
            canon_exe,
        })
    }
}

pub(super) fn push_install_if_unique(
    found: &mut Vec<DetectedInstall>,
    seen: &mut std::collections::HashSet<PathBuf>,
    label: &str,
    path: PathBuf,
    is_managed: bool,
) {
    if !path.exists() {
        return;
    }
    let Ok(validated) = validate_phoenix_target(&path) else {
        return;
    };
    if seen.insert(validated.canon_exe) {
        let patched = patcher::is_patched(&path);
        found.push(DetectedInstall {
            label: label.to_owned(),
            path: path.display().to_string(),
            is_patched: patched,
            is_managed,
        });
    }
}

pub fn find_all_phoenix_installs() -> Vec<DetectedInstall> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut push_if_valid = |label: &str, path: PathBuf, is_managed: bool| {
        push_install_if_unique(&mut found, &mut seen, label, path, is_managed);
    };

    if let Ok(paths) = PhencordPaths::resolve() {
        let managed = paths.root.join("phoenix");
        #[cfg(target_os = "macos")]
        {
            let inner = managed.join("Discord Development.app");
            if inner.exists() {
                push_if_valid("Discord Phoenix (Downloaded)", inner, true);
            } else {
                push_if_valid("Discord Phoenix (Downloaded)", managed, true);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            push_if_valid("Discord Phoenix (Downloaded)", managed, true);
        }
    }

    #[cfg(target_os = "macos")]
    {
        push_if_valid(
            "Discord Development (Phoenix)",
            PathBuf::from("/Applications/Discord Development.app"),
            false,
        );
        push_if_valid(
            "Discord Phoenix",
            PathBuf::from("/Applications/Discord Phoenix.app"),
            false,
        );
        if let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty()) {
            let home = PathBuf::from(home);
            push_if_valid(
                "Discord Development (User)",
                home.join("Applications/Discord Development.app"),
                false,
            );
            push_if_valid(
                "Discord Phoenix (User)",
                home.join("Applications/Discord Phoenix.app"),
                false,
            );
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local) = env::var_os("LOCALAPPDATA").filter(|l| !l.is_empty()) {
            let local = PathBuf::from(local);
            let dev_dir = local.join("DiscordDevelopment");
            push_if_valid(
                "Discord Development (Phoenix)",
                dev_dir.join("DiscordDevelopment.exe"),
                false,
            );
            if let Ok(rd) = fs::read_dir(&dev_dir) {
                let mut app_dirs: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_dir()
                            && p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.starts_with("app-"))
                    })
                    .collect();
                app_dirs.sort();
                app_dirs.reverse();
                for dir in app_dirs {
                    push_if_valid(
                        "Discord Development (Phoenix)",
                        dir.join("DiscordDevelopment.exe"),
                        false,
                    );
                }
            }
            push_if_valid(
                "Discord Phoenix",
                local.join("DiscordPhoenix/DiscordDevelopment.exe"),
                false,
            );
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(home) = env::var_os("HOME").filter(|h| !h.is_empty()) {
            let opt = PathBuf::from(home).join(".local/opt/discord-phoenix");
            push_if_valid(
                "Discord Phoenix",
                opt.join("bin/discord-phoenix"),
                false,
            );
            push_if_valid(
                "Discord Phoenix",
                opt.join("bin/DiscordDevelopment"),
                false,
            );
        }
        push_if_valid(
            "Discord Development",
            PathBuf::from("/opt/discord-development/bin/discord-phoenix"),
            false,
        );
        push_if_valid(
            "Discord Development",
            PathBuf::from("/opt/discord-development/DiscordDevelopment"),
            false,
        );
    }

    found
}

pub fn collect_snapshot() -> Result<EnvSnapshot> {
    let paths = PhencordPaths::resolve()?;
    Ok(EnvSnapshot {
        version: CURRENT_VERSION.to_owned(),
        os: env::consts::OS.to_owned(),
        arch: env::consts::ARCH.to_owned(),
        phencord_home: paths.root.display().to_string(),
        installs: find_all_phoenix_installs(),
        has_loader: has_bundled_loader(),
    })
}
