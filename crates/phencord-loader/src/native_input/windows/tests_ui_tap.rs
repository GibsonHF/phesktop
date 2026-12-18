//! Real Win32 tests for the dedicated Windows UI-tap main-window lifetime subclass.
//!
//! Runs against the real `host::alive` / `host::tracks_window` / `host::remember` predicates
//! (`set_alive(None)` and `set_tracks_window(None)`), exercising multi-window focus/subclass moves
//! and `WM_NCDESTROY` on both the main window and secondary popout windows.

use std::ffi::c_void;
use std::ptr;
use std::time::{Duration, Instant};

use super::tests::{attached, pump, pump_timers, AppWindow, TestEnv, MAIN_WINDOW, WS_POPUP_VISIBLE};
use crate::ui_tap::refresh_tests;

const WS_POPUP_HIDDEN: u32 = 0x8000_0000;

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn SetActiveWindow(hwnd: *mut c_void) -> *mut c_void;
    fn ShowWindow(hwnd: *mut c_void, cmd_show: i32) -> i32;
}

/// A top-level window on the UI thread representing a secondary Discord popout or hidden window.
struct PopoutWindow(*mut c_void);

impl PopoutWindow {
    fn open() -> Self {
        Self::with_style(WS_POPUP_VISIBLE)
    }

    fn open_hidden() -> Self {
        Self::with_style(WS_POPUP_HIDDEN)
    }

    fn with_style(style: u32) -> Self {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let null = ptr::null_mut();
        // SAFETY: `STATIC` is a system class and `class` is NUL-terminated.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                style,
                0,
                0,
                1,
                1,
                null,
                null,
                null,
                null,
            )
        };
        assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
        Self(hwnd)
    }

    fn activate(&self) {
        // SAFETY: `self.0` is a live window owned by this thread.
        let _ = unsafe { SetActiveWindow(self.0) };
    }

    /// Moves `native_input`'s keyboard subclass onto this popout (as Settings render does while a
    /// popout is active).
    fn take_input_subclass(&self) {
        self.activate();
        crate::native_input::ensure_ui_thread_hook();
        assert_eq!(attached(), self.0, "input subclass moved onto popout");
    }
}

fn setup_real_windows() -> refresh_tests::TapGuard {
    let g = refresh_tests::setup(None, Some(true));
    refresh_tests::set_alive(None);
    refresh_tests::set_tracks_window(None);
    g
}

impl Drop for PopoutWindow {
    fn drop(&mut self) {
        // SAFETY: the window was created by this thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// Runs the real Windows `host::alive` / `host::tracks_window` predicates with `main` destroyed
/// while `popout` holds the moving `native_input` subclass.
fn assert_dead_main_never_relayouted(move_input_subclass: bool, via_tap_off: bool) {
    let _env = TestEnv::acquire();
    let _tap = refresh_tests::setup(None, Some(true));
    refresh_tests::set_alive(None);
    refresh_tests::set_tracks_window(None);

    let main = AppWindow::open();
    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    assert_eq!(refresh_tests::cached_main_window(), MAIN_WINDOW);
    assert!(crate::native_input::ui_tap_window_alive());
    assert!(crate::native_input::is_ui_tap_window_visible());

    if via_tap_off {
        refresh_tests::set_tap(false);
        crate::ui_tap::request_refresh();
        pump();
        assert_eq!(refresh_tests::take_relayouts(), [MAIN_WINDOW]);
        assert_eq!(
            refresh_tests::cached_main_window(),
            MAIN_WINDOW,
            "kept across tap off while main HWND lives"
        );
    }

    let popout = PopoutWindow::open();
    if move_input_subclass {
        popout.take_input_subclass();
    }

    // Main window closes while popout stays open (and may hold the moving input subclass).
    drop(main);
    pump();
    assert_eq!(
        refresh_tests::cached_main_window(),
        0,
        "dedicated WM_NCDESTROY must forget MAIN_WINDOW even when input subclass moved"
    );
    assert!(!crate::native_input::ui_tap_window_alive());
    assert!(!crate::native_input::is_ui_tap_window_visible());

    // Switching tap back on (or requesting refresh while on) must never touch the dead pointer.
    refresh_tests::set_tap(true);
    crate::ui_tap::request_refresh();
    pump();
    assert!(
        refresh_tests::take_relayouts().is_empty(),
        "dead main window must never be relayouted"
    );

    // Closing the popout afterwards is harmless, and a newly opened main window gets the refresh.
    drop(popout);
    pump();
    let _reopened = AppWindow::open();
    refresh_tests::saw_window(MAIN_WINDOW + 1);
    pump();
    assert_eq!(refresh_tests::take_relayouts(), [MAIN_WINDOW + 1]);
}

#[test]
fn ui_tap_window_destroyed_while_tap_off_is_forgotten_before_switch_on() {
    assert_dead_main_never_relayouted(false, true);
}

#[test]
fn ui_tap_dead_main_is_forgotten_after_tap_off_even_when_input_subclass_moved_to_popout() {
    assert_dead_main_never_relayouted(true, true);
}

#[test]
fn ui_tap_dead_main_is_forgotten_while_tap_on_even_when_input_subclass_moved_to_popout() {
    assert_dead_main_never_relayouted(true, false);
}

#[test]
fn ui_tap_popout_close_preserves_live_main_window_and_queued_relayout() {
    let _env = TestEnv::acquire();
    let _tap = refresh_tests::setup(None, Some(true));
    refresh_tests::set_alive(None);
    refresh_tests::set_tracks_window(None);

    let main = AppWindow::open();
    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);

    let popout = PopoutWindow::open();
    popout.take_input_subclass();

    // Queue a relayout of the live main window, then destroy the popout before pumping messages.
    crate::ui_tap::request_refresh();
    drop(popout);
    pump();

    assert_eq!(
        refresh_tests::cached_main_window(),
        MAIN_WINDOW,
        "destroying popout must never clear MAIN_WINDOW of the live main window"
    );
    assert!(crate::native_input::ui_tap_window_alive());
    assert_eq!(
        refresh_tests::take_relayouts(),
        [MAIN_WINDOW],
        "queued relayout on MAIN_HWND must survive popout close"
    );

    // Even with ATTACHED_HWND cleared (no input subclass), off/on config switch relayouts at once.
    assert!(attached().is_null());
    refresh_tests::set_tap(false);
    crate::ui_tap::request_refresh();
    pump();
    assert_eq!(refresh_tests::take_relayouts(), [MAIN_WINDOW]);
    refresh_tests::set_tap(true);
    crate::ui_tap::request_refresh();
    pump();
    assert_eq!(refresh_tests::take_relayouts(), [MAIN_WINDOW]);

    drop(main);
    pump();
    assert_eq!(refresh_tests::cached_main_window(), 0);
}

#[test]
fn ui_tap_real_windows_predicate_does_not_cache_without_live_hwnd() {
    let _env = TestEnv::acquire();
    let _tap = refresh_tests::setup(None, Some(true));
    refresh_tests::set_alive(None);
    refresh_tests::set_tracks_window(None);

    refresh_tests::set_tap(true);
    crate::ui_tap::request_refresh();
    refresh_tests::saw_window(MAIN_WINDOW);
    assert_eq!(
        refresh_tests::cached_main_window(),
        0,
        "must not cache MAIN_WINDOW when no live UI-thread HWND can be watched"
    );
    assert!(!crate::native_input::ui_tap_window_alive());
}

/// P1: main window learned while a secondary popout is active still forgets dead main on close.
#[test]
fn ui_tap_learned_while_popout_active_still_forgets_dead_main() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let main = AppWindow::open();
    let pop = PopoutWindow::open();
    pop.activate();

    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    assert_eq!(refresh_tests::cached_main_window(), MAIN_WINDOW);

    drop(main);
    pump();
    assert_eq!(refresh_tests::cached_main_window(), 0, "dead main forgotten");
    crate::ui_tap::request_refresh();
    pump();
    assert!(
        refresh_tests::take_relayouts().is_empty(),
        "dead main must never be relayouted"
    );

    drop(pop);
    pump();
}

/// P1b: when popout was already open at learn time, closing popout forgets conservatively (never
/// risking a UAF if popout owned `MAIN_WINDOW`) and preserves the queued relayout via
/// `REFRESH_WANTED` so the surviving main window runs it on its next `workspace` sighting.
#[test]
fn ui_tap_watched_popout_close_forgets_and_preserves_relayout_until_resight() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let main = AppWindow::open();
    let pop = PopoutWindow::open();
    pop.activate();

    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    crate::ui_tap::request_refresh();

    drop(pop);
    pump();
    assert_eq!(
        refresh_tests::cached_main_window(),
        0,
        "conservative tracking drops MAIN_WINDOW when any watched HWND dies"
    );
    assert!(
        refresh_tests::take_relayouts().is_empty(),
        "must not touch unverified window pointer after watched HWND closes"
    );

    // Surviving main window re-learns on next `workspace` layout and gets the preserved refresh.
    refresh_tests::saw_window(MAIN_WINDOW);
    pump();
    assert_eq!(refresh_tests::cached_main_window(), MAIN_WINDOW);
    assert_eq!(
        refresh_tests::take_relayouts(),
        [MAIN_WINDOW],
        "queued relayout must survive watched popout close via REFRESH_WANTED"
    );

    drop(main);
    pump();
}

/// P2: a second workspace window learned while the first window is active is forgotten when its
/// own HWND closes, never touching the dead pointer.
#[test]
fn ui_tap_second_workspace_window_forgotten_when_its_hwnd_closes() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let second = PopoutWindow::open();
    let main = AppWindow::open();
    // SAFETY: `main.0` is a live window on this thread.
    let _ = unsafe { SetActiveWindow(main.0) };

    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    refresh_tests::saw_window(MAIN_WINDOW + 0x10);
    assert_eq!(refresh_tests::cached_main_window(), MAIN_WINDOW + 0x10);

    drop(second);
    pump();
    assert_eq!(refresh_tests::cached_main_window(), 0);
    crate::ui_tap::request_refresh();
    pump();
    assert!(
        refresh_tests::take_relayouts().is_empty(),
        "dead second workspace window must never be relayouted"
    );

    // Surviving main window still recovers on next `workspace` layout.
    refresh_tests::saw_window(MAIN_WINDOW);
    pump();
    assert_eq!(refresh_tests::take_relayouts(), [MAIN_WINDOW]);

    drop(main);
    pump();
}

/// P3 (catches WM5): trailing timer on a watched main window survives `native_input` moving its
/// keyboard subclass onto a popout opened afterwards.
#[test]
fn ui_tap_trailing_timer_survives_input_subclass_move_to_popout() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let main = AppWindow::open();
    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);

    let t0 = Instant::now();
    refresh_tests::learned_at(t0);
    pump();
    refresh_tests::learned_at(t0 + Duration::from_millis(240));

    let pop = PopoutWindow::open();
    pop.take_input_subclass();

    let timers = pump_timers(Duration::from_millis(600));
    let relayouts = refresh_tests::take_relayouts();
    let main_hwnd = main.0;
    drop(pop);
    drop(main);
    pump();
    assert_eq!(timers, [main_hwnd], "main window's trailing timer must stay armed");
    assert_eq!(relayouts, [MAIN_WINDOW, MAIN_WINDOW]);
}

/// P4 (catches WM4): when no watched UI-tap window exists yet, work queued on the dying fallback
/// `ATTACHED_HWND` becomes `REFRESH_WANTED` instead of being lost.
#[test]
fn ui_tap_input_destroyed_without_watched_window_preserves_refresh_wanted() {
    let _env = TestEnv::acquire();
    let _tap = refresh_tests::setup(None, Some(true));
    let app = AppWindow::open();
    refresh_tests::set_main_window(MAIN_WINDOW);
    crate::ui_tap::request_refresh();

    drop(app);
    pump();
    assert!(refresh_tests::take_relayouts().is_empty());

    let _reopened = AppWindow::open();
    refresh_tests::saw_window(MAIN_WINDOW);
    pump();
    assert_eq!(
        refresh_tests::take_relayouts(),
        [MAIN_WINDOW],
        "queued refresh must survive fallback input-window destruction via REFRESH_WANTED"
    );
}

/// P5 (catches WM7): real Windows `host::alive() == false` skips relayout and clears `MAIN_WINDOW`.
#[test]
fn ui_tap_real_alive_false_skips_relayout_and_clears_cached_window() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let main = AppWindow::open();
    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    assert_eq!(refresh_tests::cached_main_window(), MAIN_WINDOW);

    crate::native_input::forget_ui_tap_window();
    crate::ui_tap::request_refresh();
    pump();
    assert!(refresh_tests::take_relayouts().is_empty());
    assert_eq!(refresh_tests::cached_main_window(), 0);

    drop(main);
    pump();
}

/// Catches WM14: `settings::is_host_window_alive()` checks watched UI-tap windows, not
/// `ATTACHED_HWND`.
#[test]
fn ui_tap_host_window_alive_checks_watched_windows_not_attached_hwnd() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let main = AppWindow::open();
    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    assert!(crate::settings::is_host_window_alive());

    // Move `ATTACHED_HWND` to a popout, then hide that popout: `is_hwnd_alive()` is false, while
    // the watched main window is still live and visible.
    let pop = PopoutWindow::open();
    pop.take_input_subclass();
    // SAFETY: `pop.0` is a live window owned by this thread (`SW_HIDE = 0`).
    let _ = unsafe { ShowWindow(pop.0, 0) };
    assert!(!crate::native_input::is_hwnd_alive());
    assert!(
        crate::settings::is_host_window_alive(),
        "visible watched main window must stay alive even when ATTACHED_HWND is hidden"
    );

    // Show popout again (`SW_SHOW = 5`) and close main: `ATTACHED_HWND` is visible, watched is empty.
    // SAFETY: `pop.0` is a live window owned by this thread.
    let _ = unsafe { ShowWindow(pop.0, 5) };
    drop(main);
    pump();
    assert!(crate::native_input::is_hwnd_alive());
    assert!(
        !crate::settings::is_host_window_alive(),
        "must be false once watched main window closed even while ATTACHED_HWND is visible"
    );

    drop(pop);
    pump();
}

/// Verifies `EnumThreadWindows` includes hidden UI-thread windows too.
#[test]
fn ui_tap_watches_hidden_ui_thread_windows_too() {
    let _env = TestEnv::acquire();
    let _tap = setup_real_windows();
    let hidden = PopoutWindow::open_hidden();

    refresh_tests::set_tap(true);
    refresh_tests::saw_window(MAIN_WINDOW);
    assert_eq!(refresh_tests::cached_main_window(), MAIN_WINDOW);
    assert!(crate::native_input::ui_tap_window_alive());
    assert!(!crate::native_input::is_ui_tap_window_visible());

    drop(hidden);
    pump();
    assert_eq!(refresh_tests::cached_main_window(), 0);
    assert!(!crate::native_input::ui_tap_window_alive());
}
