//! Attachment fetching (`fetch_attachment`) and silent Downloads saving (`save_to_downloads`),
//! reusing validated `workspace::resolve_active_window_ptr`, canary-guarded `OutBuf`, and
//! plugin-owned completion slots.

use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use super::abi::{self, OutBuf};
use super::app::{self, DiscordString};
use super::{jobs, store, workspace};

const MAX_FILENAME_BYTES: usize = 200;
const MAX_URL_BYTES: usize = 4096;
const MAX_ATTACHMENT_BYTES: usize = 64 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 4096;

type FetchCallback = Box<dyn FnOnce(Result<(String, Vec<u8>), ()>) + Send + 'static>;

struct FetchSlot {
    owner: Option<&'static str>,
    cb: FetchCallback,
}

static NEXT_FETCH_ID: AtomicU64 = AtomicU64::new(1);
static FETCH_SLOTS: LazyLock<Mutex<HashMap<u64, FetchSlot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn is_windows_reserved_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 4
        && (bytes.starts_with(b"COM") || bytes.starts_with(b"LPT"))
        && matches!(bytes[3], b'1'..=b'9')
}

/// Rejects path traversal, separators, Windows forbidden chars, trailing `.`/space, control
/// chars, and Windows reserved DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`).
pub(super) fn validate_download_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_FILENAME_BYTES || name == "." || name == ".." {
        return false;
    }
    if name.contains("..") || name.ends_with('.') || name.ends_with(' ') {
        return false;
    }
    if name.bytes().any(|b| {
        b < 0x20
            || b == 0x7f
            || matches!(
                b,
                b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*'
            )
    }) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    !stem.is_empty() && !is_windows_reserved_device_name(stem)
}

fn is_allowed_discord_attachment_host(host: &str) -> bool {
    matches!(
        host,
        "cdn.discordapp.com"
            | "media.discordapp.net"
            | "attachments.discordapp.net"
            | "images-ext-1.discordapp.net"
            | "images-ext-2.discordapp.net"
    ) || host.ends_with(".discordapp.com")
        || host.ends_with(".discordapp.net")
        || host.ends_with(".discord.com")
}

/// Validates an attachment URL (`https://` only, bounded length, no control/whitespace/userinfo,
/// optional `:443` only, no IP/private hosts, Discord attachment/CDN domains only).
pub(crate) fn validate_attachment_url(url: &str) -> bool {
    if !url.starts_with("https://") || url.len() <= 8 || url.len() > MAX_URL_BYTES {
        return false;
    }
    if url.bytes().any(|b| b <= 0x20 || b >= 0x7f) {
        return false;
    }
    let after_scheme = &url["https://".len()..];
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(['[', ']']) {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((h, "443")) => h,
        Some(_) => return false,
        None => authority,
    };
    let lower = host.to_ascii_lowercase();
    if lower.is_empty()
        || lower.starts_with('.')
        || lower.ends_with('.')
        || lower.contains("..")
        || lower == "localhost"
        || lower.parse::<std::net::IpAddr>().is_ok()
        || !lower
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        || lower
            .split('.')
            .any(|lbl| lbl.is_empty() || lbl.starts_with('-') || lbl.ends_with('-'))
    {
        return false;
    }
    is_allowed_discord_attachment_host(&lower)
}

/// Saves `bytes` under plain filename `name` in the user's Downloads folder without a dialog.
/// Synchronous file I/O: must not be called from hot hooks.
pub(crate) fn save_to_downloads(name: &str, bytes: &[u8]) -> Option<PathBuf> {
    if !validate_download_filename(name) {
        log::warn!("actions::save_to_downloads rejected invalid filename: {name:?}");
        return None;
    }
    let core = app::addrs_if_ready()?;
    let Some(st) = store::store_addrs() else {
        app::warn_once(
            app::WARN_SAVE_TO_DOWNLOADS,
            "actions::save_to_downloads skipped (files addresses not initialized)",
        );
        return None;
    };
    let (Some(save_fn), Some(_)) = (st.save_to_downloads, core.dealloc) else {
        app::warn_once(
            app::WARN_SAVE_TO_DOWNLOADS,
            "actions::save_to_downloads skipped (missing scanner addresses)",
        );
        return None;
    };
    #[cfg(test)]
    if let Some(fake) = super::tests_store::intercept_save_to_downloads(name, bytes) {
        return fake;
    }

    let mut out = OutBuf::<0x28>::new();
    // SAFETY: `save_to_downloads(out, name_ptr, name_len, data_ptr, data_len)` returns
    // `Result<PathBuf, Error>` where `out[0] == usize::MAX` is `Err` and otherwise `OsString { cap, ptr, len }`.
    unsafe {
        abi::call_sret_4(
            save_fn,
            out.as_mut_ptr(),
            name.as_ptr() as usize,
            name.len(),
            bytes.as_ptr() as usize,
            bytes.len(),
        );
        if !out.check_canary("save_to_downloads") {
            return None;
        }
        let cap = workspace::read_usize_le(&out.data, 0);
        let ptr = workspace::read_usize_le(&out.data, 8);
        let len = workspace::read_usize_le(&out.data, 16);
        if cap == usize::MAX {
            // `out[1]` holds Discord's `std::io::Error` tagged `Repr`: OS (`tag=0`) and simple/static
            // (`tag=2|3`) variants are non-allocating; only `Custom` (`tag=1`, e.g. missing Downloads
            // folder) holds a small Discord-heap box whose internal `Custom` layout and inner
            // `dyn Error` destructor are stdlib-private. Never run Phencord's `drop_in_place` or raw
            // `discord_dealloc` on it (cross-heap / opaque-layout UB).
            log::warn!("actions::save_to_downloads returned Err (io::Error repr tag={})", ptr & 0x3);
            return None;
        }
        let path = if ptr >= 0x10000 && len > 0 && len <= MAX_PATH_BYTES && len <= cap {
            let slice = std::slice::from_raw_parts(ptr as *const u8, len);
            Some(PathBuf::from(String::from_utf8_lossy(slice).into_owned()))
        } else {
            None
        };
        if cap != 0 && ptr >= 0x10000 {
            app::discord_dealloc(&core, ptr as *mut u8, cap, 1);
        }
        path
    }
}

/// Fetched media payload passed by Discord to the `fetch_attachment` completion callback:
/// `{ file_name: String (+0x00), bytes: Vec<u8> (+0x18), ... }`.
#[repr(C)]
struct FetchedMediaHeader {
    name_cap: usize,
    name_ptr: *const u8,
    name_len: usize,
    bytes_cap: usize,
    bytes_ptr: *const u8,
    bytes_len: usize,
}

#[repr(C)]
struct FetchCbVtable {
    drop_fn: unsafe extern "C" fn(*mut u64),
    size: usize,
    align: usize,
    call_once: unsafe extern "C" fn(*const u64, *const FetchedMediaHeader, *mut c_void, *mut c_void),
    call_mut: unsafe extern "C" fn(*const u64, *const FetchedMediaHeader, *mut c_void, *mut c_void),
    call: unsafe extern "C" fn(*const u64, *const FetchedMediaHeader, *mut c_void, *mut c_void),
}

static FETCH_CB_VTABLE: FetchCbVtable = FetchCbVtable {
    drop_fn: fetch_cb_drop,
    size: std::mem::size_of::<u64>(),
    align: std::mem::align_of::<u64>(),
    call_once: fetch_cb_call,
    call_mut: fetch_cb_call,
    call: fetch_cb_call,
};

struct FetchSlotGuard {
    slot_id: u64,
    armed: bool,
}

impl FetchSlotGuard {
    fn new(slot_id: u64) -> Self {
        Self {
            slot_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for FetchSlotGuard {
    fn drop(&mut self) {
        if self.armed {
            deliver_fetch_result(self.slot_id, Err(()));
        }
    }
}

/// Drops all pending fetch completion callbacks owned by `plugin_id` (called when a plugin disables).
pub(super) fn drop_fetch_slots_for_plugin(plugin_id: &'static str) {
    FETCH_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|_, slot| slot.owner != Some(plugin_id));
}

fn deliver_fetch_result(slot_id: u64, res: Result<(String, Vec<u8>), ()>) {
    let slot = FETCH_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&slot_id);
    if let Some(FetchSlot { owner, cb }) = slot {
        if let Some(id) = owner {
            if !jobs::is_owner_active(id) {
                return;
            }
        }
        let _ = jobs::enqueue_with_owner(owner, Box::new(move || cb(res)));
    }
}

unsafe extern "C" fn fetch_cb_drop(data: *mut u64) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` points to our Discord-allocated `u64` slot id.
    let slot_id = unsafe { *data };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        deliver_fetch_result(slot_id, Err(()));
    }));
}

unsafe extern "C" fn fetch_cb_call(
    data: *const u64,
    media: *const FetchedMediaHeader,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` is our `u64` slot id; `media` is Discord's `&FetchedMedia` valid for this call.
    let slot_id = unsafe { *data };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let payload = if media.is_null() {
            Err(())
        } else {
            // SAFETY: `media` is non-null and initialized for the duration of this Discord callback.
            unsafe {
                let m = &*media;
                let name = if !m.name_ptr.is_null() && m.name_len <= MAX_FILENAME_BYTES {
                    let s = std::slice::from_raw_parts(m.name_ptr, m.name_len);
                    String::from_utf8_lossy(s).into_owned()
                } else {
                    String::new()
                };
                if !m.bytes_ptr.is_null() && m.bytes_len <= MAX_ATTACHMENT_BYTES {
                    let bytes = std::slice::from_raw_parts(m.bytes_ptr, m.bytes_len).to_vec();
                    Ok((name, bytes))
                } else if m.bytes_len == 0 {
                    Ok((name, Vec::new()))
                } else {
                    Err(())
                }
            }
        };
        deliver_fetch_result(slot_id, payload);
    }));
}

/// Fetches a Discord attachment URL via Discord's signed-URL refresher and CDN downloader.
/// Returns `true` iff queued.
pub(crate) fn fetch_attachment(
    url: &str,
    cb: impl FnOnce(Result<(String, Vec<u8>), ()>) + Send + 'static,
) -> bool {
    if !validate_attachment_url(url) {
        log::warn!("actions::fetch_attachment rejected invalid URL");
        return false;
    }
    let Some(core) = app::addrs_if_ready() else {
        return false;
    };
    let Some(st) = store::store_addrs() else {
        app::warn_once(
            app::WARN_FETCH_ATTACHMENT,
            "actions::fetch_attachment skipped (files addresses not initialized)",
        );
        return false;
    };
    if !st.has_fetch_attachment(&core) {
        app::warn_once(
            app::WARN_FETCH_ATTACHMENT,
            "actions::fetch_attachment skipped (missing scanner addresses)",
        );
        return false;
    }
    let url_owned = url.to_owned();
    let owner = jobs::current_plugin_id();
    let slot_id = NEXT_FETCH_ID.fetch_add(1, Ordering::Relaxed);
    FETCH_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(slot_id, FetchSlot { owner, cb: Box::new(cb) });

    let mut slot_guard = FetchSlotGuard::new(slot_id);

    if let Err(unscheduled) = jobs::try_enqueue(Box::new(move || {
        let Some(cur_st) = store::store_addrs() else {
            return;
        };
        let started = app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests_store::intercept_fetch_attachment(&url_owned, slot_id) {
                return true;
            }
            let Some(fetch_fn) = cur_st.fetch_attachment else {
                return false;
            };
            // SAFETY: Running on UI thread inside App update wrapper; `url` and `cb_data` come from Discord's allocator.
            unsafe {
                let Some(win_ptr) = workspace::resolve_active_window_ptr(app_ptr, a) else {
                    log::warn!("actions::fetch_attachment skipped (no active account window)");
                    return false;
                };
                let Some(mut durl) = app::discord_string_from_str(a, &url_owned) else {
                    return false;
                };
                let Some(cb_raw) = app::discord_alloc(a, 8, 8) else {
                    if durl.cap != 0 {
                        app::discord_dealloc(a, durl.ptr, durl.cap, 1);
                    }
                    return false;
                };
                cb_raw.cast::<u64>().write(slot_id);
                let fetch: unsafe extern "C" fn(
                    *mut DiscordString,
                    usize,
                    usize,
                    *mut u8,
                    *const FetchCbVtable,
                ) = std::mem::transmute(fetch_fn);
                fetch(&raw mut durl, win_ptr, app_ptr, cb_raw, &raw const FETCH_CB_VTABLE);
                true
            }
        })
        .unwrap_or(false);
        if started {
            slot_guard.disarm();
        }
    })) {
        FETCH_SLOTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&slot_id);
        drop(unscheduled);
        return false;
    }
    true
}

#[cfg(test)]
pub(super) fn deliver_fetch_for_tests(slot_id: u64, res: Result<(String, Vec<u8>), ()>) {
    deliver_fetch_result(slot_id, res);
}

#[cfg(test)]
pub(super) fn reset_fetch_slots_for_tests() {
    FETCH_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

#[cfg(test)]
pub(super) fn fetch_slot_count_for_tests() -> usize {
    FETCH_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len()
}
