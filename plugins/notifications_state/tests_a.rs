//! Unit tests for `notifications_state` (part A: metadata, SilentTyping, OnePingPerDM, RelationshipNotifier).

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, PoisonError};

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::{NativePlugin, PluginContext};

use super::*;

pub(crate) static GLOBAL_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub(super) fn find_plugin(id: &str) -> Box<dyn NativePlugin> {
    plugins()
        .into_iter()
        .find(|p| p.spec().id == id)
        .expect("plugin should exist in notifications_state batch")
}

#[test]
fn batch_contains_all_20_unique_plugins_disabled_by_default() {
    let list = plugins();
    assert_eq!(list.len(), 20);

    let mut ids = HashSet::new();
    for p in &list {
        let spec = p.spec();
        assert!(ids.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(
            !spec.default_enabled,
            "plugin {} must have default_enabled == false",
            spec.id
        );
        assert!(!spec.name.is_empty());
        assert!(!spec.description.is_empty());
        assert!(!spec.authors.is_empty());
        assert!(!spec.tags.is_empty());
    }

    let expected = [
        "betterSessions",
        "consoleJanitor",
        "crashHandler",
        "implicitRelationships",
        "keepCurrentChannel",
        "mutedServersActivityBadge",
        "newGuildSettings",
        "noDevtoolsWarning",
        "noPendingCount",
        "noSystemBadge.discordDesktop",
        "noTypingAnimation",
        "onePingPerDM",
        "readAllNotificationsButton",
        "relationshipNotifier",
        "silentTyping",
        "sortFriendRequests",
        "typingIndicator",
        "typingTweaks",
        "xsOverlay",
    ];
    for id in expected {
        assert!(ids.contains(id), "missing expected plugin id: {id}");
    }
}

#[test]
fn silent_typing_honors_all_settings_and_locations() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    let plugin = find_plugin("silentTyping");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("silentTyping", "showIcon", json!(true));
    cfg.set_plugin_setting("silentTyping", "contextMenu", json!(false));
    cfg.set_plugin_setting("silentTyping", "isEnabled", json!(true));
    cfg.set_plugin_setting("silentTyping", "showTypingIn", json!("1001, 2002"));

    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);

    let pol = silent_typing_policy();
    assert!(pol.show_icon);
    assert!(!pol.context_menu);
    assert!(pol.is_enabled);

    // Normal channel/guild is suppressed.
    assert!(should_suppress_typing("9999", Some("5000")));
    // Excluded channel is NOT suppressed.
    assert!(!should_suppress_typing("1001", Some("5000")));
    // Excluded guild is NOT suppressed.
    assert!(!should_suppress_typing("9999", Some("2002")));

    // Legacy `disabledLocations` key also works.
    cfg.set_plugin_setting("silentTyping", "disabledLocations", json!("7777"));
    let ctx_legacy = PluginContext::new(plugin.spec(), &cfg);
    assert!(!should_suppress_typing_with_ctx("7777", None, &ctx_legacy));
    assert!(should_suppress_typing_with_ctx("8888", None, &ctx_legacy));
    plugin.on_settings_changed(&ctx_legacy);
    assert!(!should_suppress_typing("7777", None));

    // Toggling `isEnabled` off stops suppression everywhere.
    assert!(!silent_typing_toggle());
    assert!(!should_suppress_typing("9999", Some("5000")));

    // Disabling plugin clears suppression.
    plugin.on_disable(&ctx_legacy);
    assert!(!should_suppress_typing("9999", Some("5000")));
}

#[test]
fn silent_typing_command_sets_or_toggles_suppression() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    let plugin = find_plugin("silentTyping");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    assert!(silent_typing_policy().is_enabled);

    let mut toggle = json!({ "content": "/silenttype" });
    assert!(plugin.on_outgoing_message(&mut toggle, &ctx));
    assert_eq!(toggle["content"], "");
    assert!(!silent_typing_policy().is_enabled);

    let mut explicit = json!({ "content": "/silenttype value:true" });
    assert!(plugin.on_outgoing_message(&mut explicit, &ctx));
    assert!(silent_typing_policy().is_enabled);

    let mut off = json!({ "content": "/silenttype false" });
    assert!(plugin.on_outgoing_message(&mut off, &ctx));
    assert!(!silent_typing_policy().is_enabled);

    let mut other = json!({ "content": "/silenttypes" });
    assert!(!plugin.on_outgoing_message(&mut other, &ctx));
    assert_eq!(other["content"], "/silenttypes");

    plugin.on_disable(&ctx);
}

#[test]
fn one_ping_per_dm_deduplicates_and_honors_mentions_and_channel_type() {
    let mut cfg = PhencordConfig::default();
    let ctx = PluginContext::new(&ONE_PING_PER_DM_SPEC, &cfg);
    let mut tracker = OnePingTracker::new();

    // First DM pings, second unread DM is suppressed, read resets limit.
    assert!(tracker.should_play_ping(
        "dm-1",
        DmChannelKind::UserDm,
        false,
        false,
        Some("m1"),
        &ctx
    ));
    assert!(!tracker.should_play_ping(
        "dm-1",
        DmChannelKind::UserDm,
        false,
        false,
        Some("m2"),
        &ctx
    ));
    assert_eq!(
        tracker.channel_state("dm-1").map(|s| s.suppressed_pings),
        Some(1)
    );
    tracker.mark_channel_read("dm-1");
    assert!(tracker.should_play_ping(
        "dm-1",
        DmChannelKind::UserDm,
        false,
        false,
        Some("m3"),
        &ctx
    ));

    // Guild channels are never suppressed.
    assert!(tracker.should_play_ping(
        "guild-ch",
        DmChannelKind::GuildChannel,
        false,
        false,
        None,
        &ctx
    ));
    assert!(tracker.should_play_ping(
        "guild-ch",
        DmChannelKind::GuildChannel,
        false,
        false,
        None,
        &ctx
    ));

    // `allowMentions` & `allowEveryone` overrides in group DMs.
    cfg.set_plugin_setting("onePingPerDM", "channelToAffect", json!("group_dm"));
    cfg.set_plugin_setting("onePingPerDM", "allowMentions", json!(true));
    cfg.set_plugin_setting("onePingPerDM", "allowEveryone", json!(true));
    let ctx2 = PluginContext::new(&ONE_PING_PER_DM_SPEC, &cfg);

    // User DM unaffected when channelToAffect == group_dm.
    assert!(tracker.should_play_ping(
        "dm-user-2",
        DmChannelKind::UserDm,
        false,
        false,
        None,
        &ctx2
    ));
    assert!(tracker.should_play_ping(
        "dm-user-2",
        DmChannelKind::UserDm,
        false,
        false,
        None,
        &ctx2
    ));

    // Group DM: first pings, second normal suppressed, @mention and @everyone allowed.
    assert!(tracker.should_play_ping(
        "gdm-1",
        DmChannelKind::GroupDm,
        false,
        false,
        None,
        &ctx2
    ));
    assert!(!tracker.should_play_ping(
        "gdm-1",
        DmChannelKind::GroupDm,
        false,
        false,
        None,
        &ctx2
    ));
    assert!(tracker.should_play_ping(
        "gdm-1",
        DmChannelKind::GroupDm,
        true,
        false,
        None,
        &ctx2
    ));
    assert!(tracker.should_play_ping(
        "gdm-1",
        DmChannelKind::GroupDm,
        false,
        true,
        None,
        &ctx2
    ));

    // Global incoming message hook & mark_read reset.
    // The signed-in account (current_user_id) is shared with every test under THEME_TEST_LOCK.
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = find_plugin("onePingPerDM");
    let mut msg = json!({
        "id": "m100",
        "channel_id": "global-dm-1",
        "channel_type": 3,
        "mentions": [],
        "mention_everyone": false
    });
    assert!(!plugin.on_incoming_message(&mut msg, &ctx2));
    one_ping_mark_read("global-dm-1");
    plugin.on_disable(&ctx2);
}

#[test]
fn relationship_notifier_diffs_snapshots_and_honors_all_6_settings() {
    let mut prev = RelationshipSnapshot::default();
    prev.friends.insert("u1".into(), "Alice".into());
    prev.friends.insert("u2".into(), "Bob".into());
    prev.incoming_requests.insert("u3".into(), "Charlie".into());
    prev.incoming_requests.insert("u4".into(), "Dana".into());
    prev.guilds.insert("g1".into(), "Rust Guild".into());
    prev.groups.insert("gr1".into(), "Weekend Squad".into());

    // Roundtrip serialization check (store format).
    let decoded = RelationshipSnapshot::from_json(prev.to_json())
        .expect("snapshot JSON should roundtrip");
    assert_eq!(prev, decoded);

    let mut current = RelationshipSnapshot::default();
    // u1 removed, u2 stayed, u3 accepted as friend (NOT a cancel), u4 cancelled, g1/gr1 removed.
    current.friends.insert("u2".into(), "Bob".into());
    current.friends.insert("u3".into(), "Charlie".into());

    let mut cfg = PhencordConfig::default();
    let ctx = PluginContext::new(&RELATIONSHIP_NOTIFIER_SPEC, &cfg);

    let events = diff_relationship_snapshots(&prev, &current, &HashSet::new(), false, &ctx);
    assert_eq!(events.len(), 4);
    assert!(events
        .iter()
        .any(|e| e.kind == RelationshipRemovalKind::FriendRemoved && e.id == "u1"));
    assert!(events
        .iter()
        .any(|e| e.kind == RelationshipRemovalKind::FriendRequestCancelled && e.id == "u4"));
    assert!(events
        .iter()
        .any(|e| e.kind == RelationshipRemovalKind::ServerRemoved && e.id == "g1"));
    assert!(events
        .iter()
        .any(|e| e.kind == RelationshipRemovalKind::GroupRemoved && e.id == "gr1"));

    // Self-initiated manual removals are suppressed.
    let mut manual = HashSet::new();
    manual.insert("u1".to_owned());
    manual.insert("g1".to_owned());
    let events_manual = diff_relationship_snapshots(&prev, &current, &manual, false, &ctx);
    assert_eq!(events_manual.len(), 2);

    // Offline removals disabled suppresses offline diff completely.
    cfg.set_plugin_setting("relationshipNotifier", "offlineRemovals", json!(false));
    let ctx_no_offline = PluginContext::new(&RELATIONSHIP_NOTIFIER_SPEC, &cfg);
    assert!(
        diff_relationship_snapshots(&prev, &current, &HashSet::new(), true, &ctx_no_offline)
            .is_empty()
    );

    // Category toggles filter selectively.
    cfg.set_plugin_setting("relationshipNotifier", "friends", json!(false));
    cfg.set_plugin_setting("relationshipNotifier", "servers", json!(false));
    let ctx_filtered = PluginContext::new(&RELATIONSHIP_NOTIFIER_SPEC, &cfg);
    let events_filtered =
        diff_relationship_snapshots(&prev, &current, &HashSet::new(), false, &ctx_filtered);
    assert_eq!(events_filtered.len(), 2);
    assert!(events_filtered.iter().all(|e| matches!(
        e.kind,
        RelationshipRemovalKind::FriendRequestCancelled | RelationshipRemovalKind::GroupRemoved
    )));

    // Stateful sync + manual removal + queued notices.
    // The signed-in account (current_user_id) is shared with every test under THEME_TEST_LOCK.
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = find_plugin("relationshipNotifier");
    let ctx_state = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx_state);
    let _ = relationship_notifier_sync_snapshot(prev.clone(), false, &ctx_state);
    relationship_notifier_mark_manual_removal("g1");
    let synced = relationship_notifier_sync_snapshot(current, false, &ctx_state);
    assert_eq!(synced.len(), 2);
    let notices = relationship_notifier_take_notices();
    assert_eq!(notices.len(), 2);
    plugin.on_disable(&ctx_state);
}

#[test]
fn relationship_removals_are_notified_one_by_one_up_to_a_limit() {
    let event = |i: usize| RelationshipRemovalEvent {
        kind: RelationshipRemovalKind::FriendRemoved,
        id: i.to_string(),
        name: format!("friend{i}"),
        offline: true,
        title: "Friend Removed".to_owned(),
        body: format!("friend{i} removed you as a friend."),
    };
    let three: Vec<_> = (1..=3).map(event).collect();
    let shown = super::relationship_notifier::removal_notifications(&three);
    assert_eq!(shown.len(), 3);
    assert_eq!(shown[2].1, "friend3 removed you as a friend.");

    let seven: Vec<_> = (1..=7).map(event).collect();
    let shown = super::relationship_notifier::removal_notifications(&seven);
    assert_eq!(shown.len(), 5);
    assert_eq!(shown[3].1, "friend4 removed you as a friend.");
    assert_eq!(
        shown[4],
        (
            "RelationshipNotifier".to_owned(),
            "3 more removals: friend5, friend6, friend7".to_owned()
        )
    );
}
