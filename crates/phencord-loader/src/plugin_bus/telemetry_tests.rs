use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// Stand-in for Discord's `poll`: counts calls and reports `Pending`.
unsafe extern "C" fn pending_sret(out: *mut i64, _fut: *const u8, _cx: *mut c_void) -> *mut i64 {
    SRET_CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: the tests pass a writable `out` buffer.
    unsafe { out.write(-2) };
    out
}

/// Discord's `poll` in the test where it must not run at all.
unsafe extern "C" fn unexpected_sret(out: *mut i64, _fut: *const u8, _cx: *mut c_void) -> *mut i64 {
    UNEXPECTED_CALLS.fetch_add(1, Ordering::SeqCst);
    // SAFETY: the tests pass a writable `out` buffer.
    unsafe { out.write(-2) };
    out
}

unsafe extern "C" fn pending_unit(_fut: *const u8, _cx: *mut c_void) -> u8 {
    UNIT_CALLS.fetch_add(1, Ordering::SeqCst);
    1
}

static SRET_CALLS: AtomicUsize = AtomicUsize::new(0);
static UNIT_CALLS: AtomicUsize = AtomicUsize::new(0);
static UNEXPECTED_CALLS: AtomicUsize = AtomicUsize::new(0);

/// A future of `0x600` non-zero bytes whose state byte at `offset` holds `state`.
fn future(offset: usize, state: u8) -> Vec<u8> {
    let mut fut = vec![0xaa; 0x600];
    fut[offset] = state;
    fut
}

fn hooked(upload: &'static Upload, tramp: usize, offset: usize) -> &'static Upload {
    upload.orig.store(tramp, Ordering::Release);
    upload.state_offset.store(offset, Ordering::Release);
    upload
}

fn poll_science(upload: &Upload, blocking: bool, fut: &[u8]) -> [i64; 4] {
    let mut out = [0x55; 4];
    // SAFETY: `out` and `fut` are valid buffers; `upload.orig` is a stand-in `poll`.
    let ret = unsafe {
        poll_sret(
            upload,
            SCIENCE_READY_OK,
            blocking,
            out.as_mut_ptr(),
            fut.as_ptr(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(ret, out.as_mut_ptr());
    out
}

#[test]
fn unstarted_upload_gets_its_success_value_without_discord() {
    static UPLOAD: Upload = Upload::new("science-test");
    let upload = hooked(&UPLOAD, unexpected_sret as *const () as usize, 0x538);

    let out = poll_science(upload, true, &future(0x538, 0));
    assert_eq!(
        out,
        [-1, -1, 0x55, 0x55],
        "`Ready(Ok(None))`, nothing else written"
    );
    assert_eq!(upload.dropped.load(Ordering::SeqCst), 1);

    // Beaker's `Ready(Ok(()))` is one word.
    static BEAKER_UPLOAD: Upload = Upload::new("beaker-test");
    let beaker = hooked(&BEAKER_UPLOAD, unexpected_sret as *const () as usize, 0x2a8);
    let mut out = [0x55i64; 2];
    let fut = future(0x2a8, 0);
    // SAFETY: valid buffers; `beaker.orig` is `unexpected_sret`.
    unsafe {
        poll_sret(
            beaker,
            BEAKER_READY_OK,
            true,
            out.as_mut_ptr(),
            fut.as_ptr(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(out, [-1, 0x55]);
    assert_eq!(
        UNEXPECTED_CALLS.load(Ordering::SeqCst),
        0,
        "Discord's poll must not run"
    );
}

#[test]
fn started_upload_or_blocking_off_goes_to_discord() {
    static UPLOAD: Upload = Upload::new("science-test-2");
    let upload = hooked(&UPLOAD, pending_sret as *const () as usize, 0x538);
    let calls = SRET_CALLS.load(Ordering::SeqCst);

    // Already started (state 3): Discord finishes it.
    let out = poll_science(upload, true, &future(0x538, 3));
    assert_eq!(out[0], -2);
    // Blocking off: every poll is Discord's.
    let out = poll_science(upload, false, &future(0x538, 0));
    assert_eq!(out[0], -2);

    assert!(SRET_CALLS.load(Ordering::SeqCst) >= calls + 2);
    assert_eq!(upload.dropped.load(Ordering::SeqCst), 0);
}

#[test]
fn metrics_upload_is_ready_without_discord() {
    static UPLOAD: Upload = Upload::new("metrics-test");
    let upload = hooked(&UPLOAD, pending_unit as *const () as usize, 0x380);
    let calls = UNIT_CALLS.load(Ordering::SeqCst);
    let poll = |blocking, state| {
        let fut = future(0x380, state);
        // SAFETY: `fut` is a valid buffer; `upload.orig` is `pending_unit`.
        unsafe { poll_unit(upload, blocking, fut.as_ptr(), std::ptr::null_mut()) }
    };

    assert_eq!(poll(true, 0), 0, "`Poll::Ready(())`");
    assert_eq!(UNIT_CALLS.load(Ordering::SeqCst), calls);
    assert_eq!(poll(true, 4), 1);
    assert_eq!(poll(false, 0), 1);
    assert_eq!(upload.dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn crash_reports_env_is_set_only_by_phencord_and_undone_by_it() {
    assert_eq!(crash_env_action(true, false), CrashEnv::TurnOff);
    assert_eq!(crash_env_action(true, true), CrashEnv::TurnOff);
    assert_eq!(crash_env_action(false, true), CrashEnv::Restore);
    // A value the user set without Phencord's marker stays.
    assert_eq!(crash_env_action(false, false), CrashEnv::Keep);

    assert_eq!(
        crash_env_changes(CrashEnv::TurnOff),
        &[
            ("DISCORD_DESKTOP_CRASH_REPORTS", Some("0")),
            ("PHENCORD_CRASH_REPORTS_OFF", Some("1")),
        ]
    );
    assert_eq!(
        crash_env_changes(CrashEnv::Restore),
        &[
            ("DISCORD_DESKTOP_CRASH_REPORTS", None),
            ("PHENCORD_CRASH_REPORTS_OFF", None),
        ]
    );
    assert!(crash_env_changes(CrashEnv::Keep).is_empty());
}

#[test]
fn blocking_without_located_uploads_is_reported_as_failed() {
    // `NoTrack` tests switch blocking too; they hold `THEME_TEST_LOCK`.
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Unit tests never record the scanner's targets, so there is nothing to attach.
    set_blocking(true);
    let status = health::snapshot().subsystems.get("no_track").cloned();
    set_blocking(false);
    assert_eq!(status.map(|s| s.state), Some(HookState::Failed));
}

#[test]
fn busy_telemetry_hook_retries_via_worker_and_disable_clears_pending() {
    use std::time::Duration;

    use phencord_hook::memory::TrampolinePage;
    use phencord_sigscan::locate_plugins::{PollSite, TelemetrySigs};
    use phencord_sigscan::PluginHookSigs;

    use crate::plugin_bus::install::tests::{BusyWorkers, RELOCATABLE_BUSY_STUB};
    use crate::plugin_bus::retry::wait_worker_idle;
    use crate::plugin_bus::{init_plugin_hooks, PLUGIN_HOOK_TARGETS};

    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert!(
        wait_worker_idle(Duration::from_secs(3)),
        "prior retry worker did not settle"
    );

    let science_page = TrampolinePage::from_code(&RELOCATABLE_BUSY_STUB).expect("alloc page");
    let beaker_page = TrampolinePage::from_code(&RELOCATABLE_BUSY_STUB).expect("alloc page");
    let metrics_page = TrampolinePage::from_code(&RELOCATABLE_BUSY_STUB).expect("alloc page");

    struct TelemetryResetGuard;
    impl Drop for TelemetryResetGuard {
        fn drop(&mut self) {
            set_blocking(false);
            *PLUGIN_HOOK_TARGETS
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
            let _ = wait_worker_idle(Duration::from_secs(3));
            SCIENCE.orig.store(0, Ordering::Release);
            BEAKER.orig.store(0, Ordering::Release);
            METRICS.orig.store(0, Ordering::Release);
            REPORTED_HEALTH.store(false, Ordering::Release);
        }
    }
    let _reset = TelemetryResetGuard;

    let sigs = PluginHookSigs {
        telemetry: TelemetrySigs {
            science: Some(PollSite {
                rva: science_page.as_ptr() as u64,
                state_offset: 0x10,
            }),
            beaker: Some(PollSite {
                rva: beaker_page.as_ptr() as u64,
                state_offset: 0x10,
            }),
            metrics: Some(PollSite {
                rva: metrics_page.as_ptr() as u64,
                state_offset: 0x10,
            }),
        },
        ..PluginHookSigs::default()
    };

    // SAFETY: Every `PollSite::rva` is a live `TrampolinePage` address with `base_live = 0`.
    unsafe { init_plugin_hooks(0, &sigs) };

    let metrics_busy = BusyWorkers::spawn(metrics_page.as_ptr() as usize, 6);
    set_blocking(true);

    assert_ne!(SCIENCE.orig.load(Ordering::Acquire), 0);
    assert_ne!(BEAKER.orig.load(Ordering::Acquire), 0);
    assert_eq!(METRICS.orig.load(Ordering::Acquire), 0);
    assert_eq!(
        health::snapshot().subsystems.get("no_track").map(|s| s.state),
        Some(HookState::Pending),
        "busy metrics hook must report Pending"
    );

    // Disabling blocking while Pending must immediately clear Pending instead of leaving it stuck.
    set_blocking(false);
    assert_eq!(
        health::snapshot().subsystems.get("no_track").map(|s| s.state),
        Some(HookState::Skipped),
        "disabling NoTrack while Pending must clear no_track health to Skipped"
    );

    // Re-enable while still busy, then uncontest metrics and verify the real retry worker attaches it.
    set_blocking(true);
    assert_eq!(
        health::snapshot().subsystems.get("no_track").map(|s| s.state),
        Some(HookState::Pending)
    );
    drop(metrics_busy);

    assert!(
        wait_worker_idle(Duration::from_secs(3)),
        "telemetry retry worker did not complete within 3s"
    );
    assert_ne!(
        METRICS.orig.load(Ordering::Acquire),
        0,
        "retry worker must attach metrics once uncontested"
    );
    assert_eq!(
        health::snapshot().subsystems.get("no_track").map(|s| s.state),
        Some(HookState::Active),
        "no_track health must become Active after retry succeeds"
    );
}
