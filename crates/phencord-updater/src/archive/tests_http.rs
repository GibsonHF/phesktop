use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use tar::EntryType;

use super::tests::{build_tar_gz, build_zip, fake_fat_macho, fake_macho, fake_pe, sha256_hex, ZipSpec};
use super::*;
use crate::github::{
    download_verified_asset_from_local_test_server, fetch_local_test_url_capped,
};

fn spawn_local_http_server(
    routes: Vec<(String, Vec<u8>)>,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = std::thread::spawn(move || {
        for _ in 0..routes.len() {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_buf = [0u8; 2048];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            if let Some((_, body)) = routes.iter().find(|(p, _)| p == path) {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body);
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
            let _ = stream.flush();
        }
    });
    (base, handle)
}

#[test]
fn local_http_e2e_verifies_sha256_streams_progress_and_extracts() {
    // Build > 140 KiB of incompressible-ish data so gzip archive exceeds 128 KiB and emits progress ticks.
    let mut big_loader = fake_fat_macho(b"e2e-loader-head");
    let mut state: u32 = 0x1234_5678;
    for _ in 0..(140 * 1024) {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        big_loader.push((state >> 24) as u8);
    }
    let big_launcher = fake_macho(b"e2e-launcher");
    let tar_bytes = build_tar_gz(&[
        (
            "Phencord.app/Contents/MacOS/libphencord.dylib",
            EntryType::Regular,
            &big_loader,
            None,
        ),
        (
            "Phencord.app/Contents/MacOS/phencord-bin",
            EntryType::Regular,
            &big_launcher,
            None,
        ),
    ]);
    let win_loader = fake_pe(b"e2e-win-dll");
    let zip_bytes = build_zip(&[ZipSpec {
        name: "phencord.dll",
        data: &win_loader,
        deflate: true,
        data_descriptor: false,
        version_made_by: 20,
        external_attrs: 0,
        corrupt_crc: false,
    }]);
    let mut bad_tar = tar_bytes.clone();
    bad_tar[10] ^= 0xFF;

    let checksums = format!(
        "{}  Phencord-macos-universal.tar.gz\n{}  phencord-windows-x86_64.zip\n{}  corrupted.tar.gz\n",
        sha256_hex(&tar_bytes),
        sha256_hex(&zip_bytes),
        sha256_hex(&tar_bytes),
    );

    // 7 requests total: 3x (checksums + asset) + 1x missing-entry checksums lookup.
    let (base, handle) = spawn_local_http_server(vec![
        ("/checksums.sha256".to_owned(), checksums.as_bytes().to_vec()),
        ("/Phencord-macos-universal.tar.gz".to_owned(), tar_bytes.clone()),
        ("/checksums.sha256".to_owned(), checksums.as_bytes().to_vec()),
        ("/phencord-windows-x86_64.zip".to_owned(), zip_bytes.clone()),
        ("/checksums.sha256".to_owned(), checksums.as_bytes().to_vec()),
        ("/corrupted.tar.gz".to_owned(), bad_tar),
        ("/checksums.sha256".to_owned(), checksums.as_bytes().to_vec()),
    ]);

    // 1) Valid .tar.gz download + streaming progress + SHA-256 + extract.
    let events = Arc::new(Mutex::new(Vec::<(u64, Option<u64>)>::new()));
    let ev_cb = Arc::clone(&events);
    let (name, verified) = download_verified_asset_from_local_test_server(
        "Phencord-macos-universal.tar.gz",
        &format!("{base}/Phencord-macos-universal.tar.gz"),
        &format!("{base}/checksums.sha256"),
        move |done, total| ev_cb.lock().unwrap().push((done, total)),
    )
    .expect("valid tar.gz download must pass SHA-256");
    let ticks = events.lock().unwrap();
    assert!(
        ticks.len() >= 3,
        "expected multiple streaming progress ticks, got {ticks:?}"
    );
    assert_eq!(ticks.first().copied(), Some((0, Some(tar_bytes.len() as u64))));
    assert_eq!(
        ticks.last().copied(),
        Some((tar_bytes.len() as u64, Some(tar_bytes.len() as u64)))
    );
    let extracted =
        extract_release_archive_for_target(&name, &verified, ArchiveTarget::MacOs).unwrap();
    assert_eq!(extracted.loader_bytes, big_loader);
    assert_eq!(extracted.launcher_bytes.as_deref(), Some(big_launcher.as_slice()));

    // 2) Valid .zip download + SHA-256 + extract.
    let (zname, zbytes) = download_verified_asset_from_local_test_server(
        "phencord-windows-x86_64.zip",
        &format!("{base}/phencord-windows-x86_64.zip"),
        &format!("{base}/checksums.sha256"),
        |_, _| {},
    )
    .expect("valid zip download must pass SHA-256");
    let zext = extract_release_archive_for_target(&zname, &zbytes, ArchiveTarget::Windows).unwrap();
    assert_eq!(zext.loader_bytes, win_loader);

    // 3) Corrupted byte MUST fail SHA-256 strictly BEFORE extraction.
    let err = download_verified_asset_from_local_test_server(
        "corrupted.tar.gz",
        &format!("{base}/corrupted.tar.gz"),
        &format!("{base}/checksums.sha256"),
        |_, _| {},
    )
    .expect_err("corrupted archive must fail SHA-256 verification");
    assert!(err.to_string().contains("SHA-256 mismatch"), "unexpected err: {err}");

    // 4) Unlisted asset MUST be rejected before downloading asset bytes.
    let missing_err = download_verified_asset_from_local_test_server(
        "unlisted.tar.gz",
        &format!("{base}/unlisted.tar.gz"),
        &format!("{base}/checksums.sha256"),
        |_, _| {},
    )
    .expect_err("unlisted asset must fail checksum lookup");
    assert!(missing_err.to_string().contains("does not list"));

    handle.join().unwrap();
}

#[test]
fn streaming_download_enforces_max_bytes_without_content_length() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/stream.bin");
    let cap: usize = 64 * 1024;

    let server = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut req_buf = [0u8; 1024];
        let _ = stream.read(&mut req_buf);
        // Deliberately omit Content-Length so only the streaming `downloaded > max_bytes` cap fires.
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
        let payload = vec![0xABu8; cap + 8192];
        let _ = stream.write_all(&payload);
        let _ = stream.flush();
    });

    let err = fetch_local_test_url_capped(&url, cap, &|_, _| {})
        .expect_err("response exceeding streaming max_bytes without Content-Length must fail");
    assert!(
        err.to_string().contains("safety limit"),
        "expected streaming safety limit error, got: {err:#}"
    );
    server.join().unwrap();
}
