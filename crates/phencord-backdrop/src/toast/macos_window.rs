//! macOS AppKit window creation, host lookup, slide/fade animation ticks, and teardown.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::PoisonError;
use std::time::Instant;

use super::anim::ToastAnimState;
use super::layout::{resolve_toast_placement_sized, PromptHit, ToastPlacement, ToastRect};
use super::macos::{
    cancel_dismiss_timer, ensure_anim_timer, schedule_coalesced_dismiss, stop_anim_timer,
    ActiveContent, ActiveSession, ACTIVE_HOST, ACTIVE_SESSION, ACTIVE_TOAST, ACTIVE_VIEW,
    TOAST_LIFECYCLE,
};
use super::macos_classes::{fallback_screen_visible_frame, toast_view_class};
use super::macos_events::view_callbacks;
use super::macos_objc::{
    cls, msg_send, msg_send_rect, sel, AutoreleasePool, CGRect, Id, Sel,
};

const NS_FLOATING_WINDOW_LEVEL: isize = 3;
pub(super) const NS_WINDOW_STYLE_BORDERLESS: usize = 0;
pub(super) const NS_WINDOW_STYLE_NONACTIVATING_PANEL: usize = 1 << 7;
const STANDALONE_COLLECTION_BEHAVIOR: usize = (1 << 0) | (1 << 6) | (1 << 8);

pub(super) struct ShowRequest {
    pub(super) gen: u64,
    pub(super) content: ActiveContent,
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) auto_dismiss: bool,
}

pub(super) fn toast_window_spec(placement: ToastPlacement) -> (&'static std::ffi::CStr, usize, bool) {
    match placement {
        ToastPlacement::ChildOfHost { .. } => (c"NSWindow", NS_WINDOW_STYLE_BORDERLESS, false),
        ToastPlacement::StandaloneOnScreen { .. } => {
            (c"NSPanel", NS_WINDOW_STYLE_NONACTIVATING_PANEL, true)
        }
    }
}

unsafe fn is_window_in_app(app: Id, target: Id) -> bool {
    if app.is_null() || target.is_null() {
        return false;
    }
    // SAFETY: Caller runs on main queue with a valid `NSApplication`.
    unsafe {
        let windows: Id = msg_send!(app, sel(c"windows") => Id);
        if windows.is_null() {
            return false;
        }
        let count: usize = msg_send!(windows, sel(c"count") => usize);
        for i in 0..count {
            let w: Id = msg_send!(windows, sel(c"objectAtIndex:"); (i, usize) => Id);
            if w == target {
                return true;
            }
        }
    }
    false
}

unsafe fn dismiss_active_toast(app: Id) {
    // SAFETY: Main thread teardown of timer, window, host retain, and session callbacks.
    unsafe { stop_anim_timer() };
    cancel_dismiss_timer();
    TOAST_LIFECYCLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear_active_window();
    *ACTIVE_SESSION
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    ACTIVE_VIEW.store(0, Ordering::Release);
    let win = ACTIVE_TOAST.swap(0, Ordering::AcqRel) as Id;
    let host = ACTIVE_HOST.swap(0, Ordering::AcqRel) as Id;
    if !win.is_null() {
        // SAFETY: `win` has `setReleasedWhenClosed:NO` (+1 owned); `host` verified live in `NSApp.windows`.
        unsafe {
            if !host.is_null() && is_window_in_app(app, host) {
                msg_send!(host, sel(c"removeChildWindow:"); (win, Id) => ());
            }
            msg_send!(win, sel(c"orderOut:"); (ptr::null_mut(), Id) => ());
            msg_send!(win, sel(c"close") => ());
            msg_send!(win, sel(c"release") => ());
        }
    }
    if !host.is_null() {
        // SAFETY: Releases the +1 `retain` stored in `ACTIVE_HOST`.
        unsafe { msg_send!(host, sel(c"release") => ()) };
    }
}

unsafe fn apply_window_anim(win: Id, resting: ToastRect, alpha: f64, y_slide_down: f64) {
    if win.is_null() {
        return;
    }
    let frame = CGRect::new(
        resting.x,
        resting.y - y_slide_down,
        resting.width,
        resting.height,
    );
    // SAFETY: Main thread AppKit updates on live `NSWindow`/`NSPanel`.
    unsafe {
        msg_send!(win, sel(c"setAlphaValue:"); (alpha, f64) => ());
        msg_send!(win, sel(c"setFrame:display:"); (frame, CGRect), (0i8, i8) => ());
    }
}

pub(super) extern "C" fn anim_timer_tick(_this: Id, _cmd: Sel, _timer: Id) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let now = Instant::now();
        let (state_out, transform_changed, exited, keep_running) = {
            let mut guard = ACTIVE_SESSION
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let Some(sess) = guard.as_mut() else {
                return;
            };
            let moved = sess.anim.tick(now);
            let out = (sess.resting_frame, sess.anim.alpha, sess.anim.y_slide_down);
            (out, moved, sess.anim.is_exited(), sess.anim.needs_tick())
        };
        // SAFETY: Main thread timer callback inside an autorelease pool.
        unsafe {
            let _pool = AutoreleasePool::new();
            if exited {
                let app: Id = msg_send!(cls(c"NSApplication"), sel(c"sharedApplication") => Id);
                dismiss_active_toast(app);
                return;
            }
            if transform_changed {
                let win = ACTIVE_TOAST.load(Ordering::Acquire) as Id;
                apply_window_anim(win, state_out.0, state_out.1, state_out.2);
            }
            let view = ACTIVE_VIEW.load(Ordering::Acquire) as Id;
            if !view.is_null() {
                msg_send!(view, sel(c"setNeedsDisplay:"); (1i8, i8) => ());
            }
            if !keep_running {
                stop_anim_timer();
            }
        }
    }));
}

pub(super) extern "C" fn begin_exit_if_matching(raw_gen: *mut c_void) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let target_gen = raw_gen as usize as u64;
        let should_teardown = {
            let mut lc = TOAST_LIFECYCLE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let ok = lc.should_teardown_for_gen(target_gen);
            if ok {
                lc.mark_prompt_dismissing(target_gen);
            }
            ok
        };
        if !should_teardown {
            return;
        }
        // SAFETY: Main thread; queries live frame so exit glides smoothly even after dragging Discord.
        let live_frame = unsafe {
            let _pool = AutoreleasePool::new();
            let win = ACTIVE_TOAST.load(Ordering::Acquire) as Id;
            if !win.is_null() {
                let r: ToastRect = msg_send_rect(win, sel(c"frame")).into();
                r.is_valid().then_some(r)
            } else {
                None
            }
        };
        let started = {
            let mut guard = ACTIVE_SESSION
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            guard
                .as_mut()
                .filter(|s| s.gen == target_gen)
                .is_some_and(|s| {
                    let now = Instant::now();
                    let ok = s.anim.start_exit(now);
                    if ok {
                        if let Some(lf) = live_frame {
                            s.resting_frame = ToastRect {
                                y: lf.y + s.anim.y_slide_down,
                                ..lf
                            };
                        }
                    }
                    ok
                })
        };
        if started {
            // SAFETY: Main thread; resets hover cursor, ignores clicks, starts 140ms fade-out timer.
            unsafe {
                let _pool = AutoreleasePool::new();
                let cursor: Id = msg_send!(cls(c"NSCursor"), sel(c"arrowCursor") => Id);
                if !cursor.is_null() {
                    msg_send!(cursor, sel(c"set") => ());
                }
                let win = ACTIVE_TOAST.load(Ordering::Acquire) as Id;
                if !win.is_null() {
                    msg_send!(win, sel(c"setIgnoresMouseEvents:"); (1i8, i8) => ());
                }
                ensure_anim_timer();
            }
        }
    }));
}

unsafe fn find_visible_host_window(app: Id) -> Option<(Id, ToastRect)> {
    let current_toast = ACTIVE_TOAST.load(Ordering::Acquire) as Id;
    // SAFETY: Main queue query of `NSApplication.windows`.
    unsafe {
        let windows: Id = msg_send!(app, sel(c"windows") => Id);
        if windows.is_null() {
            return None;
        }
        let count: usize = msg_send!(windows, sel(c"count") => usize);
        for i in 0..count {
            let w: Id = msg_send!(windows, sel(c"objectAtIndex:"); (i, usize) => Id);
            if w.is_null() || w == current_toast {
                continue;
            }
            let visible: i8 = msg_send!(w, sel(c"isVisible") => i8);
            let miniaturized: i8 = msg_send!(w, sel(c"isMiniaturized") => i8);
            let style: usize = msg_send!(w, sel(c"styleMask") => usize);
            if visible != 0 && miniaturized == 0 && (style & 1) != 0 {
                let rect: ToastRect = msg_send_rect(w, sel(c"frame")).into();
                if rect.is_valid() {
                    return Some((w, rect));
                }
            }
        }
    }
    None
}

pub(super) extern "C" fn show_on_main(raw: *mut c_void) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `raw` was produced by `Box::into_raw(Box<ShowRequest>)`.
        let req = unsafe { Box::from_raw(raw as *mut ShowRequest) };
        let still_current = TOAST_LIFECYCLE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .should_present(req.gen);
        if !still_current {
            return;
        }
        // SAFETY: Main thread AppKit window creation; +1 refs balanced in `dismiss_active_toast`.
        unsafe {
            let _pool = AutoreleasePool::new();
            let app: Id = msg_send!(cls(c"NSApplication"), sel(c"sharedApplication") => Id);
            if app.is_null() {
                let mut lc = TOAST_LIFECYCLE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                lc.mark_prompt_dismissing(req.gen);
                lc.clear_active_window();
                return;
            }
            let app_hidden: bool = msg_send!(app, sel(c"isHidden") => i8) != 0;
            let host = if app_hidden { None } else { find_visible_host_window(app) };
            let screen_frame = if host.is_none() { fallback_screen_visible_frame() } else { None };
            let Some(placement) = resolve_toast_placement_sized(
                app_hidden,
                host.map(|(_, r)| r),
                screen_frame,
                req.width,
                req.height,
            ) else {
                TOAST_LIFECYCLE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .mark_prompt_dismissing(req.gen);
                dismiss_active_toast(app);
                return;
            };

            let resting = placement.frame();
            let anim = ToastAnimState::new_entering(Instant::now());
            let start_frame = CGRect::new(
                resting.x,
                resting.y - anim.y_slide_down,
                resting.width,
                resting.height,
            );
            let (win_cls_name, style_mask, is_panel) = toast_window_spec(placement);
            let win_cls = cls(win_cls_name);
            let win_alloc: Id = if !win_cls.is_null() {
                msg_send!(win_cls, sel(c"alloc") => Id)
            } else {
                ptr::null_mut()
            };
            let toast_win: Id = if !win_alloc.is_null() {
                msg_send!(
                    win_alloc,
                    sel(c"initWithContentRect:styleMask:backing:defer:");
                    (start_frame, CGRect), (style_mask, usize), (2usize, usize), (0i8, i8)
                    => Id
                )
            } else {
                ptr::null_mut()
            };
            if toast_win.is_null() {
                TOAST_LIFECYCLE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .mark_prompt_dismissing(req.gen);
                dismiss_active_toast(app);
                return;
            }
            if is_panel {
                msg_send!(toast_win, sel(c"setBecomesKeyOnlyIfNeeded:"); (1i8, i8) => ());
            }
            msg_send!(toast_win, sel(c"setReleasedWhenClosed:"); (0i8, i8) => ());
            msg_send!(toast_win, sel(c"setOpaque:"); (0i8, i8) => ());
            msg_send!(toast_win, sel(c"setAcceptsMouseMovedEvents:"); (1i8, i8) => ());
            let clear: Id = msg_send!(cls(c"NSColor"), sel(c"clearColor") => Id);
            msg_send!(toast_win, sel(c"setBackgroundColor:"); (clear, Id) => ());
            msg_send!(toast_win, sel(c"setHasShadow:"); (1i8, i8) => ());
            msg_send!(toast_win, sel(c"setAlphaValue:"); (0.0f64, f64) => ());

            let view_cls = toast_view_class(view_callbacks());
            let view_alloc: Id = if !view_cls.is_null() {
                msg_send!(view_cls, sel(c"alloc") => Id)
            } else {
                ptr::null_mut()
            };
            let custom_view: Id = if !view_alloc.is_null() {
                msg_send!(
                    view_alloc,
                    sel(c"initWithFrame:");
                    (CGRect::new(0.0, 0.0, req.width, req.height), CGRect)
                    => Id
                )
            } else {
                ptr::null_mut()
            };
            if custom_view.is_null() {
                msg_send!(toast_win, sel(c"close") => ());
                msg_send!(toast_win, sel(c"release") => ());
                TOAST_LIFECYCLE
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .mark_prompt_dismissing(req.gen);
                dismiss_active_toast(app);
                return;
            }
            msg_send!(toast_win, sel(c"setContentView:"); (custom_view, Id) => ());
            msg_send!(custom_view, sel(c"release") => ());

            let is_interactive = matches!(req.content, ActiveContent::Prompt { .. });
            dismiss_active_toast(app);
            let marked = TOAST_LIFECYCLE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .mark_shown(req.gen, toast_win as usize, is_interactive);
            if !marked {
                msg_send!(toast_win, sel(c"close") => ());
                msg_send!(toast_win, sel(c"release") => ());
                return;
            }

            *ACTIVE_SESSION
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(ActiveSession {
                gen: req.gen,
                content: req.content,
                anim,
                hover: PromptHit::None,
                resting_frame: resting,
                is_interactive,
            });
            ACTIVE_TOAST.store(toast_win as usize, Ordering::Release);
            ACTIVE_VIEW.store(custom_view as usize, Ordering::Release);

            match placement {
                ToastPlacement::ChildOfHost { .. } => {
                    if let Some((host_win, _)) = host {
                        let retained_host: Id = msg_send!(host_win, sel(c"retain") => Id);
                        msg_send!(host_win, sel(c"addChildWindow:ordered:"); (toast_win, Id), (1isize, isize) => ());
                        msg_send!(toast_win, sel(c"orderFront:"); (ptr::null_mut(), Id) => ());
                        ACTIVE_HOST.store(retained_host as usize, Ordering::Release);
                    }
                }
                ToastPlacement::StandaloneOnScreen { .. } => {
                    msg_send!(toast_win, sel(c"setCanHide:"); (0i8, i8) => ());
                    msg_send!(toast_win, sel(c"setHidesOnDeactivate:"); (0i8, i8) => ());
                    msg_send!(toast_win, sel(c"setLevel:"); (NS_FLOATING_WINDOW_LEVEL, isize) => ());
                    msg_send!(toast_win, sel(c"setCollectionBehavior:"); (STANDALONE_COLLECTION_BEHAVIOR, usize) => ());
                    msg_send!(toast_win, sel(c"orderFrontRegardless") => ());
                    ACTIVE_HOST.store(0, Ordering::Release);
                }
            }
            msg_send!(custom_view, sel(c"setNeedsDisplay:"); (1i8, i8) => ());
            ensure_anim_timer();
            if req.auto_dismiss {
                schedule_coalesced_dismiss(req.gen);
            }
        }
    }));
}

pub(super) extern "C" fn refresh_prompt_on_main(_ctx: *mut c_void) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let needs_timer = ACTIVE_SESSION
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|s| s.anim.needs_tick());
        // SAFETY: Main thread AppKit redraw & optional animation timer start.
        unsafe {
            let _pool = AutoreleasePool::new();
            let view = ACTIVE_VIEW.load(Ordering::Acquire) as Id;
            if !view.is_null() {
                msg_send!(view, sel(c"setNeedsDisplay:"); (1i8, i8) => ());
            }
            if needs_timer {
                ensure_anim_timer();
            }
        }
    }));
}
