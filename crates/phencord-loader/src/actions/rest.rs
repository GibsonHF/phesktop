//! Authenticated Discord REST requests running on Discord's own HTTP client and tokio runtime,
//! delivering owned responses back on the UI thread with plugin ownership and canary guards.

use std::panic::{self, AssertUnwindSafe};

use crate::plugins::api::actions::{Method, RestError, RestResponse};

use super::abi::{self, OutBuf, OUT_BUF_CANARY};
use super::app::{self, ResolvedActions};
use super::jobs;
use super::rest_decode::{
    decode_http_error, deliver_rest_result, init_default_request_options, method_tag, read_u64_le,
    register_rest_slot, remove_rest_slot, validate_rest_path, RestSlotGuard,
};
use super::store::{self, SHARED_CLIENT_SLOT_OFF};
use super::store_addrs::ResolvedStoreActions;

pub(super) use super::rest_decode::drop_rest_slots_for_plugin;
#[cfg(test)]
pub(super) use super::rest_decode::{
    deliver_rest_result as deliver_rest_for_tests, register_rest_slot as register_rest_slot_for_tests,
    reset_rest_slots_for_tests, rest_slot_count_for_tests,
};

pub(super) const MAX_REST_REQUEST_BODY_BYTES: usize = 1024 * 1024;
pub(super) const MAX_RESPONSE_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_TEXT_BYTES: usize = 4096;
const POLL_PENDING_TAG: u64 = u64::MAX - 1;
const POLL_ERR_TAG: u64 = u64::MAX;

#[repr(C)]
struct RestVtable {
    drop_fn: unsafe extern "C" fn(*mut RestFuture),
    size: usize,
    align: usize,
    poll_fn: unsafe extern "C" fn(*mut RestFuture, usize) -> u8,
}

static REST_VTABLE: RestVtable = RestVtable {
    drop_fn: rest_future_drop,
    size: std::mem::size_of::<RestFuture>(),
    align: std::mem::align_of::<RestFuture>(),
    poll_fn: rest_future_poll,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct RestAbi {
    pub(super) request: usize,
    pub(super) options_drop: usize,
    pub(super) boxed_future_drop: usize,
    pub(super) response_drop: usize,
    pub(super) json_value_drop: usize,
    pub(super) http_error_drop: usize,
}

/// Heap-allocated future (via Discord's `__rust_alloc`) polled on Discord's tokio runtime.
/// `opts_canary` sits immediately after `opts` (`0x290` bytes) to catch `RequestOptions` growth.
#[repr(C)]
pub(super) struct RestFuture {
    stage: u8,
    has_body: u8,
    path_freed: u8,
    _pad: [u8; 5],
    http: usize,
    method: [u64; 3],
    path_ptr: *mut u8,
    path_len: usize,
    path_cap: usize,
    body: [u64; 9],
    opts: [u64; 0x54],
    opts_canary: u64,
    inner: [usize; 2],
    slot_id: u64,
    abi: RestAbi,
}

/// Drops `inner` (if started), `opts`, `body`, and the owned Rust `path` buffer exactly once.
///
/// # Safety
/// `f` must be an initialized `RestFuture` whose fields match `f.stage` / `f.has_body` / `f.path_freed`.
unsafe fn cleanup_resources(f: &mut RestFuture) {
    // SAFETY: Every pointer/fn in `f` was initialized when `RestFuture` was built and cleaned once.
    unsafe {
        if f.stage == 1 {
            let drop_box: unsafe extern "C" fn(*mut [usize; 2]) =
                std::mem::transmute(f.abi.boxed_future_drop);
            drop_box(&raw mut f.inner);
            f.inner = [0, 0];
        }
        if f.stage < 2 {
            let drop_opts: unsafe extern "C" fn(*mut [u64; 0x54]) =
                std::mem::transmute(f.abi.options_drop);
            drop_opts(&raw mut f.opts);
            if f.has_body != 0 {
                let drop_val: unsafe extern "C" fn(*mut [u64; 9]) =
                    std::mem::transmute(f.abi.json_value_drop);
                drop_val(&raw mut f.body);
                f.has_body = 0;
            }
            if f.path_freed == 0 {
                f.path_freed = 1;
                if !f.path_ptr.is_null() {
                    let _ = Vec::from_raw_parts(f.path_ptr, f.path_len, f.path_cap);
                    f.path_ptr = std::ptr::null_mut();
                }
            }
            f.stage = 2;
        }
    }
}

unsafe extern "C" fn rest_future_drop(ptr: *mut RestFuture) {
    if ptr.is_null() {
        return;
    }
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `ptr` is our Discord-allocated `RestFuture` being dropped by tokio.
        let f = unsafe { &mut *ptr };
        let was_unfinished = f.stage < 2;
        let slot_id = f.slot_id;
        // SAFETY: `f` is owned by this drop glue.
        unsafe { cleanup_resources(f) };
        if was_unfinished {
            deliver_rest_result(slot_id, Err(RestError::Transport));
        }
    }));
}

/// Copies a Discord `String` slice out of a live `HttpError` before its drop glue runs.
///
/// # Safety
/// `(ptr_val, len_val)` must describe a valid readable UTF-8 byte buffer (or `< 0x10000` / 0).
unsafe fn copy_discord_str_parts(ptr_val: u64, len_val: u64) -> String {
    let ptr = ptr_val as usize;
    let len = (len_val as usize).min(MAX_ERROR_TEXT_BYTES);
    if ptr < 0x10000 || len == 0 {
        return String::new();
    }
    // SAFETY: Caller holds an initialized Discord `String` inside the live `HttpError` before drop.
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    String::from_utf8_lossy(bytes).into_owned()
}

unsafe extern "C" fn rest_future_poll(ptr: *mut RestFuture, cx: usize) -> u8 {
    if ptr.is_null() {
        return 0;
    }
    panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `ptr` is our live `RestFuture` polled on Discord's tokio runtime.
        let f = unsafe { &mut *ptr };
        if f.stage == 0 {
            let body_ptr = if f.has_body != 0 {
                f.body.as_ptr() as usize
            } else {
                0
            };
            // SAFETY: `request(&http, &method, path_ptr, path_len, opt_body, &opts) -> Box<dyn Future>`.
            let (d, vt) = unsafe {
                abi::call_ret2_6(
                    f.abi.request,
                    f.http,
                    f.method.as_ptr() as usize,
                    f.path_ptr as usize,
                    f.path_len,
                    body_ptr,
                    f.opts.as_ptr() as usize,
                )
            };
            if d == 0 || vt == 0 {
                // SAFETY: `f` failed before inner creation; clean up `opts`/`body`/`path`.
                unsafe { cleanup_resources(f) };
                deliver_rest_result(f.slot_id, Err(RestError::Transport));
                return 0;
            }
            f.inner = [d, vt];
            f.stage = 1;
        }
        if f.stage != 1 {
            return 0;
        }

        let mut out = OutBuf::<0x98>::new();
        // SAFETY: `inner.1 + 0x18` is `Future::poll(out 0x88, data, cx)` in the boxed future vtable.
        unsafe {
            let poll_fn = *((f.inner[1] + 0x18) as *const usize);
            abi::call_sret_2(poll_fn, out.as_mut_ptr(), f.inner[0], cx);
        }
        if !out.check_canary("RestFuture::poll") {
            // SAFETY: Canary clobbered; release `f` resources and fail closed.
            unsafe { cleanup_resources(f) };
            deliver_rest_result(f.slot_id, Err(RestError::Transport));
            return 0;
        }
        let tag = read_u64_le(&out.data, 0);
        if tag == POLL_PENDING_TAG {
            return 1;
        }

        // SAFETY: Inner future reached `Ready`; release inner future, opts, body, and path now.
        unsafe { cleanup_resources(f) };

        let result = if tag == POLL_ERR_TAG {
            let mut err_words = [0u64; 15];
            for (idx, slot) in err_words.iter_mut().enumerate() {
                *slot = read_u64_le(&out.data, (idx + 1) * 8);
            }
            let decoded = decode_http_error(&err_words, |p, l| {
                // SAFETY: `out.data[8..]` holds a live `HttpError` until `http_error_drop` below.
                unsafe { copy_discord_str_parts(p, l) }
            });
            // SAFETY: `out.data[8..]` holds an initialized `HttpError`; drop it via Discord's glue.
            unsafe {
                let drop_err: unsafe extern "C" fn(*mut u8) =
                    std::mem::transmute(f.abi.http_error_drop);
                drop_err(out.as_mut_ptr().add(8));
            }
            Err(decoded)
        } else {
            let status = read_u64_le(&out.data, 12 * 8) as u16;
            let body_ptr = read_u64_le(&out.data, 14 * 8) as usize;
            let body_len = read_u64_le(&out.data, 15 * 8) as usize;
            let body_res = if body_len > MAX_RESPONSE_BODY_BYTES {
                log::warn!(
                    "actions::rest rejected oversized response body ({body_len} bytes > {MAX_RESPONSE_BODY_BYTES})"
                );
                Err(RestError::Transport)
            } else if body_len == 0 {
                Ok(Vec::new())
            } else if body_ptr >= 0x10000 {
                // SAFETY: `out` holds a live `Response` whose `Bytes` slice is valid until `response_drop`.
                Ok(unsafe { std::slice::from_raw_parts(body_ptr as *const u8, body_len).to_vec() })
            } else {
                Err(RestError::Transport)
            };
            // SAFETY: Drop Discord's `Response` via `response_drop(&mut out)`.
            unsafe {
                let drop_resp: unsafe extern "C" fn(*mut u8) =
                    std::mem::transmute(f.abi.response_drop);
                drop_resp(out.as_mut_ptr());
            }
            body_res.map(|body| RestResponse { status, body })
        };

        deliver_rest_result(f.slot_id, result);
        0
    }))
    .unwrap_or(0)
}

/// Sends an authenticated REST request through Discord's HTTP client (`path` without `/api/v9`).
/// Returns `true` iff queued for execution on Discord's UI thread.
pub(crate) fn rest(
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
    cb: impl FnOnce(Result<RestResponse, RestError>) + Send + 'static,
) -> bool {
    if !validate_rest_path(path) {
        log::warn!("actions::rest rejected invalid path: {path:?}");
        return false;
    }
    let Some(core) = app::addrs_if_ready() else {
        return false;
    };
    let Some(st) = store::store_addrs() else {
        app::warn_once(
            app::WARN_REST,
            "actions::rest skipped (REST addresses not initialized)",
        );
        return false;
    };
    if !st.has_rest(&core) {
        app::warn_once(
            app::WARN_REST,
            "actions::rest skipped (missing scanner addresses)",
        );
        return false;
    }

    let body_json = match body {
        Some(v) => match serde_json::to_string(&v) {
            Ok(s) if s.len() <= MAX_REST_REQUEST_BODY_BYTES => Some(s),
            Ok(s) => {
                log::warn!(
                    "actions::rest rejected oversized JSON body ({} bytes > {MAX_REST_REQUEST_BODY_BYTES})",
                    s.len()
                );
                return false;
            }
            Err(e) => {
                log::warn!("actions::rest failed to serialize JSON body: {e}");
                return false;
            }
        },
        None => None,
    };
    let path_owned = path.to_owned();
    let owner = jobs::current_plugin_id();
    let slot_id = register_rest_slot(owner, Box::new(cb));
    let mut slot_guard = RestSlotGuard::new(slot_id);

    if let Err(unscheduled) = jobs::try_enqueue(Box::new(move || {
        let Some(cur_st) = store::store_addrs() else {
            return;
        };
        let spawned = app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests_store::intercept_rest(method, &path_owned, body_json.as_deref(), slot_id) {
                return true;
            }
            // SAFETY: Running on UI thread inside App update wrapper with verified REST addresses.
            unsafe {
                spawn_rest_future(
                    app_ptr,
                    a,
                    &cur_st,
                    method,
                    &path_owned,
                    body_json.as_deref(),
                    slot_id,
                )
            }
        })
        .unwrap_or(false);
        if spawned {
            slot_guard.disarm();
        } else {
            log::warn!("actions::rest could not start {method:?} {path_owned}");
        }
    })) {
        // Remove the slot BEFORE dropping `unscheduled` so `RestSlotGuard::drop` is a no-op
        // when `actions::rest` synchronously returns `false`.
        remove_rest_slot(slot_id);
        drop(unscheduled);
        return false;
    }
    true
}

/// Allocates and spawns a [`RestFuture`] on Discord's tokio runtime.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with verified `core`/`st`.
unsafe fn spawn_rest_future(
    app_ptr: usize,
    core: &ResolvedActions,
    st: &ResolvedStoreActions,
    method: Method,
    path: &str,
    body_json: Option<&str>,
    slot_id: u64,
) -> bool {
    let (Some(req_fn), Some(opts_drop_fn), Some(box_drop_fn)) =
        (st.request, st.options_drop, st.boxed_future_drop)
    else {
        return false;
    };
    let (Some(resp_drop_fn), Some(json_parse_fn), Some(json_drop_fn), Some(err_drop_fn)) =
        (st.response_drop, st.json_parse, st.json_value_drop, st.http_error_drop)
    else {
        return false;
    };
    let (Some(spawn_fn), Some(join_drop_fn), Some(http_off), Some(loc)) =
        (st.client_spawn, st.join_handle_drop, st.client_http_off, core.location)
    else {
        return false;
    };

    // SAFETY: Caller holds the App update wrapper on the UI thread; all addresses come from sigscan.
    unsafe {
        let Some(shared) = app::first_account_shared(app_ptr, core) else {
            log::warn!("actions::rest skipped (no signed-in account)");
            return false;
        };
        let client_slot = shared + SHARED_CLIENT_SLOT_OFF;
        let client_arc = *(client_slot as *const usize);
        if client_arc < 0x10000 {
            return false;
        }
        let http_ptr = client_arc + http_off;

        let mut parsed_body = [0u64; 9];
        let mut has_body = 0u8;
        if let Some(json_str) = body_json {
            let mut parse_out = OutBuf::<0x80>::new();
            abi::call_sret_2(
                json_parse_fn,
                parse_out.as_mut_ptr(),
                json_str.as_ptr() as usize,
                json_str.len(),
            );
            if !parse_out.check_canary("serde_json::Value::parse") {
                return false;
            }
            if read_u64_le(&parse_out.data, 0) == u64::MAX {
                log::warn!("actions::rest failed to parse JSON body via Discord parser");
                return false;
            }
            for (idx, slot) in parsed_body.iter_mut().enumerate() {
                *slot = read_u64_le(&parse_out.data, idx * 8);
            }
            has_body = 1;
        }

        let Some(raw_fut) = app::discord_alloc(
            core,
            std::mem::size_of::<RestFuture>(),
            std::mem::align_of::<RestFuture>(),
        ) else {
            if has_body != 0 {
                let drop_val: unsafe extern "C" fn(*mut [u64; 9]) = std::mem::transmute(json_drop_fn);
                drop_val(&raw mut parsed_body);
            }
            return false;
        };

        let mut path_buf = path.as_bytes().to_vec();
        let (path_ptr, path_len, path_cap) =
            (path_buf.as_mut_ptr(), path_buf.len(), path_buf.capacity());
        std::mem::forget(path_buf);

        let fut = raw_fut.cast::<RestFuture>();
        fut.write(RestFuture {
            stage: 0,
            has_body,
            path_freed: 0,
            _pad: [0; 5],
            http: http_ptr,
            method: [method_tag(method), 0, 0],
            path_ptr,
            path_len,
            path_cap,
            body: parsed_body,
            opts: [0u64; 0x54],
            opts_canary: OUT_BUF_CANARY,
            inner: [0, 0],
            slot_id,
            abi: RestAbi {
                request: req_fn,
                options_drop: opts_drop_fn,
                boxed_future_drop: box_drop_fn,
                response_drop: resp_drop_fn,
                json_value_drop: json_drop_fn,
                http_error_drop: err_drop_fn,
            },
        });
        if let Some(opts_def_fn) = st.options_default {
            abi::call_sret_0(opts_def_fn, (&raw mut (*fut).opts).cast::<u8>());
        } else {
            init_default_request_options(&mut (*fut).opts);
        }
        let observed = std::ptr::read_volatile(&raw const (*fut).opts_canary);
        if observed != OUT_BUF_CANARY {
            log::error!(
                "actions::rest RequestOptions::default canary clobbered (expected={OUT_BUF_CANARY:#x}, got={observed:#x}); aborting request"
            );
            cleanup_resources(&mut *fut);
            app::discord_dealloc(
                core,
                raw_fut,
                std::mem::size_of::<RestFuture>(),
                std::mem::align_of::<RestFuture>(),
            );
            return false;
        }

        let spawn: unsafe extern "C" fn(usize, usize, *mut RestFuture, *const RestVtable, usize, usize) -> usize =
            std::mem::transmute(spawn_fn);
        let mut handle = spawn(client_slot, 0, fut, &raw const REST_VTABLE, 0, loc);
        let drop_handle: unsafe extern "C" fn(*mut usize) = std::mem::transmute(join_drop_fn);
        drop_handle(&raw mut handle);
        true
    }
}

#[cfg(test)]
pub(super) fn build_rest_future_for_tests(abi: RestAbi, slot_id: u64, path: &str, has_body: bool) -> Box<RestFuture> {
    let mut buf = path.as_bytes().to_vec();
    let (path_ptr, path_len, path_cap) = (buf.as_mut_ptr(), buf.len(), buf.capacity());
    std::mem::forget(buf);
    Box::new(RestFuture {
        stage: 0, has_body: u8::from(has_body), path_freed: 0, _pad: [0; 5],
        http: 0x1000, method: [method_tag(Method::Get), 0, 0],
        path_ptr, path_len, path_cap, body: [0u64; 9], opts: [0u64; 0x54],
        opts_canary: OUT_BUF_CANARY, inner: [0, 0], slot_id, abi,
    })
}

#[cfg(test)]
pub(super) unsafe fn poll_rest_future_for_tests(fut: *mut RestFuture, cx: usize) -> u8 {
    // SAFETY: test-only wrapper forwarding a live test `RestFuture`.
    unsafe { rest_future_poll(fut, cx) }
}

#[cfg(test)]
pub(super) unsafe fn drop_rest_future_for_tests(fut: *mut RestFuture) {
    // SAFETY: test-only wrapper forwarding a live test `RestFuture`.
    unsafe { rest_future_drop(fut) }
}
