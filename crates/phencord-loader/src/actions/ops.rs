//! Discord native ops: `mark_channel_read`, `mark_guilds_read`, and `set_status`.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::plugins::api::actions::{Status, StatusDuration};

use super::abi::{self, OutBuf};
use super::app;
use super::jobs;
use super::store::{self, SHARED_CLIENT_SLOT_OFF};

const PICK_STATUS_CONST_A: u32 = 17;
const PICK_STATUS_CONST_B: u32 = 756;

/// Atomically increments Discord's `ArcInner<Client>` strong reference count (matching `Arc::clone`).
///
/// # Safety
/// `arc_ptr` must point to a live `ArcInner<Client>` whose strong `AtomicUsize` is at `+0`.
unsafe fn clone_client_arc(arc_ptr: usize) -> Option<usize> {
    if arc_ptr < 0x10000 {
        return None;
    }
    // SAFETY: `arc_ptr` is a live `ArcInner` whose first word is the strong refcount `AtomicUsize`.
    let strong = unsafe { &*(arc_ptr as *const AtomicUsize) };
    let prev = strong.fetch_add(1, Ordering::Relaxed);
    if prev == 0 || prev > (isize::MAX as usize / 2) {
        strong.fetch_sub(1, Ordering::Relaxed);
        return None;
    }
    Some(arc_ptr)
}

/// Marks `channel_id` as read through Discord's native channel-ack op. Returns `true` iff queued.
pub(crate) fn mark_channel_read(channel_id: u64) -> bool {
    if channel_id == 0 {
        return false;
    }
    let Some(core) = app::addrs_if_ready() else {
        return false;
    };
    let Some(st) = store::store_addrs() else {
        app::warn_once(
            app::WARN_MARK_CHANNEL_READ,
            "actions::mark_channel_read skipped (ops addresses not initialized)",
        );
        return false;
    };
    if !st.has_mark_channel(&core) {
        app::warn_once(
            app::WARN_MARK_CHANNEL_READ,
            "actions::mark_channel_read skipped (missing scanner addresses)",
        );
        return false;
    }
    jobs::enqueue(Box::new(move || {
        let Some(cur_st) = store::store_addrs() else {
            return;
        };
        app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests::record_action_call("mark_channel_read", &channel_id.to_string()) {
                return;
            }
            let (Some(key_fn), Some(loc), Some(spawn_fn), Some(detach_fn), Some(fut_size)) = (
                a.account_key,
                a.location,
                cur_st.mark_channel_read_spawn,
                cur_st.mark_channel_read_detach,
                cur_st.mark_channel_read_fut_size,
            ) else {
                return;
            };
            // SAFETY: Running on UI thread inside App update wrapper with verified op addresses.
            unsafe {
                let Some(shared) = app::first_account_shared(app_ptr, a) else {
                    return;
                };
                let client_arc = *((shared + SHARED_CLIENT_SLOT_OFF) as *const usize);
                let Some(cloned_arc) = clone_client_arc(client_arc) else {
                    return;
                };
                let (key0, key1) = abi::call_ret2_1(key_fn, shared);
                // Future layout: +0x00 Arc<Client> clone, +0x08 channel_id, state byte = 0.
                let mut fut = vec![0u64; fut_size.div_ceil(8)];
                fut[0] = cloned_arc as u64;
                fut[1] = channel_id;
                let mut task = OutBuf::<0x90>::new();
                abi::call_sret_5(
                    spawn_fn,
                    task.as_mut_ptr(),
                    key0,
                    key1,
                    app_ptr,
                    fut.as_ptr() as usize,
                    loc,
                );
                if !task.check_canary("mark_channel_read_spawn") {
                    return;
                }
                let detach: unsafe extern "C" fn(*const u8, usize, usize, usize, usize) =
                    std::mem::transmute(detach_fn);
                detach(task.as_ptr(), key0, key1, app_ptr, loc);
            }
        });
    }))
}

/// Builds the `mark_guilds_read` future: the inner `{ Vec<u64> {cap, ptr, len}, Arc<Client> clone at
/// +0x18, state 0 }`, wrapped by Discord's own guard constructor when the build has one.
///
/// # Safety
/// `wrap`, when set, must be the scanned `W(out, &Arc<Client> slot, &inner)`; `client_slot` must be
/// the live `Arc<Client>` slot.
pub(super) unsafe fn build_guilds_future(
    fut_size: usize,
    wrap: Option<(usize, usize)>,
    client_slot: usize,
    (vec_ptr, vec_len): (u64, u64),
    cloned_arc: u64,
) -> Vec<u64> {
    let inner_size = wrap.map_or(fut_size, |(_, inner)| inner);
    let mut inner = vec![0u64; inner_size.div_ceil(8)];
    inner[0] = vec_len;
    inner[1] = vec_ptr;
    inner[2] = vec_len;
    inner[3] = cloned_arc;
    let Some((wrap_fn, _)) = wrap else {
        return inner;
    };
    let mut outer = vec![0u64; fut_size.div_ceil(8)];
    // SAFETY: caller guarantees `wrap_fn` and `client_slot`; `outer` is `fut_size` bytes, the exact
    // size the wrapper fills, and `inner` outlives the call (the wrapper copies it).
    unsafe { abi::call_sret_2(wrap_fn, outer.as_mut_ptr().cast(), client_slot, inner.as_ptr() as usize) };
    outer
}

/// Marks one or more guilds as read through Discord's native ack-bulk op. Returns `true` iff queued.
pub(crate) fn mark_guilds_read(ids: &[u64]) -> bool {
    let valid: Vec<u64> = ids.iter().copied().filter(|&id| id != 0).collect();
    if valid.is_empty() {
        return false;
    }
    let Some(core) = app::addrs_if_ready() else {
        return false;
    };
    let Some(st) = store::store_addrs() else {
        app::warn_once(
            app::WARN_MARK_GUILDS_READ,
            "actions::mark_guilds_read skipped (ops addresses not initialized)",
        );
        return false;
    };
    if !st.has_mark_guilds(&core) {
        app::warn_once(
            app::WARN_MARK_GUILDS_READ,
            "actions::mark_guilds_read skipped (missing scanner addresses)",
        );
        return false;
    }
    jobs::enqueue(Box::new(move || {
        let Some(cur_st) = store::store_addrs() else {
            return;
        };
        app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests::record_action_call(
                "mark_guilds_read",
                &valid
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ) {
                return;
            }
            let (Some(key_fn), Some(loc), Some(spawn_fn), Some(detach_fn), Some(fut_size)) = (
                a.account_key,
                a.location,
                cur_st.mark_guilds_read_spawn,
                cur_st.mark_guilds_read_detach,
                cur_st.mark_guilds_read_fut_size,
            ) else {
                return;
            };
            // SAFETY: Running on UI thread inside App update wrapper; Discord owns and frees `vec_ptr`.
            unsafe {
                let Some(shared) = app::first_account_shared(app_ptr, a) else {
                    return;
                };
                let client_arc = *((shared + SHARED_CLIENT_SLOT_OFF) as *const usize);
                let Some(vec_bytes) = valid.len().checked_mul(8) else {
                    return;
                };
                let Some(vec_ptr) = app::discord_alloc(a, vec_bytes, 8) else {
                    return;
                };
                let Some(cloned_arc) = clone_client_arc(client_arc) else {
                    app::discord_dealloc(a, vec_ptr, vec_bytes, 8);
                    return;
                };
                std::ptr::copy_nonoverlapping(valid.as_ptr().cast::<u8>(), vec_ptr, vec_bytes);

                let (key0, key1) = abi::call_ret2_1(key_fn, shared);
                let fut = build_guilds_future(
                    fut_size,
                    cur_st.mark_guilds_read_wrap.zip(cur_st.mark_guilds_read_inner_size),
                    shared + SHARED_CLIENT_SLOT_OFF,
                    (vec_ptr as u64, valid.len() as u64),
                    cloned_arc as u64,
                );
                let mut task = OutBuf::<0x90>::new();
                abi::call_sret_5(
                    spawn_fn,
                    task.as_mut_ptr(),
                    key0,
                    key1,
                    app_ptr,
                    fut.as_ptr() as usize,
                    loc,
                );
                if !task.check_canary("mark_guilds_read_spawn") {
                    return;
                }
                let detach: unsafe extern "C" fn(*const u8, usize, usize, usize, usize) =
                    std::mem::transmute(detach_fn);
                detach(task.as_ptr(), key0, key1, app_ptr, loc);
            }
        });
    }))
}

fn set_status_inner(status: Status, duration: Option<StatusDuration>, plugin_owned: bool) -> bool {
    let Some(core) = app::addrs_if_ready() else {
        return false;
    };
    let Some(st) = store::store_addrs() else {
        app::warn_once(
            app::WARN_SET_STATUS,
            "actions::set_status skipped (ops addresses not initialized)",
        );
        return false;
    };
    if !st.has_set_status(&core) {
        app::warn_once(
            app::WARN_SET_STATUS,
            "actions::set_status skipped (missing scanner addresses)",
        );
        return false;
    }
    let status_byte = status.code();
    let dur_byte = duration.map_or(0xFF, StatusDuration::code);
    let job: jobs::Job = Box::new(move || {
        let Some(cur_st) = store::store_addrs() else {
            return;
        };
        app::with_app_update(|app_ptr, a| {
            #[cfg(test)]
            if super::tests::record_action_call("set_status", &format!("{status_byte}:{dur_byte}")) {
                return;
            }
            let (Some(pick_fn), Some(label_fn)) = (cur_st.pick_status, cur_st.status_label) else {
                return;
            };
            // SAFETY: Running on UI thread inside App update wrapper; `status_label` writes a
            // Copy 40-byte i18n label referencing Discord's own rodata strings + hash.
            unsafe {
                let Some(shared) = app::first_account_shared(app_ptr, a) else {
                    log::warn!("actions::set_status skipped (no signed-in account)");
                    return;
                };
                let mut label = OutBuf::<0x40>::new();
                // 3rd arg (`is_vr: bool = 0`) is read on `2.0.101686+` and harmlessly ignored on `2.0.101081`.
                abi::call_sret_3(label_fn, label.as_mut_ptr(), usize::from(status_byte), 0, 0);
                if !label.check_canary("status_label") {
                    return;
                }
                let pick: unsafe extern "C" fn(u32, u32, usize, u8, *const u8, u8, usize) =
                    std::mem::transmute(pick_fn);
                pick(
                    PICK_STATUS_CONST_A,
                    PICK_STATUS_CONST_B,
                    shared,
                    status_byte,
                    label.as_ptr(),
                    dur_byte,
                    app_ptr,
                );
            }
        });
    });
    if plugin_owned {
        jobs::enqueue(job)
    } else {
        jobs::enqueue_unowned(job)
    }
}

/// Sets the signed-in user's own status via Discord's `pick_status` and `status_label`.
/// Returns `true` iff queued.
pub(crate) fn set_status(status: Status, duration: Option<StatusDuration>) -> bool {
    set_status_inner(status, duration, true)
}

/// Restores the signed-in user's prior status during plugin teardown (`on_disable`).
/// Enqueued without a plugin owner tag because `lifecycle` drops plugin-owned jobs immediately
/// after `on_disable`. Returns `true` iff queued.
pub(crate) fn restore_status_on_disable(status: Status) -> bool {
    set_status_inner(status, None, false)
}
