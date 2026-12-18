//! Unit and lifecycle tests for native context-menu plugins in `permissions_rpc_dev`:
//! `betterRoleContext`, `fullSearchContext`, `viewRaw` context-menu upgrade, and `serverInfo`
//! guild context-menu upgrade.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests_store::{MockStore, StoreActionsTestGuard};
use crate::plugins::api::actions::{StoreChannel, StoreGuild, StoreRole, StoreUser};
use crate::plugins::api::menus::{collect_items_for_tests, MenuKind, MenuTarget};
use crate::plugins::api::PluginContext;
use crate::plugins::availability::TargetPlatform;
use crate::plugins::tests_availability::sample_scan_report_full;
use crate::plugins::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};
use crate::plugins::{apply_config, init_at_boot, is_active, set_platform_for_tests, set_runtime_scan};

use super::view_raw::RAW_CACHE_TEST_LOCK;
use super::*;

fn enable_with_full_scan(plugin_ids: &[&str], customize: impl FnOnce(&mut PhencordConfig)) -> PhencordConfig {
    set_platform_for_tests(Some(TargetPlatform::MACOS_ARM64));
    set_runtime_scan(&sample_scan_report_full());
    let mut cfg = base_config_matching_boot_fakenitro();
    for &id in plugin_ids {
        cfg.plugins.insert(id.to_owned(), true);
    }
    customize(&mut cfg);
    init_at_boot(&cfg);
    cfg
}

#[test]
fn better_role_context_registers_role_menu_items_and_cleans_up_on_disable() {
    let _env = TestEnvGuard::acquire();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("betterRoleContext", true);

    let mut store = MockStore::default();
    store.guilds.insert(
        900,
        StoreGuild {
            id: 900,
            name: "Phencord Guild".to_owned(),
            ..StoreGuild::default()
        },
    );
    store.roles.insert(
        900,
        vec![StoreRole {
            id: 424242,
            name: "Moderator".to_owned(),
            permissions: (1u64 << 3) | (1u64 << 13), // Administrator | Manage Messages
            color: 0x5865F2,
            primary_color: 0x5865F2,
            position: 5,
            hoist: true,
        }],
    );
    g.set_mock_store(store);

    let mut cfg = enable_with_full_scan(&["betterRoleContext"], |_| {});
    assert!(is_active("betterRoleContext"));

    let mut target = MenuTarget::new(MenuKind::Role);
    target.role_id = Some(424242);
    let items = collect_items_for_tests(&target);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "phencord-brc-copy-id",
            "phencord-brc-copy-color",
            "phencord-brc-view-permissions",
        ]
    );

    // 1. Copy Role ID
    (items[0].on_click)(target.clone());
    g.drain();
    let calls = g.take_action_calls();
    assert!(calls.iter().any(|(k, v)| k == "copy_text" && v == "424242"));
    assert!(calls.iter().any(|(k, v)| k == "toast" && v.contains("Copied Role ID")));

    // 2. Copy Role Color (reads live store, then queues copy_text + toast)
    (items[1].on_click)(target.clone());
    g.drain();
    g.drain();
    let calls = g.take_action_calls();
    assert!(calls.iter().any(|(k, v)| k == "copy_text" && v == "#5865f2"));
    assert!(calls.iter().any(|(k, v)| k == "toast" && v.contains("#5865f2")));

    // 3. View Permissions (reads live store, decodes bits, copies & toasts)
    (items[2].on_click)(target.clone());
    g.drain();
    g.drain();
    let calls = g.take_action_calls();
    assert!(calls
        .iter()
        .any(|(k, v)| k == "copy_text" && v.contains("Administrator") && v.contains("Manage Messages")));
    assert!(calls.iter().any(|(k, v)| k == "toast" && v.contains("Moderator")));

    // Hot-reload disable removes all menu items immediately.
    cfg.plugins.insert("betterRoleContext".to_owned(), false);
    apply_config(&cfg);
    assert!(!is_active("betterRoleContext"));
    assert!(collect_items_for_tests(&target).is_empty());
}

#[test]
fn full_search_context_adds_copy_jump_and_raw_items_and_cleans_up_on_disable() {
    let _raw_lock = RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _env = TestEnvGuard::acquire();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("fullSearchContext", true);

    let mut store = MockStore::default();
    store.channels.insert(
        777,
        StoreChannel {
            id: 777,
            guild_id: Some(555),
            name: Some("general".to_owned()),
            ..StoreChannel::default()
        },
    );
    g.set_mock_store(store);

    let mut cfg = enable_with_full_scan(&["fullSearchContext"], |_| {});
    assert!(is_active("fullSearchContext"));

    let target = MenuTarget {
        kind: MenuKind::SearchResult,
        message_id: Some(999111),
        channel_id: Some(777),
        guild_id: Some(555),
        user_id: Some(333444),
        role_id: None,
        url: None,
        menu_id: None,
    };
    let items = collect_items_for_tests(&target);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert!(ids.contains(&"phencord-fsc-copy-link"));
    assert!(ids.contains(&"phencord-fsc-jump"));
    assert!(ids.contains(&"phencord-fsc-copy-msg-id"));
    assert!(ids.contains(&"phencord-fsc-view-raw"));
    assert!(ids.contains(&"phencord-fsc-copy-author-id"));

    // Copy Message Link
    let copy_link = items.iter().find(|i| i.id == "phencord-fsc-copy-link").unwrap();
    (copy_link.on_click)(target.clone());
    g.drain();
    let calls = g.take_action_calls();
    assert!(calls
        .iter()
        .any(|(k, v)| k == "copy_text" && v == "https://discord.com/channels/555/777/999111"));

    assert!(ids.contains(&"phencord-fsc-mark-unread"));
    assert!(ids.contains(&"phencord-fsc-pin"));
    assert!(ids.contains(&"phencord-fsc-delete"));
    assert!(items.iter().find(|i| i.id == "phencord-fsc-delete").unwrap().danger);

    // View Raw falls back cleanly to structured target JSON when message isn't cached.
    let view_raw = items.iter().find(|i| i.id == "phencord-fsc-view-raw").unwrap();
    (view_raw.on_click)(target.clone());
    g.drain();
    let calls = g.take_action_calls();
    assert!(calls
        .iter()
        .any(|(k, v)| k == "copy_text" && v.contains("\"999111\"") && v.contains("\"333444\"")));

    // Disabling removes all SearchResult items immediately.
    cfg.plugins.insert("fullSearchContext".to_owned(), false);
    apply_config(&cfg);
    assert!(collect_items_for_tests(&target).is_empty());
}

#[test]
fn view_raw_upgrades_message_guild_channel_and_user_menus_honoring_settings() {
    let _raw_lock = RAW_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _env = TestEnvGuard::acquire();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("viewRaw", true);

    let mut store = MockStore::default();
    store.guilds.insert(
        1001,
        StoreGuild {
            id: 1001,
            name: "Dev Server".to_owned(),
            member_count: 88,
            ..StoreGuild::default()
        },
    );
    store.channels.insert(
        2002,
        StoreChannel {
            id: 2002,
            guild_id: Some(1001),
            name: Some("dev-chat".to_owned()),
            ..StoreChannel::default()
        },
    );
    store.users.insert(
        3003,
        StoreUser {
            id: 3003,
            username: "alice".to_owned(),
            ..StoreUser::default()
        },
    );
    g.set_mock_store(store);

    let mut cfg = enable_with_full_scan(&["viewRaw"], |c| {
        c.set_plugin_setting("viewRaw", "messageContextMenu", json!(true));
        c.set_plugin_setting("viewRaw", "showRawMessage", json!(true));
        c.set_plugin_setting("viewRaw", "showRawGuild", json!(true));
        c.set_plugin_setting("viewRaw", "showRawUser", json!(true));
    });

    // Seed one incoming raw message so Message context menu copies it.
    let list = plugins();
    let vr = super::tests_a::find_plugin(&list, "viewRaw");
    let ctx = PluginContext::new(vr.spec(), &cfg);
    let mut incoming = json!({ "id": "88001", "content": "hello raw", "token": "secret" });
    vr.on_incoming_message(&mut incoming, &ctx);

    let mut msg_t = MenuTarget::new(MenuKind::Message);
    msg_t.message_id = Some(88001);
    let msg_items = collect_items_for_tests(&msg_t);
    assert_eq!(msg_items.len(), 1);
    assert_eq!(msg_items[0].id, "phencord-view-raw-message");
    (msg_items[0].on_click)(msg_t.clone());
    g.drain();
    let calls = g.take_action_calls();
    assert!(calls
        .iter()
        .any(|(k, v)| k == "copy_text" && v.contains("hello raw") && !v.contains("secret")));

    let mut guild_t = MenuTarget::new(MenuKind::Guild);
    guild_t.guild_id = Some(1001);
    let guild_items = collect_items_for_tests(&guild_t);
    assert_eq!(guild_items.len(), 1);
    (guild_items[0].on_click)(guild_t.clone());
    g.drain();
    g.drain();
    assert!(g
        .take_action_calls()
        .iter()
        .any(|(k, v)| k == "copy_text" && v.contains("Dev Server")));

    let mut chan_t = MenuTarget::new(MenuKind::Channel);
    chan_t.channel_id = Some(2002);
    let chan_items = collect_items_for_tests(&chan_t);
    assert_eq!(chan_items.len(), 1);
    (chan_items[0].on_click)(chan_t);
    g.drain();
    g.drain();
    assert!(g
        .take_action_calls()
        .iter()
        .any(|(k, v)| k == "copy_text" && v.contains("dev-chat")));

    let mut user_t = MenuTarget::new(MenuKind::User);
    user_t.user_id = Some(3003);
    let user_items = collect_items_for_tests(&user_t);
    assert_eq!(user_items.len(), 1);
    (user_items[0].on_click)(user_t);
    g.drain();
    g.drain();
    assert!(g
        .take_action_calls()
        .iter()
        .any(|(k, v)| k == "copy_text" && v.contains("alice")));

    // Toggling `messageContextMenu = false` live drops Message menu while keeping Guild menu.
    cfg.set_plugin_setting("viewRaw", "messageContextMenu", json!(false));
    apply_config(&cfg);
    assert!(collect_items_for_tests(&msg_t).is_empty());
    assert_eq!(collect_items_for_tests(&guild_t).len(), 1);

    // Disabling `viewRaw` clears remaining menu items and raw message cache under `_raw_lock`.
    cfg.plugins.insert("viewRaw".to_owned(), false);
    apply_config(&cfg);
    assert!(collect_items_for_tests(&guild_t).is_empty());
}

#[test]
fn server_info_adds_guild_context_menu_item() {
    let _env = TestEnvGuard::acquire();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_plugin_active("serverInfo", true);

    let mut store = MockStore::default();
    // Seed an alphabetically earlier guild (`1000` "Alpha Server") alongside `5050` ("Phoenix HQ")
    // so clicking "Server Info" on `5050` proves `select_server_info_guild` explicitly selects it
    // rather than falling back to the first guild in the picker.
    store.guilds.insert(
        1000,
        StoreGuild {
            id: 1000,
            name: "Alpha Server".to_owned(),
            member_count: 10,
            ..StoreGuild::default()
        },
    );
    store.guilds.insert(
        5050,
        StoreGuild {
            id: 5050,
            name: "Phoenix HQ".to_owned(),
            member_count: 320,
            premium_tier: 3,
            channel_ids: vec![1, 2, 3, 4],
            ..StoreGuild::default()
        },
    );
    store.roles.insert(
        5050,
        vec![StoreRole { id: 1, name: "@everyone".to_owned(), ..StoreRole::default() }],
    );
    g.set_mock_store(store);

    let mut cfg = enable_with_full_scan(&["serverInfo"], |_| {});
    let mut target = MenuTarget::new(MenuKind::Guild);
    target.guild_id = Some(5050);

    let items = collect_items_for_tests(&target);
    let si = items
        .iter()
        .find(|i| i.id == "phencord-server-info")
        .expect("Server Info menu item");
    assert_eq!(si.label, "Server Info");
    g.drain();
    g.drain();

    let (guilds, _, _) = server_info_picker_snapshot();
    assert_eq!(guilds.len(), 2);
    assert_eq!(guilds[0].id, "1000");

    cfg.plugins.insert("serverInfo".to_owned(), false);
    apply_config(&cfg);
    assert!(collect_items_for_tests(&target).is_empty());
}

#[test]
fn native_role_and_search_labels_prevent_duplicate_context_menu_items() {
    use std::collections::HashSet;

    let _env = TestEnvGuard::acquire();
    let _cfg = enable_with_full_scan(&["betterRoleContext", "fullSearchContext"], |_| {});

    let mut role_target = MenuTarget::new(MenuKind::Role);
    role_target.role_id = Some(424242);
    let native_role_labels: HashSet<String> = ["copy role id".to_owned()].into_iter().collect();
    let role_items =
        crate::menus::collect_prepared_for_tests(&role_target, &HashSet::new(), &native_role_labels);
    let role_ids: Vec<&str> = role_items.iter().map(|i| i.id.as_str()).collect();
    assert!(!role_ids.contains(&"phencord-brc-copy-id"));
    assert_eq!(
        role_ids,
        vec!["phencord-brc-copy-color", "phencord-brc-view-permissions"]
    );

    let search_target = MenuTarget {
        kind: MenuKind::SearchResult,
        message_id: Some(999111),
        channel_id: Some(777),
        guild_id: Some(555),
        user_id: Some(333444),
        role_id: None,
        url: None,
        menu_id: None,
    };
    let native_search_labels: HashSet<String> = [
        "copy message link".to_owned(),
        "copy message id".to_owned(),
        "copy author id".to_owned(),
    ]
    .into_iter()
    .collect();
    let search_items = crate::menus::collect_prepared_for_tests(
        &search_target,
        &HashSet::new(),
        &native_search_labels,
    );
    let search_ids: Vec<&str> = search_items.iter().map(|i| i.id.as_str()).collect();
    assert!(!search_ids.contains(&"phencord-fsc-copy-link"));
    assert!(!search_ids.contains(&"phencord-fsc-copy-msg-id"));
    assert!(!search_ids.contains(&"phencord-fsc-copy-author-id"));
    assert_eq!(
        search_ids,
        vec![
            "phencord-fsc-jump",
            "phencord-fsc-mark-unread",
            "phencord-fsc-pin",
            "phencord-fsc-delete",
            "phencord-fsc-view-raw"
        ]
    );
}
