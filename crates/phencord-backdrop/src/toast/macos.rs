//! Native macOS Discord-styled update popup and notification toast state, timers, and public API.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::anim::ToastAnimState;
use super::layout::{
    PromptHit, PromptStateMachine, ToastLifecycle, ToastRect, PROMPT_HEIGHT, PROMPT_WIDTH,
    TOAST_HEIGHT, TOAST_WIDTH,
};
use super::macos_classes::anim_timer_target;
use super::macos_draw_card::RenderMode;
use super::macos_objc::{cls, dispatch_async_f, msg_send, sel, Id, Sel, _dispatch_main_q};
use super::macos_window::{
    anim_timer_tick, begin_exit_if_matching, refresh_prompt_on_main, show_on_main, ShowRequest,
};
use super::{
    DismissCallback, PromptCallback, PromptHeaderMeta, PromptProgress, PromptTone, UpdatePromptSpec,
};

pub(super) enum ActiveContent {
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

pub(super) struct ActiveSession {
    pub(super) gen: u64,
    pub(super) content: ActiveContent,
    pub(super) anim: ToastAnimState,
    pub(super) hover: PromptHit,
    pub(super) resting_frame: ToastRect,
    pub(super) is_interactive: bool,
}

impl ActiveSession {
    pub(super) fn hit_flags(&self) -> (bool, bool) {
        match &self.content {
            ActiveContent::Plain { .. } => (false, false),
            ActiveContent::Prompt {
                secondary_label,
                sm,
                ..
            } => (
                sm.is_single_button(secondary_label.is_some()),
                sm.show_close(),
            ),
        }
    }

    pub(super) fn snapshot(&self) -> RenderMode {
        match &self.content {
            ActiveContent::Plain { title, body } => RenderMode::PlainToast {
                title: title.clone(),
                body: body.clone(),
            },
            ActiveContent::Prompt {
                tone,
                header_meta,
                secondary_label,
                sm,
                ..
            } => RenderMode::InteractivePrompt {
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

pub(super) static ACTIVE_TOAST: AtomicUsize = AtomicUsize::new(0);
pub(super) static ACTIVE_VIEW: AtomicUsize = AtomicUsize::new(0);
pub(super) static ACTIVE_HOST: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_TIMER: AtomicUsize = AtomicUsize::new(0);
pub(super) static TOAST_LIFECYCLE: Mutex<ToastLifecycle> = Mutex::new(ToastLifecycle::new());
pub(super) static ACTIVE_SESSION: Mutex<Option<ActiveSession>> = Mutex::new(None);

#[cfg(test)]
pub(super) static TEST_RENDER_OVERRIDE: Mutex<Option<RenderMode>> = Mutex::new(None);

struct DismissTimerState {
    mu: Mutex<Option<(Instant, u64)>>,
    cv: Condvar,
}

static DISMISS_TIMER: OnceLock<Arc<DismissTimerState>> = OnceLock::new();

pub(super) fn schedule_coalesced_dismiss(gen: u64) {
    let timer = DISMISS_TIMER
        .get_or_init(|| {
            let st = Arc::new(DismissTimerState {
                mu: Mutex::new(None),
                cv: Condvar::new(),
            });
            let worker_st = Arc::clone(&st);
            let _ = std::thread::Builder::new()
                .name("phencord-toast-dismiss".to_owned())
                .spawn(move || loop {
                    let fire_gen = {
                        let mut guard = worker_st
                            .mu
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        loop {
                            match *guard {
                                None => {
                                    guard = worker_st
                                        .cv
                                        .wait(guard)
                                        .unwrap_or_else(PoisonError::into_inner);
                                }
                                Some((deadline, target_gen)) => {
                                    let now = Instant::now();
                                    if now >= deadline {
                                        *guard = None;
                                        break target_gen;
                                    }
                                    let rem = deadline.saturating_duration_since(now);
                                    guard = worker_st
                                        .cv
                                        .wait_timeout(guard, rem)
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .0;
                                }
                            }
                        }
                    };
                    // SAFETY: Dispatches integer `fire_gen` to `begin_exit_if_matching` on main queue.
                    unsafe {
                        dispatch_async_f(
                            &_dispatch_main_q as *const c_void,
                            fire_gen as usize as *mut c_void,
                            begin_exit_if_matching,
                        );
                    }
                });
            st
        })
        .clone();

    let mut guard = timer.mu.lock().unwrap_or_else(PoisonError::into_inner);
    *guard = Some((Instant::now() + Duration::from_secs(7), gen));
    timer.cv.notify_one();
}

pub(super) fn cancel_dismiss_timer() {
    if let Some(timer) = DISMISS_TIMER.get() {
        let mut guard = timer.mu.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = None;
    }
}

pub(super) unsafe fn stop_anim_timer() {
    let raw = ACTIVE_TIMER.swap(0, Ordering::AcqRel) as Id;
    if !raw.is_null() {
        // SAFETY: Runs on main thread; invalidates and releases our retained `NSTimer`.
        unsafe {
            msg_send!(raw, sel(c"invalidate") => ());
            msg_send!(raw, sel(c"release") => ());
        }
    }
}

pub(super) unsafe fn ensure_anim_timer() {
    if ACTIVE_TIMER.load(Ordering::Acquire) != 0 {
        return;
    }
    // SAFETY: Schedules repeating 60fps `NSTimer` targeting permanent singleton `PhencordToastAnimTarget`.
    unsafe {
        let target = anim_timer_target(anim_timer_tick);
        if target.is_null() {
            return;
        }
        let timer: Id = msg_send!(
            cls(c"NSTimer"),
            sel(c"scheduledTimerWithTimeInterval:target:selector:userInfo:repeats:");
            (1.0f64 / 60.0, f64),
            (target, Id),
            (sel(c"tick:"), Sel),
            (ptr::null_mut(), Id),
            (1i8, i8)
            => Id
        );
        if !timer.is_null() {
            let retained: Id = msg_send!(timer, sel(c"retain") => Id);
            ACTIVE_TIMER.store(retained as usize, Ordering::Release);
        }
    }
}

fn dispatch_show_gen(
    gen: u64,
    content: ActiveContent,
    width: f64,
    height: f64,
    auto_dismiss: bool,
) {
    let boxed = Box::new(ShowRequest {
        gen,
        content,
        width,
        height,
        auto_dismiss,
    });
    // SAFETY: Transfers ownership of `boxed` to `show_on_main` on `_dispatch_main_q`.
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            Box::into_raw(boxed).cast(),
            show_on_main,
        );
    }
}

pub fn show_update_toast(title: &str, body: &str) {
    let Some(gen) = TOAST_LIFECYCLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .begin_show_plain()
    else {
        log::debug!("toast(macos): keeping active update prompt; skipping transient toast '{title}'");
        return;
    };
    dispatch_show_gen(
        gen,
        ActiveContent::Plain {
            title: title.to_owned(),
            body: body.to_owned(),
        },
        TOAST_WIDTH,
        TOAST_HEIGHT,
        true,
    );
}

pub fn show_update_prompt(spec: UpdatePromptSpec) {
    let gen = TOAST_LIFECYCLE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .begin_show_prompt();
    let sm = Box::new(PromptStateMachine::new(
        spec.title,
        spec.busy_title,
        spec.complete_title,
        spec.body,
        spec.primary_label,
        spec.busy_primary_label,
    ));
    dispatch_show_gen(
        gen,
        ActiveContent::Prompt {
            tone: spec.tone,
            header_meta: spec.header_meta,
            secondary_label: spec.secondary_label,
            primary_dismisses: spec.primary_dismisses,
            sm,
            on_update: spec.on_update,
            on_dismiss: spec.on_dismiss,
        },
        PROMPT_WIDTH,
        PROMPT_HEIGHT,
        false,
    );
}

pub fn update_prompt_status(text: &str, progress: PromptProgress, is_error: bool, busy: bool) {
    let updated = {
        let mut guard = ACTIVE_SESSION
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(sess) = guard.as_mut() {
            if let ActiveContent::Prompt { sm, .. } = &mut sess.content {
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
        // SAFETY: Triggers redraw & animation timer on main queue.
        unsafe {
            dispatch_async_f(
                &_dispatch_main_q as *const c_void,
                ptr::null_mut(),
                refresh_prompt_on_main,
            );
        }
    }
}

pub fn dismiss_update_prompt() {
    let gen = {
        let mut lc = TOAST_LIFECYCLE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let g = lc.current_gen();
        lc.mark_prompt_dismissing(g);
        g
    };
    if gen == 0 {
        return;
    }
    cancel_dismiss_timer();
    // SAFETY: Schedules smooth fade-out exit on main queue.
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            gen as usize as *mut c_void,
            begin_exit_if_matching,
        );
    }
}

#[cfg(test)]
#[path = "macos_tests.rs"]
mod tests;
