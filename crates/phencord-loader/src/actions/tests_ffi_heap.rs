//! Real GPUI update-wrapper, Rust-ABI call helper, out-buffer canary, `WeakEntity` release,
//! Discord heap layout (`SharedString` 23/24/25 boundary, `RcBox<u64>`, `DiscordString`),
//! `App` weak-self sanity gate, UI-thread guard, and focused-window / `in_window` FFI tests.

use std::alloc::{alloc, dealloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::gpui::SharedString;
use crate::plugins::api::actions::ToastKind;

use super::abi::{self, OutBuf};
use super::app::{self, ResolvedActions, APP_RC_BOX_BACK_OFF};
use super::tests::{
    full_fake_addrs, reset_hooks_to_real, set_forced_platform, EnvGuard, ACTIONS_TEST_LOCK,
};
use super::{jobs, workspace};

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ALLOCS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());
static DEALLOCS: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());

fn log_event(s: String) {
    LOG.lock().unwrap_or_else(PoisonError::into_inner).push(s);
}

fn take_log() -> Vec<String> {
    std::mem::take(&mut *LOG.lock().unwrap_or_else(PoisonError::into_inner))
}

fn clear_alloc_logs() {
    ALLOCS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    DEALLOCS.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// Rust-ABI fake of `AppCell::borrow_mut(cell, &Location) -> (App, &flag)`.
fn fake_borrow(cell: usize, loc: usize) -> (usize, usize) {
    let flag = (cell + 0x68) as *mut i64;
    // SAFETY: points inside `with_fake_app`'s allocated test buffer.
    unsafe {
        assert_eq!(*flag, 0, "borrow_mut called while flag != 0");
        *flag = -1;
    }
    log_event(format!("borrow loc={loc:#x}"));
    (cell + 0x70, cell + 0x68)
}

extern "C" fn fake_finish(app: usize) {
    // SAFETY: points inside `with_fake_app`'s allocated test buffer.
    unsafe {
        let p = (app + 0x5e8) as *mut u64;
        log_event(format!("finish pending={} flag={}", *p, *((app - 8) as *const i64)));
        *p -= 1;
    }
}

extern "C" fn fake_guard_drop(g: *const [usize; 2]) {
    // SAFETY: points to the `[borrowed_app, flag_ptr]` guard on `with_app_update`'s stack.
    unsafe {
        let flag = (*g)[1] as *mut i64;
        log_event(format!("guard_drop app_ok={} flag={}", (*g)[0] != 0, *flag));
        *flag += 1;
    }
}

extern "C" fn fake_alloc(size: usize, align: usize) -> *mut u8 {
    // SAFETY: test allocator forwarding valid layouts to Rust's global allocator.
    let p = unsafe { alloc(Layout::from_size_align(size, align).unwrap()) };
    ALLOCS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((p as usize, size, align));
    p
}

extern "C" fn fake_dealloc(ptr: *mut u8, size: usize, align: usize) {
    DEALLOCS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((ptr as usize, size, align));
    // SAFETY: caller passes a pointer and layout returned by `fake_alloc`.
    unsafe { dealloc(ptr, Layout::from_size_align(size, align).unwrap()) };
}

pub(super) fn wrapper_addrs() -> ResolvedActions {
    let mut a = full_fake_addrs();
    a.app_borrow_mut = Some(fake_borrow as *const () as usize);
    a.app_finish_update = Some(fake_finish as *const () as usize);
    a.app_guard_drop = Some(fake_guard_drop as *const () as usize);
    a.pending_updates_off = Some(0x5e8);
    a.app_weak_self_off = Some(0x300);
    a.location = Some(0xdead_0000);
    a.alloc = Some(fake_alloc as *const () as usize);
    a.dealloc = Some(fake_dealloc as *const () as usize);
    a
}

/// Allocates a fake `RcBox<AppCell>` buffer where `rc_box = app - 0x80`, `cell = app - 0x70`,
/// `flag = app - 8`, and `[app + 0x300] = rc_box` (passing the real App weak-self sanity gate).
pub(super) fn with_fake_app<R>(valid_weak_self: bool, f: impl FnOnce(usize) -> R) -> R {
    let mut mem = vec![0u64; 0x900 / 8];
    let rc_box = mem.as_mut_ptr() as usize;
    let app = rc_box + APP_RC_BOX_BACK_OFF;
    // SAFETY: `mem` has 0x900 bytes, so `app + 0x300` is in bounds and 8-byte aligned.
    unsafe {
        *((app + 0x300) as *mut usize) = if valid_weak_self { rc_box } else { 0xbad0_0bad };
    }
    app::set_app_ptr_for_tests(app);
    let r = f(app);
    app::reset_runtime_for_tests();
    drop(mem);
    r
}

#[test]
fn probe_real_update_wrapper_sequence() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    app::reset_runtime_for_tests();
    reset_hooks_to_real();
    set_forced_platform(Some(true));
    app::set_addrs_for_tests(Some(wrapper_addrs()));
    take_log();

    with_fake_app(true, |app_ptr| {
        let r = app::with_app_update(|app, _a| {
            // SAFETY: inside fake App buffer.
            unsafe {
                log_event(format!(
                    "body flag={} pending={}",
                    *((app - 8) as *const i64),
                    *((app + 0x5e8) as *const u64)
                ));
            }
            42
        });
        assert_eq!(r, Some(42));
        assert_eq!(app::app_sanity_state_for_tests(), 1);
        // SAFETY: inside fake App buffer.
        unsafe {
            assert_eq!(*((app_ptr - 8) as *const i64), 0, "flag released");
            assert_eq!(*((app_ptr + 0x5e8) as *const u64), 0, "pending back to 0");
        }
    });
    assert_eq!(
        take_log(),
        vec![
            "borrow loc=0xdead0000".to_owned(),
            "body flag=-1 pending=1".to_owned(),
            "finish pending=1 flag=-1".to_owned(),
            "guard_drop app_ok=true flag=-1".to_owned(),
        ]
    );
    reset_hooks_to_real();
}

#[test]
fn probe_update_wrapper_panic_still_finishes_and_releases() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    app::reset_runtime_for_tests();
    reset_hooks_to_real();
    set_forced_platform(Some(true));
    app::set_addrs_for_tests(Some(wrapper_addrs()));
    take_log();

    with_fake_app(true, |app_ptr| {
        let r: Option<u32> = app::with_app_update(|_app, _a| panic!("boom inside wrapper"));
        assert_eq!(r, None);
        // SAFETY: inside fake App buffer.
        unsafe {
            assert_eq!(*((app_ptr - 8) as *const i64), 0, "flag released after panic");
            assert_eq!(*((app_ptr + 0x5e8) as *const u64), 0, "pending back to 0 after panic");
        }
        assert_eq!(app::with_app_update(|_app, _a| 7), Some(7));
    });
    let l = take_log();
    assert_eq!(l.len(), 6, "{l:?}");
    assert_eq!(l[1], "finish pending=1 flag=-1");
    assert_eq!(l[2], "guard_drop app_ok=true flag=-1");
    reset_hooks_to_real();
}

#[test]
fn probe_app_pointer_sanity_gate_rejects_bad_weak_self_and_disables_actions() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    app::reset_runtime_for_tests();
    reset_hooks_to_real();
    set_forced_platform(Some(true));
    app::set_addrs_for_tests(Some(wrapper_addrs()));
    take_log();

    with_fake_app(false, |_app_ptr| {
        assert_eq!(app::with_app_update(|_app, _a| 123), None);
        assert_eq!(app::app_sanity_state_for_tests(), 2, "failed sanity must latch disabled");
        assert!(take_log().is_empty(), "borrow_mut must never run on failed sanity gate");
        assert!(!super::toast("blocked", ToastKind::Plain));
        assert!(!super::open_url("https://example.com"));
    });
    reset_hooks_to_real();
}

#[test]
fn probe_with_app_update_rejects_wrong_thread() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    app::reset_runtime_for_tests();
    reset_hooks_to_real();
    set_forced_platform(Some(true));
    app::set_addrs_for_tests(Some(wrapper_addrs()));
    take_log();

    with_fake_app(true, |_app_ptr| {
        let ran = Arc::new(AtomicBool::new(false));
        let r2 = ran.clone();
        let res = thread::spawn(move || {
            app::with_app_update(|_app, _a| {
                r2.store(true, Ordering::SeqCst);
                99
            })
        })
        .join()
        .unwrap();
        assert_eq!(res, None, "with_app_update must fail closed off UI thread");
        assert!(!ran.load(Ordering::SeqCst));
        assert!(take_log().is_empty());

        // Explicitly unset UI thread -> must also fail closed.
        app::set_ui_thread_for_tests(None);
        assert_eq!(app::with_app_update(|_app, _a| 1), None);
    });
    reset_hooks_to_real();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
struct Three([usize; 3]);

fn fake_sret1(a0: usize) -> Three {
    Three([a0, a0 + 1, a0 + 2])
}
fn fake_sret2(a0: usize, a1: usize) -> Three {
    Three([a0, a1, 7])
}
fn fake_pair1(a: usize) -> (usize, usize) {
    (a + 1, a * 2)
}
fn fake_pair2(a: usize, b: usize) -> (usize, usize) {
    (b, a)
}
fn fake_pair3(a: usize, b: usize, c: usize) -> (usize, usize) {
    (a + b, c)
}

#[test]
fn probe_abi_call_helpers_and_out_buf_canary() {
    let mut out = OutBuf::<0x30>::new();
    // SAFETY: Rust-ABI fakes matching the exact call_sret_* / call_ret2_* shapes.
    unsafe {
        abi::call_sret_1(fake_sret1 as *const () as usize, out.as_mut_ptr(), 100);
        assert!(out.check_canary("sret1"));
        assert_eq!(*(out.as_ptr().cast::<[usize; 3]>()), [100, 101, 102]);

        abi::call_sret_2(fake_sret2 as *const () as usize, out.as_mut_ptr(), 5, 9);
        assert!(out.check_canary("sret2"));
        assert_eq!(*(out.as_ptr().cast::<[usize; 3]>()), [5, 9, 7]);

        assert_eq!(abi::call_ret2_1(fake_pair1 as *const () as usize, 10), (11, 20));
        assert_eq!(abi::call_ret2_2(fake_pair2 as *const () as usize, 3, 4), (4, 3));
        assert_eq!(abi::call_ret2_3(fake_pair3 as *const () as usize, 1, 2, 3), (3, 3));
    }
    out.corrupt_canary_for_test();
    assert!(!out.check_canary("corrupted"));
}

#[test]
fn probe_weak_entity_release_decrements_weak_count() {
    let counts = [AtomicUsize::new(1), AtomicUsize::new(3)];
    let ptr = counts.as_ptr() as usize;
    // SAFETY: `counts` has layout `[strong, weak]` with `weak >= 2`.
    unsafe {
        workspace::release_weak_entity_ref(0);
        workspace::release_weak_entity_ref(usize::MAX);
        workspace::release_weak_entity_ref(ptr);
    }
    assert_eq!(counts[0].load(Ordering::Acquire), 1);
    assert_eq!(counts[1].load(Ordering::Acquire), 2);
}

static LAST_TOAST_ARC_PTR: AtomicUsize = AtomicUsize::new(0);
static LAST_TOAST_KIND: AtomicUsize = AtomicUsize::new(0);

extern "C" fn fake_try_global_accounts(_app: usize) -> usize {
    0x1234_0000
}
extern "C" fn fake_first_account(_accts: usize) -> usize {
    0x5678_0000
}
fn fake_account_key(shared: usize) -> (usize, usize) {
    (shared, 0x99)
}
extern "C" fn fake_show_toast(
    _k0: usize,
    _k1: usize,
    _app: usize,
    ss: *const SharedString,
    kind: u8,
) {
    // SAFETY: `ss` is a valid `SharedString` passed by `notice::toast`.
    let raw: [usize; 3] = unsafe { std::mem::transmute(*ss) };
    LAST_TOAST_ARC_PTR.store(raw[1], Ordering::Release);
    LAST_TOAST_KIND.store(kind as usize, Ordering::Release);
}

#[test]
fn probe_discord_heap_layouts_and_23_24_shared_string_boundary() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut a = wrapper_addrs();
    a.try_global_accounts = Some(fake_try_global_accounts as *const () as usize);
    a.first_account = Some(fake_first_account as *const () as usize);
    a.account_key = Some(fake_account_key as *const () as usize);
    a.toast = Some(fake_show_toast as *const () as usize);
    clear_alloc_logs();

    // SAFETY: backed by `fake_alloc` and `fake_dealloc` above.
    unsafe {
        // Exactly 23 bytes -> inline SharedString, ZERO heap allocations.
        let s23 = "12345678901234567890123";
        assert_eq!(s23.len(), 23);
        let ss23 = app::discord_shared_string(&a, s23).unwrap();
        assert_eq!(ss23.tag(), 23);
        assert!(ALLOCS.lock().unwrap().is_empty(), "23 bytes must stay inline");

        // Exactly 24 bytes -> Arc<str>, strong=1, weak=1, alloc size (16+24).next_multiple_of(8)=40.
        let s24 = "123456789012345678901234";
        assert_eq!(s24.len(), 24);
        let ss24 = app::discord_shared_string(&a, s24).unwrap();
        let raw24: [usize; 3] = std::mem::transmute(ss24);
        assert_eq!(raw24[0] & 0xff, 0x19, "24 bytes must use Arc tag");
        assert_eq!(raw24[2], 24);
        let (ap24, sz24, al24) = ALLOCS.lock().unwrap()[0];
        assert_eq!((ap24, sz24, al24), (raw24[1], 40, 8));
        assert_eq!((*(ap24 as *const usize), *((ap24 + 8) as *const usize)), (1, 1));
        assert_eq!(std::slice::from_raw_parts((ap24 + 16) as *const u8, 24), s24.as_bytes());
        app::discord_dealloc(&a, ap24 as *mut u8, sz24, al24);

        // 25 bytes -> rounded up to 48 bytes (8-byte alignment, not 41).
        let s25 = "1234567890123456789012345";
        let ss25 = app::discord_shared_string(&a, s25).unwrap();
        let raw25: [usize; 3] = std::mem::transmute(ss25);
        let (ap25, sz25, al25) = *ALLOCS.lock().unwrap().last().unwrap();
        assert_eq!((ap25, sz25, al25), (raw25[1], 48, 8));
        app::discord_dealloc(&a, ap25 as *mut u8, sz25, al25);

        // DiscordString alloc/dealloc balance via Discord's own allocator.
        let ds = app::discord_string_from_str(&a, "hello discord").unwrap();
        let (dp, dsz, dal) = *ALLOCS.lock().unwrap().last().unwrap();
        assert_eq!((dp, dsz, dal), (ds.ptr as usize, 13, 1));
        app::discord_dealloc(&a, ds.ptr, ds.cap, 1);
        assert_eq!(DEALLOCS.lock().unwrap().last().copied(), Some((dp, 13, 1)));

        // RcBox<u64> for confirm: 24 bytes, align 8, strong=1, weak=1, value=77.
        let rc = app::discord_rc_box_u64(&a, 77).unwrap();
        let w = rc as *const u64;
        assert_eq!((*w, *w.add(1), *w.add(2)), (1, 1, 77));
        let (rp, rsz, ral) = *ALLOCS.lock().unwrap().last().unwrap();
        assert_eq!((rp, rsz, ral), (rc as usize, 24, 8));
        app::discord_dealloc(&a, rc, rsz, ral);
    }

    // End-to-end real `toast` through `with_app_update`: allocates long text via `fake_alloc`.
    let _env = EnvGuard::full();
    reset_hooks_to_real();
    set_forced_platform(Some(true));
    app::set_addrs_for_tests(Some(a));
    clear_alloc_logs();
    with_fake_app(true, |_app| {
        assert!(super::toast("toast text longer than 23 bytes!", ToastKind::Success));
        jobs::on_ui_thread();
        let (ap, sz, al) = *ALLOCS.lock().unwrap().last().expect("toast must use Discord alloc");
        assert_eq!(LAST_TOAST_ARC_PTR.load(Ordering::Acquire), ap);
        assert_eq!(LAST_TOAST_KIND.load(Ordering::Acquire), 1);
        // SAFETY: freeing test allocation made by `fake_alloc`.
        unsafe { app::discord_dealloc(&a, ap as *mut u8, sz, al) };
    });
    reset_hooks_to_real();
}
