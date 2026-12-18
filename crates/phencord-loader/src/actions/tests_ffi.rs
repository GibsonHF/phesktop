//! Tests for lost-wakeup recovery, busy-borrow back-off, per-frame watchdog, queue ownership,
//! rate-limited queue-full reporting, and confirm trampoline cleanup.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::plugins::api::actions::{NavigateStatus, ToastKind};

use super::addrs;
use super::app;
use super::jobs;
use super::notice;
use super::tests::{
    backoff_post_count, last_backoff_delay, post_count, recorded_calls, reset_hooks_to_real,
    set_borrow_flag, set_fake_plugin_active, set_forced_platform, set_post_result, EnvGuard,
    ACTIONS_TEST_LOCK,
};

#[test]
fn probe_lost_wakeup_is_reposted_after_window_change() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    // Job posted to window A: PostMessageW succeeded (post_count == 1), SCHEDULED is true.
    super::toast("queued before window switch", ToastKind::Plain);
    assert_eq!(post_count(), 1);
    assert_eq!(jobs::pending_len(), 1);

    // Window A loses our subclass or is destroyed BEFORE WM_APP+0x41A is dispatched; window B
    // attaches and notifies `on_host_window_changed`. The lost wakeup must be re-posted.
    jobs::on_host_window_changed();
    assert_eq!(
        post_count(),
        2,
        "lost wakeup on old window must be re-posted when host window changes"
    );

    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(
        recorded_calls(),
        vec![("toast".to_owned(), "0:queued before window switch".to_owned())]
    );
}

#[test]
fn record_app_ptr_watchdog_recovers_silently_dropped_wakeup() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    super::toast("silently dropped msg", ToastKind::Plain);
    assert_eq!(post_count(), 1);

    // First N-1 frames wait without spamming posts; frame N triggers watchdog re-post.
    for _ in 1..jobs::WATCHDOG_STALL_FRAMES {
        app::record_app_ptr(0x20_0000 as *const std::ffi::c_void, "test");
        assert_eq!(post_count(), 1);
    }
    app::record_app_ptr(0x20_0000 as *const std::ffi::c_void, "test");
    assert_eq!(
        post_count(),
        2,
        "per-frame watchdog must re-post when queue stays scheduled across stall frames"
    );

    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 0);
}

#[test]
fn held_borrow_produces_at_most_one_wakeup_per_timer_tick_even_under_burst_enqueues() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    set_borrow_flag(Some(-1));
    super::toast("first", ToastKind::Plain);
    assert_eq!(post_count(), 1);
    assert_eq!(backoff_post_count(), 0);

    // First UI tick sees `[App - 8] != 0` and arms ONE 16 ms back-off timer.
    jobs::on_ui_thread();
    assert_eq!(post_count(), 1);
    assert_eq!(backoff_post_count(), 1);
    assert_eq!(last_backoff_delay(), Some(jobs::BUSY_BACKOFF_DELAY));

    // Additional enqueues and frame ticks while the back-off timer is armed must NOT spam
    // immediate wakeups or arm extra timers.
    for i in 0..20 {
        super::toast(&format!("burst {i}"), ToastKind::Plain);
        app::record_app_ptr(0x20_0000 as *const std::ffi::c_void, "test");
    }
    assert_eq!(post_count(), 1, "no immediate posts while back-off timer is armed");
    assert_eq!(backoff_post_count(), 1, "at most one back-off timer armed per tick");
    assert_eq!(jobs::pending_len(), 21);

    // Borrow clears -> timer tick drains all 21 jobs.
    set_borrow_flag(Some(0));
    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(recorded_calls().len(), 21);
}

#[test]
fn callbacks_run_on_ui_thread_outside_discord_callback_and_confirm_deduplicates() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    let ui_tid = thread::current().id();
    let seen_ch = Arc::new(Mutex::new(None));
    let seen_txt = Arc::new(Mutex::new(None));
    let confirm_answers = Arc::new(Mutex::new(Vec::new()));
    let cb_tids = Arc::new(Mutex::new(Vec::new()));
    let cb_borrow_flag = Arc::new(AtomicI64::new(-99));

    let (ch_out, txt_out, cf_out, tids, bf) = (
        seen_ch.clone(),
        seen_txt.clone(),
        confirm_answers.clone(),
        cb_tids.clone(),
        cb_borrow_flag.clone(),
    );

    let worker_tid = thread::spawn(move || {
        let my_tid = thread::current().id();
        let t1 = tids.clone();
        super::visible_channel(move |ch| {
            t1.lock().unwrap().push(thread::current().id());
            *ch_out.lock().unwrap() = Some(ch);
        });
        let t2 = tids.clone();
        super::composer_text(move |txt| {
            t2.lock().unwrap().push(thread::current().id());
            *txt_out.lock().unwrap() = Some(txt);
        });
        let t3 = tids.clone();
        super::confirm("Proceed?", move |ans| {
            t3.lock().unwrap().push(thread::current().id());
            bf.store(app::borrow_flag(0x20_0000), Ordering::SeqCst);
            cf_out.lock().unwrap().push(ans);
        });
        my_tid
    })
    .join()
    .unwrap();

    assert_ne!(worker_tid, ui_tid);
    assert!(cb_tids.lock().unwrap().is_empty());

    jobs::on_ui_thread();
    assert_eq!(*seen_ch.lock().unwrap(), Some(Some(130000000000000003)));
    assert_eq!(*seen_txt.lock().unwrap(), Some(Some("hello draft".to_owned())));
    assert!(confirm_answers.lock().unwrap().is_empty());

    let slot_id: u64 = recorded_calls()
        .iter()
        .find(|(k, _)| k == "confirm")
        .unwrap()
        .1
        .split(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();

    set_borrow_flag(Some(-1));
    notice::deliver_confirm_answer(slot_id, true);
    notice::deliver_confirm_answer(slot_id, false);
    assert_eq!(jobs::pending_len(), 1, "confirm trailing 0 must not enqueue a second job");
    assert!(confirm_answers.lock().unwrap().is_empty());
    jobs::on_ui_thread();
    assert!(confirm_answers.lock().unwrap().is_empty());

    set_borrow_flag(Some(0));
    jobs::on_ui_thread();
    assert_eq!(*confirm_answers.lock().unwrap(), vec![true]);
    assert_eq!(cb_borrow_flag.load(Ordering::SeqCst), 0);
    assert_eq!(*cb_tids.lock().unwrap(), vec![ui_tid, ui_tid, ui_tid]);
}

#[test]
fn notify_view_coalesces_duplicates_and_ignores_zero() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    super::notify_view(0);
    assert_eq!(jobs::pending_len(), 0);

    let view_a = (530u64 << 32) | 1u64;
    let view_b = (156u64 << 32) | 3u64;
    super::notify_view(view_a);
    super::notify_view(view_a);
    super::notify_view(view_b);
    super::notify_view(view_a);
    assert_eq!(jobs::pending_len(), 1, "multiple notify_view calls coalesce into one job");

    jobs::on_ui_thread();
    assert_eq!(
        recorded_calls(),
        vec![
            ("notify_view".to_owned(), "1:530".to_owned()),
            ("notify_view".to_owned(), "3:156".to_owned()),
        ]
    );
}

#[test]
fn reposted_and_batched_jobs_are_never_lost_across_window_and_app_startup() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();
    app::set_app_ptr_for_tests(0);

    // 1. Enqueue while window post fails (`HWND` not yet attached) and `APP_PTR == 0`.
    set_post_result(false);
    assert!(super::copy_text("early-job"));
    assert_eq!(jobs::pending_len(), 1);
    assert_eq!(post_count(), 0);

    // Window attaches -> `on_host_window_changed` retries wakeup; `APP_PTR` is still 0 so job stays queued.
    set_post_result(true);
    jobs::on_host_window_changed();
    assert_eq!(post_count(), 1);
    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 1, "must wait for APP_PTR without dropping");

    // `record_app_ptr` records `&App` -> kicks queued job automatically.
    super::record_app_ptr(0x20_0000 as *const std::ffi::c_void, "test");
    assert_eq!(post_count(), 2);
    jobs::on_ui_thread();
    assert_eq!(jobs::pending_len(), 0);
    assert_eq!(recorded_calls(), vec![("copy_text".to_owned(), "early-job".to_owned())]);

    // 2. Burst of 150 jobs (> MAX_JOBS_PER_TICK=64) across multiple threads -> zero dropped.
    let done = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..5 {
        let d = done.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..30 {
                let d2 = d.clone();
                assert!(jobs::enqueue(Box::new(move || {
                    d2.fetch_add(1, Ordering::SeqCst);
                })));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(jobs::pending_len(), 150);

    let mut ticks = 0;
    while jobs::pending_len() > 0 && ticks < 10 {
        jobs::on_ui_thread();
        ticks += 1;
    }
    assert_eq!(done.load(Ordering::SeqCst), 150);
    assert_eq!(jobs::pending_len(), 0);
    assert!(ticks >= 3, "expected chunked drain across >=3 ticks, got {ticks}");
}

#[test]
fn probe_unsupported_platform_and_macos_arch_gate() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    // Forced unsupported platform (simulating Linux, Intel Mac, or Windows arm64).
    set_forced_platform(Some(false));
    assert!(!jobs::enqueue(Box::new(|| panic!("must never run"))));
    assert!(!super::toast("x", ToastKind::Plain));
    assert!(!super::open_url("https://example.com"));
    assert_eq!(
        super::navigate("/channels/@me/170000000000000001", |_, _| true),
        NavigateStatus::Unavailable
    );
    assert_eq!(jobs::pending_len(), 0);

    // On macOS arm64, `ACTIONS_ENABLED_ON_MACOS == true` enables actions; Intel Mac stays off.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        const { assert!(addrs::ACTIONS_ENABLED_ON_MACOS) };
        reset_hooks_to_real();
        assert!(app::platform_actions_enabled());
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        const { assert!(addrs::ACTIONS_ENABLED_ON_MACOS) };
        reset_hooks_to_real();
        assert!(!app::platform_actions_enabled());
    }
    let _ = (addrs::ACTIONS_ENABLED_ON_MACOS, reset_hooks_to_real);
}

#[test]
fn probe_queue_cap_rate_limits_and_reports_queue_full() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    // Fill queue to exact MAX_QUEUE_LEN.
    for _ in 0..jobs::MAX_QUEUE_LEN {
        assert!(jobs::enqueue(Box::new(|| {})));
    }
    assert_eq!(jobs::pending_len(), jobs::MAX_QUEUE_LEN);

    // Overflow by 250 calls: navigate reports QueueFull (distinct from Refused), callbacks return
    // false, and queue-full warnings are rate-limited.
    for _ in 0..248 {
        assert!(!super::toast("overflow", ToastKind::Plain));
    }
    let cb_ran = Arc::new(AtomicBool::new(false));
    let cb2 = cb_ran.clone();
    assert!(!super::visible_channel(move |_| cb2.store(true, Ordering::SeqCst)));
    assert_eq!(
        super::navigate("/channels/@me/170000000000000001", |_, _| true),
        NavigateStatus::QueueFull
    );
    assert_eq!(jobs::pending_len(), jobs::MAX_QUEUE_LEN);
    assert_eq!(jobs::queue_dropped_count(), 250);
    assert!(
        jobs::queue_full_log_count() <= 4,
        "queue-full logging must be rate-limited, got {} logs for 250 drops",
        jobs::queue_full_log_count()
    );
    assert!(!cb_ran.load(Ordering::SeqCst));
}

#[test]
fn probe_plugin_disable_drops_queued_jobs_confirm_slots_and_views() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    set_fake_plugin_active("viewRaw", true);
    set_fake_plugin_active("otherPlugin", true);

    let vr_cb_ran = Arc::new(AtomicBool::new(false));
    let vr_cf_ran = Arc::new(AtomicBool::new(false));
    let other_ran = Arc::new(AtomicBool::new(false));
    let (v1, v2, o1) = (vr_cb_ran.clone(), vr_cf_ran.clone(), other_ran.clone());

    jobs::with_plugin_scope("viewRaw", || {
        assert!(super::toast("vr toast", ToastKind::Plain));
        assert!(super::visible_channel(move |_| v1.store(true, Ordering::SeqCst)));
        assert!(super::confirm("vr confirm", move |_| v2.store(true, Ordering::SeqCst)));
        assert!(super::notify_view(0x0001_0000_0001));
    });
    jobs::with_plugin_scope("otherPlugin", || {
        assert!(super::visible_channel(move |_| o1.store(true, Ordering::SeqCst)));
    });
    assert_eq!(notice::pending_confirm_slots(), 1);

    // Disabling "viewRaw" immediately purges its queued jobs, confirm slots, and pending views.
    set_fake_plugin_active("viewRaw", false);
    jobs::drop_plugin_jobs("viewRaw");
    assert_eq!(notice::pending_confirm_slots(), 0);

    // Even if a job was already queued when its owner became inactive without drop_plugin_jobs,
    // `on_ui_thread` skips it cleanly when its owner is inactive.
    let late_ran = Arc::new(AtomicBool::new(false));
    let l1 = late_ran.clone();
    jobs::with_plugin_scope("viewRaw", || {
        assert!(jobs::enqueue(Box::new(move || l1.store(true, Ordering::SeqCst))));
    });

    while jobs::pending_len() > 0 {
        jobs::on_ui_thread();
    }
    assert!(!vr_cb_ran.load(Ordering::SeqCst));
    assert!(!vr_cf_ran.load(Ordering::SeqCst));
    assert!(!late_ran.load(Ordering::SeqCst));
    assert!(other_ran.load(Ordering::SeqCst), "active sibling plugin must still run");
    assert!(recorded_calls().is_empty(), "disabled plugin toast/view must not run");
}

#[test]
fn probe_in_loop_borrow_flag_stops_batch_mid_tick() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    let count = Arc::new(AtomicUsize::new(0));
    let (c1, c2, c3) = (count.clone(), count.clone(), count.clone());
    assert!(jobs::enqueue(Box::new(move || {
        c1.fetch_add(1, Ordering::SeqCst);
        // Simulate Discord acquiring an App borrow mid-batch.
        set_borrow_flag(Some(-1));
    })));
    assert!(jobs::enqueue(Box::new(move || {
        c2.fetch_add(1, Ordering::SeqCst);
    })));
    assert!(jobs::enqueue(Box::new(move || {
        c3.fetch_add(1, Ordering::SeqCst);
    })));

    jobs::on_ui_thread();
    assert_eq!(count.load(Ordering::SeqCst), 1, "must stop mid-tick when borrow turns nonzero");
    assert_eq!(jobs::pending_len(), 2);
    assert_eq!(jobs::busy_reposts(), 1);
    assert_eq!(backoff_post_count(), 1);

    set_borrow_flag(Some(0));
    jobs::on_ui_thread();
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(jobs::pending_len(), 0);
}

#[test]
fn probe_confirm_trampoline_polarity_and_drop_cleanup() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    let ans_ok = Arc::new(Mutex::new(None));
    let ans_cancel = Arc::new(Mutex::new(None));
    let (a1, a2) = (ans_ok.clone(), ans_cancel.clone());
    assert!(super::confirm("ok?", move |v| *a1.lock().unwrap() = Some(v)));
    assert!(super::confirm("cancel?", move |v| *a2.lock().unwrap() = Some(v)));
    assert!(super::confirm("drop me", |_| {}));
    jobs::on_ui_thread();

    let slots: Vec<u64> = recorded_calls()
        .iter()
        .filter(|(k, _)| k == "confirm")
        .map(|(_, v)| v.split(':').next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(slots.len(), 3);
    assert_eq!(notice::pending_confirm_slots(), 3);

    // Real trampoline calls: OK sends 1 then 0 -> true; Cancel sends 0 -> false.
    // SAFETY: stack-allocated slot ids matching `ConfirmVtable` contract.
    unsafe {
        let s0 = slots[0];
        notice::confirm_call_trampoline(&raw const s0, 1, std::ptr::null_mut::<c_void>());
        notice::confirm_call_trampoline(&raw const s0, 0, std::ptr::null_mut::<c_void>());

        let s1 = slots[1];
        notice::confirm_call_trampoline(&raw const s1, 0, std::ptr::null_mut::<c_void>());

        // Dropping an unclicked dialog cleans up its slot.
        let mut s2 = slots[2];
        notice::confirm_drop_in_place(&raw mut s2);
    }
    assert_eq!(notice::pending_confirm_slots(), 0);

    jobs::on_ui_thread();
    assert_eq!(*ans_ok.lock().unwrap(), Some(true));
    assert_eq!(*ans_cancel.lock().unwrap(), Some(false));
}

#[test]
fn confirm_cleans_up_slot_when_update_wrapper_does_not_run() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();

    // 1. Actions become uninitialized before the queued job runs -> slot must not leak.
    assert!(super::confirm("uninit?", |_| {}));
    assert_eq!(notice::pending_confirm_slots(), 1);
    app::set_addrs_for_tests(None);
    jobs::on_ui_thread();
    assert_eq!(notice::pending_confirm_slots(), 0);

    // 2. Job runs off the recorded UI thread -> `with_app_update` returns None -> slot removed.
    app::set_addrs_for_tests(Some(super::tests::full_fake_addrs()));
    assert!(super::confirm("wrong thread?", |_| {}));
    assert_eq!(notice::pending_confirm_slots(), 1);
    std::thread::spawn(jobs::on_ui_thread).join().unwrap();
    assert_eq!(notice::pending_confirm_slots(), 0);
}
