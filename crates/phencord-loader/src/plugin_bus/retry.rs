//! Bounded, coalesced retry worker for transient `HookError::Busy` attachment/patch failures.
//!
//! When a runtime hook attach or reversible code patch fails with `HookError::Busy` because a
//! sibling thread stayed inside the target bytes across `write_code`'s inline retry budget, the
//! caller marks subsystem health as `Pending` and schedules a background retry here. A single
//! coalesced worker retries on [`RETRY_DELAYS_MS`]; if the conflict persists after the final
//! attempt, subsystem health transitions to `Failed`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use phencord_hook::HookError;

/// Bounded retry backoff schedule (3.0 s total across 5 retries).
pub(super) const RETRY_DELAYS_MS: [u64; 5] = [100, 200, 400, 800, 1_500];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SyncOutcome {
    pub(super) busy: bool,
    pub(super) failed: bool,
}

impl SyncOutcome {
    pub(super) fn merge(&mut self, other: Self) {
        self.busy |= other.busy;
        self.failed |= other.failed;
    }

    pub(super) fn record_hook_error(&mut self, err: &HookError) {
        if matches!(err, HookError::Busy { .. }) {
            self.busy = true;
        } else {
            self.failed = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RetryOutcome {
    Synced,
    Busy,
    Failed,
}

struct WorkerState {
    generation: u64,
    worker_running: bool,
}

static WORKER: LazyLock<(Mutex<WorkerState>, Condvar)> = LazyLock::new(|| {
    (
        Mutex::new(WorkerState {
            generation: 0,
            worker_running: false,
        }),
        Condvar::new(),
    )
});

static NEXT_RETRY_GEN: AtomicU64 = AtomicU64::new(0);
static CAPS_RETRY_GEN: AtomicU64 = AtomicU64::new(0);
static TELEMETRY_RETRY_GEN: AtomicU64 = AtomicU64::new(0);

fn next_retry_gen() -> u64 {
    loop {
        let g = NEXT_RETRY_GEN.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if g != 0 {
            return g;
        }
    }
}

pub(super) fn schedule_caps_retry() {
    let g = next_retry_gen();
    CAPS_RETRY_GEN.store(g, Ordering::Release);
    wake_worker();
}

pub(super) fn clear_caps_retry() {
    CAPS_RETRY_GEN.store(0, Ordering::Release);
}

pub(super) fn schedule_telemetry_retry() {
    let g = next_retry_gen();
    TELEMETRY_RETRY_GEN.store(g, Ordering::Release);
    wake_worker();
}

pub(super) fn clear_telemetry_retry() {
    TELEMETRY_RETRY_GEN.store(0, Ordering::Release);
}

#[cfg(test)]
pub(super) fn wait_worker_idle(timeout: Duration) -> bool {
    let (lock, _) = &*WORKER;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let running = lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .worker_running;
        if !running {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wake_worker() {
    let (lock, cv) = &*WORKER;
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    state.generation = state.generation.wrapping_add(1);
    let should_spawn = !state.worker_running;
    if should_spawn {
        state.worker_running = true;
    }
    cv.notify_one();
    drop(state);

    if should_spawn {
        let spawned = std::thread::Builder::new()
            .name("phencord-hook-retry".to_owned())
            .spawn(worker_loop);
        if let Err(e) = spawned {
            log::warn!("plugin_bus: failed to spawn hook retry thread: {e}");
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            state.worker_running = false;
        }
    }
}

fn run_retry_step(is_final: bool) -> RetryOutcome {
    let mut any_busy = false;
    let mut any_failed = false;

    let caps_gen = CAPS_RETRY_GEN.load(Ordering::Acquire);
    if caps_gen != 0 {
        match super::install::retry_desired_caps(is_final) {
            RetryOutcome::Synced => {
                let _ = CAPS_RETRY_GEN.compare_exchange(
                    caps_gen,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            RetryOutcome::Busy => any_busy = true,
            RetryOutcome::Failed => {
                let _ = CAPS_RETRY_GEN.compare_exchange(
                    caps_gen,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                any_failed = true;
            }
        }
    }

    let tel_gen = TELEMETRY_RETRY_GEN.load(Ordering::Acquire);
    if tel_gen != 0 {
        match super::telemetry::retry_if_busy(is_final) {
            RetryOutcome::Synced => {
                let _ = TELEMETRY_RETRY_GEN.compare_exchange(
                    tel_gen,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            RetryOutcome::Busy => any_busy = true,
            RetryOutcome::Failed => {
                let _ = TELEMETRY_RETRY_GEN.compare_exchange(
                    tel_gen,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                any_failed = true;
            }
        }
    }

    if any_busy && !is_final {
        RetryOutcome::Busy
    } else if any_busy || any_failed {
        RetryOutcome::Failed
    } else {
        RetryOutcome::Synced
    }
}

fn worker_loop() {
    let (lock, cv) = &*WORKER;
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let mut gen = state.generation;
    let mut attempt = 0usize;

    loop {
        let delay = Duration::from_millis(RETRY_DELAYS_MS[attempt]);
        let (next_state, _) = cv
            .wait_timeout_while(state, delay, |s| s.generation == gen)
            .unwrap_or_else(|e| e.into_inner());
        state = next_state;

        if state.generation != gen {
            gen = state.generation;
            attempt = 0;
            continue;
        }
        drop(state);

        let is_final = attempt + 1 >= RETRY_DELAYS_MS.len();
        let outcome = run_retry_step(is_final);

        state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if state.generation != gen {
            gen = state.generation;
            attempt = 0;
            continue;
        }
        if outcome == RetryOutcome::Busy && !is_final {
            attempt += 1;
            continue;
        }
        state.worker_running = false;
        return;
    }
}

/// Pure bounded-retry driver used by unit tests to verify recovery and exhaustion state machines.
#[cfg(test)]
fn run_bounded_schedule(
    delays_ms: &[u64],
    mut step: impl FnMut(usize, bool) -> RetryOutcome,
) -> (RetryOutcome, usize) {
    for (idx, _) in delays_ms.iter().enumerate() {
        let is_final = idx + 1 >= delays_ms.len();
        match step(idx, is_final) {
            RetryOutcome::Synced => return (RetryOutcome::Synced, idx + 1),
            RetryOutcome::Failed => return (RetryOutcome::Failed, idx + 1),
            RetryOutcome::Busy if is_final => return (RetryOutcome::Failed, idx + 1),
            RetryOutcome::Busy => {}
        }
    }
    (RetryOutcome::Synced, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use phencord_common::health::HookState;

    #[test]
    fn bounded_retry_recovers_after_transient_busy() {
        let mut health_state = HookState::Pending;
        let (outcome, tries) = run_bounded_schedule(&RETRY_DELAYS_MS, |idx, is_final| {
            if idx < 2 {
                assert!(!is_final);
                RetryOutcome::Busy
            } else {
                health_state = HookState::Active;
                RetryOutcome::Synced
            }
        });
        assert_eq!(outcome, RetryOutcome::Synced);
        assert_eq!(tries, 3);
        assert_eq!(health_state, HookState::Active);
    }

    #[test]
    fn bounded_retry_marks_failed_after_exhaustion() {
        let mut health_state = HookState::Pending;
        let mut saw_final = false;
        let (outcome, tries) = run_bounded_schedule(&RETRY_DELAYS_MS, |_idx, is_final| {
            if is_final {
                saw_final = true;
                health_state = HookState::Failed;
            }
            RetryOutcome::Busy
        });
        assert!(saw_final);
        assert_eq!(outcome, RetryOutcome::Failed);
        assert_eq!(tries, RETRY_DELAYS_MS.len());
        assert_eq!(health_state, HookState::Failed);
    }

    #[test]
    fn bounded_retry_stops_immediately_on_non_busy_failure() {
        let (outcome, tries) =
            run_bounded_schedule(&RETRY_DELAYS_MS, |_idx, _is_final| RetryOutcome::Failed);
        assert_eq!(outcome, RetryOutcome::Failed);
        assert_eq!(tries, 1);
    }

    #[test]
    fn sync_outcome_distinguishes_busy_from_memory_protect() {
        let mut o1 = SyncOutcome::default();
        o1.record_hook_error(&HookError::Busy { addr: 0x1000 });
        assert!(o1.busy && !o1.failed);

        let mut o2 = SyncOutcome::default();
        o2.record_hook_error(&HookError::MemoryProtect {
            addr: 0x1000,
            code: 5,
        });
        assert!(!o2.busy && o2.failed);
    }

    #[test]
    fn retry_generation_cas_preserves_newer_concurrent_schedule() {
        let _guard = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert!(wait_worker_idle(Duration::from_secs(3)));

        let g1 = next_retry_gen();
        CAPS_RETRY_GEN.store(g1, Ordering::Release);
        let g2 = next_retry_gen();
        assert_ne!(g1, g2);
        CAPS_RETRY_GEN.store(g2, Ordering::Release);

        // Stale worker finishing `g1` must NOT clear newer `g2`.
        assert!(CAPS_RETRY_GEN
            .compare_exchange(g1, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err());
        assert_eq!(CAPS_RETRY_GEN.load(Ordering::Acquire), g2);

        // Matching `g2` clears cleanly.
        assert!(CAPS_RETRY_GEN
            .compare_exchange(g2, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok());
        assert_eq!(CAPS_RETRY_GEN.load(Ordering::Acquire), 0);
    }
}
