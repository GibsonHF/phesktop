//! Hides F1 from Discord while the `NoF1` plugin is enabled.
//!
//! GPUI runs key bindings right after `GetMessageW`, before `DispatchMessageW`, so the window
//! subclass never sees F1. A `WH_GETMESSAGE` hook runs earlier, inside `GetMessageW` itself.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, PoisonError};

use super::{
    GetCurrentThreadId, GetWindowThreadProcessId, Msg, PostMessageW, ATTACHED_HWND, WM_KEYDOWN,
    WM_PHENCORD_SYNC_NO_F1,
};

const WH_GETMESSAGE: i32 = 3;
const HC_ACTION: i32 = 0;
const WM_NULL: u32 = 0x0000;
const WM_SYSKEYDOWN: u32 = 0x0104;
const VK_F1: usize = 0x70;

type HookProc = unsafe extern "system" fn(code: i32, wparam: usize, lparam: isize) -> isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: HookProc,
        h_mod: *mut c_void,
        dw_thread_id: u32,
    ) -> *mut c_void;
    fn UnhookWindowsHookEx(hhk: *mut c_void) -> i32;
    fn CallNextHookEx(hhk: *mut c_void, n_code: i32, wparam: usize, lparam: isize) -> isize;
}

/// `HHOOK` of the installed hook, `0` when there is none.
static HOOK: Mutex<usize> = Mutex::new(0);

/// Installs or removes the hook to match the `NoF1` plugin state.
///
/// Called on every plugin toggle (from any thread) and when the subclass attaches, because at boot
/// the plugin is enabled before Discord has a window to take the UI thread from. Windows drops a
/// hook when the thread that installed it exits, so other threads leave installing to the UI thread.
pub fn sync() {
    let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let active = crate::plugins::is_no_f1_active();
    if active == (*hook != 0) {
        return;
    }
    if !active {
        // SAFETY: `*hook` is the handle `SetWindowsHookExW` returned below, not yet unhooked.
        let _ = unsafe { UnhookWindowsHookEx(*hook as *mut c_void) };
        *hook = 0;
        log::info!("native_input: removed NoF1 message hook");
        return;
    }
    let hwnd = ATTACHED_HWND.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    // SAFETY: A stale `hwnd` yields thread `0`, so it is only posted to, which fails harmlessly.
    // `hide_f1` lives in this process, so hooking its own thread takes no module handle.
    let installed = unsafe {
        let thread = GetWindowThreadProcessId(hwnd as *mut c_void, ptr::null_mut());
        if thread != GetCurrentThreadId() {
            let _ = PostMessageW(hwnd as *mut c_void, WM_PHENCORD_SYNC_NO_F1, 0, 0);
            return;
        }
        SetWindowsHookExW(WH_GETMESSAGE, hide_f1, ptr::null_mut(), thread)
    };
    if installed.is_null() {
        let err = std::io::Error::last_os_error();
        log::warn!("native_input: NoF1 message hook failed: {err}");
        return;
    }
    *hook = installed as usize;
    log::info!("native_input: installed NoF1 message hook on the UI thread");
}

unsafe extern "system" fn hide_f1(code: i32, wparam: usize, lparam: isize) -> isize {
    if code == HC_ACTION {
        let msg = lparam as *mut Msg;
        // SAFETY: For `HC_ACTION`, `lparam` is the `MSG` that `GetMessageW`/`PeekMessageW` is about
        // to return, and the hook is allowed to modify it.
        unsafe {
            if matches!((*msg).message, WM_KEYDOWN | WM_SYSKEYDOWN) && (*msg).wparam == VK_F1 {
                (*msg).message = WM_NULL;
            }
        }
    }
    // SAFETY: Forwards the arguments of this hook call to the next hook in the chain.
    unsafe { CallNextHookEx(ptr::null_mut(), code, wparam, lparam) }
}
