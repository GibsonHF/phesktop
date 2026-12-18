use std::fs;
use std::io::Write;
use std::path::PathBuf;

use brotli::CompressorWriter;
use sha2::{Digest, Sha256};

use super::extract::{swap_staged_into_dest, verify_extract_and_swap_from_reader};
use super::*;

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn compress_brotli(tar_bytes: &[u8]) -> Vec<u8> {
    let mut comp = CompressorWriter::new(Vec::new(), 4096, 1, 20);
    comp.write_all(tar_bytes).unwrap();
    comp.into_inner()
}

/// Builds a raw POSIX ustar tar entry directly (allowing malicious paths like `../escape`
/// that `tar::Builder` itself would block).
fn raw_tar_entry(name: &str, typeflag: u8, linkname: &str, data: &[u8], mode: u32) -> Vec<u8> {
    let mut hdr = [0u8; 512];
    let nb = name.as_bytes();
    hdr[..nb.len()].copy_from_slice(nb);
    let mode_s = format!("{mode:07o}\0");
    hdr[100..108].copy_from_slice(mode_s.as_bytes());
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    let size_s = format!("{:011o}\0", data.len());
    hdr[124..136].copy_from_slice(size_s.as_bytes());
    hdr[136..148].copy_from_slice(b"00000000000\0");
    hdr[148..156].fill(b' ');
    hdr[156] = typeflag;
    let lb = linkname.as_bytes();
    hdr[157..157 + lb.len()].copy_from_slice(lb);
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");

    let chksum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let chk_s = format!("{chksum:06o}\0 ");
    hdr[148..156].copy_from_slice(chk_s.as_bytes());

    let mut out = Vec::with_capacity(512 + data.len() + 512);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(data);
    let rem = data.len() % 512;
    if rem != 0 {
        out.extend(std::iter::repeat_n(0u8, 512 - rem));
    }
    out
}

fn finish_tar(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries {
        out.extend_from_slice(e);
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

fn test_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "phencord-phoenix-test-{label}-{}",
        unique_tag()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn validates_discord_cdn_urls_and_platform_arch() {
    assert!(validate_platform_arch("osx", "arm64").is_ok());
    assert!(validate_platform_arch("win", "x64").is_ok());
    assert!(validate_platform_arch("linux", "x64").is_ok());
    assert!(validate_platform_arch("osx&foo=1", "arm64").is_err());
    assert!(validate_platform_arch("osx", "../x64").is_err());

    for ok in [
        "https://development.dl2.discordapp.net/distro/phoenix/development/osx/arm64/1.0/full.distro",
        "https://dl-development.discordapp.net/distro/full.distro",
        "https://dl.discordapp.net/apps/osx/full.distro",
        "https://updates.discord.com/distributions/phoenix/manifests/latest",
    ] {
        assert!(validate_discord_cdn_url(ok).is_ok(), "should allow {ok}");
    }

    for bad in [
        "http://dl.discordapp.net/full.distro",
        "https://evil.com/full.distro",
        "https://discordapp.net.evil.com/full.distro",
        "https://updates.discord.com@evil.com/full.distro",
        "https://dl.discordapp.net:8443/full.distro",
        "https://.discordapp.net/full.distro",
        "https://dl.discordapp.net",
        "https://dl.discordapp.net/a b",
    ] {
        assert!(validate_discord_cdn_url(bad).is_err(), "should reject {bad}");
    }
}

#[test]
fn rejects_sha256_mismatch_strictly_before_decompression() {
    let root = test_root("sha-mismatch");
    let dest = root.join("phoenix");
    // Not even valid brotli bytes! If decompression ran before hash verification,
    // it would fail with a brotli/tar error instead of SHA-256 verification failure.
    let garbage = b"not-valid-brotli-or-tar-at-all";
    let wrong_sha = "0".repeat(64);

    let err = verify_extract_and_swap_from_reader(
        &garbage[..],
        &wrong_sha,
        garbage.len() as u64,
        &dest,
        MAX_COMPRESSED_BYTES,
        MAX_DECOMPRESSED_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
    .unwrap_err();

    assert!(
        err.to_string().contains("SHA-256 verification failed"),
        "unexpected error: {err}"
    );
    assert!(!dest.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rejects_tar_slip_paths_and_disallowed_entry_types() {
    let cases: &[(&str, Vec<Vec<u8>>)] = &[
        (
            "parent-escape",
            vec![raw_tar_entry("files/../../pwned.txt", b'0', "", b"pwn", 0o644)],
        ),
        (
            "root-escape",
            vec![raw_tar_entry("../pwned.txt", b'0', "", b"pwn", 0o644)],
        ),
        (
            "absolute-path",
            vec![raw_tar_entry("/tmp/pwned.txt", b'0', "", b"pwn", 0o644)],
        ),
        (
            "hardlink",
            vec![
                raw_tar_entry("files/a.txt", b'0', "", b"ok", 0o644),
                raw_tar_entry("files/hl.txt", b'1', "files/a.txt", b"", 0o644),
            ],
        ),
        (
            "absolute-symlink",
            vec![raw_tar_entry("files/sym", b'2', "/etc/passwd", b"", 0o777)],
        ),
        (
            "escaping-symlink",
            vec![raw_tar_entry(
                "files/sub/sym",
                b'2',
                "../../outside.txt",
                b"",
                0o777,
            )],
        ),
        (
            "symlink-dir-traversal",
            vec![
                raw_tar_entry("files/real/", b'5', "", b"", 0o755),
                raw_tar_entry("files/dirlink", b'2', "real", b"", 0o777),
                raw_tar_entry("files/dirlink/file.txt", b'0', "", b"hi", 0o644),
            ],
        ),
        (
            "fifo-entry",
            vec![raw_tar_entry("files/pipe", b'6', "", b"", 0o644)],
        ),
    ];

    for (label, entries) in cases {
        let root = test_root(label);
        let dest = root.join("phoenix");
        let compressed = compress_brotli(&finish_tar(entries));
        let sha = sha256_hex(&compressed);

        let res = verify_extract_and_swap_from_reader(
            &compressed[..],
            &sha,
            compressed.len() as u64,
            &dest,
            MAX_COMPRESSED_BYTES,
            MAX_DECOMPRESSED_BYTES,
            MAX_ARCHIVE_ENTRIES,
        );
        assert!(res.is_err(), "case '{label}' should have been rejected");
        assert!(!dest.exists(), "case '{label}' should not create dest");

        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn extracts_valid_archive_with_intra_staging_symlink_and_swaps_dest() {
    let root = test_root("valid-swap");
    let dest = root.join("phoenix");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("old.txt"), "old-version").unwrap();

    let entries = vec![
        raw_tar_entry("delta_manifest.json", b'0', "", b"{}", 0o644),
        raw_tar_entry("files/", b'5', "", b"", 0o755),
        raw_tar_entry("files/bin/", b'5', "", b"", 0o755),
        raw_tar_entry("files/bin/app", b'0', "", b"hello-phoenix", 0o755),
        raw_tar_entry("files/sub/", b'5', "", b"", 0o755),
        // Creating file symlinks on Windows requires elevated/Developer Mode privileges.
        #[cfg(unix)]
        raw_tar_entry("files/sub/link", b'2', "../bin/app", b"", 0o777),
    ];
    let tar_bytes = finish_tar(&entries);
    let compressed = compress_brotli(&tar_bytes);
    let sha = sha256_hex(&compressed);

    let out = verify_extract_and_swap_from_reader(
        &compressed[..],
        &sha,
        compressed.len() as u64,
        &dest,
        MAX_COMPRESSED_BYTES,
        MAX_DECOMPRESSED_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
    .unwrap();

    assert_eq!(out, dest);
    assert!(!dest.join("old.txt").exists());
    assert_eq!(fs::read(dest.join("bin/app")).unwrap(), b"hello-phoenix");
    #[cfg(unix)]
    assert_eq!(fs::read(dest.join("sub/link")).unwrap(), b"hello-phoenix");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn backup_swap_rolls_back_on_rename_failure() {
    let root = test_root("rollback");
    let dest = root.join("phoenix");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("keep.txt"), "precious").unwrap();

    // Non-existent staging causes second rename to fail; backup must restore dest.
    let missing_staging = root.join("does-not-exist");
    let backup = root.join(".backup-old");
    let res = swap_staged_into_dest(&missing_staging, &dest, &backup);
    assert!(res.is_err());
    assert_eq!(fs::read_to_string(dest.join("keep.txt")).unwrap(), "precious");
    assert!(!backup.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn enforces_compressed_decompressed_and_entry_limits() {
    // Compressed size cap
    let root = test_root("limits");
    let dest = root.join("phoenix");
    let payload = vec![b'A'; 1024];
    let sha = sha256_hex(&payload);
    let err = verify_extract_and_swap_from_reader(
        &payload[..],
        &sha,
        0,
        &dest,
        512,
        MAX_DECOMPRESSED_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("exceeds size limit"),
        "unexpected error: {err}"
    );

    // Decompressed size cap
    let tar_bytes = finish_tar(&[raw_tar_entry("files/big.bin", b'0', "", &[0u8; 4096], 0o644)]);
    let compressed = compress_brotli(&tar_bytes);
    let sha = sha256_hex(&compressed);
    let err = verify_extract_and_swap_from_reader(
        &compressed[..],
        &sha,
        compressed.len() as u64,
        &dest,
        MAX_COMPRESSED_BYTES,
        2048,
        MAX_ARCHIVE_ENTRIES,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("byte limit") || err.to_string().contains("failed to read"),
        "unexpected error: {err}"
    );

    // Entry count cap
    let tar_many = finish_tar(&[
        raw_tar_entry("files/a.txt", b'0', "", b"1", 0o644),
        raw_tar_entry("files/b.txt", b'0', "", b"2", 0o644),
        raw_tar_entry("files/c.txt", b'0', "", b"3", 0o644),
    ]);
    let compressed_many = compress_brotli(&tar_many);
    let sha_many = sha256_hex(&compressed_many);
    let err = verify_extract_and_swap_from_reader(
        &compressed_many[..],
        &sha_many,
        compressed_many.len() as u64,
        &dest,
        MAX_COMPRESSED_BYTES,
        MAX_DECOMPRESSED_BYTES,
        2,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("maximum entry count"),
        "unexpected error: {err}"
    );

    assert!(!dest.exists());
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn rejects_dangling_chained_symlink_escape_and_allows_contained_dangling() {
    // Chained dangling symlink whose intermediate symlink bounces back up and escapes staging.
    let escape_cases: &[(&str, Vec<Vec<u8>>)] = &[
        (
            "dangling-chained-escape",
            vec![
                raw_tar_entry("files/a/b/c/", b'5', "", b"", 0o755),
                raw_tar_entry("files/a/b/c/up", b'2', "../..", b"", 0o777),
                raw_tar_entry("files/a/x/", b'5', "", b"", 0o755),
                raw_tar_entry("files/a/x/esc", b'2', "../b/c/up/../../outside", b"", 0o777),
            ],
        ),
        (
            "dangling-chained-root",
            vec![
                raw_tar_entry("files/a/b/c/", b'5', "", b"", 0o755),
                raw_tar_entry("files/a/b/c/up", b'2', "../..", b"", 0o777),
                raw_tar_entry("files/a/x/", b'5', "", b"", 0o755),
                raw_tar_entry("files/a/x/root", b'2', "../b/c/up/..", b"", 0o777),
            ],
        ),
    ];

    for (label, entries) in escape_cases {
        let root = test_root(label);
        let dest = root.join("phoenix");
        let compressed = compress_brotli(&finish_tar(entries));
        let sha = sha256_hex(&compressed);
        let res = verify_extract_and_swap_from_reader(
            &compressed[..],
            &sha,
            compressed.len() as u64,
            &dest,
            MAX_COMPRESSED_BYTES,
            MAX_DECOMPRESSED_BYTES,
            MAX_ARCHIVE_ENTRIES,
        );
        assert!(res.is_err(), "case '{label}' should have been rejected");
        assert!(!dest.exists(), "case '{label}' should not create dest");
        let _ = fs::remove_dir_all(&root);
    }

    // Valid dangling intra-staging symlink stays inside staging and succeeds.
    let root = test_root("dangling-contained");
    let dest = root.join("phoenix");
    let ok_entries = vec![
        raw_tar_entry("files/sub/", b'5', "", b"", 0o755),
        raw_tar_entry("files/sub/dangling", b'2', "../bin/future", b"", 0o777),
    ];
    let compressed = compress_brotli(&finish_tar(&ok_entries));
    let sha = sha256_hex(&compressed);
    let out = verify_extract_and_swap_from_reader(
        &compressed[..],
        &sha,
        compressed.len() as u64,
        &dest,
        MAX_COMPRESSED_BYTES,
        MAX_DECOMPRESSED_BYTES,
        MAX_ARCHIVE_ENTRIES,
    )
    .unwrap();
    assert_eq!(out, dest);
    assert!(fs::symlink_metadata(dest.join("sub/dangling"))
        .unwrap()
        .file_type()
        .is_symlink());
    let _ = fs::remove_dir_all(&root);
}
