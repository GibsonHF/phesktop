//! Unit tests for the 185-plugin inventory, schema validation, dependencies, and legacy aliases.

use std::collections::HashSet;

use phencord_common::PhencordConfig;

use super::*;
use crate::plugins::api::{SettingKind, ALL_PLUGIN_TAGS};

#[test]
fn inventory_has_185_unique_plugins_and_valid_schema() {
    let native = all_native_specs();
    let all = all_specs_including_fakenitro();

    assert_eq!(
        all.len(),
        185,
        "expected 185 total plugins (184 native + _core/accessGate), got {}",
        all.len()
    );
    assert_eq!(native.len(), 184);

    let mut seen_ids = HashSet::with_capacity(all.len());
    let mut duplicate_ids = Vec::new();
    let mut empty_metadata = Vec::new();
    let mut invalid_tags = Vec::new();
    let mut invalid_settings = Vec::new();
    let mut visibility_errors = Vec::new();
    let mut required_ids = Vec::new();
    let mut non_required_api_ids = Vec::new();

    for spec in &all {
        if !seen_ids.insert(spec.id) {
            duplicate_ids.push(spec.id);
        }
        if spec.id.trim().is_empty()
            || spec.name.trim().is_empty()
            || spec.description.trim().is_empty()
        {
            empty_metadata.push(format!(
                "id={:?} name={:?} desc_empty={}",
                spec.id,
                spec.name,
                spec.description.trim().is_empty()
            ));
        }
        assert!(
            find_spec(spec.id).is_some(),
            "find_spec failed for registered id '{}'",
            spec.id
        );

        let mut seen_tags = HashSet::new();
        for &tag in spec.tags {
            if !ALL_PLUGIN_TAGS.contains(&tag) {
                invalid_tags.push(format!("{}: invalid tag '{tag}'", spec.id));
            }
            if !seen_tags.insert(tag) {
                invalid_tags.push(format!("{}: duplicate tag '{tag}'", spec.id));
            }
        }

        let mut seen_setting_keys = HashSet::new();
        for setting in spec.settings {
            if setting.key.trim().is_empty() || setting.label.trim().is_empty() {
                invalid_settings.push(format!(
                    "{}: setting with empty key/label (key={:?}, label={:?})",
                    spec.id, setting.key, setting.label
                ));
            }
            if !seen_setting_keys.insert(setting.key) {
                invalid_settings.push(format!(
                    "{}: duplicate setting key '{}'",
                    spec.id, setting.key
                ));
            }
            match setting.kind {
                SettingKind::Select { default, options } => {
                    if options.is_empty() {
                        invalid_settings.push(format!(
                            "{}.{}: Select has empty options",
                            spec.id, setting.key
                        ));
                    } else {
                        if !options.iter().any(|o| o.value == default) {
                            let vals: Vec<&str> = options.iter().map(|o| o.value).collect();
                            invalid_settings.push(format!(
                                "{}.{}: Select default {:?} not in options {:?}",
                                spec.id, setting.key, default, vals
                            ));
                        }
                        let mut seen_vals = HashSet::new();
                        for opt in options {
                            if opt.label.trim().is_empty() {
                                invalid_settings.push(format!(
                                    "{}.{}: Select option value {:?} has empty label",
                                    spec.id, setting.key, opt.value
                                ));
                            }
                            if !seen_vals.insert(opt.value) {
                                invalid_settings.push(format!(
                                    "{}.{}: duplicate Select option value {:?}",
                                    spec.id, setting.key, opt.value
                                ));
                            }
                        }
                    }
                }
                SettingKind::Number {
                    default,
                    min,
                    max,
                    step,
                    ..
                } => {
                    if !default.is_finite()
                        || !min.is_finite()
                        || !max.is_finite()
                        || !step.is_finite()
                        || min > max
                        || default < min
                        || default > max
                        || step < 0.0
                    {
                        invalid_settings.push(format!(
                            "{}.{}: Number out of bounds (default={default}, min={min}, max={max}, step={step})",
                            spec.id, setting.key
                        ));
                    }
                }
                SettingKind::Bool { .. } | SettingKind::String { .. } => {}
            }
        }

        if spec.required {
            required_ids.push(spec.id);
            if spec.hidden || !spec.default_enabled {
                visibility_errors.push(format!(
                    "{}: required plugin must have hidden=false, default_enabled=true (got hidden={}, default_enabled={})",
                    spec.id, spec.hidden, spec.default_enabled
                ));
            }
        } else if spec.id.starts_with("_api/") {
            non_required_api_ids.push(spec.id);
            if !spec.hidden || spec.default_enabled {
                visibility_errors.push(format!(
                    "{}: non-required _api/* plugin must have hidden=true, default_enabled=false (got hidden={}, default_enabled={})",
                    spec.id, spec.hidden, spec.default_enabled
                ));
            }
        } else if spec.id != FAKENITRO_SPEC.id && spec.default_enabled {
            visibility_errors.push(format!(
                "{}: non-required user plugin should default to disabled",
                spec.id
            ));
        }
    }

    assert!(
        duplicate_ids.is_empty(),
        "duplicate plugin IDs: {duplicate_ids:?}"
    );
    assert!(
        empty_metadata.is_empty(),
        "empty plugin metadata: {empty_metadata:#?}"
    );
    assert!(invalid_tags.is_empty(), "invalid tags: {invalid_tags:#?}");
    assert!(
        invalid_settings.is_empty(),
        "invalid settings schema:\n{}",
        invalid_settings.join("\n")
    );
    assert!(
        visibility_errors.is_empty(),
        "visibility/required invariants failed:\n{}",
        visibility_errors.join("\n")
    );
    assert_eq!(
        required_ids.len(),
        8,
        "expected exactly 8 required plugins, got {}: {:?}",
        required_ids.len(),
        required_ids
    );
    assert_eq!(
        non_required_api_ids.len(),
        11,
        "expected 11 non-required hidden _api/* dependency plugins, got {}: {:?}",
        non_required_api_ids.len(),
        non_required_api_ids
    );
    for expected in [
        "_core/settings",
        "_core/noTrack",
        "_core/fixDiscordCss",
        "_core/concatenatedComponentExtractor",
        "_core/supportHelper",
        "_api/badges",
        "_api/contextMenu",
        "_api/notices",
    ] {
        assert!(
            required_ids.contains(&expected),
            "missing required plugin '{expected}'"
        );
    }
}

#[test]
fn inventory_all_plugin_dependencies_resolve_via_find_spec() {
    let mut unresolved_deps = Vec::new();
    for spec in all_specs_including_fakenitro() {
        for &dep in spec.dependencies {
            if find_spec(dep).is_none() {
                unresolved_deps.push(format!("{} -> {:?}", spec.id, dep));
            }
        }
    }
    assert!(
        unresolved_deps.is_empty(),
        "unresolved plugin dependencies (must use canonical IDs like `_api/...` so `compute_desired_active` resolves them):\n{}",
        unresolved_deps.join("\n")
    );
}

#[test]
fn legacy_aliases_resolve_cleanly_in_canonical_id_find_spec_and_is_enabled() {
    assert_eq!(canonical_plugin_id("fakenitro"), "fakeNitro");
    assert_eq!(canonical_plugin_id("message-logger"), "messageLogger");
    assert_eq!(canonical_plugin_id("no-telemetry"), "_core/noTrack");
    assert_eq!(canonical_plugin_id("silent-typing"), "silentTyping");
    assert_eq!(canonical_plugin_id("clearURLs"), "clearURLs");

    let fn_spec = find_spec("fakenitro").expect("fakenitro alias");
    assert_eq!(fn_spec.id, "fakeNitro");
    let ml_spec = find_spec("message-logger").expect("message-logger alias");
    assert_eq!(ml_spec.id, "messageLogger");
    let nt_spec = find_spec("no-telemetry").expect("no-telemetry alias");
    assert_eq!(nt_spec.id, "_core/noTrack");
    let st_spec = find_spec("silent-typing").expect("silent-typing alias");
    assert_eq!(st_spec.id, "silentTyping");

    let mut cfg = PhencordConfig::default();
    cfg.plugins.clear();

    // FakeNitro honors `cfg.fake_nitro.enabled`.
    cfg.fake_nitro.enabled = true;
    assert!(is_enabled(&cfg, fn_spec));
    cfg.fake_nitro.enabled = false;
    assert!(!is_enabled(&cfg, fn_spec));

    // Required `_core/noTrack` stays enabled even if legacy key is false.
    cfg.plugins.insert("no-telemetry".to_owned(), false);
    assert!(is_enabled(&cfg, nt_spec));

    // Legacy slugs enable/disable their canonical plugins when canonical key is absent.
    assert!(!is_enabled(&cfg, ml_spec));
    cfg.plugins.insert("message-logger".to_owned(), true);
    assert!(is_enabled(&cfg, ml_spec));

    assert!(!is_enabled(&cfg, st_spec));
    cfg.plugins.insert("silent-typing".to_owned(), true);
    assert!(is_enabled(&cfg, st_spec));

    // Canonical key overrides legacy alias when both are present.
    cfg.plugins.insert("messageLogger".to_owned(), false);
    assert!(!is_enabled(&cfg, ml_spec));
    cfg.plugins.insert("silentTyping".to_owned(), false);
    assert!(!is_enabled(&cfg, st_spec));
}

#[test]
fn plugin_support_lists_are_valid_disjoint_and_accurate() {
    use std::collections::HashMap;

    use crate::plugins::api::PluginSpec;

    use super::support::{NOT_YET_WORKING_IDS, UNSUPPORTED_ON_PHOENIX_IDS};
    use super::tests_lifecycle::TestEnvGuard;

    let _env = TestEnvGuard::acquire();

    let all = all_specs_including_fakenitro();
    let by_id: HashMap<&str, &PluginSpec> = all.iter().map(|s| (s.id, *s)).collect();

    let mut seen = HashSet::new();
    for &id in UNSUPPORTED_ON_PHOENIX_IDS {
        let spec = by_id
            .get(id)
            .unwrap_or_else(|| panic!("unknown plugin id in UNSUPPORTED_ON_PHOENIX_IDS: {id}"));
        assert!(!spec.required && !spec.hidden, "unexpected core/hidden id {id}");
        assert!(seen.insert(id), "duplicate plugin id in support lists: {id}");
        assert_eq!(plugin_support(id), PluginSupport::UnsupportedOnPhoenix);
        assert!(!plugin_support(id).is_working());
        assert!(plugin_support(id).card_badge().is_some());
        assert!(plugin_support(id).modal_notice().is_some());
    }

    for &id in NOT_YET_WORKING_IDS {
        let spec = by_id
            .get(id)
            .unwrap_or_else(|| panic!("unknown plugin id in NOT_YET_WORKING_IDS: {id}"));
        assert!(!spec.hidden, "a hidden plugin has no card to mark: {id}");
        assert!(seen.insert(id), "duplicate/overlapping plugin id in support lists: {id}");
        assert_eq!(plugin_support(id), PluginSupport::NotYetWorking);
        assert!(!plugin_support(id).is_working());
        assert_eq!(plugin_support(id).card_badge(), Some("Not working yet"));
        assert!(plugin_support(id).modal_notice().is_some());
    }

    for &id in super::support::BUILT_INTO_DISCORD_IDS {
        let spec = by_id
            .get(id)
            .unwrap_or_else(|| panic!("unknown plugin id in BUILT_INTO_DISCORD_IDS: {id}"));
        assert!(
            !spec.hidden && spec.capabilities.is_empty(),
            "{id} must have a card and no hooks"
        );
        assert!(
            seen.insert(id),
            "duplicate/overlapping plugin id in support lists: {id}"
        );
        assert_eq!(plugin_support(id), PluginSupport::BuiltIntoDiscord);
        assert!(!plugin_support(id).is_working());
        assert_eq!(plugin_support(id).card_badge(), Some("Built into Discord"));
    }
    // Discord already saves voice messages; colorSighted has no status dot painter yet.
    assert_eq!(plugin_support("voiceDownload"), PluginSupport::BuiltIntoDiscord);
    assert_eq!(plugin_support("colorSighted"), PluginSupport::NotYetWorking);

    // Spot-check genuinely working native plugins (cross-platform + OS-specific desktop hooks).
    for id in [
        "fakeNitro",
        "fakenitro",
        "silentTyping",
        "volumeBooster",
        "alwaysExpandRoles",
        "noTypingAnimation",
        "loadingQuotes",
        "noMosaic",
        "customRPC",
        "customIdle",
        "streamerModeOnStream",
        "notificationVolume",
    ] {
        assert_eq!(plugin_support(id), PluginSupport::Native, "{id} should be Native");
        assert!(plugin_support(id).is_working());
        assert!(plugin_support(id).card_badge().is_none());
        assert!(plugin_support(id).modal_notice().is_none());
    }
    for id in [
        "noF1",
        "noSystemBadge.discordDesktop",
        "openInApp",
    ] {
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            assert_eq!(plugin_support(id), PluginSupport::Native, "{id} should be Native");
            assert!(plugin_support(id).is_working());
        } else {
            assert!(
                plugin_support(id).is_unavailable_on_platform(),
                "{id} should be unavailable on this platform"
            );
        }
    }
    for id in ["spotifyControls", "relationshipNotifier"] {
        if cfg!(any(target_os = "macos", target_os = "windows", all(target_os = "linux", target_arch = "x86_64"))) {
            assert_eq!(plugin_support(id), PluginSupport::Native, "{id} should be Native");
            assert!(plugin_support(id).is_working());
        } else {
            assert!(
                plugin_support(id).is_unavailable_on_platform(),
                "{id} should be unavailable on this platform"
            );
        }
    }
    for id in ["ircColors", "hideAttachments"] {
        if cfg!(any(
            target_os = "macos",
            target_os = "windows",
            all(target_os = "linux", target_arch = "x86_64")
        )) {
            assert_eq!(plugin_support(id), PluginSupport::Native, "{id} should be Native");
            assert!(plugin_support(id).is_working());
        } else {
            assert!(
                plugin_support(id).is_unavailable_on_platform(),
                "{id} should be unavailable on this platform"
            );
        }
    }
}
