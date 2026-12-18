use std::ffi::c_void;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::unix_threads_proc::ThreadComm;
use super::unix_threads_sys::{
    current_tid, extract_pc, find_and_install_unused_rt_signal, futex_wait, futex_wake_all,
    get_errno, is_handler_installed, rt_signal_candidates, set_errno, tgkill,
};

pub(super) const EXIT_WAIT_TIMEOUT: Duration = Duration::from_millis(100);
const HANDLER_FUTEX_TIMEOUT_NS: i64 = 50_000_000;
pub(super) const MIN_SLOT_CAP: usize = 128;

pub(super) const SLOT_IDLE: u64 = 0;
pub(super) const SLOT_SIGNALED: u64 = 1;
pub(super) const SLOT_PARKED: u64 = 2;
pub(super) const SLOT_CLAIMING: u64 = 3;

#[inline]
pub(super) const fn pack_gen_state(gen: u32, state: u64) -> u64 {
    ((gen as u64) << 2) | (state & 0x3)
}

pub(super) struct ThreadSlot {
    pub(super) tid: AtomicI32,
    pub(super) gen_state: AtomicU64,
    pub(super) pc: AtomicUsize,
}

impl ThreadSlot {
    fn new() -> Self {
        Self {
            tid: AtomicI32::new(0),
            gen_state: AtomicU64::new(SLOT_IDLE),
            pc: AtomicUsize::new(0),
        }
    }
}

/// Chosen RT signal (`> 0` installed, `0` uninitialized, `-1` permanently unavailable).
static PARK_SIGNAL: AtomicI32 = AtomicI32::new(0);
static BLACKLISTED_SIGNALS: AtomicU64 = AtomicU64::new(0);
static NO_FREE_SIGNAL_WARNED: AtomicBool = AtomicBool::new(false);

static NEXT_GEN: AtomicU32 = AtomicU32::new(0);
pub(super) static ACTIVE_GEN: AtomicU32 = AtomicU32::new(0);
pub(super) static RELEASE_WORD: AtomicU32 = AtomicU32::new(0);
static IN_HANDLER: AtomicU32 = AtomicU32::new(0);
pub(super) static ACK_COUNT: AtomicU32 = AtomicU32::new(0);
pub(super) static EXPECTED_ACKS: AtomicU32 = AtomicU32::new(u32::MAX);

static SLOT_BUF: Mutex<Vec<ThreadSlot>> = Mutex::new(Vec::new());
pub(super) static SLOTS_PTR: AtomicPtr<ThreadSlot> = AtomicPtr::new(std::ptr::null_mut());
pub(super) static SLOTS_CAP: AtomicUsize = AtomicUsize::new(0);
pub(super) static SLOT_COUNT: AtomicUsize = AtomicUsize::new(0);
static WARNED_UNKNOWN_TIDS: Mutex<Vec<i32>> = Mutex::new(Vec::new());
#[cfg(test)]
static AFTER_CLAIM_HOOK: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static SUPPRESS_ACK_FOR_TID: AtomicI32 = AtomicI32::new(0);

#[cfg(test)]
pub(super) fn set_after_claim_hook(hook: Option<fn()>) {
    AFTER_CLAIM_HOOK.store(hook.map_or(0, |f| f as usize), Ordering::Release);
}

#[cfg(test)]
pub(super) fn set_suppress_ack_for_tid(tid: i32) {
    SUPPRESS_ACK_FOR_TID.store(tid, Ordering::Release);
}

#[cfg(test)]
fn run_after_claim_hook() {
    let addr = AFTER_CLAIM_HOOK.load(Ordering::Acquire);
    if addr != 0 {
        // SAFETY: `addr` was stored from a valid `fn()` pointer in `set_after_claim_hook`.
        let f: fn() = unsafe { std::mem::transmute(addr) };
        f();
    }
}

pub(super) enum SignalLookup {
    Ready(libc::c_int),
    NoFreeInitial,
    ClobberedNoReplacement,
}

#[cfg(test)]
pub(super) fn park_handler_addr() -> usize {
    park_signal_handler as *const () as usize
}

#[cfg(test)]
pub(super) fn active_park_signal() -> libc::c_int {
    PARK_SIGNAL.load(Ordering::Acquire)
}

pub(super) fn mark_no_free_signal_warned() -> bool {
    NO_FREE_SIGNAL_WARNED.swap(true, Ordering::AcqRel)
}

/// Logs a `WARN` once per thread TID when a signal-blocking thread's state remained unknown
/// after the full parking budget. Must be called AFTER `ParkedThreads` is dropped.
pub(super) fn warn_unknown_blocked_once(entries: &[(i32, ThreadComm)], target: usize) {
    if entries.is_empty() {
        return;
    }
    let mut seen = WARNED_UNKNOWN_TIDS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &(tid, comm) in entries {
        if seen.contains(&tid) {
            continue;
        }
        if seen.len() < 256 {
            seen.push(tid);
        }
        log::warn!(
            "hook: thread tid={tid} comm={:?} blocks park signal with unknown state after budget; proceeding with write at {target:#x}",
            comm.as_str()
        );
    }
}

/// Async-signal-safe handler: raw syscalls + atomics only, zero spinning, zero allocation,
/// zero user locks, preserves `errno`.
extern "C" fn park_signal_handler(
    _sig: libc::c_int,
    _info: *mut libc::siginfo_t,
    uctx: *mut c_void,
) {
    let saved_errno = get_errno();
    IN_HANDLER.fetch_add(1, Ordering::SeqCst);

    let gen = ACTIVE_GEN.load(Ordering::SeqCst);
    if gen != 0 {
        let ptr = SLOTS_PTR.load(Ordering::Acquire);
        let count = SLOT_COUNT
            .load(Ordering::Acquire)
            .min(SLOTS_CAP.load(Ordering::Acquire));
        if !ptr.is_null() && count > 0 {
            let my_tid = current_tid();
            #[cfg(test)]
            let suppressed = SUPPRESS_ACK_FOR_TID.load(Ordering::Acquire) == my_tid;
            #[cfg(not(test))]
            let suppressed = false;
            if !suppressed {
                let signaled = pack_gen_state(gen, SLOT_SIGNALED);
                let claiming = pack_gen_state(gen, SLOT_CLAIMING);
                let parked = pack_gen_state(gen, SLOT_PARKED);
                // SAFETY: `SLOT_BUF` is only resized while `ACTIVE_GEN == 0 && IN_HANDLER == 0`,
                // and `IN_HANDLER` was incremented (`SeqCst`) before reading `ACTIVE_GEN != 0`.
                let slots = unsafe { std::slice::from_raw_parts(ptr, count) };
                for slot in slots {
                    if slot.tid.load(Ordering::Relaxed) == my_tid {
                        if slot
                            .gen_state
                            .compare_exchange(
                                signaled,
                                claiming,
                                Ordering::AcqRel,
                                Ordering::Relaxed,
                            )
                            .is_ok()
                        {
                            #[cfg(test)]
                            run_after_claim_hook();
                            // SAFETY: `uctx` is the kernel-provided `ucontext_t` for this frame.
                            let pc = unsafe { extract_pc(uctx) };
                            slot.pc.store(pc, Ordering::Relaxed);
                            // Publish `SLOT_PARKED` with Release strictly AFTER `slot.pc` is stored
                            // so any Acquire reader of `SLOT_PARKED` observes the true PC.
                            slot.gen_state.store(parked, Ordering::Release);
                            let prev = ACK_COUNT.fetch_add(1, Ordering::AcqRel);
                            if prev.wrapping_add(1) >= EXPECTED_ACKS.load(Ordering::Acquire) {
                                futex_wake_all(&ACK_COUNT);
                            }
                            while RELEASE_WORD.load(Ordering::Acquire) != gen
                                && ACTIVE_GEN.load(Ordering::Acquire) == gen
                            {
                                futex_wait(&RELEASE_WORD, 0, HANDLER_FUTEX_TIMEOUT_NS);
                            }
                        }
                        break;
                    }
                }
            }
        }
    }

    if IN_HANDLER.fetch_sub(1, Ordering::SeqCst) == 1 {
        futex_wake_all(&IN_HANDLER);
    }
    set_errno(saved_errno);
}

/// Verifies that the cached RT signal still carries our handler (or selects a free one).
/// If an external caller overwrote/reset our signal, blacklists it without ever sending it.
pub(super) fn ensure_signal_installed() -> SignalLookup {
    let handler = park_signal_handler as *const () as usize;
    let cached = PARK_SIGNAL.load(Ordering::Acquire);
    let mut was_clobbered = false;
    if cached > 0 {
        if is_handler_installed(cached, handler) {
            return SignalLookup::Ready(cached);
        }
        if (1..=64).contains(&cached) {
            BLACKLISTED_SIGNALS.fetch_or(1u64 << (cached - 1), Ordering::AcqRel);
        }
        PARK_SIGNAL.store(0, Ordering::Release);
        was_clobbered = true;
        log::warn!(
            "hook: park signal {cached} handler was overwritten externally; blacklisting and reselecting"
        );
    } else if cached < 0 {
        return SignalLookup::NoFreeInitial;
    }

    let candidates = rt_signal_candidates();
    let mask = BLACKLISTED_SIGNALS.load(Ordering::Acquire);
    if let Some(sig) = find_and_install_unused_rt_signal(&candidates, handler, mask) {
        PARK_SIGNAL.store(sig, Ordering::Release);
        return SignalLookup::Ready(sig);
    }
    if was_clobbered || mask != 0 {
        log::warn!("hook: no replacement RT signal available after external handler clobber");
        return SignalLookup::ClobberedNoReplacement;
    }
    PARK_SIGNAL.store(-1, Ordering::Release);
    SignalLookup::NoFreeInitial
}

pub(super) fn wait_in_handler_zero(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let cur = IN_HANDLER.load(Ordering::SeqCst);
        if cur == 0 {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let rem_ns = (deadline - now).as_nanos().min(2_000_000) as i64;
        futex_wait(&IN_HANDLER, cur, rem_ns.max(1_000));
    }
}

pub(super) fn ensure_slot_capacity(min_cap: usize) -> (*const ThreadSlot, usize) {
    let mut buf = SLOT_BUF.lock().unwrap_or_else(|e| e.into_inner());
    let needed = min_cap.max(MIN_SLOT_CAP);
    if buf.len() < needed {
        buf.resize_with(needed, ThreadSlot::new);
    }
    (buf.as_ptr(), buf.len())
}

pub(super) fn signal_range(
    pid: libc::pid_t,
    sig: libc::c_int,
    slots: &[ThreadSlot],
    start: usize,
    end: usize,
) -> std::result::Result<usize, libc::c_int> {
    let mut sent = 0usize;
    for slot in &slots[start..end] {
        let tid = slot.tid.load(Ordering::Relaxed);
        if tgkill(pid, tid, sig) == 0 {
            sent += 1;
        } else {
            let err = get_errno();
            if err == libc::ESRCH {
                slot.tid.store(0, Ordering::Release);
                slot.gen_state.store(SLOT_IDLE, Ordering::Release);
            } else {
                return Err(err);
            }
        }
    }
    Ok(sent)
}

pub(super) fn wait_for_range_acks(
    pid: libc::pid_t,
    slots: &[ThreadSlot],
    gen: u32,
    start: usize,
    end: usize,
    deadline: Instant,
) {
    let signaled = pack_gen_state(gen, SLOT_SIGNALED);
    let claiming = pack_gen_state(gen, SLOT_CLAIMING);
    let mut iter = 0u32;
    loop {
        let cur_ack = ACK_COUNT.load(Ordering::Acquire);
        let mut remaining = 0u32;
        for slot in &slots[start..end] {
            let gs = slot.gen_state.load(Ordering::Acquire);
            if gs == signaled {
                let tid = slot.tid.load(Ordering::Relaxed);
                if iter > 0 && tid > 0 && tgkill(pid, tid, 0) != 0 && get_errno() == libc::ESRCH {
                    let _ = slot.gen_state.compare_exchange(
                        signaled,
                        SLOT_IDLE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                } else {
                    remaining += 1;
                }
            } else if gs == claiming {
                remaining += 1;
            }
        }
        if remaining == 0 {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let target_ack = if start == 0 {
            cur_ack.saturating_add(remaining)
        } else {
            cur_ack.saturating_add(1)
        };
        EXPECTED_ACKS.store(target_ack, Ordering::SeqCst);
        if ACK_COUNT.load(Ordering::SeqCst) != cur_ack {
            iter = iter.saturating_add(1);
            continue;
        }
        let cap_ns = if iter == 0 { 200_000 } else { 1_000_000 };
        let rem_ns = (deadline - now).as_nanos().min(cap_ns) as i64;
        futex_wait(&ACK_COUNT, cur_ack, rem_ns.max(1_000));
        iter = iter.saturating_add(1);
    }
}

pub(super) fn next_generation() -> u32 {
    loop {
        let next = NEXT_GEN.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if next != 0 {
            return next;
        }
    }
}
