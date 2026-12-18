//! Win32 window procedure (`wnd_proc`) handling hover tracking, cursor feedback, click routing,
//! animations, and buffered painting for the Discord-styled update popup.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Instant;

use crate::windows::win32::{
    BeginPaint, DefWindowProcW, EndPaint, InvalidateRect, KillTimer, PaintStruct, PostQuitMessage,
    SetTimer, WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_TIMER,
};

use super::layout::{PromptHit, PromptLayout};
use super::windows::{
    dismiss_update_prompt, handle_anim_tick, refresh_resting_pos_for_exit, session_lock,
    show_on_worker, WinContent, WinSession, ANIM_INTERVAL_MS, TIMER_ANIM_ID, TIMER_DISMISS_ID,
    TOAST_HWND, WM_APP_HIDE, WM_APP_SHOW, WM_APP_STATUS,
};
use super::windows_paint::paint_toast_buffered;
use super::{DismissCallback, DismissKind, PromptCallback};

const WM_SETCURSOR: u32 = 0x0020;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSELEAVE: u32 = 0x02A3;

const TME_LEAVE: u32 = 0x0000_0002;
const IDC_ARROW: *const u16 = 32512usize as *const u16;
const IDC_HAND: *const u16 = 32649usize as *const u16;

#[repr(C)]
struct TrackMouseEventStruct {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: *mut c_void,
    dw_hover_time: u32,
}

// SAFETY: Standard Windows SDK `user32.dll` symbol declarations matching Win32 ABI.
#[link(name = "user32")]
unsafe extern "system" {
    fn TrackMouseEvent(tme: *mut TrackMouseEventStruct) -> i32;
    fn LoadCursorW(hinst: *mut c_void, name: *const u16) -> *mut c_void;
    fn SetCursor(hcursor: *mut c_void) -> *mut c_void;
}

fn lparam_to_logical(lparam: isize, dpi: u32) -> (f64, f64) {
    let px = (lparam & 0xFFFF) as i16 as f64;
    let py = ((lparam >> 16) & 0xFFFF) as i16 as f64;
    let scale = f64::from(dpi.max(96)) / 96.0;
    (px / scale, py / scale)
}

pub(super) unsafe extern "system" fn wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    catch_unwind(AssertUnwindSafe(|| match msg {
        WM_APP_SHOW => {
            // SAFETY: Dispatched on toast worker thread.
            unsafe { show_on_worker(hwnd) };
            0
        }
        WM_APP_STATUS => {
            let needs_anim = session_lock()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|s| s.anim.needs_tick());
            // SAFETY: Triggers repaint and animation timer if busy.
            unsafe {
                let _ = InvalidateRect(hwnd, ptr::null(), 0);
                if needs_anim {
                    let _ = SetTimer(hwnd, TIMER_ANIM_ID, ANIM_INTERVAL_MS, ptr::null());
                }
            }
            0
        }
        WM_APP_HIDE => {
            // SAFETY: Anchors exit fade at live window bounds and starts fade-out timer.
            unsafe {
                refresh_resting_pos_for_exit(hwnd);
                let _ = KillTimer(hwnd, TIMER_DISMISS_ID);
                let _ = SetTimer(hwnd, TIMER_ANIM_ID, ANIM_INTERVAL_MS, ptr::null());
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_DISMISS_ID {
                dismiss_update_prompt();
            } else if wparam == TIMER_ANIM_ID {
                // SAFETY: Worker thread owns `hwnd`.
                unsafe { handle_anim_tick(hwnd) };
            }
            0
        }
        WM_MOUSEMOVE => {
            let (changed, need_track) = {
                let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(sess) = g.as_mut() {
                    if sess.is_interactive() {
                        let (lx, ly) = lparam_to_logical(lparam, sess.dpi);
                        let (single_btn, show_close) = sess.hit_flags();
                        let next = PromptLayout::STANDARD
                            .hit_test_top_left_for(lx, ly, single_btn, show_close);
                        let ch = sess.hover != next;
                        sess.hover = next;
                        let tr = !sess.tracking_mouse;
                        sess.tracking_mouse = true;
                        (ch, tr)
                    } else {
                        (false, false)
                    }
                } else {
                    (false, false)
                }
            };
            // SAFETY: Registers mouse-leave tracking and invalidates on hover change.
            unsafe {
                if need_track {
                    let mut tme = TrackMouseEventStruct {
                        cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                        dw_flags: TME_LEAVE,
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                if changed {
                    let _ = InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let changed = {
                let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(sess) = g.as_mut() {
                    sess.tracking_mouse = false;
                    sess.pressed = PromptHit::None;
                    let ch = sess.hover != PromptHit::None;
                    sess.hover = PromptHit::None;
                    ch
                } else {
                    false
                }
            };
            if changed {
                // SAFETY: Worker thread owns `hwnd`.
                unsafe {
                    let _ = InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_SETCURSOR => {
            let hand = {
                let g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
                g.as_ref().is_some_and(|s| match &s.content {
                    WinContent::Plain { .. } => true,
                    WinContent::Prompt { sm, .. } => match s.hover {
                        PromptHit::PrimaryButton => !sm.is_busy() && !sm.is_complete(),
                        PromptHit::SecondaryButton | PromptHit::CloseButton => true,
                        PromptHit::None => false,
                    },
                })
            };
            // SAFETY: Sets standard system cursor on mouse move.
            unsafe {
                let cur = LoadCursorW(ptr::null_mut(), if hand { IDC_HAND } else { IDC_ARROW });
                if !cur.is_null() {
                    SetCursor(cur);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONDOWN => {
            let dismiss_plain = {
                let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(sess) = g.as_mut() {
                    if sess.is_interactive() {
                        let (lx, ly) = lparam_to_logical(lparam, sess.dpi);
                        let (single_btn, show_close) = sess.hit_flags();
                        sess.pressed = PromptLayout::STANDARD
                            .hit_test_top_left_for(lx, ly, single_btn, show_close);
                        false
                    } else {
                        true
                    }
                } else {
                    false
                }
            };
            if dismiss_plain {
                dismiss_update_prompt();
            }
            0
        }
        WM_LBUTTONUP => {
            let mut fire_update: Option<PromptCallback> = None;
            let mut fire_dismiss: Option<(DismissCallback, DismissKind)> = None;
            let mut start_exit = false;
            let mut redraw_anim = false;
            {
                let mut g = session_lock().lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(sess) = g.as_mut() {
                    let pressed = sess.pressed;
                    sess.pressed = PromptHit::None;
                    let (lx, ly) = lparam_to_logical(lparam, sess.dpi);
                    let (single_btn, show_close) = sess.hit_flags();
                    let hit = PromptLayout::STANDARD
                        .hit_test_top_left_for(lx, ly, single_btn, show_close);
                    if !sess.anim.is_exiting() && hit == pressed {
                        if let WinContent::Prompt {
                            primary_dismisses,
                            sm,
                            on_update,
                            on_dismiss,
                            ..
                        } = &mut sess.content
                        {
                            match hit {
                                PromptHit::PrimaryButton if *primary_dismisses => {
                                    if sess.anim.start_exit(Instant::now()) {
                                        fire_dismiss =
                                            Some((Arc::clone(on_dismiss), DismissKind::Later));
                                        start_exit = true;
                                    }
                                }
                                PromptHit::PrimaryButton if sm.on_primary_click() => {
                                    sess.anim.sync_progress(sm.progress(), true, Instant::now());
                                    fire_update = Some(Arc::clone(on_update));
                                    redraw_anim = true;
                                }
                                PromptHit::SecondaryButton | PromptHit::CloseButton
                                    if sess.anim.start_exit(Instant::now()) =>
                                {
                                    let kind = if hit == PromptHit::SecondaryButton {
                                        DismissKind::Later
                                    } else {
                                        DismissKind::Close
                                    };
                                    fire_dismiss = Some((Arc::clone(on_dismiss), kind));
                                    start_exit = true;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            if start_exit {
                // SAFETY: Worker thread owns `hwnd`; refresh live coordinates before fade-out.
                unsafe { refresh_resting_pos_for_exit(hwnd) };
            }
            if redraw_anim || start_exit {
                // SAFETY: Worker thread owns `hwnd`.
                unsafe {
                    let _ = InvalidateRect(hwnd, ptr::null(), 0);
                    let _ = SetTimer(hwnd, TIMER_ANIM_ID, ANIM_INTERVAL_MS, ptr::null());
                }
            }
            if let Some(cb) = fire_update {
                let _ = std::thread::Builder::new()
                    .name("phencord-prompt-action".to_owned())
                    .spawn(move || cb());
            }
            if let Some((cb, kind)) = fire_dismiss {
                let _ = std::thread::Builder::new()
                    .name("phencord-prompt-dismiss".to_owned())
                    .spawn(move || cb(kind));
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let snap = session_lock()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(WinSession::snapshot);
            // SAFETY: Paired `BeginPaint`/`EndPaint` on `WM_PAINT`.
            unsafe {
                let mut ps: PaintStruct = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_null() {
                    if let Some(mode) = snap {
                        paint_toast_buffered(hwnd, hdc, &mode);
                    }
                    EndPaint(hwnd, &ps);
                }
            }
            0
        }
        WM_DESTROY => {
            TOAST_HWND.store(0, Ordering::Release);
            // SAFETY: Terminates this worker thread's message loop cleanly.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: Delegates unhandled messages to default Win32 window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }))
    .unwrap_or(0)
}
