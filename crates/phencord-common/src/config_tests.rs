use super::*;

#[test]
fn default_config_roundtrip() {
    let cfg = PhencordConfig::default();
    let json = serde_json::to_string(&cfg).unwrap();
    let decoded: PhencordConfig = serde_json::from_str(&json).unwrap();
    assert_eq!(cfg, decoded);
}

#[test]
fn sanitize_replaces_nan_and_infinity_and_clamps_ranges() {
    let def = BackdropConfig::default();

    let mut cfg = PhencordConfig::default();
    cfg.backdrop.dim = f32::NAN;
    cfg.backdrop.surface_opacity = f32::INFINITY;
    cfg.backdrop.blur = f32::NEG_INFINITY;
    cfg.fake_nitro.emoji_size = 4;
    cfg.fake_nitro.sticker_size = 99999;
    cfg.sanitize();

    assert_eq!(cfg.backdrop.dim, def.dim);
    assert_eq!(cfg.backdrop.surface_opacity, def.surface_opacity);
    assert_eq!(cfg.backdrop.blur, def.blur);
    assert_eq!(cfg.fake_nitro.emoji_size, 16);
    assert_eq!(cfg.fake_nitro.sticker_size, 1024);

    // Out-of-bounds finite floats clamp cleanly.
    cfg.backdrop.dim = -2.5;
    cfg.backdrop.surface_opacity = 0.01;
    cfg.backdrop.blur = 500.0;
    cfg.fake_nitro.emoji_size = 2048;
    cfg.fake_nitro.sticker_size = 0;
    cfg.sanitize();
    assert_eq!(cfg.backdrop.dim, 0.0);
    assert_eq!(cfg.backdrop.surface_opacity, 0.1);
    assert_eq!(cfg.backdrop.blur, 64.0);
    assert_eq!(cfg.fake_nitro.emoji_size, 1024);
    assert_eq!(cfg.fake_nitro.sticker_size, 16);

    // Migrate legacy placeholder or empty github_repo while preserving custom forks.
    cfg.updates.github_repo = "phencord/phencord".to_owned();
    cfg.sanitize();
    assert_eq!(cfg.updates.github_repo, "GibsonHF/phesktop");
    cfg.updates.github_repo = "   ".to_owned();
    cfg.sanitize();
    assert_eq!(cfg.updates.github_repo, "GibsonHF/phesktop");
    cfg.updates.github_repo = " custom/fork ".to_owned();
    cfg.sanitize();
    assert_eq!(cfg.updates.github_repo, "custom/fork");

    // Default channel is beta; legacy "stable" and unknown values normalize to "beta".
    assert_eq!(PhencordConfig::default().updates.channel, "beta");
    cfg.updates.channel = "stable".to_owned();
    cfg.sanitize();
    assert_eq!(cfg.updates.channel, "beta");
    cfg.updates.channel = "unknown".to_owned();
    cfg.sanitize();
    assert_eq!(cfg.updates.channel, "beta");
    cfg.updates.channel = "nightly".to_owned();
    cfg.sanitize();
    assert_eq!(cfg.updates.channel, "nightly");
}

#[test]
fn load_or_default_sanitizes_overflowing_floats_and_ranges() {
    let dir = std::env::temp_dir().join(format!(
        "phencord-config-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.json");

    // 1e39 overflows f32 to +inf during JSON deserialization.
    let raw = r#"{
        "backdrop": { "dim": 1e39, "surface_opacity": -1e39, "blur": 999.0 },
        "fake_nitro": { "emoji_size": 1, "sticker_size": 50000 }
    }"#;
    fs::write(&path, raw).unwrap();

    let loaded = PhencordConfig::load_or_default(&path).unwrap();
    let def = BackdropConfig::default();
    assert_eq!(loaded.backdrop.dim, def.dim);
    assert_eq!(loaded.backdrop.surface_opacity, def.surface_opacity);
    assert_eq!(loaded.backdrop.blur, 64.0);
    assert_eq!(loaded.fake_nitro.emoji_size, 16);
    assert_eq!(loaded.fake_nitro.sticker_size, 1024);
    assert_eq!(loaded.updates.last_phoenix_sha, None);
    assert_eq!(loaded.updates.dismissed_phoenix_sha, None);
    assert_eq!(loaded.updates.dismissed_phoenix_version, None);

    // Verify atomic save works and sets 0o600 on Unix.
    loaded.save(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let reloaded = PhencordConfig::load_or_default(&path).unwrap();
    assert_eq!(loaded, reloaded);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn default_config_keeps_gate_bypass_fake_nitro_and_auto_check_off() {
    let cfg = PhencordConfig::default();
    assert!(!cfg.access_gate_bypass);
    assert!(!cfg.fake_nitro.enabled);
    assert!(!cfg.updates.auto_check);
}

#[test]
fn legacy_config_without_gate_bypass_field_parses_with_it_disabled() {
    let cfg: PhencordConfig = serde_json::from_str(r#"{"safe_mode":false}"#).unwrap();
    assert!(!cfg.access_gate_bypass);
}
