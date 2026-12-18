//! Native event-driven Windows wallpaper backdrop backend (`WS_POPUP` behind Discord's
//! DirectComposition `HWND`, synced via `SetWinEventHook`, ~0% idle CPU).

mod sync;
pub(crate) mod win32;
mod win32_helpers;

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use anyhow::Result;
use phencord_common::BackdropConfig;

use crate::picture::DecodedImage;

use sync::sync_on_worker;
use win32::{
    apply_rounded_corners, BeginPaint, BitBlt, CreateCompatibleDC, CreateWindowExW, DefWindowProcW,
    DeleteDC, DeleteObject, DispatchMessageW, EndPaint, GetClientRect, GetCurrentProcessId,
    GetMessageW, GetModuleHandleW, Msg, PaintStruct, PostMessageW, PostQuitMessage, Rect,
    RegisterClassExW, SelectObject, SetBrushOrgEx, SetStretchBltMode, SetWinEventHook, StretchBlt,
    UnhookWinEvent, WndClassExW, CHILDID_SELF, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, HALFTONE,
    OBJID_WINDOW, SRCCOPY, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNTHREAD, WM_APP_SYNC, WM_DESTROY,
    WM_ERASEBKGND, WM_PAINT, WM_TIMER, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const TIMER_POLL_ID: usize = 1;
const TIMER_POLL_MS: u32 = 300;

struct SharedJob {
    image: Option<Arc<DecodedImage>>,
    config: BackdropConfig,
    generation: u64,
    enabled: bool,
}

static SHARED: OnceLock<Mutex<SharedJob>> = OnceLock::new();
static BACKDROP_HWND: AtomicUsize = AtomicUsize::new(0);
static WORKER_STARTED: OnceLock<()> = OnceLock::new();

struct LocalState {
    bitmap: *mut c_void,
    bmp_w: u32,
    bmp_h: u32,
    target_w: u32,
    target_h: u32,
    drawn_gen: u64,
    host_hwnd: *mut c_void,
    host_transparent: bool,
    timer_active: bool,
    visible: bool,
    last_rect: Option<Rect>,
}

impl LocalState {
    const fn new() -> Self {
        Self {
            bitmap: ptr::null_mut(),
            bmp_w: 0,
            bmp_h: 0,
            target_w: 0,
            target_h: 0,
            drawn_gen: 0,
            host_hwnd: ptr::null_mut(),
            host_transparent: false,
            timer_active: false,
            visible: false,
            last_rect: None,
        }
    }

    fn take_bitmap(&mut self) -> *mut c_void {
        let old = self.bitmap;
        self.bitmap = ptr::null_mut();
        self.bmp_w = 0;
        self.bmp_h = 0;
        self.target_w = 0;
        self.target_h = 0;
        old
    }
}

thread_local! {
    static LOCAL: std::cell::RefCell<LocalState> = const { std::cell::RefCell::new(LocalState::new()) };
}

fn shared_state() -> &'static Mutex<SharedJob> {
    SHARED.get_or_init(|| {
        Mutex::new(SharedJob {
            image: None,
            config: BackdropConfig::default(),
            generation: 0,
            enabled: false,
        })
    })
}

fn ensure_worker_started() {
    WORKER_STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("phencord-backdrop-win32".to_owned())
            .spawn(worker_main);
    });
}

fn post_sync() {
    let hwnd = BACKDROP_HWND.load(Ordering::Acquire) as *mut c_void;
    if !hwnd.is_null() {
        // SAFETY: `PostMessageW` safely rejects invalid/destroyed HWNDs; `WM_APP_SYNC` has no ptr payload.
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_SYNC, 0, 0);
        }
    }
}

pub fn update(image: DecodedImage, config: BackdropConfig) -> Result<()> {
    if !config.dim.is_finite() || !config.blur.is_finite() || !config.surface_opacity.is_finite() {
        anyhow::bail!("backdrop config contains non-finite float value");
    }
    let st = shared_state();
    {
        let mut g = st.lock().unwrap_or_else(PoisonError::into_inner);
        g.image = Some(Arc::new(image));
        g.config = config;
        g.enabled = true;
        g.generation = g.generation.wrapping_add(1);
    }
    ensure_worker_started();
    post_sync();
    Ok(())
}

pub fn disable() {
    if let Some(st) = SHARED.get() {
        let mut g = st.lock().unwrap_or_else(PoisonError::into_inner);
        g.enabled = false;
        g.image = None;
        g.generation = g.generation.wrapping_add(1);
    }
    post_sync();
    crate::set_drawn(false);
}

unsafe extern "system" fn win_event_cb(
    _hook: *mut c_void,
    event: u32,
    hwnd: *mut c_void,
    id_obj: i32,
    id_child: i32,
    _tid: u32,
    _time: u32,
) {
    let wp = BACKDROP_HWND.load(Ordering::Acquire) as *mut c_void;
    if wp.is_null() || hwnd.is_null() || hwnd == wp {
        return;
    }
    if event == EVENT_OBJECT_LOCATIONCHANGE && (id_obj != OBJID_WINDOW || id_child != CHILDID_SELF)
    {
        return;
    }
    // SAFETY: `wp` is the worker thread's backdrop `HWND` and `WM_APP_SYNC` carries no pointers.
    unsafe {
        let _ = PostMessageW(wp, WM_APP_SYNC, 0, 0);
    }
}

/// # Safety
/// Must be called from `WM_PAINT` on the backdrop worker thread with its live `hwnd`.
unsafe fn paint_backdrop(hwnd: *mut c_void) {
    // SAFETY: `PAINTSTRUCT` is a plain C struct valid when zero-initialized before `BeginPaint`.
    let mut ps: PaintStruct = unsafe { std::mem::zeroed() };
    // SAFETY: Paired with `EndPaint` below whenever `BeginPaint` returns a non-null `HDC`.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_null() {
        return;
    }
    // Snapshot bitmap handle and dimensions in a short borrow so no borrow spans Win32 GDI calls.
    let (bitmap, bmp_w, bmp_h) = LOCAL.with(|cell| {
        let st = cell.borrow();
        (st.bitmap, st.bmp_w, st.bmp_h)
    });
    if !bitmap.is_null() && bmp_w > 0 && bmp_h > 0 {
        let mut client = Rect::default();
        // SAFETY: `hwnd` and `hdc` are valid during `WM_PAINT`; `mem_dc` restores `old` and deletes cleanly.
        unsafe {
            let client_ok = GetClientRect(hwnd, &mut client) != 0;
            let dst_w = if client_ok && client.width() > 0 {
                client.width()
            } else {
                bmp_w as i32
            };
            let dst_h = if client_ok && client.height() > 0 {
                client.height()
            } else {
                bmp_h as i32
            };
            let mem_dc = CreateCompatibleDC(hdc);
            if !mem_dc.is_null() {
                let old = SelectObject(mem_dc, bitmap);
                if dst_w == bmp_w as i32 && dst_h == bmp_h as i32 {
                    let _ = BitBlt(hdc, 0, 0, dst_w, dst_h, mem_dc, 0, 0, SRCCOPY);
                } else {
                    SetStretchBltMode(hdc, HALFTONE);
                    SetBrushOrgEx(hdc, 0, 0, ptr::null_mut());
                    let _ = StretchBlt(
                        hdc,
                        0,
                        0,
                        dst_w,
                        dst_h,
                        mem_dc,
                        0,
                        0,
                        bmp_w as i32,
                        bmp_h as i32,
                        SRCCOPY,
                    );
                }
                SelectObject(mem_dc, old);
                DeleteDC(mem_dc);
            }
        }
    }
    // SAFETY: Matches `BeginPaint` above for `hwnd`.
    unsafe { EndPaint(hwnd, &ps) };
}

unsafe extern "system" fn wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| match msg {
        WM_APP_SYNC | WM_TIMER => {
            // SAFETY: Dispatched on the backdrop worker thread for our owned `hwnd`.
            unsafe { sync_on_worker(hwnd) };
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            // SAFETY: Dispatched on the backdrop worker thread for our owned `hwnd`.
            unsafe { paint_backdrop(hwnd) };
            0
        }
        WM_DESTROY => {
            BACKDROP_HWND.store(0, Ordering::Release);
            let old_bmp = LOCAL.with(|cell| cell.borrow_mut().take_bitmap());
            // SAFETY: Releases owned `HBITMAP` outside any `LOCAL` borrow and terminates message loop.
            unsafe {
                if !old_bmp.is_null() {
                    DeleteObject(old_bmp);
                }
                PostQuitMessage(0);
            }
            0
        }
        // SAFETY: Forwards unhandled messages to Win32's default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }))
    .unwrap_or(0)
}

fn worker_main() {
    let class_name: Vec<u16> = "PhencordBackdropWnd".encode_utf16().chain(Some(0)).collect();
    // SAFETY: Null module name returns the host executable's `HINSTANCE`.
    let hinst = unsafe { GetModuleHandleW(ptr::null()) };
    let wc = WndClassExW {
        cb_size: std::mem::size_of::<WndClassExW>() as u32,
        style: 0,
        lpfn_wnd_proc: wnd_proc,
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance: hinst,
        h_icon: ptr::null_mut(),
        h_cursor: ptr::null_mut(),
        hbr_background: ptr::null_mut(),
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: ptr::null_mut(),
    };
    // SAFETY: `wc` points to NUL-terminated `class_name` alive across `RegisterClassExW`/`CreateWindowExW`.
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class_name.as_ptr(),
            ptr::null(),
            WS_POPUP | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        log::warn!("backdrop(windows): CreateWindowExW failed");
        crate::set_drawn(false);
        return;
    }

    // SAFETY: `hwnd` was just created on this thread.
    let _ = unsafe { apply_rounded_corners(hwnd) };
    BACKDROP_HWND.store(hwnd as usize, Ordering::Release);

    // SAFETY: Installs out-of-context WinEvent hooks for the current process on this message-loop thread.
    let hooks = unsafe {
        let pid = GetCurrentProcessId();
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNTHREAD;
        let h1 = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            ptr::null_mut(),
            win_event_cb,
            pid,
            0,
            flags,
        );
        let h2 = SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZEEND,
            ptr::null_mut(),
            win_event_cb,
            pid,
            0,
            flags,
        );
        let h3 = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            ptr::null_mut(),
            win_event_cb,
            pid,
            0,
            flags,
        );
        sync_on_worker(hwnd);
        [h1, h2, h3]
    };

    // SAFETY: Standard Win32 message loop for `hwnd`; unhooks all WinEvent hooks on exit.
    unsafe {
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
        for hook in hooks {
            if !hook.is_null() {
                UnhookWinEvent(hook);
            }
        }
    }
    BACKDROP_HWND.store(0, Ordering::Release);
}
