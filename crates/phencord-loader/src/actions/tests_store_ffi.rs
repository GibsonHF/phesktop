//! Fake-FFI unit tests exercising the real unsafe boundaries of store, REST, and files actions:
//! `StoreReadGuard` acquire/drop (normal + panic unwind), `RestFuture` poll/drop cleanup & error
//! decoding & `> 16 MiB` response rejection, `store_read` pointer/bounds guards, and
//! `save_to_downloads` Ok deallocation / Err non-deallocation.

use std::alloc::{alloc, dealloc, Layout};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use phencord_sigscan::ActionSigs;

use crate::plugins::api::actions::{RestError, RestResponse};

use super::app;
use super::rest::{
    build_rest_future_for_tests, drop_rest_future_for_tests, poll_rest_future_for_tests,
    register_rest_slot_for_tests, rest_slot_count_for_tests, RestAbi, MAX_RESPONSE_BODY_BYTES,
};
use super::store::{read_lock_arg, StoreReadGuard};
use super::store_addrs::{set_store_addrs_for_tests, ResolvedStoreActions};
use super::tests::{full_fake_addrs, set_forced_platform};
use super::tests_store::StoreActionsTestGuard;
use super::files;

#[repr(C)]
#[derive(Clone, Copy)]
struct Sret24([usize; 3]);

#[repr(C)]
#[derive(Clone, Copy)]
struct Sret32([usize; 4]);

#[repr(C)]
#[derive(Clone, Copy)]
struct Sret136([u64; 17]);

static LOCK_CALLS: AtomicUsize = AtomicUsize::new(0);
static UNLOCK_CALLS: AtomicUsize = AtomicUsize::new(0);
static LAST_UNLOCK_WORD0: AtomicUsize = AtomicUsize::new(0);

extern "C" fn fake_read_lock(lock_ptr: usize, loc: usize) -> Sret32 {
    LOCK_CALLS.fetch_add(1, Ordering::SeqCst);
    Sret32([lock_ptr, loc, 0x1111, 0x2222])
}

extern "C" fn fake_read_unlock(raw: *mut u8) {
    // SAFETY: `StoreReadGuard::drop` passes its initialized `OutBuf<0x30>` buffer.
    let w0 = unsafe { *(raw as *const usize) };
    LAST_UNLOCK_WORD0.store(w0, Ordering::SeqCst);
    UNLOCK_CALLS.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn store_read_guard_acquires_and_unlocks_on_normal_exit_and_panic_unwind() {
    let _g = StoreActionsTestGuard::new();
    LOCK_CALLS.store(0, Ordering::SeqCst);
    UNLOCK_CALLS.store(0, Ordering::SeqCst);
    LAST_UNLOCK_WORD0.store(0, Ordering::SeqCst);

    let lock_fn = fake_read_lock as *const () as usize;
    let unlock_fn = fake_read_unlock as *const () as usize;

    {
        // SAFETY: `fake_read_lock` and `fake_read_unlock` match the `CacheLock::read` / drop ABI.
        let guard = unsafe { StoreReadGuard::acquire(0xaa00, 0xbb00, lock_fn, unlock_fn) }
            .expect("canary intact");
        assert_eq!(LOCK_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(UNLOCK_CALLS.load(Ordering::SeqCst), 0);
        drop(guard);
    }
    assert_eq!(UNLOCK_CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(LAST_UNLOCK_WORD0.load(Ordering::SeqCst), 0xaa00);

    let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: test-only fake read guard acquired inside unwind boundary.
        let _guard = unsafe { StoreReadGuard::acquire(0xcc00, 0xdd00, lock_fn, unlock_fn) }
            .expect("canary intact");
        panic!("boom while holding read guard");
    }));
    assert!(panicked.is_err());
    assert_eq!(LOCK_CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(UNLOCK_CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(LAST_UNLOCK_WORD0.load(Ordering::SeqCst), 0xcc00);
}

#[test]
fn read_lock_arg_passes_client_slot_only_when_lock_takes_client() {
    assert_eq!(read_lock_arg(true, 0x20, 0x10), 0x20);
    assert_eq!(read_lock_arg(false, 0x20, 0x10), 0x10);
}

#[test]
fn guard_unlock_receives_client_slot_when_lock_takes_client() {
    let _g = StoreActionsTestGuard::new();
    UNLOCK_CALLS.store(0, Ordering::SeqCst);
    LAST_UNLOCK_WORD0.store(0, Ordering::SeqCst);

    let lock_fn = fake_read_lock as *const () as usize;
    let unlock_fn = fake_read_unlock as *const () as usize;
    let client_slot = 0x7700;

    let lock_arg = read_lock_arg(true, client_slot, 0x1100);
    // SAFETY: `fake_read_lock` and `fake_read_unlock` match the `CacheLock::read` / drop ABI.
    let guard = unsafe { StoreReadGuard::acquire(lock_arg, 0xbb00, lock_fn, unlock_fn) }
        .expect("canary intact");
    drop(guard);
    assert_eq!(LAST_UNLOCK_WORD0.load(Ordering::SeqCst), client_slot);
}

#[test]
fn resolved_store_actions_carry_read_lock_takes_client_flag() {
    let mut sigs = ActionSigs::default();
    assert!(!ResolvedStoreActions::from_sigs(0, &sigs).read_lock_takes_client);
    sigs.store.read_lock_takes_client = true;
    assert!(ResolvedStoreActions::from_sigs(0x1000, &sigs).read_lock_takes_client);
}

// ============================================================================
// RestFuture poll/drop & >16 MiB response FFI tests
// ============================================================================

#[repr(C)]
struct FakeInnerVtable {
    drop_fn: extern "C" fn(*mut u8),
    size: usize,
    align: usize,
    poll_fn: extern "C" fn(usize, usize) -> Sret136,
}

static REST_DROPS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static NEXT_POLL_PLAN: Mutex<Vec<Sret136>> = Mutex::new(Vec::new());

fn clear_rest_ffi_state() {
    REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    NEXT_POLL_PLAN.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

fn take_rest_drops() -> Vec<&'static str> {
    std::mem::take(&mut *REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner))
}

extern "C" fn fake_noop_drop(_: *mut u8) {}
extern "C" fn fake_opts_drop(_: *mut u8) {
    REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner).push("opts");
}
extern "C" fn fake_box_drop(_: *mut u8) {
    REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner).push("box");
}
extern "C" fn fake_resp_drop(_: *mut u8) {
    REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner).push("resp");
}
extern "C" fn fake_json_drop(_: *mut u8) {
    REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner).push("json");
}
extern "C" fn fake_err_drop(_: *mut u8) {
    REST_DROPS.lock().unwrap_or_else(PoisonError::into_inner).push("err");
}

extern "C" fn fake_inner_poll(_data: usize, _cx: usize) -> Sret136 {
    NEXT_POLL_PLAN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(0)
}

static FAKE_INNER_VTABLE: FakeInnerVtable = FakeInnerVtable {
    drop_fn: fake_noop_drop,
    size: 8,
    align: 8,
    poll_fn: fake_inner_poll,
};

fn fake_request(_http: usize, _m: usize, _p: usize, _pl: usize, _b: usize, _o: usize) -> (usize, usize) {
    (0x1234, (&raw const FAKE_INNER_VTABLE) as usize)
}

fn fake_rest_abi() -> RestAbi {
    RestAbi {
        request: fake_request as *const () as usize,
        options_drop: fake_opts_drop as *const () as usize,
        boxed_future_drop: fake_box_drop as *const () as usize,
        response_drop: fake_resp_drop as *const () as usize,
        json_value_drop: fake_json_drop as *const () as usize,
        http_error_drop: fake_err_drop as *const () as usize,
    }
}

#[test]
fn rest_future_poll_and_drop_decode_responses_errors_oversized_body_and_cleanup_once() {
    let g = StoreActionsTestGuard::new();
    clear_rest_ffi_state();

    // 1. Pending -> Ready(Ok(200, "{\"ok\":true}")), then second drop is a safe no-op.
    let body_bytes = b"{\"ok\":true}";
    let mut pending = [0u64; 17];
    pending[0] = u64::MAX - 1;
    let mut ok_out = [0u64; 17];
    ok_out[12] = 200;
    ok_out[14] = body_bytes.as_ptr() as u64;
    ok_out[15] = body_bytes.len() as u64;
    NEXT_POLL_PLAN.lock().unwrap().extend([Sret136(pending), Sret136(ok_out)]);

    let got = Arc::new(Mutex::new(None::<Result<RestResponse, RestError>>));
    let got_c = Arc::clone(&got);
    let slot = register_rest_slot_for_tests(None, Box::new(move |r| {
        *got_c.lock().unwrap() = Some(r);
    }));
    let mut fut = build_rest_future_for_tests(fake_rest_abi(), slot, "/auth/sessions", true);
    // SAFETY: `fut` is an initialized test `RestFuture` backed by valid fake ABI fns.
    unsafe {
        assert_eq!(poll_rest_future_for_tests(fut.as_mut(), 0), 1);
        assert_eq!(poll_rest_future_for_tests(fut.as_mut(), 0), 0);
        drop_rest_future_for_tests(fut.as_mut());
    }
    g.drain();
    assert_eq!(
        *got.lock().unwrap(),
        Some(Ok(RestResponse {
            status: 200,
            body: body_bytes.to_vec(),
        }))
    );
    assert_eq!(rest_slot_count_for_tests(), 0);
    assert_eq!(take_rest_drops(), vec!["box", "opts", "json", "resp"]);

    // 2. Ready(Err(Api 50013 / 403)) decodes HttpError and drops it via `http_error_drop`.
    let msg = b"Missing Permissions";
    let mut err_out = [0u64; 17];
    err_out[0] = u64::MAX;
    err_out[1] = 1; // Api
    err_out[2] = 50013;
    err_out[4] = msg.as_ptr() as u64;
    err_out[5] = msg.len() as u64;
    err_out[15] = 403;
    NEXT_POLL_PLAN.lock().unwrap().push(Sret136(err_out));

    let got_err = Arc::new(Mutex::new(None::<Result<RestResponse, RestError>>));
    let got_err_c = Arc::clone(&got_err);
    let slot2 = register_rest_slot_for_tests(None, Box::new(move |r| {
        *got_err_c.lock().unwrap() = Some(r);
    }));
    let mut fut2 = build_rest_future_for_tests(fake_rest_abi(), slot2, "/auth/sessions", false);
    // SAFETY: `fut2` is an initialized test `RestFuture`.
    unsafe {
        assert_eq!(poll_rest_future_for_tests(fut2.as_mut(), 0), 0);
        drop_rest_future_for_tests(fut2.as_mut());
    }
    g.drain();
    assert_eq!(
        *got_err.lock().unwrap(),
        Some(Err(RestError::Api {
            code: 50013,
            message: "Missing Permissions".to_owned(),
            status: 403,
        }))
    );
    assert_eq!(take_rest_drops(), vec!["box", "opts", "err"]);

    // 3. Ready(Ok) with response body > 16 MiB returns Err(RestError::Transport) and still drops Response.
    let mut big_out = [0u64; 17];
    big_out[12] = 200;
    big_out[14] = body_bytes.as_ptr() as u64;
    big_out[15] = (MAX_RESPONSE_BODY_BYTES + 1) as u64;
    NEXT_POLL_PLAN.lock().unwrap().push(Sret136(big_out));

    let got_big = Arc::new(Mutex::new(None::<Result<RestResponse, RestError>>));
    let got_big_c = Arc::clone(&got_big);
    let slot3 = register_rest_slot_for_tests(None, Box::new(move |r| {
        *got_big_c.lock().unwrap() = Some(r);
    }));
    let mut fut3 = build_rest_future_for_tests(fake_rest_abi(), slot3, "/auth/sessions", false);
    // SAFETY: `fut3` is an initialized test `RestFuture`.
    unsafe {
        assert_eq!(poll_rest_future_for_tests(fut3.as_mut(), 0), 0);
    }
    g.drain();
    assert_eq!(*got_big.lock().unwrap(), Some(Err(RestError::Transport)));
    assert_eq!(rest_slot_count_for_tests(), 0);
    assert_eq!(take_rest_drops(), vec!["box", "opts", "resp"]);

    // 4. Dropping an unfinished (Pending) RestFuture cleans up resources once and delivers Transport.
    NEXT_POLL_PLAN.lock().unwrap().push(Sret136(pending));
    let got_drop = Arc::new(Mutex::new(None::<Result<RestResponse, RestError>>));
    let got_drop_c = Arc::clone(&got_drop);
    let slot4 = register_rest_slot_for_tests(None, Box::new(move |r| {
        *got_drop_c.lock().unwrap() = Some(r);
    }));
    let mut fut4 = build_rest_future_for_tests(fake_rest_abi(), slot4, "/auth/sessions", true);
    // SAFETY: `fut4` is an initialized test `RestFuture`.
    unsafe {
        assert_eq!(poll_rest_future_for_tests(fut4.as_mut(), 0), 1);
        drop_rest_future_for_tests(fut4.as_mut());
    }
    g.drain();
    assert_eq!(*got_drop.lock().unwrap(), Some(Err(RestError::Transport)));
    assert_eq!(rest_slot_count_for_tests(), 0);
    assert_eq!(take_rest_drops(), vec!["box", "opts", "json"]);
}

// ============================================================================
// store_read pointer & bounds guards (M15)
// ============================================================================

#[test]
fn store_read_string_and_raw_table_helpers_enforce_bounds_and_min_ptr() {
    use super::store_mem::{arc_str_parts, plain_string_parts, scan_raw_table};

    let mut arc_buf = [0u8; 0x30];
    arc_buf[0x10..0x15].copy_from_slice(b"hello");
    let base = arc_buf.as_ptr() as usize;
    assert_eq!(arc_str_parts(base, 5).as_deref(), Some("hello"));
    assert_eq!(arc_str_parts(base, 0).as_deref(), Some(""));
    assert_eq!(arc_str_parts(0, 5), None);
    assert_eq!(arc_str_parts(0x100, 5), None);
    assert_eq!(arc_str_parts(base, 4097), None);

    let text = b"world";
    let ptr = text.as_ptr() as usize;
    assert_eq!(plain_string_parts(16, ptr, 5).as_deref(), Some("world"));
    assert_eq!(plain_string_parts(usize::MAX, 0, 0), None);
    assert_eq!(plain_string_parts(16, 0, 5), None);
    assert_eq!(plain_string_parts(16, 0x42, 5), None);
    assert_eq!(plain_string_parts(3, ptr, 5), None);
    assert_eq!(plain_string_parts(8192, ptr, 4097), None);
    assert_eq!(plain_string_parts(0, 1, 0).as_deref(), Some(""));

    let ctrl_buf = [0u8; 16];
    let bad_mask: [usize; 4] = [ctrl_buf.as_ptr() as usize, 5, 0, 1];
    let huge_mask: [usize; 4] = [ctrl_buf.as_ptr() as usize, (1 << 19) - 1, 0, 1];
    let zero_items: [usize; 4] = [ctrl_buf.as_ptr() as usize, 7, 0, 0];
    let mut visited = 0usize;
    scan_raw_table(0x10, 16, |_| visited += 1);
    scan_raw_table(bad_mask.as_ptr() as usize, 0, |_| visited += 1);
    scan_raw_table(bad_mask.as_ptr() as usize, 16, |_| visited += 1);
    scan_raw_table(huge_mask.as_ptr() as usize, 16, |_| visited += 1);
    scan_raw_table(zero_items.as_ptr() as usize, 16, |_| visited += 1);
    assert_eq!(visited, 0);
}

// ============================================================================
// save_to_downloads Ok dealloc & Err non-dealloc FFI test
// ============================================================================

static SAVE_DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static SAVE_RETURN_ERR: AtomicUsize = AtomicUsize::new(0);

extern "C" fn fake_save_dealloc(ptr: *mut u8, size: usize, align: usize) {
    SAVE_DEALLOC_COUNT.fetch_add(1, Ordering::SeqCst);
    // SAFETY: matches allocation made in `fake_save_to_downloads`.
    unsafe { dealloc(ptr, Layout::from_size_align(size, align).unwrap()) };
}

extern "C" fn fake_save_to_downloads(
    _name_ptr: usize,
    _name_len: usize,
    _data_ptr: usize,
    _data_len: usize,
) -> Sret24 {
    if SAVE_RETURN_ERR.load(Ordering::SeqCst) != 0 {
        // Simulated `Err(std::io::Error::from_raw_os_error(13))` (tagged Repr, tag=0).
        return Sret24([usize::MAX, 13usize << 32, 0]);
    }
    let path = b"/tmp/Downloads/out.bin";
    // SAFETY: non-zero layout freed by `fake_save_dealloc`.
    let raw = unsafe { alloc(Layout::from_size_align(path.len(), 1).unwrap()) };
    // SAFETY: `raw` has `path.len()` writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(path.as_ptr(), raw, path.len()) };
    Sret24([path.len(), raw as usize, path.len()])
}

#[test]
fn save_to_downloads_ffi_frees_ok_path_via_discord_dealloc_and_skips_err_repr() {
    let _g = StoreActionsTestGuard::new();
    SAVE_DEALLOC_COUNT.store(0, Ordering::SeqCst);
    set_forced_platform(Some(true));

    let mut core = full_fake_addrs();
    core.dealloc = Some(fake_save_dealloc as *const () as usize);
    app::set_addrs_for_tests(Some(core));

    let st = ResolvedStoreActions {
        save_to_downloads: Some(fake_save_to_downloads as *const () as usize),
        ..Default::default()
    };
    set_store_addrs_for_tests(Some(st));

    SAVE_RETURN_ERR.store(0, Ordering::SeqCst);
    let ok = files::save_to_downloads("out.bin", b"abc");
    assert_eq!(ok, Some(PathBuf::from("/tmp/Downloads/out.bin")));
    assert_eq!(SAVE_DEALLOC_COUNT.load(Ordering::SeqCst), 1);

    SAVE_RETURN_ERR.store(1, Ordering::SeqCst);
    let err = files::save_to_downloads("out.bin", b"abc");
    assert_eq!(err, None);
    assert_eq!(SAVE_DEALLOC_COUNT.load(Ordering::SeqCst), 1, "must never call discord_dealloc on Err repr");
}
