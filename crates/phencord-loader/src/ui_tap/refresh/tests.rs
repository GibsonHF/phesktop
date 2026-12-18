//! The `request_refresh` / `on_ui_thread` pair with the message, the timer and the window refresh
//! faked.

use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::{
    forget_window, host_window_changed, learned, on_ui_thread, request_refresh, saw_main_window,
    tap_off, LAST_LEARNED, LEARNED_IN_FLIGHT, MAIN_WINDOW, MAX_REFRESH_RETRIES, REFRESH_PENDING,
    REFRESH_RETRIES, REFRESH_WANTED, TRAILING,
};

pub(super) const WINDOW: usize = 0x1000;

static LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    /// `Some(posted)` replaces `native_input::schedule_ui_tap`.
    static POST: Cell<Option<bool>> = const { Cell::new(None) };
    static POSTS: Cell<u32> = const { Cell::new(0) };
    /// `Some(done)` replaces `settings::refresh_host_window`.
    static RELAYOUT: Cell<Option<bool>> = const { Cell::new(None) };
    static RELAYOUTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// `Some(set)` replaces `native_input::schedule_ui_tap_after`.
    static TIMER: Cell<Option<bool>> = const { Cell::new(None) };
    static TIMERS: RefCell<Vec<Duration>> = const { RefCell::new(Vec::new()) };
    /// Replaces `host::tracks_window`.
    static TRACKS_WINDOW: Cell<Option<bool>> = const { Cell::new(None) };
    /// Replaces `host::alive`.
    static ALIVE: Cell<Option<bool>> = const { Cell::new(None) };
    /// Calls of `host::remember` and `host::forget`.
    static REMEMBERED: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    /// Deterministic interleaving hooks inside `request_refresh` for testing the `SeqCst` re-check.
    static BEFORE_WANTED_STORE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static AFTER_WANTED_STORE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(super) fn run_before_wanted_store() {
    if let Some(hook) = BEFORE_WANTED_STORE.take() {
        hook();
    }
}

pub(super) fn run_after_wanted_store() {
    if let Some(hook) = AFTER_WANTED_STORE.take() {
        hook();
    }
}

pub(super) fn fake_tracks_window() -> Option<bool> {
    TRACKS_WINDOW.get()
}

pub(super) fn fake_alive() -> Option<bool> {
    ALIVE.get()
}

pub(super) fn count_remember() {
    let (remembered, forgotten) = REMEMBERED.get();
    REMEMBERED.set((remembered + 1, forgotten));
}

pub(super) fn count_forget() {
    let (remembered, forgotten) = REMEMBERED.get();
    REMEMBERED.set((remembered, forgotten + 1));
}

pub(super) fn fake_post_after(delay: Duration) -> Option<bool> {
    let set = TIMER.get()?;
    TIMERS.with_borrow_mut(|t| t.push(delay));
    Some(set)
}

pub(super) fn fake_post() -> Option<bool> {
    let posted = POST.get()?;
    POSTS.set(POSTS.get() + 1);
    Some(posted)
}

pub(super) fn fake_relayout(window: usize) -> Option<bool> {
    let done = RELAYOUT.get()?;
    RELAYOUTS.with_borrow_mut(|r| r.push(window));
    Some(done)
}

#[allow(dead_code)]
pub(crate) struct TapGuard(MutexGuard<'static, ()>, MutexGuard<'static, ()>);

/// Serializes the UI tap's global state and starts every test from a clean one. `post` fakes the
/// message and the timer, `relayout` the window refresh; `None` keeps the real ones. The plugin
/// bus attach lock is held too, so no `ensure_caps` syncs the tap meanwhile.
pub(crate) fn setup(post: Option<bool>, relayout: Option<bool>) -> TapGuard {
    let lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let attach = crate::plugin_bus::ATTACH_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    #[cfg(target_os = "windows")]
    crate::native_input::forget_ui_tap_window();
    MAIN_WINDOW.store(0, Ordering::Release);
    REFRESH_PENDING.store(false, Ordering::Release);
    REFRESH_RETRIES.store(0, Ordering::Release);
    REFRESH_WANTED.store(false, Ordering::Release);
    TRACKS_WINDOW.set(Some(true));
    ALIVE.set(Some(true));
    REMEMBERED.set((0, 0));
    BEFORE_WANTED_STORE.set(None);
    AFTER_WANTED_STORE.set(None);
    TRAILING.store(false, Ordering::Release);
    LEARNED_IN_FLIGHT.store(false, Ordering::Release);
    LAST_LEARNED.set(None);
    TIMER.set(post);
    TIMERS.with_borrow_mut(Vec::clear);
    crate::ui_tap::WANTED.store(false, Ordering::Release);
    crate::ui_tap::SYNC_DEFERRED.store(false, Ordering::Release);
    crate::ui_tap::ACTIVE.store(false, Ordering::Release);
    *crate::ui_tap::TABLE
        .write()
        .unwrap_or_else(PoisonError::into_inner) = None;
    POST.set(post);
    POSTS.set(0);
    RELAYOUT.set(relayout);
    RELAYOUTS.with_borrow_mut(Vec::clear);
    TapGuard(lock, attach)
}

/// `Some(posted)` fakes the message from now on, `None` posts for real.
pub(crate) fn set_post(post: Option<bool>) {
    POST.set(post);
}

/// The hook saw the main window: the tap is on.
pub(crate) fn set_main_window(window: usize) {
    set_tap(true);
    MAIN_WINDOW.store(window, Ordering::Release);
}

/// Windows the fake refresh was asked to lay out, emptied.
pub(crate) fn take_relayouts() -> Vec<usize> {
    RELAYOUTS.with_borrow_mut(std::mem::take)
}

/// Messages posted through the fake since `setup`.
pub(crate) fn posts() -> u32 {
    POSTS.get()
}

/// Replaces `host::alive` in tests (`None` uses the platform predicate).
pub(crate) fn set_alive(alive: Option<bool>) {
    ALIVE.set(alive);
}

/// Replaces `host::tracks_window` in tests (`None` uses the platform predicate).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn set_tracks_window(tracks: Option<bool>) {
    TRACKS_WINDOW.set(tracks);
}

/// Current cached `MAIN_WINDOW` pointer value.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn cached_main_window() -> usize {
    MAIN_WINDOW.load(Ordering::Acquire)
}

/// Switches the tap on or off without touching anything else.
pub(crate) fn set_tap(on: bool) {
    crate::ui_tap::ACTIVE.store(on, Ordering::SeqCst);
}

/// Exposes `saw_main_window` for Windows integration tests.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn saw_window(window: usize) {
    saw_main_window(window);
}

fn main_window() -> usize {
    MAIN_WINDOW.load(Ordering::Acquire)
}

/// `Some(set)` fakes the timer from now on.
pub(super) fn set_timer(set: Option<bool>) {
    TIMER.set(set);
}

/// `Some(done)` fakes the window refresh from now on.
pub(super) fn set_relayout(done: Option<bool>) {
    RELAYOUT.set(done);
}

/// Delays of the timers asked for, emptied.
pub(super) fn take_timers() -> Vec<Duration> {
    TIMERS.with_borrow_mut(std::mem::take)
}

/// The UI thread learned a container at `now`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn learned_at(now: Instant) {
    learned(now);
}

pub(super) fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Delivers the posted messages the way the UI thread would, until none is left.
pub(crate) fn deliver() {
    for _ in 0..=MAX_REFRESH_RETRIES + 1 {
        if !REFRESH_PENDING.load(Ordering::Acquire) {
            return;
        }
        on_ui_thread();
    }
    panic!("the request never stopped");
}

#[test]
fn a_request_no_message_carries_does_not_block_later_ones() {
    let _g = setup(Some(false), Some(true));
    set_main_window(WINDOW);
    request_refresh();
    assert_eq!(posts(), 1);
    POST.set(Some(true));
    request_refresh();
    assert_eq!(posts(), 2, "the dropped request must not stay pending");
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn requests_waiting_for_one_message_get_one_relayout() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    request_refresh();
    request_refresh();
    assert_eq!(posts(), 1);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW]);
    on_ui_thread();
    assert!(
        take_relayouts().is_empty(),
        "a second message has nothing to do"
    );
    request_refresh();
    assert_eq!(posts(), 2);
}

#[test]
fn a_request_before_the_main_window_is_seen_waits_for_it() {
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    request_refresh();
    assert_eq!(posts(), 0);
    saw_main_window(WINDOW);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
    saw_main_window(WINDOW);
    deliver();
    assert!(take_relayouts().is_empty(), "requested once");
}

#[test]
fn a_wanted_request_no_message_carries_waits_for_the_next_sighting() {
    let _g = setup(Some(false), Some(true));
    set_tap(true);
    request_refresh();
    saw_main_window(WINDOW);
    POST.set(Some(true));
    saw_main_window(WINDOW);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn a_window_that_may_be_gone_is_not_touched() {
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    saw_main_window(WINDOW);
    ALIVE.set(Some(false));
    request_refresh();
    deliver();
    assert!(take_relayouts().is_empty());
    assert_eq!(main_window(), 0, "forgotten");
    ALIVE.set(Some(true));
    saw_main_window(WINDOW + 1);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW + 1], "the next one seen gets it");
}

#[test]
fn switching_the_tap_off_keeps_the_window_for_switching_back_on() {
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    saw_main_window(WINDOW);
    set_tap(false);
    tap_off(true);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW], "laid out off");
    assert_eq!(main_window(), WINDOW, "kept for the next switch on");

    set_tap(true);
    request_refresh();
    deliver();
    assert_eq!(
        take_relayouts(),
        [WINDOW],
        "switching back on lays out at once without another workspace sighting"
    );

    set_tap(false);
    tap_off(false);
    assert_eq!(main_window(), WINDOW, "still cached while host tracks it");
}

#[test]
fn each_new_main_window_has_its_windows_remembered() {
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    saw_main_window(WINDOW);
    saw_main_window(WINDOW);
    assert_eq!(REMEMBERED.get(), (1, 0), "once per window");
    saw_main_window(WINDOW + 1);
    assert_eq!(REMEMBERED.get(), (2, 0));
    // A replaced window that reuses the same address still re-remembers once the old one died.
    ALIVE.set(Some(false));
    saw_main_window(WINDOW + 1);
    assert_eq!(REMEMBERED.get(), (3, 0));
}

#[test]
fn a_window_dropped_while_the_tap_is_off_is_not_touched_on_switch_on() {
    // macOS path: delegate cleared while the tap is off -> `host::alive()` catches it on switch-on.
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    saw_main_window(WINDOW);
    set_tap(false);
    tap_off(true);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);

    ALIVE.set(Some(false));
    set_tap(true);
    request_refresh();
    deliver();
    assert!(take_relayouts().is_empty(), "dropped window never touched");
    assert_eq!(main_window(), 0, "forgotten once dead");
    assert_eq!(REMEMBERED.get(), (1, 1), "retained NSWindows released");

    ALIVE.set(Some(true));
    saw_main_window(WINDOW + 1);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW + 1]);

    // Windows path: `WM_NCDESTROY` calls `forget_window()` while the tap is off.
    set_tap(false);
    tap_off(true);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW + 1]);
    forget_window();
    assert_eq!(main_window(), 0);
    set_tap(true);
    request_refresh();
    deliver();
    assert!(take_relayouts().is_empty(), "destroyed window never touched");
    saw_main_window(WINDOW + 2);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW + 2]);
}

#[test]
fn an_untracked_host_does_not_cache_the_main_window() {
    let _g = setup(Some(true), Some(true));
    TRACKS_WINDOW.set(Some(false));
    set_tap(true);
    request_refresh();
    saw_main_window(WINDOW);
    assert_eq!(main_window(), 0, "untracked window must not be cached");
    assert_eq!(posts(), 0);

    TRACKS_WINDOW.set(Some(true));
    saw_main_window(WINDOW);
    deliver();
    assert_eq!(main_window(), WINDOW);
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn nothing_is_requested_before_the_main_window_is_known() {
    let _g = setup(Some(true), Some(true));
    request_refresh();
    assert_eq!(posts(), 0);
    on_ui_thread();
    assert!(take_relayouts().is_empty());
}

#[test]
fn a_busy_window_is_retried_a_bounded_number_of_times() {
    let _g = setup(Some(true), Some(false));
    set_main_window(WINDOW);
    request_refresh();
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    let before = posts();
    RELAYOUT.set(Some(true));
    request_refresh();
    assert_eq!(
        posts(),
        before + 1,
        "a given-up request must not stay pending"
    );
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn a_retry_that_cannot_be_posted_does_not_block_later_requests() {
    let _g = setup(Some(true), Some(false));
    set_main_window(WINDOW);
    request_refresh();
    POST.set(Some(false));
    on_ui_thread();
    assert_eq!(posts(), 2, "the retry was attempted");
    POST.set(Some(true));
    RELAYOUT.set(Some(true));
    take_relayouts();
    request_refresh();
    assert_eq!(posts(), 3);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn a_destroyed_host_window_takes_its_request_along() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    request_refresh();
    forget_window();
    assert_eq!(MAIN_WINDOW.load(Ordering::Acquire), 0);
    set_main_window(WINDOW);
    request_refresh();
    assert_eq!(posts(), 2, "the lost request must not stay pending");
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn a_new_host_window_gets_the_pending_request_again() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    host_window_changed();
    assert_eq!(posts(), 0, "nothing pending, nothing to post");
    request_refresh();
    host_window_changed();
    assert_eq!(posts(), 2);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn request_refresh_recheck_prevents_lost_wakeup_when_main_window_arrives_concurrently() {
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    // Interleaving: request_refresh sees MAIN_WINDOW == 0; before it sets REFRESH_WANTED, the UI
    // thread runs saw_main_window(WINDOW) and swaps REFRESH_WANTED (seeing false). Without the
    // SeqCst re-check of MAIN_WINDOW, this refresh would be stranded until the next workspace.
    BEFORE_WANTED_STORE.set(Some(Box::new(|| {
        saw_main_window(WINDOW);
    })));
    request_refresh();
    assert_eq!(posts(), 1, "re-check must see MAIN_WINDOW and post");
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
    assert!(
        !REFRESH_WANTED.load(Ordering::Acquire),
        "re-check must clear REFRESH_WANTED"
    );
    saw_main_window(WINDOW);
    deliver();
    assert!(take_relayouts().is_empty(), "no stray second relayout");

    // Reverse interleaving: saw_main_window runs right after REFRESH_WANTED = true, claims it, and
    // completes before request_refresh resumes; swap(false) sees false and does not double-post.
    drop(_g);
    let _g2 = setup(Some(true), Some(true));
    set_tap(true);
    AFTER_WANTED_STORE.set(Some(Box::new(|| {
        saw_main_window(WINDOW);
        deliver();
    })));
    request_refresh();
    assert_eq!(posts(), 1, "saw_main_window already claimed REFRESH_WANTED");
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
    assert!(!REFRESH_WANTED.load(Ordering::Acquire));
    saw_main_window(WINDOW);
    deliver();
    assert!(take_relayouts().is_empty());
}
