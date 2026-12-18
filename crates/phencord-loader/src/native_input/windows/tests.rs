//! Real Win32 key messages through a GPUI-like loop on a real window.
//!
//! GPUI runs key bindings on the message `GetMessageW` returned, before `DispatchMessageW`, so the
//! tests check that message and not what reaches the window procedure.

use std::sync::{MutexGuard, PoisonError};

use phencord_common::PhencordConfig;

use super::*;

const PM_REMOVE: u32 = 0x0001;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_KEYLAST: u32 = 0x0109;
pub(super) const WS_POPUP_VISIBLE: u32 = 0x9000_0000;
const WH_GETMESSAGE: i32 = 3;
const VK_F1: usize = 0x70;

type HookProc = unsafe extern "system" fn(code: i32, wparam: usize, lparam: isize) -> isize;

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
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn SetWindowsHookExW(id: i32, proc: HookProc, module: *mut c_void, thread: u32) -> *mut c_void;
    fn UnhookWindowsHookEx(hook: *mut c_void) -> i32;
}

/// Serializes the global input, theme and plugin state, and leaves `NoF1` off afterwards.
pub(super) struct TestEnv {
    _input: MutexGuard<'static, ()>,
    _theme: MutexGuard<'static, ()>,
}

impl TestEnv {
    pub(super) fn acquire() -> Self {
        Self {
            _input: crate::native_input::INPUT_TEST_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            _theme: crate::plugins::api::THEME_TEST_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        }
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        set_no_f1(false);
        crate::plugins::reset_for_tests();
    }
}

fn set_no_f1(enabled: bool) {
    let mut cfg = PhencordConfig::default();
    cfg.plugins.insert("noF1".to_owned(), enabled);
    crate::plugins::apply_config(&cfg);
}

/// Stands in for Discord's window; the test thread is its UI thread.
pub(super) struct AppWindow(pub(super) *mut c_void);

impl AppWindow {
    pub(super) fn open() -> Self {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let null = ptr::null_mut();
        // SAFETY: `STATIC` is a system class and `class` is NUL-terminated.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP_VISIBLE,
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
        ensure_attached_on_ui_thread();
        assert_eq!(attached(), hwnd);
        Self(hwnd)
    }

    /// Posts a key message and returns the key messages the app gets before dispatching them.
    fn press(&self, message: u32, key: usize) -> Vec<(u32, usize)> {
        let mut seen = Vec::new();
        let mut msg = Msg::zeroed();
        // SAFETY: Pumps this thread's own queue into `msg`, which outlives every call.
        unsafe {
            assert_ne!(PostMessageW(self.0, message, key, 0), 0);
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if (WM_KEYDOWN..=WM_KEYLAST).contains(&msg.message) {
                    seen.push((msg.message, msg.wparam));
                }
                let _ = DispatchMessageW(&msg);
            }
        }
        seen
    }
}

impl Drop for AppWindow {
    fn drop(&mut self) {
        // SAFETY: The window was created by this thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

pub(super) fn attached() -> *mut c_void {
    ATTACHED_HWND.load(Ordering::Acquire) as *mut c_void
}

#[test]
fn no_f1_hides_only_f1_and_only_while_enabled() {
    let _env = TestEnv::acquire();
    let app = AppWindow::open();
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), [(WM_KEYDOWN, VK_F1)]);

    set_no_f1(true);
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), []);
    assert_eq!(app.press(WM_SYSKEYDOWN, VK_F1), []);
    assert_eq!(app.press(WM_KEYDOWN, VK_A), [(WM_KEYDOWN, VK_A)]);

    set_no_f1(false);
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), [(WM_KEYDOWN, VK_F1)]);
}

#[test]
fn no_f1_enabled_at_boot_covers_windows_opened_later() {
    let _env = TestEnv::acquire();
    set_no_f1(true);
    let app = AppWindow::open();
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), []);

    // Discord closes to tray and reopens with a new window on the same thread.
    drop(app);
    let app = AppWindow::open();
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), []);

    // A second hook stacked by the reopened window would survive this.
    set_no_f1(false);
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), [(WM_KEYDOWN, VK_F1)]);
}

#[test]
fn no_f1_toggled_by_the_config_watcher_reaches_the_ui_thread() {
    let _env = TestEnv::acquire();
    let app = AppWindow::open();

    std::thread::spawn(|| set_no_f1(true)).join().unwrap();
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), []);

    std::thread::spawn(|| set_no_f1(false)).join().unwrap();
    assert_eq!(app.press(WM_KEYDOWN, VK_F1), [(WM_KEYDOWN, VK_F1)]);
}

#[test]
fn no_f1_passes_messages_on_to_other_hooks() {
    thread_local! {
        static SEEN: Cell<u32> = const { Cell::new(0) };
    }
    unsafe extern "system" fn other_hook(_code: i32, _wparam: usize, _lparam: isize) -> isize {
        SEEN.set(SEEN.get() + 1);
        0
    }

    let _env = TestEnv::acquire();
    let app = AppWindow::open();
    // SAFETY: Hooks this thread with a procedure from this binary; removed before the test ends.
    let other = unsafe {
        SetWindowsHookExW(
            WH_GETMESSAGE,
            other_hook,
            ptr::null_mut(),
            GetCurrentThreadId(),
        )
    };
    assert!(!other.is_null(), "{}", std::io::Error::last_os_error());

    set_no_f1(true);
    SEEN.set(0);
    let _ = app.press(WM_KEYDOWN, VK_F1);
    assert_ne!(SEEN.get(), 0);
    // SAFETY: `other` is the live hook installed above.
    let _ = unsafe { UnhookWindowsHookEx(other) };
}

/// Dispatches every message queued for this thread.
pub(super) fn pump() {
    let mut msg = Msg::zeroed();
    // SAFETY: Pumps this thread's own queue into `msg`, which outlives every call.
    unsafe {
        while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            let _ = DispatchMessageW(&msg);
        }
    }
}

pub(super) const MAIN_WINDOW: usize = 0x1000;

#[test]
fn ui_tap_requests_need_a_window_to_go_to() {
    let _env = TestEnv::acquire();
    assert!(attached().is_null());
    assert!(!ui_tap::schedule());
    let app = AppWindow::open();
    assert!(ui_tap::schedule());
    drop(app);
    assert!(!ui_tap::schedule());
    pump();
}

#[test]
fn ui_tap_request_lost_with_its_window_does_not_block_the_next_one() {
    let _env = TestEnv::acquire();
    let _tap = crate::ui_tap::refresh_tests::setup(None, Some(true));
    let app = AppWindow::open();
    crate::ui_tap::refresh_tests::set_main_window(MAIN_WINDOW);
    crate::ui_tap::request_refresh();
    drop(app);
    pump();
    assert!(crate::ui_tap::refresh_tests::take_relayouts().is_empty());

    let _app = AppWindow::open();
    crate::ui_tap::refresh_tests::set_main_window(MAIN_WINDOW);
    crate::ui_tap::request_refresh();
    pump();
    assert_eq!(
        crate::ui_tap::refresh_tests::take_relayouts(),
        [MAIN_WINDOW]
    );
}

#[test]
fn ui_tap_request_follows_the_subclass_to_a_new_window() {
    let _env = TestEnv::acquire();
    let _tap = crate::ui_tap::refresh_tests::setup(None, Some(true));
    let first = AppWindow::open();
    crate::ui_tap::refresh_tests::set_main_window(MAIN_WINDOW);
    crate::ui_tap::request_refresh();
    // The subclass moves before the UI thread reads its queue.
    let second = AppWindow::open();
    pump();
    assert_eq!(
        crate::ui_tap::refresh_tests::take_relayouts(),
        [MAIN_WINDOW]
    );
    drop(second);
    drop(first);
    pump();
}

#[test]
fn ui_tap_patches_only_on_the_ui_thread() {
    let _env = TestEnv::acquire();
    let elsewhere = || std::thread::spawn(ui_tap::off_ui_thread).join().unwrap();
    ui_tap::BOOT_THREAD.store(0, Ordering::Release);
    assert!(
        !ui_tap::off_ui_thread() && !elsewhere(),
        "no UI thread known"
    );

    // SAFETY: without UI tap signatures `init` only notes the thread it runs on.
    unsafe { crate::ui_tap::init(0, &phencord_sigscan::GpuiSigs::default()) };
    assert!(!ui_tap::off_ui_thread());
    assert!(elsewhere(), "the boot thread stands for the UI thread");

    // SAFETY: returns the calling thread's id.
    let gone = std::thread::spawn(|| unsafe { GetCurrentThreadId() })
        .join()
        .unwrap();
    ui_tap::BOOT_THREAD.store(gone, Ordering::Release);
    let app = AppWindow::open();
    assert!(!ui_tap::off_ui_thread(), "the window tells the UI thread");
    assert!(elsewhere());
    drop(app);
    pump();
    ui_tap::BOOT_THREAD.store(0, Ordering::Release);
}

/// Dispatches this thread's messages for `wait`; returns the windows that got the trailing timer.
pub(super) fn pump_timers(wait: std::time::Duration) -> Vec<*mut c_void> {
    let mut timers = Vec::new();
    let until = std::time::Instant::now() + wait;
    let mut msg = Msg::zeroed();
    while std::time::Instant::now() < until {
        // SAFETY: Pumps this thread's own queue into `msg`, which outlives every call.
        while unsafe { PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == ui_tap::WM_TIMER && msg.wparam == ui_tap::TRAILING_TIMER {
                timers.push(msg.hwnd);
            }
            // SAFETY: `msg` was just filled in by `PeekMessageW`.
            let _ = unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    timers
}

#[test]
fn ui_tap_trailing_relayout_comes_once_from_the_window_timer() {
    let _env = TestEnv::acquire();
    let _tap = crate::ui_tap::refresh_tests::setup(None, Some(true));
    let app = AppWindow::open();
    crate::ui_tap::refresh_tests::set_main_window(MAIN_WINDOW);
    let t0 = std::time::Instant::now();
    crate::ui_tap::refresh_tests::learned_at(t0);
    pump();
    crate::ui_tap::refresh_tests::learned_at(t0 + std::time::Duration::from_millis(240));
    let timers = pump_timers(std::time::Duration::from_millis(300));
    assert_eq!(timers, [app.0], "one timer message");
    assert_eq!(
        crate::ui_tap::refresh_tests::take_relayouts(),
        [MAIN_WINDOW, MAIN_WINDOW]
    );
}

#[test]
fn ui_tap_trailing_timer_follows_the_subclass_to_a_new_window() {
    let _env = TestEnv::acquire();
    let _tap = crate::ui_tap::refresh_tests::setup(None, Some(true));
    let first = AppWindow::open();
    crate::ui_tap::refresh_tests::set_main_window(MAIN_WINDOW);
    let t0 = std::time::Instant::now();
    crate::ui_tap::refresh_tests::learned_at(t0);
    pump();
    crate::ui_tap::refresh_tests::learned_at(t0 + std::time::Duration::from_millis(240));
    let second = AppWindow::open();
    let timers = pump_timers(std::time::Duration::from_millis(600));
    assert_eq!(timers, [second.0], "the first window's timer is stopped");
    assert_eq!(
        crate::ui_tap::refresh_tests::take_relayouts(),
        [MAIN_WINDOW, MAIN_WINDOW]
    );
    drop(second);
    drop(first);
    pump();
}
