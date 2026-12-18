//! Windows Win32 window subclass keyboard/clipboard hook and UI refresh dispatcher.

pub mod actions;
mod clipboard;
pub mod no_f1;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ui_tap;
pub mod ui_tap;

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(super) use clipboard::write_clipboard;
use clipboard::read_clipboard;

use super::state::{
    apply_edit, blur, decode_win_utf16_unit, ensure_settings_open_for_key_event, has_any_focus,
    KeyEdit,
};

const SUBCLASS_ID: usize = 0x5048_454E; // "PHEN"
const WM_NCDESTROY: u32 = 0x0082;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_DEADCHAR: u32 = 0x0103;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_IME_CHAR: u32 = 0x0286;
const WM_PHENCORD_REFRESH: u32 = 0x8000 + 0x0417; // WM_APP + 0x417
const WM_PHENCORD_SYNC_NO_F1: u32 = 0x8000 + 0x0418; // WM_APP + 0x418

const PM_NOREMOVE: u32 = 0x0000;
const GW_OWNER: u32 = 4;

const VK_BACK: usize = 0x08;
const VK_RETURN: usize = 0x0D;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_ESCAPE: usize = 0x1B;
const VK_DELETE: usize = 0x2E;
const VK_A: usize = 0x41;
const VK_C: usize = 0x43;
const VK_V: usize = 0x56;
const VK_X: usize = 0x58;

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    _pad0: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
    _pad1: u32,
}

impl Msg {
    const fn zeroed() -> Self {
        Self {
            hwnd: ptr::null_mut(),
            message: 0,
            _pad0: 0,
            wparam: 0,
            lparam: 0,
            time: 0,
            pt_x: 0,
            pt_y: 0,
            _pad1: 0,
        }
    }
}

type SubclassProc = unsafe extern "system" fn(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    uid_subclass: usize,
    ref_data: usize,
) -> isize;

type EnumWndProc = unsafe extern "system" fn(hwnd: *mut c_void, lparam: isize) -> i32;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetActiveWindow() -> *mut c_void;
    fn GetFocus() -> *mut c_void;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    fn EnumThreadWindows(dw_thread_id: u32, lpfn: EnumWndProc, lparam: isize) -> i32;
    fn GetWindow(hwnd: *mut c_void, u_cmd: u32) -> *mut c_void;
    fn IsWindow(hwnd: *mut c_void) -> i32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn PeekMessageW(
        lp_msg: *mut Msg,
        hwnd: *mut c_void,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> i32;
    fn TranslateMessage(lp_msg: *const Msg) -> i32;
    fn GetKeyState(n_virt_key: i32) -> i16;
}

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(
        hwnd: *mut c_void,
        pfn_subclass: SubclassProc,
        u_id_subclass: usize,
        dw_ref_data: usize,
    ) -> i32;
    fn RemoveWindowSubclass(
        hwnd: *mut c_void,
        pfn_subclass: SubclassProc,
        u_id_subclass: usize,
    ) -> i32;
    fn DefSubclassProc(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

static ATTACHED_HWND: AtomicUsize = AtomicUsize::new(0);
static LOGGED_INIT: AtomicBool = AtomicBool::new(false);

thread_local! {
    static PENDING_HIGH_SURROGATE: Cell<u16> = const { Cell::new(0) };
}

struct EnumState {
    top_level: *mut c_void,
    fallback: *mut c_void,
}

unsafe extern "system" fn enum_thread_wnd(hwnd: *mut c_void, lparam: isize) -> i32 {
    if hwnd.is_null() || lparam == 0 {
        return 1;
    }
    // SAFETY: `lparam` points to stack-owned `EnumState` passed to `EnumThreadWindows` on this thread.
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let st = &mut *(lparam as *mut EnumState);
        if st.fallback.is_null() {
            st.fallback = hwnd;
        }
        if GetWindow(hwnd, GW_OWNER).is_null() {
            st.top_level = hwnd;
            return 0;
        }
    }
    1
}

unsafe fn find_ui_thread_hwnd() -> *mut c_void {
    // SAFETY: Win32 thread/window query APIs called on the UI thread; `st` outlives `EnumThreadWindows`.
    unsafe {
        let active = GetActiveWindow();
        if !active.is_null() && IsWindow(active) != 0 {
            return active;
        }
        let focused = GetFocus();
        if !focused.is_null() && IsWindow(focused) != 0 {
            return focused;
        }
        let tid = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        if !fg.is_null()
            && IsWindow(fg) != 0
            && GetWindowThreadProcessId(fg, ptr::null_mut()) == tid
        {
            return fg;
        }
        let mut st = EnumState {
            top_level: ptr::null_mut(),
            fallback: ptr::null_mut(),
        };
        let _ = EnumThreadWindows(tid, enum_thread_wnd, (&raw mut st) as isize);
        if !st.top_level.is_null() {
            st.top_level
        } else {
            st.fallback
        }
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    uid_subclass: usize,
    _ref_data: usize,
) -> isize {
    if msg == WM_NCDESTROY {
        // SAFETY: Detaching our own subclass ID from `hwnd` on window destruction before chaining.
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, subclass_proc, uid_subclass);
        }
        let cur = hwnd as usize;
        let _ = ATTACHED_HWND.compare_exchange(cur, 0, Ordering::AcqRel, Ordering::Acquire);
        PENDING_HIGH_SURROGATE.with(|c| c.set(0));
        blur();
        crate::ui_tap::input_window_destroyed();
        crate::actions::on_host_window_changed();
        // SAFETY: Chaining `WM_NCDESTROY` to the next subclass/default window procedure.
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_PHENCORD_REFRESH {
        let _ = std::panic::catch_unwind(|| {
            crate::settings::refresh_cached_ui();
        });
        return 0;
    }
    if msg == WM_PHENCORD_SYNC_NO_F1 {
        let _ = std::panic::catch_unwind(no_f1::sync);
        return 0;
    }
    if hwnd as usize != actions::actions_hwnd() {
        if msg == actions::WM_PHENCORD_ACTIONS {
            let _ = std::panic::catch_unwind(crate::actions::on_ui_thread);
            return 0;
        }
        if msg == actions::WM_TIMER && wparam == actions::ACTIONS_BACKOFF_TIMER {
            actions::on_timer(hwnd);
            return 0;
        }
    }
    if msg == ui_tap::WM_PHENCORD_UI_TAP && !ui_tap::is_watched_hwnd(hwnd as usize) {
        let _ = std::panic::catch_unwind(crate::ui_tap::on_ui_thread);
        return 0;
    }
    if msg == ui_tap::WM_TIMER
        && wparam == ui_tap::TRAILING_TIMER
        && !ui_tap::is_watched_hwnd(hwnd as usize)
    {
        ui_tap::on_timer(hwnd);
        return 0;
    }

    // SAFETY: Runs on the window's UI thread inside `catch_unwind`; all Win32 calls use the live `hwnd`.
    let handled = std::panic::catch_unwind(|| unsafe {
        match msg {
            WM_MBUTTONDOWN => crate::plugins::is_no_middle_click_paste_active(),
            WM_KEYDOWN => {
                if !ensure_settings_open_for_key_event() {
                    return false;
                }
                if !has_any_focus() {
                    if wparam == VK_ESCAPE && crate::gpui::has_open_modal() {
                        crate::gpui::close_modal();
                        crate::settings::refresh_cached_ui();
                        return true;
                    }
                    return false;
                }

                let ctrl = (GetKeyState(VK_CONTROL) as u16 & 0x8000) != 0;
                let alt = (GetKeyState(VK_MENU) as u16 & 0x8000) != 0;
                // Preserve AltGr (Ctrl+Alt on European layouts) for printable text.
                let ctrl_shortcut = ctrl && !alt;

                match wparam {
                    VK_ESCAPE => {
                        PENDING_HIGH_SURROGATE.with(|c| c.set(0));
                        let _ = apply_edit(KeyEdit::Escape);
                        return true;
                    }
                    VK_RETURN => {
                        PENDING_HIGH_SURROGATE.with(|c| c.set(0));
                        let _ = apply_edit(KeyEdit::Submit);
                        return true;
                    }
                    VK_BACK | VK_DELETE => {
                        PENDING_HIGH_SURROGATE.with(|c| c.set(0));
                        let _ = apply_edit(KeyEdit::Backspace { all: ctrl_shortcut });
                        return true;
                    }
                    VK_A if ctrl_shortcut => {
                        let _ = apply_edit(KeyEdit::SelectAll);
                        return true;
                    }
                    VK_X if ctrl_shortcut => {
                        if let Some(txt) = apply_edit(KeyEdit::Cut) {
                            write_clipboard(hwnd, &txt);
                        }
                        return true;
                    }
                    VK_C if ctrl_shortcut => {
                        if let Some(txt) = apply_edit(KeyEdit::Copy) {
                            write_clipboard(hwnd, &txt);
                        }
                        return true;
                    }
                    VK_V if ctrl_shortcut => {
                        if let Some(clip) = read_clipboard(hwnd) {
                            let _ = apply_edit(KeyEdit::Paste(clip));
                        }
                        return true;
                    }
                    _ if ctrl_shortcut => {
                        // Swallow other Ctrl shortcuts (e.g. Ctrl+K) while focused.
                        return true;
                    }
                    _ => {}
                }

                // GPUI's main GetMessageW loop dispatches WM_KEYDOWN directly without calling
                // TranslateMessage first; translate here unless WM_CHAR is already queued.
                let mut peek = Msg::zeroed();
                if PeekMessageW(&mut peek, hwnd, WM_CHAR, WM_CHAR, PM_NOREMOVE) == 0 {
                    let raw_msg = Msg {
                        hwnd,
                        message: WM_KEYDOWN,
                        _pad0: 0,
                        wparam,
                        lparam,
                        time: 0,
                        pt_x: 0,
                        pt_y: 0,
                        _pad1: 0,
                    };
                    let _ = TranslateMessage(&raw_msg);
                }
                true
            }
            WM_CHAR | WM_IME_CHAR => {
                if !ensure_settings_open_for_key_event() || !has_any_focus() {
                    return false;
                }
                let unit = (wparam & 0xFFFF) as u16;
                let decoded = PENDING_HIGH_SURROGATE.with(|cell| {
                    let mut hi = cell.get();
                    let ch = decode_win_utf16_unit(unit, &mut hi);
                    cell.set(hi);
                    ch
                });
                if let Some(ch) = decoded.filter(|c| !c.is_control()) {
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    let _ = apply_edit(KeyEdit::Insert(s.to_owned()));
                }
                true
            }
            WM_DEADCHAR => ensure_settings_open_for_key_event() && has_any_focus(),
            _ => false,
        }
    })
    .unwrap_or(false);

    if handled {
        0
    } else {
        // SAFETY: Forwarding unhandled window message to the next subclass/default window procedure.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }
}

pub fn needs_attach() -> bool {
    ATTACHED_HWND.load(Ordering::Relaxed) == 0
}

pub fn ensure_attached_on_ui_thread() {
    // SAFETY: Invoked on Discord's UI thread; validates existing `HWND` before detaching/attaching subclass.
    unsafe {
        let hwnd = find_ui_thread_hwnd();
        if hwnd.is_null() {
            return;
        }
        let prev = ATTACHED_HWND.load(Ordering::Acquire);
        if prev == hwnd as usize {
            return;
        }
        if prev != 0 && IsWindow(prev as *mut c_void) != 0 {
            if !ui_tap::is_watched_hwnd(prev) {
                ui_tap::stop_timer(prev as *mut c_void);
            }
            if prev != actions::actions_hwnd() {
                actions::stop_timer(prev as *mut c_void);
            }
            let _ = RemoveWindowSubclass(prev as *mut c_void, subclass_proc, SUBCLASS_ID);
        }
        if SetWindowSubclass(hwnd, subclass_proc, SUBCLASS_ID, 0) != 0 {
            ATTACHED_HWND.store(hwnd as usize, Ordering::Release);
            actions::ensure_attached_on_ui_thread();
            crate::ui_tap::host_window_changed();
            crate::actions::on_host_window_changed();
            log::info!(
                "native_input: attached Win32 window subclass (hwnd={:#x}) for in-Discord text inputs",
                hwnd as usize
            );
            no_f1::sync();
        }
    }
}

pub fn is_hwnd_alive() -> bool {
    let raw = ATTACHED_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return true;
    }
    let hwnd = raw as *mut c_void;
    // SAFETY: `IsWindow`/`IsWindowVisible` safely tolerate stale window handles.
    unsafe { IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) != 0 }
}

#[cfg(not(test))]
pub fn attached_hwnd() -> *mut c_void {
    ATTACHED_HWND.load(Ordering::Acquire) as *mut c_void
}

pub fn schedule_ui_refresh() {
    let raw = ATTACHED_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let hwnd = raw as *mut c_void;
    // SAFETY: `IsWindow` guards `PostMessageW` for our custom app message on the UI thread.
    unsafe {
        if IsWindow(hwnd) != 0 {
            let _ = PostMessageW(hwnd, WM_PHENCORD_REFRESH, 0, 0);
        }
    }
}

pub fn install() {
    if !LOGGED_INIT.swap(true, Ordering::AcqRel) {
        log::info!(
            "native_input: Win32 keyboard subclass ready (attaches lazily on UI thread)"
        );
    }
}
