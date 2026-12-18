use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use phencord_common::PhencordPaths;

use super::update::{write_exclusive_temp, SelfUpdateOutcome};

const INSTALLER_BUNDLE_NAME: &str = "Phencord Installer.app";
const INSTALLER_EXE_NAME: &str = "phencord-installer";
const MAX_COPY_DEPTH: usize = 64;

static MACOS_UPDATE_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tag() -> String {
    let seq = MACOS_UPDATE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

struct TempDirGuard {
    path: PathBuf,
    active: bool,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

struct DmgMountGuard {
    dmg_path: PathBuf,
    mount_dir: PathBuf,
    mounted: bool,
    cleaned: bool,
}

impl DmgMountGuard {
    fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        if self.mounted {
            let ok = Command::new("/usr/bin/hdiutil")
                .args(["detach", "-quiet"])
                .arg(&self.mount_dir)
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                let _ = Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-force", "-quiet"])
                    .arg(&self.mount_dir)
                    .status();
            }
            self.mounted = false;
        }
        let _ = fs::remove_dir_all(&self.mount_dir);
        let _ = fs::remove_file(&self.dmg_path);
    }
}

impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

enum InstallDirErr {
    Fallback(anyhow::Error),
    Fatal(anyhow::Error),
}

fn is_fallback_io_error(err: &io::Error) -> bool {
    // macOS EPERM = 1, EACCES = 13, EROFS = 30.
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
    ) || matches!(err.raw_os_error(), Some(1 | 13 | 30))
}

fn is_macho_magic(path: &Path) -> Result<bool> {
    let mut f = fs::File::open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    let mut magic = [0u8; 4];
    if f.read(&mut magic)? < 4 {
        return Ok(false);
    }
    let le = u32::from_le_bytes(magic);
    Ok(matches!(
        le,
        0xfeed_facf | 0xcffa_edfe | 0xcafe_babe | 0xbeba_feca
    ))
}

fn validate_installer_bundle(bundle: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(bundle)
        .with_context(|| format!("Installer bundle missing at {}", bundle.display()))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        bail!("Installer bundle is not a directory: {}", bundle.display());
    }
    let plist = bundle.join("Contents/Info.plist");
    if !fs::symlink_metadata(&plist).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) {
        bail!("Installer bundle is missing Contents/Info.plist");
    }
    let exe = bundle.join("Contents/MacOS").join(INSTALLER_EXE_NAME);
    if !fs::symlink_metadata(&exe).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) {
        bail!("Installer bundle is missing Contents/MacOS/{INSTALLER_EXE_NAME}");
    }
    if !is_macho_magic(&exe)? {
        bail!("Installer binary in DMG is not a valid Mach-O executable");
    }
    Ok(())
}

fn validate_relative_symlink(rel: &Path, target: &Path) -> io::Result<()> {
    if target.as_os_str().is_empty() || target.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "rejected absolute or empty symlink inside installer bundle",
        ));
    }
    let mut depth: usize = rel
        .parent()
        .map(|p| {
            p.components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .count()
        })
        .unwrap_or(0);
    for comp in target.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                if depth == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "rejected escaping symlink inside installer bundle",
                    ));
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "rejected non-relative symlink inside installer bundle",
                ));
            }
        }
    }
    Ok(())
}

fn copy_bundle_dir(src: &Path, dst: &Path, rel: &Path, depth: usize) -> io::Result<()> {
    if depth > MAX_COPY_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "directory nesting too deep in installer bundle",
        ));
    }
    let src_meta = fs::symlink_metadata(src)?;
    fs::create_dir(dst)?;
    fs::set_permissions(dst, src_meta.permissions())?;

    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let entry_path = entry.path();
        let out_path = dst.join(&name);
        let child_rel = rel.join(&name);
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            let link_target = fs::read_link(&entry_path)?;
            validate_relative_symlink(&child_rel, &link_target)?;
            std::os::unix::fs::symlink(&link_target, &out_path)?;
        } else if ft.is_dir() {
            copy_bundle_dir(&entry_path, &out_path, &child_rel, depth + 1)?;
        } else if ft.is_file() {
            fs::copy(&entry_path, &out_path)?;
        }
    }
    Ok(())
}

/// Extracts the enclosing `.app` bundle path when running from `<bundle>.app/Contents/MacOS/<exe>`.
fn enclosing_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name() != Some(OsStr::new("MacOS")) {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name() != Some(OsStr::new("Contents")) {
        return None;
    }
    let bundle_dir = contents_dir.parent()?;
    if bundle_dir.extension() != Some(OsStr::new("app")) {
        return None;
    }
    Some(bundle_dir.to_path_buf())
}

fn is_readonly_launch_location(bundle_dir: &Path) -> bool {
    let s = bundle_dir.to_string_lossy();
    s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")
}

/// Returns ordered `(apps_dir, bundle_name, create_if_missing)` candidates for replacing the
/// running installer bundle on macOS.
fn resolve_target_candidates(
    current_exe: Option<&Path>,
    home: Option<&OsStr>,
    cache_dir: &Path,
) -> Vec<(PathBuf, OsString, bool)> {
    let mut out: Vec<(PathBuf, OsString, bool)> = Vec::new();
    let mut push_unique = |dir: PathBuf, name: OsString, create_if_missing: bool| {
        if !out.iter().any(|(d, n, _)| d == &dir && n == &name) {
            out.push((dir, name, create_if_missing));
        }
    };

    if let Some(bundle) = current_exe.and_then(enclosing_app_bundle) {
        if !is_readonly_launch_location(&bundle) {
            if let (Some(parent), Some(name)) = (bundle.parent(), bundle.file_name()) {
                push_unique(parent.to_path_buf(), name.to_os_string(), false);
            }
        }
    }

    let default_name = OsString::from(INSTALLER_BUNDLE_NAME);
    push_unique(PathBuf::from("/Applications"), default_name.clone(), false);
    if let Some(h) = home.filter(|v| !v.is_empty()) {
        push_unique(PathBuf::from(h).join("Applications"), default_name.clone(), true);
    }
    push_unique(cache_dir.to_path_buf(), default_name, true);
    out
}

fn try_replace_bundle_in_dir(
    src_bundle: &Path,
    apps_dir: &Path,
    bundle_name: &OsStr,
    create_if_missing: bool,
) -> std::result::Result<PathBuf, InstallDirErr> {
    if create_if_missing {
        if let Err(err) = fs::create_dir_all(apps_dir) {
            return Err(if is_fallback_io_error(&err) {
                InstallDirErr::Fallback(err.into())
            } else {
                InstallDirErr::Fatal(err.into())
            });
        }
    }
    let meta = match fs::metadata(apps_dir) {
        Ok(m) => m,
        Err(err) if is_fallback_io_error(&err) => return Err(InstallDirErr::Fallback(err.into())),
        Err(err) => return Err(InstallDirErr::Fatal(err.into())),
    };
    if !meta.is_dir() {
        return Err(InstallDirErr::Fallback(anyhow::anyhow!(
            "{} is not a directory",
            apps_dir.display()
        )));
    }
    let canon_dir = match fs::canonicalize(apps_dir) {
        Ok(p) => p,
        Err(err) if is_fallback_io_error(&err) => return Err(InstallDirErr::Fallback(err.into())),
        Err(err) => return Err(InstallDirErr::Fatal(err.into())),
    };

    let tag = unique_tag();
    let staged = canon_dir.join(format!(".phencord-installer-new-{tag}.app"));
    let target = canon_dir.join(bundle_name);
    let backup = canon_dir.join(format!(".phencord-installer-old-{tag}.app"));

    let mut staged_guard = TempDirGuard::new(staged.clone());
    if let Err(err) = copy_bundle_dir(src_bundle, &staged, Path::new(""), 0) {
        return Err(if is_fallback_io_error(&err) {
            InstallDirErr::Fallback(err.into())
        } else {
            InstallDirErr::Fatal(err.into())
        });
    }

    let existing_meta = fs::symlink_metadata(&target).ok();
    if existing_meta.is_some() {
        if let Err(err) = fs::rename(&target, &backup) {
            return Err(if is_fallback_io_error(&err) {
                InstallDirErr::Fallback(err.into())
            } else {
                InstallDirErr::Fatal(err.into())
            });
        }
    }

    if let Err(err) = fs::rename(&staged, &target) {
        if existing_meta.is_some() {
            let _ = fs::rename(&backup, &target);
        }
        return Err(if is_fallback_io_error(&err) {
            InstallDirErr::Fallback(err.into())
        } else {
            InstallDirErr::Fatal(err.into())
        });
    }

    staged_guard.disarm();
    if let Some(meta) = existing_meta {
        if meta.file_type().is_symlink() || meta.is_file() {
            let _ = fs::remove_file(&backup);
        } else {
            let _ = fs::remove_dir_all(&backup);
        }
    }
    Ok(target)
}

fn install_bundle_with_candidates(
    src_bundle: &Path,
    candidates: &[(PathBuf, OsString, bool)],
) -> Result<PathBuf> {
    validate_installer_bundle(src_bundle)?;
    let mut last_err: Option<anyhow::Error> = None;
    for (dir, name, create_if_missing) in candidates {
        match try_replace_bundle_in_dir(src_bundle, dir, name, *create_if_missing) {
            Ok(installed) => return Ok(installed),
            Err(InstallDirErr::Fallback(err)) => last_err = Some(err),
            Err(InstallDirErr::Fatal(err)) => {
                return Err(err).with_context(|| {
                    format!(
                        "Failed to install {} into {}",
                        name.to_string_lossy(),
                        dir.display()
                    )
                });
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("No writable Applications directory found")))
        .context("Failed to install updated Phencord Installer")
}

/// Silently mounts the SHA-256-verified `.dmg`, atomically replaces the installed
/// `Phencord Installer.app` bundle, detaches and cleans up the DMG, and launches the new instance.
pub(super) fn install_and_relaunch_from_dmg(
    paths: &PhencordPaths,
    dmg_bytes: &[u8],
    version: &str,
) -> Result<SelfUpdateOutcome> {
    let canon_cache = paths
        .resolve_contained("cache")
        .context("Refusing to use cache directory outside Phencord home")?;
    let dmg_path = write_exclusive_temp(
        &canon_cache,
        "phencord-installer-update",
        ".dmg",
        dmg_bytes,
        false,
    )?;
    let mount_dir = canon_cache.join(format!(".phencord-dmg-mount-{}", unique_tag()));
    if let Err(err) = fs::create_dir(&mount_dir) {
        let _ = fs::remove_file(&dmg_path);
        return Err(err).with_context(|| format!("Failed to create {}", mount_dir.display()));
    }

    let mut guard = DmgMountGuard {
        dmg_path: dmg_path.clone(),
        mount_dir: mount_dir.clone(),
        mounted: false,
        cleaned: false,
    };

    let attach = Command::new("/usr/bin/hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noverify",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount_dir)
        .arg(&dmg_path)
        .output()
        .context("Failed to execute /usr/bin/hdiutil to mount update DMG")?;
    if !attach.status.success() {
        let stderr = String::from_utf8_lossy(&attach.stderr);
        bail!("Failed to mount update DMG: {}", stderr.trim());
    }
    guard.mounted = true;

    let dmg_bundle = mount_dir.join(INSTALLER_BUNDLE_NAME);
    let current_exe = env::current_exe().ok();
    let home = env::var_os("HOME");
    let candidates =
        resolve_target_candidates(current_exe.as_deref(), home.as_deref(), &canon_cache);
    let installed = install_bundle_with_candidates(&dmg_bundle, &candidates)?;

    // Unmount and delete temp DMG strictly before relaunching and exiting.
    guard.cleanup();

    let open_status = Command::new("/usr/bin/open")
        .arg("-n")
        .arg("--")
        .arg(&installed)
        .status()
        .context("Updated installer installed, but failed to launch it")?;
    if !open_status.success() {
        bail!(
            "Updated installer installed at {}, but /usr/bin/open exited with {}",
            installed.display(),
            open_status
        );
    }

    Ok(SelfUpdateOutcome {
        relaunched: true,
        message: format!("Updated Phencord Installer to v{version}."),
        detail: installed.display().to_string(),
    })
}

#[cfg(test)]
mod tests;
