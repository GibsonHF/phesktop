//! `NoTrack`: Discord's `/science`, `/beaker` and `/metrics/v2` uploads and its crash reports.
//!
//! While blocking is on, the first poll of each upload future returns the future's own success
//! value. No request is built; the owner drops the future, whose not-yet-started state frees the
//! captured batch, and treats the batch as delivered, so nothing queues up or retries. A future
//! that already started before blocking turned on finishes normally. Hooks attach the first time
//! blocking turns on and forward every poll unchanged while it is off.
//!
//! Crash reports are Discord's own `DISCORD_DESKTOP_CRASH_REPORTS=0` switch. Discord reads it once
//! while starting, so it is set during Phencord's boot only.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::PoisonError;

use phencord_common::health::{self, HookState};
use phencord_hook::InlineHook;
use phencord_sigscan::locate_plugins::PollSite;

use super::retry::{
    clear_telemetry_retry, schedule_telemetry_retry, RetryOutcome, SyncOutcome,
};
use super::{ATTACH_LOCK, PLUGIN_HOOK_TARGETS};

static BLOCKING: AtomicBool = AtomicBool::new(false);
static REPORTED_HEALTH: AtomicBool = AtomicBool::new(false);

/// One hooked upload future.
struct Upload {
    name: &'static str,
    /// Trampoline to the original `poll`, published before the target is patched.
    orig: AtomicUsize,
    /// Offset of the future's state byte (`0` = not polled yet).
    state_offset: AtomicUsize,
    /// Uploads answered without a request.
    dropped: AtomicU64,
}

impl Upload {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            orig: AtomicUsize::new(0),
            state_offset: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        }
    }
}

static SCIENCE: Upload = Upload::new("science");
static BEAKER: Upload = Upload::new("beaker");
static METRICS: Upload = Upload::new("metrics");

/// `Poll::Ready(Ok(None))` of the `/science` future: `Ok` tag, then `None` for the test header.
const SCIENCE_READY_OK: &[i64] = &[-1, -1];
/// `Poll::Ready(Ok(()))` of the `/beaker` future.
const BEAKER_READY_OK: &[i64] = &[-1];
/// `Poll::<()>::Ready` of the `/metrics/v2` future.
const METRICS_READY: u8 = 0;

type SretPoll = unsafe extern "C" fn(*mut i64, *const u8, *mut c_void) -> *mut i64;
type UnitPoll = unsafe extern "C" fn(*const u8, *mut c_void) -> u8;

/// Turns upload blocking on or off. The first time it turns on, attaches the located hooks.
pub fn set_blocking(on: bool) {
    let _attach_guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    BLOCKING.store(on, Ordering::Release);
    if on {
        if attach_located_locked(false) == RetryOutcome::Busy {
            schedule_telemetry_retry();
        } else {
            clear_telemetry_retry();
        }
    } else {
        clear_telemetry_retry();
        if REPORTED_HEALTH.load(Ordering::Acquire) {
            let is_pending = health::snapshot()
                .subsystems
                .get("no_track")
                .is_some_and(|s| s.state == HookState::Pending);
            if is_pending {
                health::set_subsystem("no_track", HookState::Skipped, "blocking disabled");
            }
        }
    }
}

pub(super) fn retry_if_busy(is_final: bool) -> RetryOutcome {
    let _attach_guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    if !BLOCKING.load(Ordering::Acquire) {
        return RetryOutcome::Synced;
    }
    attach_located_locked(is_final)
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn is_blocking() -> bool {
    BLOCKING.load(Ordering::Acquire)
}

fn attach_located_locked(is_final_retry: bool) -> RetryOutcome {
    let located = {
        let guard = PLUGIN_HOOK_TARGETS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.as_ref().map(|t| (t.base_live, t.sigs.telemetry))
    };
    let Some((base_live, sigs)) = located else {
        REPORTED_HEALTH.store(true, Ordering::Release);
        health::set_subsystem("no_track", HookState::Failed, "uploads not located");
        return RetryOutcome::Failed;
    };
    let mut outcome = SyncOutcome::default();
    outcome.merge(attach(
        &SCIENCE,
        base_live,
        sigs.science,
        detour_science as *const () as usize,
        true,
    ));
    outcome.merge(attach(
        &BEAKER,
        base_live,
        sigs.beaker,
        detour_beaker as *const () as usize,
        true,
    ));
    outcome.merge(attach(
        &METRICS,
        base_live,
        sigs.metrics,
        detour_metrics as *const () as usize,
        false,
    ));
    // A missing hook marks Phencord as degraded instead of leaving the switch silently off.
    let missing: Vec<&str> = [&SCIENCE, &BEAKER, &METRICS]
        .iter()
        .filter(|u| u.orig.load(Ordering::Acquire) == 0)
        .map(|u| u.name)
        .collect();
    REPORTED_HEALTH.store(true, Ordering::Release);
    if missing.is_empty() {
        health::set_subsystem("no_track", HookState::Active, "science, beaker, metrics");
        RetryOutcome::Synced
    } else if outcome.busy && !is_final_retry {
        health::set_subsystem(
            "no_track",
            HookState::Pending,
            format!("retrying busy: {}", missing.join(", ")),
        );
        RetryOutcome::Busy
    } else {
        health::set_subsystem(
            "no_track",
            HookState::Failed,
            format!("not blocked: {}", missing.join(", ")),
        );
        RetryOutcome::Failed
    }
}

fn attach(
    upload: &Upload,
    base_live: usize,
    site: Option<PollSite>,
    detour: usize,
    sret: bool,
) -> SyncOutcome {
    let mut outcome = SyncOutcome::default();
    if upload.orig.load(Ordering::Acquire) != 0 {
        return outcome;
    }
    let Some(site) = site else {
        log::warn!(
            "no_track: {} upload not located, it is not blocked",
            upload.name
        );
        outcome.failed = true;
        return outcome;
    };
    upload
        .state_offset
        .store(site.state_offset as usize, Ordering::Release);
    let addr = base_live.wrapping_add(site.rva as usize);
    // SAFETY: `addr` is the located `poll` entry of this upload future, whose signature matches
    // the detour; the trampoline is published into `upload.orig` before the entry is patched.
    let hooked = unsafe {
        if sret {
            InlineHook::attach_sret_into(addr, detour, &upload.orig)
        } else {
            InlineHook::attach_into(addr, detour, &upload.orig)
        }
    };
    match hooked {
        Ok(hook) => {
            let _ = hook.leak();
            log::info!("no_track: attached {} upload hook", upload.name);
        }
        Err(e) => {
            outcome.record_hook_error(&e);
            log::warn!("no_track: {} upload hook failed: {e}", upload.name);
        }
    }
    outcome
}

/// Only a future that has not started is answered; one already in flight finishes normally.
fn answers_poll(blocking: bool, state: u8) -> bool {
    blocking && state == 0
}

fn note_dropped(upload: &Upload) {
    if upload.dropped.fetch_add(1, Ordering::Relaxed) == 0 {
        log::info!("no_track: dropped the first {} upload", upload.name);
    }
}

/// # Safety
/// `fut` must point to the live future passed to this upload's `poll`.
unsafe fn state_of(upload: &Upload, fut: *const u8) -> u8 {
    // SAFETY: `state_offset` was decoded from this `poll`'s own load of the state byte, which
    // lies inside the future that `fut` points to.
    unsafe { fut.add(upload.state_offset.load(Ordering::Acquire)).read() }
}

/// `poll(out, fut, cx)` of a future whose result is returned through `out`.
///
/// # Safety
/// The arguments must be the ones Discord passed to this upload's hooked `poll`, and
/// `upload.orig` must be zero or that `poll`'s trampoline.
unsafe fn poll_sret(
    upload: &Upload,
    ready_ok: &[i64],
    blocking: bool,
    out: *mut i64,
    fut: *const u8,
    cx: *mut c_void,
) -> *mut i64 {
    let tramp = upload.orig.load(Ordering::Acquire);
    // SAFETY: Discord's `fut` argument (caller contract).
    if tramp == 0 || answers_poll(blocking, unsafe { state_of(upload, fut) }) {
        for (i, word) in ready_ok.iter().enumerate() {
            // SAFETY: `out` holds this future's `Poll<Result<..>>`, which is wider than
            // `ready_ok`.
            unsafe { out.add(i).write(*word) };
        }
        note_dropped(upload);
        return out;
    }
    // SAFETY: `tramp` is this `poll`'s trampoline (caller contract).
    let orig: SretPoll = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's own arguments to the original `poll`.
    unsafe { orig(out, fut, cx) }
}

/// `poll(fut, cx) -> Poll<()>`.
///
/// # Safety
/// Same contract as [`poll_sret`].
unsafe fn poll_unit(upload: &Upload, blocking: bool, fut: *const u8, cx: *mut c_void) -> u8 {
    let tramp = upload.orig.load(Ordering::Acquire);
    // SAFETY: Discord's `fut` argument (caller contract).
    if tramp == 0 || answers_poll(blocking, unsafe { state_of(upload, fut) }) {
        note_dropped(upload);
        return METRICS_READY;
    }
    // SAFETY: `tramp` is this `poll`'s trampoline (caller contract).
    let orig: UnitPoll = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's own arguments to the original `poll`.
    unsafe { orig(fut, cx) }
}

unsafe extern "C" fn detour_science(out: *mut i64, fut: *const u8, cx: *mut c_void) -> *mut i64 {
    let blocking = BLOCKING.load(Ordering::Relaxed);
    // SAFETY: Discord calls this detour with the arguments of the hooked `/science` `poll`.
    unsafe { poll_sret(&SCIENCE, SCIENCE_READY_OK, blocking, out, fut, cx) }
}

unsafe extern "C" fn detour_beaker(out: *mut i64, fut: *const u8, cx: *mut c_void) -> *mut i64 {
    let blocking = BLOCKING.load(Ordering::Relaxed);
    // SAFETY: Discord calls this detour with the arguments of the hooked `/beaker` `poll`.
    unsafe { poll_sret(&BEAKER, BEAKER_READY_OK, blocking, out, fut, cx) }
}

unsafe extern "C" fn detour_metrics(fut: *const u8, cx: *mut c_void) -> u8 {
    let blocking = BLOCKING.load(Ordering::Relaxed);
    // SAFETY: Discord calls this detour with the arguments of the hooked `/metrics/v2` `poll`.
    unsafe { poll_unit(&METRICS, blocking, fut, cx) }
}

/// Discord's own switch; `0` keeps its crash reporter and crash uploads off.
const CRASH_REPORTS_ENV: &str = "DISCORD_DESKTOP_CRASH_REPORTS";
/// Set next to `DISCORD_DESKTOP_CRASH_REPORTS=0` so that a Discord started from this process
/// (which inherits the environment) can tell Phencord's value from the user's.
const CRASH_REPORTS_MARKER_ENV: &str = "PHENCORD_CRASH_REPORTS_OFF";

static CRASH_ENV_APPLIED: AtomicBool = AtomicBool::new(false);
/// Last choice `NoTrack` asked for: `0` none yet, `1` allow, `2` block.
static CRASH_BLOCK_ASKED: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CrashEnv {
    /// Set `DISCORD_DESKTOP_CRASH_REPORTS=0` and the marker.
    TurnOff,
    /// Remove an inherited value that Phencord set.
    Restore,
    Keep,
}

fn crash_env_action(block: bool, marked: bool) -> CrashEnv {
    match (block, marked) {
        (true, _) => CrashEnv::TurnOff,
        (false, true) => CrashEnv::Restore,
        (false, false) => CrashEnv::Keep,
    }
}

/// Variables to set (`Some`) or remove (`None`) for `action`.
fn crash_env_changes(action: CrashEnv) -> &'static [(&'static str, Option<&'static str>)] {
    match action {
        CrashEnv::TurnOff => &[
            (CRASH_REPORTS_ENV, Some("0")),
            (CRASH_REPORTS_MARKER_ENV, Some("1")),
        ],
        CrashEnv::Restore => &[(CRASH_REPORTS_ENV, None), (CRASH_REPORTS_MARKER_ENV, None)],
        CrashEnv::Keep => &[],
    }
}

/// Applies the crash-report choice once per process, during boot. Discord reads the variable
/// while it starts, after Phencord's boot (library constructor on macOS and Linux, loader APC
/// before the entry point on Windows), when no Discord thread reads the environment yet.
pub fn apply_crash_reports_at_boot(block: bool) {
    CRASH_BLOCK_ASKED.store(1 + u8::from(block), Ordering::Release);
    if CRASH_ENV_APPLIED.swap(true, Ordering::AcqRel) {
        return;
    }
    let marked = std::env::var_os(CRASH_REPORTS_MARKER_ENV).is_some();
    let action = crash_env_action(block, marked);
    log::info!("no_track: crash reports env {action:?} (block={block})");
    if cfg!(test) {
        return;
    }
    for &(key, value) in crash_env_changes(action) {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

/// The crash-report choice `NoTrack` asked for last, if any.
#[cfg(test)]
pub fn crash_reports_block_asked() -> Option<bool> {
    match CRASH_BLOCK_ASKED.load(Ordering::Acquire) {
        0 => None,
        asked => Some(asked == 2),
    }
}

#[cfg(test)]
pub fn reset_crash_block_asked_for_tests() {
    CRASH_BLOCK_ASKED.store(0, Ordering::Release);
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod tests;
