use std::io::Write;

use flate2::write::{DeflateEncoder, GzEncoder};
use flate2::Compression;
use sha2::{Digest, Sha256};
use tar::{Builder, EntryType, Header};

use super::*;

pub(super) fn fake_macho(tag: &[u8]) -> Vec<u8> {
    let mut out = vec![0xCF, 0xFA, 0xED, 0xFE];
    out.extend_from_slice(&[0u8; 28]);
    out.extend_from_slice(tag);
    out
}

pub(super) fn fake_fat_macho(tag: &[u8]) -> Vec<u8> {
    let mut out = vec![0xCA, 0xFE, 0xBA, 0xBE];
    out.extend_from_slice(&[0u8; 28]);
    out.extend_from_slice(tag);
    out
}

pub(super) fn fake_pe(tag: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 128];
    out[0..2].copy_from_slice(b"MZ");
    out[60..64].copy_from_slice(&64u32.to_le_bytes());
    out[64..68].copy_from_slice(b"PE\0\0");
    out.extend_from_slice(tag);
    out
}

fn fake_elf(tag: &[u8]) -> Vec<u8> {
    let mut out = vec![0x7f, b'E', b'L', b'F'];
    out.extend_from_slice(&[0u8; 28]);
    out.extend_from_slice(tag);
    out
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub(super) fn build_tar_gz(entries: &[(&str, EntryType, &[u8], Option<&str>)]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    {
        let mut tar = Builder::new(&mut gz);
        for &(name, etype, data, link_target) in entries {
            let mut hdr = Header::new_gnu();
            hdr.set_entry_type(etype);
            hdr.set_mode(0o755);
            hdr.set_size(data.len() as u64);
            // Write raw path bytes into header directly so traversal/absolute test paths aren't rejected by tar::Builder.
            let name_bytes = name.as_bytes();
            let raw = hdr.as_gnu_mut().unwrap();
            let n = name_bytes.len().min(raw.name.len());
            raw.name[..n].copy_from_slice(&name_bytes[..n]);
            if let Some(target) = link_target {
                let tb = target.as_bytes();
                let m = tb.len().min(raw.linkname.len());
                raw.linkname[..m].copy_from_slice(&tb[..m]);
            }
            hdr.set_cksum();
            tar.append(&hdr, data).unwrap();
        }
        tar.finish().unwrap();
    }
    gz.finish().unwrap()
}

pub(super) struct ZipSpec<'a> {
    pub(super) name: &'a str,
    pub(super) data: &'a [u8],
    pub(super) deflate: bool,
    pub(super) data_descriptor: bool,
    pub(super) version_made_by: u16,
    pub(super) external_attrs: u32,
    pub(super) corrupt_crc: bool,
}

pub(super) fn build_zip(specs: &[ZipSpec<'_>]) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut cd = Vec::new();
    for spec in specs {
        let lfh_off = buf.len() as u32;
        let crc = crc32fast::hash(spec.data) ^ u32::from(spec.corrupt_crc);
        let (method, compressed): (u16, Vec<u8>) = if spec.deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(spec.data).unwrap();
            (8, enc.finish().unwrap())
        } else {
            (0, spec.data.to_vec())
        };
        let flags: u16 = if spec.data_descriptor { 0x0008 } else { 0 };
        let name_b = spec.name.as_bytes();
        let comp_sz = compressed.len() as u32;
        let uncomp_sz = spec.data.len() as u32;

        // Local File Header
        buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes());
        buf.extend_from_slice(&flags.to_le_bytes());
        buf.extend_from_slice(&method.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
        if spec.data_descriptor {
            buf.extend_from_slice(&[0u8; 12]);
        } else {
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&comp_sz.to_le_bytes());
            buf.extend_from_slice(&uncomp_sz.to_le_bytes());
        }
        buf.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(name_b);
        buf.extend_from_slice(&compressed);
        if spec.data_descriptor {
            buf.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&comp_sz.to_le_bytes());
            buf.extend_from_slice(&uncomp_sz.to_le_bytes());
        }

        // Central Directory Header
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&spec.version_made_by.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&flags.to_le_bytes());
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&comp_sz.to_le_bytes());
        cd.extend_from_slice(&uncomp_sz.to_le_bytes());
        cd.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&spec.external_attrs.to_le_bytes());
        cd.extend_from_slice(&lfh_off.to_le_bytes());
        cd.extend_from_slice(name_b);
    }

    let cd_off = buf.len() as u32;
    let cd_size = cd.len() as u32;
    buf.extend_from_slice(&cd);

    // End of Central Directory
    buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&(specs.len() as u16).to_le_bytes());
    buf.extend_from_slice(&(specs.len() as u16).to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_off.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf
}

#[test]
fn extracts_valid_macos_linux_and_windows_release_archives() {
    // macOS real CI layout includes both Phencord.app and Phencord Installer.app.
    let mac_loader = fake_fat_macho(b"mac-loader-v2");
    let mac_launcher = fake_macho(b"mac-launcher-v2");
    let mac_tar = build_tar_gz(&[
        ("Phencord.app/", EntryType::Directory, b"", None),
        (
            "Phencord.app/Contents/MacOS/libphencord.dylib",
            EntryType::Regular,
            &mac_loader,
            None,
        ),
        (
            "Phencord.app/Contents/MacOS/phencord-bin",
            EntryType::Regular,
            &mac_launcher,
            None,
        ),
        (
            "Phencord Installer.app/Contents/MacOS/libphencord.dylib",
            EntryType::Regular,
            &mac_loader,
            None,
        ),
        (
            "Phencord Installer.app/Contents/MacOS/phencord",
            EntryType::Regular,
            &mac_launcher,
            None,
        ),
    ]);
    let mac_out = extract_release_archive_for_target(
        "Phencord-macos-universal.tar.gz",
        &mac_tar,
        ArchiveTarget::MacOs,
    )
    .expect("macOS dual-bundle tar.gz must extract cleanly");
    assert_eq!(mac_out.loader_bytes, mac_loader);
    assert_eq!(mac_out.launcher_bytes.as_deref(), Some(mac_launcher.as_slice()));

    // Linux flat tar.gz layout.
    let lin_loader = fake_elf(b"linux-loader-v2");
    let lin_launcher = fake_elf(b"linux-launcher-v2");
    let lin_tar = build_tar_gz(&[
        ("libphencord.so", EntryType::Regular, &lin_loader, None),
        ("phencord", EntryType::Regular, &lin_launcher, None),
        ("phencord-installer", EntryType::Regular, &fake_elf(b"inst"), None),
    ]);
    let lin_out = extract_release_archive_for_target(
        "phencord-linux-x86_64.tar.gz",
        &lin_tar,
        ArchiveTarget::Linux,
    )
    .expect("Linux tar.gz must extract cleanly");
    assert_eq!(lin_out.loader_bytes, lin_loader);
    assert_eq!(lin_out.launcher_bytes.as_deref(), Some(lin_launcher.as_slice()));

    // Windows zip layout: Deflate + Data Descriptor (bit 3) for loader, Store for launcher.
    let win_loader = fake_pe(b"win-loader-v2-payload");
    let win_launcher = fake_pe(b"win-launcher-v2-payload");
    let win_zip = build_zip(&[
        ZipSpec {
            name: "phencord.dll",
            data: &win_loader,
            deflate: true,
            data_descriptor: true,
            version_made_by: 20,
            external_attrs: 0,
            corrupt_crc: false,
        },
        ZipSpec {
            name: "phencord.exe",
            data: &win_launcher,
            deflate: false,
            data_descriptor: false,
            version_made_by: 20,
            external_attrs: 0,
            corrupt_crc: false,
        },
    ]);
    let win_out = extract_release_archive_for_target(
        "phencord-windows-x86_64.zip",
        &win_zip,
        ArchiveTarget::Windows,
    )
    .expect("Windows zip must extract cleanly");
    assert_eq!(win_out.loader_bytes, win_loader);
    assert_eq!(win_out.launcher_bytes.as_deref(), Some(win_launcher.as_slice()));
}

#[test]
fn rejects_traversal_symlinks_duplicates_wrong_magic_and_bad_crc() {
    let macho = fake_macho(b"ok");
    let pe = fake_pe(b"ok");

    // Tar-Slip traversal
    let trav_tar = build_tar_gz(&[("../libphencord.dylib", EntryType::Regular, &macho, None)]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &trav_tar, ArchiveTarget::MacOs).is_err()
    );

    // Absolute tar path
    let abs_tar = build_tar_gz(&[("/tmp/libphencord.dylib", EntryType::Regular, &macho, None)]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &abs_tar, ArchiveTarget::MacOs).is_err()
    );

    // Tar symlink and hardlink
    let sym_tar = build_tar_gz(&[
        ("libphencord.dylib", EntryType::Regular, &macho, None),
        ("evil_link", EntryType::Symlink, b"", Some("/etc/passwd")),
    ]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &sym_tar, ArchiveTarget::MacOs).is_err()
    );
    let hard_tar = build_tar_gz(&[
        ("libphencord.dylib", EntryType::Regular, &macho, None),
        ("hard", EntryType::Link, b"", Some("libphencord.dylib")),
    ]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &hard_tar, ArchiveTarget::MacOs).is_err()
    );

    // Ambiguous nested loader & duplicate loader
    let ambig_tar = build_tar_gz(&[("evil/libphencord.dylib", EntryType::Regular, &macho, None)]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &ambig_tar, ArchiveTarget::MacOs).is_err()
    );
    let dup_tar = build_tar_gz(&[
        ("libphencord.dylib", EntryType::Regular, &macho, None),
        ("libphencord.dylib", EntryType::Regular, &macho, None),
    ]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &dup_tar, ArchiveTarget::MacOs).is_err()
    );

    // Wrong magic (shell script masquerading as binary)
    let bad_magic_tar = build_tar_gz(&[("libphencord.dylib", EntryType::Regular, b"#!/bin/sh\n", None)]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &bad_magic_tar, ArchiveTarget::MacOs)
            .is_err()
    );
    let bad_magic_elf = build_tar_gz(&[("libphencord.so", EntryType::Regular, b"not-an-elf-binary!", None)]);
    assert!(
        extract_release_archive_for_target("a.tar.gz", &bad_magic_elf, ArchiveTarget::Linux)
            .is_err()
    );

    // Zip-Slip, drive letter, Unix symlink, duplicate, and bad CRC32
    let zip_slip = build_zip(&[ZipSpec {
        name: "../phencord.dll",
        data: &pe,
        deflate: false,
        data_descriptor: false,
        version_made_by: 20,
        external_attrs: 0,
        corrupt_crc: false,
    }]);
    assert!(
        extract_release_archive_for_target("a.zip", &zip_slip, ArchiveTarget::Windows).is_err()
    );

    let zip_drive = build_zip(&[ZipSpec {
        name: "C:\\phencord.dll",
        data: &pe,
        deflate: false,
        data_descriptor: false,
        version_made_by: 20,
        external_attrs: 0,
        corrupt_crc: false,
    }]);
    assert!(
        extract_release_archive_for_target("a.zip", &zip_drive, ArchiveTarget::Windows).is_err()
    );

    let zip_symlink = build_zip(&[
        ZipSpec {
            name: "phencord.dll",
            data: &pe,
            deflate: false,
            data_descriptor: false,
            version_made_by: 20,
            external_attrs: 0,
            corrupt_crc: false,
        },
        ZipSpec {
            name: "evil.link",
            data: b"/etc/passwd",
            deflate: false,
            data_descriptor: false,
            version_made_by: (3 << 8) | 20,
            external_attrs: 0o120_777 << 16,
            corrupt_crc: false,
        },
    ]);
    assert!(
        extract_release_archive_for_target("a.zip", &zip_symlink, ArchiveTarget::Windows).is_err()
    );

    let zip_bad_crc = build_zip(&[ZipSpec {
        name: "phencord.dll",
        data: &pe,
        deflate: true,
        data_descriptor: false,
        version_made_by: 20,
        external_attrs: 0,
        corrupt_crc: true,
    }]);
    assert!(
        extract_release_archive_for_target("a.zip", &zip_bad_crc, ArchiveTarget::Windows).is_err()
    );
}

#[test]
fn rejects_oversized_decompression_bomb_in_zip_header() {
    // Craft a minimal valid zip whose CD declares uncompressed_size = MAX_LOADER_BYTES + 1.
    let pe = fake_pe(b"tiny");
    let mut zip_bytes = build_zip(&[ZipSpec {
        name: "phencord.dll",
        data: &pe,
        deflate: true,
        data_descriptor: false,
        version_made_by: 20,
        external_attrs: 0,
        corrupt_crc: false,
    }]);
    let cd_pos = zip_bytes
        .windows(4)
        .position(|w| w == 0x0201_4b50u32.to_le_bytes())
        .expect("CD header present");
    let bomb_len = (MAX_LOADER_BYTES as u32) + 1;
    zip_bytes[cd_pos + 24..cd_pos + 28].copy_from_slice(&bomb_len.to_le_bytes());

    let err = extract_release_archive_for_target("bomb.zip", &zip_bytes, ArchiveTarget::Windows)
        .expect_err("oversized zip entry must be rejected");
    assert!(err.to_string().contains("safety limit"), "unexpected err: {err}");
}

#[test]
fn rejects_lying_zip_deflate_bomb_via_streaming_take_cap() {
    // Compress > MAX_LOADER_BYTES of zeros, then chop the final EOB block bytes so an unbounded
    // `DeflateDecoder::read_to_end` hits UnexpectedEof instead of stopping at `take(cap + 1)`.
    // Set CD `uncomp_size = 128` to bypass the upfront header check and test the streaming `.take()`.
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
    let zero_chunk = vec![0u8; 256 * 1024];
    let total_chunks = (MAX_LOADER_BYTES / zero_chunk.len()) + 2;
    for _ in 0..total_chunks {
        enc.write_all(&zero_chunk).unwrap();
    }
    let mut deflated = enc.finish().unwrap();
    assert!(deflated.len() > 32, "deflated stream should be non-trivial");
    deflated.truncate(deflated.len() - 16);

    let name_b = b"phencord.dll";
    let comp_sz = deflated.len() as u32;
    let fake_uncomp_sz: u32 = 128;
    let mut buf = Vec::new();

    // Local File Header
    buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    buf.extend_from_slice(&20u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&8u16.to_le_bytes()); // Deflate
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&comp_sz.to_le_bytes());
    buf.extend_from_slice(&fake_uncomp_sz.to_le_bytes());
    buf.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(name_b);
    buf.extend_from_slice(&deflated);

    // Central Directory Header (lying `uncomp_size = 128`)
    let cd_off = buf.len() as u32;
    let mut cd = Vec::new();
    cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&8u16.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&comp_sz.to_le_bytes());
    cd.extend_from_slice(&fake_uncomp_sz.to_le_bytes());
    cd.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(name_b);
    let cd_size = cd.len() as u32;
    buf.extend_from_slice(&cd);

    // End of Central Directory
    buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_off.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());

    let err = extract_release_archive_for_target("lying-bomb.zip", &buf, ArchiveTarget::Windows)
        .expect_err("lying zip deflate bomb must stop at streaming take(cap + 1)");
    assert!(
        err.to_string().contains("safety limit"),
        "must fail via streaming safety limit (not EOF or size mismatch): {err:#}"
    );
}

#[test]
fn rejects_tar_gz_stream_exceeding_bounded_reader_limit() {
    let padding = vec![0u8; 32 * 1024];
    let loader = fake_macho(b"bounded-loader");
    let tar_bytes = build_tar_gz(&[
        ("ignored-padding.bin", EntryType::Regular, &padding, None),
        ("libphencord.dylib", EntryType::Regular, &loader, None),
    ]);

    let err = extract_tar_gz_with_limit(&tar_bytes, ArchiveTarget::MacOs, 16 * 1024)
        .expect_err("tar stream exceeding BoundedReader limit must fail");
    let chain = format!("{err:#}");
    assert!(
        chain.contains("safety limit"),
        "expected BoundedReader safety limit error, got: {chain}"
    );

    let ok = extract_tar_gz_with_limit(&tar_bytes, ArchiveTarget::MacOs, 64 * 1024)
        .expect("tar stream within BoundedReader limit must succeed");
    assert_eq!(ok.loader_bytes, loader);
}
