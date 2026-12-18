//! Windows backdrop host tracking, CPU rendering, and z-order synchronization.
//!
//! All `LOCAL` `RefCell` borrows are strictly short-lived and released before any Win32 call
//! or `set_drawn` notification so re-entrant `wnd_proc` messages cannot panic.

use std::ffi::c_void;
use std::ptr;
use std::sync::PoisonError;

use crate::render_cpu::render_backdrop_bgra_scaled;

use super::win32::{
    create_dib_from_bgra, find_discord_host_hwnd, set_window_transparent, visible_window_rect,
    DeleteObject, GetWindow, InvalidateRect, IsIconic, IsWindow, IsWindowVisible, KillTimer,
    SetTimer, SetWindowPos, ShowWindow, GW_HWNDNEXT, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
};
use super::{shared_state, LOCAL, TIMER_POLL_ID, TIMER_POLL_MS};

/// Hides the backdrop popup outside any `LOCAL` borrow to avoid `wnd_proc` re-entrancy panics.
///
/// # Safety
/// Must be called on the backdrop worker thread with no active `LOCAL` borrow.
unsafe fn hide_backdrop(wp_hwnd: *mut c_void, mark_not_drawn: bool) {
    let was_visible = LOCAL.with(|cell| {
        let mut st = cell.borrow_mut();
        let v = st.visible;
        st.visible = false;
        st.last_rect = None;
        v
    });
    if was_visible {
        // SAFETY: `wp_hwnd` belongs to the current worker thread; no `LOCAL` borrow is active.
        unsafe { ShowWindow(wp_hwnd, SW_HIDE) };
    }
    if mark_not_drawn {
        crate::set_drawn(false);
    }
}

/// Resolves and validates Discord's visible host window without holding any `LOCAL` borrow.
///
/// # Safety
/// Must be called on the backdrop worker thread with no active `LOCAL` borrow.
unsafe fn resolve_active_host(wp_hwnd: *mut c_void) -> Option<*mut c_void> {
    let cur_host = LOCAL.with(|cell| cell.borrow().host_hwnd);
    // SAFETY: `IsWindow`/`IsWindowVisible` accept any `HWND` safely on Windows.
    let (cur_valid, cur_visible) = unsafe {
        if cur_host.is_null() || IsWindow(cur_host) == 0 {
            (false, false)
        } else {
            (true, IsWindowVisible(cur_host) != 0)
        }
    };

    let host = if !cur_valid || !cur_visible {
        // SAFETY: Enumerates top-level windows in the current process excluding `wp_hwnd`.
        let found = unsafe { find_discord_host_hwnd(wp_hwnd) };
        if !found.is_null() && found != cur_host {
            LOCAL.with(|cell| {
                let mut st = cell.borrow_mut();
                st.host_hwnd = found;
                st.host_transparent = false;
                st.last_rect = None;
            });
            found
        } else if !cur_valid {
            LOCAL.with(|cell| {
                let mut st = cell.borrow_mut();
                st.host_hwnd = ptr::null_mut();
                st.host_transparent = false;
            });
            // SAFETY: No `LOCAL` borrow held while hiding `wp_hwnd` and updating drawn state.
            unsafe { hide_backdrop(wp_hwnd, true) };
            return None;
        } else {
            // SAFETY: Existing host is hidden and no replacement host exists yet.
            unsafe { hide_backdrop(wp_hwnd, false) };
            return None;
        }
    } else {
        cur_host
    };

    // SAFETY: `host` was just verified live and visible.
    if unsafe { IsIconic(host) } != 0 {
        // SAFETY: Hides backdrop while Discord is minimized without holding `LOCAL`.
        unsafe { hide_backdrop(wp_hwnd, false) };
        return None;
    }
    Some(host)
}

/// # Safety
/// Must be called on the backdrop worker thread for its live `wp_hwnd` with no active `LOCAL` borrow.
pub(super) unsafe fn sync_on_worker(wp_hwnd: *mut c_void) {
    let (enabled, image, cfg, gen) = {
        let g = shared_state()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (g.enabled, g.image.clone(), g.config.clone(), g.generation)
    };

    if !enabled || image.is_none() {
        let (was_timer, was_visible, restore_host, old_bmp) = LOCAL.with(|cell| {
            let mut st = cell.borrow_mut();
            let timer = st.timer_active;
            st.timer_active = false;
            let vis = st.visible;
            st.visible = false;
            st.last_rect = None;
            let restore = if st.host_transparent {
                st.host_hwnd
            } else {
                ptr::null_mut()
            };
            st.host_transparent = false;
            let bmp = st.take_bitmap();
            st.drawn_gen = gen;
            (timer, vis, restore, bmp)
        });
        // SAFETY: All `LOCAL` borrows are dropped before any Win32 call or `set_drawn` callback.
        unsafe {
            if was_timer {
                KillTimer(wp_hwnd, TIMER_POLL_ID);
            }
            if was_visible {
                ShowWindow(wp_hwnd, SW_HIDE);
            }
            if !restore_host.is_null() && IsWindow(restore_host) != 0 {
                set_window_transparent(restore_host, false);
                let _ = InvalidateRect(restore_host, ptr::null(), 0);
            }
            if !old_bmp.is_null() {
                DeleteObject(old_bmp);
            }
        }
        crate::set_drawn(false);
        return;
    }

    let need_timer = LOCAL.with(|cell| {
        let mut st = cell.borrow_mut();
        let need = !st.timer_active;
        st.timer_active = true;
        need
    });
    if need_timer {
        // SAFETY: `wp_hwnd` belongs to this worker thread; timer messages deliver to `wnd_proc`.
        unsafe { SetTimer(wp_hwnd, TIMER_POLL_ID, TIMER_POLL_MS, ptr::null()) };
    }

    // SAFETY: Called on the backdrop worker thread with no active `LOCAL` borrow.
    let Some(host) = (unsafe { resolve_active_host(wp_hwnd) }) else {
        return;
    };

    // SAFETY: `host` is a live visible Discord window.
    let Some(rect) = (unsafe { visible_window_rect(host) }) else {
        // SAFETY: No `LOCAL` borrow active.
        unsafe { hide_backdrop(wp_hwnd, false) };
        return;
    };
    let w = rect.width() as u32;
    let h = rect.height() as u32;
    if w < 16 || h < 16 {
        // SAFETY: No `LOCAL` borrow active.
        unsafe { hide_backdrop(wp_hwnd, false) };
        return;
    }

    let need_render = LOCAL.with(|cell| {
        let st = cell.borrow();
        st.bitmap.is_null() || st.drawn_gen != gen || st.target_w != w || st.target_h != h
    });
    if need_render {
        if let Some(ref img) = image {
            if let Some((bgra, rw, rh)) = render_backdrop_bgra_scaled(img, w, h, &cfg) {
                // SAFETY: `bgra` has `rw * rh * 4` bytes; returned `HBITMAP` is owned by `LOCAL`.
                let next_bmp = unsafe { create_dib_from_bgra(&bgra, rw, rh) };
                if !next_bmp.is_null() {
                    let old_bmp = LOCAL.with(|cell| {
                        let mut st = cell.borrow_mut();
                        let prev = st.bitmap;
                        st.bitmap = next_bmp;
                        st.bmp_w = rw;
                        st.bmp_h = rh;
                        st.target_w = w;
                        st.target_h = h;
                        st.drawn_gen = gen;
                        prev
                    });
                    // SAFETY: `old_bmp` is detached from `LOCAL` and not selected into any DC.
                    unsafe {
                        if !old_bmp.is_null() {
                            DeleteObject(old_bmp);
                        }
                        let _ = InvalidateRect(wp_hwnd, ptr::null(), 0);
                    }
                }
            }
        }
    }

    let (has_bmp, need_transparent, was_visible, prev_rect) = LOCAL.with(|cell| {
        let st = cell.borrow();
        (
            !st.bitmap.is_null(),
            !st.host_transparent,
            st.visible,
            st.last_rect,
        )
    });
    if !has_bmp {
        return;
    }

    if need_transparent {
        // SAFETY: `host` is a live Discord window and no `LOCAL` borrow is active.
        unsafe { set_window_transparent(host, true) };
        LOCAL.with(|cell| cell.borrow_mut().host_transparent = true);
    }

    // SAFETY: Queries immediate next Z-order sibling below `host` without holding `LOCAL`.
    let z_ok = unsafe { GetWindow(host, GW_HWNDNEXT) } == wp_hwnd;
    if !was_visible || prev_rect != Some(rect) || !z_ok {
        // SAFETY: No `LOCAL` borrow is held, so synchronous `WM_SYNCPAINT`/`WM_PAINT` cannot conflict.
        unsafe {
            let _ = SetWindowPos(
                wp_hwnd,
                host,
                rect.left,
                rect.top,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        LOCAL.with(|cell| {
            let mut st = cell.borrow_mut();
            st.visible = true;
            st.last_rect = Some(rect);
        });
    }

    let was_drawn = crate::is_drawn();
    crate::set_drawn(true);
    if !was_drawn || need_transparent {
        // SAFETY: Triggers a GPUI repaint on `host` after backdrop transparency activates.
        unsafe {
            let _ = InvalidateRect(host, ptr::null(), 0);
        }
    }
}
