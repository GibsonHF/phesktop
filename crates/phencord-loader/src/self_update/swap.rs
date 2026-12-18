//! Pure-safe staging, headless `phencord apply-update` invocation, and backwards-compatible
//! in-place swap + relaunch fallback (for updating to/from releases whose CLI lacks `apply-update`).

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use phencord_common::PhencordPaths;
use phencord_updater::ExtractedUpdate;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) struct StagedFiles {
    pub(super) loader: PathBuf,
    pub(super) launcher: Option<PathBuf>,
}

fn loader_staged_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "libphencord.dylib"
    }
    #[cfg(target_os = "windows")]
    {
        "phencord.dll"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "libphencord.so"
    }
}

fn launcher_staged_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "phencord.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "phencord"
    }
}

fn write_atomic_file(dir: &Path, final_name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let dest = dir.join(final_name);
    if fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("refusing to overwrite symlink at {}", dest.display());
    }
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{final_name}.tmp.{}.{seq}", std::process::id()));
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
            .with_context(|| format!("failed to create staged file {}", tmp.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
    }
    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("failed finalizing staged file {}", dest.display()));
    }
    Ok(dest)
}

/// Writes verified extracted binaries into `paths.cache_dir/staged-update` (`0o700` on Unix).
pub(super) fn stage_extracted_update(
    paths: &PhencordPaths,
    extracted: &ExtractedUpdate,
) -> Result<StagedFiles> {
    paths.ensure_dirs()?;
    let raw_stage = paths.cache_dir.join("staged-update");
    if fs::symlink_metadata(&raw_stage).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("refusing to stage update into symlinked directory");
    }
    let stage_dir = paths
        .resolve_contained("cache/staged-update")
        .context("refusing unsafe staging directory outside Phencord home")?;
    if fs::symlink_metadata(&stage_dir).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("refusing to stage update into symlinked directory");
    }
    if stage_dir.exists() {
        let _ = fs::remove_dir_all(&stage_dir);
    }
    fs::create_dir_all(&stage_dir)
        .with_context(|| format!("failed to create {}", stage_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&stage_dir, fs::Permissions::from_mode(0o700));
    }

    let loader = write_atomic_file(&stage_dir, loader_staged_name(), &extracted.loader_bytes)?;
    let launcher = match extracted.launcher_bytes.as_deref() {
        Some(bytes) => {
            let p = write_atomic_file(&stage_dir, launcher_staged_name(), bytes)?;
            #[cfg(target_os = "macos")]
            {
                let _ = Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&p)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            Some(p)
        }
        None => None,
    };
    Ok(StagedFiles { loader, launcher })
}

fn launcher_supports_apply_update(launcher: &Path) -> bool {
    if !launcher.is_file() {
        return false;
    }
    let mut cmd = Command::new(launcher);
    cmd.args(["apply-update", "--help"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(all(unix, not(target_os = "macos")))]
    cmd.env_remove("LD_PRELOAD");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status().is_ok_and(|s| s.success())
}

fn find_sibling_installed_launcher(live_loader: &Path) -> Option<PathBuf> {
    let dir = live_loader.parent()?;
    for name in [launcher_staged_name(), "phencord-bin"] {
        let cand = dir.join(name);
        if fs::symlink_metadata(&cand).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) {
            return Some(cand);
        }
    }
    None
}

/// Spawns `phencord apply-update` when available; otherwise performs an atomic in-place library
/// swap with rollback and spawns a detached argv-only/env-only relauncher waiting on our PID.
pub(super) fn apply_and_schedule_relaunch(
    staged: &StagedFiles,
    live_loader: &Path,
    relaunch_target: &Path,
) -> Result<()> {
    let installed_launcher = find_sibling_installed_launcher(live_loader);
    let helper = staged
        .launcher
        .as_deref()
        .filter(|p| launcher_supports_apply_update(p))
        .or_else(|| {
            installed_launcher
                .as_deref()
                .filter(|p| launcher_supports_apply_update(p))
        });

    if let Some(helper_bin) = helper {
        let mut cmd = Command::new(helper_bin);
        cmd.args(["apply-update", "--pid", &std::process::id().to_string()])
            .arg("--src")
            .arg(&staged.loader)
            .arg("--dst")
            .arg(live_loader)
            .arg("--relaunch")
            .arg(relaunch_target);
        if let (Some(l_src), Some(l_dst)) = (staged.launcher.as_deref(), installed_launcher.as_deref()) {
            if l_src != l_dst {
                cmd.arg("--launcher-src").arg(l_src).arg("--launcher-dst").arg(l_dst);
            }
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(all(unix, not(target_os = "macos")))]
        cmd.env_remove("LD_PRELOAD");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn()
            .with_context(|| format!("failed to spawn update helper {}", helper_bin.display()))?;
        return Ok(());
    }

    fallback_swap_and_relaunch(&staged.loader, live_loader, relaunch_target)
}

pub(super) fn fallback_swap_and_relaunch(
    staged_loader: &Path,
    live_loader: &Path,
    relaunch_target: &Path,
) -> Result<()> {
    fallback_swap_file(staged_loader, live_loader)?;
    spawn_detached_relaunch(std::process::id(), relaunch_target)
}

pub(super) fn fallback_swap_file(staged_loader: &Path, live_loader: &Path) -> Result<()> {
    if fs::symlink_metadata(live_loader).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("refusing to overwrite symlinked loader at {}", live_loader.display());
    }
    let parent = live_loader.parent().context("live loader has no parent directory")?;
    let fname = live_loader
        .file_name()
        .context("live loader has no filename")?
        .to_string_lossy();
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        let bytes = fs::read(staged_loader)
            .with_context(|| format!("failed reading staged loader {}", staged_loader.display()))?;
        let sibling_new = parent.join(format!(".{fname}.phencord-new.{pid}.{seq}"));
        let sibling_bak = parent.join(format!(".{fname}.phencord-bak.{pid}.{seq}"));

        let write_res = (|| -> Result<()> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o755)
                .open(&sibling_new)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&sibling_new);
            return Err(err);
        }

        let had_existing = live_loader.exists();
        if had_existing {
            fs::rename(live_loader, &sibling_bak).with_context(|| {
                let _ = fs::remove_file(&sibling_new);
                format!("failed to back up {}", live_loader.display())
            })?;
        }
        if let Err(err) = fs::rename(&sibling_new, live_loader) {
            let _ = fs::remove_file(&sibling_new);
            if had_existing {
                let _ = fs::rename(&sibling_bak, live_loader);
            }
            return Err(err).with_context(|| format!("failed swapping {}", live_loader.display()));
        }
        let _ = fs::set_permissions(live_loader, fs::Permissions::from_mode(0o755));

        #[cfg(target_os = "macos")]
        {
            // Ad-hoc sign ONLY the dylib file itself; NEVER touch the `.app` bundle.
            let status = Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(live_loader)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .context("failed to execute /usr/bin/codesign")?;
            if !status.success() {
                let _ = fs::remove_file(live_loader);
                if had_existing {
                    let _ = fs::rename(&sibling_bak, live_loader);
                }
                bail!("codesign failed for {} (rolled back previous dylib)", live_loader.display());
            }
        }

        if had_existing {
            let _ = fs::remove_file(&sibling_bak);
        }
        let _ = fs::remove_file(staged_loader);
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        // Stage into an exclusive sibling temp file first, move mapped DLL to a unique
        // `.phencord-old.<pid>.<seq>` backup (NTFS allows renaming a loaded DLL), then atomically
        // rename temp -> live. Cleanup of `.phencord-old.*` runs on next loader boot.
        let bytes = fs::read(staged_loader)
            .with_context(|| format!("failed reading staged loader {}", staged_loader.display()))?;
        let sibling_new = parent.join(format!(".{fname}.phencord-new.{pid}.{seq}"));
        let old_path = parent.join(format!("{fname}.phencord-old.{pid}.{seq}"));

        let write_res = (|| -> Result<()> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&sibling_new)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&sibling_new);
            return Err(err);
        }

        let had_existing = live_loader.exists();
        if had_existing {
            if let Err(err) = fs::rename(live_loader, &old_path) {
                let _ = fs::remove_file(&sibling_new);
                return Err(err).with_context(|| {
                    format!("failed moving loaded DLL to {}", old_path.display())
                });
            }
        }
        if let Err(err) = fs::rename(&sibling_new, live_loader) {
            let _ = fs::remove_file(&sibling_new);
            if had_existing {
                let _ = fs::rename(&old_path, live_loader);
            }
            return Err(err).with_context(|| {
                format!("failed renaming updated DLL to {}", live_loader.display())
            });
        }
        let _ = fs::remove_file(staged_loader);
        Ok(())
    }
}

fn spawn_detached_relaunch(wait_pid: u32, relaunch_target: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let script = if relaunch_target.extension().and_then(|e| e.to_str()) == Some("app")
            && relaunch_target.is_dir()
        {
            "i=0; while /bin/kill -0 \"$1\" 2>/dev/null && [ \"$i\" -lt 150 ]; do /bin/sleep 0.1; i=$((i+1)); done; exec /usr/bin/open -n -a \"$2\""
        } else {
            "i=0; while /bin/kill -0 \"$1\" 2>/dev/null && [ \"$i\" -lt 150 ]; do /bin/sleep 0.1; i=$((i+1)); done; exec \"$2\""
        };
        Command::new("/bin/sh")
            .args(["-c", script, "phencord-relaunch", &wait_pid.to_string()])
            .arg(relaunch_target)
            .env_remove("PHENCORD_SAFE_MODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn detached macOS relauncher")?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let script = "i=0; while kill -0 \"$1\" 2>/dev/null && [ \"$i\" -lt 150 ]; do sleep 0.1; i=$((i+1)); done; exec \"$2\"";
        Command::new("/bin/sh")
            .args(["-c", script, "phencord-relaunch", &wait_pid.to_string()])
            .arg(relaunch_target)
            .env_remove("LD_PRELOAD")
            .env_remove("PHENCORD_SAFE_MODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn detached Linux relauncher")?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        let clean = phencord_common::windows_shell::strip_verbatim_prefix(relaunch_target);
        // Pass PID and executable strictly via environment variables (zero command-line interpolation).
        let ps_script = "Wait-Process -Id ([int]$env:PHENCORD_WAIT_PID) -Timeout 15 -ErrorAction SilentlyContinue; Start-Process -FilePath $env:PHENCORD_RELAUNCH_EXE";
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                ps_script,
            ])
            .env("PHENCORD_WAIT_PID", wait_pid.to_string())
            .env("PHENCORD_RELAUNCH_EXE", &clean)
            .env_remove("PHENCORD_SAFE_MODE")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn detached Windows relauncher")?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "swap_tests.rs"]
mod tests;
