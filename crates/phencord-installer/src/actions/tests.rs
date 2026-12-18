use std::env;
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use phencord_common::PhencordPaths;
use phencord_updater::github::expected_release_asset_pattern;
use phencord_updater::{ReleaseInfo, UpdateChannel};

use super::ops::launch_phencord;
use super::payload::materialize_payload_file;
use super::target::validate_phoenix_target;
use super::update::{
    can_self_update_release, open_external_url, resolve_contained_cache_asset,
    validate_external_url, write_exclusive_temp,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!(
        "phencord-installer-test-{label}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn open_external_url_rejects_dangerous_schemes_and_metacharacters() {
    assert!(validate_external_url("https://github.com/phencord/phencord").is_ok());
    assert!(
        validate_external_url("https://github.com/phencord/phencord/releases/tag/v0.1.0").is_ok()
    );
    assert!(validate_external_url("https://discord.com:443/app").is_ok());

    let rejected = [
        "",
        "http://example.com",
        "http://127.0.0.1:37912",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "-a/Applications/Calculator.app",
        "--help",
        "https://example.com/a&calc.exe",
        "https://example.com/a|calc.exe",
        "https://example.com/a^calc.exe",
        "https://example.com/%COMSPEC%",
        "https://example.com/\"evil\"",
        "https://example.com/'evil'",
        "https://example.com/`whoami`",
        "https://example.com/a b",
        "https://example.com/a\nb",
        "https://example.com/a\r\nb",
        "https://example.com/a\0b",
        "https://user@example.com/",
        "https://example.com/a;rm",
        "https://example.com/a>out",
        "https://example.com/$HOME",
    ];

    for bad in rejected {
        assert!(
            open_external_url(bad).is_err(),
            "expected open_external_url({bad:?}) to be rejected"
        );
    }
}

#[test]
fn validate_phoenix_target_rejects_arbitrary_binaries() {
    let root = temp_dir("validate-target");

    // Arbitrary shell script / binary must be rejected.
    let arbitrary = root.join("evil.sh");
    fs::write(&arbitrary, "#!/bin/sh\necho pwn\n").unwrap();
    assert!(validate_phoenix_target(&arbitrary).is_err());
    assert!(launch_phencord(&arbitrary, false).is_err());

    #[cfg(unix)]
    {
        assert!(validate_phoenix_target(Path::new("/bin/sh")).is_err());
        assert!(launch_phencord(Path::new("/bin/sh"), false).is_err());
    }

    // Fake bundle containing a shell script instead of native binary must be rejected.
    #[cfg(target_os = "macos")]
    {
        let fake_app = root.join("Discord Development.app");
        let macos = fake_app.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::write(fake_app.join("Contents/Info.plist"), "<plist/>").unwrap();
        fs::write(macos.join("Discord Development"), "#!/bin/sh\necho pwn\n").unwrap();
        assert!(validate_phoenix_target(&fake_app).is_err());

        // Symlink inside bundle pointing to /bin/sh must be rejected.
        fs::remove_file(macos.join("Discord Development")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", macos.join("Discord Development")).unwrap();
        assert!(validate_phoenix_target(&fake_app).is_err());

        // Valid synthetic Mach-O 64 bundle passes validation.
        fs::remove_file(macos.join("Discord Development")).unwrap();
        let mut macho = vec![0u8; 64];
        macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        fs::write(macos.join("Discord Development"), &macho).unwrap();
        let valid = validate_phoenix_target(&fake_app).unwrap();
        assert_eq!(valid.macos_bundle, fs::canonicalize(&fake_app).unwrap());

        // Non-Discord .app bundle with Mach-O binary must still be rejected.
        let calc_app = root.join("Calculator.app");
        let calc_macos = calc_app.join("Contents/MacOS");
        fs::create_dir_all(&calc_macos).unwrap();
        fs::write(calc_app.join("Contents/Info.plist"), "<plist/>").unwrap();
        fs::write(calc_macos.join("Discord"), &macho).unwrap();
        assert!(validate_phoenix_target(&calc_app).is_err());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let linux_app = root.join("discord-phoenix-101686");
        let bin_dir = linux_app.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let elf = bin_dir.join("discord-phoenix");
        let wrapper = linux_app.join("DiscordDevelopment");
        fs::write(&elf, b"\x7fELF\x02\x01\x01\x00").unwrap();
        fs::write(
            &wrapper,
            "#!/bin/sh\nexec \"$(dirname \"$0\")/bin/discord-phoenix\" \"$@\"\n",
        )
        .unwrap();
        let canon_elf = fs::canonicalize(&elf).unwrap();
        assert_eq!(validate_phoenix_target(&linux_app).unwrap().canon_exe, canon_elf);
        assert_eq!(validate_phoenix_target(&wrapper).unwrap().canon_exe, canon_elf);
        assert_eq!(validate_phoenix_target(&elf).unwrap().canon_exe, canon_elf);

        // Symlinked `bin/discord-phoenix` escaping the install root must be rejected.
        let outside = root.join("outside-elf");
        fs::write(&outside, b"\x7fELF\x02\x01\x01\x00").unwrap();
        fs::remove_file(&elf).unwrap();
        std::os::unix::fs::symlink(&outside, &elf).unwrap();
        assert!(validate_phoenix_target(&linux_app).is_err());
        assert!(validate_phoenix_target(&wrapper).is_err());
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn materialize_payload_file_is_atomic_idempotent_and_self_healing() {
    let root = temp_dir("payload");
    let bin_dir = root.join("bin");

    let v1 = b"phencord-test-payload-v1";
    let path = materialize_payload_file(&bin_dir, "phencord-test.bin", v1).unwrap();
    assert_eq!(fs::read(&path).unwrap(), v1);

    // Second call with identical payload succeeds and preserves content.
    let path2 = materialize_payload_file(&bin_dir, "phencord-test.bin", v1).unwrap();
    assert_eq!(path2, path);
    assert_eq!(fs::read(&path2).unwrap(), v1);

    // Updated payload atomically replaces the old file.
    let v2 = b"phencord-test-payload-v2-updated";
    let path3 = materialize_payload_file(&bin_dir, "phencord-test.bin", v2).unwrap();
    assert_eq!(fs::read(&path3).unwrap(), v2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn self_update_gate_blocks_archives_and_contained_cache_rejects_traversal_and_symlinks() {
    let pat = expected_release_asset_pattern();
    let standalone = {
        #[cfg(target_os = "macos")]
        {
            format!("PhencordInstaller-{pat}.dmg")
        }
        #[cfg(target_os = "windows")]
        {
            format!("PhencordInstaller-{pat}.exe")
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            format!("PhencordInstaller-{pat}")
        }
    };
    let archive = {
        #[cfg(target_os = "windows")]
        {
            format!("phencord-{pat}.zip")
        }
        #[cfg(not(target_os = "windows"))]
        {
            format!("phencord-{pat}.tar.gz")
        }
    };

    let mk_rel = |name: Option<String>| ReleaseInfo {
        version: "1.0.2".to_owned(),
        tag_name: "v1.0.2".to_owned(),
        html_url: "https://github.com/phencord/phencord/releases/tag/v1.0.2".to_owned(),
        body: String::new(),
        prerelease: false,
        channel: UpdateChannel::Beta,
        commit: None,
        published_at: None,
        platform_asset_name: name,
        platform_asset_url: Some(
            "https://github.com/phencord/phencord/releases/download/v1.0.2/asset".to_owned(),
        ),
        archive_asset_name: None,
        archive_asset_url: None,
        checksums_url: Some(
            "https://github.com/phencord/phencord/releases/download/v1.0.2/checksums.sha256"
                .to_owned(),
        ),
        supported_phoenix_version: None,
    };

    assert!(can_self_update_release(&mk_rel(Some(standalone.clone()))));
    assert!(!can_self_update_release(&mk_rel(Some(archive))));
    assert!(!can_self_update_release(&mk_rel(Some(format!(
        "../{standalone}"
    )))));
    assert!(!can_self_update_release(&mk_rel(None)));

    let root = temp_dir("self-update-cache");
    let paths = PhencordPaths::from_root(root.join("home"));
    paths.ensure_dirs().unwrap();

    let resolved = resolve_contained_cache_asset(&paths, &standalone).unwrap();
    assert_eq!(
        resolved.parent().unwrap(),
        fs::canonicalize(&paths.cache_dir).unwrap()
    );
    for bad in [
        "../escape.dmg",
        "/tmp/escape.dmg",
        "sub/file.dmg",
        "-flag.dmg",
        "..",
    ] {
        assert!(resolve_contained_cache_asset(&paths, bad).is_err());
    }

    #[cfg(unix)]
    {
        let outside = root.join("outside.txt");
        fs::write(&outside, "secret").unwrap();
        let sym_name = "symlinked.dmg";
        std::os::unix::fs::symlink(&outside, paths.cache_dir.join(sym_name)).unwrap();
        assert!(resolve_contained_cache_asset(&paths, sym_name).is_err());

        let intra_target = paths.root.join("config.json");
        fs::write(&intra_target, "{}").unwrap();
        let intra_sym = "intra-symlink.dmg";
        std::os::unix::fs::symlink(&intra_target, paths.cache_dir.join(intra_sym)).unwrap();
        assert!(resolve_contained_cache_asset(&paths, intra_sym).is_err());
    }

    let tmp = write_exclusive_temp(&paths.cache_dir, "phencord-test", ".tmp", b"hello", false)
        .unwrap();
    assert_eq!(fs::read(&tmp).unwrap(), b"hello");
    let tmp2 = write_exclusive_temp(&paths.cache_dir, "phencord-test", ".tmp", b"world", false)
        .unwrap();
    assert_ne!(tmp, tmp2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn find_all_installs_deduplicates_by_canonical_executable() {
    let root = temp_dir("dedup-canon-exe");
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let bin_dir = root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let elf = bin_dir.join("discord-phoenix");
        let wrapper = root.join("DiscordDevelopment");
        fs::write(&elf, b"\x7fELF\x02\x01\x01\x00").unwrap();
        fs::write(
            &wrapper,
            "#!/bin/sh\nexec \"$(dirname \"$0\")/bin/discord-phoenix\" \"$@\"\n",
        )
        .unwrap();
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", elf, false);
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", wrapper, false);
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", root.clone(), false);
        assert_eq!(found.len(), 1);
    }

    #[cfg(target_os = "macos")]
    {
        let app = root.join("Discord Development.app");
        let exe = app.join("Contents/MacOS/Discord Development");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(app.join("Contents/Info.plist"), b"<plist/>").unwrap();
        // Minimal Mach-O 64-bit little-endian magic header (`MH_MAGIC_64`).
        fs::write(&exe, 0xfeed_facfu32.to_le_bytes()).unwrap();
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", app, false);
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", exe, false);
        assert_eq!(found.len(), 1);
    }

    #[cfg(target_os = "windows")]
    {
        let exe = root.join("DiscordDevelopment.exe");
        fs::write(&exe, b"MZ\x90\x00").unwrap();
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", root.clone(), false);
        super::target::push_install_if_unique(&mut found, &mut seen, "Discord Development", exe, false);
        assert_eq!(found.len(), 1);
    }

    let _ = fs::remove_dir_all(&root);
}
