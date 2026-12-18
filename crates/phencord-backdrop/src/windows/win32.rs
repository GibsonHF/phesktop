//! Win32 FFI bindings and structs for Windows wallpaper backdrop and toast rendering.

use std::ffi::{c_char, c_void};

pub(crate) use super::win32_helpers::{
    apply_rounded_corners, find_discord_host_hwnd, scale_px, set_dwm_border_color,
    visible_window_rect, window_dpi,
};
pub(super) use super::win32_helpers::{create_dib_from_bgra, set_window_transparent};

pub(crate) const WS_POPUP: u32 = 0x8000_0000;
pub(super) const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
pub(super) const WS_CAPTION: u32 = 0x00C0_0000;
pub(crate) const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub(super) const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
pub(crate) const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

pub(crate) const SWP_NOACTIVATE: u32 = 0x0010;
pub(crate) const SWP_SHOWWINDOW: u32 = 0x0040;
pub(crate) const SW_HIDE: i32 = 0;

pub(crate) const WM_DESTROY: u32 = 0x0002;
pub(crate) const WM_PAINT: u32 = 0x000F;
pub(crate) const WM_ERASEBKGND: u32 = 0x0014;
pub(crate) const WM_TIMER: u32 = 0x0113;
pub(super) const WM_APP_SYNC: u32 = 0x8000 + 0x0110;

pub(super) const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
pub(super) const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
pub(super) const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
pub(super) const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
pub(super) const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
pub(super) const WINEVENT_SKIPOWNTHREAD: u32 = 0x0001;
pub(super) const OBJID_WINDOW: i32 = 0;
pub(super) const CHILDID_SELF: i32 = 0;

pub(super) const GW_HWNDNEXT: u32 = 2;
pub(super) const GW_OWNER: u32 = 4;
pub(crate) const SRCCOPY: u32 = 0x00CC_0020;
pub(super) const HALFTONE: i32 = 4;
pub(super) const BI_RGB: u32 = 0;
pub(super) const DIB_RGB_COLORS: u32 = 0;
pub(super) const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
pub(super) const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub(super) const DWMWCP_ROUND: u32 = 2;
pub(super) const WCA_ACCENT_POLICY: u32 = 19;
pub(super) const ACCENT_DISABLED: u32 = 0;
pub(super) const ACCENT_ENABLE_TRANSPARENTGRADIENT: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

impl Rect {
    pub(crate) fn width(self) -> i32 {
        self.right.saturating_sub(self.left).max(0)
    }

    pub(crate) fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top).max(0)
    }
}

#[repr(C)]
#[allow(dead_code)]
pub(crate) struct WndClassExW {
    pub(crate) cb_size: u32,
    pub(crate) style: u32,
    pub(crate) lpfn_wnd_proc: WndProc,
    pub(crate) cb_cls_extra: i32,
    pub(crate) cb_wnd_extra: i32,
    pub(crate) h_instance: *mut c_void,
    pub(crate) h_icon: *mut c_void,
    pub(crate) h_cursor: *mut c_void,
    pub(crate) hbr_background: *mut c_void,
    pub(crate) lpsz_menu_name: *const u16,
    pub(crate) lpsz_class_name: *const u16,
    pub(crate) h_icon_sm: *mut c_void,
}

#[repr(C)]
#[allow(dead_code)]
pub(crate) struct PaintStruct {
    pub(crate) hdc: *mut c_void,
    pub(crate) f_erase: i32,
    pub(crate) rc_paint: Rect,
    pub(crate) f_restore: i32,
    pub(crate) f_inc_update: i32,
    pub(crate) rgb_reserved: [u8; 32],
}

#[repr(C)]
#[allow(dead_code)]
pub(crate) struct Msg {
    pub(crate) hwnd: *mut c_void,
    pub(crate) message: u32,
    pub(crate) _pad0: u32,
    pub(crate) wparam: usize,
    pub(crate) lparam: isize,
    pub(crate) time: u32,
    pub(crate) pt_x: i32,
    pub(crate) pt_y: i32,
    pub(crate) _pad1: u32,
}

#[repr(C)]
#[allow(dead_code)]
pub(super) struct BitmapInfoHeader {
    pub(super) bi_size: u32,
    pub(super) bi_width: i32,
    pub(super) bi_height: i32,
    pub(super) bi_planes: u16,
    pub(super) bi_bit_count: u16,
    pub(super) bi_compression: u32,
    pub(super) bi_size_image: u32,
    pub(super) bi_x_pels_per_meter: i32,
    pub(super) bi_y_pels_per_meter: i32,
    pub(super) bi_clr_used: u32,
    pub(super) bi_clr_important: u32,
}

#[repr(C)]
#[allow(dead_code)]
pub(super) struct BitmapInfo {
    pub(super) bmi_header: BitmapInfoHeader,
    pub(super) bmi_colors: [u32; 1],
}

#[repr(C)]
#[allow(dead_code)]
pub(super) struct AccentPolicy {
    pub(super) accent_state: u32,
    pub(super) accent_flags: u32,
    pub(super) gradient_color: u32,
    pub(super) animation_id: u32,
}

#[repr(C)]
#[allow(dead_code)]
pub(super) struct WindowCompositionAttribData {
    pub(super) attrib: u32,
    pub(super) pv_data: *mut c_void,
    pub(super) cb_data: usize,
}

pub(crate) type WndProc =
    unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize;
pub(super) type EnumWndProc = unsafe extern "system" fn(*mut c_void, isize) -> i32;
pub(super) type WinEventProc =
    unsafe extern "system" fn(*mut c_void, u32, *mut c_void, i32, i32, u32, u32);
pub(super) type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(*mut c_void, *mut WindowCompositionAttribData) -> i32;
pub(super) type GetDpiForWindowFn = unsafe extern "system" fn(*mut c_void) -> u32;

// SAFETY: Standard Windows SDK `kernel32.dll` symbol declarations matching Win32 ABI.
#[link(name = "kernel32")]
unsafe extern "system" {
    pub(crate) fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    pub(super) fn GetModuleHandleA(name: *const c_char) -> *mut c_void;
    pub(super) fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
    pub(super) fn GetCurrentProcessId() -> u32;
}

// SAFETY: Standard Windows SDK `user32.dll` symbol declarations matching Win32 ABI.
#[link(name = "user32")]
unsafe extern "system" {
    pub(crate) fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    pub(crate) fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    pub(crate) fn DefWindowProcW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
    pub(crate) fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    pub(crate) fn DispatchMessageW(msg: *const Msg) -> isize;
    pub(crate) fn PostMessageW(
        hwnd: *mut c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> i32;
    pub(crate) fn PostQuitMessage(exit_code: i32);
    pub(crate) fn SetWindowPos(
        hwnd: *mut c_void,
        insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    pub(crate) fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    pub(crate) fn InvalidateRect(hwnd: *mut c_void, rect: *const Rect, erase: i32) -> i32;
    pub(crate) fn BeginPaint(hwnd: *mut c_void, ps: *mut PaintStruct) -> *mut c_void;
    pub(crate) fn EndPaint(hwnd: *mut c_void, ps: *const PaintStruct) -> i32;
    pub(crate) fn GetClientRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
    pub(crate) fn SetTimer(
        hwnd: *mut c_void,
        id: usize,
        elapse: u32,
        func: *const c_void,
    ) -> usize;
    pub(crate) fn KillTimer(hwnd: *mut c_void, id: usize) -> i32;
    pub(super) fn IsWindow(hwnd: *mut c_void) -> i32;
    pub(super) fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    pub(super) fn IsIconic(hwnd: *mut c_void) -> i32;
    pub(super) fn GetWindowRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
    pub(super) fn GetWindow(hwnd: *mut c_void, cmd: u32) -> *mut c_void;
    pub(super) fn GetWindowLongW(hwnd: *mut c_void, index: i32) -> i32;
    pub(super) fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    pub(super) fn EnumWindows(cb: EnumWndProc, lparam: isize) -> i32;
    pub(super) fn SetWinEventHook(
        min: u32,
        max: u32,
        hmod: *mut c_void,
        cb: WinEventProc,
        pid: u32,
        tid: u32,
        flags: u32,
    ) -> *mut c_void;
    pub(super) fn UnhookWinEvent(hook: *mut c_void) -> i32;
}

// SAFETY: Standard Windows SDK `gdi32.dll` symbol declarations matching Win32 ABI.
#[link(name = "gdi32")]
unsafe extern "system" {
    pub(crate) fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    pub(crate) fn DeleteDC(hdc: *mut c_void) -> i32;
    pub(super) fn CreateDIBSection(
        hdc: *mut c_void,
        bmi: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    pub(crate) fn SelectObject(hdc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    pub(crate) fn DeleteObject(obj: *mut c_void) -> i32;
    pub(crate) fn BitBlt(
        dst: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        src: *mut c_void,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    pub(super) fn StretchBlt(
        dst: *mut c_void,
        x_dst: i32,
        y_dst: i32,
        w_dst: i32,
        h_dst: i32,
        src: *mut c_void,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        rop: u32,
    ) -> i32;
    pub(super) fn SetStretchBltMode(hdc: *mut c_void, mode: i32) -> i32;
    pub(super) fn SetBrushOrgEx(hdc: *mut c_void, x: i32, y: i32, pt: *mut c_void) -> i32;
}

// SAFETY: Standard Windows SDK `dwmapi.dll` symbol declarations matching Win32 ABI.
#[link(name = "dwmapi")]
unsafe extern "system" {
    pub(super) fn DwmGetWindowAttribute(
        hwnd: *mut c_void,
        attr: u32,
        pv_attr: *mut c_void,
        cb_attr: u32,
    ) -> i32;
    pub(super) fn DwmSetWindowAttribute(
        hwnd: *mut c_void,
        attr: u32,
        pv_attr: *const c_void,
        cb_attr: u32,
    ) -> i32;
}
