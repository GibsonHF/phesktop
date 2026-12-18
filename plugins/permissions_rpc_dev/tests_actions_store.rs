//! Integration tests for `autoDndWhilePlaying` and `serverInfo` on top of `plugins::api::actions`.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::enter_hook_scope;
use crate::actions::tests_store::{MockStore, StoreActionsTestGuard};
use crate::plugins::api::actions::{StoreGuild, StoreRole, StoreUser};
use crate::plugins::api::PluginContext;
use crate::plugins::availability::TargetPlatform;
use crate::plugins::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};

use super::tests_a::find_plugin;
use super::*;

#[test]
fn auto_dnd_posts_status_jobs_and_restores_status_from_sessions_replace() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("autoDndWhilePlaying.discordDesktop", true);

    let list = plugins();
    let plugin = find_plugin(&list, "autoDndWhilePlaying.discordDesktop");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("autoDndWhilePlaying.discordDesktop", "statusToSet", json!("dnd"));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);

    // SESSIONS_REPLACE sets real pre-game status to "idle" while ignoring synthetic "all" ("online").
    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([
            { "session_id": "all", "status": "online" },
            { "session_id": "sess-1", "status": "idle", "client_info": { "client": "web" } }
        ]),
        &ctx,
    );

    // Game start observed inside the presence hook: MUST be posted as a job, NEVER executed inline.
    {
        let _hook = enter_hook_scope();
        auto_dnd_on_presence_game(true, 0);
        assert!(
            g.take_action_calls().is_empty(),
            "set_status must NOT run synchronously inside the presence hook"
        );
    }
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "2:255".to_owned())]);

    // Gateway echoing our own DND override during gameplay must NOT overwrite the saved "idle" status.
    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([
            { "session_id": "desk-1", "status": "dnd", "client_info": { "client": "desktop" } }
        ]),
        &ctx,
    );

    // Game end restores "idle" (code 1), NOT "online" (code 0) and NOT "dnd" (code 2).
    {
        let _hook = enter_hook_scope();
        auto_dnd_on_presence_game(false, 2);
        assert!(g.take_action_calls().is_empty());
    }
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "1:255".to_owned())]);

    // Invisible status is never overridden when a game launches.
    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([
            { "session_id": "desk-1", "status": "invisible", "client_info": { "client": "desktop" } }
        ]),
        &ctx,
    );
    auto_dnd_on_presence_game(true, 3);
    g.drain();
    assert!(g.take_action_calls().is_empty());
    auto_dnd_on_presence_game(false, 3);
    g.drain();
    assert!(g.take_action_calls().is_empty());

    // Disabling mid-game restores the saved status.
    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([{ "session_id": "desk-1", "status": "online", "client_info": { "client": "desktop" } }]),
        &ctx,
    );
    auto_dnd_on_presence_game(true, 0);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "2:255".to_owned())]);
    plugin.on_disable(&ctx);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "0:255".to_owned())]);
}

#[test]
fn auto_dnd_disable_via_lifecycle_apply_config_still_restores_status_after_drop_plugin_jobs() {
    let _env = TestEnvGuard::acquire();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();

    let report = crate::plugins::tests_availability::sample_scan_report_full();
    crate::plugins::availability::set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    crate::plugins::set_runtime_scan(&report);

    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.plugins
        .insert("autoDndWhilePlaying.discordDesktop".to_owned(), true);
    crate::plugins::apply_config(&cfg);
    assert!(crate::plugins::is_active("autoDndWhilePlaying.discordDesktop"));

    crate::plugins::dispatch_gateway_event(
        "SESSIONS_REPLACE",
        &json!([{ "session_id": "desk-1", "status": "idle", "client_info": { "client": "desktop" } }]),
    );
    auto_dnd_on_presence_game(true, 1);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "2:255".to_owned())]);

    // Disabling through `apply_config` runs `on_disable` followed immediately by `drop_plugin_jobs`.
    // The teardown status restoration to "idle" (code 1) must survive and execute on the UI thread.
    cfg.plugins
        .insert("autoDndWhilePlaying.discordDesktop".to_owned(), false);
    crate::plugins::apply_config(&cfg);
    assert!(!crate::plugins::is_active("autoDndWhilePlaying.discordDesktop"));
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "1:255".to_owned())]);
}

#[test]
fn server_info_reads_live_store_without_gateway_and_picker_selects_guilds() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("serverInfo", true);

    let mut mock = MockStore::default();
    mock.users.insert(
        500,
        StoreUser {
            id: 500,
            username: "dave".to_owned(),
            global_name: Some("Dave Owner".to_owned()),
            ..Default::default()
        },
    );
    mock.guilds.insert(
        120_000_000_000_000_001,
        StoreGuild {
            id: 120_000_000_000_000_001,
            name: "LAB".to_owned(),
            owner_id: 500,
            icon: Some("abcdef1234".to_owned()),
            banner: None,
            preferred_locale: "en-US".to_owned(),
            premium_tier: 1,
            member_count: 34,
            joined_at_ms: Some(1_677_906_367_000),
            channel_ids: (1..=14).collect(),
        },
    );
    mock.guilds.insert(
        120_000_000_000_000_002,
        StoreGuild {
            id: 120_000_000_000_000_002,
            name: "SECOND".to_owned(),
            owner_id: 500,
            premium_tier: 0,
            member_count: 5,
            channel_ids: vec![1, 2, 3],
            ..Default::default()
        },
    );
    mock.roles.insert(
        120_000_000_000_000_001,
        (1..=4)
            .map(|i| StoreRole {
                id: i,
                name: format!("Role {i}"),
                ..Default::default()
            })
            .collect(),
    );
    mock.roles.insert(
        120_000_000_000_000_002,
        vec![
            StoreRole { id: 1, name: "@everyone".to_owned(), ..Default::default() },
            StoreRole { id: 2, name: "Member".to_owned(), ..Default::default() },
        ],
    );
    g.set_mock_store(mock);

    let list = plugins();
    let plugin = find_plugin(&list, "serverInfo");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Enable without sending any READY/GUILD_CREATE events (simulates local-cache start).
    plugin.on_enable(&ctx);
    g.drain();

    let (guilds, selected, extras) = server_info_picker_snapshot();
    assert_eq!(guilds.len(), 2);
    assert_eq!(selected.as_deref(), Some("120000000000000001"));

    let lab = guilds.iter().find(|x| x.name == "LAB").expect("LAB present");
    assert_eq!(lab.member_count, 34);
    assert_eq!(lab.channel_count, 14);
    assert_eq!(lab.role_count, 4);
    assert_eq!(lab.boost_tier, 1);
    assert_eq!(lab.owner_id.as_deref(), Some("500"));
    assert!(lab.icon_url.as_deref().unwrap().contains("abcdef1234.png"));
    assert_eq!(
        extras.get(&lab.id).and_then(|e| e.owner_name.as_deref()),
        Some("Dave Owner")
    );

    // Picker switches active server.
    select_server_info_guild("120000000000000002");
    let (_, selected2, _) = server_info_picker_snapshot();
    assert_eq!(selected2.as_deref(), Some("120000000000000002"));

    // Disable clears cached data and selection.
    plugin.on_disable(&ctx);
    let (after_guilds, after_sel, _) = server_info_picker_snapshot();
    assert!(after_guilds.is_empty());
    assert_eq!(after_sel, None);
}

#[test]
fn auto_dnd_multi_cycle_and_already_in_target_status_noop() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("autoDndWhilePlaying.discordDesktop", true);

    let list = plugins();
    let plugin = find_plugin(&list, "autoDndWhilePlaying.discordDesktop");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("autoDndWhilePlaying.discordDesktop", "statusToSet", json!("dnd"));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);

    // Known pre-game status is "idle".
    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([{ "session_id": "desk-1", "status": "idle", "client_info": { "client": "desktop" } }]),
        &ctx,
    );

    // Cycle 1: game start posts DND once; a subsequent still-playing tick posts ZERO calls;
    // Gateway echoing DND while playing must not overwrite saved "idle".
    auto_dnd_on_presence_game(true, 1);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "2:255".to_owned())]);

    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([{ "session_id": "desk-1", "status": "dnd", "client_info": { "client": "desktop" } }]),
        &ctx,
    );
    auto_dnd_on_presence_game(true, 2);
    g.drain();
    assert!(g.take_action_calls().is_empty(), "still-playing tick must not re-post set_status");

    auto_dnd_on_presence_game(false, 2);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "1:255".to_owned())]);

    // Cycle 2: launching a second game with stale raw_status_code=2 still remembers "idle" from
    // pre-game known_status (not corrupted by the mid-game DND echo) and restores "idle" on exit.
    auto_dnd_on_presence_game(true, 2);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "2:255".to_owned())]);
    auto_dnd_on_presence_game(false, 2);
    g.drain();
    assert_eq!(g.take_action_calls(), vec![("set_status".to_owned(), "1:255".to_owned())]);

    // Already in target status ("dnd"): game start, game end, and mid-game disable are all no-ops.
    plugin.on_gateway_event(
        "SESSIONS_REPLACE",
        &json!([{ "session_id": "desk-1", "status": "dnd", "client_info": { "client": "desktop" } }]),
        &ctx,
    );
    auto_dnd_on_presence_game(true, 2);
    g.drain();
    assert!(g.take_action_calls().is_empty(), "already in target status must not post set_status");
    auto_dnd_on_presence_game(false, 2);
    g.drain();
    assert!(g.take_action_calls().is_empty(), "game end must not restore when nothing was overridden");

    auto_dnd_on_presence_game(true, 2);
    plugin.on_disable(&ctx);
    g.drain();
    assert!(g.take_action_calls().is_empty(), "disable must not restore when already in target status");
}

#[test]
fn server_info_hot_reload_on_enable_store_read_runs_with_owner_active() {
    let _env = TestEnvGuard::acquire();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();

    let mut mock = MockStore::default();
    mock.guilds.insert(
        777,
        StoreGuild {
            id: 777,
            name: "HotReloadGuild".to_owned(),
            member_count: 12,
            ..Default::default()
        },
    );
    g.set_mock_store(mock);

    let report = crate::plugins::tests_availability::sample_scan_report_full();
    crate::plugins::availability::set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    crate::plugins::set_runtime_scan(&report);

    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.plugins.insert("serverInfo".to_owned(), true);
    crate::plugins::apply_config(&cfg);
    assert!(crate::plugins::is_active("serverInfo"));
    g.drain();
    assert_eq!(server_info_picker_snapshot().0.len(), 1);

    // Disable then re-enable via `apply_config` with inline UI drain during `on_enable`:
    // proves `STATE.active` is set before `on_enable` runs so `actions::read` is not dropped.
    cfg.plugins.insert("serverInfo".to_owned(), false);
    crate::plugins::apply_config(&cfg);
    assert!(server_info_picker_snapshot().0.is_empty());

    g.arm_inline_drain_on_next_post();
    cfg.plugins.insert("serverInfo".to_owned(), true);
    crate::plugins::apply_config(&cfg);
    let (guilds, _, _) = server_info_picker_snapshot();
    assert_eq!(guilds.len(), 1);
    assert_eq!(guilds[0].name, "HotReloadGuild");

    cfg.plugins.insert("serverInfo".to_owned(), false);
    crate::plugins::apply_config(&cfg);
}
