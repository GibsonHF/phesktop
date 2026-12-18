//! End-to-end subprocess integration tests for headless `phencord apply-update`.
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "phencord-apply-e2e-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn phencord_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_phencord"))
}

fn phencord_cmd_with_repo(repo: Option<&str>) -> Command {
    let home = temp_dir("home");
    if let Some(repo) = repo {
        fs::write(
            home.join("config.json"),
            format!("{{\"updates\":{{\"github_repo\":\"{repo}\"}}}}"),
        )
        .unwrap();
    }
    let mut cmd = Command::new(phencord_bin());
    cmd.env("PHENCORD_HOME", home);
    cmd
}

fn phencord_cmd() -> Command {
    phencord_cmd_with_repo(Some("someone/phencord-fork"))
}

fn create_valid_platform_payload(dst: &Path) -> Vec<u8> {
    // Copy the compiled `phencord` binary itself so the payload has real platform binary magic
    // AND passes real `/usr/bin/codesign --force --sign -` + `--verify` on macOS.
    let bytes = fs::read(phencord_bin()).expect("read compiled phencord bin");
    fs::write(dst, &bytes).unwrap();
    bytes
}

fn create_marker_relaunch_script(root: &Path, name: &str, marker: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = root.join(format!("{name}.sh"));
        fs::write(
            &script,
            format!("#!/bin/sh\necho relaunched > \"{}\"\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }
    #[cfg(windows)]
    {
        let script = root.join(format!("{name}.cmd"));
        fs::write(&script, format!("@echo relaunched > \"{}\"\r\n", marker.display())).unwrap();
        script
    }
}

#[test]
fn apply_update_and_update_refuse_on_upstream_default_repo() {
    for args in [["apply-update", "--help"], ["update", "--check"]] {
        let out = phencord_cmd_with_repo(None).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?} must fail on a local build");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("locally built"), "{stderr}");
    }
}

#[test]
fn apply_update_help_exits_zero() {
    let out = phencord_cmd()
        .args(["apply-update", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success(), "apply-update --help must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("--pid") && stdout.contains("--relaunch"));
}

#[test]
fn apply_update_waits_for_pid_swaps_binary_cleans_backup_and_relaunches() {
    let root = temp_dir("swap-ok");
    let stage = root.join("staged-update");
    fs::create_dir_all(&stage).unwrap();

    let src = stage.join("libphencord.new");
    let dst = root.join("libphencord.live");
    let orig_bytes = b"ORIGINAL-OLD-LOADER-CONTENT-V1".to_vec();
    fs::write(&dst, &orig_bytes).unwrap();
    let new_bytes = create_valid_platform_payload(&src);

    let marker = root.join("relaunched.marker");
    let relaunch_script = create_marker_relaunch_script(&root, "relaunch-marker", &marker);

    // Spawn a real short-lived child process so apply-update actually waits for it to exit.
    #[cfg(unix)]
    let mut sleeper = Command::new("/bin/sh")
        .args(["-c", "sleep 0.4"])
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut sleeper = Command::new("cmd")
        .args(["/C", "ping -n 2 127.0.0.1 >nul"])
        .spawn()
        .unwrap();
    let child_pid = sleeper.id();

    let t0 = Instant::now();
    let mut apply_child = phencord_cmd()
        .args([
            "apply-update",
            "--pid",
            &child_pid.to_string(),
            "--src",
            &src.to_string_lossy(),
            "--dst",
            &dst.to_string_lossy(),
            "--relaunch",
            &relaunch_script.to_string_lossy(),
        ])
        .spawn()
        .unwrap();

    let sleeper_status = sleeper.wait().unwrap();
    assert!(sleeper_status.success());

    let apply_status = apply_child.wait().unwrap();
    assert!(apply_status.success(), "apply-update failed: {apply_status}");
    assert!(
        t0.elapsed() >= Duration::from_millis(250),
        "apply-update should have waited for child PID to exit"
    );

    // Destination must now exist with the new binary (on macOS codesign rewrites the
    // __LINKEDIT ad-hoc signature trailer, so verify magic, codesign --verify, and execution).
    let swapped = fs::read(&dst).unwrap();
    assert_ne!(swapped, orig_bytes, "destination must be updated");
    #[cfg(not(target_os = "macos"))]
    assert_eq!(swapped, new_bytes);
    #[cfg(target_os = "macos")]
    {
        assert_eq!(&swapped[0..4], &new_bytes[0..4], "Mach-O magic must match");
        let verify = Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&dst)
            .status()
            .unwrap();
        assert!(verify.success(), "swapped macOS binary must pass ad-hoc codesign --verify");
        let exec_check = Command::new(&dst).arg("--help").status().unwrap();
        assert!(exec_check.success(), "swapped macOS binary must execute cleanly");
    }

    // Staged source & backup files must be cleaned up.
    assert!(!src.exists(), "staged source must be removed after swap");
    let leftovers: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.contains(".phencord-bak.") || n.contains(".phencord-new.")
        })
        .collect();
    assert!(leftovers.is_empty(), "backup/temp files leaked: {leftovers:?}");

    // Relaunch script must actually have executed and written its marker file.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        marker.exists(),
        "relaunch target must execute automatically after binary swap"
    );
    assert_eq!(fs::read_to_string(&marker).unwrap().trim(), "relaunched");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn apply_update_rejects_invalid_magic_and_preserves_original_file() {
    let root = temp_dir("rollback");
    let src = root.join("bad.dylib");
    let dst = root.join("live.dylib");
    let marker = root.join("must-not-run.marker");
    // Real executable relaunch target so failures ONLY come from apply-update validation/rollback,
    // never from an EACCES relaunch false positive.
    let relaunch = create_marker_relaunch_script(&root, "relaunch-rejected", &marker);
    fs::write(&src, b"#!/bin/sh\necho not-a-binary\n").unwrap();
    fs::write(&dst, b"KEEP-ME-INTACT").unwrap();

    let out = phencord_cmd()
        .args([
            "apply-update",
            "--pid",
            "0",
            "--src",
            &src.to_string_lossy(),
            "--dst",
            &dst.to_string_lossy(),
            "--relaunch",
            &relaunch.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "invalid binary magic must fail");
    assert_eq!(
        fs::read(&dst).unwrap(),
        b"KEEP-ME-INTACT",
        "original destination must remain untouched"
    );
    assert!(!marker.exists(), "relaunch must not execute after failed magic check");

    // On macOS, a truncated Mach-O 64 header passes magic check but fails codesign and MUST roll back to original.
    #[cfg(target_os = "macos")]
    {
        let mut bad_macho = vec![0u8; 64];
        bad_macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        bad_macho[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes()); // CPU_TYPE_ARM64
        bad_macho[12..16].copy_from_slice(&6u32.to_le_bytes()); // MH_DYLIB
        bad_macho[16..20].copy_from_slice(&999u32.to_le_bytes()); // ncmds
        bad_macho[20..24].copy_from_slice(&99_999u32.to_le_bytes()); // sizeofcmds
        fs::write(&src, &bad_macho).unwrap();
        let out = phencord_cmd()
            .args([
                "apply-update",
                "--pid",
                "0",
                "--src",
                &src.to_string_lossy(),
                "--dst",
                &dst.to_string_lossy(),
                "--relaunch",
                &relaunch.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(!out.status.success(), "corrupted Mach-O failing codesign must fail");
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"KEEP-ME-INTACT",
            "failed codesign must cleanly roll back original destination"
        );
        assert!(!marker.exists(), "relaunch must not execute after failed codesign");

        // Fresh destination (had_existing == false): failed codesign must remove partial unsigned file.
        let fresh_dst = root.join("fresh-unsigned.dylib");
        let fresh_out = phencord_cmd()
            .args([
                "apply-update",
                "--pid",
                "0",
                "--src",
                &src.to_string_lossy(),
                "--dst",
                &fresh_dst.to_string_lossy(),
                "--relaunch",
                &relaunch.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(!fresh_out.status.success());
        assert!(
            !fresh_dst.exists(),
            "failed codesign on fresh dst must not leave unsigned partial file behind"
        );
    }

    #[cfg(unix)]
    {
        let sym_dst = root.join("link-dst.dylib");
        let sym_src = root.join("link-src.dylib");
        let valid_src = root.join("valid.dylib");
        create_valid_platform_payload(&valid_src);
        std::os::unix::fs::symlink(&dst, &sym_dst).unwrap();
        std::os::unix::fs::symlink(&valid_src, &sym_src).unwrap();

        // 1) Symlink destination must be rejected by symlink check (never overwritten or relaunched).
        let dst_out = phencord_cmd()
            .args([
                "apply-update",
                "--pid",
                "0",
                "--src",
                &valid_src.to_string_lossy(),
                "--dst",
                &sym_dst.to_string_lossy(),
                "--relaunch",
                &relaunch.to_string_lossy(),
            ])
            .output()
            .unwrap();
        let dst_stderr = String::from_utf8_lossy(&dst_out.stderr).to_ascii_lowercase();
        assert!(!dst_out.status.success(), "symlink destination must be rejected");
        assert!(
            dst_stderr.contains("symlink"),
            "expected symlink refusal in stderr, got: {dst_stderr}"
        );
        assert!(
            fs::symlink_metadata(&sym_dst)
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlink destination must not be replaced"
        );
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"KEEP-ME-INTACT",
            "symlink target file must not be modified"
        );
        assert!(!marker.exists(), "relaunch must not execute when --dst is a symlink");

        // 2) Symlink source must be rejected by symlink check (never swapped or relaunched).
        let src_out = phencord_cmd()
            .args([
                "apply-update",
                "--pid",
                "0",
                "--src",
                &sym_src.to_string_lossy(),
                "--dst",
                &dst.to_string_lossy(),
                "--relaunch",
                &relaunch.to_string_lossy(),
            ])
            .output()
            .unwrap();
        let src_stderr = String::from_utf8_lossy(&src_out.stderr).to_ascii_lowercase();
        assert!(!src_out.status.success(), "symlink source must be rejected");
        assert!(
            src_stderr.contains("symlink"),
            "expected symlink refusal in stderr, got: {src_stderr}"
        );
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"KEEP-ME-INTACT",
            "destination must stay untouched when --src is a symlink"
        );
        assert!(!marker.exists(), "relaunch must not execute when --src is a symlink");
    }

    let _ = fs::remove_dir_all(&root);
}
