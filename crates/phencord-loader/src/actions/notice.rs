//! Discord native bottom toast and OK / Cancel confirm dialog.

use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::gpui::SharedString;
use crate::plugins::api::actions::ToastKind;

use super::{abi, app, jobs, workspace};

type ConfirmCallback = Box<dyn FnOnce(bool) + Send + 'static>;

struct ConfirmSlot {
    owner: Option<&'static str>,
    cb: ConfirmCallback,
}

static NEXT_CONFIRM_ID: AtomicU64 = AtomicU64::new(1);
static CONFIRM_SLOTS: LazyLock<Mutex<HashMap<u64, ConfirmSlot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Rust `dyn Fn(bool, &mut App)` vtable for `RcBox<u64>` passed to Discord's confirm dialog:
/// `[drop_in_place, size, align, call_once, call_mut, call]`.
#[repr(C)]
struct ConfirmVtable {
    drop_fn: unsafe extern "C" fn(*mut u64),
    size: usize,
    align: usize,
    call_once: unsafe extern "C" fn(*const u64, u8, *mut c_void),
    call_mut: unsafe extern "C" fn(*const u64, u8, *mut c_void),
    call: unsafe extern "C" fn(*const u64, u8, *mut c_void),
}

static CONFIRM_VTABLE: ConfirmVtable = ConfirmVtable {
    drop_fn: confirm_drop_in_place,
    size: std::mem::size_of::<u64>(),
    align: std::mem::align_of::<u64>(),
    call_once: confirm_call_trampoline,
    call_mut: confirm_call_trampoline,
    call: confirm_call_trampoline,
};

/// Drops our pending confirm callback slot when Discord drops the `Rc<dyn Fn>` closure.
///
/// # Safety
/// `data` must be null or point to the `u64` slot id stored inside our `RcBox<u64>`.
pub(super) unsafe extern "C" fn confirm_drop_in_place(data: *mut u64) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` points to the `u64` slot id inside our `RcBox<u64>`.
    let slot_id = unsafe { *data };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        CONFIRM_SLOTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&slot_id);
    }));
}

/// Invoked by Discord on the UI thread while `[App - 8] == -1`. Takes the callback on the FIRST
/// call only (OK triggers `1` then `0`; Cancel/Escape triggers `0`), then posts `on_answer` as a
/// UI-thread job owned by the originating plugin so user code runs outside any Discord callback.
///
/// # Safety
/// `data` must be null or point to the `u64` slot id stored inside our `RcBox<u64>`.
pub(super) unsafe extern "C" fn confirm_call_trampoline(
    data: *const u64,
    answer: u8,
    _app: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data` points to the `u64` slot id inside our `RcBox<u64>`.
    let slot_id = unsafe { *data };
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        deliver_confirm_answer(slot_id, answer != 0);
    }));
}

pub(super) fn deliver_confirm_answer(slot_id: u64, confirmed: bool) {
    let slot = CONFIRM_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&slot_id);
    if let Some(ConfirmSlot { owner, cb }) = slot {
        if owner.is_some_and(|id| !jobs::is_owner_active(id)) {
            return;
        }
        let _ = jobs::enqueue_with_owner(owner, Box::new(move || cb(confirmed)));
    }
}

/// Drops any pending confirm dialog callbacks owned by `plugin_id` when the plugin is disabled.
pub(super) fn drop_confirm_slots_for_plugin(plugin_id: &'static str) {
    CONFIRM_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|_, slot| slot.owner != Some(plugin_id));
}

/// Shows Discord's native bottom toast notification (`Plain = 0`, `Success = 1`, `Error = 2`).
pub(crate) fn toast(text: &str, kind: ToastKind) -> bool {
    if text.is_empty() {
        return false;
    }
    let Some(addrs) = app::addrs_if_ready() else {
        return false;
    };
    if !addrs.has_update_wrapper()
        || addrs.try_global_accounts.is_none()
        || addrs.first_account.is_none()
        || addrs.account_key.is_none()
        || addrs.toast.is_none()
        || addrs.alloc.is_none()
    {
        app::warn_once(
            app::WARN_TOAST,
            "actions: toast skipped (missing scanner addresses)",
        );
        return false;
    }
    let owned = text.to_owned();
    let kind_byte: u8 = match kind {
        ToastKind::Plain => 0,
        ToastKind::Success => 1,
        ToastKind::Error => 2,
    };
    jobs::enqueue(Box::new(move || {
        app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests::record_action_call("toast", &format!("{kind_byte}:{owned}")) {
                return;
            }
            let (Some(key_fn), Some(toast_fn)) = (a.account_key, a.toast) else {
                return;
            };
            // SAFETY: Running on UI thread inside App update wrapper; `ss` is an owned
            // `SharedString` (inline or `Arc<str>` from Discord's allocator) moved into Discord.
            unsafe {
                let Some(shared) = app::first_account_shared(app_ptr, a) else {
                    log::warn!("actions: toast skipped (no signed-in account)");
                    return;
                };
                let (key0, key1) = abi::call_ret2_1(key_fn, shared);
                let Some(ss) = app::discord_shared_string(a, &owned) else {
                    log::warn!("actions: toast skipped (Discord allocator returned null)");
                    return;
                };
                let show: unsafe extern "C" fn(usize, usize, usize, *const SharedString, u8) =
                    std::mem::transmute(toast_fn);
                show(key0, key1, app_ptr, &raw const ss, kind_byte);
            }
        });
    }))
}

/// Shows Discord's native OK / Cancel confirm dialog and runs `on_answer` once on the UI thread
/// outside any Discord callback.
pub(crate) fn confirm(text: &str, on_answer: impl FnOnce(bool) + Send + 'static) -> bool {
    let Some(addrs) = app::addrs_if_ready() else {
        return false;
    };
    if !addrs.has_update_wrapper()
        || addrs.platform_state.is_none()
        || addrs.platform_state_layout().is_none()
        || addrs.windows_slot_layout().is_none()
        || addrs.confirm.is_none()
        || addrs.alloc.is_none()
    {
        app::warn_once(
            app::WARN_CONFIRM,
            "actions: confirm skipped (missing scanner addresses or layout)",
        );
        return false;
    }
    let owner = jobs::current_plugin_id();
    let slot_id = NEXT_CONFIRM_ID.fetch_add(1, Ordering::Relaxed);
    CONFIRM_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(
            slot_id,
            ConfirmSlot {
                owner,
                cb: Box::new(on_answer),
            },
        );

    let owned = text.to_owned();
    let queued = jobs::enqueue(Box::new(move || {
        let ran = app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests::record_action_call("confirm", &format!("{slot_id}:{owned}")) {
                return;
            }
            let Some(confirm_fn) = a.confirm else {
                remove_confirm_slot(slot_id);
                return;
            };
            // SAFETY: Running on UI thread inside App update wrapper. `win_handle_ptr` comes from
            // `try_global::<PlatformState>` (non-panicking) for the active account window, and
            // `rc_data` is a Discord-owned `RcBox<u64>` matching `CONFIRM_VTABLE`.
            unsafe {
                let Some(win_handle_ptr) = workspace::resolve_active_window_handle(app_ptr, a)
                else {
                    remove_confirm_slot(slot_id);
                    return;
                };
                let Some(rc_data) = app::discord_rc_box_u64(a, slot_id) else {
                    remove_confirm_slot(slot_id);
                    return;
                };
                let show: unsafe extern "C" fn(
                    *const u8,
                    u8,
                    *const u8,
                    usize,
                    *mut u8,
                    *const usize,
                    usize,
                ) = std::mem::transmute(confirm_fn);
                show(
                    win_handle_ptr,
                    1,
                    owned.as_ptr(),
                    owned.len(),
                    rc_data,
                    (&raw const CONFIRM_VTABLE).cast::<usize>(),
                    app_ptr,
                );
            }
        });
        if ran.is_none() {
            remove_confirm_slot(slot_id);
        }
    }));
    if !queued {
        remove_confirm_slot(slot_id);
    }
    queued
}

fn remove_confirm_slot(slot_id: u64) {
    CONFIRM_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&slot_id);
}

#[cfg(test)]
pub(super) fn pending_confirm_slots() -> usize {
    CONFIRM_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len()
}

#[cfg(test)]
pub(super) fn reset_confirm_slots_for_tests() {
    CONFIRM_SLOTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}
