//! Native in-Discord keyboard input capture for Phencord's GPUI text fields.
//!
//! When a Phencord text input (such as FakeNitro's Hyper Link Text, Online Theme URL,
//! or Cloud Backend URL) is focused, intercepts keystrokes directly on the app main thread
//! so typing, Backspace, Enter, Escape, and Cmd/Ctrl+A/C/V/X work 100% natively inside
//! Discord with zero external browser panel and zero keystroke leakage to Discord behind it.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux_wait_hook;
#[cfg(target_os = "macos")]
mod macos;
mod state;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::INPUT_TEST_LOCK;
#[cfg(target_os = "windows")]
mod windows;

#[allow(unused_imports)]
pub use state::{active_plugin_setting, has_any_focus, MAX_INPUT_BYTES};
pub use state::{
    blur, clear_field_if_focused, display_plugin_setting, display_value, focus,
    focus_plugin_setting, is_focused, is_plugin_setting_focused, is_select_all,
    plugin_search_query, InputField,
};

/// Installs the OS-native main-thread keyboard monitor once at loader startup.
pub fn install() {
    #[cfg(target_os = "macos")]
    macos::install();
    #[cfg(target_os = "windows")]
    windows::install();
}

/// Ensures the OS UI-thread keyboard/refresh hook is attached to the live host window.
pub fn ensure_ui_thread_hook() {
    #[cfg(target_os = "windows")]
    windows::ensure_attached_on_ui_thread();
}

/// Applies a `NoF1` plugin toggle to the Windows message hook (macOS checks the plugin per event).
pub fn sync_no_f1() {
    #[cfg(target_os = "windows")]
    windows::no_f1::sync();
}

/// Fast-path check used on Windows UI hooks to attach the window subclass on the first frame.
#[cfg(target_os = "windows")]
pub fn needs_ui_attach() -> bool {
    windows::needs_attach()
}

/// Reports whether the tracked Windows host `HWND` is still valid and visible.
#[cfg(target_os = "windows")]
pub fn is_hwnd_alive() -> bool {
    windows::is_hwnd_alive()
}

/// Binds the dedicated UI-tap lifetime subclass to the main window's `HWND`.
#[cfg(target_os = "windows")]
pub fn remember_ui_tap_window() -> bool {
    windows::ui_tap::remember_main_window()
}

/// Reports whether the `HWND` `ui_tap::MAIN_WINDOW` was learned from is still tracked and valid.
#[cfg(target_os = "windows")]
pub fn ui_tap_window_alive() -> bool {
    windows::ui_tap::main_window_alive()
}

/// Reports whether the tracked UI-tap main window `HWND` is valid and visible.
#[cfg(target_os = "windows")]
pub fn is_ui_tap_window_visible() -> bool {
    windows::ui_tap::is_main_window_visible()
}

/// Detaches the dedicated UI-tap lifetime subclass and clears `MAIN_HWND`.
#[cfg(target_os = "windows")]
pub fn forget_ui_tap_window() {
    windows::ui_tap::forget_main_window();
}

/// Returns the tracked Windows host `HWND` (or null if not yet attached).
#[cfg(all(target_os = "windows", not(test)))]
pub fn attached_hwnd() -> *mut std::ffi::c_void {
    windows::attached_hwnd()
}

/// Puts `text` on the system clipboard for a button in Phencord's Settings. `false` where
/// Phencord has no clipboard access (Linux).
pub fn copy_text(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    // SAFETY: `write_clipboard` checks every Objective-C object it gets before using it.
    unsafe {
        macos::write_clipboard(text)
    };
    #[cfg(all(target_os = "windows", not(test)))]
    // SAFETY: `write_clipboard` opens the clipboard for Discord's window and checks every call.
    unsafe {
        windows::write_clipboard(windows::attached_hwnd(), text)
    };
    let _ = text;
    cfg!(any(
        target_os = "macos",
        all(target_os = "windows", not(test))
    ))
}

/// Safely dispatches a Settings UI repaint onto the app main thread from any worker thread.
pub fn schedule_ui_refresh() {
    #[cfg(target_os = "macos")]
    macos::schedule_ui_refresh();
    #[cfg(target_os = "windows")]
    windows::schedule_ui_refresh();
    #[cfg(target_os = "linux")]
    linux::schedule_ui_refresh();
}

/// Runs `ui_tap::on_trailing` on Discord's UI thread after `delay`. Call it on the UI thread.
/// Returns whether the call will come.
pub fn schedule_ui_tap_after(delay: std::time::Duration) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::schedule_ui_tap_after(delay)
    }
    #[cfg(target_os = "windows")]
    {
        windows::ui_tap::schedule_after(delay)
    }
    #[cfg(target_os = "linux")]
    {
        linux::schedule_ui_tap_after(delay)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = delay;
        false
    }
}

/// Whether the calling thread must leave patching Discord's UI code to the UI thread: Windows
/// patches without stopping threads (`ui_tap::sync`). Called on the boot thread
/// [`remember_boot_thread`] first.
pub fn off_ui_thread() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::ui_tap::off_ui_thread()
    }
    #[cfg(target_os = "linux")]
    {
        linux::off_ui_thread()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Notes the calling thread, the one the loader boots on, as Discord's UI thread for
/// [`off_ui_thread`] until a window shows it.
pub fn remember_boot_thread() {
    #[cfg(target_os = "windows")]
    windows::ui_tap::remember_boot_thread();
    #[cfg(target_os = "linux")]
    linux::remember_ui_thread();
}

/// Runs `ui_tap::on_ui_thread` on the app main thread, from any thread. Returns whether the call
/// is on its way (`false` without a UI thread to reach).
pub fn schedule_ui_tap() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::schedule_ui_tap()
    }
    #[cfg(target_os = "windows")]
    {
        windows::ui_tap::schedule()
    }
    #[cfg(target_os = "linux")]
    {
        linux::schedule_ui_tap()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Runs `actions::on_ui_thread` on the app main thread, from any thread. Returns `false`
/// before the UI thread is known (Linux) or before a Windows host window is attached.
pub fn schedule_actions() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::schedule_actions()
    }
    #[cfg(target_os = "windows")]
    {
        windows::actions::schedule()
    }
    #[cfg(target_os = "linux")]
    {
        linux::schedule_actions()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Runs `actions::on_ui_thread` on Discord's UI thread after `delay` (busy-borrow back-off).
pub fn schedule_actions_after(delay: std::time::Duration) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::schedule_actions_after(delay)
    }
    #[cfg(target_os = "windows")]
    {
        windows::actions::schedule_after(delay)
    }
    #[cfg(target_os = "linux")]
    {
        linux::schedule_actions_after(delay)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = delay;
        false
    }
}

/// Records the calling thread as the one Discord's event loop runs on, so Linux wakeups reach it.
pub fn remember_ui_thread() {
    #[cfg(target_os = "linux")]
    linux::remember_ui_thread();
}

/// Ensures the dedicated Windows actions main-window subclass is attached (UI thread only).
pub fn ensure_actions_window_on_ui_thread() {
    #[cfg(target_os = "windows")]
    windows::actions::ensure_attached_on_ui_thread();
}

/// Hooks the event loop's raw `epoll_pwait` syscall sites so queued work drains on the UI thread.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn install_event_loop_hooks(base_live: usize, rvas: &[u64]) -> usize {
    linux_wait_hook::install(base_live, rvas)
}
