//! Discord's own presence loop: the idle task threshold (`CustomIdle`) and one forced presence
//! publish after an activity filter changed (`GameActivityToggle`, `IgnoreActivities`,
//! `AutoDndWhilePlaying`).
//!
//! Discord decides auto-idle in a background task that reads its threshold (stock 10 minutes)
//! from the first field of its own state on every round, so rewriting that field lets Discord
//! itself publish idle at the chosen moment, keep Do Not Disturb, Invisible and a manually chosen
//! Idle untouched, and still go idle at once when the session is locked or suspended.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use phencord_hook::InlineHook;
use phencord_sigscan::PresenceLoopSigs;

static ORIG_IDLE_POLL: AtomicUsize = AtomicUsize::new(0);
static ORIG_NOTE_ACTIVITY: AtomicUsize = AtomicUsize::new(0);
static PUBLISH_FN: AtomicUsize = AtomicUsize::new(0);
/// Stock idle threshold of this Discord build in milliseconds (`0` until located).
static STOCK_IDLE_MS: AtomicU64 = AtomicU64::new(0);
/// Set once an idle task state held the stock threshold in its first field.
static IDLE_LAYOUT_OK: AtomicBool = AtomicBool::new(false);
static IDLE_LAYOUT_WARNED: AtomicBool = AtomicBool::new(false);
/// Bumped by every activity filter change; each signed-in account publishes once per bump.
static FORCE_GEN: AtomicU64 = AtomicU64::new(0);
/// `(Arc<Client> inner address, last generation published)`; the address is only a key.
static FORCED: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
const MAX_TRACKED_CLIENTS: usize = 8;
/// "Never idle" where the OS cannot tell how long the user has been away (30 days).
const NEVER_IDLE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Asks Discord to send the current presence again at the next user input (at most about a
/// second later), so an activity filter change reaches other people at once.
pub fn request_presence_publish() {
    FORCE_GEN.fetch_add(1, Ordering::AcqRel);
}

/// Threshold the idle task should use. `user_ms == None` means never idle.
///
/// While the OS idle time is known the value never exceeds `os_idle + stock`: Discord's own idle
/// time follows the OS one, so the decision is unchanged, but the task keeps waking at least once
/// per stock period and re-arms the AFK flag (mobile push) as quickly as stock Discord does.
pub fn effective_idle_threshold(
    user_ms: Option<u64>,
    stock_ms: u64,
    os_idle_ms: Option<u64>,
) -> u64 {
    let cap = os_idle_ms.map(|idle| idle.saturating_add(stock_ms));
    match (user_ms, cap) {
        (Some(user), Some(cap)) => user.min(cap),
        (Some(user), None) => user,
        (None, Some(cap)) => cap,
        (None, None) => NEVER_IDLE_MS,
    }
}

/// Value to store in the idle task state, or `None` to leave it. `current` is trusted as the
/// threshold field only after one state held exactly the stock value there (`layout_ok`).
pub fn idle_threshold_write(
    current: u64,
    stock_ms: u64,
    layout_ok: bool,
    desired: Option<u64>,
) -> Option<u64> {
    if stock_ms == 0 || (!layout_ok && current != stock_ms) {
        return None;
    }
    let target = desired.unwrap_or(stock_ms);
    (current != target).then_some(target)
}

fn adjust_idle_threshold(state: *mut u64) {
    let stock = STOCK_IDLE_MS.load(Ordering::Acquire);
    // SAFETY: `state` is the idle task future Discord is polling; it is 8-byte aligned and its
    // first field is a plain `u64` (validated against the stock value before any write).
    let current = unsafe { state.read() };
    let layout_ok = IDLE_LAYOUT_OK.load(Ordering::Acquire);
    let desired = crate::plugins::permissions_rpc_dev::active_custom_idle_policy()
        .map(|p| effective_idle_threshold(p.timeout_ms, stock, super::os_idle_duration_ms()));
    if !layout_ok {
        if stock != 0 && current == stock {
            IDLE_LAYOUT_OK.store(true, Ordering::Release);
        } else if desired.is_some() && !IDLE_LAYOUT_WARNED.swap(true, Ordering::AcqRel) {
            log::warn!(
                "CustomIdle: unexpected idle task state, Discord's idle timeout is unchanged"
            );
        }
    }
    let layout_ok = IDLE_LAYOUT_OK.load(Ordering::Acquire);
    if let Some(next) = idle_threshold_write(current, stock, layout_ok, desired) {
        // SAFETY: same field as above; the task is polled by one thread at a time and reads
        // the threshold only later in this very poll.
        unsafe { state.write(next) };
    }
}

unsafe extern "C" fn detour_idle_task_poll(state: *mut u64, cx: *mut c_void) -> usize {
    let tramp = ORIG_IDLE_POLL.load(Ordering::Acquire);
    // SAFETY: `ORIG_IDLE_POLL` was published by `attach_into` for the idle task `poll`.
    let orig: unsafe extern "C" fn(*mut u64, *mut c_void) -> usize =
        unsafe { std::mem::transmute(tramp) };
    if !state.is_null() && (state as usize).is_multiple_of(8) {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| adjust_idle_threshold(state)));
    }
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(state, cx) }
}

/// Records that `client` publishes generation `generation`; `false` when it already did.
fn claim_publish(tracked: &mut Vec<(usize, u64)>, client: usize, generation: u64) -> bool {
    if let Some(entry) = tracked.iter_mut().find(|(c, _)| *c == client) {
        if entry.1 >= generation {
            return false;
        }
        entry.1 = generation;
        return true;
    }
    if tracked.len() >= MAX_TRACKED_CLIENTS {
        tracked.remove(0);
    }
    tracked.push((client, generation));
    true
}

/// Output of the publisher: `-1` in the first word means `Ok(())`, anything else is a gateway
/// send error that only owns heap memory and is leaked on this rare path.
#[repr(C, align(16))]
struct PublishOut([u8; 0x100]);

fn force_publish(client: *const usize) {
    let generation = FORCE_GEN.load(Ordering::Acquire);
    let publish = PUBLISH_FN.load(Ordering::Acquire);
    if generation == 0 || publish == 0 {
        return;
    }
    // SAFETY: `client` is `&Arc<Client>` handed to `note_activity` by Discord and alive for the call.
    let inner = unsafe { client.read() };
    if inner == 0 {
        return;
    }
    let claimed = {
        let mut tracked = FORCED.lock().unwrap_or_else(PoisonError::into_inner);
        claim_publish(&mut tracked, inner, generation)
    };
    if !claimed {
        return;
    }
    // SAFETY: `PUBLISH_FN` is the located `publish(out, client, force, flag)`; `out` is a private
    // buffer larger than the result and `client` is the same live `&Arc<Client>`.
    let publish: unsafe extern "C" fn(*mut PublishOut, *const usize, bool, bool) =
        unsafe { std::mem::transmute(publish) };
    let mut out = PublishOut([0; 0x100]);
    // SAFETY: `out` is a private buffer larger than the result, `client` the live `&Arc<Client>`.
    unsafe { publish(&raw mut out, client, true, false) };
    let ok = out.0[..4] == [0xff; 4];
    log::info!("presence: forced presence publish (generation {generation}, ok={ok})");
}

unsafe extern "C" fn detour_note_activity(sret: *mut c_void, client: *const usize) -> *mut c_void {
    let tramp = ORIG_NOTE_ACTIVITY.load(Ordering::Acquire);
    // SAFETY: `ORIG_NOTE_ACTIVITY` was published by `attach_sret_into` for `note_activity`.
    let orig: unsafe extern "C" fn(*mut c_void, *const usize) -> *mut c_void =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, client) };
    if !client.is_null() && FORCE_GEN.load(Ordering::Acquire) != 0 {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| force_publish(client)));
    }
    sret
}

/// Attaches the idle task and activity report hooks (once each).
///
/// # Safety
/// `base_live` must be the live base of the Discord image `sigs` was located in.
pub(super) unsafe fn attach_presence_loop(
    base_live: usize,
    sigs: &PresenceLoopSigs,
) -> super::retry::SyncOutcome {
    let mut outcome = super::retry::SyncOutcome::default();
    if let (Some(rva), Some(stock)) = (sigs.idle_task_poll_rva, sigs.idle_threshold_ms) {
        STOCK_IDLE_MS.store(stock, Ordering::Release);
        if ORIG_IDLE_POLL.load(Ordering::Acquire) == 0 {
            let addr = base_live.wrapping_add(rva as usize);
            // SAFETY: `addr` is the validated idle task `poll(state, cx)`; trampoline published before patch.
            match unsafe {
                InlineHook::attach_into(
                    addr,
                    detour_idle_task_poll as *const () as usize,
                    &ORIG_IDLE_POLL,
                )
            } {
                Ok(h) => {
                    let _ = h.leak();
                    log::info!("plugin_bus: attached idle task hook (stock threshold {stock} ms)");
                }
                Err(e) => {
                    outcome.record_hook_error(&e);
                    log::warn!("plugin_bus: idle task hook failed at rva={rva:#x}: {e}");
                }
            }
        }
    }
    if let (Some(publish_rva), Some(note_rva)) = (sigs.presence_publish_rva, sigs.note_activity_rva)
    {
        PUBLISH_FN.store(
            base_live.wrapping_add(publish_rva as usize),
            Ordering::Release,
        );
        if ORIG_NOTE_ACTIVITY.load(Ordering::Acquire) == 0 {
            let addr = base_live.wrapping_add(note_rva as usize);
            // SAFETY: `addr` is the validated `note_activity(sret, client)`; trampoline published before patch.
            match unsafe {
                InlineHook::attach_sret_into(
                    addr,
                    detour_note_activity as *const () as usize,
                    &ORIG_NOTE_ACTIVITY,
                )
            } {
                Ok(h) => {
                    let _ = h.leak();
                    log::info!(
                        "plugin_bus: attached activity report hook (forced presence publish)"
                    );
                }
                Err(e) => {
                    outcome.record_hook_error(&e);
                    log::warn!("plugin_bus: activity report hook failed at rva={note_rva:#x}: {e}");
                }
            }
        }
    }
    outcome
}

#[cfg(test)]
pub(super) fn orig_idle_poll_for_tests() -> usize {
    ORIG_IDLE_POLL.load(Ordering::Acquire)
}

#[cfg(test)]
pub(super) fn orig_note_activity_for_tests() -> usize {
    ORIG_NOTE_ACTIVITY.load(Ordering::Acquire)
}

#[cfg(test)]
pub(super) fn reset_for_tests() {
    ORIG_IDLE_POLL.store(0, Ordering::Release);
    ORIG_NOTE_ACTIVITY.store(0, Ordering::Release);
    PUBLISH_FN.store(0, Ordering::Release);
    STOCK_IDLE_MS.store(0, Ordering::Release);
}

#[cfg(test)]
#[path = "presence_loop_tests.rs"]
mod tests;
