//! Unit tests for staged self-update directory hygiene and atomic fallback swap/rollback.

use super::*;

fn temp_root(label: &str) -> PathBuf {
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "phencord-self-upd-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn stage_and_cleanup_handle_contained_dir_and_reject_symlink() {
    let root = temp_root("stage");
    let paths = PhencordPaths::from_root(root.clone());
    paths.ensure_dirs().unwrap();

    let extracted = ExtractedUpdate {
        loader_bytes: b"LOADER-PAYLOAD".to_vec(),
        launcher_bytes: None,
    };
    let staged = stage_extracted_update(&paths, &extracted).unwrap();
    assert_eq!(fs::read(&staged.loader).unwrap(), b"LOADER-PAYLOAD");
    assert!(staged.launcher.is_none());

    super::super::cleanup_stale_update_artifacts(&paths);
    assert!(!paths.cache_dir.join("staged-update").exists());

    #[cfg(unix)]
    {
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, paths.cache_dir.join("staged-update")).unwrap();
        assert!(stage_extracted_update(&paths, &extracted).is_err());
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fallback_swap_replaces_binary_rolls_back_on_error_and_rejects_symlinks() {
    let root = temp_root("swap");
    let staged = root.join("staged.lib");
    let live = root.join("live.lib");
    fs::write(&live, b"OLD-LIB-BYTES").unwrap();

    // Use current test executable as a real signed/signable platform binary.
    let real_bin = std::env::current_exe().unwrap();
    let real_bytes = fs::read(&real_bin).unwrap();
    fs::write(&staged, &real_bytes).unwrap();

    fallback_swap_file(&staged, &live).unwrap();
    assert!(!staged.exists(), "staged file must be cleaned up after swap");
    assert_ne!(fs::read(&live).unwrap(), b"OLD-LIB-BYTES");

    #[cfg(target_os = "macos")]
    {
        // Corrupted Mach-O fails codesign and rolls back to previous live binary.
        let prev = fs::read(&live).unwrap();
        let mut bad_macho = vec![0u8; 64];
        bad_macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        bad_macho[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        bad_macho[12..16].copy_from_slice(&6u32.to_le_bytes());
        bad_macho[16..20].copy_from_slice(&999u32.to_le_bytes());
        bad_macho[20..24].copy_from_slice(&99_999u32.to_le_bytes());
        fs::write(&staged, &bad_macho).unwrap();
        assert!(fallback_swap_file(&staged, &live).is_err());
        assert_eq!(fs::read(&live).unwrap(), prev);

        // When destination did not previously exist, failed codesign must remove partial file.
        let fresh_dst = root.join("fresh.lib");
        fs::write(&staged, &bad_macho).unwrap();
        assert!(fallback_swap_file(&staged, &fresh_dst).is_err());
        assert!(
            !fresh_dst.exists(),
            "failed codesign on fresh destination must not leave unsigned file behind"
        );
    }

    #[cfg(unix)]
    {
        let sym = root.join("sym.lib");
        std::os::unix::fs::symlink(&live, &sym).unwrap();
        fs::write(&staged, &real_bytes).unwrap();
        assert!(fallback_swap_file(&staged, &sym).is_err());
    }

    let _ = fs::remove_dir_all(&root);
}
