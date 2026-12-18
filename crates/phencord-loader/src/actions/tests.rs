//! Unit tests for the core Discord actions layer: job scheduling, borrow-flag gating,
//! missing-address fail-closed behavior, URL/guild guards, confirm deduplication, thread affinity,
//! and view-notify coalescing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use crate::plugins::api::actions::{NavigateStatus, ToastKind};

use super::app::{self, ResolvedActions};
use super::{jobs, nav, notice, notify};

/// Serializes tests sharing the global actions queue and test hooks.
pub(crate) static ACTIONS_TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct TestHooks {
    enabled: bool,
    forced_platform: Option<bool>,
    post_result: bool,
    drain_once_on_post: bool,
    post_count: usize,
    backoff_post_count: usize,
    last_backoff_delay: Option<Duration>,
    borrow_flag: Option<i64>,
    intercept_update: bool,
    calls: Vec<(String, String)>,
    visible_channel: Option<Option<u64>>,
    composer_text: Option<Option<String>>,
    plugin_active: HashMap<&'static str, bool>,
}

static HOOKS: LazyLock<Mutex<TestHooks>> = LazyLock::new(|| Mutex::new(TestHooks::default()));

pub(super) fn fake_plugin_active(id: &'static str) -> Option<bool> {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .plugin_active
        .get(id)
        .copied()
}

pub(super) fn forced_platform_supported() -> Option<bool> {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).forced_platform
}

pub(super) fn has_fake_post() -> bool {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).enabled
}

pub(super) fn fake_post() -> Option<bool> {
    let (res, do_drain) = {
        let mut h = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        if !h.enabled {
            return None;
        }
        if h.post_result {
            h.post_count += 1;
        }
        let drain = h.drain_once_on_post && h.post_result;
        if drain {
            h.drain_once_on_post = false;
        }
        (h.post_result, drain)
    };
    if do_drain {
        jobs::on_ui_thread();
    }
    Some(res)
}

pub(super) fn fake_post_after(delay: Duration) -> Option<bool> {
    let mut h = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
    if !h.enabled {
        return None;
    }
    if h.post_result {
        h.backoff_post_count += 1;
        h.last_backoff_delay = Some(delay);
    }
    Some(h.post_result)
}

pub(super) fn fake_borrow_flag() -> Option<i64> {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .borrow_flag
}

pub(super) fn intercept_update_wrapper() -> bool {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .intercept_update
}

pub(super) fn record_action_call(name: &str, arg: &str) -> bool {
    let mut h = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
    if !h.intercept_update {
        return false;
    }
    h.calls.push((name.to_owned(), arg.to_owned()));
    true
}

pub(super) fn fake_visible_channel() -> Option<Option<u64>> {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .visible_channel
}

pub(super) fn fake_composer_text() -> Option<Option<String>> {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .composer_text
        .clone()
}

pub(super) fn full_fake_addrs() -> ResolvedActions {
    ResolvedActions {
        app_borrow_mut: Some(0x1001),
        app_finish_update: Some(0x1002),
        app_guard_drop: Some(0x1003),
        pending_updates_off: Some(0x5e8),
        location: Some(0x1004),
        entity_map_read: Some(0x1005),
        app_notify: Some(0x1006),
        try_global_accounts: Some(0x1007),
        first_account: Some(0x1008),
        shared_client: Some(0x1009),
        account_key: Some(0x100a),
        deep_link: Some(0x100b),
        platform_state: Some(0x100c),
        window_workspace: Some(0x100d),
        entry_window_off: Some(0xe8),
        composer_mention: Some(0x100e),
        workspace_panes_off: Some(0xd28),
        toast: Some(0x100f),
        confirm: Some(0x1010),
        clipboard_new_string: Some(0x1011),
        write_to_clipboard: Some(0x1012),
        task_detach: Some(0x1013),
        open_url: Some(0x1014),
        alloc: Some(0x1015),
        dealloc: Some(0x1016),
        entity_map_off: Some(0x28),
        app_windows_ptr_off: Some(0x108),
        app_windows_len_off: Some(0x110),
        app_windows_slot_size: Some(16),
        app_weak_self_off: Some(0x300),
        app_platform_off: Some(0x308),
        platform_active_window_slot: Some(0xa0),
        platform_state_ptr_off: Some(0x8),
        platform_state_len_off: Some(0x10),
        platform_state_entry_stride: Some(0x138),
        panes_host_list_slot: Some(0x38),
        chat_pane_channel_slot: Some(0x40),
        chat_pane_in_window_slot: Some(0x88),
        chat_pane_insert_slot: Some(0xc8),
        chat_pane_get_text_slot: Some(0x118),
        chat_pane_replace_slot: Some(0x120),
        ..ResolvedActions::default()
    }
}

pub(crate) struct EnvGuard;

impl EnvGuard {
    pub(crate) fn full() -> Self {
        Self::new(Some(full_fake_addrs()), 0x20_0000)
    }

    pub(crate) fn set_visible_channel(&self, ch: Option<u64>) {
        HOOKS.lock().unwrap_or_else(PoisonError::into_inner).visible_channel = Some(ch);
    }

    pub(crate) fn set_plugin_active(&self, id: &'static str, active: bool) {
        set_fake_plugin_active(id, active);
    }

    pub(crate) fn set_composer_text(&self, text: Option<String>) {
        HOOKS.lock().unwrap_or_else(PoisonError::into_inner).composer_text = Some(text);
    }

    pub(crate) fn drain(&self) {
        while jobs::pending_len() > 0 {
            jobs::on_ui_thread();
        }
    }

    pub(crate) fn take_calls(&self) -> Vec<(String, String)> {
        std::mem::take(&mut HOOKS.lock().unwrap_or_else(PoisonError::into_inner).calls)
    }

    fn new(addrs: Option<ResolvedActions>, app_ptr: usize) -> Self {
        jobs::reset_for_tests();
        notice::reset_confirm_slots_for_tests();
        notify::reset_for_tests();
        app::reset_runtime_for_tests();
        app::set_addrs_for_tests(addrs);
        app::set_app_ptr_for_tests(app_ptr);
        let mut h = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        *h = TestHooks {
            enabled: true,
            post_result: true,
            borrow_flag: Some(0),
            intercept_update: true,
            visible_channel: Some(Some(130000000000000003)),
            composer_text: Some(Some("hello draft".to_owned())),
            ..Default::default()
        };
        Self
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        jobs::reset_for_tests();
        notice::reset_confirm_slots_for_tests();
        notify::reset_for_tests();
        app::reset_runtime_for_tests();
        *HOOKS.lock().unwrap_or_else(PoisonError::into_inner) = TestHooks::default();
    }
}

pub(crate) fn pending_jobs_for_tests() -> usize {
    jobs::pending_len()
}

pub(super) fn set_drain_once_on_post(val: bool) {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).drain_once_on_post = val;
}

pub(super) fn set_post_result(val: bool) {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).post_result = val;
}

pub(super) fn post_count() -> usize {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).post_count
}

pub(super) fn backoff_post_count() -> usize {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).backoff_post_count
}

pub(super) fn last_backoff_delay() -> Option<Duration> {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).last_backoff_delay
}

pub(super) fn set_borrow_flag(flag: Option<i64>) {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).borrow_flag = flag;
}

#[allow(dead_code)]
pub(super) fn set_forced_platform(val: Option<bool>) {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).forced_platform = val;
}

#[allow(dead_code)]
pub(super) fn set_intercept_update(val: bool) {
    HOOKS.lock().unwrap_or_else(PoisonError::into_inner).intercept_update = val;
}

#[allow(dead_code)]
pub(super) fn set_fake_plugin_active(id: &'static str, active: bool) {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .plugin_active
        .insert(id, active);
}

#[allow(dead_code)]
pub(super) fn reset_hooks_to_real() {
    *HOOKS.lock().unwrap_or_else(PoisonError::into_inner) = TestHooks::default();
}

pub(super) fn recorded_calls() -> Vec<(String, String)> {
    HOOKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .calls
        .clone()
}

#[test]
fn job_never_runs_while_borrow_flag_is_nonzero_and_is_reposted() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::new(Some(full_fake_addrs()), 0x20_0000);

    HOOKS.lock().unwrap().borrow_flag = Some(-1);
    super::toast("blocked while busy", ToastKind::Success);
    assert_eq!(jobs::pending_len(), 1);
    assert_eq!(post_count(), 1);

    // Three timer ticks while `[App - 8] == -1`: job must NOT run, must NOT spam immediate
    // `WM_APP+0x41A` wakeups (`post_count` stays 1), and schedules one delayed back-off per tick.
    for expected_reposts in 1..=3 {
        jobs::on_ui_thread();
        assert!(recorded_calls().is_empty(), "ran while borrow flag != 0");
        assert_eq!(jobs::pending_len(), 1, "job was dropped while busy");
        assert_eq!(jobs::busy_reposts(), expected_reposts);
        assert_eq!(post_count(), 1, "must not immediate-repost while busy");
        assert_eq!(backoff_post_count(), expected_reposts as usize);
        assert_eq!(last_backoff_delay(), Some(jobs::BUSY_BACKOFF_DELAY));
    }

    // Borrow clears -> next tick drains the job cleanly.
    HOOKS.lock().unwrap().borrow_flag = Some(0);
    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(
        recorded_calls(),
        vec![("toast".to_owned(), "1:blocked while busy".to_owned())]
    );
}

#[test]
fn missing_addresses_make_every_action_a_safe_noop() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::new(None, 0x20_0000);

    let called = Arc::new(AtomicBool::new(false));
    let c1 = called.clone();
    let c2 = called.clone();
    let c3 = called.clone();

    assert!(!super::toast("x", ToastKind::Plain));
    assert!(!super::confirm("x", move |_| c1.store(true, Ordering::SeqCst)));
    assert!(!super::copy_text("x"));
    assert!(!super::open_url("https://example.com"));
    assert_eq!(
        super::navigate("/channels/@me/170000000000000001", |_, _| true),
        NavigateStatus::Unavailable
    );
    assert!(!super::visible_channel(move |_| c2.store(true, Ordering::SeqCst)));
    assert!(!super::composer_insert("x", true));
    assert!(!super::composer_replace("x"));
    assert!(!super::composer_text(move |_| c3.store(true, Ordering::SeqCst)));
    assert!(!super::composer_mention(1, 2));
    assert!(!super::notify_view(0x0001_0000_0001));

    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(notice::pending_confirm_slots(), 0);
    assert!(recorded_calls().is_empty());
    assert!(!called.load(Ordering::SeqCst));

    // Partial scan (missing update wrapper finish_update) must also refuse all actions.
    let mut partial = full_fake_addrs();
    partial.app_finish_update = None;
    app::set_addrs_for_tests(Some(partial));
    assert!(!super::open_url("https://example.com"));
    assert_eq!(
        super::navigate("/channels/@me/170000000000000001", |_, _| true),
        NavigateStatus::Unavailable
    );
    assert!(!super::toast("x", ToastKind::Error));
    assert!(!super::copy_text("x"));
    assert!(!super::notify_view(0x0002_0000_0001));
    assert_eq!(jobs::pending_len(), 0);

    // Shifted/mismatched derived layout (e.g. window slot size != 16) disables pane actions.
    let mut bad_layout = full_fake_addrs();
    bad_layout.app_windows_slot_size = Some(24);
    app::set_addrs_for_tests(Some(bad_layout));
    assert!(!super::visible_channel(|_| {}));
    assert!(!super::composer_insert("nope", true));
    assert!(!super::confirm("nope", |_| {}));
    assert!(super::open_url("https://example.com"));
    jobs::reset_for_tests();

    // Missing specific action address disables only that action.
    let mut no_clip = full_fake_addrs();
    no_clip.write_to_clipboard = None;
    app::set_addrs_for_tests(Some(no_clip));
    assert!(!super::copy_text("should not run"));
    assert_eq!(jobs::pending_len(), 0);
    assert!(super::open_url("https://example.com"));
    assert_eq!(jobs::pending_len(), 1);
}

#[test]
fn open_url_rejects_non_https_and_malformed_urls() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::new(Some(full_fake_addrs()), 0x20_0000);

    for bad in [
        "",
        "http://example.com",
        "HTTP://example.com",
        "HTTPS://example.com",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "discord://-/channels/@me",
        "https://",
        "https:///path",
        "https://.bad.host",
        "https://example.com/a b",
        "https://example.com/\nfoo",
    ] {
        assert!(!nav::validate_open_url(bad), "should reject {bad:?}");
        assert!(!super::open_url(bad), "open_url should reject {bad:?}");
    }
    assert_eq!(jobs::pending_len(), 0);

    assert!(super::open_url("https://discord.com/channels/@me"));
    jobs::on_ui_thread();
    assert_eq!(
        recorded_calls(),
        vec![("open_url".to_owned(), "https://discord.com/channels/@me".to_owned())]
    );
}

#[test]
fn navigate_enforces_strict_route_allow_list_and_refuses_lurker_routes() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::new(Some(full_fake_addrs()), 0x20_0000);
    let known = |g: Option<u64>, c: u64| {
        (g == Some(120000000000000001) && c == 130000000000000003)
            || (g.is_none() && c == 170000000000000001)
    };

    // Every non-allow-listed route, unknown guild/channel, unknown DM, query/fragment, or extra
    // segment must be refused so Discord never triggers lurker PUT or no-access modals.
    for bad in [
        "/events/999999999999999999/123456789012345678",
        "discord://-/events/999999999999999999/123456789012345678",
        "https://discord.com/events/999999999999999999/123456789012345678",
        "/guilds/999999999999999999/notification-settings",
        "/invite/somecode",
        "/oauth2/authorize",
        "/settings/voice",
        "/users/110000000000000001",
        "/channels/@me",
        "/channels/@me/999999999999999999",
        "/channels/@favorites",
        "/channels/@favorites/130000000000000003",
        "/channels/999999999999999999/130000000000000003",
        "/channels/120000000000000001/999999999999999999",
        "/channels/120000000000000001/130000000000000003/140000000000000001",
        "/channels/120000000000000001/130000000000000003?x=1",
        "/channels/120000000000000001/130000000000000003#frag",
        "/channels/0/130000000000000003",
        "/channels/120000000000000001/0",
        "/channels/+120000000000000001/130000000000000003",
        "/channels/not-a-number/130000000000000003",
        "channels/120000000000000001/130000000000000003",
        "http://discord.com/channels/120000000000000001/130000000000000003",
        "/channels/@me/170000000000000001\nfoo",
    ] {
        assert_eq!(
            super::navigate(bad, known),
            NavigateStatus::Refused,
            "should refuse {bad:?}"
        );
    }
    assert_eq!(jobs::pending_len(), 0);

    // Only known guild/channel and known DM routes pass and prepend `discord://-` when relative.
    assert_eq!(
        super::navigate("/channels/120000000000000001/130000000000000003", known),
        NavigateStatus::Queued
    );
    assert_eq!(
        super::navigate("/channels/@me/170000000000000001", known),
        NavigateStatus::Queued
    );
    assert_eq!(
        super::navigate(
            "https://discord.com/channels/120000000000000001/130000000000000003",
            known
        ),
        NavigateStatus::Queued
    );
    jobs::on_ui_thread();
    assert_eq!(
        recorded_calls(),
        vec![
            (
                "navigate".to_owned(),
                "discord://-/channels/120000000000000001/130000000000000003".to_owned()
            ),
            (
                "navigate".to_owned(),
                "discord://-/channels/@me/170000000000000001".to_owned()
            ),
            (
                "navigate".to_owned(),
                "https://discord.com/channels/120000000000000001/130000000000000003".to_owned()
            ),
        ]
    );
}
