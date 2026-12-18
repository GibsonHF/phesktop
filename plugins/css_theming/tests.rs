use std::collections::HashSet;

use phencord_common::PhencordConfig;
use phencord_themes::{Color, ThemeEngine};

use super::color_helpers::{UNICODE_TAG_END, UNICODE_TAG_START};
use super::*;
use crate::plugins::api::{ALL_PLUGIN_TAGS, HookCaps, NativePlugin, PluginContext};

fn find_plugin<'a>(list: &'a [Box<dyn NativePlugin>], id: &str) -> &'a dyn NativePlugin {
    list.iter()
        .find(|p| p.spec().id == id)
        .map(Box::as_ref)
        .expect("plugin must exist in css_theming batch")
}

#[test]
fn batch_contains_all_ten_unique_plugins_with_valid_metadata() {
    let list = plugins();
    assert_eq!(list.len(), 10);

    let mut seen = HashSet::new();
    let expected_ids = [
        "blurNsfw",
        "clientTheme",
        "colorSighted",
        "fakeProfileThemes",
        "fixCodeblockGap",
        "ircColors",
        "noProfileThemes",
        "plainFolderIcon",
        "roleColorEverywhere",
        "themeAttributes",
    ];

    for plugin in &list {
        let spec = plugin.spec();
        assert!(seen.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(!spec.default_enabled, "{} must default to disabled", spec.id);
        // colorSighted waits for a hook on Discord's status dot painter and changes no colours;
        // ircColors recolours names through the UI tap instead of the theme.
        match spec.id {
            "colorSighted" | "fakeProfileThemes" => assert_eq!(spec.capabilities, HookCaps::NONE),
            "ircColors" => assert!(
                spec.capabilities.contains(HookCaps::UI)
                    && !spec.capabilities.contains(HookCaps::DYNAMIC_THEME),
                "ircColors must declare HookCaps::UI without HookCaps::DYNAMIC_THEME"
            ),
            _ => assert!(
                spec.capabilities.contains(HookCaps::DYNAMIC_THEME),
                "{} must declare HookCaps::DYNAMIC_THEME",
                spec.id
            ),
        }
        for tag in spec.tags {
            assert!(
                ALL_PLUGIN_TAGS.contains(tag),
                "unknown Vencord tag '{}' on {}",
                tag,
                spec.id
            );
        }
    }

    for id in expected_ids {
        assert!(seen.contains(id), "missing expected plugin id: {id}");
    }
}

#[test]
fn client_theme_generates_full_harmonious_palette_for_default_and_custom_hex() {
    let list = plugins();
    let plugin = find_plugin(&list, "clientTheme");

    let required_tokens = [
        "background-base-low",
        "background-base-lower",
        "background-base-lowest",
        "background-surface-high",
        "background-surface-highest",
        "background-mod-subtle",
        "background-mod-normal",
        "background-brand",
    ];

    // Default "313338"
    let cfg_default = PhencordConfig::default();
    let ctx_default = PluginContext::new(plugin.spec(), &cfg_default);
    let pal_default = plugin.semantic_overrides(&ctx_default);
    assert_eq!(
        pal_default.get("background-base-low").copied(),
        Some(Color::rgba(0x31, 0x33, 0x38, 255))
    );
    for tok in required_tokens {
        let c = pal_default
            .get(tok)
            .unwrap_or_else(|| panic!("missing token {tok} in default clientTheme palette"));
        assert_eq!(c.a, 255);
    }
    assert_ne!(
        pal_default["background-base-low"],
        pal_default["background-base-lower"]
    );
    assert_ne!(
        pal_default["background-base-lower"],
        pal_default["background-base-lowest"]
    );
    assert_ne!(
        pal_default["background-surface-high"],
        pal_default["background-surface-highest"]
    );

    // Custom hex "1a2b3c"
    let mut cfg_custom = PhencordConfig::default();
    cfg_custom.set_plugin_setting("clientTheme", "color", serde_json::json!("1a2b3c"));
    let ctx_custom = PluginContext::new(plugin.spec(), &cfg_custom);
    let pal_custom = plugin.semantic_overrides(&ctx_custom);
    assert_eq!(
        pal_custom.get("background-base-low").copied(),
        Some(Color::rgba(0x1a, 0x2b, 0x3c, 255))
    );
    for tok in required_tokens {
        assert!(
            pal_custom.contains_key(tok),
            "missing token {tok} in custom clientTheme palette"
        );
    }
    assert_ne!(
        pal_custom["background-base-low"],
        pal_default["background-base-low"]
    );
    assert_ne!(
        pal_custom["background-brand"],
        pal_default["background-brand"]
    );
    let css_custom = plugin.dynamic_css(&ctx_custom).expect("css expected");
    assert!(css_custom.contains("#1a2b3c"));

    // Invalid / non-ASCII input gracefully falls back to "313338" without panicking.
    let pal_invalid = build_client_theme_palette("🔥🔥");
    assert_eq!(
        pal_invalid["background-base-low"],
        Color::rgba(0x31, 0x33, 0x38, 255)
    );

    // resetColor = true reverts back to default "313338"
    cfg_custom.set_plugin_setting("clientTheme", "resetColor", serde_json::json!(true));
    let ctx_reset = PluginContext::new(plugin.spec(), &cfg_custom);
    assert_eq!(
        plugin.semantic_overrides(&ctx_reset)["background-base-low"],
        Color::rgba(0x31, 0x33, 0x38, 255)
    );
}

#[test]
fn client_theme_keeps_text_and_icons_readable_on_light_dark_and_mid_colours() {
    use super::color_helpers::contrast_ratio;

    for hex in ["313338", "1b2a4a", "f2f3f5", "ffffff", "000000", "ff0000", "808080"] {
        let pal = build_client_theme_palette(hex);
        let bg = pal["background-base-low"];
        for tok in [
            "text-strong",
            "text-default",
            "text-muted",
            "text-link",
            "icon-default",
            "icon-muted",
            "interactive-text-hover",
            "interactive-text-active",
            "interactive-icon-default",
            "interactive-icon-active",
            "channel-icon",
            "channels-default",
            "input-text-default",
        ] {
            let ratio = contrast_ratio(pal[tok], bg);
            assert!(ratio >= 4.5, "{tok} on {hex}: contrast {ratio:.2}");
        }
        let placeholder = pal["input-placeholder-text-default"];
        assert!(contrast_ratio(placeholder, pal["input-background-default"]) >= 4.5);
        for tok in ["border-muted", "app-frame-background", "app-frame-border"] {
            assert!(pal.contains_key(tok), "{tok} missing for {hex}");
        }
        // The message box keeps Discord's background, so the colour of its icons stays Discord's.
        assert!(!pal.contains_key("interactive-text-default"), "{hex}");
    }
    // A light colour gets dark text, a dark one light text.
    let light = build_client_theme_palette("f2f3f5");
    assert!(light["text-default"].r < 0x60);
    let dark = build_client_theme_palette("1b2a4a");
    assert!(dark["text-default"].r > 0xa0);
}

#[test]
fn fake_profile_themes_decodes_like_vencord() {
    let tagged = |payload: &str| encode_3y3_text(payload);
    assert_eq!(
        decode_profile_theme(&tagged("[#fff,#1a2b3c]")),
        Some((Color::rgba(0, 0x0f, 0xff, 255), Color::rgba(0x1a, 0x2b, 0x3c, 255)))
    );
    assert_eq!(
        decode_profile_theme(&format!("x{}y", tagged("[#FF5500,#00aaFF]"))),
        Some((Color::rgba(0xff, 0x55, 0, 255), Color::rgba(0, 0xaa, 0xff, 255)))
    );
    assert_eq!(decode_profile_theme(&tagged("[#1234567,#000000]")), None);
    assert_eq!(decode_profile_theme(&tagged("[#zzzzzz,#000000]")), None);
    assert_eq!(decode_profile_theme(&tagged("[#000000]")), None);
    assert_eq!(decode_profile_theme("[#ffffff,#000000]"), None);
    assert_eq!(decode_profile_theme(""), None);
    let skipped = format!("{}{}", tagged("[#bad,nope]"), tagged("[#010203,#040506]"));
    assert_eq!(
        decode_profile_theme(&skipped),
        Some((Color::rgba(1, 2, 3, 255), Color::rgba(4, 5, 6, 255)))
    );
}

#[test]
fn fake_profile_themes_unicode_tag_roundtrip_and_nitro_first() {
    let primary = Color::rgba(0x1a, 0x2b, 0x3c, 255);
    let accent = Color::rgba(0xff, 0x55, 0x00, 255);

    let encoded = encode_profile_theme(primary, accent);
    assert!(!encoded.is_empty());
    assert!(encoded.starts_with(' '));
    assert!(encoded.chars().skip(1).all(|c| {
        let cp = c as u32;
        (UNICODE_TAG_START..=UNICODE_TAG_END).contains(&cp)
    }));

    let bio = format!("Hello world! {encoded} Enjoy your stay.");
    assert_eq!(decode_profile_theme(&bio), Some((primary, accent)));
    assert_eq!(strip_3y3_tags(&bio), "Hello world!   Enjoy your stay.");

    let nitro = (
        Color::rgba(0x10, 0x20, 0x30, 255),
        Color::rgba(0x40, 0x50, 0x60, 255),
    );
    assert_eq!(resolve_profile_theme(Some(nitro), &bio, true), Some(nitro));
    assert_eq!(
        resolve_profile_theme(Some(nitro), &bio, false),
        Some((primary, accent))
    );
    assert_eq!(
        resolve_profile_theme(None, &bio, true),
        Some((primary, accent))
    );
}

#[test]
fn irc_colors_determinism_seed_sensitivity_and_settings() {
    let list = plugins();
    let plugin = find_plugin(&list, "ircColors");

    let cfg1 = PhencordConfig::default();
    let ctx1 = PluginContext::new(plugin.spec(), &cfg1);
    let c1_a = irc_color_for_user("123456789012345678", &ctx1);
    let c1_b = irc_color_for_user("123456789012345678", &ctx1);
    assert_eq!(c1_a, c1_b);

    let mut cfg2 = PhencordConfig::default();
    cfg2.set_plugin_setting("ircColors", "seed", serde_json::json!("shuffled-seed"));
    let ctx2 = PluginContext::new(plugin.spec(), &cfg2);
    let c2 = irc_color_for_user("123456789012345678", &ctx2);
    assert_ne!(c1_a, c2);

    // Verify gating flags (memberListColors, applyColorOnlyToUsersWithoutColor, applyColorOnlyInDms)
    let mut cfg_gated = PhencordConfig::default();
    cfg_gated.set_plugin_setting("ircColors", "memberListColors", serde_json::json!(false));
    cfg_gated.set_plugin_setting(
        "ircColors",
        "applyColorOnlyToUsersWithoutColor",
        serde_json::json!(true),
    );
    cfg_gated.set_plugin_setting("ircColors", "applyColorOnlyInDms", serde_json::json!(true));
    let ctx_gated = PluginContext::new(plugin.spec(), &cfg_gated);
    assert!(!should_apply_irc_color(true, false, true, &ctx_gated));
    assert!(!should_apply_irc_color(false, false, false, &ctx_gated));
    assert!(!should_apply_irc_color(true, true, false, &ctx_gated));
    assert!(should_apply_irc_color(true, false, false, &ctx_gated));
}

#[test]
fn color_sighted_changes_no_theme_colours() {
    let list = plugins();
    let plugin = find_plugin(&list, "colorSighted");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    assert_eq!(plugin.spec().capabilities, HookCaps::NONE);
    assert!(plugin.semantic_overrides(&ctx).is_empty());
    assert!(plugin.dynamic_css(&ctx).is_none());
}

#[test]
fn blur_nsfw_fix_codeblock_gap_and_role_color_everywhere_behave_accurately() {
    let list = plugins();

    // BlurNSFW: NSFW channels come from the gateway; their attachments become spoilers.
    let _env = crate::plugins::tests_lifecycle::TestEnvGuard::acquire();
    crate::plugins::api::set_current_user_id(1);
    // A second account signed in on its own connection: its media are own too.
    crate::plugins::note_ready_account(2, 3);
    let blur = find_plugin(&list, "blurNsfw");
    let mut cfg_blur = PhencordConfig::default();
    cfg_blur.set_plugin_setting("blurNsfw", "ignoredChannels", serde_json::json!("111, 222"));
    let ctx_blur = PluginContext::new(blur.spec(), &cfg_blur);
    assert!(blur.dynamic_css(&ctx_blur).is_none());
    assert!(blur.semantic_overrides(&ctx_blur).is_empty(), "spoiler colours stay Discord's");
    let ready = serde_json::json!({ "guilds": [{ "id": "9", "channels": [
        { "id": "111", "nsfw": true }, { "id": "999", "nsfw": true }, { "id": "500", "nsfw": false }
    ], "threads": [{ "id": "998", "parent_id": "999", "thread_metadata": {} }] }] });
    blur.on_gateway_event("READY", &ready, &ctx_blur);
    let media = |ch: &str, author: &str| serde_json::json!({
        "channel_id": ch, "author": { "id": author },
        "attachments": [{ "filename": "photo.png", "content_type": "image/png" }]
    });
    for (ch, author) in [("111", "2"), ("500", "2"), ("999", "1"), ("999", "3")] {
        let mut m = media(ch, author);
        assert!(!blur.on_incoming_message(&mut m, &ctx_blur), "{ch} by {author} stays");
    }
    for ch in ["999", "998"] {
        let mut m = media(ch, "2");
        assert!(blur.on_incoming_message(&mut m, &ctx_blur));
        assert_eq!(m["attachments"][0]["filename"], "SPOILER_photo.png");
        assert!(m["attachments"][0].get("phencord_blur_nsfw").is_none());
    }
    blur.on_gateway_event("CHANNEL_CREATE", &serde_json::json!({ "id": "777", "nsfw": true }), &ctx_blur);
    assert!(blur.on_incoming_message(&mut media("777", "2"), &ctx_blur));
    blur.on_disable(&ctx_blur);
    assert!(!blur.on_incoming_message(&mut media("777", "2"), &ctx_blur));

    // FixCodeblockGap: Phoenix draws no gap, so the author's text stays as sent.
    let gap = find_plugin(&list, "fixCodeblockGap");
    let cfg_gap = PhencordConfig::default();
    let ctx_gap = PluginContext::new(gap.spec(), &cfg_gap);
    let mut msg_code = serde_json::json!({
        "author": { "id": "2" },
        "content": "```rust\n\nfn main() {}\n```\n\nBelow"
    });
    assert!(!gap.on_incoming_message(&mut msg_code, &ctx_gap));
    assert_eq!(msg_code["content"], "```rust\n\nfn main() {}\n```\n\nBelow");

    // RoleColorEverywhere honors all 7 settings
    let rce = find_plugin(&list, "roleColorEverywhere");
    let mut cfg_rce = PhencordConfig::default();
    cfg_rce.set_plugin_setting(
        "roleColorEverywhere",
        "colorChatMessages",
        serde_json::json!(true),
    );
    cfg_rce.set_plugin_setting(
        "roleColorEverywhere",
        "messageSaturation",
        serde_json::json!(45),
    );
    cfg_rce.set_plugin_setting("roleColorEverywhere", "voiceUsers", serde_json::json!(false));
    let ctx_rce = PluginContext::new(rce.spec(), &cfg_rce);
    let rce_css = rce.dynamic_css(&ctx_rce).expect("rce css");
    assert!(rce_css.contains("45.0%"));
    assert!(rce_css.contains("messageContent"));
    assert!(!rce_css.contains("voiceUser"));

    // NoProfileThemes strips other users' profile themes while preserving self
    let npt = find_plugin(&list, "noProfileThemes");
    let cfg_npt = PhencordConfig::default();
    let ctx_npt = PluginContext::new(npt.spec(), &cfg_npt);
    let mut msg_other = serde_json::json!({
        "author": { "id": "2", "is_self": false, "theme_colors": [0x112233, 0x445566] }
    });
    assert!(npt.on_incoming_message(&mut msg_other, &ctx_npt));
    assert!(msg_other["author"].get("theme_colors").is_none());

    let mut msg_self = serde_json::json!({
        "author": { "id": "1", "is_self": true, "theme_colors": [0x112233, 0x445566] }
    });
    assert!(!npt.on_incoming_message(&mut msg_self, &ctx_npt));
    assert!(msg_self["author"].get("theme_colors").is_some());

    // PlainFolderIcon hides folder previews via live CSS
    let pfi = find_plugin(&list, "plainFolderIcon");
    let ctx_pfi = PluginContext::new(pfi.spec(), &cfg_npt);
    let pfi_css = pfi.dynamic_css(&ctx_pfi).expect("plainFolderIcon css");
    assert!(pfi_css.contains("closedFolderIconWrapper"));
    assert!(pfi_css.contains("display: none !important;"));

    // ThemeAttributes emits CSS without injecting unread synthetic JSON or invented semantic tokens
    let ta = find_plugin(&list, "themeAttributes");
    let ctx_ta = PluginContext::new(ta.spec(), &cfg_npt);
    let mut msg_attr = serde_json::json!({
        "channel_id": "555",
        "guild_id": "777",
        "author": { "id": "42", "username": "alice", "bot": false }
    });
    assert!(!ta.on_incoming_message(&mut msg_attr, &ctx_ta));
    assert!(msg_attr.get("phencord_theme_attrs").is_none());
    assert!(ta.semantic_overrides(&ctx_ta).is_empty());
    assert!(ta.dynamic_css(&ctx_ta).unwrap().contains("--vc-theme-attributes: 1;"));
}

#[test]
fn on_enable_and_on_disable_apply_and_clear_all_theme_overrides_cleanly() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let eng = ThemeEngine::global();
    eng.clear_plugin_overrides();

    // ircColors recolours names through the UI tap; colorSighted and fakeProfileThemes change no theme colours.
    let mut list = plugins();
    list.retain(|p| p.spec().capabilities.contains(HookCaps::DYNAMIC_THEME));
    assert_eq!(list.len(), 7);
    let cfg = PhencordConfig::default();

    for plugin in &list {
        let ctx = PluginContext::new(plugin.spec(), &cfg);
        let expects_tokens = !plugin.semantic_overrides(&ctx).is_empty()
            || plugin.dynamic_css(&ctx).is_some_and(|css| {
                !phencord_themes::css::parse_theme_css(&css, phencord_themes::ThemeMode::Dark)
                    .semantic_colors
                    .is_empty()
            });
        let expects_entry = plugin.dynamic_css(&ctx).is_some() || expects_tokens;
        plugin.on_enable(&ctx);
        assert_eq!(
            eng.has_active_tokens(),
            expects_tokens,
            "{} unexpected has_active_tokens() state on enable",
            plugin.spec().id
        );
        assert_eq!(
            eng.plugin_override_count(),
            usize::from(expects_entry),
            "{} expected exactly 1 active override entry when it has CSS or colours",
            plugin.spec().id
        );

        plugin.on_disable(&ctx);
        assert_eq!(
            eng.plugin_override_count(),
            0,
            "{} failed to clear overrides on disable",
            plugin.spec().id
        );
        assert!(
            !eng.has_active_tokens(),
            "{} left stale active tokens after disable",
            plugin.spec().id
        );
    }

    // Enable all 7 DYNAMIC_THEME plugins simultaneously (blurNsfw has no CSS or colours), verify palette, then disable all.
    for plugin in &list {
        let ctx = PluginContext::new(plugin.spec(), &cfg);
        plugin.on_enable(&ctx);
    }
    assert_eq!(eng.plugin_override_count(), 6);
    let pal = eng.effective_palette(None);
    assert!(pal.contains_key("background-base-low"));

    for plugin in &list {
        let ctx = PluginContext::new(plugin.spec(), &cfg);
        plugin.on_disable(&ctx);
    }
    assert_eq!(eng.plugin_override_count(), 0);
    assert!(!eng.has_active_tokens());
}
