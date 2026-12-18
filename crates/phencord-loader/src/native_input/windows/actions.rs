//! Dedicated Win32 main-window subclass and back-off timer for `actions` UI-thread wakeups.
//!
//! Mirrors `native_input/windows/ui_tap.rs`: `ACTIONS_HWND` attaches its own `ACTIONS_SUBCLASS_ID`
//! onto Discord's main window independently of the moving keyboard subclass (`ATTACHED_HWND`).
//! Focusing or closing a popout window never detaches `ACTIONS_HWND` or drops queued action
//! wakeups; if the tracked window is destroyed, `WM_NCDESTROY` re-arms `actions::on_host_window_changed`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::{
    ui_tap, DefSubclassProc, IsWindow, PostMessageW, RemoveWindowSubclass, SetWindowSubclass,
    ATTACHED_HWND, WM_NCDESTROY,
};

pub(super) const WM_PHENCORD_ACTIONS: u32 = 0x8000 + 0x041A; // WM_APP + 0x41A
pub(super) const WM_TIMER: u32 = 0x0113;
/// One-shot timer id used when `[App - 8] != 0` to back off instead of busy-looping.
pub(super) const ACTIONS_BACKOFF_TIMER: usize = 0x5048_4154; // "PHAT"
/// Dedicated subclass id for the main window's actions wakeup and back-off timer.
const ACTIONS_SUBCLASS_ID: usize = 0x5048_4143; // "PHAC"

/// Live `HWND` currently holding `ACTIONS_SUBCLASS_ID`, or `0`.
static ACTIONS_HWND: AtomicUsize = AtomicUsize::new(0);

#[link(name = "user32")]
unsafe extern "system" {
    fn SetTimer(hwnd: *mut c_void, id: usize, elapse_ms: u32, timer_proc: *const c_void) -> usize;
    fn KillTimer(hwnd: *mut c_void, id: usize) -> i32;
}

unsafe extern "system" fn actions_subclass_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    uid_subclass: usize,
    _ref_data: usize,
) -> isize {
    if msg == WM_NCDESTROY {
        // SAFETY: Detaching our own subclass id from `hwnd` on destruction before chaining.
        unsafe {
            let _ = KillTimer(hwnd, ACTIONS_BACKOFF_TIMER);
            let _ = RemoveWindowSubclass(hwnd, actions_subclass_proc, uid_subclass);
        }
        let cur = hwnd as usize;
        if ACTIONS_HWND
            .compare_exchange(cur, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            crate::actions::on_host_window_changed();
        }
        // SAFETY: Chaining `WM_NCDESTROY` to the next subclass/default window procedure.
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_PHENCORD_ACTIONS {
        let _ = std::panic::catch_unwind(crate::actions::on_ui_thread);
        return 0;
    }
    if msg == WM_TIMER && wparam == ACTIONS_BACKOFF_TIMER {
        on_timer(hwnd);
        return 0;
    }
    // SAFETY: Forwarding unhandled window messages to the next subclass/default procedure.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Raw `HWND` holding the dedicated actions subclass, or `0`.
pub(super) fn actions_hwnd() -> usize {
    ACTIONS_HWND.load(Ordering::Acquire)
}

/// On the UI thread: binds `ACTIONS_SUBCLASS_ID` once to a live main window `HWND`.
/// Never moves onto a focused popout while the existing `ACTIONS_HWND` is still alive.
pub fn ensure_attached_on_ui_thread() {
    let cur = ACTIONS_HWND.load(Ordering::Acquire);
    if cur != 0 {
        // SAFETY: `IsWindow` tolerates any handle value; fast-path avoids Win32 churn per frame.
        if unsafe { IsWindow(cur as *mut c_void) != 0 } {
            return;
        }
        let _ = ACTIONS_HWND.compare_exchange(cur, 0, Ordering::AcqRel, Ordering::Acquire);
    }
    // SAFETY: Invoked on Discord's UI thread; `ui_tap::target_hwnd()` validates the `HWND`
    // against the watched main-window set before returning it.
    unsafe {
        let hwnd = ui_tap::target_hwnd();
        if hwnd.is_null() {
            return;
        }
        if SetWindowSubclass(hwnd, actions_subclass_proc, ACTIONS_SUBCLASS_ID, 0) != 0 {
            ACTIONS_HWND.store(hwnd as usize, Ordering::Release);
            crate::actions::on_host_window_changed();
        }
    }
}

/// Preferred live `HWND` for actions wakeups and back-off timers: `ACTIONS_HWND` once attached,
/// falling back to `ATTACHED_HWND` during early startup.
fn target_hwnd() -> *mut c_void {
    let main = ACTIONS_HWND.load(Ordering::Acquire);
    if main != 0 {
        let hwnd = main as *mut c_void;
        // SAFETY: `IsWindow` safely validates `hwnd`.
        if unsafe { IsWindow(hwnd) != 0 } {
            return hwnd;
        }
    }
    let attached = ATTACHED_HWND.load(Ordering::Acquire);
    if attached != 0 {
        let hwnd = attached as *mut c_void;
        // SAFETY: `IsWindow` safely validates `hwnd`.
        if unsafe { IsWindow(hwnd) != 0 } {
            return hwnd;
        }
    }
    ptr::null_mut()
}

/// Posts `WM_PHENCORD_ACTIONS` to the tracked main window from any thread.
pub fn schedule() -> bool {
    let hwnd = target_hwnd();
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `target_hwnd` checked `IsWindow`; a concurrent window close is recovered by
    // `WM_NCDESTROY` (`on_host_window_changed`) and the per-frame watchdog in `record_app_ptr`.
    unsafe { PostMessageW(hwnd, WM_PHENCORD_ACTIONS, 0, 0) != 0 }
}

/// Arms a one-shot Win32 timer for `delay` on the tracked UI-thread window so busy `[App - 8]`
/// waits for the next frame/tick instead of busy-looping on immediate `PostMessageW`.
pub fn schedule_after(delay: Duration) -> bool {
    let hwnd = target_hwnd();
    if hwnd.is_null() {
        return false;
    }
    let ms = u32::try_from(delay.as_millis()).unwrap_or(u32::MAX).max(1);
    // SAFETY: Null timer proc delivers `WM_TIMER` to `hwnd`'s window procedure; `SetTimer`
    // fails cleanly if called off the window's owning thread or on a dead handle.
    unsafe { SetTimer(hwnd, ACTIONS_BACKOFF_TIMER, ms, ptr::null()) != 0 }
}

/// Handles `ACTIONS_BACKOFF_TIMER`: kills the repeating Win32 timer first, then drains jobs.
pub(super) fn on_timer(hwnd: *mut c_void) {
    stop_timer(hwnd);
    let _ = std::panic::catch_unwind(crate::actions::on_ui_thread);
}

/// Stops the actions back-off timer on `hwnd` if active.
pub(super) fn stop_timer(hwnd: *mut c_void) {
    // SAFETY: Called on `hwnd`'s UI thread; `KillTimer` fails harmlessly if not armed.
    let _ = unsafe { KillTimer(hwnd, ACTIONS_BACKOFF_TIMER) };
}
