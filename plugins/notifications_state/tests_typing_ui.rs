//! End-to-end UI tap & Gateway unit tests for `TypingIndicator` and `TypingTweaks`.

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests::{EnvGuard, ACTIONS_TEST_LOCK};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, TextContext, UiTarget};
use crate::theme_hook::rgba_u32_to_hsla;
use crate::ui_tap::{with_test_ui_node, with_test_ui_text_runs, TestNodeSpec, TestPathEntry};

use super::typing_display::{
    active_typers_in_channel, typing_indicator_ui, TypingIndicatorMode, TypingIndicatorPlugin,
    TypingTweaksPlugin,
};
use super::typing_state::{self, tracked_channel_view};
use super::GLOBAL_TEST_LOCK;

fn approx_color(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 0.01)
}

#[test]
fn typing_indicator_tracks_view_id_maps_channel_rows_and_honors_filters() {
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    typing_state::reset_all_for_tests();

    let plugin = TypingIndicatorPlugin;
    assert!(plugin.spec().capabilities.contains(HookCaps::UI));
    assert!(plugin.spec().capabilities.contains(HookCaps::GATEWAY));
    assert!(!plugin.spec().requires_restart);

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("typingIndicator", "includeCurrentChannel", json!(false));
    cfg.set_plugin_setting("typingIndicator", "includeMutedChannels", json!(false));
    cfg.set_plugin_setting("typingIndicator", "includeBlockedUsers", json!(false));
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let guild_id = 110_000_000_000_000_001u64;
    let general_id = 120_000_000_000_000_001u64;
    let links_id = 120_000_000_000_000_002u64;
    let muted_id = 120_000_000_000_000_003u64;
    let alice_id = 100_000_000_000_000_002u64;
    let blocked_id = 100_000_000_000_000_004u64;

    plugin.on_gateway_event(
        "READY",
        &json!({
            "guilds": [{
                "id": guild_id.to_string(),
                "channels": [
                    { "id": general_id.to_string(), "name": "general" },
                    { "id": links_id.to_string(), "name": "links" },
                    { "id": muted_id.to_string(), "name": "muted-ch" }
                ]
            }],
            "relationships": [
                { "user_id": blocked_id.to_string(), "type": 2 }
            ],
            "user_guild_settings": {
                "entries": [{
                    "guild_id": guild_id.to_string(),
                    "muted": false,
                    "channel_overrides": [
                        { "channel_id": muted_id.to_string(), "muted": true }
                    ]
                }]
            }
        }),
        &ctx,
    );

    // Learn `(guild_id, el_hash) -> links_id` via `channel-list-box` text scope.
    let links_el_hash = 987_654_321u64;
    let _ = with_test_ui_text_runs(
        &["links"],
        &[
            (Some("channel-list-box"), Some(guild_id)),
            (Some("el"), Some(links_el_hash)),
        ],
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx),
    );

    // Emit TYPING_START for Alice in #links and #muted-ch, plus blocked Carol in #links.
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "guild_id": guild_id.to_string(),
            "channel_id": links_id.to_string(),
            "user_id": alice_id.to_string()
        }),
        &ctx,
    );
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "guild_id": guild_id.to_string(),
            "channel_id": muted_id.to_string(),
            "user_id": alice_id.to_string()
        }),
        &ctx,
    );
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "guild_id": guild_id.to_string(),
            "channel_id": links_id.to_string(),
            "user_id": blocked_id.to_string()
        }),
        &ctx,
    );
    assert_eq!(active_typers_in_channel(&links_id.to_string()).len(), 2);

    // Visit `el#<links_el_hash>` with its own `ElementId::View` and verify `view_id()` is tracked.
    let row_view = (625u64 << 32) | 1u64;
    let sidebar_view = (166u64 << 32) | 1u64;
    with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::Id("el"),
            id_name: Some("el"),
            id_number: Some(links_el_hash),
            label: None,
            background_rgb: None,
            own_path: &[
                TestPathEntry::View(sidebar_view),
                TestPathEntry::NamedInt("channel-list-box", guild_id),
                TestPathEntry::View(row_view),
                TestPathEntry::NamedInt("el", links_el_hash),
            ],
            around_path: &[
                TestPathEntry::View(sidebar_view),
                TestPathEntry::NamedInt("channel-list-box", guild_id),
            ],
            child_count: 3,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(tracked_channel_view(links_id), Some(row_view));

    // Verify blocked user filtered out and muted channel suppressed by default.
    let vis_links = typing_state::visible_typers_for_channel(links_id, &ctx);
    assert_eq!(vis_links.len(), 1);
    assert_eq!(vis_links[0].user_id, alice_id.to_string());
    assert!(typing_state::visible_typers_for_channel(muted_id, &ctx).is_empty());

    // Mark #links as current channel -> suppressed because `includeCurrentChannel = false`.
    typing_state::record_current_channel(links_id);
    assert!(typing_state::visible_typers_for_channel(links_id, &ctx).is_empty());

    // Indicator UI: dots mode is one tooltip icon, avatars mode one avatar per typer.
    let dots = typing_indicator_ui(TypingIndicatorMode::Dots, &vis_links);
    let tip = format!("{} is typing...", vis_links[0].display_name);
    assert_eq!(
        dots,
        crate::plugins::api::Ui::row(
            2.0,
            vec![crate::plugins::api::Ui::icon_tip("ChatDots", tip)
                .color(crate::plugins::api::UiColor::Strong)]
        )
    );
    let avatar_url = vis_links[0].avatar_url.clone().expect("avatar url");
    assert_eq!(
        typing_indicator_ui(TypingIndicatorMode::Avatars, &vis_links),
        crate::plugins::api::Ui::row(2.0, vec![crate::plugins::api::Ui::avatar(avatar_url, 16.0)])
    );

    // Disabling clears indicator state cleanly.
    plugin.on_disable(&ctx);
    assert!(active_typers_in_channel(&links_id.to_string()).is_empty());
    assert_eq!(tracked_channel_view(links_id), None);
}

#[test]
fn typing_tweaks_colors_only_name_runs_with_highest_role_color_and_respects_setting() {
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    typing_state::reset_all_for_tests();

    let plugin = TypingTweaksPlugin;
    assert!(plugin.spec().capabilities.contains(HookCaps::UI));
    assert!(plugin.spec().capabilities.contains(HookCaps::GATEWAY));
    assert!(!plugin.spec().requires_restart);
    assert_eq!(plugin.ui_text_scopes(), &[UiTarget::Id("typing-row")]);

    let mut cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let guild_id = 110_000_000_000_000_001u64;
    let channel_id = 120_000_000_000_000_001u64;
    let alice_id = 100_000_000_000_000_002u64;
    let bob_id = 100_000_000_000_000_003u64;

    plugin.on_gateway_event(
        "READY",
        &json!({
            "users": [
                { "id": alice_id.to_string(), "username": "alice.login", "global_name": "Alice" },
                { "id": bob_id.to_string(), "username": "bob_login", "global_name": "Bob" }
            ],
            "guilds": [{
                "id": guild_id.to_string(),
                "roles": [
                    { "id": "1", "name": "@everyone", "position": 0, "color": 0 },
                    { "id": "10", "name": "Member", "position": 1, "color": 0x3498db },
                    { "id": "20", "name": "Moderator", "position": 2, "color": 0x2ecc71 }
                ]
            }]
        }),
        &ctx,
    );

    // Alice has both Member (pos 1, blue) and Moderator (pos 2, green) -> must pick green!
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "guild_id": guild_id.to_string(),
            "channel_id": channel_id.to_string(),
            "user_id": alice_id.to_string(),
            "member": { "nick": "Ally", "roles": ["10", "20"] }
        }),
        &ctx,
    );
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "guild_id": guild_id.to_string(),
            "channel_id": channel_id.to_string(),
            "user_id": bob_id.to_string(),
            "member": { "nick": null, "roles": ["10"] }
        }),
        &ctx,
    );

    let path = [
        (Some("chat-typing-guild"), Some(guild_id)),
        (Some("chat-typing-channel"), Some(channel_id)),
        (Some("typing-row"), None),
    ];
    let colors = with_test_ui_text_runs(
        &["Ally", " and ", "Bob", " are typing..."],
        &path,
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx),
    );
    assert!(approx_color(colors[0], rgba_u32_to_hsla(0x2ecc_71ff)));
    assert_eq!(colors[1], [0.0; 4], "connector run must stay untouched");
    assert!(approx_color(colors[2], rgba_u32_to_hsla(0x3498_dbff)));
    assert_eq!(colors[3], [0.0; 4], "suffix run must stay untouched");

    // Role colour update refreshes cached name colour immediately.
    plugin.on_gateway_event(
        "GUILD_ROLE_UPDATE",
        &json!({
            "guild_id": guild_id.to_string(),
            "role": { "id": "20", "position": 2, "color": 0xe74c3c }
        }),
        &ctx,
    );
    let updated = with_test_ui_text_runs(
        &["Ally", " is typing..."],
        &path,
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx),
    );
    assert!(approx_color(updated[0], rgba_u32_to_hsla(0xe74c_3cff)));

    // Turning `showRoleColors` off leaves every run untouched.
    cfg.set_plugin_setting("typingTweaks", "showRoleColors", json!(false));
    let ctx_off = PluginContext::new(plugin.spec(), &cfg);
    let untouched = with_test_ui_text_runs(
        &["Ally", " is typing..."],
        &path,
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx_off),
    );
    assert_eq!(untouched, vec![[0.0; 4], [0.0; 4]]);

    // Disabling TypingIndicator must NOT wipe TypingTweaks role colours.
    let ind_ctx = PluginContext::new(&super::TYPING_INDICATOR_SPEC, &cfg);
    TypingIndicatorPlugin.on_disable(&ind_ctx);
    let cfg_on = PhencordConfig::default();
    let ctx_on = PluginContext::new(plugin.spec(), &cfg_on);
    let still_colored = with_test_ui_text_runs(
        &["Ally", " is typing..."],
        &path,
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx_on),
    );
    assert!(approx_color(still_colored[0], rgba_u32_to_hsla(0xe74c_3cff)));
}

#[test]
fn typing_indicator_notifies_tracked_channel_view_via_actions() {
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    typing_state::reset_all_for_tests();
    let env = EnvGuard::full();

    let plugin = TypingIndicatorPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let tracked_ch = 120_000_000_000_000_011u64;
    let untracked_ch = 120_000_000_000_000_012u64;
    let alice_id = 100_000_000_000_000_002u64;
    let row_view_lo = 0x0000_0001u32;
    let row_view_hi = 625u32;
    let row_view = (u64::from(row_view_hi) << 32) | u64::from(row_view_lo);

    // Visit the channel row once so `TypingIndicator` records its `ElementId::View`.
    with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::Id("ch-wrap"),
            id_name: Some("ch-wrap"),
            id_number: Some(tracked_ch),
            label: None,
            background_rgb: None,
            own_path: &[
                TestPathEntry::View(row_view),
                TestPathEntry::NamedInt("ch-wrap", tracked_ch),
            ],
            around_path: &[],
            child_count: 1,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(tracked_channel_view(tracked_ch), Some(row_view));
    // `on_ui` must never schedule `notify_view` during the draw/layout pass.
    env.drain();
    assert!(env.take_calls().is_empty());

    // `TYPING_START` for the tracked channel repaints strictly that view via `actions::notify_view`.
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "channel_id": tracked_ch.to_string(),
            "user_id": alice_id.to_string()
        }),
        &ctx,
    );
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![(
            "notify_view".to_owned(),
            format!("{row_view_lo}:{row_view_hi}")
        )]
    );

    // `TYPING_START` for an untracked channel falls back cleanly without scheduling `notify_view`.
    plugin.on_gateway_event(
        "TYPING_START",
        &json!({
            "channel_id": untracked_ch.to_string(),
            "user_id": alice_id.to_string()
        }),
        &ctx,
    );
    env.drain();
    assert!(env.take_calls().is_empty());

    plugin.on_disable(&ctx);
}
