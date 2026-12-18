//! Pure-safe animation controller shared between macOS CoreAnimation/AppKit and Windows Win32:
//! cubic ease-out slide-up + fade-in entrance, smooth exit fade-out, determinate progress
//! interpolation, indeterminate shimmer glide, and subtle download medallion bob.

use std::time::{Duration, Instant};

use super::PromptProgress;

pub(super) const ENTRANCE_DURATION: Duration = Duration::from_millis(200);
pub(super) const EXIT_DURATION: Duration = Duration::from_millis(140);
pub(super) const ENTRANCE_SLIDE_PX: f64 = 12.0;
pub(super) const EXIT_SLIDE_PX: f64 = 4.0;
pub(super) const SHIMMER_CYCLE_SECS: f64 = 1.15;
pub(super) const BOB_CYCLE_SECS: f64 = 1.2;

pub(super) fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub(super) fn ease_in_out_sine(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    0.5 * (1.0 - (std::f64::consts::PI * t).cos())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WindowPhase {
    Entering,
    Visible,
    Exiting,
    Exited,
}

#[derive(Clone, Debug)]
pub(super) struct ToastAnimState {
    phase: WindowPhase,
    phase_started: Instant,
    busy_started: Instant,
    last_tick: Instant,
    pub(super) alpha: f64,
    /// Vertical slide offset in logical points (positive = shifted downward from resting position).
    pub(super) y_slide_down: f64,
    /// Alpha captured when `Exiting` begins so mid-entrance dismiss fades smoothly without snapping.
    exit_start_alpha: f64,
    /// Vertical offset captured when `Exiting` begins so mid-entrance dismiss glides smoothly.
    exit_start_y: f64,
    /// Smoothed determinate progress in `0.0..=1.0`.
    pub(super) displayed_progress: f64,
    /// Target determinate progress in `0.0..=1.0`.
    target_progress: f64,
    /// Indeterminate shimmer normalized position in `0.0..=1.0`.
    pub(super) shimmer_pos: f64,
    /// Subtle vertical icon bob in logical points (`-1.5..=+1.5`) while downloading/busy.
    pub(super) icon_bob_px: f64,
    /// Subtle medallion highlight pulse in `0.0..=1.0` while downloading/busy.
    pub(super) medallion_pulse: f64,
    /// True when the animation timer should keep ticking at 60fps.
    busy_active: bool,
}

impl ToastAnimState {
    pub(super) fn new_entering(now: Instant) -> Self {
        Self {
            phase: WindowPhase::Entering,
            phase_started: now,
            busy_started: now,
            last_tick: now,
            alpha: 0.0,
            y_slide_down: ENTRANCE_SLIDE_PX,
            exit_start_alpha: 1.0,
            exit_start_y: 0.0,
            displayed_progress: 0.0,
            target_progress: 0.0,
            shimmer_pos: 0.0,
            icon_bob_px: 0.0,
            medallion_pulse: 0.0,
            busy_active: false,
        }
    }

    /// Creates a fully settled snapshot at `now` for offscreen rendering tests.
    #[cfg(all(target_os = "macos", test))]
    pub(super) fn settled(progress: &PromptProgress) -> Self {
        let now = Instant::now();
        let mut st = Self::new_entering(now);
        st.phase = WindowPhase::Visible;
        st.alpha = 1.0;
        st.y_slide_down = 0.0;
        st.sync_progress(progress, matches!(progress, PromptProgress::Indeterminate | PromptProgress::Determinate { .. }), now);
        if let PromptProgress::Determinate { fraction, .. } = progress {
            let f = f64::from(*fraction).clamp(0.0, 1.0);
            st.displayed_progress = f;
            st.target_progress = f;
        } else if matches!(progress, PromptProgress::Complete) {
            st.displayed_progress = 1.0;
            st.target_progress = 1.0;
        }
        st.shimmer_pos = 0.42;
        st
    }

    pub(super) fn start_exit(&mut self, now: Instant) -> bool {
        if matches!(self.phase, WindowPhase::Exiting | WindowPhase::Exited) {
            return false;
        }
        if self.phase == WindowPhase::Entering {
            let _ = self.tick(now);
        }
        self.exit_start_alpha = self.alpha.clamp(0.0, 1.0);
        self.exit_start_y = self.y_slide_down;
        self.phase = WindowPhase::Exiting;
        self.phase_started = now;
        self.last_tick = now;
        true
    }

    pub(super) fn is_exited(&self) -> bool {
        self.phase == WindowPhase::Exited
    }

    pub(super) fn is_exiting(&self) -> bool {
        matches!(self.phase, WindowPhase::Exiting | WindowPhase::Exited)
    }

    pub(super) fn sync_progress(&mut self, progress: &PromptProgress, busy: bool, now: Instant) {
        let was_busy = self.busy_active;
        self.busy_active = busy && !matches!(progress, PromptProgress::Complete);
        if self.busy_active && !was_busy {
            self.busy_started = now;
        }
        match progress {
            PromptProgress::Hidden => {
                self.target_progress = 0.0;
                self.displayed_progress = 0.0;
                self.icon_bob_px = 0.0;
                self.medallion_pulse = 0.0;
            }
            PromptProgress::Indeterminate => {}
            PromptProgress::Determinate { fraction, .. } => {
                self.target_progress = f64::from(*fraction).clamp(0.0, 1.0);
                if !was_busy && self.displayed_progress == 0.0 {
                    self.displayed_progress = self.target_progress.min(0.04);
                }
            }
            PromptProgress::Complete => {
                self.target_progress = 1.0;
                self.displayed_progress = 1.0;
                self.icon_bob_px = 0.0;
                self.medallion_pulse = 0.0;
            }
        }
    }

    /// Returns `true` when the 60fps animation timer should remain running (0% CPU when idle).
    pub(super) fn needs_tick(&self) -> bool {
        matches!(self.phase, WindowPhase::Entering | WindowPhase::Exiting)
            || self.busy_active
            || (self.target_progress - self.displayed_progress).abs() > 0.002
    }

    /// Advances entrance/exit curves, progress smoothing, shimmer glide, and medallion bob.
    /// Returns `true` only when the window's alpha or vertical slide transform changed
    /// (`Entering` / `Exiting`), so `Visible` progress ticks never snap a dragged host window.
    pub(super) fn tick(&mut self, now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f64()
            .clamp(0.0, 0.1);
        self.last_tick = now;
        let window_transform_changed =
            matches!(self.phase, WindowPhase::Entering | WindowPhase::Exiting);

        match self.phase {
            WindowPhase::Entering => {
                let raw = now.saturating_duration_since(self.phase_started).as_secs_f64()
                    / ENTRANCE_DURATION.as_secs_f64();
                let eased = ease_out_cubic(raw);
                self.alpha = eased;
                self.y_slide_down = ENTRANCE_SLIDE_PX * (1.0 - eased);
                if raw >= 1.0 {
                    self.phase = WindowPhase::Visible;
                    self.alpha = 1.0;
                    self.y_slide_down = 0.0;
                }
            }
            WindowPhase::Visible => {
                self.alpha = 1.0;
                self.y_slide_down = 0.0;
            }
            WindowPhase::Exiting => {
                let raw = now.saturating_duration_since(self.phase_started).as_secs_f64()
                    / EXIT_DURATION.as_secs_f64();
                let eased = ease_out_cubic(raw);
                self.alpha = (self.exit_start_alpha * (1.0 - eased)).clamp(0.0, 1.0);
                self.y_slide_down = self.exit_start_y + EXIT_SLIDE_PX * eased;
                if raw >= 1.0 {
                    self.phase = WindowPhase::Exited;
                    self.alpha = 0.0;
                    self.y_slide_down = self.exit_start_y + EXIT_SLIDE_PX;
                }
            }
            WindowPhase::Exited => {
                self.alpha = 0.0;
            }
        }

        // Smoothly interpolate determinate progress bar (~14/sec exponential ease).
        let diff = self.target_progress - self.displayed_progress;
        if diff.abs() <= 0.002 {
            self.displayed_progress = self.target_progress;
        } else {
            let step = 1.0 - (-14.0 * dt).exp();
            self.displayed_progress = (self.displayed_progress + diff * step).clamp(0.0, 1.0);
        }

        if self.busy_active {
            let elapsed = now.saturating_duration_since(self.busy_started).as_secs_f64();
            let shimmer_t = (elapsed % SHIMMER_CYCLE_SECS) / SHIMMER_CYCLE_SECS;
            self.shimmer_pos = ease_in_out_sine(shimmer_t);
            let bob_angle = (elapsed / BOB_CYCLE_SECS) * std::f64::consts::TAU;
            self.icon_bob_px = bob_angle.sin() * 1.6;
            self.medallion_pulse = 0.5 + 0.5 * bob_angle.sin();
        } else {
            self.icon_bob_px = 0.0;
            self.medallion_pulse = 0.0;
        }
        window_transform_changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entrance_slides_up_fades_in_and_becomes_idle_when_ready() {
        let t0 = Instant::now();
        let mut st = ToastAnimState::new_entering(t0);
        assert!(st.needs_tick());
        assert_eq!(st.alpha, 0.0);
        assert!((st.y_slide_down - ENTRANCE_SLIDE_PX).abs() < 1e-6);

        assert!(st.tick(t0 + Duration::from_millis(100)));
        assert!(st.alpha > 0.7 && st.alpha < 0.95);
        assert!(st.y_slide_down > 0.0 && st.y_slide_down < 4.0);
        assert!(!st.is_exiting());

        assert!(st.tick(t0 + Duration::from_millis(210)));
        assert_eq!(st.alpha, 1.0);
        assert_eq!(st.y_slide_down, 0.0);
        assert!(!st.needs_tick(), "idle Ready prompt must stop 60fps animation timer");
        assert!(
            !st.tick(t0 + Duration::from_millis(240)),
            "settled Visible ticks must not touch window frame"
        );
    }

    #[test]
    fn progress_interpolates_smoothly_and_exit_fades_out() {
        let t0 = Instant::now();
        let mut st = ToastAnimState::new_entering(t0);
        assert!(st.tick(t0 + Duration::from_millis(220)));

        st.sync_progress(
            &PromptProgress::Determinate {
                fraction: 0.65,
                meta: Some("65%".to_owned()),
            },
            true,
            t0 + Duration::from_millis(220),
        );
        assert!(st.needs_tick());
        assert!(
            !st.tick(t0 + Duration::from_millis(280)),
            "Visible progress ticks must never reposition the window"
        );
        assert!(st.displayed_progress > 0.1 && st.displayed_progress < 0.65);
        assert!(st.shimmer_pos >= 0.0 && st.shimmer_pos <= 1.0);
        assert!(st.medallion_pulse >= 0.0 && st.medallion_pulse <= 1.0);

        let mut now = t0 + Duration::from_millis(280);
        for _ in 0..30 {
            now += Duration::from_millis(20);
            assert!(!st.tick(now));
        }
        assert!((st.displayed_progress - 0.65).abs() < 0.01);

        st.sync_progress(&PromptProgress::Complete, true, now);
        assert_eq!(st.displayed_progress, 1.0);
        assert_eq!(st.icon_bob_px, 0.0);
        assert_eq!(st.medallion_pulse, 0.0);

        assert!(st.start_exit(now));
        assert!(st.is_exiting());
        assert!(!st.start_exit(now), "duplicate exit start must be idempotent");
        assert!(st.tick(now + Duration::from_millis(70)));
        assert!(st.alpha > 0.0 && st.alpha < 0.5);
        assert!(st.tick(now + Duration::from_millis(150)));
        assert!(st.is_exited());
        assert_eq!(st.alpha, 0.0);
    }

    #[test]
    fn mid_entrance_dismiss_fades_monotonically_from_live_alpha() {
        let t0 = Instant::now();
        let mut st = ToastAnimState::new_entering(t0);
        let mid = t0 + Duration::from_millis(40);
        assert!(st.tick(mid));
        let alpha_at_mid = st.alpha;
        let y_at_mid = st.y_slide_down;
        assert!(alpha_at_mid > 0.2 && alpha_at_mid < 0.65);
        assert!(y_at_mid > 4.0);

        assert!(st.start_exit(mid));
        assert!(st.is_exiting());
        let mut prev_alpha = alpha_at_mid;
        let mut prev_y = y_at_mid;
        for step_ms in [20u64, 50, 90, 140] {
            assert!(st.tick(mid + Duration::from_millis(step_ms)));
            assert!(
                st.alpha <= prev_alpha + 1e-9,
                "mid-entrance exit must never snap alpha upward: {} > {}",
                st.alpha,
                prev_alpha
            );
            assert!(
                st.y_slide_down >= prev_y - 1e-9,
                "mid-entrance exit must glide downward smoothly: {} < {}",
                st.y_slide_down,
                prev_y
            );
            prev_alpha = st.alpha;
            prev_y = st.y_slide_down;
        }
        assert!(st.is_exited());
        assert_eq!(st.alpha, 0.0);
    }
}
