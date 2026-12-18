//! Pure-safe REST validation, `HttpError` decoding, and plugin-owned completion slot registry.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::plugins::api::actions::{Method, RestError, RestResponse};

use super::jobs;

const MAX_PATH_BYTES: usize = 2048;

pub(super) type RestCallback = Box<dyn FnOnce(Result<RestResponse, RestError>) + Send + 'static>;

struct RestSlot {
    owner: Option<&'static str>,
    cb: RestCallback,
}

static NEXT_REST_ID: AtomicU64 = AtomicU64::new(1);
static REST_SLOTS: LazyLock<Mutex<HashMap<u64, RestSlot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Validates a REST API path: must start with `/`, must not include `/api/`, must not contain
/// `//`, `..` traversal segments, `\`, `#`, ASCII whitespace, or control / non-ASCII bytes.
pub(super) fn validate_rest_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_PATH_BYTES || !path.starts_with('/') {
        return false;
    }
    if path.contains("//") {
        return false;
    }
    if path
        .bytes()
        .any(|b| b <= 0x1f || b >= 0x7f || b.is_ascii_whitespace() || b == b'\\' || b == b'#')
    {
        return false;
    }
    let raw_path = path.split('?').next().unwrap_or(path);
    let mut segs = raw_path.split('/').skip(1);
    if segs.next().is_some_and(|first| first.eq_ignore_ascii_case("api")) {
        return false;
    }
    !raw_path.split('/').any(|seg| seg == "..")
}

pub(super) fn method_tag(m: Method) -> u64 {
    match m {
        Method::Get => 1,
        Method::Post => 2,
        Method::Put => 3,
        Method::Delete => 4,
        Method::Patch => 8,
    }
}

pub(super) fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

/// Initializes a `2.0.101686+` `RequestOptions` (`0x2A0` bytes = `0x54` qwords) to `Default::default()`
/// when `RequestOptions::default` was inlined by the compiler. Every sentinel/empty-Vec offset was
/// verified directly against Discord's `drop_in_place::<RequestOptions>` on Windows x64 & macOS arm64.
pub(super) fn init_default_request_options(opts: &mut [u64; 0x54]) {
    opts.fill(0);
    opts[0] = 2;
    opts[0xb0 / 8] = u64::MAX;
    opts[0xd8 / 8] = 8;
    opts[0xf0 / 8] = 8;
    opts[0x100 / 8] = u64::MAX;
    opts[0x148 / 8] = u64::MAX;
    opts[0x160 / 8] = u64::MAX;
    opts[0x178 / 8] = u64::MAX;
    opts[0x1b0 / 8] = u64::MAX;
    opts[0x1e0 / 8] = u64::MAX;
    opts[0x1f8 / 8] = u64::MAX;
    opts[0x218 / 8] = u64::from(u32::MAX);
    opts[0x228 / 8] = u64::from(u32::MAX);
    opts[0x238 / 8] = u64::from(u32::MAX);
}

/// Decodes Discord's `HttpError` qwords (`err = &out[1..]`, `0x78` bytes) into a safe [`RestError`].
pub(super) fn decode_http_error(err: &[u64; 15], read_str: impl Fn(u64, u64) -> String) -> RestError {
    match err[0] {
        0 => {
            let status = err[14] as u16;
            let text = read_str(err[3], err[4]);
            RestError::Status(status, text)
        }
        1 => {
            let code = err[1] as i64;
            let message = read_str(err[3], err[4]);
            let status = err[14] as u16;
            RestError::Api {
                code,
                message,
                status,
            }
        }
        7 => {
            let retry_after = f64::from_bits(err[6]);
            RestError::RateLimited {
                retry_after: if retry_after.is_finite() && retry_after >= 0.0 {
                    retry_after
                } else {
                    0.0
                },
            }
        }
        _ => RestError::Transport,
    }
}

pub(super) fn register_rest_slot(owner: Option<&'static str>, cb: RestCallback) -> u64 {
    let slot_id = NEXT_REST_ID.fetch_add(1, Ordering::Relaxed);
    REST_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(slot_id, RestSlot { owner, cb });
    slot_id
}

pub(super) fn remove_rest_slot(slot_id: u64) {
    REST_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&slot_id);
}

/// Drops all pending REST completion callbacks owned by `plugin_id` (called when a plugin disables).
pub(super) fn drop_rest_slots_for_plugin(plugin_id: &'static str) {
    REST_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|_, slot| slot.owner != Some(plugin_id));
}

pub(super) fn deliver_rest_result(slot_id: u64, result: Result<RestResponse, RestError>) {
    let slot = REST_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&slot_id);
    if let Some(RestSlot { owner, cb }) = slot {
        if let Some(id) = owner {
            if !jobs::is_owner_active(id) {
                return;
            }
        }
        let _ = jobs::enqueue_with_owner(owner, Box::new(move || cb(result)));
    }
}

/// RAII guard held by a queued REST UI-thread job until `spawn_rest_future` transfers ownership of
/// `slot_id` to Discord's `RestFuture`. If the job is dropped, skipped, panics, or fails to spawn,
/// dropping the armed guard always removes `slot_id` and delivers `Err(RestError::Transport)` when
/// the owning plugin is still active.
pub(super) struct RestSlotGuard {
    slot_id: u64,
    armed: bool,
}

impl RestSlotGuard {
    pub(super) fn new(slot_id: u64) -> Self {
        Self {
            slot_id,
            armed: true,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RestSlotGuard {
    fn drop(&mut self) {
        if self.armed {
            deliver_rest_result(self.slot_id, Err(RestError::Transport));
        }
    }
}

#[cfg(test)]
pub(super) fn reset_rest_slots_for_tests() {
    REST_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

#[cfg(test)]
pub(super) fn rest_slot_count_for_tests() -> usize {
    REST_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len()
}
