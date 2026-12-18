use super::*;

fn temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("phencord-desktop-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn dirs_in(root: &Path) -> DesktopDirs {
    DesktopDirs {
        opt_dir: root.join("opt/phencord"),
        applications_dir: root.join("share/applications"),
        autostart_dir: root.join("config/autostart"),
        icon_dir: root.join("share/icons/hicolor/256x256/apps"),
    }
}

fn fake_png(side: u32, filler: u8) -> Vec<u8> {
    let mut png = PNG_SIGNATURE.to_vec();
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&side.to_be_bytes());
    png.extend_from_slice(&side.to_be_bytes());
    png.extend_from_slice(&[filler; 16]);
    png.extend_from_slice(PNG_END);
    png
}

struct Fixture {
    root: PathBuf,
    app_dir: PathBuf,
    exe: PathBuf,
    lib: PathBuf,
}

fn fixture(label: &str, icon: Option<&[u8]>) -> Fixture {
    let root = temp_dir(label);
    let app_dir = root.join("discord-phoenix");
    fs::create_dir_all(app_dir.join("bin")).unwrap();
    let mut binary = vec![0u8; 64];
    if let Some(png) = icon {
        binary.extend_from_slice(png);
    }
    binary.extend_from_slice(&[7u8; 64]);
    fs::write(app_dir.join("bin/discord-phoenix"), binary).unwrap();
    let exe = root.join("phencord-built");
    let lib = root.join("libphencord.so");
    fs::write(&exe, b"exe").unwrap();
    fs::write(&lib, b"lib").unwrap();
    Fixture {
        root,
        app_dir,
        exe,
        lib,
    }
}

fn options(fixture: &Fixture, autostart: bool, dry_run: bool) -> DesktopOptions {
    DesktopOptions {
        app_dir: fixture.app_dir.clone(),
        icon: None,
        autostart,
        dry_run,
    }
}

#[test]
fn exec_arguments_are_quoted_only_when_needed() {
    assert_eq!(quote_exec_arg("/home/a/phencord"), "/home/a/phencord");
    assert_eq!(quote_exec_arg("/home/a b/phencord"), "\"/home/a b/phencord\"");
    assert_eq!(quote_exec_arg("/tmp/$x"), "\"/tmp/\\$x\"");
}

#[test]
fn entry_runs_phoenix_through_the_loader_without_claiming_discord_links() {
    let entry = render_entry(
        Path::new("/home/a/.local/opt/phencord/phencord"),
        Path::new("/home/a/.local/opt/discord-phoenix"),
        "discord-phoenix-modded",
        false,
    );
    assert!(entry.contains("Name=Discord Phoenix (modded)\n"));
    assert!(entry.contains(
        "Exec=/home/a/.local/opt/phencord/phencord run --app /home/a/.local/opt/discord-phoenix\n"
    ));
    assert!(!entry.contains("MimeType"));
    assert!(!entry.contains("Autostart"));
}

#[test]
fn embedded_icon_is_found_by_hash_and_size() {
    let wanted = fake_png(256, 1);
    let decoy_same_size = fake_png(256, 2);
    let decoy_small = fake_png(64, 1);
    let mut binary = vec![9u8; 32];
    binary.extend_from_slice(&decoy_small);
    binary.extend_from_slice(&decoy_same_size);
    binary.extend_from_slice(&wanted);
    let found = find_embedded_png(&binary, &sha256_hex(&wanted)).unwrap();
    assert_eq!(found, wanted);
    assert!(find_embedded_png(&binary, &sha256_hex(b"other")).is_none());
}

#[test]
fn install_writes_launcher_entry_and_skips_autostart_by_default() {
    let fx = fixture("install", None);
    let dirs = dirs_in(&fx.root);
    install_desktop(&dirs, &fx.exe, &fx.lib, &options(&fx, false, false)).unwrap();
    assert_eq!(fs::read(dirs.opt_dir.join("phencord")).unwrap(), b"exe");
    assert_eq!(fs::read(dirs.opt_dir.join("libphencord.so")).unwrap(), b"lib");
    let entry = fs::read_to_string(dirs.entry_path()).unwrap();
    assert!(entry.contains("Icon=discord-phoenix-modded\n"));
    assert!(!dirs.autostart_path().exists());
    let _ = fs::remove_dir_all(&fx.root);
}

#[test]
fn autostart_entry_is_written_only_when_requested() {
    let fx = fixture("autostart", None);
    let dirs = dirs_in(&fx.root);
    install_desktop(&dirs, &fx.exe, &fx.lib, &options(&fx, true, false)).unwrap();
    let autostart = fs::read_to_string(dirs.autostart_path()).unwrap();
    assert!(autostart.contains("X-GNOME-Autostart-enabled=true"));
    let _ = fs::remove_dir_all(&fx.root);
}

#[test]
fn dry_run_writes_nothing() {
    let fx = fixture("dry", None);
    let dirs = dirs_in(&fx.root);
    install_desktop(&dirs, &fx.exe, &fx.lib, &options(&fx, true, true)).unwrap();
    assert!(!dirs.opt_dir.exists());
    assert!(!dirs.entry_path().exists());
    assert!(!dirs.autostart_path().exists());
    let _ = fs::remove_dir_all(&fx.root);
}

#[test]
fn explicit_icon_is_installed_and_referenced() {
    let fx = fixture("icon", None);
    let dirs = dirs_in(&fx.root);
    let icon = fx.root.join("custom.png");
    fs::write(&icon, fake_png(256, 3)).unwrap();
    let mut opts = options(&fx, false, false);
    opts.icon = Some(icon);
    install_desktop(&dirs, &fx.exe, &fx.lib, &opts).unwrap();
    let entry = fs::read_to_string(dirs.entry_path()).unwrap();
    assert!(entry.contains(&format!("Icon={}\n", dirs.icon_path().display())));
    assert!(dirs.icon_path().is_file());
    let _ = fs::remove_dir_all(&fx.root);
}

#[test]
fn install_requires_a_phoenix_install() {
    let fx = fixture("missing", None);
    let dirs = dirs_in(&fx.root);
    let mut opts = options(&fx, false, false);
    opts.app_dir = fx.root.join("nowhere");
    assert!(install_desktop(&dirs, &fx.exe, &fx.lib, &opts).is_err());
    let _ = fs::remove_dir_all(&fx.root);
}

#[test]
fn uninstall_removes_everything_it_created() {
    let fx = fixture("uninstall", None);
    let dirs = dirs_in(&fx.root);
    install_desktop(&dirs, &fx.exe, &fx.lib, &options(&fx, true, false)).unwrap();
    uninstall_desktop(&dirs).unwrap();
    assert!(!dirs.entry_path().exists());
    assert!(!dirs.autostart_path().exists());
    assert!(!dirs.opt_dir.exists());
    assert!(fx.app_dir.join("bin/discord-phoenix").is_file());
    let _ = fs::remove_dir_all(&fx.root);
}
