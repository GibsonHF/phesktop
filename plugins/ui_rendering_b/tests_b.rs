use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use super::helpers::{MAX_CACHE_ENTRIES, MAX_MUTUAL_GDM_TOTAL_EDGES};
use super::mutual_group_dms::{MUTUAL_GDM_INDEX, record_group_dm_channel_in_memory};
use super::names_and_zoom::FRIEND_NICKNAMES_CACHE;
use super::pronouns::{PRONOUNS_CACHE, cache_user_pronouns_in_memory};
use super::{GLOBAL_CACHE_TEST_LOCK, *};
use crate::plugins::api::{NativePlugin, PluginContext};

#[test]
fn reply_timestamp_pronouns_and_other_setting_driven_helpers() {
    let _cache_guard = GLOBAL_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // UserMessagesPronouns honors format & showSelf.
    let pr = UserMessagesPronounsPlugin;
    let mut pr_cfg = PhencordConfig::default();
    pr_cfg.set_plugin_setting("userMessagesPronouns", "pronounsFormat", json!("CAPITALIZED"));
    pr_cfg.set_plugin_setting("userMessagesPronouns", "showSelf", json!(false));
    let ctx_pr = PluginContext::new(pr.spec(), &pr_cfg);

    let mut other_msg = json!({
        "author": { "id": "u_other", "username": "sam", "pronouns": "they/them" }
    });
    assert!(pr.on_incoming_message(&mut other_msg, &ctx_pr));
    assert_eq!(
        other_msg["author"]["pronouns_badge"].as_str(),
        Some("They/Them")
    );

    let mut self_msg = json!({
        "author": { "id": "u_me", "username": "me", "is_self": true, "pronouns": "he/him" }
    });
    assert!(pr.on_incoming_message(&mut self_msg, &ctx_pr));
    assert!(self_msg["author"].get("pronouns_badge").is_none());

    // ViewIcons CDN URL builder always uses .webp for animated hashes.
    assert_eq!(
        build_view_icon_url("https://cdn.discordapp.com/avatars/1", "a_deadbeef", "png", "2048"),
        "https://cdn.discordapp.com/avatars/1/a_deadbeef.webp?size=2048&animated=true"
    );
    assert_eq!(
        build_view_icon_url("https://cdn.discordapp.com/avatars/1", "deadbeef", "png", "512"),
        "https://cdn.discordapp.com/avatars/1/deadbeef.png?size=512"
    );

    // ServerListIndicators mode bitmask.
    assert_eq!(
        format_server_list_indicators(3, 12, 40),
        vec!["12 Online", "40 Servers"]
    );
    assert_eq!(
        format_server_list_indicators(1, 12, 40),
        vec!["40 Servers"]
    );

    // VencordToolbox quick actions respect showPluginMenu.
    assert!(toolbox_quick_actions(true).contains(&"Plugins"));
    assert!(!toolbox_quick_actions(false).contains(&"Plugins"));

    // MutualGroupDMs helper tracking.
    record_group_dm_channel("gdm_1", Some("Weekend Crew"), &["u_alice", "u_bob"]);
    assert!(mutual_group_dms_for_user("u_alice").contains(&"gdm_1".to_owned()));
}

#[test]
fn canonical_api_dependencies_and_bounded_caches_clear_on_disable() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _cache_guard = GLOBAL_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    assert_eq!(
        PLATFORM_INDICATORS_SPEC.dependencies,
        &["_api/messageDecorations", "_api/memberListDecorators"]
    );
    assert_eq!(SERVER_LIST_INDICATORS_SPEC.dependencies, &["_api/serverList"]);
    assert_eq!(VIEW_ICONS_SPEC.dependencies, &["_api/dynamicImageModalApi"]);

    let cfg = PhencordConfig::default();

    // FRIEND_NICKNAMES_CACHE capped at MAX_CACHE_ENTRIES and cleared in on_disable().
    for i in 0..(MAX_CACHE_ENTRIES + 32) {
        set_friend_nickname(&format!("u_{i:05}"), Some("nick"));
    }
    assert!(
        FRIEND_NICKNAMES_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
            <= MAX_CACHE_ENTRIES
    );
    let smyn = ShowMeYourNamePlugin;
    smyn.on_disable(&PluginContext::new(smyn.spec(), &cfg));
    assert!(
        FRIEND_NICKNAMES_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );

    // PRONOUNS_CACHE capped at MAX_CACHE_ENTRIES and cleared in on_disable().
    for i in 0..(MAX_CACHE_ENTRIES + 32) {
        let _ = cache_user_pronouns_in_memory(&format!("p_{i:05}"), "they/them");
    }
    assert!(
        PRONOUNS_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .by_user
            .len()
            <= MAX_CACHE_ENTRIES
    );
    let pr = UserMessagesPronounsPlugin;
    pr.on_disable(&PluginContext::new(pr.spec(), &cfg));
    assert!(
        PRONOUNS_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .by_user
            .is_empty()
    );

    // MUTUAL_GDM_INDEX capped at MAX_CACHE_ENTRIES and cleared in on_disable().
    for i in 0..(MAX_CACHE_ENTRIES + 32) {
        let cid = format!("ch_{i:05}");
        let uid = format!("mu_{i:05}");
        let _ = record_group_dm_channel_in_memory(&cid, Some("Crew"), &[uid.as_str()]);
    }
    {
        let idx = MUTUAL_GDM_INDEX
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(idx.by_user.len() <= MAX_CACHE_ENTRIES);
        assert!(idx.channel_names.len() <= MAX_CACHE_ENTRIES);
        assert!(idx.total_edges() <= MAX_MUTUAL_GDM_TOTAL_EDGES);
    }
    let gdm = MutualGroupDmsPlugin;
    gdm.on_disable(&PluginContext::new(gdm.spec(), &cfg));
    {
        let idx = MUTUAL_GDM_INDEX
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(idx.by_user.is_empty());
        assert!(idx.channel_names.is_empty());
        assert_eq!(idx.total_edges(), 0);
    }

    // Untrusted incoming `is_self` / `friend_nick` must NOT poison global caches.
    set_pronouns_self_user(Some("real_self_id"));
    let mut spoofed_self = json!({
        "author": { "id": "attacker_id", "username": "eve", "is_self": true, "pronouns": "any" }
    });
    let _ = pr.on_incoming_message(&mut spoofed_self, &PluginContext::new(pr.spec(), &cfg));
    assert_eq!(
        PRONOUNS_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .self_user_id
            .as_deref(),
        Some("real_self_id")
    );
    pr.on_disable(&PluginContext::new(pr.spec(), &cfg));

    let mut spoofed_nick = json!({
        "author": { "id": "victim_id", "username": "bob", "friend_nick": "POISONED" }
    });
    let _ = smyn.on_incoming_message(&mut spoofed_nick, &PluginContext::new(smyn.spec(), &cfg));
    assert!(
        FRIEND_NICKNAMES_CACHE
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get("victim_id")
            .is_none()
    );
}
