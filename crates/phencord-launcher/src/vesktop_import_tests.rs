use phencord_common::UpdateConfig;
use serde_json::json;

use super::*;

fn vesktop_settings() -> Value {
    json!({
        "autoUpdate": true,
        "autoUpdateNotification": true,
        "useQuickCss": true,
        "themeLinks": ["https://example.invalid/a.theme.css"],
        "enabledThemes": [],
        "plugins": {
            "CommandsAPI": { "enabled": true },
            "BadgeAPI": { "enabled": true },
            "AnonymiseFileNames": {
                "enabled": true,
                "anonymiseByDefault": true,
                "method": 0,
                "randomisedLength": 7,
                "consistent": "image"
            },
            "BetterFolders": { "enabled": false, "sidebar": true },
            "Dearrow": { "enabled": true, "hideButton": false, "replaceElements": 0 },
            "FakeNitro": {
                "enabled": true,
                "enableEmojiBypass": true,
                "emojiSize": 64,
                "enableStickerBypass": true,
                "enableStreamQualityBypass": true,
                "transformCompoundSentence": false,
                "useHyperLinks": false,
                "hyperLinkText": "{{NAME}}!"
            },
            "MessageLogger": {
                "enabled": true,
                "deleteStyle": "text",
                "logEdits": true,
                "ignoreUsers": ""
            },
            "NoTrack": { "enabled": true, "disableAnalytics": true, "allowBadgeTracking": true },
            "Settings": { "enabled": true, "settingsLocation": "aboveNitro" },
            "SilentTyping": { "enabled": true, "isEnabled": true, "showIcon": false },
            "SpotifyControls": { "enabled": true, "hoverControls": false },
            "TypingIndicator": { "enabled": true, "indicatorMode": 3 },
            "VoiceChatDoubleClick": { "enabled": true },
            "VoiceDownload": { "enabled": true },
            "YoutubeAdblock": { "enabled": true },
            "WebKeybinds": { "enabled": true, "showNavigationButtons": true },
            "WebRichPresence (arRPC)": { "enabled": true },
            "USRBG": { "enabled": true, "nitroFirst": true }
        }
    })
}

fn plugin<'a>(plan: &'a ImportPlan, id: &str) -> &'a ImportedPlugin {
    plan.plugins
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("{id} was not imported"))
}

fn skipped(plan: &ImportPlan, name: &str) -> bool {
    plan.skipped.iter().any(|(n, _)| n == name)
}

fn temp_paths(label: &str) -> PhencordPaths {
    let root = env::temp_dir().join(format!("phencord-import-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    PhencordPaths::from_root(root)
}

fn vesktop_dir(label: &str, quick_css: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("phencord-vesktop-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("settings")).unwrap();
    fs::write(
        dir.join("settings/settings.json"),
        serde_json::to_string(&vesktop_settings()).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("settings/quickCss.css"), quick_css).unwrap();
    dir
}

#[test]
fn enabled_plugins_map_onto_fork_ids() {
    let plan = build_plan(&vesktop_settings(), None);
    let ids: Vec<&str> = plan.plugins.iter().map(|p| p.id.as_str()).collect();
    for expected in [
        "anonymiseFileNames",
        "dearrow",
        "messageLogger",
        "_core/noTrack",
        "silentTyping",
        "typingIndicator",
        "vcDoubleClick",
        "usrbg",
    ] {
        assert!(ids.contains(&expected), "{expected} missing from {ids:?}");
    }
    assert!(!ids.contains(&"betterFolders"));
}

#[test]
fn infrastructure_web_only_and_dropped_plugins_are_skipped_with_reasons() {
    let plan = build_plan(&vesktop_settings(), None);
    for name in [
        "CommandsAPI",
        "BadgeAPI",
        "Settings",
        "WebKeybinds",
        "YoutubeAdblock",
        "VoiceDownload",
        "SpotifyControls",
        "WebRichPresence (arRPC)",
    ] {
        assert!(skipped(&plan, name), "{name} should be skipped");
    }
    assert!(plan.plugins.iter().all(|p| p.vencord_name != "FakeNitro"));
}

#[test]
fn plugin_settings_keep_their_keys_and_drop_only_enabled() {
    let plan = build_plan(&vesktop_settings(), None);
    let logger = plugin(&plan, "messageLogger");
    assert_eq!(logger.settings.get("deleteStyle"), Some(&json!("text")));
    assert_eq!(logger.settings.get("logEdits"), Some(&json!(true)));
    assert_eq!(logger.settings.get("ignoreUsers"), Some(&json!("")));
    assert!(!logger.settings.contains_key("enabled"));
    let anonymise = plugin(&plan, "anonymiseFileNames");
    assert_eq!(anonymise.settings.get("randomisedLength"), Some(&json!(7)));
    assert_eq!(anonymise.settings.get("consistent"), Some(&json!("image")));
}

#[test]
fn numeric_and_boolean_select_values_become_strings() {
    let plan = build_plan(&vesktop_settings(), None);
    assert_eq!(
        plugin(&plan, "anonymiseFileNames").settings.get("method"),
        Some(&json!("0"))
    );
    assert_eq!(
        plugin(&plan, "dearrow").settings.get("replaceElements"),
        Some(&json!("0"))
    );
    assert_eq!(
        plugin(&plan, "typingIndicator").settings.get("indicatorMode"),
        Some(&json!("3"))
    );
    assert_eq!(
        plugin(&plan, "usrbg").settings.get("nitroFirst"),
        Some(&json!("true"))
    );
}

#[test]
fn fake_nitro_options_are_copied_but_it_stays_disabled() {
    let plan = build_plan(&vesktop_settings(), None);
    assert!(plan.fake_nitro_was_enabled);
    let mut config = PhencordConfig::default();
    config.fake_nitro.enabled = true;
    plan.apply(&mut config).unwrap();
    assert!(!config.fake_nitro.enabled);
    assert_eq!(config.plugins.get("fakeNitro"), Some(&false));
    assert_eq!(config.fake_nitro.emoji_size, 64);
    assert!(!config.fake_nitro.use_hyperlinks);
    assert_eq!(config.fake_nitro.hyperlink_text, "{{NAME}}!");
}

#[test]
fn legit_defaults_hold_even_over_an_existing_permissive_config() {
    let plan = build_plan(&vesktop_settings(), None);
    let mut config = PhencordConfig {
        access_gate_bypass: true,
        updates: UpdateConfig {
            auto_check: true,
            ..Default::default()
        },
        ..Default::default()
    };
    plan.apply(&mut config).unwrap();
    assert!(!config.access_gate_bypass);
    assert!(!config.updates.auto_check);
    assert!(!config.fake_nitro.enabled);
}

#[test]
fn apply_enables_plugins_writes_settings_and_drops_legacy_aliases() {
    let plan = build_plan(&vesktop_settings(), None);
    let mut config = PhencordConfig::default();
    assert!(config.plugins.contains_key("silent-typing"));
    plan.apply(&mut config).unwrap();
    assert_eq!(config.plugins.get("silentTyping"), Some(&true));
    assert_eq!(config.plugins.get("messageLogger"), Some(&true));
    assert_eq!(config.plugins.get("_core/noTrack"), Some(&true));
    assert!(!config.plugins.contains_key("silent-typing"));
    assert!(!config.plugins.contains_key("message-logger"));
    assert!(!config.plugins.contains_key("no-telemetry"));
    assert_eq!(config.plugin_setting_str("anonymiseFileNames", "method", ""), "0");
    assert_eq!(config.plugin_setting_f64("anonymiseFileNames", "randomisedLength", 0.0), 7.0);
    assert!(!config.plugin_setting_bool("silentTyping", "showIcon", true));
}

#[test]
fn plugins_disabled_in_vencord_are_left_alone() {
    let plan = build_plan(&vesktop_settings(), None);
    let mut config = PhencordConfig::default();
    plan.apply(&mut config).unwrap();
    assert!(!config.plugins.contains_key("betterFolders"));
}

#[test]
fn quick_css_and_theme_links_are_carried_over() {
    let plan = build_plan(&vesktop_settings(), Some("body { color: red; }"));
    assert_eq!(plan.quick_css.as_deref(), Some("body { color: red; }"));
    let mut config = PhencordConfig {
        custom_css_enabled: false,
        ..Default::default()
    };
    plan.apply(&mut config).unwrap();
    assert!(config.custom_css_enabled);
    assert_eq!(config.online_themes, vec!["https://example.invalid/a.theme.css"]);
}

#[test]
fn blank_quick_css_is_not_imported() {
    assert!(build_plan(&vesktop_settings(), Some("  \n")).quick_css.is_none());
    assert!(build_plan(&vesktop_settings(), None).quick_css.is_none());
}

#[test]
fn describe_lists_mappings_and_forced_defaults() {
    let text = build_plan(&vesktop_settings(), None).describe();
    assert!(text.contains("VoiceChatDoubleClick -> vcDoubleClick"));
    assert!(text.contains("YoutubeAdblock: web-only"));
    assert!(text.contains("FakeNitro was enabled in Vencord. It stays DISABLED"));
    assert!(text.contains("access_gate_bypass = false"));
}

#[test]
fn dry_run_leaves_the_config_untouched() {
    let paths = temp_paths("dry");
    let from = vesktop_dir("dry", "");
    cmd_import_vesktop(Some(from.clone()), &paths, true).unwrap();
    assert!(!paths.config_file.exists());
    let _ = fs::remove_dir_all(&paths.root);
    let _ = fs::remove_dir_all(&from);
}

#[test]
fn import_backs_up_an_existing_config_before_replacing_it() {
    let paths = temp_paths("backup");
    let from = vesktop_dir("backup", "a { b: c }");
    paths.ensure_dirs().unwrap();
    let mut original = PhencordConfig::default();
    original.favorite_plugins.push("keepMe".to_owned());
    original.save(&paths.config_file).unwrap();
    let original_bytes = fs::read(&paths.config_file).unwrap();
    fs::write(paths.root.join("quickcss.css"), "old {}").unwrap();

    cmd_import_vesktop(Some(from.clone()), &paths, false).unwrap();

    let backups: Vec<_> = fs::read_dir(&paths.root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".bak-"))
        .collect();
    assert!(backups.iter().any(|n| n.starts_with("config.json.bak-")), "{backups:?}");
    assert!(backups.iter().any(|n| n.starts_with("quickcss.css.bak-")), "{backups:?}");
    let backup_name = backups.iter().find(|n| n.starts_with("config.json.bak-")).unwrap();
    assert_eq!(fs::read(paths.root.join(backup_name)).unwrap(), original_bytes);

    let imported = PhencordConfig::load_or_default(&paths.config_file).unwrap();
    assert_eq!(imported.favorite_plugins, vec!["keepMe"]);
    assert_eq!(imported.plugins.get("messageLogger"), Some(&true));
    assert!(!imported.fake_nitro.enabled);
    assert_eq!(
        fs::read_to_string(paths.root.join("quickcss.css")).unwrap(),
        "a { b: c }"
    );
    let _ = fs::remove_dir_all(&paths.root);
    let _ = fs::remove_dir_all(&from);
}

#[test]
fn import_without_an_existing_config_creates_one_without_a_backup() {
    let paths = temp_paths("fresh");
    let from = vesktop_dir("fresh", "");
    cmd_import_vesktop(Some(from.clone()), &paths, false).unwrap();
    assert!(paths.config_file.exists());
    let leftovers = fs::read_dir(&paths.root)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".bak-"))
        .count();
    assert_eq!(leftovers, 0);
    assert!(!paths.root.join("quickcss.css").exists());
    let _ = fs::remove_dir_all(&paths.root);
    let _ = fs::remove_dir_all(&from);
}
