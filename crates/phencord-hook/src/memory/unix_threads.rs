#[cfg(target_os = "linux")]
mod linux_impl {
    #[cfg(test)]
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use super::super::unix_threads_proc::{classify_non_responder, NonResponderState, ThreadComm};
    use super::super::unix_threads_state::{
        ensure_signal_installed, ensure_slot_capacity, mark_no_free_signal_warned, next_generation,
        pack_gen_state, signal_range, wait_for_range_acks, wait_in_handler_zero, SignalLookup,
        ACK_COUNT, ACTIVE_GEN, EXIT_WAIT_TIMEOUT, EXPECTED_ACKS, MIN_SLOT_CAP, RELEASE_WORD,
        SLOTS_CAP, SLOTS_PTR, SLOT_COUNT, SLOT_IDLE, SLOT_PARKED, SLOT_SIGNALED,
    };
    use super::super::unix_threads_sys::{
        append_sibling_tids, count_sibling_tids, current_tid, futex_wake_all, sleep_micros,
    };
    use crate::{HookError, Result};

    /// Total retry attempts and wall-clock budget for parking Linux threads.
    ///
    /// With futex-based waiting in the signal handler, 60-200 sibling threads typically acknowledge
    /// in under 1 ms. Growing per-attempt deadlines summing to 250 ms tolerate transient scheduling
    /// stalls without spinning while staying well below UI/watchdog thresholds.
    const MAX_PARK_ATTEMPTS: u32 = 8;
    const TOTAL_PARK_BUDGET: Duration = Duration::from_millis(250);
    const ATTEMPT_ACK_DEADLINES_MS: [u64; 8] = [5, 10, 15, 25, 35, 50, 55, 55];
    const MAX_CONVERGENCE_PASSES: usize = 4;
    pub(in super::super) const MAX_UNKNOWN_RECORDED: usize = 16;

    #[cfg(test)]
    static CONFLICTS_SEEN: AtomicU64 = AtomicU64::new(0);
    #[cfg(test)]
    static ON_CONFLICT_HOOK: AtomicUsize = AtomicUsize::new(0);
    #[cfg(test)]
    static AFTER_PASS1_HOOK: AtomicUsize = AtomicUsize::new(0);
    #[cfg(test)]
    static LAST_PARK_ATTEMPTS: AtomicU32 = AtomicU32::new(0);

    #[derive(Clone, Copy, Debug)]
    pub(in super::super) struct ParkStats {
        pub parked: usize,
        pub blocked_in_syscall: usize,
        pub unknown_blocked_len: usize,
        pub unknown_blocked: [(i32, ThreadComm); MAX_UNKNOWN_RECORDED],
        pub attempts: u32,
        pub fallback: bool,
    }

    impl Default for ParkStats {
        fn default() -> Self {
            Self {
                parked: 0,
                blocked_in_syscall: 0,
                unknown_blocked_len: 0,
                unknown_blocked: [(0, ThreadComm::default()); MAX_UNKNOWN_RECORDED],
                attempts: 0,
                fallback: false,
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn last_park_attempts() -> u32 {
        LAST_PARK_ATTEMPTS.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(in super::super) fn record_last_park_attempts(attempts: u32) {
        LAST_PARK_ATTEMPTS.store(attempts, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn conflicts_seen() -> u64 {
        CONFLICTS_SEEN.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(in super::super) fn set_on_conflict_hook(hook: Option<fn()>) {
        let addr = hook.map_or(0, |f| f as usize);
        ON_CONFLICT_HOOK.store(addr, Ordering::Release);
    }

    #[cfg(test)]
    fn run_on_conflict_hook() {
        let addr = ON_CONFLICT_HOOK.load(Ordering::Acquire);
        if addr != 0 {
            // SAFETY: `addr` was stored from a valid `fn()` pointer in `set_on_conflict_hook`.
            let f: fn() = unsafe { std::mem::transmute(addr) };
            f();
        }
    }

    #[cfg(test)]
    pub(in super::super) fn set_after_pass1_hook(hook: Option<fn()>) {
        AFTER_PASS1_HOOK.store(hook.map_or(0, |f| f as usize), Ordering::Release);
    }

    #[cfg(test)]
    fn run_after_pass1_hook() {
        let addr = AFTER_PASS1_HOOK.load(Ordering::Acquire);
        if addr != 0 {
            // SAFETY: `addr` was stored from a valid `fn()` pointer in `set_after_pass1_hook`.
            let f: fn() = unsafe { std::mem::transmute(addr) };
            f();
        }
    }

    fn backoff_attempt(attempt: u32) {
        if attempt <= 2 {
            std::thread::yield_now();
        } else if attempt <= 4 {
            sleep_micros(500);
        } else {
            sleep_micros(1_000);
        }
    }

    #[derive(Debug)]
    pub(in super::super) struct ParkedThreads {
        gen: u32,
        park_start: Instant,
        stats: ParkStats,
    }

    impl ParkedThreads {
        /// Parks all sibling Linux threads via a real-time signal (`tgkill` + `SA_SIGINFO`) and
        /// verifies no thread's PC lies inside `[target, target + patch_len)`.
        ///
        /// # Deadlock contract
        /// While the returned `ParkedThreads` guard is alive, the caller MUST NOT allocate on the
        /// heap, log, or acquire any user-space lock that a parked sibling might hold.
        ///
        /// # Signal-blocking threads policy
        /// Non-responders are inspected via raw `/proc/self/task/<tid>/{status,syscall}` reads into
        /// stack buffers:
        /// - Deliverable signal (not in `SigBlk`/`SigIgn`): unsafe; release all, back off, retry
        ///   within the 250 ms budget, then fail closed (`HookError::Busy`).
        /// - Signal blocked or ignored (e.g. `libpulse`'s threaded mainloop):
        ///   - Blocked in a syscall: check its saved PC against `[target, target + patch_len)`.
        ///   - `running`: treat as busy, retry, and fail closed after the budget.
        ///   - Unknown state (`-1` or unreadable): retry across the budget; if still unknown at
        ///     budget end with no other conflict, allow the write and log a `WARN` once per TID
        ///     with its `comm` name after release.
        ///
        /// # Fallbacks and residual `EINTR` risk
        /// - If no unused RT signal exists anywhere at initialization (permanent environment
        ///   condition), logs a `WARN` once and falls back to an unparked write under `PATCH_LOCK`.
        ///   Every transient failure (`IN_HANDLER` drain timeout, `/proc` open failure, non-converging
        ///   thread spawns, clobbered handler with no free replacement) fails closed.
        /// - Delivering the park signal interrupts sibling threads; syscalls that do not auto-restart
        ///   under `SA_RESTART` (`epoll_wait`, `poll`, `nanosleep`, timed `futex`, `cpal` ALSA `poll`)
        ///   may observe `EINTR`. Keep runtime code writes infrequent.
        pub(in super::super) fn suspend_others(target: usize, patch_len: usize) -> Result<Self> {
            let patch_end = target.saturating_add(patch_len);
            let my_tid = current_tid();
            let initial_siblings = match count_sibling_tids(my_tid) {
                Ok(0) => {
                    return Ok(Self {
                        gen: 0,
                        park_start: Instant::now(),
                        stats: ParkStats {
                            attempts: 1,
                            ..ParkStats::default()
                        },
                    });
                }
                Ok(n) => n,
                Err(errno) => {
                    log::warn!(
                        "hook: write_code aborted at {target:#x}: failed to open /proc/self/task (errno={errno})"
                    );
                    return Err(HookError::Busy { addr: target });
                }
            };

            // SAFETY: `getpid` has no preconditions.
            let pid = unsafe { libc::getpid() };
            let session_start = Instant::now();
            let budget_end = session_start + TOTAL_PARK_BUDGET;
            let mut min_cap = initial_siblings.saturating_add(32).max(MIN_SLOT_CAP);
            let mut last_reason = "thread remained in patch range";
            let mut attempts_done = 0u32;

            for attempt in 1..=MAX_PARK_ATTEMPTS {
                if attempt > 1 && Instant::now() >= budget_end {
                    break;
                }
                attempts_done = attempt;

                let sig = match ensure_signal_installed() {
                    SignalLookup::Ready(s) => s,
                    SignalLookup::NoFreeInitial => {
                        if !mark_no_free_signal_warned() {
                            log::warn!(
                                "hook: no free RT signal available; falling back to unparked writes under PATCH_LOCK"
                            );
                        }
                        return Ok(Self {
                            gen: 0,
                            park_start: Instant::now(),
                            stats: ParkStats {
                                attempts: attempt,
                                fallback: true,
                                ..ParkStats::default()
                            },
                        });
                    }
                    SignalLookup::ClobberedNoReplacement => {
                        return Err(HookError::Busy { addr: target });
                    }
                };

                if !wait_in_handler_zero(EXIT_WAIT_TIMEOUT) {
                    log::warn!(
                        "hook: write_code aborted at {target:#x}: previous signal handler did not drain within {:?}",
                        EXIT_WAIT_TIMEOUT
                    );
                    return Err(HookError::Busy { addr: target });
                }

                let (slots_ptr, slots_cap) = ensure_slot_capacity(min_cap);
                // SAFETY: `PATCH_LOCK` serializes all callers and `ACTIVE_GEN == 0 && IN_HANDLER == 0`,
                // so `SLOT_BUF` cannot be reallocated until after `parked` is dropped and drained.
                let slots = unsafe { std::slice::from_raw_parts(slots_ptr, slots_cap) };
                SLOTS_PTR.store(slots_ptr.cast_mut(), Ordering::Release);
                SLOTS_CAP.store(slots_cap, Ordering::Release);
                SLOT_COUNT.store(0, Ordering::Release);
                ACK_COUNT.store(0, Ordering::Relaxed);
                EXPECTED_ACKS.store(u32::MAX, Ordering::Release);

                let gen = next_generation();
                RELEASE_WORD.store(0, Ordering::Release);
                ACTIVE_GEN.store(gen, Ordering::SeqCst);

                let park_start = Instant::now();
                let mut parked = Self {
                    gen,
                    park_start,
                    stats: ParkStats {
                        attempts: attempt,
                        ..ParkStats::default()
                    },
                };

                let ack_ms = ATTEMPT_ACK_DEADLINES_MS[(attempt as usize - 1).min(7)];
                let attempt_deadline = (park_start + Duration::from_millis(ack_ms)).min(budget_end);

                let mut count = 0usize;
                let mut converged = false;
                let mut overflowed = false;
                let mut fatal_err: Option<&'static str> = None;

                for pass in 0..MAX_CONVERGENCE_PASSES {
                    match append_sibling_tids(slots, my_tid, gen, count) {
                        Ok((new_count, overflow)) => {
                            if overflow {
                                overflowed = true;
                                break;
                            }
                            if new_count == count {
                                converged = true;
                                break;
                            }
                            SLOT_COUNT.store(new_count, Ordering::Release);
                            if signal_range(pid, sig, slots, count, new_count).is_err() {
                                fatal_err = Some("tgkill failed with unexpected error");
                                break;
                            }
                            let pass_deadline = if pass == 0 {
                                attempt_deadline
                            } else {
                                (Instant::now() + Duration::from_millis(2))
                                    .max(attempt_deadline)
                                    .min(budget_end)
                            };
                            wait_for_range_acks(pid, slots, gen, count, new_count, pass_deadline);
                            count = new_count;
                            #[cfg(test)]
                            if pass == 0 {
                                run_after_pass1_hook();
                            }
                        }
                        Err(_) => {
                            fatal_err = Some("failed to read /proc/self/task during park");
                            break;
                        }
                    }
                }

                if overflowed {
                    drop(parked);
                    min_cap = min_cap.saturating_mul(2);
                    last_reason = "thread slot buffer overflowed";
                    continue;
                }
                if let Some(reason) = fatal_err {
                    drop(parked);
                    last_reason = reason;
                    backoff_attempt(attempt);
                    continue;
                }

                let parked_state = pack_gen_state(gen, SLOT_PARKED);
                let signaled_state = pack_gen_state(gen, SLOT_SIGNALED);
                let mut pc_conflict = false;
                let mut retry_needed = !converged;
                if !converged {
                    last_reason = "new threads kept spawning across convergence passes";
                }
                let mut blocked_in_syscall = 0usize;
                let mut unknown_count = 0usize;

                for slot in &slots[..count] {
                    let gs = slot.gen_state.load(Ordering::Acquire);
                    if gs == parked_state {
                        let pc = slot.pc.load(Ordering::Relaxed);
                        if pc == 0 {
                            retry_needed = true;
                            last_reason = "parked sibling reported zero PC";
                        } else if pc >= target && pc < patch_end {
                            pc_conflict = true;
                            last_reason = "parked sibling PC inside patch range";
                        }
                    } else if gs == signaled_state {
                        let tid = slot.tid.load(Ordering::Relaxed);
                        match classify_non_responder(pid, tid, sig) {
                            NonResponderState::Exited => {}
                            NonResponderState::Deliverable => {
                                retry_needed = true;
                                last_reason = "deliverable sibling did not ACK before deadline";
                            }
                            NonResponderState::BlockedInSyscall { pc } => {
                                blocked_in_syscall += 1;
                                if pc >= target && pc < patch_end {
                                    pc_conflict = true;
                                    last_reason = "blocked-signal sibling syscall PC in range";
                                }
                            }
                            NonResponderState::BlockedRunning => {
                                retry_needed = true;
                                last_reason = "signal-blocking sibling is running";
                            }
                            NonResponderState::BlockedUnknown { comm } => {
                                if unknown_count < MAX_UNKNOWN_RECORDED {
                                    parked.stats.unknown_blocked[unknown_count] = (tid, comm);
                                }
                                unknown_count += 1;
                            }
                        }
                    } else if gs != SLOT_IDLE {
                        // Fail closed on `SLOT_CLAIMING` (deadline hit before `slot.pc` published)
                        // or any unexpected slot state.
                        retry_needed = true;
                        last_reason = "sibling handler had not finished publishing PC";
                    }
                }

                let is_final = attempt == MAX_PARK_ATTEMPTS || Instant::now() >= budget_end;
                let unknown_blocks_now = unknown_count > 0 && !is_final;
                if !pc_conflict && !retry_needed && !unknown_blocks_now {
                    parked.stats.parked = ACK_COUNT.load(Ordering::Acquire) as usize;
                    parked.stats.blocked_in_syscall = blocked_in_syscall;
                    parked.stats.unknown_blocked_len = unknown_count.min(MAX_UNKNOWN_RECORDED);
                    return Ok(parked);
                }

                drop(parked);
                if pc_conflict {
                    #[cfg(test)]
                    {
                        CONFLICTS_SEEN.fetch_add(1, Ordering::Release);
                        run_on_conflict_hook();
                    }
                }
                if attempt < MAX_PARK_ATTEMPTS && Instant::now() < budget_end {
                    backoff_attempt(attempt);
                }
            }

            #[cfg(test)]
            record_last_park_attempts(attempts_done);
            log::warn!(
                "hook: write_code aborted at {target:#x} (len={patch_len}) after {attempts_done} attempts ({:?}): {last_reason}",
                session_start.elapsed()
            );
            Err(HookError::Busy { addr: target })
        }

        pub(in super::super) fn stats(&self) -> ParkStats {
            self.stats
        }

        pub(in super::super) fn park_start(&self) -> Instant {
            self.park_start
        }
    }

    impl Drop for ParkedThreads {
        fn drop(&mut self) {
            if self.gen != 0 {
                ACTIVE_GEN.store(0, Ordering::SeqCst);
                RELEASE_WORD.store(self.gen, Ordering::SeqCst);
                futex_wake_all(&RELEASE_WORD);
                let _ = wait_in_handler_zero(EXIT_WAIT_TIMEOUT);
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use linux_impl::ParkedThreads;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux_impl::{conflicts_seen, last_park_attempts};
#[cfg(all(test, target_os = "linux"))]
pub(super) use linux_impl::{
    record_last_park_attempts, set_after_pass1_hook, set_on_conflict_hook,
};

#[cfg(not(target_os = "linux"))]
mod fallback {
    use std::time::Instant;

    use crate::Result;

    #[derive(Clone, Copy, Debug, Default)]
    pub(in super::super) struct ParkStats {
        pub parked: usize,
        pub blocked_in_syscall: usize,
        pub unknown_blocked_len: usize,
        pub attempts: u32,
        pub fallback: bool,
    }

    #[derive(Debug)]
    pub(in super::super) struct ParkedThreads {
        park_start: Instant,
    }

    impl ParkedThreads {
        pub(in super::super) fn suspend_others(_target: usize, _patch_len: usize) -> Result<Self> {
            Ok(Self {
                park_start: Instant::now(),
            })
        }

        pub(in super::super) fn stats(&self) -> ParkStats {
            ParkStats {
                attempts: 1,
                fallback: true,
                ..ParkStats::default()
            }
        }

        pub(in super::super) fn park_start(&self) -> Instant {
            self.park_start
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) use fallback::ParkedThreads;
