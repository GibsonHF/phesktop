//! Pure-safe placement, interactive button hit-testing, prompt state machine, and click/timer
//! lifecycle logic shared across macOS and Windows native toasts.

use super::{PromptProgress, PromptTone};

pub(super) const TOAST_WIDTH: f64 = 376.0;
pub(super) const TOAST_HEIGHT: f64 = 84.0;
pub(super) const PROMPT_WIDTH: f64 = 376.0;
pub(super) const PROMPT_HEIGHT: f64 = 164.0;
#[cfg(any(target_os = "macos", test))]
pub(super) const TOAST_MARGIN: f64 = 18.0;
#[cfg(any(target_os = "macos", test))]
pub(super) const TOAST_MIN_PAD: f64 = 8.0;

/// Window or screen rectangle in bottom-left origin points (AppKit coordinate space).
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ToastRect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

#[cfg(any(target_os = "macos", test))]
impl ToastRect {
    pub(super) fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

/// Top-left-origin logical rectangle inside the update popup card (`368 × 156`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PromptRect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

impl PromptRect {
    pub(super) const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub(super) fn contains(self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }
}

/// Interactive hit regions inside the Discord-style update popup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PromptHit {
    #[default]
    None,
    PrimaryButton,
    SecondaryButton,
    CloseButton,
}

/// Shared logical layout (`376 × 164` top-left origin) for macOS (flipped `NSView`) and Windows Win32.
#[derive(Clone, Copy, Debug)]
pub(super) struct PromptLayout {
    pub(super) medallion: PromptRect,
    pub(super) title: PromptRect,
    pub(super) title_no_close: PromptRect,
    pub(super) pills_row: PromptRect,
    pub(super) close_btn: PromptRect,
    pub(super) body: PromptRect,
    pub(super) status_row: PromptRect,
    pub(super) progress_track: PromptRect,
    pub(super) primary_btn: PromptRect,
    pub(super) full_primary_btn: PromptRect,
    pub(super) secondary_btn: PromptRect,
}

impl PromptLayout {
    pub(super) const STANDARD: Self = Self {
        medallion: PromptRect::new(14.0, 14.0, 34.0, 34.0),
        title: PromptRect::new(58.0, 13.0, 278.0, 19.0),
        title_no_close: PromptRect::new(58.0, 13.0, 304.0, 19.0),
        pills_row: PromptRect::new(58.0, 35.0, 304.0, 18.0),
        close_btn: PromptRect::new(342.0, 10.0, 24.0, 24.0),
        body: PromptRect::new(14.0, 62.0, 348.0, 44.0),
        status_row: PromptRect::new(14.0, 62.0, 348.0, 18.0),
        progress_track: PromptRect::new(14.0, 88.0, 348.0, 5.0),
        primary_btn: PromptRect::new(14.0, 118.0, 236.0, 32.0),
        full_primary_btn: PromptRect::new(14.0, 118.0, 348.0, 32.0),
        secondary_btn: PromptRect::new(258.0, 118.0, 104.0, 32.0),
    };

    /// Hit-tests top-left origin logical coordinates `(x, y)` respecting single-button & close visibility.
    pub(super) fn hit_test_top_left_for(
        self,
        x: f64,
        y: f64,
        single_button: bool,
        show_close: bool,
    ) -> PromptHit {
        if show_close && self.close_btn.contains(x, y) {
            PromptHit::CloseButton
        } else if single_button {
            if self.full_primary_btn.contains(x, y) {
                PromptHit::PrimaryButton
            } else {
                PromptHit::None
            }
        } else if self.primary_btn.contains(x, y) {
            PromptHit::PrimaryButton
        } else if self.secondary_btn.contains(x, y) {
            PromptHit::SecondaryButton
        } else {
            PromptHit::None
        }
    }

    /// Hit-tests top-left origin logical coordinates `(x, y)` inside the standard two-button card.
    #[cfg(test)]
    pub(super) fn hit_test_top_left(self, x: f64, y: f64) -> PromptHit {
        self.hit_test_top_left_for(x, y, false, true)
    }

    /// Hit-tests bottom-left origin coordinates `(x, y_up)` (non-flipped AppKit space).
    #[cfg(test)]
    pub(super) fn hit_test_appkit(self, x: f64, y_up: f64) -> PromptHit {
        self.hit_test_top_left(x, PROMPT_HEIGHT - y_up)
    }
}

/// Interactive prompt state machine guarding against double-clicks while busy and enabling retry on error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PromptState {
    Ready,
    Busy(String),
    Error(String),
}

#[derive(Clone, Debug)]
pub(super) struct PromptStateMachine {
    state: PromptState,
    progress: PromptProgress,
    default_title: String,
    busy_title: Option<String>,
    complete_title: Option<String>,
    default_body: String,
    default_primary: String,
    busy_primary: Option<String>,
}

impl PromptStateMachine {
    pub(super) fn new(
        default_title: String,
        busy_title: Option<String>,
        complete_title: Option<String>,
        default_body: String,
        default_primary: String,
        busy_primary: Option<String>,
    ) -> Self {
        Self {
            state: PromptState::Ready,
            progress: PromptProgress::Hidden,
            default_title,
            busy_title,
            complete_title,
            default_body,
            default_primary,
            busy_primary,
        }
    }

    /// Handles a click on the primary CTA button (`Update & Restart` / `Check Again` / `Retry`).
    /// Returns `true` only if the action should start (ignored when already `Busy`).
    pub(super) fn on_primary_click(&mut self) -> bool {
        match self.state {
            PromptState::Busy(_) => false,
            PromptState::Ready | PromptState::Error(_) => {
                self.state = PromptState::Busy("Checking latest release...".to_owned());
                self.progress = PromptProgress::Indeterminate;
                true
            }
        }
    }

    pub(super) fn apply_status(
        &mut self,
        text: &str,
        progress: PromptProgress,
        is_error: bool,
        busy: bool,
    ) {
        if busy {
            self.state = PromptState::Busy(text.to_owned());
            self.progress = progress;
        } else if is_error {
            self.state = PromptState::Error(text.to_owned());
            self.progress = PromptProgress::Hidden;
        } else {
            if !text.is_empty() {
                self.default_body = text.to_owned();
            }
            self.state = PromptState::Ready;
            self.progress = PromptProgress::Hidden;
        }
    }

    pub(super) fn is_busy(&self) -> bool {
        matches!(self.state, PromptState::Busy(_))
    }

    pub(super) fn is_error(&self) -> bool {
        matches!(self.state, PromptState::Error(_))
    }

    pub(super) fn is_complete(&self) -> bool {
        matches!(self.progress, PromptProgress::Complete)
    }

    pub(super) fn progress(&self) -> &PromptProgress {
        &self.progress
    }

    pub(super) fn title_text(&self) -> &str {
        if self.is_complete() {
            self.complete_title.as_deref().unwrap_or(&self.default_title)
        } else if self.is_busy() {
            self.busy_title.as_deref().unwrap_or(&self.default_title)
        } else {
            &self.default_title
        }
    }

    pub(super) fn effective_tone(&self, base_tone: PromptTone) -> PromptTone {
        if self.is_complete() {
            PromptTone::Success
        } else {
            base_tone
        }
    }

    pub(super) fn show_close(&self) -> bool {
        !self.is_complete()
    }

    pub(super) fn is_single_button(&self, has_secondary: bool) -> bool {
        self.is_complete() || !has_secondary
    }

    pub(super) fn body_text(&self) -> &str {
        match &self.state {
            PromptState::Ready => &self.default_body,
            PromptState::Busy(s) | PromptState::Error(s) => s,
        }
    }

    pub(super) fn primary_label(&self) -> &str {
        if self.is_complete() {
            "Restarting Discord..."
        } else {
            match self.state {
                PromptState::Ready => &self.default_primary,
                PromptState::Busy(_) => self.busy_primary.as_deref().unwrap_or("Updating..."),
                PromptState::Error(_) => {
                    if self.default_primary.contains("Update") {
                        "Retry Update"
                    } else {
                        "Try Again"
                    }
                }
            }
        }
    }
}

/// How the toast window should be positioned and attached.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ToastPlacement {
    ChildOfHost { frame: ToastRect },
    StandaloneOnScreen { frame: ToastRect },
}

#[cfg(any(target_os = "macos", test))]
impl ToastPlacement {
    pub(super) fn frame(self) -> ToastRect {
        match self {
            Self::ChildOfHost { frame } | Self::StandaloneOnScreen { frame } => frame,
        }
    }
}

/// Anchors a card of `(width, height)` to the bottom-right corner of `anchor`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn anchor_bottom_right_sized(anchor: ToastRect, width: f64, height: f64) -> ToastRect {
    let x = (anchor.x + anchor.width - width - TOAST_MARGIN).max(anchor.x + TOAST_MIN_PAD);
    let max_y = (anchor.y + anchor.height - height - TOAST_MIN_PAD).max(anchor.y);
    let y = (anchor.y + TOAST_MARGIN).min(max_y);
    ToastRect {
        x,
        y,
        width,
        height,
    }
}

/// Chooses host-child vs standalone-screen placement for a card of `(width, height)`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn resolve_toast_placement_sized(
    app_hidden: bool,
    host_frame: Option<ToastRect>,
    screen_visible_frame: Option<ToastRect>,
    width: f64,
    height: f64,
) -> Option<ToastPlacement> {
    if !app_hidden {
        if let Some(hf) = host_frame.filter(|r| r.is_valid()) {
            return Some(ToastPlacement::ChildOfHost {
                frame: anchor_bottom_right_sized(hf, width, height),
            });
        }
    }
    screen_visible_frame
        .filter(|r| r.is_valid())
        .map(|sf| ToastPlacement::StandaloneOnScreen {
            frame: anchor_bottom_right_sized(sf, width, height),
        })
}

/// Tracks toast generations, active window identity, interactive prompt priority, and
/// click-to-dismiss idempotency so transient notifications never clobber an active update prompt.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub(super) struct ToastLifecycle {
    current_gen: u64,
    active_window: Option<usize>,
    active_gen: u64,
    click_dismissed: bool,
    prompt_active: bool,
}

#[cfg(any(target_os = "macos", test))]
impl ToastLifecycle {
    pub(super) const fn new() -> Self {
        Self {
            current_gen: 0,
            active_window: None,
            active_gen: 0,
            click_dismissed: false,
            prompt_active: false,
        }
    }

    fn next_gen(&mut self) -> u64 {
        self.current_gen = self.current_gen.wrapping_add(1);
        if self.current_gen == 0 {
            self.current_gen = 1;
        }
        self.current_gen
    }

    /// Starts a new interactive update prompt generation (always takes priority over plain toasts).
    pub(super) fn begin_show_prompt(&mut self) -> u64 {
        self.prompt_active = true;
        self.next_gen()
    }

    /// Starts a plain notification toast generation unless an interactive update prompt is active.
    pub(super) fn begin_show_plain(&mut self) -> Option<u64> {
        if self.prompt_active {
            return None;
        }
        Some(self.next_gen())
    }

    pub(super) fn current_gen(&self) -> u64 {
        self.current_gen
    }

    pub(super) fn should_present(&self, gen: u64) -> bool {
        self.current_gen == gen
    }

    pub(super) fn mark_shown(&mut self, gen: u64, window_id: usize, is_prompt: bool) -> bool {
        if self.current_gen != gen || window_id == 0 {
            return false;
        }
        self.active_window = Some(window_id);
        self.active_gen = gen;
        self.click_dismissed = false;
        self.prompt_active = is_prompt;
        true
    }

    pub(super) fn mark_prompt_dismissing(&mut self, gen: u64) {
        if self.current_gen == gen {
            self.prompt_active = false;
        }
    }

    pub(super) fn request_click_dismiss(&mut self, window_id: usize) -> Option<u64> {
        if self.active_window == Some(window_id) && !self.click_dismissed {
            self.click_dismissed = true;
            self.prompt_active = false;
            Some(self.current_gen)
        } else {
            None
        }
    }

    pub(super) fn should_teardown_for_gen(&self, gen: u64) -> bool {
        self.current_gen == gen
    }

    pub(super) fn clear_active_window(&mut self) {
        self.active_window = None;
        self.click_dismissed = false;
        // Preserve `prompt_active` when tearing down an older window while a newer prompt
        // generation (`current_gen != active_gen`) is in the middle of being presented.
        if self.active_gen == self.current_gen {
            self.prompt_active = false;
        }
        self.active_gen = 0;
    }

    #[cfg(test)]
    pub(super) fn active_window(&self) -> Option<usize> {
        self.active_window
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
