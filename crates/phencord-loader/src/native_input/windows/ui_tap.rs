//! Messages and conservative UI-thread window-lifetime tracking for the UI tap on Windows.
//!
//! Because GPUI's `Div` layout hook receives `*mut gpui::Window` without its backing Win32 `HWND`,
//! [`remember_main_window`] mirrors `ui_tap::mac_window` conservatively: it enumerates every
//! top-level `HWND` owned by the UI thread via `EnumThreadWindows` (including hidden windows) and
//! attaches a dedicated subclass (`MAIN_SUBCLASS_ID`) to all of them, independent of
//! `native_input`'s moving keyboard subclass (`ATTACHED_HWND`).
//!
//! - Moving keyboard focus / `ATTACHED_HWND` to a popout never moves the watched set or kills a
//!   trailing timer on a watched window.
//! - Destroying a popout opened *after* `workspace` was learned never touches the watched set,
//!   `MAIN_WINDOW`, or its queued messages/timers.
//! - Destroying *any* watched `HWND` (including while the tap is off) detaches `MAIN_SUBCLASS_ID`
//!   from every watched `HWND`, clears `MAIN_WINDOW`, and turns any queued work into
//!   `REFRESH_WANTED` so a surviving main window re-learns on its next `workspace` layout and runs
//!   the refresh without ever touching a dead `*mut Window`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use super::{
    DefSubclassProc, EnumThreadWindows, GetCurrentThreadId, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, PostMessageW, RemoveWindowSubclass, SetWindowSubclass, ATTACHED_HWND,
    WM_NCDESTROY,
};

pub(super) const WM_PHENCORD_UI_TAP: u32 = 0x8000 + 0x0419; // WM_APP + 0x419
pub(super) const WM_TIMER: u32 = 0x0113;
/// Id of the subclassed window's timer for `ui_tap::on_trailing`.
pub(super) const TRAILING_TIMER: usize = 0x5048_5443; // "PHTC"
/// Dedicated subclass id for watched UI-thread windows' lifetime and UI-tap messages.
const MAIN_SUBCLASS_ID: usize = 0x5048_5549; // "PHUI"

/// All top-level UI-thread `HWND`s that existed when `ui_tap::MAIN_WINDOW` was last learned.
/// Cleared when any watched `HWND` receives `WM_NCDESTROY` or when [`forget_main_window`] runs.
static WATCHED_HWNDS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

#[link(name = "user32")]
unsafe extern "system" {
    fn SetTimer(hwnd: *mut c_void, id: usize, elapse_ms: u32, timer_proc: *const c_void) -> usize;
    fn KillTimer(hwnd: *mut c_void, id: usize) -> i32;
}

unsafe extern "system" fn collect_thread_hwnds(hwnd: *mut c_void, lparam: isize) -> i32 {
    if hwnd.is_null() || lparam == 0 {
        return 1;
    }
    // SAFETY: `lparam` points to the stack-owned `Vec<usize>` passed to `EnumThreadWindows` on
    // this thread, and `IsWindow` safely validates any handle.
    unsafe {
        if IsWindow(hwnd) != 0 {
            let list = &mut *(lparam as *mut Vec<usize>);
            let raw = hwnd as usize;
            if !list.contains(&raw) {
                list.push(raw);
            }
        }
    }
    1
}

/// Stops our trailing timer and detaches `MAIN_SUBCLASS_ID` from every still-valid handle in
/// `hwnds`, except `skip` (whose `WM_NCDESTROY` handler already detached itself).
unsafe fn detach_hwnds(hwnds: &[usize], skip: usize) {
    for &raw in hwnds {
        if raw == 0 || raw == skip {
            continue;
        }
        let hwnd = raw as *mut c_void;
        // SAFETY: `IsWindow` verifies validity before stopping our timer and detaching our id.
        unsafe {
            if IsWindow(hwnd) != 0 {
                stop_timer(hwnd);
                let _ = RemoveWindowSubclass(hwnd, main_window_subclass_proc, MAIN_SUBCLASS_ID);
            }
        }
    }
}

unsafe extern "system" fn main_window_subclass_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    uid_subclass: usize,
    _ref_data: usize,
) -> isize {
    if msg == WM_NCDESTROY {
        // SAFETY: detaching our own dedicated subclass id on window destruction before chaining.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, main_window_subclass_proc, uid_subclass);
        }
        let cur = hwnd as usize;
        let to_detach = {
            let mut guard = WATCHED_HWNDS.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.contains(&cur) {
                std::mem::take(&mut *guard)
            } else {
                Vec::new()
            }
        };
        if !to_detach.is_empty() {
            // SAFETY: called on the UI thread; `detach_hwnds` checks `IsWindow` on each sibling.
            unsafe { detach_hwnds(&to_detach, cur) };
            crate::ui_tap::forget_window();
        }
        // SAFETY: chaining `WM_NCDESTROY` to the next subclass/default window procedure.
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_PHENCORD_UI_TAP {
        let _ = std::panic::catch_unwind(crate::ui_tap::on_ui_thread);
        return 0;
    }
    if msg == WM_TIMER && wparam == TRAILING_TIMER {
        on_timer(hwnd);
        return 0;
    }
    // SAFETY: forwarding unhandled window messages to the next subclass/default procedure.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Whether `hwnd` is currently watched under `MAIN_SUBCLASS_ID`.
pub(super) fn is_watched_hwnd(hwnd: usize) -> bool {
    hwnd != 0
        && WATCHED_HWNDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&hwnd)
}

/// On the UI thread: enumerates every top-level `HWND` of this thread (including hidden ones) and
/// attaches `MAIN_SUBCLASS_ID` to all of them. Fails closed if no window exists or any attach fails.
pub fn remember_main_window() -> bool {
    // SAFETY: called on the UI thread; validates every `HWND` before detaching/attaching.
    unsafe {
        let mut hwnds = Vec::new();
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            collect_thread_hwnds,
            (&raw mut hwnds) as isize,
        );
        hwnds.sort_unstable();
        if hwnds.is_empty() {
            forget_main_window();
            return false;
        }
        let old = {
            let mut guard = WATCHED_HWNDS.lock().unwrap_or_else(PoisonError::into_inner);
            if *guard == hwnds && hwnds.iter().all(|&h| IsWindow(h as *mut c_void) != 0) {
                return true;
            }
            std::mem::take(&mut *guard)
        };
        detach_hwnds(&old, 0);
        let mut attached = Vec::with_capacity(hwnds.len());
        for &raw in &hwnds {
            let hwnd = raw as *mut c_void;
            if SetWindowSubclass(hwnd, main_window_subclass_proc, MAIN_SUBCLASS_ID, 0) == 0 {
                detach_hwnds(&attached, 0);
                return false;
            }
            attached.push(raw);
        }
        *WATCHED_HWNDS.lock().unwrap_or_else(PoisonError::into_inner) = attached;
        true
    }
}

/// Whether every `HWND` watched when `ui_tap::MAIN_WINDOW` was learned is still valid.
pub fn main_window_alive() -> bool {
    let watched = WATCHED_HWNDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    // SAFETY: `IsWindow` safely tolerates any handle value.
    !watched.is_empty() && watched.iter().all(|&h| unsafe { IsWindow(h as *mut c_void) != 0 })
}

/// Whether every watched `HWND` is still valid and at least one of them is visible (used before
/// painting/relayout).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn is_main_window_visible() -> bool {
    let watched = WATCHED_HWNDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if watched.is_empty() {
        return false;
    }
    let mut any_visible = false;
    for raw in watched {
        let hwnd = raw as *mut c_void;
        // SAFETY: `IsWindow` and `IsWindowVisible` safely tolerate stale window handles.
        unsafe {
            if IsWindow(hwnd) == 0 {
                return false;
            }
            if IsWindowVisible(hwnd) != 0 {
                any_visible = true;
            }
        }
    }
    any_visible
}

/// Detaches `MAIN_SUBCLASS_ID` from all watched windows (if still valid) and clears the set.
pub fn forget_main_window() {
    let old = std::mem::take(
        &mut *WATCHED_HWNDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
    );
    // SAFETY: `detach_hwnds` checks `IsWindow` before stopping timers and removing the subclass.
    unsafe { detach_hwnds(&old, 0) };
}

/// Preferred live `HWND` for UI-tap messages and timers: a visible watched `HWND` (or any live
/// watched `HWND` if all watched windows are hidden), falling back to `ATTACHED_HWND` before
/// `workspace` has been laid out.
pub(super) fn target_hwnd() -> *mut c_void {
    let watched = WATCHED_HWNDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut fallback_live: *mut c_void = ptr::null_mut();
    for raw in watched {
        let hwnd = raw as *mut c_void;
        // SAFETY: `IsWindow` and `IsWindowVisible` safely tolerate stale handles.
        unsafe {
            if IsWindow(hwnd) != 0 {
                if IsWindowVisible(hwnd) != 0 {
                    return hwnd;
                }
                if fallback_live.is_null() {
                    fallback_live = hwnd;
                }
            }
        }
    }
    if !fallback_live.is_null() {
        return fallback_live;
    }
    let attached = ATTACHED_HWND.load(Ordering::Acquire);
    if attached != 0 {
        let hwnd = attached as *mut c_void;
        // SAFETY: `IsWindow` safely tolerates stale handles.
        if unsafe { IsWindow(hwnd) != 0 } {
            return hwnd;
        }
    }
    ptr::null_mut()
}

/// Posts a call of `ui_tap::on_ui_thread` to the UI thread's window. Returns whether the message
/// is in its queue.
pub fn schedule() -> bool {
    let hwnd = target_hwnd();
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: `target_hwnd` checked `IsWindow`; a window that dies afterwards drops the message,
    // handled by `WM_NCDESTROY` (`forget_window` / `input_window_destroyed`).
    unsafe { PostMessageW(hwnd, WM_PHENCORD_UI_TAP, 0, 0) != 0 }
}

/// Sets the window timer for `ui_tap::on_trailing`. Only the window's own thread can set it.
/// Returns whether it is set.
pub fn schedule_after(delay: Duration) -> bool {
    let hwnd = target_hwnd();
    if hwnd.is_null() {
        return false;
    }
    let ms = u32::try_from(delay.as_millis()).unwrap_or(u32::MAX).max(1);
    // SAFETY: a timer without a procedure on a window of this process; a stale handle or a window
    // of another thread makes `SetTimer` fail.
    unsafe { SetTimer(hwnd, TRAILING_TIMER, ms, ptr::null()) != 0 }
}

/// The trailing timer fired on `hwnd`: Windows timers repeat, so it is stopped first.
pub(super) fn on_timer(hwnd: *mut c_void) {
    stop_timer(hwnd);
    let _ = std::panic::catch_unwind(crate::ui_tap::on_trailing);
}

/// Stops the trailing timer of `hwnd`, if it has one.
pub(super) fn stop_timer(hwnd: *mut c_void) {
    // SAFETY: called on the thread of `hwnd`; a window without the timer makes it fail harmlessly.
    let _ = unsafe { KillTimer(hwnd, TRAILING_TIMER) };
}

/// The thread the loader booted on: Discord's main thread before its entry point, the thread GPUI
/// runs the UI on. Stands for the UI thread until a window shows which one owns it.
pub(super) static BOOT_THREAD: AtomicU32 = AtomicU32::new(0);

pub fn remember_boot_thread() {
    // SAFETY: no arguments, returns the calling thread's id.
    BOOT_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
}

/// Whether the calling thread is another one than Discord's UI thread: the thread of the
/// main/subclassed window, or the boot thread while there is no window.
pub fn off_ui_thread() -> bool {
    let hwnd = target_hwnd();
    // SAFETY: a stale handle yields thread `0`; both calls only read thread ids.
    let (window_thread, current) = unsafe {
        let window_thread = if hwnd.is_null() {
            0
        } else {
            GetWindowThreadProcessId(hwnd, ptr::null_mut())
        };
        (window_thread, GetCurrentThreadId())
    };
    let ui = match window_thread {
        0 => BOOT_THREAD.load(Ordering::Acquire),
        thread => thread,
    };
    ui != 0 && ui != current
}
