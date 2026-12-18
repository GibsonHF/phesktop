//! One-view cached GPUI repaint (`App::notify` inside the App update wrapper).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use super::{app, jobs};

const MAX_PENDING_VIEWS: usize = 256;

type PendingViewEntry = (Option<&'static str>, u64);

static PENDING_VIEWS: LazyLock<Mutex<Vec<PendingViewEntry>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static FLUSH_QUEUED: AtomicBool = AtomicBool::new(false);

/// Schedules a coalesced `App::notify(app, view as u32, (view >> 32) as u32)` on the UI thread
/// inside an App update wrapper so only that cached view re-lays out on the next frame.
pub(crate) fn notify_view(view: u64) -> bool {
    if view == 0 {
        return false;
    }
    let Some(addrs) = app::addrs_if_ready() else {
        return false;
    };
    if !addrs.has_update_wrapper() || addrs.app_notify.is_none() {
        app::warn_once(
            app::WARN_NOTIFY_VIEW,
            "actions: notify_view skipped (missing scanner addresses)",
        );
        return false;
    }
    let owner = jobs::current_plugin_id();
    {
        let mut views = PENDING_VIEWS.lock().unwrap_or_else(PoisonError::into_inner);
        if !views.iter().any(|&(_, v)| v == view) && views.len() < MAX_PENDING_VIEWS {
            views.push((owner, view));
        }
    }
    if FLUSH_QUEUED.swap(true, Ordering::AcqRel) {
        return true;
    }
    // Flush job itself is loader-owned (`None`) so disabling one plugin cannot cancel another
    // plugin's coalesced repaints; per-entry `owner` filtering happens inside `flush_pending_views`.
    if jobs::enqueue_with_owner(None, Box::new(flush_pending_views)) != jobs::EnqueueStatus::Queued
    {
        FLUSH_QUEUED.store(false, Ordering::Release);
        PENDING_VIEWS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        return false;
    }
    true
}

/// Drops any pending coalesced view repaints owned by `plugin_id` when the plugin is disabled.
pub(super) fn drop_views_for_plugin(plugin_id: &'static str) {
    PENDING_VIEWS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|&(owner, _)| owner != Some(plugin_id));
}

fn flush_pending_views() {
    // Clear the flag BEFORE taking the pending set so concurrent `notify_view` calls schedule a new job.
    FLUSH_QUEUED.store(false, Ordering::Release);
    let batch = {
        let mut views = PENDING_VIEWS.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *views)
    };
    let active: Vec<u64> = batch
        .into_iter()
        .filter(|&(owner, _)| owner.is_none_or(jobs::is_owner_active))
        .map(|(_, view)| view)
        .collect();
    if active.is_empty() {
        return;
    }
    app::with_app_update(|app_ptr, a| {
        let Some(notify_fn) = a.app_notify else {
            return;
        };
        for view in active {
            let lo = view as u32;
            let hi = (view >> 32) as u32;
            #[cfg(test)]
            if super::tests::record_action_call("notify_view", &format!("{lo}:{hi}")) {
                continue;
            }
            // SAFETY: `notify_fn` is `App::notify(app, first_u32, second_u32)` verified by sigscan,
            // running on the UI thread inside the App update wrapper.
            unsafe {
                let notify: unsafe extern "C" fn(usize, u32, u32) = std::mem::transmute(notify_fn);
                notify(app_ptr, lo, hi);
            }
        }
    });
}

#[cfg(test)]
pub(super) fn reset_for_tests() {
    PENDING_VIEWS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
    FLUSH_QUEUED.store(false, Ordering::Release);
}
