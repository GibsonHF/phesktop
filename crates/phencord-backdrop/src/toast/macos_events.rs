//! macOS `PhencordToastView` AppKit draw, mouse-hover, cursor, and click-dispatch callbacks.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::{Arc, PoisonError};
use std::time::Instant;

use super::layout::{PromptHit, PromptLayout};
#[cfg(test)]
use super::macos::TEST_RENDER_OVERRIDE;
use super::macos::{
    cancel_dismiss_timer, ensure_anim_timer, ActiveContent, ActiveSession, ACTIVE_SESSION,
    TOAST_LIFECYCLE,
};
use super::macos_classes::ViewCallbacks;
use super::macos_draw_card::draw_toast_card;
use super::macos_objc::{
    cls, dispatch_async_f, msg_send, msg_send_rect, sel, AutoreleasePool, CGPoint, CGRect, Id, Sel,
    _dispatch_main_q,
};
use super::macos_window::begin_exit_if_matching;
use super::{DismissCallback, DismissKind, PromptCallback};

extern "C" fn toast_view_draw_rect(this: Id, _cmd: Sel, _dirty: CGRect) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        #[cfg(test)]
        let snap = TEST_RENDER_OVERRIDE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .or_else(|| {
                ACTIVE_SESSION
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .map(ActiveSession::snapshot)
            });
        #[cfg(not(test))]
        let snap = ACTIVE_SESSION
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(ActiveSession::snapshot);

        let Some(mode) = snap else {
            return;
        };
        // SAFETY: Called by AppKit during `drawRect:` / `cacheDisplayInRect:` on a live `NSView`.
        unsafe {
            let _pool = AutoreleasePool::new();
            let bounds = msg_send_rect(this, sel(c"bounds"));
            draw_toast_card(bounds, &mode);
        }
    }));
}

fn update_hover(view: Id, next: PromptHit) {
    let (changed, pointer_cursor) = {
        let mut guard = ACTIVE_SESSION
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(sess) = guard.as_mut() else {
            return;
        };
        if !sess.is_interactive {
            return;
        }
        let changed = sess.hover != next;
        sess.hover = next;
        let busy_or_done = matches!(
            &sess.content,
            ActiveContent::Prompt { sm, .. } if sm.is_busy() || sm.is_complete()
        );
        let pointer = match next {
            PromptHit::PrimaryButton => !busy_or_done,
            PromptHit::SecondaryButton | PromptHit::CloseButton => true,
            PromptHit::None => false,
        };
        (changed, pointer)
    };
    if changed && !view.is_null() {
        // SAFETY: Main thread UI redraw and cursor feedback.
        unsafe {
            let cursor: Id = if pointer_cursor {
                msg_send!(cls(c"NSCursor"), sel(c"pointingHandCursor") => Id)
            } else {
                msg_send!(cls(c"NSCursor"), sel(c"arrowCursor") => Id)
            };
            if !cursor.is_null() {
                msg_send!(cursor, sel(c"set") => ());
            }
            msg_send!(view, sel(c"setNeedsDisplay:"); (1i8, i8) => ());
        }
    }
}

extern "C" fn toast_view_mouse_moved(this: Id, _cmd: Sel, event: Id) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() || event.is_null() {
            return;
        }
        // SAFETY: Converts `NSEvent.locationInWindow` into flipped view coordinates on main thread.
        unsafe {
            let _pool = AutoreleasePool::new();
            let win_pt: CGPoint = msg_send!(event, sel(c"locationInWindow") => CGPoint);
            let pt: CGPoint = msg_send!(
                this,
                sel(c"convertPoint:fromView:");
                (win_pt, CGPoint), (ptr::null_mut(), Id)
                => CGPoint
            );
            let (single_btn, show_close) = ACTIVE_SESSION
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map_or((false, true), ActiveSession::hit_flags);
            let hit = PromptLayout::STANDARD.hit_test_top_left_for(pt.x, pt.y, single_btn, show_close);
            update_hover(this, hit);
        }
    }));
}

extern "C" fn toast_view_mouse_exited(this: Id, _cmd: Sel, _event: Id) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        update_hover(this, PromptHit::None);
    }));
}

/// Routes a top-left-origin click inside `win_id` to `on_update`, `on_dismiss(Later|Close)`,
/// or plain-toast dismiss. Extracted so macOS unit tests verify live click dispatch without a window.
pub(super) unsafe fn dispatch_click_for_window(win_id: usize, view: Id, pt: CGPoint) {
    let mut fire_update: Option<PromptCallback> = None;
    let mut fire_dismiss: Option<(DismissCallback, DismissKind)> = None;
    let mut should_exit_gen: Option<u64> = None;
    let mut redraw_and_animate = false;

    {
        let mut guard = ACTIVE_SESSION
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(sess) = guard.as_mut() {
            if !sess.anim.is_exiting() {
                match &mut sess.content {
                    ActiveContent::Plain { .. } => {
                        should_exit_gen = TOAST_LIFECYCLE
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .request_click_dismiss(win_id);
                    }
                    ActiveContent::Prompt {
                        secondary_label,
                        primary_dismisses,
                        sm,
                        on_update,
                        on_dismiss,
                        ..
                    } => {
                        let single_btn = sm.is_single_button(secondary_label.is_some());
                        let show_close = sm.show_close();
                        match PromptLayout::STANDARD
                            .hit_test_top_left_for(pt.x, pt.y, single_btn, show_close)
                        {
                            PromptHit::PrimaryButton => {
                                if *primary_dismisses {
                                    should_exit_gen = TOAST_LIFECYCLE
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .request_click_dismiss(win_id);
                                    if should_exit_gen.is_some() {
                                        fire_dismiss =
                                            Some((Arc::clone(on_dismiss), DismissKind::Later));
                                    }
                                } else if sm.on_primary_click() {
                                    sess.anim.sync_progress(sm.progress(), true, Instant::now());
                                    fire_update = Some(Arc::clone(on_update));
                                    redraw_and_animate = true;
                                }
                            }
                            PromptHit::SecondaryButton => {
                                should_exit_gen = TOAST_LIFECYCLE
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .request_click_dismiss(win_id);
                                if should_exit_gen.is_some() {
                                    fire_dismiss =
                                        Some((Arc::clone(on_dismiss), DismissKind::Later));
                                }
                            }
                            PromptHit::CloseButton => {
                                should_exit_gen = TOAST_LIFECYCLE
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .request_click_dismiss(win_id);
                                if should_exit_gen.is_some() {
                                    fire_dismiss =
                                        Some((Arc::clone(on_dismiss), DismissKind::Close));
                                }
                            }
                            PromptHit::None => {}
                        }
                    }
                }
            }
        }
    }

    if redraw_and_animate && !view.is_null() {
        // SAFETY: Caller passes a live `NSView` on the main thread.
        unsafe {
            msg_send!(view, sel(c"setNeedsDisplay:"); (1i8, i8) => ());
            ensure_anim_timer();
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
    if let Some(gen) = should_exit_gen {
        cancel_dismiss_timer();
        if !view.is_null() {
            // SAFETY: Schedules smooth 140ms fade-out exit on `_dispatch_main_q`.
            unsafe {
                dispatch_async_f(
                    &_dispatch_main_q as *const c_void,
                    gen as usize as *mut c_void,
                    begin_exit_if_matching,
                );
            }
        }
    }
}

pub(super) extern "C" fn toast_view_mouse_down(this: Id, _cmd: Sel, event: Id) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return;
        }
        // SAFETY: Invoked on main thread during AppKit `sendEvent:` with a live `NSView`.
        unsafe {
            let _pool = AutoreleasePool::new();
            let win: Id = msg_send!(this, sel(c"window") => Id);
            if win.is_null() {
                return;
            }
            let pt = if !event.is_null() {
                let win_pt: CGPoint = msg_send!(event, sel(c"locationInWindow") => CGPoint);
                msg_send!(
                    this,
                    sel(c"convertPoint:fromView:");
                    (win_pt, CGPoint), (ptr::null_mut(), Id)
                    => CGPoint
                )
            } else {
                CGPoint::default()
            };
            dispatch_click_for_window(win as usize, this, pt);
        }
    }));
}

pub(super) fn view_callbacks() -> ViewCallbacks {
    ViewCallbacks {
        draw_rect: toast_view_draw_rect,
        mouse_down: toast_view_mouse_down,
        mouse_moved: toast_view_mouse_moved,
        mouse_exited: toast_view_mouse_exited,
    }
}
