//! Unit tests for `permissions_rpc_dev` (part A: metadata, permissions, timeouts, URLs, CustomRPC, ViewRaw, timings, role dot, idle).

use std::collections::HashSet;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::{NativePlugin, PluginContext, ALL_PLUGIN_TAGS};

use super::*;

pub(super) fn find_plugin<'a>(list: &'a [Box<dyn NativePlugin>], id: &str) -> &'a dyn NativePlugin {
    list.iter()
        .find(|p| p.spec().id == id)
        .map(Box::as_ref)
        .expect("plugin id should exist in batch")
}

#[test]
fn batch_has_exact_29_unique_plugins_with_valid_metadata() {
    let list = plugins();
    assert_eq!(list.len(), 29);

    let mut seen = HashSet::new();
    for p in &list {
        let spec = p.spec();
        assert!(seen.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(!spec.default_enabled, "plugin {} must default to disabled", spec.id);
        assert!(!spec.name.is_empty());
        assert!(!spec.description.is_empty());
        assert!(!spec.authors.is_empty());
        for &tag in spec.tags {
            assert!(
                ALL_PLUGIN_TAGS.contains(&tag),
                "unknown tag '{tag}' on plugin '{}'",
                spec.id
            );
        }
    }
}

#[test]
fn permissions_viewer_decodes_all_standard_bits_0_to_46_and_respects_sort_order() {
    // Verify all 47 standard Discord bits 0..=46 are decoded cleanly.
    let all_0_to_46 = (1u64 << 47) - 1;
    let decoded = decode_permissions(all_0_to_46);
    assert_eq!(decoded.len(), 47);

    // Verify alphabetically sorted human-readable names.
    for pair in decoded.windows(2) {
        assert!(pair[0].name <= pair[1].name);
    }

    // Verify bit 0, bit 3 (Administrator), bit 40 (Timeout Members), bit 46 (Send Voice Messages).
    let bitfield = (1u64 << 0) | (1u64 << 3) | (1u64 << 40) | (1u64 << 46);
    let parsed = parse_permissions_bitfield(&bitfield.to_string()).expect("valid bitfield");
    let subset = decode_permissions(parsed);
    let keys: Vec<&str> = subset.iter().map(|f| f.key).collect();
    assert_eq!(
        keys,
        vec![
            "ADMINISTRATOR",
            "CREATE_INSTANT_INVITE",
            "SEND_VOICE_MESSAGES",
            "MODERATE_MEMBERS",
        ]
    );

    // Verify permissionsSortOrder setting (HighestRole vs LowestRole).
    let roles = vec![
        RolePermissionInput {
            id: "100".to_owned(),
            name: "Member".to_owned(),
            position: 1,
            permissions: 1u64 << 11, // SEND_MESSAGES
        },
        RolePermissionInput {
            id: "200".to_owned(),
            name: "Moderator".to_owned(),
            position: 10,
            permissions: (1u64 << 11) | (1u64 << 13), // SEND_MESSAGES | MANAGE_MESSAGES
        },
    ];

    let list = plugins();
    let plugin = find_plugin(&list, "permissionsViewer");

    let mut cfg = PhencordConfig::default();
    let ctx_high = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(
        permissions_sort_order_from_ctx(&ctx_high),
        PermissionsSortOrder::HighestRole
    );
    let granted_high =
        resolve_role_permissions(&roles, permissions_sort_order_from_ctx(&ctx_high));
    let send_high = granted_high
        .iter()
        .find(|g| g.flag.key == "SEND_MESSAGES")
        .expect("SEND_MESSAGES granted");
    assert_eq!(send_high.granted_by_role_name, "Moderator");

    cfg.set_plugin_setting("permissionsViewer", "permissionsSortOrder", json!("1"));
    let ctx_low = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(
        permissions_sort_order_from_ctx(&ctx_low),
        PermissionsSortOrder::LowestRole
    );
    let granted_low =
        resolve_role_permissions(&roles, permissions_sort_order_from_ctx(&ctx_low));
    let send_low = granted_low
        .iter()
        .find(|g| g.flag.key == "SEND_MESSAGES")
        .expect("SEND_MESSAGES granted");
    assert_eq!(send_low.granted_by_role_name, "Member");
}

#[test]
fn show_timeout_duration_parses_iso8601_and_formats_styles() {
    let now = parse_iso8601_epoch_secs("2026-12-09T22:00:00Z").expect("valid base time");
    let until_str = "2026-12-10T01:15:30+02:00"; // 2026-12-09T23:15:30Z -> +1h 15m 30s
    let rem = remaining_timeout_secs(until_str, now).expect("future timeout");
    assert_eq!(rem, 3600 + 15 * 60 + 30);

    assert_eq!(format_timeout_duration(rem, "ssalggnikool"), "1h 15m 30s");
    assert_eq!(
        format_timeout_duration(rem, "human"),
        "1 hour, 15 minutes, 30 seconds remaining"
    );
    assert_eq!(
        format_timeout_duration(rem, "tooltip"),
        "1 hour, 15 minutes, 30 seconds remaining"
    );

    // Expired and malformed timestamps return None safely.
    assert!(remaining_timeout_secs("2026-12-09T21:59:59Z", now).is_none());
    assert!(remaining_timeout_secs("not-a-timestamp", now).is_none());
    assert!(parse_iso8601_epoch_secs("2025-02-29T00:00:00Z").is_none()); // non-leap year

    // Incoming message helper honors communication_disabled_until.
    let msg = json!({
        "id": "999",
        "author": { "id": "42" },
        "member": { "communication_disabled_until": "2026-12-11T00:00:00Z" }
    });
    let info = compute_timeout_from_message(&msg, now, "ssalggnikool").expect("active timeout");
    assert_eq!(info.formatted, "1d 2h");
}

#[test]
fn copy_user_urls_validates_and_formats_canonical_links() {
    assert_eq!(
        format_user_url("123456789012345678").as_deref(),
        Some("<https://discord.com/users/123456789012345678>")
    );
    assert_eq!(
        format_user_url_from_json(&json!({ "author": { "id": "80351110224678912" } })).as_deref(),
        Some("<https://discord.com/users/80351110224678912>")
    );
    assert!(format_user_url("").is_none());
    assert!(format_user_url("0").is_none());
    assert!(format_user_url("not-a-snowflake").is_none());
    assert!(format_user_url("12345/evil").is_none());
}

#[test]
fn custom_rpc_validates_and_builds_discord_activity_payload() {
    let list = plugins();
    let plugin = find_plugin(&list, "customRPC");

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("customRPC", "enablePresence", json!(true));
    cfg.set_plugin_setting("customRPC", "appID", json!("1108588077900898414"));
    cfg.set_plugin_setting("customRPC", "appName", json!("Phencord Native"));
    cfg.set_plugin_setting("customRPC", "details", json!("Building Rust plugins"));
    cfg.set_plugin_setting("customRPC", "state", json!("28/28 passing"));
    cfg.set_plugin_setting("customRPC", "type", json!("0"));
    cfg.set_plugin_setting("customRPC", "timestampMode", json!("1"));
    cfg.set_plugin_setting("customRPC", "imageBig", json!("https://example.com/big.png"));
    cfg.set_plugin_setting("customRPC", "imageBigTooltip", json!("Large Icon"));
    cfg.set_plugin_setting("customRPC", "imageSmall", json!("rust_badge"));
    cfg.set_plugin_setting("customRPC", "buttonOneText", json!("Docs"));
    cfg.set_plugin_setting("customRPC", "buttonOneURL", json!("https://example.com/docs"));

    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let payload = build_custom_rpc_activity(&ctx, 1_700_000_000_000, 1_700_000_060_000)
        .expect("valid CustomRPC")
        .expect("presence enabled");

    assert_eq!(payload["application_id"], "1108588077900898414");
    assert_eq!(payload["name"], "Phencord Native");
    assert_eq!(payload["type"], 0);
    assert_eq!(payload["details"], "Building Rust plugins");
    assert_eq!(payload["state"], "28/28 passing");
    assert_eq!(payload["timestamps"]["start"], 1_700_000_000_000u64);
    assert_eq!(payload["assets"]["large_image"], "https://example.com/big.png");
    assert_eq!(payload["assets"]["small_image"], "rust_badge");
    assert_eq!(payload["buttons"], json!(["Docs"]));
    assert_eq!(
        payload["metadata"]["button_urls"],
        json!(["https://example.com/docs"])
    );

    // Discord's local RPC rejects Streaming, so an old Streaming setting is sent as Playing.
    cfg.set_plugin_setting("customRPC", "type", json!("1"));
    cfg.set_plugin_setting("customRPC", "streamLink", json!("https://twitch.tv/phencord"));
    let ctx_stream = PluginContext::new(plugin.spec(), &cfg);
    let stream_payload = build_custom_rpc_activity(&ctx_stream, 0, 0)
        .expect("valid RPC")
        .expect("presence enabled");
    assert_eq!(stream_payload["type"], 0);
    assert!(stream_payload.get("url").is_none());

    // Disabled presence returns Ok(None).
    cfg.set_plugin_setting("customRPC", "enablePresence", json!(false));
    let ctx_off = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(build_custom_rpc_activity(&ctx_off, 0, 0).expect("ok"), None);
}

#[test]
fn view_raw_sorts_keys_strips_sensitive_data_and_honors_target_toggles() {
    let _cache_lock = super::view_raw::RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let list = plugins();
    let plugin = find_plugin(&list, "viewRaw");

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("viewRaw", "clickMethod", json!("Right"));
    cfg.set_plugin_setting("viewRaw", "sortKeys", json!(true));
    cfg.set_plugin_setting("viewRaw", "stripSensitiveData", json!(true));
    cfg.set_plugin_setting("viewRaw", "showRawGuild", json!(false));

    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let user_obj = json!({
        "z_field": 1,
        "email": "secret@example.com",
        "phone": "+15550001234",
        "a_field": "hello",
        "id": "123456789012345678"
    });

    let formatted = inspect_raw_object(RawInspectKind::User, &user_obj, &ctx)
        .expect("showRawUser defaults to true");
    assert!(!formatted.contains("secret@example.com"));
    assert!(!formatted.contains("+15550001234"));
    let pos_a = formatted.find("\"a_field\"").expect("a_field");
    let pos_id = formatted.find("\"id\"").expect("id");
    let pos_z = formatted.find("\"z_field\"").expect("z_field");
    assert!(pos_a < pos_id && pos_id < pos_z);

    // Disabled guild inspection returns None.
    assert!(inspect_raw_object(RawInspectKind::Guild, &json!({"id": "1"}), &ctx).is_none());

    // Dynamic CSS honors clickMethod = Right.
    let css = plugin.dynamic_css(&ctx).expect("viewRaw CSS");
    assert!(css.contains("--phencord-viewraw-click: \"right\""));

    // Incoming message observer populates raw message cache without mutating message.
    let mut msg = json!({ "id": "msg_raw_1", "content": "raw inspect me" });
    assert!(!plugin.on_incoming_message(&mut msg, &ctx));
    let cached = cached_raw_message("msg_raw_1").expect("cached raw message");
    assert!(cached.contains("raw inspect me"));
}

#[test]
fn startup_timings_records_real_monotonic_marks() {
    let list = plugins();
    let plugin = find_plugin(&list, "startupTimings");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let before_len = startup_timings_snapshot().len();
    plugin.on_enable(&ctx);
    let m1 = record_startup_timing("test:phase_1");
    let m2 = record_startup_timing("test:phase_2");
    assert!(m2.since_boot_us >= m1.since_boot_us);

    let marks = startup_timings_snapshot();
    assert!(marks.len() >= before_len + 3);
    let report = format_startup_timings_report();
    assert!(report.contains("plugin:startupTimings:enabled"));
    assert!(report.contains("test:phase_2"));
}

#[test]
fn better_role_dot_honors_both_styles_and_popout_copy() {
    let list = plugins();
    let plugin = find_plugin(&list, "betterRoleDot");

    let mut cfg = PhencordConfig::default();
    let ctx_default = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(role_dot_copy_color(0x5865F2, false, &ctx_default).as_deref(), Some("#5865f2"));
    assert_eq!(role_dot_copy_color(0x5865F2, true, &ctx_default), None);
    let css_default = plugin.dynamic_css(&ctx_default).expect("css");
    assert!(!css_default.contains("--phencord-role-dot-both-styles"));

    cfg.set_plugin_setting("betterRoleDot", "bothStyles", json!(true));
    cfg.set_plugin_setting("betterRoleDot", "copyRoleColorInProfilePopout", json!(true));
    let ctx_enabled = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(role_dot_copy_color(0x5865F2, true, &ctx_enabled).as_deref(), Some("#5865f2"));
    let css_enabled = plugin.dynamic_css(&ctx_enabled).expect("css");
    assert!(css_enabled.contains("--phencord-role-dot-both-styles: 1"));
    assert!(css_enabled.contains("--phencord-role-dot-popout-copy: 1"));
}

#[test]
fn custom_idle_calculates_timeouts() {
    let list = plugins();
    let plugin = find_plugin(&list, "customIdle");

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("customIdle", "idleTimeout", json!(15));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(custom_idle_policy(&ctx).timeout_ms, Some(900_000));

    // 0 disables auto-idle.
    cfg.set_plugin_setting("customIdle", "idleTimeout", json!(0));
    let ctx_disabled = PluginContext::new(plugin.spec(), &cfg);
    assert_eq!(custom_idle_policy(&ctx_disabled).timeout_ms, None);
}
