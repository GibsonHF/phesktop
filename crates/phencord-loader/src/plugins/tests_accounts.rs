//! Gateway events of several signed-in accounts, and plugins turned on while Discord runs.

use std::sync::{MutexGuard, PoisonError};

use serde_json::json;

use super::notifications_state::{
    relationship_notifier_take_notices, RelationshipRemovalEvent, RelationshipRemovalKind,
};
use super::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};
use super::*;

fn ready(user: &str, friend: &str, friend_name: &str) -> serde_json::Value {
    json!({
        "user": { "id": user },
        "users": [{ "id": friend, "username": friend_name.to_lowercase(), "global_name": friend_name }],
        "relationships": [{ "id": friend, "type": 1, "user_id": friend }],
    })
}

/// The notification tests change the same plugin state under this lock.
fn global_lock() -> MutexGuard<'static, ()> {
    super::notifications_state::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn names(events: &[RelationshipRemovalEvent]) -> Vec<&str> {
    events.iter().map(|e| e.name.as_str()).collect()
}

#[test]
fn each_connection_keeps_its_own_account_and_friends() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    super::availability::set_platform_for_tests(Some(
        super::availability::TargetPlatform::MACOS_ARM64,
    ));
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);
    cfg.plugins.insert("relationshipNotifier".to_owned(), true);
    apply_config(&cfg);

    // Two accounts connect; outside a dispatch plugins act for the account of the first READY.
    dispatch_gateway_event_from(1, "READY", &ready("11", "101", "Alice"));
    dispatch_gateway_event_from(2, "READY", &ready("22", "202", "Bob"));
    assert!(relationship_notifier_take_notices().is_empty());
    assert_eq!(api::current_user_id(), Some(11));

    // Bob removes the second account: the name comes from READY's `users`.
    dispatch_gateway_event_from(2, "RELATIONSHIP_REMOVE", &json!({ "id": "202" }));
    let notices = relationship_notifier_take_notices();
    assert_eq!(names(&notices), ["Bob"]);
    assert_eq!(notices[0].kind, RelationshipRemovalKind::FriendRemoved);

    // The first account's reconnect is compared with its own list, not the second account's.
    dispatch_gateway_event_from(1, "READY", &ready("11", "101", "Alice"));
    assert!(relationship_notifier_take_notices().is_empty());
    dispatch_gateway_event_from(1, "RELATIONSHIP_REMOVE", &json!({ "id": "202" }));
    assert!(relationship_notifier_take_notices().is_empty());

    // Blocking a friend is the user's own action and is not reported, not even at the next READY.
    dispatch_gateway_event_from(
        1,
        "RELATIONSHIP_ADD",
        &json!({ "id": "101", "type": 2, "user": { "id": "101", "username": "alice" } }),
    );
    assert!(relationship_notifier_take_notices().is_empty());
    dispatch_gateway_event_from(
        1,
        "READY",
        &json!({ "user": { "id": "11" }, "relationships": [] }),
    );
    assert!(relationship_notifier_take_notices().is_empty());

    // A friend of the second account belongs to the second connection only.
    dispatch_gateway_event_from(
        2,
        "RELATIONSHIP_ADD",
        &json!({ "id": "303", "type": 1,
        "user": { "id": "303", "username": "carol" } }),
    );
    dispatch_gateway_event_from(1, "RELATIONSHIP_REMOVE", &json!({ "id": "303" }));
    assert!(relationship_notifier_take_notices().is_empty());
    dispatch_gateway_event_from(2, "RELATIONSHIP_REMOVE", &json!({ "id": "303" }));
    assert_eq!(names(&relationship_notifier_take_notices()), ["carol"]);
    assert_eq!(api::current_user_id(), Some(11));
    apply_config(&base_config_matching_boot_fakenitro());
}

#[test]
fn offline_removals_name_friends_and_unnamed_groups() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    super::availability::set_platform_for_tests(Some(
        super::availability::TargetPlatform::MACOS_ARM64,
    ));
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);
    cfg.plugins.insert("relationshipNotifier".to_owned(), true);
    apply_config(&cfg);

    let friends: Vec<serde_json::Value> = (1..=3)
        .map(|i| json!({ "id": format!("10{i}"), "type": 1, "user_id": format!("10{i}") }))
        .collect();
    let users: Vec<serde_json::Value> = (1..=3)
        .map(|i| json!({ "id": format!("10{i}"), "username": format!("friend{i}") }))
        .collect();
    dispatch_gateway_event_from(
        1,
        "READY",
        &json!({ "user": { "id": "11" }, "users": users, "relationships": friends,
            "private_channels": [{ "id": "900", "type": 3, "recipient_ids": ["101", "102"] }] }),
    );
    assert!(relationship_notifier_take_notices().is_empty());
    dispatch_gateway_event_from(
        1,
        "READY",
        &json!({ "user": { "id": "11" },
            "relationships": [{ "id": "104", "type": 1, "user_id": "104" }],
            "private_channels": [{ "id": "901", "type": 3, "name": "Other" }] }),
    );
    let mut removed = names(&relationship_notifier_take_notices())
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    removed.sort();
    // An unnamed group is named after its members.
    assert_eq!(
        removed,
        ["friend1", "friend1, friend2", "friend2", "friend3"]
    );
    apply_config(&base_config_matching_boot_fakenitro());
}

#[test]
fn a_ready_without_relationships_does_not_report_removals() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    super::availability::set_platform_for_tests(Some(
        super::availability::TargetPlatform::MACOS_ARM64,
    ));
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);
    cfg.plugins.insert("relationshipNotifier".to_owned(), true);
    apply_config(&cfg);

    dispatch_gateway_event_from(
        1,
        "READY",
        &json!({ "user": { "id": "11" },
            "users": [{ "id": "101", "username": "friend1" }],
            "relationships": [{ "id": "101", "type": 1, "user_id": "101" }],
            "private_channels": [{ "id": "900", "type": 3, "name": "Squad" }] }),
    );
    assert!(relationship_notifier_take_notices().is_empty());
    dispatch_gateway_event_from(
        1,
        "READY",
        &json!({ "user": { "id": "11" }, "relationships": [], "private_channels": [] }),
    );
    assert!(relationship_notifier_take_notices().is_empty());
    dispatch_gateway_event_from(1, "RELATIONSHIP_REMOVE", &json!({ "id": "101" }));
    assert_eq!(names(&relationship_notifier_take_notices()), ["friend1"]);
    apply_config(&base_config_matching_boot_fakenitro());
}

#[test]
fn gateway_plugins_turned_on_while_running_wait_for_the_next_ready() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);
    assert!(!dispatch::waiting_for_ready());

    // Non-Native gateway plugins never activate and do not wait for READY.
    cfg.plugins.insert("implicitRelationships".to_owned(), true);
    apply_config(&cfg);
    assert!(!is_active("implicitRelationships"));
    assert!(!dispatch::waiting_for_ready());

    cfg.plugins.insert("memberCount".to_owned(), true);
    apply_config(&cfg);
    assert!(dispatch::waiting_for_ready());
    // Turning it off again means nothing is missing any more.
    cfg.plugins.insert("memberCount".to_owned(), false);
    apply_config(&cfg);
    assert!(!dispatch::waiting_for_ready());

    cfg.plugins.insert("memberCount".to_owned(), true);
    apply_config(&cfg);
    dispatch_gateway_event_from(3, "READY", &json!({ "user": { "id": "11" }, "guilds": [] }));
    assert!(!dispatch::waiting_for_ready());

    for event in [
        "READY_SUPPLEMENTAL",
        "CHANNEL_UPDATE",
        "CALL_CREATE",
        "VOICE_STATE_UPDATE_BATCH",
        "GUILD_MEMBER_LIST_UPDATE",
    ] {
        assert!(
            crate::plugin_bus::is_observed_gateway_event(event),
            "{event}"
        );
    }
    apply_config(&base_config_matching_boot_fakenitro());
}

#[test]
fn incoming_plugins_turned_on_while_running_wait_only_while_no_account_is_known() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);

    // No READY was read: incoming plugins can change no text until one names the account.
    for id in ["messageLogger", "messageLatency", "betterGifAltText"] {
        cfg.plugins.insert(id.to_owned(), true);
        apply_config(&cfg);
        assert!(dispatch::waiting_for_ready(), "{id}");
        cfg.plugins.insert(id.to_owned(), false);
        apply_config(&cfg);
        assert!(!dispatch::waiting_for_ready(), "{id}");
    }

    // The READY account the Gateway observer reads for incoming plugins ends the wait.
    cfg.plugins.insert("betterGifAltText".to_owned(), true);
    apply_config(&cfg);
    note_ready_account(7, 11);
    assert!(!dispatch::waiting_for_ready());

    // Once an account is known, more incoming plugins need no restart.
    cfg.plugins.insert("messageLatency".to_owned(), true);
    apply_config(&cfg);
    assert!(!dispatch::waiting_for_ready());
    // It reads no gateway events: the observer only keeps the READY account for it.
    assert!(!has_active_cap(api::HookCaps::GATEWAY));
    apply_config(&base_config_matching_boot_fakenitro());
}

#[test]
fn incoming_text_of_every_signed_in_account_stays_as_written() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);
    cfg.plugins.insert("messageLogger".to_owned(), true);
    apply_config(&cfg);
    note_ready_account(1, 11);
    note_ready_account(2, 22);
    let edit_content = |id: &str, author: &str| {
        let v1 = json!({ "id": id, "channel_id": "10", "author": { "id": author }, "content": "before" });
        let _ = crate::plugin_bus::dispatch_incoming_json(v1.to_string().as_bytes());
        let v2 = json!({
            "id": id,
            "channel_id": "10",
            "author": { "id": author },
            "content": "after",
            "edited_timestamp": "2026-01-15T12:00:00Z"
        });
        crate::plugin_bus::dispatch_incoming_json(v2.to_string().as_bytes())
            .map(|out| serde_json::from_slice::<serde_json::Value>(&out).unwrap()["content"].clone())
    };
    // Either account may edit what it wrote, whichever connection parsed the message.
    assert_eq!(edit_content("1", "11"), None);
    assert_eq!(edit_content("2", "22"), None);
    let foreign = edit_content("3", "33").expect("messageLogger annotates foreign edits");
    assert!(
        foreign.as_str().is_some_and(|s| s.contains("before") && s.contains("after")),
        "expected edit history on foreign message, got {foreign:?}"
    );
    // Plugins tell own messages from others' the same way.
    assert!(api::is_own_account(22) && !api::is_foreign_user(22));
    assert!(api::is_foreign_user(33) && !api::is_own_account(33));
    apply_config(&base_config_matching_boot_fakenitro());
}

#[test]
fn member_lists_are_parsed_only_while_member_count_is_on() {
    let _env = TestEnvGuard::acquire();
    let _global = global_lock();
    super::availability::set_platform_for_tests(Some(
        super::availability::TargetPlatform::MACOS_ARM64,
    ));
    let mut cfg = base_config_matching_boot_fakenitro();
    init_at_boot(&cfg);

    // Another gateway plugin is on, but none of them reads member lists or relationship updates.
    cfg.plugins.insert("relationshipNotifier".to_owned(), true);
    apply_config(&cfg);
    assert!(crate::plugin_bus::is_observed_gateway_event("RELATIONSHIP_REMOVE"));
    assert!(!crate::plugin_bus::is_observed_gateway_event("GUILD_MEMBER_LIST_UPDATE"));
    assert!(!crate::plugin_bus::is_observed_gateway_event("RELATIONSHIP_UPDATE"));
    assert!(!crate::plugin_bus::is_observed_gateway_event("MESSAGE_CREATE"));

    cfg.plugins.insert("memberCount".to_owned(), true);
    apply_config(&cfg);
    assert!(crate::plugin_bus::is_observed_gateway_event("GUILD_MEMBER_LIST_UPDATE"));
    cfg.plugins.insert("memberCount".to_owned(), false);
    apply_config(&cfg);
    assert!(!crate::plugin_bus::is_observed_gateway_event("GUILD_MEMBER_LIST_UPDATE"));

    // High-volume / single-plugin events stay gated on the plugin that consumes them.
    let report = super::tests_availability::sample_scan_report_full();
    set_runtime_scan(&report);
    for (plugin_id, events) in [
        ("typingIndicator", &["MESSAGE_CREATE", "RELATIONSHIP_UPDATE"][..]),
        ("typingTweaks", &["GUILD_MEMBER_UPDATE"][..]),
        ("plainFolderIcon", &["USER_SETTINGS_PROTO_UPDATE"][..]),
    ] {
        for &ev in events {
            assert!(!crate::plugin_bus::is_observed_gateway_event(ev), "{ev} before {plugin_id}");
        }
        cfg.plugins.insert(plugin_id.to_owned(), true);
        apply_config(&cfg);
        for &ev in events {
            assert!(crate::plugin_bus::is_observed_gateway_event(ev), "{ev} while {plugin_id} active");
        }
        cfg.plugins.insert(plugin_id.to_owned(), false);
        apply_config(&cfg);
        for &ev in events {
            assert!(!crate::plugin_bus::is_observed_gateway_event(ev), "{ev} after {plugin_id} off");
        }
    }
    apply_config(&base_config_matching_boot_fakenitro());
}
