//! Headless in-place binary swap and automatic Discord relaunch (`phencord apply-update`).
//!
//! Waits for the exiting Discord Phoenix PID, atomically swaps the verified loader library
//! (and optional launcher binary) with automatic rollback on failure, ad-hoc signs ONLY the
//! dylib on macOS (never re-signing any `.app` bundle), and relaunches Discord cleanly.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use phencord_updater::{validate_binary_magic, ArchiveTarget};

const PID_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const SWAP_RETRY_TIMEOUT: Duration = Duration::from_secs(5);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct ApplyUpdateArgs {
    pid: u32,
    src: PathBuf,
    dst: PathBuf,
    relaunch: PathBuf,
    launcher_src: Option<PathBuf>,
    launcher_dst: Option<PathBuf>,
}

fn print_apply_usage() {
    println!(
        "Usage:\n  \
         phencord apply-update --pid <pid> --src <staged_lib> --dst <live_lib> --relaunch <target> \
         [--launcher-src <staged_cli> --launcher-dst <live_cli>]"
    );
}

fn parse_apply_args(args: &[String]) -> Result<Option<ApplyUpdateArgs>> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_apply_usage();
        return Ok(None);
    }
    let mut pid: Option<u32> = None;
    let mut src: Option<PathBuf> = None;
    let mut dst: Option<PathBuf> = None;
    let mut relaunch: Option<PathBuf> = None;
    let mut launcher_src: Option<PathBuf> = None;
    let mut launcher_dst: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pid" if i + 1 < args.len() => {
                pid = Some(
                    args[i + 1]
                        .parse::<u32>()
                        .with_context(|| format!("invalid --pid value: {:?}", args[i + 1]))?,
                );
                i += 2;
            }
            "--src" if i + 1 < args.len() => {
                src = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--dst" if i + 1 < args.len() => {
                dst = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--relaunch" if i + 1 < args.len() => {
                relaunch = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--launcher-src" if i + 1 < args.len() => {
                launcher_src = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--launcher-dst" if i + 1 < args.len() => {
                launcher_dst = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            other => bail!("unknown apply-update argument: {other}"),
        }
    }

    if launcher_src.is_some() != launcher_dst.is_some() {
        bail!("--launcher-src and --launcher-dst must be provided together");
    }

    Ok(Some(ApplyUpdateArgs {
        pid: pid.context("missing required --pid <pid>")?,
        src: src.context("missing required --src <staged_lib>")?,
        dst: dst.context("missing required --dst <live_lib>")?,
        relaunch: relaunch.context("missing required --relaunch <target>")?,
        launcher_src,
        launcher_dst,
    }))
}

fn validate_staged_source(src: &Path, label: &str) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(src)
        .with_context(|| format!("{label} source missing: {}", src.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("{label} source must be a regular non-symlink file: {}", src.display());
    }
    let bytes =
        fs::read(src).with_context(|| format!("failed reading {label} source {}", src.display()))?;
    validate_binary_magic(&bytes, ArchiveTarget::current())
        .with_context(|| format!("{label} source failed binary magic check: {}", src.display()))?;
    Ok(bytes)
}

fn validate_dest_not_symlink(dst: &Path, label: &str) -> Result<()> {
    if dst.parent().is_none() || dst.file_name().is_none() {
        bail!("{label} destination path is invalid: {}", dst.display());
    }
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.file_type().is_symlink() {
            bail!("refusing to overwrite symlink {label} destination: {}", dst.display());
        }
        if !meta.is_file() {
            bail!("{label} destination is not a regular file: {}", dst.display());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn wait_for_pid_exit(pid: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let pid_str = pid.to_string();
    while Instant::now() < deadline {
        let alive = Command::new("/bin/kill")
            .args(["-0", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !alive {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn wait_for_pid_exit(pid: u32, timeout: Duration) {
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !proc_dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "windows")]
fn wait_for_pid_exit(pid: u32, timeout: Duration) {
    use std::ffi::c_void;

    const SYNCHRONIZE: u32 = 0x0010_0000;
    // SAFETY: Standard Windows SDK `kernel32.dll` symbol declarations matching Win32 ABI.
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let ms = u32::try_from(timeout.as_millis()).unwrap_or(15_000);
    // SAFETY: `OpenProcess(SYNCHRONIZE)` opens a wait-only handle for `pid` and closes it unconditionally.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            let _ = WaitForSingleObject(handle, ms);
            let _ = CloseHandle(handle);
        }
    }
}

fn rename_with_retry(from: &Path, to: &Path) -> Result<()> {
    let deadline = Instant::now() + SWAP_RETRY_TIMEOUT;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(target_os = "windows") && Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                return Err(e).with_context(|| {
                    format!("failed renaming {} -> {}", from.display(), to.display())
                });
            }
        }
    }
}

fn swap_binary_file(src: &Path, dst: &Path, bytes: &[u8]) -> Result<()> {
    validate_dest_not_symlink(dst, "target")?;
    let parent = dst.parent().context("destination has no parent directory")?;
    let fname = dst
        .file_name()
        .context("destination has no filename")?
        .to_string_lossy();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let my_pid = std::process::id();
    let sibling_new = parent.join(format!(".{fname}.phencord-new.{my_pid}.{seq}"));
    let sibling_bak = parent.join(format!(".{fname}.phencord-bak.{my_pid}.{seq}"));

    // Write staged bytes into an exclusive sibling temp file in the destination directory.
    let write_res = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o755);
        }
        let mut f = opts
            .open(&sibling_new)
            .with_context(|| format!("failed to create temp file {}", sibling_new.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&sibling_new);
        return Err(err);
    }

    let had_existing = dst.exists();
    if had_existing {
        if let Err(err) = rename_with_retry(dst, &sibling_bak) {
            let _ = fs::remove_file(&sibling_new);
            return Err(err);
        }
    }

    if let Err(err) = rename_with_retry(&sibling_new, dst) {
        let _ = fs::remove_file(&sibling_new);
        if had_existing {
            let _ = rename_with_retry(&sibling_bak, dst);
        }
        return Err(err);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(dst, fs::Permissions::from_mode(0o755)) {
            let _ = fs::remove_file(dst);
            if had_existing {
                let _ = rename_with_retry(&sibling_bak, dst);
            }
            return Err(err).with_context(|| format!("failed to chmod 0755 {}", dst.display()));
        }
    }

    #[cfg(target_os = "macos")]
    {
        // Ad-hoc sign ONLY the swapped binary/dylib itself; NEVER touch any `.app` bundle.
        let status = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(dst)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("failed to execute /usr/bin/codesign")?;
        if !status.success() {
            let _ = fs::remove_file(dst);
            if had_existing {
                let _ = rename_with_retry(&sibling_bak, dst);
            }
            bail!(
                "codesign failed ({status}) for {} (rolled back previous binary)",
                dst.display()
            );
        }
    }

    if had_existing {
        let _ = fs::remove_file(&sibling_bak);
    }
    let _ = fs::remove_file(src);
    if let Some(stage_dir) = src.parent() {
        if stage_dir.file_name().and_then(|n| n.to_str()) == Some("staged-update") {
            let _ = fs::remove_dir(stage_dir);
        }
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn relaunch_command(target: &Path, loader: &Path, launcher: &Path) -> Command {
    let is_binary =
        fs::read(target).is_ok_and(|bytes| validate_binary_magic(&bytes, ArchiveTarget::Linux).is_ok());
    if !is_binary {
        return Command::new(target);
    }
    let mut cmd = Command::new(launcher);
    cmd.args(["run", "--app"]).arg(target).arg("--dylib").arg(loader);
    cmd
}

fn relaunch_target(
    target: &Path,
    #[cfg_attr(any(target_os = "macos", windows), allow(unused_variables))] loader: &Path,
    #[cfg_attr(any(target_os = "macos", windows), allow(unused_variables))] launcher: &Path,
) -> Result<()> {
    if !target.exists() {
        bail!("relaunch target does not exist: {}", target.display());
    }

    #[cfg(target_os = "macos")]
    {
        if target.extension().and_then(|e| e.to_str()) == Some("app") && target.is_dir() {
            Command::new("/usr/bin/open")
                .args(["-n", "-a"])
                .arg(target)
                .env_remove("PHENCORD_SAFE_MODE")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("failed to relaunch app {}", target.display()))?;
            return Ok(());
        }
        Command::new(target)
            .env_remove("PHENCORD_SAFE_MODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to relaunch {}", target.display()))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        let clean = phencord_common::windows_shell::strip_verbatim_prefix(target);
        Command::new(&clean)
            .env_remove("PHENCORD_SAFE_MODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to relaunch {}", clean.display()))?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        relaunch_command(target, loader, launcher)
            .env_remove("PHENCORD_SAFE_MODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to relaunch {}", target.display()))?;
        Ok(())
    }
}

pub(crate) fn cmd_apply_update(args: &[String]) -> Result<()> {
    let Some(parsed) = parse_apply_args(args)? else {
        return Ok(());
    };

    // Validate all inputs before waiting or mutating files on disk.
    let loader_bytes = validate_staged_source(&parsed.src, "loader")?;
    validate_dest_not_symlink(&parsed.dst, "loader")?;
    let launcher_pair = match (&parsed.launcher_src, &parsed.launcher_dst) {
        (Some(l_src), Some(l_dst)) => {
            let bytes = validate_staged_source(l_src, "launcher")?;
            validate_dest_not_symlink(l_dst, "launcher")?;
            Some((l_src.as_path(), l_dst.as_path(), bytes))
        }
        _ => None,
    };

    if parsed.pid != 0 && parsed.pid != std::process::id() {
        wait_for_pid_exit(parsed.pid, PID_WAIT_TIMEOUT);
    }

    swap_binary_file(&parsed.src, &parsed.dst, &loader_bytes)?;

    if let Some((l_src, l_dst, l_bytes)) = launcher_pair {
        if let Err(err) = swap_binary_file(l_src, l_dst, &l_bytes) {
            eprintln!("Warning: optional launcher binary swap skipped: {err:#}");
        }
    }

    let launcher = match parsed.launcher_dst {
        Some(path) => path,
        None => std::env::current_exe().context("could not resolve the running launcher")?,
    };
    relaunch_target(&parsed.relaunch, &parsed.dst, &launcher)
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn a_plain_discord_binary_is_relaunched_through_the_launcher() {
        let target = std::env::current_exe().unwrap();
        let cmd = relaunch_command(&target, Path::new("/opt/libphencord.so"), Path::new("/opt/phencord"));
        assert_eq!(cmd.get_program(), "/opt/phencord");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args[..2], ["run", "--app"]);
        assert_eq!(args[2], target.as_os_str());
        assert_eq!(args[3..], ["--dylib", "/opt/libphencord.so"]);
    }

    #[test]
    fn a_wrapper_script_is_relaunched_directly() {
        let script = std::env::temp_dir().join(format!("phencord-wrapper-{}", std::process::id()));
        fs::write(&script, "#!/bin/sh\n").unwrap();
        let cmd = relaunch_command(&script, Path::new("/opt/libphencord.so"), Path::new("/opt/phencord"));
        assert_eq!(cmd.get_program(), script.as_os_str());
        assert_eq!(cmd.get_args().count(), 0);
        fs::remove_file(&script).unwrap();
    }
}
