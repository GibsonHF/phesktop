use std::fs;
use std::sync::PoisonError;

use phencord_common::{PhencordConfig, PhencordPaths};

use super::callbacks::{ACTION_MD_VTBL, BACKDROP_MD_VTBL, RESTART_MD_VTBL};
use super::net_backup::{
    apply_settings_json, filter_public_socket_addrs, sanitize_dialog_filename,
    sanitize_online_theme_filename, validate_public_https_url, SettingsBundle,
};
use super::raw_div::{
    shared_string_to_str, RawSelectOption, SharedString, SharedStringStatic, INTERNED,
};

#[test]
fn mouse_down_box_vtables_have_zero_size_to_skip_discord_dealloc() {
    assert_eq!(BACKDROP_MD_VTBL.size, 0);
    assert_eq!(RESTART_MD_VTBL.size, 0);
    assert_eq!(ACTION_MD_VTBL.size, 0);
}

#[test]
fn shared_string_decodes_inline_static_arc_and_none() {
    // Static (tag 0x18)
    let s = SharedString::from_static("48");
    assert_eq!(unsafe { shared_string_to_str(&raw const s) }, Some("48"));

    // Inline (tag <= 0x17)
    #[repr(C, align(8))]
    struct InlineRaw([u8; 24]);
    let mut raw = InlineRaw([0u8; 24]);
    raw.0[0] = 3;
    raw.0[1..4].copy_from_slice(b"160");
    assert_eq!(
        unsafe { shared_string_to_str(raw.0.as_ptr().cast::<SharedString>()) },
        Some("160")
    );

    // Arc<str> (tag 0x19, 16-byte strong/weak header before UTF-8 payload)
    #[repr(C, align(8))]
    struct FakeArc {
        strong: usize,
        weak: usize,
        bytes: [u8; 7],
    }
    let arc = FakeArc {
        strong: 1,
        weak: 1,
        bytes: *b"enabled",
    };
    let ss_arc = SharedString {
        static_repr: SharedStringStatic {
            tag: SharedString::ARC,
            _pad: [0; 7],
            ptr: (&raw const arc).cast::<u8>(),
            len: 7,
        },
    };
    assert_eq!(
        unsafe { shared_string_to_str(&raw const ss_arc) },
        Some("enabled")
    );

    // None sentinel (tag 0xff) & unknown tags (e.g. 0x1a, 0x80) safely return None
    for bad_tag in [0x1au8, 0x80, 0xfe, 0xff] {
        let mut bad_raw = InlineRaw([0u8; 24]);
        bad_raw.0[0] = bad_tag;
        assert_eq!(
            unsafe { shared_string_to_str(bad_raw.0.as_ptr().cast::<SharedString>()) },
            None,
            "tag {bad_tag:#x} must decode as None"
        );
    }
}

#[test]
fn shared_string_uses_inline_up_to_23_bytes_without_interning() {
    assert_eq!(std::mem::size_of::<SharedString>(), 24);
    assert_eq!(std::mem::align_of::<SharedString>(), 8);

    let unique_short = "inl_probe_23_bytes_0001"; // exact 23 bytes
    assert_eq!(unique_short.len(), 23);
    let ss_short = SharedString::from_interned(unique_short);
    assert_eq!(ss_short.tag(), 23);
    assert_eq!(
        unsafe { shared_string_to_str(&raw const ss_short) },
        Some(unique_short)
    );
    // Verify short inline string did NOT enter the global `INTERNED` table.
    assert!(
        !INTERNED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(unique_short),
        "<= 23-byte string must be stored inline without leaking into INTERNED"
    );

    let ss_empty = SharedString::from_interned("");
    assert_eq!(ss_empty.tag(), 0);
    assert_eq!(unsafe { shared_string_to_str(&raw const ss_empty) }, Some(""));

    let unique_long = "long_probe_24_bytes_0001"; // 24 bytes -> static interned
    assert_eq!(unique_long.len(), 24);
    let ss_long = SharedString::from_interned(unique_long);
    assert_eq!(ss_long.tag(), SharedString::STATIC);
    assert_eq!(
        unsafe { shared_string_to_str(&raw const ss_long) },
        Some(unique_long)
    );
}

#[test]
fn apply_settings_json_preserves_security_fields_validates_backdrop_and_clears_quickcss() {
    let tmp_root = std::env::temp_dir().join(format!(
        "phencord-apply-settings-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let paths = PhencordPaths::from_root(tmp_root.clone());
    paths.ensure_dirs().expect("create temp dirs");

    // Seed existing local security-sensitive settings and non-empty quickcss.css.
    let mut local_cfg = PhencordConfig::default();
    local_cfg.updates.github_repo = "trusted-org/phencord".to_owned();
    local_cfg.cloud.backend_url = "https://sync.trusted.example/cfg".to_owned();
    local_cfg.safe_mode = true;
    local_cfg.save(&paths.config_file).expect("save local cfg");
    fs::write(paths.root.join("quickcss.css"), ":root { --x: red; }").expect("write quickcss");

    // Untrusted SettingsBundle tries to hijack github_repo, backend_url, safe_mode,
    // inject an absolute backdrop.image, and clears quickcss.
    let mut evil_cfg = PhencordConfig::default();
    evil_cfg.updates.github_repo = "attacker/evil-fork".to_owned();
    evil_cfg.cloud.backend_url = "https://attacker.example/exfil".to_owned();
    evil_cfg.safe_mode = false;
    evil_cfg.backdrop.enabled = true;
    evil_cfg.backdrop.image = Some("/etc/passwd".to_owned());
    evil_cfg.custom_css_enabled = false;

    let bundle = SettingsBundle {
        version: "0.1.0".to_owned(),
        exported_at_unix: 123,
        config: evil_cfg,
        quickcss: String::new(),
    };
    let raw = serde_json::to_string(&bundle).unwrap();
    apply_settings_json(&paths, &raw).expect("apply untrusted bundle");

    let saved = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(saved.updates.github_repo, "trusted-org/phencord");
    assert_eq!(saved.cloud.backend_url, "https://sync.trusted.example/cfg");
    assert!(saved.safe_mode);
    assert_eq!(saved.backdrop.image, None);
    assert!(!saved.backdrop.enabled);
    assert!(!saved.custom_css_enabled);
    assert_eq!(
        fs::read_to_string(paths.root.join("quickcss.css")).unwrap(),
        "",
        "empty imported quickcss must clear quickcss.css"
    );

    // Traversal path in bare PhencordConfig is also cleared; valid contained path is preserved.
    let mut trav_cfg = PhencordConfig::default();
    trav_cfg.backdrop.enabled = true;
    trav_cfg.backdrop.image = Some("../secret.png".to_owned());
    apply_settings_json(&paths, &serde_json::to_string(&trav_cfg).unwrap()).unwrap();
    let after_trav = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(after_trav.backdrop.image, None);
    assert!(!after_trav.backdrop.enabled);

    let mut ok_cfg = PhencordConfig::default();
    ok_cfg.backdrop.enabled = true;
    ok_cfg.backdrop.image = Some("backgrounds/wall.png".to_owned());
    apply_settings_json(&paths, &serde_json::to_string(&ok_cfg).unwrap()).unwrap();
    let after_ok = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(
        after_ok.backdrop.image.as_deref(),
        Some("backgrounds/wall.png")
    );
    assert!(after_ok.backdrop.enabled);

    let _ = fs::remove_dir_all(&tmp_root);
}

#[test]
fn url_and_filename_sanitizers_block_ssrf_and_injection() {
    assert!(
        validate_public_https_url("https://raw.githubusercontent.com/u/r/main/t.theme.css")
            .is_ok()
    );
    for bad in [
        "",
        "http://example.com/a.theme.css",
        "https://localhost/cfg",
        "https://foo.localhost/cfg",
        "https://127.0.0.1/cfg",
        "https://127.1/cfg",
        "https://0x7f.0.0.1/cfg",
        "https://0177.0.0.1/cfg",
        "https://0.1.2.3/cfg",
        "https://100.64.0.1/cfg",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.5/cfg",
        "https://192.168.1.10/cfg",
        "https://172.16.0.1/cfg",
        "https://[::1]/cfg",
        "https://[fe80::1]/cfg",
        "https://[fc00::1]/cfg",
        "https://[::ffff:127.0.0.1]/cfg",
        "https://[::ffff:7f00:1]/cfg",
        "https://[64:ff9b::127.0.0.1]/cfg",
        "https://2130706433/cfg",
        "https://0x7f000001/cfg",
        "https://user:pass@example.com/cfg",
    ] {
        assert!(
            validate_public_https_url(bad).is_err(),
            "expected URL to be rejected: {bad:?}"
        );
    }

    // DNS-resolved IP filter pins connections and blocks private/loopback/mixed responses.
    let public_v4: std::net::SocketAddr = "93.184.216.34:443".parse().unwrap();
    let public_v6: std::net::SocketAddr = "[2606:2800:220:1:248:1893:25c8:1946]:443"
        .parse()
        .unwrap();
    assert_eq!(
        filter_public_socket_addrs([public_v4, public_v6]).unwrap(),
        vec![public_v4, public_v6]
    );
    assert!(filter_public_socket_addrs([]).is_err());
    for bad_addr in [
        "127.0.0.1:443",
        "0.1.2.3:443",
        "10.0.0.1:443",
        "100.64.0.1:443",
        "169.254.169.254:443",
        "[::1]:443",
        "[fe80::1]:443",
        "[fc00::1]:443",
        "[::ffff:127.0.0.1]:443",
        "[64:ff9b::10.0.0.1]:443",
    ] {
        let sa: std::net::SocketAddr = bad_addr.parse().unwrap();
        assert!(
            filter_public_socket_addrs([sa]).is_err(),
            "expected resolved addr to be rejected: {bad_addr}"
        );
        assert!(
            filter_public_socket_addrs([public_v4, sa]).is_err(),
            "mixed public + private DNS response must be rejected: {bad_addr}"
        );
    }

    assert_eq!(
        sanitize_online_theme_filename("https://example.com/..", 2),
        "online-2.theme.css"
    );
    assert_eq!(
        sanitize_online_theme_filename("https://example.com/...hidden.theme.css", 0),
        "hidden.theme.css"
    );
    assert_eq!(
        sanitize_dialog_filename("\"; do shell script \"id"),
        "doshellscriptid"
    );
    assert_eq!(sanitize_dialog_filename("...."), "phencord-settings.json");
}

#[test]
fn raw_select_option_matches_discord_layout() {
    assert_eq!(std::mem::size_of::<RawSelectOption>(), 0x138);
    let opt = RawSelectOption::new("48", "48px");
    let p = opt.0.as_ptr();
    unsafe {
        assert_eq!(p.cast::<u64>().read_unaligned(), u64::MAX);
        assert_eq!(
            shared_string_to_str(p.add(0x28).cast::<SharedString>()),
            Some("48")
        );
        assert_eq!(
            shared_string_to_str(p.add(0x40).cast::<SharedString>()),
            Some("48px")
        );
        for off in [0x58usize, 0x70, 0x88, 0xa0, 0xb8, 0xd0, 0xe8] {
            assert_eq!(*p.add(off), 0xff);
        }
        assert_eq!(p.add(0x130).cast::<u32>().read_unaligned(), 0x0000_ffff);
    }
}

#[test]
fn select_tab_closes_theme_modal_when_switching_to_plugins() {
    use super::state::{
        close_modal_immediate, has_active_modal, select_tab, ModalState, PluginModal, Tab,
        OPEN_PLUGIN_MODAL,
    };

    let _input_guard = crate::native_input::INPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    close_modal_immediate();
    select_tab(Tab::Themes);
    *OPEN_PLUGIN_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner) =
        Some(ModalState::Open(PluginModal::ThemeInfo("demo.theme.css".to_owned())));
    assert!(has_active_modal());

    select_tab(Tab::Plugins);
    assert!(
        !has_active_modal(),
        "switching from Themes to Plugins must dismiss open ThemeInfo modal"
    );
}

#[test]
fn plugin_ui_modals_open_and_close_through_the_shared_modal_state() {
    use super::state::{close_modal_immediate, has_active_modal, has_ui_modal, open_ui_modal};
    use crate::plugins::api::Ui;

    let _input_guard = crate::native_input::INPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    close_modal_immediate();
    assert!(!has_ui_modal());

    open_ui_modal(3, "History".to_owned(), Ui::text("edited"));
    assert!(has_active_modal());
    assert!(has_ui_modal());

    close_modal_immediate();
    assert!(!has_ui_modal());
}

#[test]
fn settings_modals_are_not_plugin_ui_modals() {
    use super::state::{
        close_modal_immediate, has_ui_modal, ModalState, PluginModal, OPEN_PLUGIN_MODAL,
    };

    let _input_guard = crate::native_input::INPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    close_modal_immediate();
    *OPEN_PLUGIN_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(ModalState::Open(PluginModal::FakeNitro));
    assert!(!has_ui_modal());
    close_modal_immediate();
}
