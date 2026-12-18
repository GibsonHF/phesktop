//! Native Windows Discord-styled interactive update popup state, worker loop, and public API.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

use crate::windows::win32::{
    apply_rounded_corners, find_discord_host_hwnd, scale_px, set_dwm_border_color,
    visible_window_rect, window_dpi, CreateWindowExW, DeleteObject, DispatchMessageW, GetMessageW,
    GetModuleHandleW, InvalidateRect, KillTimer, Msg, PostMessageW, Rect, RegisterClassExW,
    SetTimer, SetWindowPos, ShowWindow, WndClassExW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use super::anim::ToastAnimState;
use super::layout::{
    PromptHit, PromptStateMachine, PROMPT_HEIGHT, PROMPT_WIDTH, TOAST_HEIGHT, TOAST_WIDTH,
};
use super::style::{CARD_BORDER, CARD_RADIUS};
use super::windows_gdi::WinRenderMode;
use super::windows_proc::wnd_proc;
use super::{
    DismissCallback, PromptCallback, PromptHeaderMeta, PromptProgress, PromptTone,
    UpdatePromptSpec,
};

const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const LWA_ALPHA: u32 = 0x0000_0002;
const HWND_TOPMOST: *mut c_void = -1isize as *mut c_void;

pub(super) const WM_APP_SHOW: u32 = 0x8000 + 0x0112;
pub(super) const WM_APP_STATUS: u32 = 0x8000 + 0x0113;
pub(super) const WM_APP_HIDE: u32 = 0x8000 + 0x0114;

pub(super) const TIMER_DISMISS_ID: usize = 1;
pub(super) const TIMER_ANIM_ID: usize = 2;
const TOAST_DISMISS_MS: u32 = 7_000;
pub(super) const ANIM_INTERVAL_MS: u32 = 16;
const SPI_GETWORKAREA: u32 = 0x0030;

// SAFETY: Standard Windows SDK `user32.dll` symbol declarations matching Win32 ABI.
#[link(name = "user32")]
unsafe extern "system" {
    fn GetSystemMetrics(index: i32) -> i32;
    fn SystemParametersInfoW(action: u32, param: u32, pv_param: *mut c_void, winini: u32) -> i32;
    fn SetLayeredWindowAttributes(hwnd: *mut c_void, cr_key: u32, alpha: u8, flags: u32) -> i32;
    fn SetWindowRgn(hwnd: *mut c_void, hrgn: *mut c_void, redraw: i32) -> i32;
}

// SAFETY: Standard Windows SDK `gdi32.dll` symbol declarations matching Win32 ABI.
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> *mut c_void;
}

pub(super) enum WinContent {
    Plain {
        title: String,
        body: String,
    },
    Prompt {
        tone: PromptTone,
        header_meta: PromptHeaderMeta,
        secondary_label: Option<String>,
        primary_dismisses: bool,
        sm: Box<PromptStateMachine>,
        on_update: PromptCallback,
        on_dismiss: DismissCallback,
    },
}

pub(super) struct WinSession {
    pub(super) content: WinContent,
    pub(super) anim: ToastAnimState,
    pub(super) hover: PromptHit,
    pub(super) pressed: PromptHit,
    pub(super) tracking_mouse: bool,
    pub(super) resting_x: i32,
    pub(super) resting_y: i32,
    pub(super) width_px: i32,
    pub(super) height_px: i32,
    pub(super) dpi: u32,
}

impl WinSession {
    pub(super) fn is_interactive(&self) -> bool {
        matches!(self.content, WinContent::Prompt { .. })
    }

    pub(super) fn hit_flags(&self) -> (bool, bool) {
        match &self.content {
            WinContent::Plain { .. } => (false, false),
            WinContent::Prompt {
                secondary_label,
                sm,
                ..
            } => (
                sm.is_single_button(secondary_label.is_some()),
                sm.show_close(),
            ),
        }
    }

    pub(super) fn snapshot(&self) -> WinRenderMode {
        match &self.content {
            WinContent::Plain { title, body } => WinRenderMode::Plain {
                title: title.clone(),
                body: body.clone(),
            },
            WinContent::Prompt {
                tone,
                header_meta,
                secondary_label,
                sm,
                ..
            } => WinRenderMode::Prompt {
                tone: sm.effective_tone(*tone),
                title: sm.title_text().to_owned(),
                header_meta: header_meta.clone(),
                body: sm.body_text().to_owned(),
                primary_label: sm.primary_label().to_owned(),
                secondary_label: secondary_label.clone(),
                single_button: sm.is_single_button(secondary_label.is_some()),
                show_close: sm.show_close(),
                progress: sm.progress().clone(),
                is_busy: sm.is_busy(),
                is_error: sm.is_error(),
                is_complete: sm.is_complete(),
                hover: self.hover,
                displayed_progress: self.anim.displayed_progress,
                shimmer_pos: self.anim.shimmer_pos,
                icon_bob_px: self.anim.icon_bob_px,
                medallion_pulse: self.anim.medallion_pulse,
            },
        }
    }
}

static SESSION: OnceLock<Mutex<Option<WinSession>>> = OnceLock::new();
pub(super) static TOAST_HWND: AtomicUsize = AtomicUsize::new(0);
pub(super) static DWM_ROUNDED: AtomicBool = AtomicBool::new(false);
static WORKER_STARTED: OnceLock<()> = OnceLock::new();

pub(super) fn session_lock() -> &'static Mutex<Option<WinSession>> {
    SESSION.get_or_init(|| Mutex::new(None))
}

fn ensure_worker_and_post(msg: u32) {
    WORKER_STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("phencord-toast-win32".to_owned())
            .spawn(worker_main);
    });
    let hwnd = TOAST_HWND.load(Ordering::Acquire) as *mut c_void;
    if !hwnd.is_null() {
        // SAFETY: `PostMessageW` safely rejects invalid handles; custom `WM_APP_*` carry no pointers.
        unsafe {
            let _ = PostMessageW(hwnd, msg, 0, 0);
        }
    }
}

pub(super) fn try_replace_with_plain_toast(
    slot: &mut Option<WinSession>,
    title: &str,
    body: &str,
) -> bool {
    if slot
        .as_ref()
        .is_some_and(|s| s.is_interactive() && !s.anim.is_exiting())
    {
        log::debug!(
            "toast(windows): keeping active update prompt; skipping transient toast '{title}'"
        );
        return false;
    }
    *slot = Some(WinSession {
        content: WinContent::Plain {
            title: title.to_owned(),
            body: body.to_owned(),
        },
        anim: ToastAnimState::new_entering(Instant::now()),
        hover: PromptHit::None,
        pressed: PromptHit::None,
        tracking_mouse: false,
        resting_x: 0,
        resting_y: 0,
        width_px: TOAST_WIDTH as i32,
        height_px: TOAST_HEIGHT as i32,
        dpi: 96,
    });
    true
}

pub fn show_update_toast(title: &str, body: &str) {
    {
        let mut guard = session_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !try_replace_with_plain_toast(&mut guard, title, body) {
            return;
        }
    }
    ensure_worker_and_post(WM_APP_SHOW);
}

pub fn show_update_prompt(spec: UpdatePromptSpec) {
    let sm = Box::new(PromptStateMachine::new(
        spec.title,
        spec.busy_title,
        spec.complete_title,
        spec.body,
        spec.primary_label,
        spec.busy_primary_label,
    ));
    *session_lock()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(WinSession {
        content: WinContent::Prompt {
            tone: spec.tone,
            header_meta: spec.header_meta,
            secondary_label: spec.secondary_label,
            primary_dismisses: spec.primary_dismisses,
            sm,
            on_update: spec.on_update,
            on_dismiss: spec.on_dismiss,
        },
        anim: ToastAnimState::new_entering(Instant::now()),
        hover: PromptHit::None,
        pressed: PromptHit::None,
        tracking_mouse: false,
        resting_x: 0,
        resting_y: 0,
        width_px: PROMPT_WIDTH as i32,
        height_px: PROMPT_HEIGHT as i32,
        dpi: 96,
    });
    ensure_worker_and_post(WM_APP_SHOW);
}

pub fn update_prompt_status(text: &str, progress: PromptProgress, is_error: bool, busy: bool) {
    let updated = {
        let mut g = session_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(sess) = g.as_mut() {
            if let WinContent::Prompt { sm, .. } = &mut sess.content {
                sm.apply_status(text, progress, is_error, busy);
                sess.anim
                    .sync_progress(sm.progress(), sm.is_busy(), Instant::now());
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if updated {
        ensure_worker_and_post(WM_APP_STATUS);
    }
}

pub fn dismiss_update_prompt() {
    let started = {
        let mut g = session_lock()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        g.as_mut().is_some_and(|s| s.anim.start_exit(Instant::now()))
    };
    if started {
        ensure_worker_and_post(WM_APP_HIDE);
    }
}

unsafe fn compute_anchor_pos(hwnd: *mut c_void, w: i32, h: i32, dpi: u32) -> (i32, i32) {
    let margin = scale_px(18, dpi);
    let pad = scale_px(8, dpi);
    // SAFETY: Queries Discord host window rect or primary monitor work area via Win32.
    unsafe {
        let host = find_discord_host_hwnd(hwnd);
        if let Some(r) = (!host.is_null()).then(|| visible_window_rect(host)).flatten() {
            return (
                (r.right - w - margin).max(r.left + pad),
                (r.bottom - h - margin).max(r.top + pad),
            );
        }
        let mut work = Rect::default();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut Rect).cast(), 0) != 0
            && work.width() > 0
            && work.height() > 0
        {
            return (
                (work.right - w - margin).max(work.left + pad),
                (work.bottom - h - margin).max(work.top + pad),
            );
        }
        let taskbar = scale_px(48, dpi);
        let sw = GetSystemMetrics(0).max(w + margin);
        let sh = GetSystemMetrics(1).max(h + margin + taskbar);
        (sw - w - margin, sh - h - margin - taskbar)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn apply_win_anim(
    hwnd: *mut c_void,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi: u32,
    alpha: f64,
    slide_down: f64,
    show: bool,
) {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let y_off = scale_px(slide_down.round() as i32, dpi);
    let flags = if show { SWP_NOACTIVATE | SWP_SHOWWINDOW } else { SWP_NOACTIVATE };
    // SAFETY: Runs on toast worker thread owning `hwnd`.
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y + y_off, w, h, flags);
    }
}

pub(super) unsafe fn show_on_worker(hwnd: *mut c_void) {
    // SAFETY: Queries host/monitor DPI and updates layered window geometry on worker thread.
    let (interactive, x, y, w, h, dpi, alpha, slide) = unsafe {
        let host = find_discord_host_hwnd(hwnd);
        let dpi = window_dpi(if !host.is_null() { host } else { hwnd });
        let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sess) = g.as_mut() else {
            return;
        };
        let (lw, lh) = if sess.is_interactive() {
            (PROMPT_WIDTH as i32, PROMPT_HEIGHT as i32)
        } else {
            (TOAST_WIDTH as i32, TOAST_HEIGHT as i32)
        };
        let w = scale_px(lw, dpi);
        let h = scale_px(lh, dpi);
        let (x, y) = compute_anchor_pos(hwnd, w, h, dpi);
        sess.resting_x = x;
        sess.resting_y = y;
        sess.width_px = w;
        sess.height_px = h;
        sess.dpi = dpi;
        let now = Instant::now();
        sess.anim = ToastAnimState::new_entering(now);
        if let WinContent::Prompt { sm, .. } = &sess.content {
            sess.anim.sync_progress(sm.progress(), sm.is_busy(), now);
        }
        (sess.is_interactive(), x, y, w, h, dpi, sess.anim.alpha, sess.anim.y_slide_down)
    };
    // SAFETY: Applies rounded clip region ONLY on Win10 fallback (Win11 uses anti-aliased DWM corners).
    unsafe {
        if !DWM_ROUNDED.load(Ordering::Acquire) {
            let diam = (scale_px(CARD_RADIUS as i32, dpi) * 2).max(2);
            let hrgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, diam, diam);
            if !hrgn.is_null() && SetWindowRgn(hwnd, hrgn, 1) == 0 {
                DeleteObject(hrgn);
            }
        }
        let _ = KillTimer(hwnd, TIMER_DISMISS_ID);
        apply_win_anim(hwnd, x, y, w, h, dpi, alpha, slide, true);
        let _ = InvalidateRect(hwnd, ptr::null(), 0);
        let _ = SetTimer(hwnd, TIMER_ANIM_ID, ANIM_INTERVAL_MS, ptr::null());
        if !interactive {
            let _ = SetTimer(hwnd, TIMER_DISMISS_ID, TOAST_DISMISS_MS, ptr::null());
        }
    }
}

pub(super) unsafe fn refresh_resting_pos_for_exit(hwnd: *mut c_void) {
    // SAFETY: Queries live `hwnd` bounds on the worker thread so exit fades from live coordinates.
    let live = unsafe { visible_window_rect(hwnd) };
    if let Some(rc) = live {
        let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(sess) = g.as_mut() {
            let y_off = scale_px(sess.anim.y_slide_down.round() as i32, sess.dpi);
            sess.resting_x = rc.left;
            sess.resting_y = rc.top - y_off;
        }
    }
}

pub(super) unsafe fn handle_anim_tick(hwnd: *mut c_void) {
    let now = Instant::now();
    let step = {
        let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sess) = g.as_mut() else {
            return;
        };
        let transform_changed = sess.anim.tick(now);
        let out = (
            sess.resting_x,
            sess.resting_y,
            sess.width_px,
            sess.height_px,
            sess.dpi,
            sess.anim.alpha,
            sess.anim.y_slide_down,
            transform_changed,
            sess.anim.is_exited(),
            sess.anim.needs_tick(),
        );
        if out.8 {
            *g = None;
        }
        out
    };
    // SAFETY: Runs on toast worker thread owning `hwnd`.
    unsafe {
        if step.8 {
            let _ = KillTimer(hwnd, TIMER_ANIM_ID);
            let _ = KillTimer(hwnd, TIMER_DISMISS_ID);
            ShowWindow(hwnd, SW_HIDE);
            return;
        }
        if step.7 {
            apply_win_anim(hwnd, step.0, step.1, step.2, step.3, step.4, step.5, step.6, false);
        }
        let _ = InvalidateRect(hwnd, ptr::null(), 0);
        if !step.9 {
            let _ = KillTimer(hwnd, TIMER_ANIM_ID);
        }
    }
}

fn worker_main() {
    let class_name: Vec<u16> = "PhencordToastWnd".encode_utf16().chain(Some(0)).collect();
    // SAFETY: Null returns host process `HINSTANCE`.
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
    // SAFETY: Registers window class and creates layered non-activating popup HWND.
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            class_name.as_ptr(),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            PROMPT_WIDTH as i32,
            PROMPT_HEIGHT as i32,
            ptr::null_mut(),
            ptr::null_mut(),
            hinst,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        log::warn!("toast(windows): CreateWindowExW failed");
        return;
    }
    // SAFETY: Applies Windows 11 smooth DWM rounded corners + border and runs message loop until `WM_QUIT`.
    unsafe {
        let dwm_ok = apply_rounded_corners(hwnd);
        DWM_ROUNDED.store(dwm_ok, Ordering::Release);
        if dwm_ok {
            set_dwm_border_color(hwnd, CARD_BORDER.colorref_over_card());
        }
        TOAST_HWND.store(hwnd as usize, Ordering::Release);
        show_on_worker(hwnd);
        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
    TOAST_HWND.store(0, Ordering::Release);
}

#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
