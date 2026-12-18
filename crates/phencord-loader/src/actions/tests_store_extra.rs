//! Hardening tests for store, REST, ops, and files actions: platform off-switch, plugin job
//! ownership/cancellation on disable, teardown status restoration, and layout-gated fetch.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::plugins::api::actions::{Method, RestError, RestResponse, Status};

use super::files::{validate_attachment_url, validate_download_filename};
use super::rest::MAX_REST_REQUEST_BODY_BYTES;
use super::rest_decode::validate_rest_path;
use super::store_addrs::set_store_addrs_for_tests;
use super::tests_store::StoreActionsTestGuard;
use super::{app, files, jobs, nav, ops, rest, store, tests};

#[test]
fn disabled_platform_rejects_rest_store_ops_and_files() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    g.enable_fetch_intercept();
    tests::set_forced_platform(Some(false));

    assert!(!rest::rest(Method::Get, "/auth/sessions", None, |_| panic!("must not run")));
    assert!(!store::read(|v| v.guild_ids(), |_| panic!("must not run")));
    assert!(!ops::mark_channel_read(123));
    assert!(!ops::mark_guilds_read(&[123]));
    assert!(!ops::set_status(Status::Dnd, None));
    assert!(!ops::restore_status_on_disable(Status::Online));
    assert!(!files::fetch_attachment("https://cdn.discordapp.com/a.png", |_| panic!("must not run")));
    assert_eq!(files::save_to_downloads("ok.txt", b"hi"), None);
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(rest::rest_slot_count_for_tests(), 0);
    assert_eq!(files::fetch_slot_count_for_tests(), 0);
}

#[test]
fn drop_plugin_jobs_cancels_pending_rest_and_fetch_callbacks_for_disabled_plugin() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    g.enable_fetch_intercept();
    tests::set_fake_plugin_active("newGuildSettings", true);
    tests::set_fake_plugin_active("betterSessions", true);

    let fired_disabled = Arc::new(AtomicBool::new(false));
    let fired_alive = Arc::new(AtomicBool::new(false));
    let fd1 = Arc::clone(&fired_disabled);
    let fd2 = Arc::clone(&fired_disabled);
    let fa1 = Arc::clone(&fired_alive);

    jobs::with_plugin_scope("newGuildSettings", || {
        assert!(rest::rest(Method::Patch, "/users/@me/guilds/1/settings", None, move |_| {
            fd1.store(true, Ordering::SeqCst);
        }));
        assert!(files::fetch_attachment(
            "https://cdn.discordapp.com/attachments/1/2/a.png",
            move |_| {
                fd2.store(true, Ordering::SeqCst);
            },
        ));
    });
    jobs::with_plugin_scope("betterSessions", || {
        assert!(rest::rest(Method::Get, "/auth/sessions", None, move |_| {
            fa1.store(true, Ordering::SeqCst);
        }));
    });

    // Spawn all three onto Discord's runtime before disabling `newGuildSettings`.
    g.drain();
    let rest_calls = g.take_rest_calls();
    let fetch_calls = g.take_fetch_calls();
    assert_eq!(rest_calls.len(), 2);
    assert_eq!(fetch_calls.len(), 1);
    assert_eq!(rest::rest_slot_count_for_tests(), 2);
    assert_eq!(files::fetch_slot_count_for_tests(), 1);

    // Disable `newGuildSettings`: its pending slots must be purged immediately while
    // `betterSessions` keeps its slot and receives its response cleanly.
    tests::set_fake_plugin_active("newGuildSettings", false);
    jobs::drop_plugin_jobs("newGuildSettings");
    assert_eq!(rest::rest_slot_count_for_tests(), 1);
    assert_eq!(files::fetch_slot_count_for_tests(), 0);

    for call in rest_calls {
        g.deliver_rest(
            call.slot_id,
            Ok(RestResponse {
                status: 200,
                body: b"{}".to_vec(),
            }),
        );
    }
    files::deliver_fetch_for_tests(fetch_calls[0].1, Ok(("a.png".to_owned(), vec![1])));
    g.drain();

    assert!(!fired_disabled.load(Ordering::SeqCst));
    assert!(fired_alive.load(Ordering::SeqCst));
}

#[test]
fn restore_status_on_disable_survives_drop_plugin_jobs_while_regular_set_status_is_dropped() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    tests::set_fake_plugin_active("autoDndWhilePlaying.discordDesktop", true);

    jobs::with_plugin_scope("autoDndWhilePlaying.discordDesktop", || {
        assert!(ops::set_status(Status::Dnd, None));
        assert!(ops::restore_status_on_disable(Status::Online));
    });

    tests::set_fake_plugin_active("autoDndWhilePlaying.discordDesktop", false);
    jobs::drop_plugin_jobs("autoDndWhilePlaying.discordDesktop");
    g.drain();

    assert_eq!(
        g.take_action_calls(),
        vec![("set_status".to_owned(), "0:255".to_owned())],
        "teardown status restore must run while regular plugin-owned set_status is dropped"
    );
}

#[test]
fn fetch_attachment_fails_closed_when_platform_or_window_layout_is_missing() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_fetch_intercept();

    let mut bad_core = tests::full_fake_addrs();
    bad_core.app_windows_slot_size = Some(24);
    app::set_addrs_for_tests(Some(bad_core));

    assert!(!files::fetch_attachment(
        "https://cdn.discordapp.com/attachments/1/2/a.png",
        |_| panic!("must not run"),
    ));
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(files::fetch_slot_count_for_tests(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_init_stores_addrs_on_arm64_and_fails_closed_on_intel() {
    use phencord_sigscan::ActionSigs;

    let _g = StoreActionsTestGuard::new();
    const { assert!(super::ACTIONS_ENABLED_ON_MACOS) };
    // SAFETY: test-only default sigs; no function pointer is called.
    unsafe { super::init(0, &ActionSigs::default()) };
    #[cfg(target_arch = "aarch64")]
    assert!(store::store_addrs().is_some());
    #[cfg(target_arch = "x86_64")]
    assert!(store::store_addrs().is_none());
}

#[test]
fn rest_path_body_cap_filename_and_attachment_url_security_validation() {
    // REST path validation: accept valid Discord API paths, reject traversal/slashes/whitespace/etc.
    assert!(validate_rest_path("/auth/sessions"));
    assert!(validate_rest_path("/users/@me/guilds/123456/settings"));
    assert!(validate_rest_path("/channels/123/messages?limit=50"));
    for bad_path in [
        "",
        "auth/sessions",
        "/api",
        "/api/v9/auth/sessions",
        "/API/v9/auth/sessions",
        "//evil.com/auth/sessions",
        "/users//settings",
        "/users/../admin",
        "/users/..",
        "/users/a\\b",
        "/users/a b",
        "/users/a\tb",
        "/users/a\rb",
        "/users/a\nb",
        "/users/a#frag",
        "/users/a\x00b",
        "/users/a\x1fb",
        "/users/a\x7fb",
        "/users/\u{00e9}",
    ] {
        assert!(!validate_rest_path(bad_path), "expected reject for path {bad_path:?}");
    }

    // Download filename validation: reject DOS device names, trailing dot/space, Windows forbidden chars.
    assert!(validate_download_filename("photo_1.png"));
    assert!(validate_download_filename("my report (2).pdf"));
    assert!(validate_download_filename("console.log"));
    for bad_name in [
        "",
        ".",
        "..",
        ".hidden",
        "a..b.txt",
        "CON",
        "con",
        "PrN",
        "AUX",
        "nul",
        "COM1",
        "com9",
        "LPT1",
        "lpt9",
        "CON.txt",
        "aux.tar.gz",
        "com3 .txt",
        "file.",
        "file ",
        "a<b.txt",
        "a>b.txt",
        "a:b.txt",
        "a\"b.txt",
        "a/b.txt",
        "a\\b.txt",
        "a|b.txt",
        "a?b.txt",
        "a*b.txt",
        "a\x01b.txt",
        "a\x7fb.txt",
    ] {
        assert!(!validate_download_filename(bad_name), "expected reject for filename {bad_name:?}");
    }

    // Attachment URL validation: Discord CDN/attachment hosts over https:// only.
    for good_url in [
        "https://cdn.discordapp.com/attachments/1/2/a.png",
        "https://media.discordapp.net/attachments/1/2/a.png?ex=1",
        "https://attachments.discordapp.net/attachments/1/2/a.png",
        "https://images-ext-1.discordapp.net/external/abc/https/x.png",
        "https://images-ext-2.discordapp.net/external/abc/https/x.png",
        "https://cdn.discordapp.com:443/attachments/1/2/a.png",
        "https://canary.discord.com/assets/icon.png",
    ] {
        assert!(validate_attachment_url(good_url), "expected accept for URL {good_url:?}");
    }
    for bad_url in [
        "http://cdn.discordapp.com/attachments/1/2/a.png",
        "https://evil.com/attachments/1/2/a.png",
        "https://evil-discordapp.com/a.png",
        "https://cdn.discordapp.com.evil.com/a.png",
        "https://cdn.discordapp.com@evil.com/a.png",
        "https://user@cdn.discordapp.com/a.png",
        "https://cdn.discordapp.com:8443/a.png",
        "https://cdn.discordapp.com:/a.png",
        "https://127.0.0.1/a.png",
        "https://[::1]/a.png",
        "https://169.254.169.254/latest/meta-data",
        "https://localhost/a.png",
        "https://.discordapp.com/a.png",
        "https://cdn..discordapp.com/a.png",
        "https://cdn.discordapp.com/a b.png",
        "https://cdn.discordapp.com/a\nb.png",
    ] {
        assert!(!validate_attachment_url(bad_url), "expected reject for URL {bad_url:?}");
    }

    // REST request body cap (> 1 MiB rejected before registering slot or enqueuing job).
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    let big_str = "x".repeat(MAX_REST_REQUEST_BODY_BYTES + 16);
    assert!(!rest::rest(
        Method::Post,
        "/channels/1/messages",
        Some(serde_json::json!({ "content": big_str })),
        |_| panic!("oversized body must never enqueue"),
    ));
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(rest::rest_slot_count_for_tests(), 0);
}

#[test]
fn dropped_or_unspawned_rest_and_fetch_jobs_clean_slots_and_notify_active_owners() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    g.enable_fetch_intercept();
    tests::set_fake_plugin_active("betterSessions", true);

    // 1. Active plugin whose queued REST & fetch jobs fail to spawn (store addrs cleared before drain)
    //    must clean up slots AND receive Err(Transport) / Err(()) via Drop guards.
    let rest_err = Arc::new(Mutex::new(None::<Result<RestResponse, RestError>>));
    let fetch_err = Arc::new(Mutex::new(None::<Result<(String, Vec<u8>), ()>>));
    let re = Arc::clone(&rest_err);
    let fe = Arc::clone(&fetch_err);
    jobs::with_plugin_scope("betterSessions", || {
        assert!(rest::rest(Method::Get, "/auth/sessions", None, move |r| {
            *re.lock().unwrap() = Some(r);
        }));
        assert!(files::fetch_attachment(
            "https://cdn.discordapp.com/attachments/1/2/a.png",
            move |r| {
                *fe.lock().unwrap() = Some(r);
            },
        ));
    });
    assert_eq!(rest::rest_slot_count_for_tests(), 1);
    assert_eq!(files::fetch_slot_count_for_tests(), 1);

    // Clear store addrs before UI drain so spawn fails -> guards must fire Transport / Err(()).
    set_store_addrs_for_tests(None);
    g.drain();
    assert_eq!(rest::rest_slot_count_for_tests(), 0);
    assert_eq!(files::fetch_slot_count_for_tests(), 0);
    assert_eq!(*rest_err.lock().unwrap(), Some(Err(RestError::Transport)));
    assert_eq!(*fetch_err.lock().unwrap(), Some(Err(())));

    // 2. Skipped jobs (owner became inactive WITHOUT calling drop_plugin_jobs) must still remove
    //    their slots via Drop guard without leaking and without invoking the disabled callback.
    g.set_full_addrs();
    let stale_fired = Arc::new(AtomicBool::new(false));
    let sf1 = Arc::clone(&stale_fired);
    let sf2 = Arc::clone(&stale_fired);
    jobs::with_plugin_scope("betterSessions", || {
        assert!(rest::rest(Method::Get, "/auth/sessions", None, move |_| {
            sf1.store(true, Ordering::SeqCst);
        }));
        assert!(files::fetch_attachment(
            "https://cdn.discordapp.com/attachments/1/2/b.png",
            move |_| {
                sf2.store(true, Ordering::SeqCst);
            },
        ));
    });
    assert_eq!(rest::rest_slot_count_for_tests(), 1);
    assert_eq!(files::fetch_slot_count_for_tests(), 1);

    tests::set_fake_plugin_active("betterSessions", false);
    g.drain();
    assert_eq!(rest::rest_slot_count_for_tests(), 0, "REST slot must not leak when owner inactive");
    assert_eq!(files::fetch_slot_count_for_tests(), 0, "fetch slot must not leak when owner inactive");
    assert!(!stale_fired.load(Ordering::SeqCst));
}

#[test]
fn server_info_open_url_fallback_requires_https_when_actions_disabled() {
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    tests::set_forced_platform(Some(false));

    let valid = "https://cdn.discordapp.com/icons/1/abc.png?size=1024";
    assert!(!nav::open_url(valid), "disabled platform must return false so UI can fall back");
    assert!(nav::validate_open_url(valid));
    assert!(!nav::validate_open_url("javascript:alert(1)"));
    assert!(!nav::validate_open_url("file:///etc/passwd"));
    assert!(!nav::validate_open_url("--flag-injection"));
}
