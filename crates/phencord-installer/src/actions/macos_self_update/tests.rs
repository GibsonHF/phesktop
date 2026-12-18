use super::*;
use std::os::unix::fs::PermissionsExt;

fn make_temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("phencord-self-upd-{label}-{}", unique_tag()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_fake_installer_bundle(root: &Path, marker: &str) -> PathBuf {
    let app = root.join(INSTALLER_BUNDLE_NAME);
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos).unwrap();
    fs::write(
        app.join("Contents/Info.plist"),
        format!("<plist>{marker}</plist>"),
    )
    .unwrap();
    let mut macho = 0xfeed_facfu32.to_le_bytes().to_vec();
    macho.extend_from_slice(marker.as_bytes());
    let exe = macos.join(INSTALLER_EXE_NAME);
    fs::write(&exe, &macho).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    app
}

#[test]
fn target_candidates_prefer_current_bundle_and_skip_readonly_mounts() {
    let cache = Path::new("/Users/alice/Library/Application Support/Phencord/cache");
    let home = OsStr::new("/Users/alice");

    let from_apps = resolve_target_candidates(
        Some(Path::new(
            "/Applications/Phencord Installer.app/Contents/MacOS/phencord-installer",
        )),
        Some(home),
        cache,
    );
    assert_eq!(from_apps[0].0, PathBuf::from("/Applications"));
    assert_eq!(from_apps[1].0, PathBuf::from("/Users/alice/Applications"));
    assert_eq!(from_apps[2].0, cache.to_path_buf());
    assert_eq!(from_apps.len(), 3);

    // Running directly out of a mounted DMG must NOT target /Volumes.
    let from_dmg = resolve_target_candidates(
        Some(Path::new(
            "/Volumes/Phencord Installer/Phencord Installer.app/Contents/MacOS/phencord-installer",
        )),
        Some(home),
        cache,
    );
    assert_eq!(from_dmg[0].0, PathBuf::from("/Applications"));
    assert!(!from_dmg.iter().any(|(d, _, _)| d.starts_with("/Volumes")));

    // Running under macOS App Translocation must NOT target the read-only translocation dir.
    let from_trans = resolve_target_candidates(
        Some(Path::new(
            "/private/var/folders/xx/AppTranslocation/1234/d/Phencord Installer.app/Contents/MacOS/phencord-installer",
        )),
        Some(home),
        cache,
    );
    assert_eq!(from_trans[0].0, PathBuf::from("/Applications"));
}

#[test]
fn replaces_existing_installer_bundle_and_falls_back_when_primary_readonly() {
    let root = make_temp_dir("replace-and-fallback");
    let dmg_mount = root.join("mount");
    let sys_apps = root.join("Applications");
    let user_apps = root.join("UserApplications");
    let cache = root.join("cache");
    fs::create_dir_all(&dmg_mount).unwrap();
    fs::create_dir_all(&sys_apps).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let src = make_fake_installer_bundle(&dmg_mount, "v0.2.0");
    let old = make_fake_installer_bundle(&sys_apps, "v0.1.0");
    fs::write(old.join("Contents/stale.txt"), b"old").unwrap();

    let name = OsString::from(INSTALLER_BUNDLE_NAME);
    let cands = vec![
        (sys_apps.clone(), name.clone(), false),
        (user_apps.clone(), name.clone(), true),
        (cache.clone(), name.clone(), true),
    ];

    // Writable primary dir replaces in place and cleans up backups.
    let installed = install_bundle_with_candidates(&src, &cands).unwrap();
    assert_eq!(installed, fs::canonicalize(&sys_apps).unwrap().join(&name));
    assert!(!installed.join("Contents/stale.txt").exists());
    assert!(fs::read_to_string(installed.join("Contents/Info.plist"))
        .unwrap()
        .contains("v0.2.0"));
    assert!(!user_apps.exists());

    // Read-only primary dir falls back cleanly to ~/Applications without losing existing app.
    fs::set_permissions(&sys_apps, fs::Permissions::from_mode(0o555)).unwrap();
    let src2 = make_fake_installer_bundle(&root.join("mount2"), "v0.3.0");
    let res = install_bundle_with_candidates(&src2, &cands);
    fs::set_permissions(&sys_apps, fs::Permissions::from_mode(0o755)).unwrap();

    let fallback_installed = res.unwrap();
    assert_eq!(
        fallback_installed,
        fs::canonicalize(&user_apps).unwrap().join(&name)
    );
    assert!(
        fs::read_to_string(fallback_installed.join("Contents/Info.plist"))
            .unwrap()
            .contains("v0.3.0")
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rejects_non_macho_or_escaping_symlink_in_update_bundle() {
    let root = make_temp_dir("security");
    let bad_mount = root.join("bad_mount");
    let apps = root.join("Applications");
    fs::create_dir_all(&apps).unwrap();

    // Non-Mach-O script masquerading as installer binary must be rejected.
    let bad_app = bad_mount.join(INSTALLER_BUNDLE_NAME);
    fs::create_dir_all(bad_app.join("Contents/MacOS")).unwrap();
    fs::write(bad_app.join("Contents/Info.plist"), b"<plist/>").unwrap();
    fs::write(
        bad_app.join("Contents/MacOS").join(INSTALLER_EXE_NAME),
        b"#!/bin/sh\necho pwn\n",
    )
    .unwrap();
    let cands = vec![(apps.clone(), OsString::from(INSTALLER_BUNDLE_NAME), false)];
    assert!(install_bundle_with_candidates(&bad_app, &cands).is_err());

    // Valid Mach-O bundle containing an escaping symlink must be rejected during copy.
    let sym_mount = root.join("sym_mount");
    let sym_app = make_fake_installer_bundle(&sym_mount, "v0.2.0");
    std::os::unix::fs::symlink("../../../etc/passwd", sym_app.join("Contents/evil")).unwrap();
    assert!(install_bundle_with_candidates(&sym_app, &cands).is_err());
    assert!(!apps.join(INSTALLER_BUNDLE_NAME).exists());

    let _ = fs::remove_dir_all(&root);
}
