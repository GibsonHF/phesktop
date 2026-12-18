//! Thread-safe UI-thread job queue for Discord actions.
//!
//! Any thread may enqueue a job. Every job and callback carries the owning plugin id so disabling
//! a plugin immediately drops its queued work and skips any in-flight callbacks. Jobs drain on
//! Discord's UI thread strictly when `[App - 8] == 0`, backing off via a one-shot timer (~16 ms)
//! while a borrow is held so the message pump never busy-loops.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::app;

pub(super) type Job = Box<dyn FnOnce() + Send + 'static>;

/// Hard cap on pending actions to bound memory under pathological burst loads.
pub(super) const MAX_QUEUE_LEN: usize = 4096;
/// Maximum jobs processed per UI message pump tick so bursts never stall typing or scrolling.
#[cfg_attr(not(any(unix, windows, test)), allow(dead_code))]
const MAX_JOBS_PER_TICK: usize = 64;
/// Delay before retrying when `[App - 8] != 0` (~1 frame) to prevent message-pump busy loops.
#[cfg_attr(not(any(unix, windows, test)), allow(dead_code))]
pub(super) const BUSY_BACKOFF_DELAY: Duration = Duration::from_millis(16);
/// Frames a non-empty scheduled queue may wait before the `record_app_ptr` watchdog re-posts.
pub(super) const WATCHDOG_STALL_FRAMES: u32 = 4;
/// Rate-limit thresholds for queue-full warning summaries.
const QUEUE_FULL_LOG_STEP: u64 = 100;
const QUEUE_FULL_LOG_INTERVAL: Duration = Duration::from_secs(1);

/// Result of attempting to schedule a job on the UI-thread queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EnqueueStatus {
    Queued,
    QueueFull,
    Unavailable,
}

struct QueuedJob {
    owner: Option<&'static str>,
    run: Job,
}

#[derive(Default)]
struct QueueState {
    jobs: VecDeque<QueuedJob>,
    total_dropped: u64,
    dropped_since_log: u64,
    queue_full_logs: u64,
    last_full_log: Option<Instant>,
}

thread_local! {
    static CURRENT_PLUGIN_ID: Cell<Option<&'static str>> = const { Cell::new(None) };
}

struct PluginScopeGuard(Option<&'static str>);

impl Drop for PluginScopeGuard {
    fn drop(&mut self) {
        CURRENT_PLUGIN_ID.with(|c| c.set(self.0));
    }
}

/// Runs `f` while tagging any action jobs or callbacks scheduled on this thread with `plugin_id`.
pub(crate) fn with_plugin_scope<R>(plugin_id: &'static str, f: impl FnOnce() -> R) -> R {
    let prev = CURRENT_PLUGIN_ID.with(|c| c.replace(Some(plugin_id)));
    let _guard = PluginScopeGuard(prev);
    f()
}

pub(super) fn current_plugin_id() -> Option<&'static str> {
    CURRENT_PLUGIN_ID.with(Cell::get)
}

pub(super) fn is_owner_active(owner: &'static str) -> bool {
    #[cfg(test)]
    if let Some(active) = super::tests::fake_plugin_active(owner) {
        return active;
    }
    crate::plugins::is_active(owner)
}

static QUEUE: LazyLock<Mutex<QueueState>> = LazyLock::new(|| Mutex::new(QueueState::default()));
static PENDING_COUNT: AtomicUsize = AtomicUsize::new(0);
static SCHEDULED: AtomicBool = AtomicBool::new(false);
static BACKOFF_ARMED: AtomicBool = AtomicBool::new(false);
static WAITING_FOR_APP: AtomicBool = AtomicBool::new(false);
static WAITING_FOR_POST: AtomicBool = AtomicBool::new(false);
static RETRY_SCHEDULE: AtomicBool = AtomicBool::new(false);
static STALLED_FRAMES: AtomicU32 = AtomicU32::new(0);
#[cfg_attr(not(any(unix, windows, test)), allow(dead_code))]
static BUSY_REPOSTS: AtomicU64 = AtomicU64::new(0);

fn post_wakeup() -> bool {
    #[cfg(test)]
    if let Some(res) = super::tests::fake_post() {
        return res;
    }
    crate::native_input::schedule_actions()
}

#[cfg_attr(not(any(unix, windows, test)), allow(dead_code))]
fn post_wakeup_after(delay: Duration) -> bool {
    #[cfg(test)]
    if let Some(res) = super::tests::fake_post_after(delay) {
        return res;
    }
    crate::native_input::schedule_actions_after(delay)
}

/// Enqueues `job` tagged with the current thread's active plugin id.
pub(super) fn enqueue_status(job: Job) -> EnqueueStatus {
    enqueue_with_owner(current_plugin_id(), job)
}

/// Enqueues `job` tagged with an explicit owning plugin id (`None` for loader-internal jobs).
pub(super) fn enqueue_with_owner(owner: Option<&'static str>, run: Job) -> EnqueueStatus {
    match try_enqueue_with_owner(owner, run) {
        Ok(()) => EnqueueStatus::Queued,
        Err((status, dropped)) => {
            // Drop `run` strictly outside `QUEUE.lock()` so any slot drop guard cannot deadlock.
            drop(dropped);
            status
        }
    }
}

/// Attempts to enqueue `run` with the current thread's plugin id, returning `Err(run)` on failure
/// so the caller can remove registered slots BEFORE dropping `run` (and its slot drop guard).
pub(super) fn try_enqueue(run: Job) -> Result<(), Job> {
    try_enqueue_with_owner(current_plugin_id(), run).map_err(|(_, job)| job)
}

fn try_enqueue_with_owner(owner: Option<&'static str>, run: Job) -> Result<(), (EnqueueStatus, Job)> {
    if !app::platform_actions_enabled() {
        app::warn_once(
            app::WARN_UNSUPPORTED,
            "actions: disabled on this platform; actions are logged no-ops",
        );
        return Err((EnqueueStatus::Unavailable, run));
    }
    {
        let mut st = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
        if st.jobs.len() >= MAX_QUEUE_LEN {
            record_queue_full_drop(&mut st);
            return Err((EnqueueStatus::QueueFull, run));
        }
        st.jobs.push_back(QueuedJob { owner, run });
        PENDING_COUNT.store(st.jobs.len(), Ordering::Release);
    }
    if app::app_ptr().is_none() {
        app::warn_once(
            app::WARN_NO_APP_PTR,
            "actions: job queued but the App pointer is not known yet; jobs wait for the first frame",
        );
    }
    schedule_drain();
    Ok(())
}

/// Convenience wrapper returning `true` iff `job` was queued.
pub(super) fn enqueue(job: Job) -> bool {
    enqueue_status(job) == EnqueueStatus::Queued
}

/// Enqueues a loader-internal cleanup job without a plugin owner tag (used for plugin teardown
/// restoration such as `restore_status_on_disable`, which runs right before `drop_plugin_jobs`).
pub(super) fn enqueue_unowned(job: Job) -> bool {
    enqueue_with_owner(None, job) == EnqueueStatus::Queued
}

fn record_queue_full_drop(st: &mut QueueState) {
    st.total_dropped += 1;
    let now = Instant::now();
    match st.last_full_log {
        None => {
            st.last_full_log = Some(now);
            st.dropped_since_log = 0;
            st.queue_full_logs += 1;
            log::warn!(
                "actions: job queue full ({MAX_QUEUE_LEN}); dropping actions (further drops rate-limited)"
            );
        }
        Some(last) => {
            st.dropped_since_log += 1;
            if st.dropped_since_log >= QUEUE_FULL_LOG_STEP
                || now.saturating_duration_since(last) >= QUEUE_FULL_LOG_INTERVAL
            {
                let since = st.dropped_since_log;
                let total = st.total_dropped;
                st.dropped_since_log = 0;
                st.last_full_log = Some(now);
                st.queue_full_logs += 1;
                log::warn!(
                    "actions: job queue full ({MAX_QUEUE_LEN}); dropped {since} more actions (total={total})"
                );
            }
        }
    }
}

/// Drops all queued jobs, pending confirm/REST/fetch callbacks, and pending view repaints owned
/// by `plugin_id`. Dropped job closures are destroyed outside `QUEUE.lock()` after slots are
/// purged so slot drop guards neither re-enter `QUEUE` nor invoke callbacks for a disabled plugin.
pub(crate) fn drop_plugin_jobs(plugin_id: &'static str) {
    super::notice::drop_confirm_slots_for_plugin(plugin_id);
    super::rest::drop_rest_slots_for_plugin(plugin_id);
    super::files::drop_fetch_slots_for_plugin(plugin_id);
    super::notify::drop_views_for_plugin(plugin_id);
    let dropped: Vec<QueuedJob> = {
        let mut st = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut kept = VecDeque::with_capacity(st.jobs.len());
        let mut removed = Vec::new();
        while let Some(job) = st.jobs.pop_front() {
            if job.owner == Some(plugin_id) {
                removed.push(job);
            } else {
                kept.push_back(job);
            }
        }
        st.jobs = kept;
        PENDING_COUNT.store(st.jobs.len(), Ordering::Release);
        removed
    };
    drop(dropped);
}

/// Ensures at most one immediate UI-thread wakeup is in flight for queued jobs.
/// When a busy-borrow back-off timer is already armed, waits for that timer instead of spamming.
pub(super) fn schedule_drain() {
    if BACKOFF_ARMED.load(Ordering::Acquire) {
        return;
    }
    loop {
        if SCHEDULED.swap(true, Ordering::SeqCst) {
            return;
        }
        RETRY_SCHEDULE.store(false, Ordering::SeqCst);
        if post_wakeup() {
            return;
        }
        WAITING_FOR_POST.store(true, Ordering::SeqCst);
        SCHEDULED.store(false, Ordering::SeqCst);
        if !RETRY_SCHEDULE.swap(false, Ordering::SeqCst) {
            return;
        }
    }
}

/// Arms one delayed retry after [`BUSY_BACKOFF_DELAY`] while `[App - 8] != 0`.
#[cfg_attr(not(any(unix, windows, test)), allow(dead_code))]
fn schedule_backoff() {
    if BACKOFF_ARMED.swap(true, Ordering::SeqCst) {
        return;
    }
    if !post_wakeup_after(BUSY_BACKOFF_DELAY) {
        BACKOFF_ARMED.store(false, Ordering::SeqCst);
        WAITING_FOR_POST.store(true, Ordering::SeqCst);
    }
}

/// Called from `app::record_app_ptr` once `&App` is known; kicks any jobs queued at startup
/// and runs the per-frame lost-wakeup watchdog on the UI thread.
pub(super) fn on_frame_tick() {
    if WAITING_FOR_APP.swap(false, Ordering::AcqRel) {
        schedule_drain();
    }
    if PENDING_COUNT.load(Ordering::Acquire) == 0 {
        STALLED_FRAMES.store(0, Ordering::Relaxed);
        return;
    }
    crate::native_input::ensure_actions_window_on_ui_thread();
    if WAITING_FOR_POST.swap(false, Ordering::SeqCst) {
        STALLED_FRAMES.store(0, Ordering::Relaxed);
        schedule_drain();
        return;
    }
    if BACKOFF_ARMED.load(Ordering::Acquire) {
        STALLED_FRAMES.store(0, Ordering::Relaxed);
        return;
    }
    if SCHEDULED.load(Ordering::Acquire) {
        let stalled = STALLED_FRAMES.fetch_add(1, Ordering::AcqRel) + 1;
        if stalled >= WATCHDOG_STALL_FRAMES {
            STALLED_FRAMES.store(0, Ordering::Release);
            SCHEDULED.store(false, Ordering::SeqCst);
            schedule_drain();
        }
    } else {
        STALLED_FRAMES.store(0, Ordering::Relaxed);
        schedule_drain();
    }
}

/// Called on Windows when a host window attaches or is destroyed; clears any stuck `SCHEDULED` /
/// `BACKOFF_ARMED` flag so a message posted to an old or destroyed window is never lost for good.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn on_host_window_changed() {
    let was_waiting = WAITING_FOR_POST.swap(false, Ordering::SeqCst);
    if was_waiting || !is_empty() {
        SCHEDULED.store(false, Ordering::SeqCst);
        BACKOFF_ARMED.store(false, Ordering::SeqCst);
        STALLED_FRAMES.store(0, Ordering::Release);
        RETRY_SCHEDULE.store(true, Ordering::SeqCst);
        schedule_drain();
    }
}

fn is_empty() -> bool {
    QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .jobs
        .is_empty()
}

/// Runs on Discord's UI thread from `WM_APP + 0x41A` / back-off timer (Windows) or
/// `dispatch_async_f` / `dispatch_after_f` (macOS).
#[cfg_attr(not(any(unix, windows, test)), allow(dead_code))]
pub(crate) fn on_ui_thread() {
    SCHEDULED.store(false, Ordering::SeqCst);
    BACKOFF_ARMED.store(false, Ordering::SeqCst);
    STALLED_FRAMES.store(0, Ordering::Release);
    if is_empty() {
        return;
    }
    app::note_drain(PENDING_COUNT.load(Ordering::Acquire));
    let Some(app) = app::app_ptr() else {
        WAITING_FOR_APP.store(true, Ordering::Release);
        if app::app_ptr().is_some() && WAITING_FOR_APP.swap(false, Ordering::AcqRel) {
            schedule_drain();
        }
        return;
    };
    if app::borrow_flag(app) != 0 {
        BUSY_REPOSTS.fetch_add(1, Ordering::Relaxed);
        schedule_backoff();
        return;
    }

    let mut ran = 0usize;
    let mut hit_busy = false;
    while ran < MAX_JOBS_PER_TICK {
        if app::borrow_flag(app) != 0 {
            BUSY_REPOSTS.fetch_add(1, Ordering::Relaxed);
            hit_busy = true;
            break;
        }
        let job = {
            let mut st = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
            let next = st.jobs.pop_front();
            PENDING_COUNT.store(st.jobs.len(), Ordering::Release);
            next
        };
        let Some(QueuedJob { owner, run }) = job else {
            break;
        };
        if let Some(plugin_id) = owner {
            if !is_owner_active(plugin_id) {
                app::note_bail(
                    app::BAIL_OWNER_INACTIVE,
                    &format!("dropped a queued job because plugin {plugin_id} is inactive"),
                );
                ran += 1;
                continue;
            }
            with_plugin_scope(plugin_id, || {
                let _ = panic::catch_unwind(AssertUnwindSafe(run));
            });
        } else {
            let _ = panic::catch_unwind(AssertUnwindSafe(run));
        }
        ran += 1;
    }

    if !is_empty() {
        if hit_busy {
            schedule_backoff();
        } else {
            schedule_drain();
        }
    }
}

#[cfg(test)]
pub(super) fn busy_reposts() -> u64 {
    BUSY_REPOSTS.load(Ordering::Acquire)
}

#[cfg(test)]
pub(super) fn pending_len() -> usize {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner).jobs.len()
}

#[cfg(test)]
pub(super) fn queue_dropped_count() -> u64 {
    QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .total_dropped
}

#[cfg(test)]
pub(super) fn queue_full_log_count() -> u64 {
    QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .queue_full_logs
}

#[cfg(test)]
pub(super) fn reset_for_tests() {
    let old = {
        let mut st = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *st)
    };
    PENDING_COUNT.store(0, Ordering::Release);
    SCHEDULED.store(false, Ordering::Release);
    BACKOFF_ARMED.store(false, Ordering::Release);
    WAITING_FOR_APP.store(false, Ordering::Release);
    WAITING_FOR_POST.store(false, Ordering::Release);
    RETRY_SCHEDULE.store(false, Ordering::Release);
    STALLED_FRAMES.store(0, Ordering::Release);
    BUSY_REPOSTS.store(0, Ordering::Release);
    CURRENT_PLUGIN_ID.with(|c| c.set(None));
    drop(old);
}
