//! Window/entity capture, liveness validation, and UI refresh helpers for User Settings.

use std::ffi::c_void;
use std::sync::atomic::Ordering;

use super::{
    APP_NOTIFY, OPEN, ORIG_OVERLAY, SETTINGS_APP_PTR, SETTINGS_ENTITY_GEN, SETTINGS_ENTITY_IDX,
    SETTINGS_WINDOW_PTR, WINDOW_REFRESH,
};

/// Captures `*mut gpui::App` (`[cx + 0]`) and `HostState`'s `EntityId` (`[cx + 8]`) from `cx: &mut Context<HostState>`.
pub(super) unsafe fn capture_entity(cx: *mut c_void) {
    if cx.is_null() {
        return;
    }
    // SAFETY: Caller passes Discord's live `&mut Context<HostState>` (`app` at +0, `EntityId` at +8).
    let (app, (gen, idx)) = unsafe {
        (
            *(cx.cast::<usize>()),
            *(cx.cast::<u8>().add(8).cast::<(u32, u32)>()),
        )
    };
    if app != 0 {
        SETTINGS_APP_PTR.store(app, Ordering::Release);
        crate::actions::record_app_ptr_if_unknown(app as *const c_void, "settings");
    }
    SETTINGS_ENTITY_GEN.store(gen, Ordering::Release);
    SETTINGS_ENTITY_IDX.store(idx, Ordering::Release);
}

pub(super) fn capture_window(window: *mut c_void) {
    if !window.is_null() {
        SETTINGS_WINDOW_PTR.store(window as usize, Ordering::Release);
        crate::native_input::ensure_ui_thread_hook();
    }
}

/// Returns `true` when Phencord Settings is currently open in Discord's User Settings view.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn set_open_for_tests(open: bool) {
    OPEN.store(open, Ordering::Release);
}

#[cfg(target_os = "macos")]
fn is_window_alive() -> bool {
    use std::ffi::c_char;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    // SAFETY: Queries AppKit `NSApplication.sharedApplication.windows` on the UI thread via verified ObjC selectors.
    unsafe {
        let cls = objc_getClass(c"NSApplication".as_ptr());
        if cls.is_null() {
            return false;
        }
        let msg0_ptr = std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
        >(objc_msgSend as *const ());
        let msg0_usize = std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize,
        >(objc_msgSend as *const ());
        let msg0_bool = std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void) -> u8,
        >(objc_msgSend as *const ());
        let msg1_usize_ptr = std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
        >(objc_msgSend as *const ());

        let app = msg0_ptr(cls, sel_registerName(c"sharedApplication".as_ptr()));
        if app.is_null() {
            return false;
        }
        let windows = msg0_ptr(app, sel_registerName(c"windows".as_ptr()));
        if windows.is_null() {
            return false;
        }
        let count = msg0_usize(windows, sel_registerName(c"count".as_ptr()));
        if count == 0 {
            return false;
        }
        let is_vis = sel_registerName(c"isVisible".as_ptr());
        let key_win = msg0_ptr(app, sel_registerName(c"keyWindow".as_ptr()));
        if !key_win.is_null() && msg0_bool(key_win, is_vis) != 0 {
            return true;
        }
        let obj_at = sel_registerName(c"objectAtIndex:".as_ptr());
        for i in 0..count {
            let win = msg1_usize_ptr(windows, obj_at, i);
            if !win.is_null() && msg0_bool(win, is_vis) != 0 {
                return true;
            }
        }
        false
    }
}

#[cfg(target_os = "windows")]
fn is_window_alive() -> bool {
    crate::native_input::is_hwnd_alive()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn is_window_alive() -> bool {
    true
}

fn invalidate_cached_window() {
    SETTINGS_WINDOW_PTR.store(0, Ordering::Release);
    OPEN.store(false, Ordering::Release);
    crate::native_input::blur();
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
unsafe fn window_invalidator_unborrowed(window: *mut c_void) -> bool {
    if window.is_null() {
        return false;
    }
    let Some(wr) = WINDOW_REFRESH.get() else {
        return false;
    };
    // SAFETY: `window` is the validated live `gpui::Window` pointer and `invalidator_off` is verified by sigscan.
    let inv = unsafe {
        window
            .cast::<u8>()
            .add(wr.invalidator_off)
            .cast::<*mut c_void>()
            .read_unaligned()
    };
    if inv.is_null() {
        return false;
    }
    // SAFETY: `inv` is a non-null `Arc<RefCell<WindowInvalidatorInner>>`; borrow counter is at `+0x10`.
    let borrow = unsafe { inv.cast::<u8>().add(0x10).cast::<usize>().read_unaligned() };
    borrow == 0
}

/// Returns `true` when the outer User Settings overlay render hook is active,
/// enabling floating modal popups layered above the full dimmed Settings window.
pub fn has_overlay_hook() -> bool {
    ORIG_OVERLAY.load(Ordering::Acquire) != 0
}

/// Marks the live GPUI `Window` dirty so outer views (including `overlay_detour`) re-render immediately.
pub fn refresh_window(window: *mut c_void) {
    if window.is_null() || !is_open() {
        return;
    }
    let expected = SETTINGS_WINDOW_PTR.load(Ordering::Acquire);
    if expected == 0 || window as usize != expected {
        return;
    }
    if !is_window_alive() {
        invalidate_cached_window();
        return;
    }
    let Some(wr) = WINDOW_REFRESH.get() else {
        return;
    };
    // SAFETY: `window` matches the live captured Settings window, `is_window_alive()` passed,
    // and we verify `RefCell` borrow == 0 before mutating `refreshing` and invoking `set_dirty`.
    unsafe {
        let inv = window
            .cast::<u8>()
            .add(wr.invalidator_off)
            .cast::<*mut c_void>()
            .read_unaligned();
        if inv.is_null() {
            return;
        }
        // Only touch `WindowInvalidator` when its `RefCell` borrow counter is zero (unborrowed).
        let borrow = inv.cast::<u8>().add(0x10).cast::<usize>().read_unaligned();
        if borrow != 0 {
            return;
        }
        let state = *inv.cast::<u8>().add(0x70);
        if state != 1 && state != 2 {
            *window.cast::<u8>().add(wr.refreshing_off) = 1;
            (wr.set_dirty)(inv, 1);
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn is_host_window_alive() -> bool {
    crate::native_input::is_ui_tap_window_visible()
}

#[cfg(not(target_os = "windows"))]
fn is_host_window_alive() -> bool {
    is_window_alive()
}

/// Marks any live Discord window dirty with `refreshing` set, so that every view renders and lays
/// out again, cached ones included (the UI tap uses it for the main window). Must run on the UI
/// thread with a window GPUI has not dropped since it was laid out: the UI tap proves that on
/// macOS (`ui_tap::mac_window`) and tracks the main window's own `HWND` on Windows. Returns
/// `false` when the window is busy or gone and nothing happened.
pub fn refresh_host_window(window: *mut c_void) -> bool {
    if window.is_null() || !is_host_window_alive() {
        return false;
    }
    let Some(wr) = WINDOW_REFRESH.get() else {
        return false;
    };
    // SAFETY: the caller passes a window Discord laid out and did not drop since (see above); the
    // invalidator is only touched while its `RefCell` is not borrowed, as in `refresh_window`.
    unsafe {
        let inv = window
            .cast::<u8>()
            .add(wr.invalidator_off)
            .cast::<*mut c_void>()
            .read_unaligned();
        if inv.is_null() || inv.cast::<u8>().add(0x10).cast::<usize>().read_unaligned() != 0 {
            return false;
        }
        let state = *inv.cast::<u8>().add(0x70);
        if state == 1 || state == 2 {
            return false;
        }
        *window.cast::<u8>().add(wr.refreshing_off) = 1;
        (wr.set_dirty)(inv, 1);
    }
    true
}

/// Immediately invalidates Discord's User Settings view from any GPUI click/switch callback.
pub fn notify_app(app: *mut c_void) {
    if app.is_null() {
        return;
    }
    let expected_app = SETTINGS_APP_PTR.load(Ordering::Acquire);
    if expected_app == 0 || app as usize != expected_app {
        log::warn!(
            "settings: skipped App::notify due to app ptr mismatch (got={:#x}, expected={:#x})",
            app as usize,
            expected_app
        );
        return;
    }
    if SETTINGS_WINDOW_PTR.load(Ordering::Acquire) == 0 {
        return;
    }
    if !is_window_alive() {
        invalidate_cached_window();
        return;
    }
    let idx = SETTINGS_ENTITY_IDX.load(Ordering::Acquire);
    if idx == u32::MAX {
        return;
    }
    let gen = SETTINGS_ENTITY_GEN.load(Ordering::Acquire);
    if let Some(notify) = APP_NOTIFY.get().copied() {
        // SAFETY: `app` matches the live captured `gpui::App` pointer and `is_window_alive()` passed.
        unsafe { notify(app, gen, idx) };
    }
}

/// Refreshes both the User Settings entity and the outer GPUI `Window` from the main thread
/// (used by native OS keyboard input hooks where no `window`/`app` argument is passed).
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub fn refresh_cached_ui() {
    if !is_open() {
        return;
    }
    let app = SETTINGS_APP_PTR.load(Ordering::Acquire) as *mut c_void;
    let win = SETTINGS_WINDOW_PTR.load(Ordering::Acquire) as *mut c_void;
    if win.is_null() {
        return;
    }
    if !is_window_alive() {
        invalidate_cached_window();
        return;
    }
    // Never call `App::notify` from async main-queue callbacks while `WindowInvalidator` is borrowed.
    // SAFETY: `win` is non-null, alive, and matches the captured GPUI `Window`.
    if WINDOW_REFRESH.get().is_some() && !unsafe { window_invalidator_unborrowed(win) } {
        return;
    }
    if !app.is_null() {
        notify_app(app);
    }
    refresh_window(win);
}
