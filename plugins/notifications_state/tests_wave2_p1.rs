//! Integration tests for the `keepCurrentChannel` plugin on top of `plugins::api::actions`.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests::{EnvGuard, ACTIONS_TEST_LOCK};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, UiTarget};
use crate::plugins::support::static_plugin_support;
use crate::plugins::PluginSupport;

use super::keep_current_channel::{
    has_awaiting_ready_guard_for_tests, is_guild_seen, keep_current_channel_record,
    keep_current_channel_restore, poll_visible_channel_from_header, record_observed_channel,
    reset_test_guards, seed_channel_map_ready_for_tests, KeepCurrentChannelPlugin,
};
use super::GLOBAL_TEST_LOCK;

const LAB_GUILD: u64 = 120_000_000_000_000_001;
const UNAVAIL_GUILD: u64 = 120_000_000_000_000_002;
const GONE_GUILD: u64 = 999_000_000_000_000_999;
const LAB_GENERAL: u64 = 130_000_000_000_000_002;
const LAB_LINKS: u64 = 130_000_000_000_000_003;
const LAB_MEDIA_DELETED: u64 = 130_000_000_000_000_004;
const LAB_THREAD: u64 = 130_000_000_000_000_005;
const UNAVAIL_CH: u64 = 130_000_000_000_000_021;
const DM_ALICE: u64 = 170_000_000_000_000_001;
const DM_GONE: u64 = 170_000_000_000_000_099;
const ACCT_ME: &str = "110000000000000001";
const ACCT_OTHER: &str = "110000000000000002";

fn sample_ready(user_id: &str) -> serde_json::Value {
    json!({
        "user": { "id": user_id },
        "guilds": [{
            "id": LAB_GUILD.to_string(),
            "channels": [
                { "id": LAB_GENERAL.to_string() },
                { "id": LAB_LINKS.to_string() }
            ],
            "threads": [
                { "id": LAB_THREAD.to_string() }
            ]
        }],
        "private_channels": [{ "id": DM_ALICE.to_string() }]
    })
}

#[test]
fn keep_current_channel_is_native_and_targets_channel_header() {
    assert_eq!(static_plugin_support("keepCurrentChannel"), PluginSupport::Native);
    let plugin = KeepCurrentChannelPlugin;
    let spec = plugin.spec();
    assert!(spec.capabilities.contains(HookCaps::UI));
    assert!(spec.capabilities.contains(HookCaps::GATEWAY));
    assert!(spec.capabilities.contains(HookCaps::LOCAL_STORE));
    assert_eq!(plugin.ui_targets(), &[UiTarget::Id("channel-header")]);
}

#[test]
fn keep_current_channel_restores_ready_channel_thread_dm_and_drops_deleted_or_gone() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _g_lock = GLOBAL_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _a_lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = KeepCurrentChannelPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // 1. Saved guild channel present in READY -> navigates once.
    plugin.on_disable(&ctx);
    reset_test_guards();
    plugin.on_enable(&ctx);
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&LAB_GUILD.to_string()),
        &LAB_LINKS.to_string(),
        10_000,
        None,
    );
    let ready = sample_ready(ACCT_ME);
    plugin.on_gateway_event("READY", &ready, &ctx);
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("navigate".to_owned(), format!("discord://-/channels/{LAB_GUILD}/{LAB_LINKS}"))]
    );
    assert!(is_guild_seen(LAB_GUILD));

    // 2. Saved thread in READY guild -> restores cleanly.
    reset_test_guards();
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&LAB_GUILD.to_string()),
        &LAB_THREAD.to_string(),
        15_000,
        None,
    );
    plugin.on_gateway_event("READY", &ready, &ctx);
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("navigate".to_owned(), format!("discord://-/channels/{LAB_GUILD}/{LAB_THREAD}"))]
    );

    // 3. Deleted channel in a seen guild -> refused and saved location dropped.
    reset_test_guards();
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&LAB_GUILD.to_string()),
        &LAB_MEDIA_DELETED.to_string(),
        20_000,
        None,
    );
    plugin.on_gateway_event("READY", &ready, &ctx);
    env.drain();
    assert!(env.take_calls().is_empty(), "must never navigate to a deleted channel");
    assert!(
        keep_current_channel_restore(Some(ACCT_ME)).is_none(),
        "stale deleted channel must be dropped from saved state"
    );

    // 4. Gone guild absent from READY -> refused and saved location dropped (zero lurker PUT).
    reset_test_guards();
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&GONE_GUILD.to_string()),
        &LAB_LINKS.to_string(),
        25_000,
        None,
    );
    plugin.on_gateway_event("READY", &ready, &ctx);
    env.drain();
    assert!(env.take_calls().is_empty(), "must never navigate to a gone guild");
    assert!(!is_guild_seen(GONE_GUILD));
    assert!(keep_current_channel_restore(Some(ACCT_ME)).is_none());

    // 5. Missing DM absent from READY private_channels -> refused and dropped.
    reset_test_guards();
    keep_current_channel_record(Some(ACCT_ME), None, &DM_GONE.to_string(), 30_000, None);
    plugin.on_gateway_event("READY", &ready, &ctx);
    env.drain();
    assert!(env.take_calls().is_empty(), "must never navigate to a missing DM");
    assert!(keep_current_channel_restore(Some(ACCT_ME)).is_none());

    // 6. Present DM in READY private_channels -> restores /channels/@me/<dm>.
    reset_test_guards();
    keep_current_channel_record(Some(ACCT_ME), None, &DM_ALICE.to_string(), 35_000, None);
    plugin.on_gateway_event("READY", &ready, &ctx);
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("navigate".to_owned(), format!("discord://-/channels/@me/{DM_ALICE}"))]
    );

    plugin.on_disable(&ctx);
}

#[test]
fn keep_current_channel_mid_session_enable_never_saves_unknown_guild_as_dm() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _g_lock = GLOBAL_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _a_lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = KeepCurrentChannelPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    plugin.on_disable(&ctx);
    reset_test_guards();
    plugin.on_enable(&ctx);

    // Mid-session enable before any READY: even if a CHANNEL_CREATE populated an entry in
    // `channel_to_guild`, `channel_map_ready == false` must prevent saving anything until READY,
    // and polling channel-header must skip.
    plugin.on_gateway_event(
        "CHANNEL_CREATE",
        &json!({ "id": UNAVAIL_CH.to_string(), "guild_id": UNAVAIL_GUILD.to_string() }),
        &ctx,
    );
    env.set_visible_channel(Some(UNAVAIL_CH));
    poll_visible_channel_from_header();
    env.drain();
    record_observed_channel(UNAVAIL_CH);
    assert!(
        keep_current_channel_restore(None).is_none(),
        "must not save any channel before READY maps its guild"
    );

    // Even after READY arrives without that guild, an unmapped channel id must still not be saved,
    // and an old corrupt store entry with guild_id=None for a guild channel must NOT navigate @me.
    plugin.on_gateway_event("READY", &sample_ready(ACCT_ME), &ctx);
    env.drain();
    record_observed_channel(UNAVAIL_CH);
    assert!(keep_current_channel_restore(None).is_none());

    reset_test_guards();
    keep_current_channel_record(Some(ACCT_ME), None, &LAB_LINKS.to_string(), 40_000, None);
    plugin.on_gateway_event("READY", &sample_ready(ACCT_ME), &ctx);
    env.drain();
    assert!(
        env.take_calls().is_empty(),
        "must never navigate /channels/@me/<guild channel> when READY mapped it as a guild channel"
    );

    plugin.on_disable(&ctx);
}

#[test]
fn keep_current_channel_restores_once_per_account_and_skips_reidentify() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _g_lock = GLOBAL_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _a_lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = KeepCurrentChannelPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    plugin.on_disable(&ctx);
    reset_test_guards();
    plugin.on_enable(&ctx);
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&LAB_GUILD.to_string()),
        &LAB_LINKS.to_string(),
        10_000,
        None,
    );
    keep_current_channel_record(Some(ACCT_OTHER), None, &DM_ALICE.to_string(), 11_000, None);

    // 1. Initial READY restores once.
    plugin.on_gateway_event("READY", &sample_ready(ACCT_ME), &ctx);
    env.drain();
    assert_eq!(env.take_calls().len(), 1);

    // 2. Two op-9 re-identifies for the same account must NOT navigate again.
    plugin.on_gateway_event("READY", &sample_ready(ACCT_ME), &ctx);
    plugin.on_gateway_event("READY", &sample_ready(ACCT_ME), &ctx);
    env.drain();
    assert!(env.take_calls().is_empty(), "re-identify for same user must not re-navigate");

    // 3. Account switch (different READY user.id) DOES restore that account's saved channel.
    plugin.on_gateway_event("READY", &sample_ready(ACCT_OTHER), &ctx);
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("navigate".to_owned(), format!("discord://-/channels/@me/{DM_ALICE}"))]
    );

    // 4. Subsequent re-identify on the switched account skips restore again.
    plugin.on_gateway_event("READY", &sample_ready(ACCT_OTHER), &ctx);
    env.drain();
    assert!(env.take_calls().is_empty());

    plugin.on_disable(&ctx);
}

#[test]
fn keep_current_channel_defers_unavailable_guild_until_guild_create_and_checks_channel() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _g_lock = GLOBAL_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _a_lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = KeepCurrentChannelPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let ready_unavail = json!({
        "user": { "id": ACCT_ME },
        "guilds": [
            { "id": LAB_GUILD.to_string(), "channels": [{ "id": LAB_LINKS.to_string() }] },
            { "id": UNAVAIL_GUILD.to_string(), "unavailable": true }
        ],
        "private_channels": []
    });

    // 1. Saved channel in an unavailable guild -> NOT seen yet, deferred until
    //    GUILD_CREATE arrives with that channel.
    plugin.on_disable(&ctx);
    reset_test_guards();
    plugin.on_enable(&ctx);
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&UNAVAIL_GUILD.to_string()),
        &UNAVAIL_CH.to_string(),
        10_000,
        None,
    );
    plugin.on_gateway_event("READY", &ready_unavail, &ctx);
    env.drain();
    assert!(!is_guild_seen(UNAVAIL_GUILD), "unavailable guild must not count as seen");
    assert!(env.take_calls().is_empty(), "must wait for GUILD_CREATE before navigating");

    plugin.on_gateway_event(
        "GUILD_CREATE",
        &json!({ "id": UNAVAIL_GUILD.to_string(), "channels": [{ "id": UNAVAIL_CH.to_string() }] }),
        &ctx,
    );
    env.drain();
    assert!(is_guild_seen(UNAVAIL_GUILD));
    assert_eq!(
        env.take_calls(),
        vec![("navigate".to_owned(), format!("discord://-/channels/{UNAVAIL_GUILD}/{UNAVAIL_CH}"))]
    );

    // 2. GUILD_CREATE arrives WITHOUT the saved channel -> refused and dropped.
    reset_test_guards();
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&UNAVAIL_GUILD.to_string()),
        &LAB_MEDIA_DELETED.to_string(),
        20_000,
        None,
    );
    plugin.on_gateway_event("READY", &ready_unavail, &ctx);
    env.drain();
    assert!(env.take_calls().is_empty());
    plugin.on_gateway_event(
        "GUILD_CREATE",
        &json!({ "id": UNAVAIL_GUILD.to_string(), "channels": [{ "id": UNAVAIL_CH.to_string() }] }),
        &ctx,
    );
    env.drain();
    assert!(
        env.take_calls().is_empty(),
        "GUILD_CREATE missing the saved channel must refuse navigation"
    );
    assert!(keep_current_channel_restore(Some(ACCT_ME)).is_none());

    plugin.on_disable(&ctx);
}

#[test]
fn keep_current_channel_guards_startup_restore_window_and_debounces_header_poll() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _g_lock = GLOBAL_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _a_lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let env = EnvGuard::full();
    let plugin = KeepCurrentChannelPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Persist a saved location in store, then enable before READY (arms awaiting_ready_since_ms).
    plugin.on_disable(&ctx);
    reset_test_guards();
    crate::plugins::api::clear_current_user_id_for_tests();
    let saved_ctx = PluginContext::new(plugin.spec(), &cfg);
    keep_current_channel_record(
        Some(ACCT_ME),
        Some(&LAB_GUILD.to_string()),
        &LAB_LINKS.to_string(),
        10_000,
        Some(&saved_ctx),
    );
    plugin.on_enable(&ctx);
    assert!(
        has_awaiting_ready_guard_for_tests(),
        "on_enable with saved state before READY must arm awaiting_ready guard"
    );

    // Pre-READY observation of default channel must NOT clobber LAB_LINKS even if channel map
    // already knows LAB_GENERAL.
    seed_channel_map_ready_for_tests(LAB_GENERAL, Some(LAB_GUILD));
    record_observed_channel(LAB_GENERAL);
    assert_eq!(
        keep_current_channel_restore(None).unwrap().channel_id,
        LAB_LINKS.to_string(),
        "awaiting_ready_since_ms must protect last_location before READY"
    );

    // READY queues restore to LAB_LINKS and arms restore_guard; an immediate stale observation
    // of LAB_GENERAL must NOT overwrite LAB_LINKS while restore_guard is active.
    plugin.on_gateway_event("READY", &sample_ready(ACCT_ME), &ctx);
    env.drain();
    assert_eq!(env.take_calls().len(), 1);
    record_observed_channel(LAB_GENERAL);
    assert_eq!(
        keep_current_channel_restore(None).unwrap().channel_id,
        LAB_LINKS.to_string(),
        "restore_guard must protect target channel while deep link switches panes"
    );

    // Observing the target clears restore_guard, then observing DM_ALICE updates saved location.
    record_observed_channel(LAB_LINKS);
    env.set_visible_channel(Some(DM_ALICE));
    poll_visible_channel_from_header();
    // Second immediate poll within HEADER_POLL_DEBOUNCE_MS must be debounced.
    poll_visible_channel_from_header();
    assert_eq!(
        crate::actions::tests::pending_jobs_for_tests(),
        1,
        "header poll must debounce rapid channel-header relayouts"
    );
    env.drain();
    let dm_saved = keep_current_channel_restore(None).expect("recorded DM");
    assert_eq!(dm_saved.channel_id, DM_ALICE.to_string());
    assert_eq!(dm_saved.guild_id, None);

    // Permanent GUILD_DELETE removes guild; unavailable keeps it.
    plugin.on_gateway_event(
        "GUILD_DELETE",
        &json!({ "id": LAB_GUILD.to_string(), "unavailable": true }),
        &ctx,
    );
    assert!(is_guild_seen(LAB_GUILD));
    plugin.on_gateway_event("GUILD_DELETE", &json!({ "id": LAB_GUILD.to_string() }), &ctx);
    assert!(!is_guild_seen(LAB_GUILD));

    plugin.on_disable(&ctx);
}
