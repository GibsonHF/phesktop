//! macOS `NSEvent` local key/mouse monitor, clipboard helpers, and GCD main-queue UI refresh.

use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use super::state::{
    apply_edit, ensure_settings_open_for_key_event, has_any_focus, KeyEdit, MAX_INPUT_BYTES,
};

const NSEVENT_TYPE_KEY_DOWN: u64 = 10;
const NSEVENT_TYPE_OTHER_MOUSE_DOWN: u64 = 25;
const NSEVENT_MASK_KEY_DOWN: u64 = 1u64 << NSEVENT_TYPE_KEY_DOWN;
const NSEVENT_MASK_OTHER_MOUSE_DOWN: u64 = 1u64 << NSEVENT_TYPE_OTHER_MOUSE_DOWN;
const MOD_CTRL: u64 = 1 << 18;
const MOD_OPT: u64 = 1 << 19;
const MOD_CMD: u64 = 1 << 20;
const KEY_CODE_F1: u16 = 122;
const BLOCK_IS_GLOBAL: i32 = 1 << 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditShortcut {
    SelectAll,
    Cut,
    Copy,
    Paste,
}

/// Maps `Cmd`/`Ctrl` editing shortcuts by lowercased `charactersIgnoringModifiers` first so
/// AZERTY/Dvorak layouts match their logical letter, falling back to physical ANSI `keyCode`
/// (`0/7/8/9`) only when `charactersIgnoringModifiers` is empty or non-ASCII (e.g. Cyrillic).
fn map_edit_shortcut(chars_ignoring_mods: Option<&str>, key_code: u16) -> Option<EditShortcut> {
    let chars = chars_ignoring_mods.unwrap_or("");
    if !chars.is_empty() && chars.is_ascii() {
        return match chars.to_ascii_lowercase().as_str() {
            "a" => Some(EditShortcut::SelectAll),
            "x" => Some(EditShortcut::Cut),
            "c" => Some(EditShortcut::Copy),
            "v" => Some(EditShortcut::Paste),
            _ => None,
        };
    }
    match key_code {
        0 => Some(EditShortcut::SelectAll),
        7 => Some(EditShortcut::Cut),
        8 => Some(EditShortcut::Copy),
        9 => Some(EditShortcut::Paste),
        _ => None,
    }
}

/// Returns `true` when `NoF1` should swallow this `KeyDown` event.
/// Suppresses bare `F1` (and `Shift`/`CapsLock`/`Fn`+`F1`) while letting `Cmd`/`Ctrl`/`Option`+`F1`
/// pass through to macOS and app shortcuts.
fn should_suppress_f1(key_code: u16, mods: u64, no_f1_active: bool) -> bool {
    no_f1_active && key_code == KEY_CODE_F1 && (mods & (MOD_CMD | MOD_CTRL | MOD_OPT)) == 0
}

#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
}

#[repr(C)]
struct GlobalBlock {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: unsafe extern "C" fn(*const c_void, *mut c_void) -> *mut c_void,
    descriptor: *const BlockDescriptor,
}

unsafe impl Sync for GlobalBlock {}

#[link(name = "AppKit", kind = "framework")]
#[link(name = "objc")]
unsafe extern "C" {
    static _NSConcreteGlobalBlock: c_void;
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    fn dispatch_time(when: u64, delta: i64) -> u64;
    fn dispatch_after_f(
        when: u64,
        queue: *const c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

static BLOCK_DESC: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: std::mem::size_of::<GlobalBlock>(),
};

static KEY_DOWN_BLOCK: GlobalBlock = GlobalBlock {
    isa: unsafe { &_NSConcreteGlobalBlock as *const c_void },
    flags: BLOCK_IS_GLOBAL,
    reserved: 0,
    invoke: key_down_monitor_invoke,
    descriptor: &BLOCK_DESC,
};

static INSTALLED: AtomicBool = AtomicBool::new(false);

#[inline]
unsafe fn sel(name: &CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
unsafe fn msg0_ptr(obj: *mut c_void, s: &CStr) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, sel(s)) }
}

#[inline]
unsafe fn msg0_u16(obj: *mut c_void, s: &CStr) -> u16 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u16 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, sel(s)) }
}

#[inline]
unsafe fn msg0_u64(obj: *mut c_void, s: &CStr) -> u64 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u64 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, sel(s)) }
}

#[inline]
unsafe fn msg0_isize(obj: *mut c_void, s: &CStr) -> isize {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, sel(s)) }
}

unsafe fn nsstring_to_rust_capped(ns: *mut c_void, max_bytes: usize) -> Option<String> {
    if ns.is_null() {
        return None;
    }
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let cstr = unsafe { f(ns, sel(c"UTF8String")) };
    if cstr.is_null() {
        return None;
    }
    let raw = cstr.cast::<u8>();
    let mut len = 0usize;
    while len < max_bytes && unsafe { *raw.add(len) } != 0 {
        len += 1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(raw, len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

unsafe fn nsstring_to_rust(ns: *mut c_void) -> Option<String> {
    unsafe { nsstring_to_rust_capped(ns, MAX_INPUT_BYTES * 4) }
}

unsafe fn rust_to_nsstring(s: &str) -> *mut c_void {
    let Ok(c) = CString::new(s) else {
        return ptr::null_mut();
    };
    let cls = unsafe { objc_getClass(c"NSString".as_ptr()) };
    if cls.is_null() {
        return ptr::null_mut();
    }
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(cls, sel(c"stringWithUTF8String:"), c.as_ptr()) }
}

unsafe fn read_clipboard() -> Option<String> {
    let cls = unsafe { objc_getClass(c"NSPasteboard".as_ptr()) };
    if cls.is_null() {
        return None;
    }
    let pb = unsafe { msg0_ptr(cls, c"generalPasteboard") };
    if pb.is_null() {
        return None;
    }
    let uti = unsafe { rust_to_nsstring("public.utf8-plain-text") };
    if uti.is_null() {
        return None;
    }
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let ns = unsafe { f(pb, sel(c"stringForType:"), uti) };
    unsafe { nsstring_to_rust(ns) }
}

pub(super) unsafe fn write_clipboard(text: &str) {
    let cls = unsafe { objc_getClass(c"NSPasteboard".as_ptr()) };
    if cls.is_null() {
        return;
    }
    let pb = unsafe { msg0_ptr(cls, c"generalPasteboard") };
    if pb.is_null() {
        return;
    }
    let f_clear: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let _ = unsafe { f_clear(pb, sel(c"clearContents")) };
    let uti = unsafe { rust_to_nsstring("public.utf8-plain-text") };
    let val = unsafe { rust_to_nsstring(text) };
    if !uti.is_null() && !val.is_null() {
        let f_set: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u8 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        let _ = unsafe { f_set(pb, sel(c"setString:forType:"), val, uti) };
    }
}

unsafe fn edit_shortcut_for_event(ns_event: *mut c_void, key_code: u16) -> Option<EditShortcut> {
    // SAFETY: `ns_event` is a live `NSEvent*` key-down event.
    let chars_ns = unsafe { msg0_ptr(ns_event, c"charactersIgnoringModifiers") };
    // SAFETY: `chars_ns` is an `NSString*` (or null) from `charactersIgnoringModifiers`.
    let chars = unsafe { nsstring_to_rust(chars_ns) };
    map_edit_shortcut(chars.as_deref(), key_code)
}

unsafe extern "C" fn key_down_monitor_invoke(
    _block: *const c_void,
    ns_event: *mut c_void,
) -> *mut c_void {
    if ns_event.is_null() {
        return ns_event;
    }
    std::panic::catch_unwind(|| unsafe {
        let evt_type = msg0_u64(ns_event, c"type");
        if evt_type == NSEVENT_TYPE_OTHER_MOUSE_DOWN {
            // NoMiddleClickPaste: swallow middle mouse button (buttonNumber == 2) when active.
            if msg0_isize(ns_event, c"buttonNumber") == 2
                && crate::plugins::is_no_middle_click_paste_active()
            {
                return ptr::null_mut();
            }
            return ns_event;
        }
        if evt_type != NSEVENT_TYPE_KEY_DOWN {
            return ns_event;
        }
        let key_code = msg0_u16(ns_event, c"keyCode");
        let mods = msg0_u64(ns_event, c"modifierFlags");
        // NoF1 plugin: swallow unmodified F1 (macOS keyCode 122) across Discord when enabled.
        if should_suppress_f1(key_code, mods, crate::plugins::is_no_f1_active()) {
            return ptr::null_mut();
        }
        // Never capture keystrokes once Phencord Settings is closed; auto-blur any stale focus.
        if !ensure_settings_open_for_key_event() {
            return ns_event;
        }
        // Only intercept key events directed at the active key window.
        let evt_win = msg0_ptr(ns_event, c"window");
        let app_cls = objc_getClass(c"NSApplication".as_ptr());
        let key_win = if !app_cls.is_null() {
            let app = msg0_ptr(app_cls, c"sharedApplication");
            if !app.is_null() {
                msg0_ptr(app, c"keyWindow")
            } else {
                ptr::null_mut()
            }
        } else {
            ptr::null_mut()
        };
        if evt_win.is_null() || key_win.is_null() || evt_win != key_win {
            return ns_event;
        }

        if !has_any_focus() {
            // Escape closes an open Phencord plugin modal cleanly without closing Discord User Settings.
            if key_code == 53 && crate::gpui::has_open_modal() {
                crate::gpui::close_modal();
                crate::settings::refresh_cached_ui();
                return ptr::null_mut();
            }
            return ns_event;
        }

        let cmd_or_ctrl = (mods & (MOD_CMD | MOD_CTRL)) != 0;

        match key_code {
            // Escape
            53 => {
                let _ = apply_edit(KeyEdit::Escape);
                return ptr::null_mut();
            }
            // Return / Keypad Enter
            36 | 76 => {
                let _ = apply_edit(KeyEdit::Submit);
                return ptr::null_mut();
            }
            // Backspace / Forward Delete
            51 | 117 => {
                let _ = apply_edit(KeyEdit::Backspace { all: cmd_or_ctrl });
                return ptr::null_mut();
            }
            _ => {}
        }

        if cmd_or_ctrl {
            match edit_shortcut_for_event(ns_event, key_code) {
                Some(EditShortcut::SelectAll) => {
                    let _ = apply_edit(KeyEdit::SelectAll);
                }
                Some(EditShortcut::Cut) => {
                    if let Some(txt) = apply_edit(KeyEdit::Cut) {
                        write_clipboard(&txt);
                    }
                }
                Some(EditShortcut::Copy) => {
                    if let Some(txt) = apply_edit(KeyEdit::Copy) {
                        write_clipboard(&txt);
                    }
                }
                Some(EditShortcut::Paste) => {
                    if let Some(clip) = read_clipboard() {
                        let _ = apply_edit(KeyEdit::Paste(clip));
                    }
                }
                None => {}
            }
            return ptr::null_mut();
        }

        let chars_ns = msg0_ptr(ns_event, c"characters");
        if let Some(chars) = nsstring_to_rust(chars_ns) {
            let _ = apply_edit(KeyEdit::Insert(chars));
        }
        // Consume key event while focused so typing never leaks to Discord behind our input.
        ptr::null_mut()
    })
    .unwrap_or(ns_event)
}

unsafe extern "C" fn register_monitor_main(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| unsafe {
        let cls = objc_getClass(c"NSEvent".as_ptr());
        if cls.is_null() {
            return;
        }
        let f: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            u64,
            *const c_void,
        ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let monitor = f(
            cls,
            sel(c"addLocalMonitorForEventsMatchingMask:handler:"),
            NSEVENT_MASK_KEY_DOWN | NSEVENT_MASK_OTHER_MOUSE_DOWN,
            (&raw const KEY_DOWN_BLOCK).cast(),
        );
        if !monitor.is_null() {
            log::info!(
                "native_input: installed macOS NSEvent KeyDown monitor for in-Discord text inputs"
            );
        }
    });
}

unsafe extern "C" fn refresh_ui_main(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        crate::settings::refresh_cached_ui();
    });
}

pub fn schedule_ui_refresh() {
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            ptr::null_mut(),
            refresh_ui_main,
        );
    }
}

unsafe extern "C" fn ui_tap_main(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(crate::ui_tap::on_ui_thread);
}

pub fn schedule_ui_tap() -> bool {
    // SAFETY: `dispatch_async_f` on the main queue with a static function and no context.
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            ptr::null_mut(),
            ui_tap_main,
        );
    }
    true
}

unsafe extern "C" fn ui_tap_trailing_main(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(crate::ui_tap::on_trailing);
}

pub fn schedule_ui_tap_after(delay: std::time::Duration) -> bool {
    const DISPATCH_TIME_NOW: u64 = 0;
    let nanos = i64::try_from(delay.as_nanos()).unwrap_or(i64::MAX);
    // SAFETY: `dispatch_after_f` on the main queue with a static function and no context.
    unsafe {
        dispatch_after_f(
            dispatch_time(DISPATCH_TIME_NOW, nanos),
            &_dispatch_main_q as *const c_void,
            ptr::null_mut(),
            ui_tap_trailing_main,
        );
    }
    true
}

unsafe extern "C" fn actions_main(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(crate::actions::on_ui_thread);
}

pub fn schedule_actions() -> bool {
    // SAFETY: `dispatch_async_f` on the main queue with a static function and no context.
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            ptr::null_mut(),
            actions_main,
        );
    }
    true
}

pub fn schedule_actions_after(delay: std::time::Duration) -> bool {
    const DISPATCH_TIME_NOW: u64 = 0;
    let nanos = i64::try_from(delay.as_nanos()).unwrap_or(i64::MAX);
    // SAFETY: `dispatch_after_f` on the main queue with a static function and no context.
    unsafe {
        dispatch_after_f(
            dispatch_time(DISPATCH_TIME_NOW, nanos),
            &_dispatch_main_q as *const c_void,
            ptr::null_mut(),
            actions_main,
        );
    }
    true
}

pub fn install() {
    if INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            ptr::null_mut(),
            register_monitor_main,
        );
    }
}

#[cfg(test)]
#[path = "macos_tests.rs"]
mod tests;
