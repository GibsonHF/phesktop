//! Focused tests for `WhoReacted` cross-channel lookups, cache bounds, and empty-refetch
//! refreshes, plus `UnsuppressEmbeds` author and `MANAGE_MESSAGES` permission guards.

use std::time::{Duration, Instant};

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests_store::{MockStore, StoreActionsTestGuard};
use crate::plugins::api::actions::{
    RestResponse, StoreChannel, StoreGuild, StoreMember, StoreRole, StoreUser,
};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext};

use super::unsuppress_embeds::UnsuppressEmbedsPlugin;
use super::who_reacted::{
    take_who_reacted_refresh_count_for_tests, ReactionEmojiMeta, WhoReactedCache, WhoReactedPlugin,
    WHO_REACTED_CACHE_CAPACITY, WHO_REACTED_CACHE_TTL,
};

struct UnsuppressPermResetGuard;
impl Drop for UnsuppressPermResetGuard {
    fn drop(&mut self) {
        UnsuppressEmbedsPlugin::clear_cache_for_tests();
    }
}

#[test]
fn who_reacted_resolves_fresh_visible_channel_after_channel_switch_and_refreshes_empty_refetch() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    g.set_plugin_active("whoReacted", true);

    let plugin = WhoReactedPlugin::new();
    assert!(!plugin.spec().capabilities.contains(HookCaps::DYNAMIC_THEME));
    assert_eq!(plugin.spec().settings.len(), 4);

    let t0 = Instant::now();
    // 1. On #general (`130000000000000002`), pre-cached message missing from `msg_channels`
    //    resolves #general via `actions::visible_channel` and queries #general.
    g.set_visible_channel(Some(130000000000000002));
    crate::actions::with_plugin_scope("whoReacted", || {
        assert_eq!(plugin.observe_reaction_pill("140000000000000101", "👍", t0), None);
        // Second call while visible_channel lookup is in flight must be deduplicated.
        assert_eq!(plugin.observe_reaction_pill("140000000000000101", "👍", t0), None);
    });
    g.drain();
    let general_calls = g.take_rest_calls();
    assert_eq!(general_calls.len(), 1);
    assert_eq!(
        general_calls[0].path,
        "/channels/130000000000000002/messages/140000000000000101/reactions/%F0%9F%91%8D?limit=100"
    );

    // Deliver initial non-empty reactor list -> triggers UI refresh.
    let _ = take_who_reacted_refresh_count_for_tests();
    g.deliver_rest(
        general_calls[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: serde_json::to_vec(&json!([
                { "id": "110000000000000001", "username": "alice", "global_name": "Alice" }
            ]))
            .unwrap(),
        }),
    );
    g.drain();
    assert_eq!(take_who_reacted_refresh_count_for_tests(), 1);
    assert_eq!(
        plugin.observe_reaction_pill("140000000000000101", "👍", t0 + Duration::from_secs(1)),
        Some("Alice".to_owned())
    );

    // 2. Switch visible channel to #media (`130000000000000004`): a pre-cached #media message
    //    MUST query #media's channel ID, NOT stale #general!
    g.set_visible_channel(Some(130000000000000004));
    crate::actions::with_plugin_scope("whoReacted", || {
        assert_eq!(plugin.observe_reaction_pill("1582480835242623039", "🔥", t0), None);
    });
    g.drain();
    let media_calls = g.take_rest_calls();
    assert_eq!(media_calls.len(), 1);
    assert_eq!(
        media_calls[0].path,
        "/channels/130000000000000004/messages/1582480835242623039/reactions/%F0%9F%94%A5?limit=100"
    );
    g.deliver_rest(
        media_calls[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: b"[]".to_vec(),
        }),
    );
    g.drain();
    // First-time empty response (prior list was empty) does not request a redundant refresh.
    assert_eq!(take_who_reacted_refresh_count_for_tests(), 0);

    // 3. Refetching a previously non-empty reaction that now returns `200 OK []` MUST still
    //    request a UI refresh so stale names disappear.
    let later = Instant::now() + WHO_REACTED_CACHE_TTL + Duration::from_secs(5);
    crate::actions::with_plugin_scope("whoReacted", || {
        let _ = plugin.observe_reaction_pill("140000000000000101", "👍", later);
    });
    g.drain();
    let refetch_calls = g.take_rest_calls();
    assert_eq!(refetch_calls.len(), 1);
    g.deliver_rest(
        refetch_calls[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: b"[]".to_vec(),
        }),
    );
    g.drain();
    assert_eq!(take_who_reacted_refresh_count_for_tests(), 1);
    assert_eq!(
        plugin.observe_reaction_pill("140000000000000101", "👍", later),
        None
    );
}

#[test]
fn who_reacted_cache_evicts_oldest_reactors_and_channel_less_emojis_at_capacity() {
    let mut cache = WhoReactedCache::default();
    let now = Instant::now();
    for i in 0..=WHO_REACTED_CACHE_CAPACITY {
        let msg_id = format!("{}", 140000000000000000u64 + i as u64);
        cache.record(msg_id.clone(), "👍".to_owned(), Vec::new(), now);
        cache.record_msg_meta(
            msg_id,
            None,
            vec![ReactionEmojiMeta {
                id: Some(format!("{}", 150000000000000000u64 + i as u64)),
                name: format!("e{i}"),
            }],
        );
    }
    assert_eq!(cache.reactors.len(), WHO_REACTED_CACHE_CAPACITY);
    assert!(cache.get("140000000000000000", "👍").is_none());
    assert!(cache
        .get(
            &format!("{}", 140000000000000000u64 + WHO_REACTED_CACHE_CAPACITY as u64),
            "👍"
        )
        .is_some());

    assert_eq!(cache.msg_emojis.len(), WHO_REACTED_CACHE_CAPACITY);
    assert!(!cache.msg_emojis.contains_key("140000000000000000"));
    assert!(cache.msg_emojis.contains_key(&format!(
        "{}",
        140000000000000000u64 + WHO_REACTED_CACHE_CAPACITY as u64
    )));
}

#[test]
fn unsuppress_embeds_checks_author_and_manage_messages_permission() {
    let g = StoreActionsTestGuard::new();
    let _reset = UnsuppressPermResetGuard;
    g.set_full_addrs();
    g.set_plugin_active("unsuppressEmbeds", true);

    const ME: u64 = 110000000000000001;
    const OTHER: u64 = 110000000000000009;
    const GUILD_NO_PERM: u64 = 120000000000000001;
    const GUILD_WITH_MANAGE: u64 = 120000000000000002;
    const CH_NO_PERM: u64 = 130000000000000011;
    const CH_WITH_MANAGE: u64 = 130000000000000012;
    const ROLE_MOD: u64 = 125000000000000001;

    let mut mock = MockStore {
        current_user: Some(StoreUser {
            id: ME,
            username: "me".to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    };
    mock.channels.insert(
        CH_NO_PERM,
        StoreChannel {
            id: CH_NO_PERM,
            guild_id: Some(GUILD_NO_PERM),
            ..Default::default()
        },
    );
    mock.guilds.insert(
        GUILD_NO_PERM,
        StoreGuild {
            id: GUILD_NO_PERM,
            owner_id: OTHER,
            ..Default::default()
        },
    );
    mock.members.insert(
        (GUILD_NO_PERM, ME),
        StoreMember {
            user_id: ME,
            roles: Vec::new(),
            ..Default::default()
        },
    );
    mock.roles.insert(
        GUILD_NO_PERM,
        vec![StoreRole {
            id: GUILD_NO_PERM,
            name: "@everyone".to_owned(),
            permissions: 0,
            ..Default::default()
        }],
    );

    mock.channels.insert(
        CH_WITH_MANAGE,
        StoreChannel {
            id: CH_WITH_MANAGE,
            guild_id: Some(GUILD_WITH_MANAGE),
            ..Default::default()
        },
    );
    mock.guilds.insert(
        GUILD_WITH_MANAGE,
        StoreGuild {
            id: GUILD_WITH_MANAGE,
            owner_id: OTHER,
            ..Default::default()
        },
    );
    mock.members.insert(
        (GUILD_WITH_MANAGE, ME),
        StoreMember {
            user_id: ME,
            roles: vec![ROLE_MOD],
            ..Default::default()
        },
    );
    mock.roles.insert(
        GUILD_WITH_MANAGE,
        vec![StoreRole {
            id: ROLE_MOD,
            name: "Moderator".to_owned(),
            permissions: 1 << 13, // MANAGE_MESSAGES
            ..Default::default()
        }],
    );
    g.set_mock_store(mock);

    let plugin = UnsuppressEmbedsPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let mut own_msg = json!({
        "id": "140000000000000201",
        "channel_id": CH_NO_PERM.to_string(),
        "author": { "id": ME.to_string() },
        "flags": 0,
        "embeds": [{ "title": "Own embed" }]
    });
    let mut foreign_no_perm = json!({
        "id": "140000000000000202",
        "channel_id": CH_NO_PERM.to_string(),
        "author": { "id": OTHER.to_string() },
        "flags": 0,
        "embeds": [{ "title": "Foreign without perms" }]
    });
    let mut foreign_with_manage = json!({
        "id": "140000000000000203",
        "channel_id": CH_WITH_MANAGE.to_string(),
        "author": { "id": OTHER.to_string() },
        "flags": 0,
        "embeds": [{ "title": "Foreign with MANAGE_MESSAGES" }]
    });
    assert!(!plugin.on_incoming_message(&mut own_msg, &ctx));
    assert!(!plugin.on_incoming_message(&mut foreign_no_perm, &ctx));
    assert!(!plugin.on_incoming_message(&mut foreign_with_manage, &ctx));

    // Trigger store-permission queries for both channels and drain UI jobs.
    crate::actions::with_plugin_scope("unsuppressEmbeds", || {
        let _ = UnsuppressEmbedsPlugin::hover_button_for(140000000000000202);
        let _ = UnsuppressEmbedsPlugin::hover_button_for(140000000000000203);
    });
    g.drain();

    // 1. Own message in a no-perm channel -> button shown.
    assert!(
        UnsuppressEmbedsPlugin::hover_button_for(140000000000000201).is_some(),
        "own message must show suppress embeds button"
    );
    // 2. Foreign message without guild-owner / ADMINISTRATOR / MANAGE_MESSAGES -> suppressed.
    assert!(
        UnsuppressEmbedsPlugin::hover_button_for(140000000000000202).is_none(),
        "foreign message without MANAGE_MESSAGES must suppress hover button"
    );
    // 3. Foreign message in a channel where user has MANAGE_MESSAGES -> button shown.
    assert!(
        UnsuppressEmbedsPlugin::hover_button_for(140000000000000203).is_some(),
        "foreign message with MANAGE_MESSAGES must show suppress embeds button"
    );

    // 4. Graceful fallback when store read is unavailable -> button remains available.
    UnsuppressEmbedsPlugin::clear_cache_for_tests();
    crate::actions::clear_store_addrs_for_tests();
    assert!(!plugin.on_incoming_message(&mut foreign_no_perm, &ctx));
    assert!(
        UnsuppressEmbedsPlugin::hover_button_for(140000000000000202).is_some(),
        "unavailable store read must gracefully fall back to showing the button"
    );
}
