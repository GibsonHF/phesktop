//! Integration tests for `newGuildSettings` and `betterSessions` on top of `plugins::api::actions`.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests_store::StoreActionsTestGuard;
use crate::plugins::api::actions::{Method, RestResponse};
use crate::plugins::api::PluginContext;
use crate::plugins::availability::TargetPlatform;
use crate::plugins::tests_lifecycle::{base_config_matching_boot_fakenitro, TestEnvGuard};

use super::better_sessions::{
    better_sessions_poll_in_flight_for_tests, better_sessions_reset_for_tests,
};
use super::tests_a::{find_plugin, GLOBAL_TEST_LOCK};
use super::*;

#[test]
fn new_guild_settings_patches_only_new_joins_and_treats_ready_unavailable_as_seen() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("newGuildSettings", "guild", json!(true));
    cfg.set_plugin_setting("newGuildSettings", "messages", json!("2"));
    cfg.set_plugin_setting("newGuildSettings", "everyone", json!(true));
    cfg.set_plugin_setting("newGuildSettings", "role", json!(false));

    let plugin = find_plugin("newGuildSettings");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);

    // READY lists guild 100 (full) and guild 200 (unavailable: true). Both count as seen.
    plugin.on_gateway_event(
        "READY",
        &json!({
            "guilds": [
                { "id": "100", "properties": { "name": "Existing" } },
                { "id": "200", "unavailable": true }
            ]
        }),
        &ctx,
    );

    // Deferred GUILD_CREATE for both READY guilds must NOT send any PATCH.
    plugin.on_gateway_event("GUILD_CREATE", &json!({ "id": "100" }), &ctx);
    plugin.on_gateway_event("GUILD_CREATE", &json!({ "id": "200" }), &ctx);
    g.drain();
    assert!(g.take_rest_calls().is_empty(), "READY guilds must never be patched");

    // Genuine newly joined guild 300 MUST send exactly one PATCH /users/@me/guilds/300/settings.
    plugin.on_gateway_event(
        "GUILD_CREATE",
        &json!({ "id": "300", "properties": { "name": "Brand New" } }),
        &ctx,
    );
    g.drain();
    let calls = g.take_rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, Method::Patch);
    assert_eq!(calls[0].path, "/users/@me/guilds/300/settings");
    let body: serde_json::Value = serde_json::from_str(calls[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(body["muted"], json!(true));
    assert_eq!(body["message_notifications"], json!(2));
    assert_eq!(body["suppress_everyone"], json!(true));
    assert_eq!(body["suppress_roles"], json!(false));

    // Temporary outage (GUILD_DELETE with unavailable: true) followed by GUILD_CREATE must NOT re-patch.
    plugin.on_gateway_event("GUILD_DELETE", &json!({ "id": "300", "unavailable": true }), &ctx);
    plugin.on_gateway_event("GUILD_CREATE", &json!({ "id": "300" }), &ctx);
    g.drain();
    assert!(g.take_rest_calls().is_empty());

    // Real leave (no unavailable flag) followed by re-join MUST patch again.
    plugin.on_gateway_event("GUILD_DELETE", &json!({ "id": "300" }), &ctx);
    plugin.on_gateway_event("GUILD_CREATE", &json!({ "id": "300" }), &ctx);
    g.drain();
    assert_eq!(g.take_rest_calls().len(), 1);

    // Disabled plugin sends nothing.
    plugin.on_disable(&ctx);
    plugin.on_gateway_event("GUILD_CREATE", &json!({ "id": "400" }), &ctx);
    g.drain();
    assert!(g.take_rest_calls().is_empty());
}

#[test]
fn better_sessions_enforces_5_minute_floor_ignores_own_and_all_and_toasts_only_new() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    better_sessions_reset_for_tests();

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("betterSessions", "backgroundCheck", json!(true));
    // Deliberately ask for 1 minute -> must be clamped to 5 minutes.
    cfg.set_plugin_setting("betterSessions", "checkInterval", json!(1));

    let plugin = find_plugin("betterSessions");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    assert_eq!(better_sessions_policy().check_interval_ms(), BETTER_SESSIONS_MIN_POLL_MS);

    // Cold-start `on_enable` before `READY` must NOT poll before `own_session_ids` is populated.
    g.drain();
    assert!(
        g.take_rest_calls().is_empty(),
        "cold-start enable must wait for READY before polling /auth/sessions"
    );

    // READY identifies our own session hash and gateway session id and triggers the initial poll.
    plugin.on_gateway_event(
        "READY",
        &json!({
            "auth_session_id_hash": "own-hash-1",
            "session_id": "own-gw-1"
        }),
        &ctx,
    );
    g.drain();
    let initial_calls = g.take_rest_calls();
    assert_eq!(initial_calls.len(), 1);
    assert_eq!(initial_calls[0].method, Method::Get);
    assert_eq!(initial_calls[0].path, "/auth/sessions");

    // Baseline response contains own session and one pre-existing phone session -> 0 toasts.
    let baseline = json!({
        "user_sessions": [
            { "id_hash": "own-hash-1", "client_info": { "os": "Windows", "platform": "Discord Client", "location": "Lab" } },
            { "id_hash": "phone-1", "client_info": { "os": "iOS", "platform": "Discord Mobile", "location": "Berlin" } }
        ]
    });
    g.deliver_rest(
        initial_calls[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: serde_json::to_vec(&baseline).unwrap(),
        }),
    );
    g.drain();
    assert!(g.take_action_calls().is_empty(), "baseline must not emit a toast");

    // Polling faster than 5 minutes after startup MUST be blocked.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert!(
        !better_sessions_poll_if_due(now + BETTER_SESSIONS_MIN_POLL_MS - 5_000),
        "must never poll faster than every 5 minutes"
    );
    g.drain();
    assert!(g.take_rest_calls().is_empty());

    // After >= 5 minutes, next poll runs. Response includes own session, "all", phone-1, and new web-2.
    let t_next = now + BETTER_SESSIONS_MIN_POLL_MS + 60_000;
    assert!(better_sessions_poll_if_due(t_next));
    g.drain();
    let poll2 = g.take_rest_calls();
    assert_eq!(poll2.len(), 1);
    assert_eq!(poll2[0].path, "/auth/sessions");

    let second_body = json!({
        "user_sessions": [
            { "id_hash": "own-hash-1", "client_info": { "os": "Windows", "platform": "Discord Client", "location": "Lab" } },
            { "id_hash": "own-gw-1", "client_info": { "os": "Windows", "platform": "Discord Client", "location": "Lab" } },
            { "id_hash": "all", "client_info": { "os": "All", "platform": "All", "location": "" } },
            { "id_hash": "phone-1", "client_info": { "os": "iOS", "platform": "Discord Mobile", "location": "Berlin" } },
            { "id_hash": "web-2", "client_info": { "os": "Linux", "platform": "Chrome", "location": "Paris" } }
        ]
    });
    g.deliver_rest(
        poll2[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: serde_json::to_vec(&second_body).unwrap(),
        }),
    );
    g.drain();
    let toasts: Vec<_> = g
        .take_action_calls()
        .into_iter()
        .filter(|(k, _)| k == "toast")
        .collect();
    assert_eq!(toasts.len(), 1, "expected exactly 1 toast for web-2, got {toasts:?}");
    assert!(toasts[0].1.contains("Chrome (Linux) - Paris"), "got {:?}", toasts[0]);

    // Another poll 5+ minutes later with identical sessions must emit ZERO toasts.
    let t_third = t_next + BETTER_SESSIONS_MIN_POLL_MS + 60_000;
    assert!(better_sessions_poll_if_due(t_third));
    g.drain();
    let poll3 = g.take_rest_calls();
    assert_eq!(poll3.len(), 1);
    g.deliver_rest(
        poll3[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: serde_json::to_vec(&second_body).unwrap(),
        }),
    );
    g.drain();
    assert!(g.take_action_calls().is_empty());

    // Disabling stops polling completely.
    plugin.on_disable(&ctx);
    assert!(!better_sessions_poll_if_due(t_third + BETTER_SESSIONS_MIN_POLL_MS * 2));
}

#[test]
fn better_sessions_resets_in_flight_when_rest_enqueue_fails() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    // Store/REST addresses intentionally left uninitialized so `actions::rest` returns `false`.
    g.enable_rest_intercept();
    better_sessions_reset_for_tests();

    let cfg = PhencordConfig::default();
    let plugin = find_plugin("betterSessions");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    // READY attempts a poll while store/REST addrs are missing -> enqueue fails synchronously.
    plugin.on_gateway_event("READY", &json!({ "auth_session_id_hash": "own-1" }), &ctx);
    assert!(g.take_rest_calls().is_empty());
    assert!(!better_sessions_poll_in_flight_for_tests());

    // Once REST addresses appear, the plugin must NOT be wedged in `poll_in_flight == true`.
    g.set_full_addrs();
    assert!(better_sessions_poll_if_due(1_000_000));
    assert!(better_sessions_poll_in_flight_for_tests());

    // Even if store addrs vanish AFTER enqueue (so UI-thread spawn fails), `RestSlotGuard` must
    // remove the slot and deliver `Err(Transport)` so `poll_in_flight` is cleared.
    crate::actions::clear_store_addrs_for_tests();
    g.drain();
    assert!(!better_sessions_poll_in_flight_for_tests());
    assert_eq!(crate::actions::rest_slot_count_for_tests(), 0);

    // Subsequent poll succeeds cleanly once addrs are back and default 20m interval has elapsed.
    g.set_full_addrs();
    assert!(better_sessions_poll_if_due(1_000_000 + 25 * 60_000));
    g.drain();
    assert_eq!(g.take_rest_calls().len(), 1);
    plugin.on_disable(&ctx);
}

#[test]
fn hot_reload_disable_then_reenable_runs_on_enable_with_owner_active_and_executes_poll() {
    let _env = TestEnvGuard::acquire();
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    better_sessions_reset_for_tests();

    let report = crate::plugins::tests_availability::sample_scan_report_full();
    crate::plugins::availability::set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    crate::plugins::set_runtime_scan(&report);

    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.plugins.insert("betterSessions".to_owned(), true);
    crate::plugins::apply_config(&cfg);
    assert!(crate::plugins::is_active("betterSessions"));

    // Cold-start before READY: 0 polls.
    g.drain();
    assert!(g.take_rest_calls().is_empty());

    // READY populates `own_session_ids` and fires the first poll.
    crate::plugins::dispatch_gateway_event("READY", &json!({ "auth_session_id_hash": "own-live" }));
    g.drain();
    let first = g.take_rest_calls();
    assert_eq!(first.len(), 1);
    g.deliver_rest(first[0].slot_id, Ok(RestResponse { status: 200, body: b"{\"user_sessions\":[]}".to_vec() }));
    g.drain();
    assert!(!better_sessions_poll_in_flight_for_tests());

    // Hot-reload disable -> re-enable: arm inline UI drain during `post_wakeup` so the queued job
    // drains *inside* `on_enable` before `apply_config` finishes, reproducing the real hot-reload
    // race. Because `STATE.active` is published before `on_enable`, the job runs instead of dropping.
    cfg.plugins.insert("betterSessions".to_owned(), false);
    crate::plugins::apply_config(&cfg);
    assert!(!crate::plugins::is_active("betterSessions"));

    g.arm_inline_drain_on_next_post();
    cfg.plugins.insert("betterSessions".to_owned(), true);
    crate::plugins::apply_config(&cfg);
    assert!(crate::plugins::is_active("betterSessions"));
    let hot = g.take_rest_calls();
    assert_eq!(hot.len(), 1, "hot-reload on_enable poll must run even when drained before apply_config returns");
    g.deliver_rest(hot[0].slot_id, Ok(RestResponse { status: 200, body: b"{\"user_sessions\":[]}".to_vec() }));
    g.drain();
    assert!(!better_sessions_poll_in_flight_for_tests());

    cfg.plugins.insert("betterSessions".to_owned(), false);
    crate::plugins::apply_config(&cfg);
}

#[test]
fn lifecycle_activates_rest_pilots_on_windows_x64_only() {
    let _env = TestEnvGuard::acquire();
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    better_sessions_reset_for_tests();

    let report = crate::plugins::tests_availability::sample_scan_report_full();
    let mut cfg = base_config_matching_boot_fakenitro();
    cfg.plugins.insert("newGuildSettings".to_owned(), true);
    cfg.plugins.insert("betterSessions".to_owned(), true);

    // On Linux arm64, neither REST pilot activates.
    crate::plugins::availability::set_platform_for_tests(Some(TargetPlatform::LINUX_ARM64));
    crate::plugins::set_runtime_scan(&report);
    crate::plugins::apply_config(&cfg);
    assert!(!crate::plugins::is_active("newGuildSettings"));
    assert!(!crate::plugins::is_active("betterSessions"));

    // On Windows x64 with full scan, both activate cleanly.
    crate::plugins::availability::set_platform_for_tests(Some(TargetPlatform::WINDOWS_X64));
    crate::plugins::set_runtime_scan(&report);
    crate::plugins::apply_config(&cfg);
    assert!(crate::plugins::is_active("newGuildSettings"));
    assert!(crate::plugins::is_active("betterSessions"));

    // Cleanly stop betterSessions poller before guard drops.
    cfg.plugins.insert("betterSessions".to_owned(), false);
    cfg.plugins.insert("newGuildSettings".to_owned(), false);
    crate::plugins::apply_config(&cfg);
}
