use super::*;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "phencord-launcher-{label}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn manifest(version: &str, sha256: &str) -> PhoenixManifest {
    PhoenixManifest {
        version: version.to_owned(),
        platform: "linux".to_owned(),
        arch: "x64".to_owned(),
        url: "https://dl.discordapp.net/distro/phoenix/full.distro".to_owned(),
        sha256: sha256.to_owned(),
        size: 1024,
    }
}

fn state(version: &str, sha256: &str) -> InstallState {
    InstallState {
        version: version.to_owned(),
        sha256: sha256.to_owned(),
        channel: RELEASE_CHANNEL.to_owned(),
    }
}

#[test]
fn same_package_hash_is_up_to_date() {
    let status = update_status(&state("2.0.1", "aabb"), &manifest("2.0.1", "AABB"));
    assert_eq!(status, UpdateStatus::UpToDate);
}

#[test]
fn different_package_hash_offers_the_new_version() {
    let status = update_status(&state("2.0.1", "aabb"), &manifest("2.0.2", "ccdd"));
    assert_eq!(
        status,
        UpdateStatus::Available {
            installed: "2.0.1".to_owned(),
            latest: "2.0.2".to_owned(),
        }
    );
}

#[test]
fn state_round_trips_through_the_install_dir() {
    let dir = temp_dir("state");
    assert_eq!(read_state(&dir).unwrap(), None);
    let saved = state("2.0.1", "aabb");
    write_state(&dir, &saved).unwrap();
    assert_eq!(read_state(&dir).unwrap(), Some(saved));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn foreign_directories_are_not_replaceable() {
    let dir = temp_dir("foreign");
    ensure_replaceable(&dir).unwrap();
    fs::write(dir.join("something"), b"x").unwrap();
    assert!(ensure_replaceable(&dir).is_err());
    write_state(&dir, &state("2.0.1", "aabb")).unwrap();
    ensure_replaceable(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_directories_are_replaceable() {
    let dir = std::env::temp_dir().join(format!("phencord-launcher-missing-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    ensure_replaceable(&dir).unwrap();
}
