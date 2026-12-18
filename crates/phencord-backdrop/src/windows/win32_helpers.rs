//! Safe-bounded Win32 helper routines (DWM transparency, visible bounds, HiDPI, DIB upload,
//! and Discord Phoenix host HWND discovery).

use std::ffi::c_void;
use std::ptr;

use super::win32::{
    AccentPolicy, BitmapInfo, BitmapInfoHeader, CreateDIBSection, DeleteObject,
    DwmGetWindowAttribute, DwmSetWindowAttribute, EnumWindows, GetCurrentProcessId,
    GetDpiForWindowFn, GetModuleHandleA, GetProcAddress, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, Rect, SetWindowCompositionAttributeFn,
    WindowCompositionAttribData, ACCENT_DISABLED, ACCENT_ENABLE_TRANSPARENTGRADIENT, BI_RGB,
    DIB_RGB_COLORS, DWMWCP_ROUND, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_WINDOW_CORNER_PREFERENCE,
    GW_OWNER, WCA_ACCENT_POLICY, WS_CAPTION, WS_EX_TOOLWINDOW,
};

/// Applies or clears GPUI's exact `SetWindowCompositionAttribute` transparent policy on `hwnd`.
///
/// # Safety
/// `hwnd` must be a valid top-level `HWND` (or null, in which case this is a no-op).
pub(super) unsafe fn set_window_transparent(hwnd: *mut c_void, enable: bool) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: `user32.dll` is loaded in every GUI process; static NUL-terminated names.
    let proc = unsafe {
        let user32 = GetModuleHandleA(c"user32.dll".as_ptr());
        if user32.is_null() {
            return;
        }
        GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr())
    };
    if proc.is_null() {
        return;
    }
    // SAFETY: `SetWindowCompositionAttribute` matches `SetWindowCompositionAttributeFn` ABI.
    let func: SetWindowCompositionAttributeFn = unsafe { std::mem::transmute(proc) };
    let mut policy = if enable {
        AccentPolicy {
            accent_state: ACCENT_ENABLE_TRANSPARENTGRADIENT,
            accent_flags: 2,
            gradient_color: 0,
            animation_id: 0,
        }
    } else {
        AccentPolicy {
            accent_state: ACCENT_DISABLED,
            accent_flags: 0,
            gradient_color: 0,
            animation_id: 0,
        }
    };
    let mut data = WindowCompositionAttribData {
        attrib: WCA_ACCENT_POLICY,
        pv_data: (&mut policy as *mut AccentPolicy).cast(),
        cb_data: std::mem::size_of::<AccentPolicy>(),
    };
    // SAFETY: `hwnd` is checked non-null and `&mut data` points to initialized `AccentPolicy`.
    let _ = unsafe { func(hwnd, &mut data) };
}

/// Queries the visible pixel bounds of `hwnd` excluding invisible DWM resize borders.
///
/// # Safety
/// `hwnd` must be a valid `HWND`.
pub(crate) unsafe fn visible_window_rect(hwnd: *mut c_void) -> Option<Rect> {
    let mut r = Rect::default();
    // SAFETY: `DwmGetWindowAttribute` writes `size_of::<Rect>()` bytes into `r`.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut r as *mut Rect).cast(),
            std::mem::size_of::<Rect>() as u32,
        )
    };
    if hr == 0 && r.width() > 0 && r.height() > 0 {
        return Some(r);
    }
    // SAFETY: `GetWindowRect` writes window coordinates into `r`.
    if unsafe { GetWindowRect(hwnd, &mut r) } != 0 && r.width() > 0 && r.height() > 0 {
        return Some(r);
    }
    None
}

/// Applies Windows 11 rounded corners to `hwnd` and returns `true` when DWM accepted it
/// (returns `false` on Windows 10 where `DWMWA_WINDOW_CORNER_PREFERENCE` is unsupported).
///
/// # Safety
/// `hwnd` must be a valid `HWND`.
pub(crate) unsafe fn apply_rounded_corners(hwnd: *mut c_void) -> bool {
    let pref = DWMWCP_ROUND;
    // SAFETY: `DwmSetWindowAttribute` reads `size_of::<u32>()` bytes from `&pref`.
    let hr = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr == 0
}

/// Sets the Windows 11 DWM window border color (`DWMWA_BORDER_COLOR`, silently ignored on Win10).
///
/// # Safety
/// `hwnd` must be a valid `HWND`.
pub(crate) unsafe fn set_dwm_border_color(hwnd: *mut c_void, colorref: u32) {
    const DWMWA_BORDER_COLOR: u32 = 34;
    // SAFETY: `DwmSetWindowAttribute` reads `size_of::<u32>()` bytes from `&colorref`.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&colorref as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
}

/// Queries the per-monitor DPI of `hwnd` via `user32!GetDpiForWindow`, falling back to 96 DPI.
///
/// # Safety
/// `hwnd` must be a valid `HWND` (or null, returning 96).
pub(crate) unsafe fn window_dpi(hwnd: *mut c_void) -> u32 {
    if hwnd.is_null() {
        return 96;
    }
    // SAFETY: `user32.dll` is loaded in GUI processes; static NUL-terminated proc name.
    let proc = unsafe {
        let user32 = GetModuleHandleA(c"user32.dll".as_ptr());
        if user32.is_null() {
            return 96;
        }
        GetProcAddress(user32, c"GetDpiForWindow".as_ptr())
    };
    if proc.is_null() {
        return 96;
    }
    // SAFETY: `user32!GetDpiForWindow` matches `GetDpiForWindowFn` (`UINT WINAPI (HWND)`).
    let func: GetDpiForWindowFn = unsafe { std::mem::transmute(proc) };
    // SAFETY: `hwnd` is non-null; returns 0 on error, which falls back to 96.
    let dpi = unsafe { func(hwnd) };
    if (48..=960).contains(&dpi) {
        dpi
    } else {
        96
    }
}

/// Scales a 96-DPI logical pixel count to physical pixels for `dpi`.
pub(crate) fn scale_px(px: i32, dpi: u32) -> i32 {
    let scaled = (i64::from(px) * i64::from(dpi) + 48) / 96;
    i32::try_from(scaled).unwrap_or(px)
}

/// Creates a top-down 32-bit BGRA `HBITMAP` copied from `bgra`.
///
/// # Safety
/// Caller takes ownership of the returned `HBITMAP` (if non-null) and must release it with
/// `DeleteObject` when no longer selected in any DC.
pub(super) unsafe fn create_dib_from_bgra(bgra: &[u8], w: u32, h: u32) -> *mut c_void {
    let (Ok(bi_w), Ok(bi_h)) = (i32::try_from(w), i32::try_from(h)) else {
        return ptr::null_mut();
    };
    let Some(expected) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return ptr::null_mut();
    };
    if expected == 0 || bgra.len() < expected {
        return ptr::null_mut();
    }
    let bmi = BitmapInfo {
        bmi_header: BitmapInfoHeader {
            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            bi_width: bi_w,
            bi_height: -bi_h,
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        },
        bmi_colors: [0],
    };
    let mut bits: *mut c_void = ptr::null_mut();
    // SAFETY: `bmi` is a valid top-down 32-bpp `BITMAPINFO`; `hdc` may be null for `DIB_RGB_COLORS`.
    let hbm = unsafe {
        CreateDIBSection(
            ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            ptr::null_mut(),
            0,
        )
    };
    if hbm.is_null() || bits.is_null() {
        if !hbm.is_null() {
            // SAFETY: Releases partially created bitmap handle before returning null.
            unsafe { DeleteObject(hbm) };
        }
        return ptr::null_mut();
    }
    // SAFETY: `CreateDIBSection` allocated `w * h * 4 == expected` writable bytes at `bits`,
    // non-overlapping with `bgra`, and `bgra.len() >= expected` was verified above.
    unsafe {
        ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), expected);
    }
    hbm
}

struct FindCtx {
    pid: u32,
    exclude: *mut c_void,
    best: *mut c_void,
    best_area: i64,
}

unsafe extern "system" fn enum_host_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
    if hwnd.is_null() || lparam == 0 {
        return 1;
    }
    // SAFETY: `EnumWindows` is synchronous and passes `&mut FindCtx` from `find_discord_host_hwnd`.
    let ctx = unsafe { &mut *(lparam as *mut FindCtx) };
    if hwnd == ctx.exclude {
        return 1;
    }
    let mut pid = 0u32;
    // SAFETY: Queries process ID, visibility, owner, and style flags for an enumerated `HWND`.
    let candidate = unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != ctx.pid {
            return 1;
        }
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        const GWL_STYLE: i32 = -16;
        const GWL_EXSTYLE: i32 = -20;
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        (ex & WS_EX_TOOLWINDOW) == 0 && (style & WS_CAPTION) != 0
    };
    if !candidate {
        return 1;
    }
    let mut r = Rect::default();
    // SAFETY: `GetWindowRect` writes bounds into `r` for the enumerated `HWND`.
    if unsafe { GetWindowRect(hwnd, &mut r) } != 0 {
        let area = i64::from(r.width()) * i64::from(r.height());
        if r.width() >= 200 && r.height() >= 150 && area > ctx.best_area {
            ctx.best = hwnd;
            ctx.best_area = area;
        }
    }
    1
}

/// Finds the main top-level Discord Phoenix host `HWND` in the current process.
///
/// # Safety
/// Must be called on Windows; `exclude` may be null or an `HWND` to skip.
pub(crate) unsafe fn find_discord_host_hwnd(exclude: *mut c_void) -> *mut c_void {
    // SAFETY: `GetCurrentProcessId` has no preconditions; `EnumWindows` completes before `ctx` drops.
    unsafe {
        let mut ctx = FindCtx {
            pid: GetCurrentProcessId(),
            exclude,
            best: ptr::null_mut(),
            best_area: 0,
        };
        EnumWindows(enum_host_cb, (&mut ctx as *mut FindCtx) as isize);
        ctx.best
    }
}
