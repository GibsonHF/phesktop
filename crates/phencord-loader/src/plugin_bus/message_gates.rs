//! Lazy detours for client jump confirmation gates (`NoUnblockToJump`), forum-post outgoing
//! serialization, and attachment upload-slot filename renaming (`AnonymiseFileNames`).

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use phencord_sigscan::PluginHookSigs;

use crate::plugins::api::HookCaps;

use super::install_plugin_hooks::attach_once;
use super::messages::detour_forum_post_to_value;
use super::retry::SyncOutcome;
use super::upload_report::{report_rename_failure, RenameFailure};
use super::{discord_alloc, ACTIVE_OUTGOING, DISCORD_ALLOC_FN, ORIG_PARSE_JSON_VALUE};

/// Fast-path gate flag for `HookCaps::CLIENT_GATES` subscribers.
pub(super) static ACTIVE_CLIENT_GATES: AtomicBool = AtomicBool::new(false);

pub(super) static ORIG_JUMP_GATE: AtomicUsize = AtomicUsize::new(0);
pub(super) static JUMP_CONFIRM_DEFER_FN: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_FORUM_POST_TO_VALUE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_UPLOAD_SLOT_REQ: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_UPLOAD_SLOT_REQ_ALT: AtomicUsize = AtomicUsize::new(0);

static UPLOAD_FILENAME_OFF: AtomicUsize = AtomicUsize::new(0);
static UPLOAD_RENAME_LOGGED: AtomicBool = AtomicBool::new(false);
static UPLOAD_STRING_FROM_FN: AtomicUsize = AtomicUsize::new(0);
static UPLOAD_VALUE_FROM_STR_FN: AtomicUsize = AtomicUsize::new(0);
static UPLOAD_MAP_INSERT_FN: AtomicUsize = AtomicUsize::new(0);
static UPLOAD_DROP_OPT_VAL_FN: AtomicUsize = AtomicUsize::new(0);
static UPLOAD_INSERT_RETURNS_FULL: AtomicBool = AtomicBool::new(false);
static UPLOAD_DROP_IS_BARE_VALUE: AtomicBool = AtomicBool::new(false);

/// `JumpGateDecision::Allowed` discriminant (`0 | (1 << 63)`).
const JUMP_DECISION_ALLOWED_TAG: u64 = 0x8000_0000_0000_0000;
const MAX_UPLOAD_FILENAME_BYTES: usize = 512;

/// Detour for `show_jump_gate_dialog(dialog_host, decision, confirm_data, confirm_vt, app) -> bool`.
///
/// When `NoUnblockToJump` is enabled, transfers ownership of the `Rc<dyn Fn(&mut App)>` jump
/// callback straight to Discord's `defer_confirm_cb(app, confirm_data, confirm_vt)` helper and
/// returns `1` (dialog suppressed) so the client jumps directly without showing the modal.
pub(super) unsafe extern "C" fn detour_jump_gate(
    dialog_host: usize,
    decision: usize,
    confirm_data: usize,
    confirm_vt: usize,
    app: usize,
) -> u8 {
    let tramp = ORIG_JUMP_GATE.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    if ACTIVE_CLIENT_GATES.load(Ordering::Relaxed)
        && crate::plugins::message_pipeline::is_no_unblock_to_jump_active()
    {
        let defer_addr = JUMP_CONFIRM_DEFER_FN.load(Ordering::Acquire);
        if defer_addr != 0
            && decision >= 0x10000
            && confirm_data >= 0x10000
            && confirm_vt >= 0x10000
            && app >= 0x10000
        {
            // SAFETY: `decision` is a live `&JumpGateDecision` borrowed from Discord for this call.
            let tag = unsafe { *(decision as *const u64) };
            if tag != JUMP_DECISION_ALLOWED_TAG {
                let deferred = panic::catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: `defer_addr` is the sigscan-verified `defer_confirm_cb(app, data, vt)`
                    // which consumes ownership of `(confirm_data, confirm_vt)` and schedules it via
                    // `App::defer` on the UI thread, avoiding double-borrow re-entrancy.
                    unsafe {
                        let defer_fn: unsafe extern "C" fn(usize, usize, usize) =
                            std::mem::transmute(defer_addr);
                        defer_fn(app, confirm_data, confirm_vt);
                    }
                }))
                .is_ok();
                if deferred {
                    return 1;
                }
            }
        }
    }
    // SAFETY: `ORIG_JUMP_GATE` was published by `attach_into` before patching `show_jump_gate_dialog`.
    let orig: unsafe extern "C" fn(usize, usize, usize, usize, usize) -> u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(dialog_host, decision, confirm_data, confirm_vt, app) }
}

/// Primary upload-slot request builder detour (`{ id, filename, file_size, is_clip, ... }`).
pub(super) unsafe extern "C" fn detour_upload_slot_req(
    sret: *mut u8,
    attachment: *const u8,
    id_ptr: *const u8,
    id_len: usize,
) -> *mut u8 {
    // SAFETY: Attached via `attach_sret_into` to the verified primary upload-slot builder.
    unsafe {
        handle_upload_slot(
            ORIG_UPLOAD_SLOT_REQ.load(Ordering::Acquire),
            sret,
            attachment,
            id_ptr,
            id_len,
        )
    }
}

/// Compact upload-slot request builder detour (`{ id, filename, file_size }`).
pub(super) unsafe extern "C" fn detour_upload_slot_req_alt(
    sret: *mut u8,
    attachment: *const u8,
    id_ptr: *const u8,
    id_len: usize,
) -> *mut u8 {
    // SAFETY: Attached via `attach_sret_into` to the verified sibling upload-slot builder.
    unsafe {
        handle_upload_slot(
            ORIG_UPLOAD_SLOT_REQ_ALT.load(Ordering::Acquire),
            sret,
            attachment,
            id_ptr,
            id_len,
        )
    }
}

/// Reads the original filename read-only from `attachment`, lets the original builder construct the
/// owned `serde_json::Map` in `sret`, then replaces `"filename"` inside `sret` using Discord's own
/// allocator helpers so `&PendingUpload` is never mutated and all allocations belong to Discord.
///
/// # Safety
/// `tramp` must be a published upload-slot builder trampoline and `sret`/`attachment`/`id_ptr` the
/// live arguments from Discord's upload-slot request path.
unsafe fn handle_upload_slot(
    tramp: usize,
    sret: *mut u8,
    attachment: *const u8,
    id_ptr: *const u8,
    id_len: usize,
) -> *mut u8 {
    if tramp == 0 {
        return sret;
    }
    let renamed = if crate::plugins::chat_input::is_anonymise_file_names_active() {
        panic::catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: `attachment` is a live `&PendingUpload` borrowed for this call.
            let Some(orig_name) = (unsafe { read_attachment_filename(attachment) }) else {
                report_rename_failure(RenameFailure::UnreadableName);
                return None;
            };
            crate::plugins::chat_input::anonymise_upload_filename(&orig_name)
        }))
        .unwrap_or_else(|_| {
            report_rename_failure(RenameFailure::Panicked);
            None
        })
    } else {
        None
    };

    // SAFETY: `tramp` matches the `sret`-normalized upload-slot builder signature.
    let orig: unsafe extern "C" fn(*mut u8, *const u8, *const u8, usize) -> *mut u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, attachment, id_ptr, id_len) };

    if let Some(new_name) = renamed {
        if !sret.is_null() {
            let replaced = panic::catch_unwind(AssertUnwindSafe(|| {
                // SAFETY: `orig` just initialized `sret` as a valid `serde_json::Map<String, Value>`.
                unsafe { replace_map_filename(sret, &new_name) }
            }));
            match replaced {
                Ok(Ok(())) => {
                    if !UPLOAD_RENAME_LOGGED.swap(true, Ordering::AcqRel) {
                        log::info!("anonymiseFileNames: renamed the first upload request");
                    }
                }
                Ok(Err(failure)) => report_rename_failure(failure),
                Err(_) => report_rename_failure(RenameFailure::Panicked),
            }
        }
    }
    sret
}

/// Reads `filename: String` (`{ cap, ptr, len }`) from `attachment + UPLOAD_FILENAME_OFF` read-only.
///
/// # Safety
/// `attachment` must be a valid pointer to Discord's `PendingUpload` struct for this call.
pub(super) unsafe fn read_attachment_filename(attachment: *const u8) -> Option<String> {
    let off = UPLOAD_FILENAME_OFF.load(Ordering::Acquire);
    if attachment.is_null() || (attachment as usize) < 0x10000 || off == 0 {
        return None;
    }
    // SAFETY: `off` was decoded from `upload_slot_req_rva`'s own `filename` field access.
    let raw = unsafe { (attachment.add(off) as *const [usize; 3]).read_unaligned() };
    let (cap, ptr, len) = (raw[0], raw[1], raw[2]);
    if len == 0 || len > MAX_UPLOAD_FILENAME_BYTES || len > cap || ptr < 0x10000 {
        return None;
    }
    // SAFETY: Validated non-null `String` bytes live for the duration of this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// Drops the displaced `Option<serde_json::Value>` returned by `Map::insert` (`+0`) or
/// `IndexMap::insert_full` (`+8`, after the leading `usize` index).
///
/// When `drop_is_bare_value` is `true`, `drop_fn` is `drop_in_place::<serde_json::Value>` rather
/// than `drop_in_place::<Option<Value>>`, so we skip dropping when the `Option::None` niche word
/// (`u64::MAX`) is present.
///
/// # Safety
/// `old_buf` must hold the live return value of `Map::insert` or `IndexMap::insert_full`, and
/// `drop_fn` must match `drop_is_bare_value`.
pub(super) unsafe fn drop_displaced_insert_value(
    old_buf: &mut [u64; 12],
    insert_returns_full: bool,
    drop_is_bare_value: bool,
    drop_fn: unsafe extern "C" fn(*mut u8),
) {
    let opt_word = usize::from(insert_returns_full);
    if drop_is_bare_value && old_buf[opt_word] == u64::MAX {
        return;
    }
    // SAFETY: `opt_word` skips the leading `usize` index for `insert_full` (pointing strictly at
    // `Option<Value>`), and `old_buf[opt_word] != u64::MAX` guarantees `Some(Value)` for bare drops.
    unsafe {
        drop_fn(old_buf.as_mut_ptr().add(opt_word).cast::<u8>());
    }
}

/// Replaces the `"filename"` entry in Discord's `serde_json::Map<String, Value>` at `map_ptr`
/// using Discord's own `String::from_str` (or `__rust_alloc`), `Value::from_str`, `Map::insert` /
/// `IndexMap::insert_full`, and the matching drop helper.
///
/// # Safety
/// `map_ptr` must point to an initialized Discord `serde_json::Map<String, Value>` (`0x48` bytes).
unsafe fn replace_map_filename(map_ptr: *mut u8, new_name: &str) -> Result<(), RenameFailure> {
    let str_from = UPLOAD_STRING_FROM_FN.load(Ordering::Acquire);
    let val_from_str = UPLOAD_VALUE_FROM_STR_FN.load(Ordering::Acquire);
    let map_insert = UPLOAD_MAP_INSERT_FN.load(Ordering::Acquire);
    let drop_opt_val = UPLOAD_DROP_OPT_VAL_FN.load(Ordering::Acquire);
    if val_from_str == 0 || map_insert == 0 || drop_opt_val == 0 {
        return Err(RenameFailure::MissingHelpers);
    }
    let insert_returns_full = UPLOAD_INSERT_RETURNS_FULL.load(Ordering::Acquire);
    let drop_is_bare_value = UPLOAD_DROP_IS_BARE_VALUE.load(Ordering::Acquire);

    #[repr(C, align(16))]
    struct AlignedBuf<const WORDS: usize>([u64; WORDS]);

    let mut key_buf = AlignedBuf::<4>([0; 4]);
    let mut val_buf = AlignedBuf::<10>([0; 10]);
    let mut old_buf = AlignedBuf::<12>([u64::MAX; 12]);

    // SAFETY: All targets were decoded from `upload_slot_req_rva` (or Discord's `__rust_alloc`
    // when `String::from` was inlined on `2.0.101686+`); `key_buf` (32B >= 24B `String`),
    // `val_buf` (80B >= 72B `Value`), and `old_buf` (96B >= 80B `(usize, Option<Value>)`) are
    // 16-byte aligned with headroom.
    unsafe {
        if str_from != 0 {
            call_sret_2(
                str_from,
                key_buf.0.as_mut_ptr().cast::<u8>(),
                b"filename".as_ptr() as usize,
                8,
            );
        } else {
            let Some(key_ptr) = discord_alloc(8, 1) else {
                return Err(RenameFailure::AllocFailed);
            };
            std::ptr::copy_nonoverlapping(b"filename".as_ptr(), key_ptr, 8);
            key_buf.0[0] = 8; // cap
            key_buf.0[1] = key_ptr as usize as u64; // ptr
            key_buf.0[2] = 8; // len
        }
        call_sret_2(
            val_from_str,
            val_buf.0.as_mut_ptr().cast::<u8>(),
            new_name.as_ptr() as usize,
            new_name.len(),
        );
        call_sret_3(
            map_insert,
            old_buf.0.as_mut_ptr().cast::<u8>(),
            map_ptr as usize,
            key_buf.0.as_mut_ptr() as usize,
            val_buf.0.as_mut_ptr() as usize,
        );
        let drop_fn: unsafe extern "C" fn(*mut u8) = std::mem::transmute(drop_opt_val);
        drop_displaced_insert_value(
            &mut old_buf.0,
            insert_returns_full,
            drop_is_bare_value,
            drop_fn,
        );
    }
    Ok(())
}

/// Calls an indirect-return (`sret`) function `(out, a0, a1)` matching x64 & AAPCS64 (`x8`).
///
/// # Safety
/// `f` must be a valid executable function matching `(sret, a0, a1)` and `out` properly sized.
unsafe fn call_sret_2(f: usize, out: *mut u8, a0: usize, a1: usize) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64 (`win64` and `sysv64`), hidden `sret` is argument 0.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize, usize) = std::mem::transmute(f);
        func(out, a0, a1);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, hidden `sret` is passed in `x8` and `(a0, a1)` in `(x0, x1)`.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            inout("x1") a1 => _,
            clobber_abi("C"),
        );
    }
}

/// Calls an indirect-return (`sret`) function `(out, a0, a1, a2)` matching x64 & AAPCS64 (`x8`).
///
/// # Safety
/// `f` must be a valid executable function matching `(sret, a0, a1, a2)` and `out` properly sized.
unsafe fn call_sret_3(f: usize, out: *mut u8, a0: usize, a1: usize, a2: usize) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: On x86_64 (`win64` and `sysv64`), hidden `sret` is argument 0.
    unsafe {
        let func: unsafe extern "C" fn(*mut u8, usize, usize, usize) = std::mem::transmute(f);
        func(out, a0, a1, a2);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: On AAPCS64, hidden `sret` is passed in `x8` and `(a0, a1, a2)` in `(x0, x1, x2)`.
    unsafe {
        std::arch::asm!(
            "blr {f}",
            f = in(reg) f,
            inout("x8") out => _,
            inout("x0") a0 => _,
            inout("x1") a1 => _,
            inout("x2") a2 => _,
            clobber_abi("C"),
        );
    }
}

/// Lazily attaches jump-gate, forum-post serializer, and upload-slot rename hooks only when an
/// enabled subscriber actually needs them.
///
/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
pub(super) unsafe fn sync_message_gate_hooks(
    base_live: usize,
    ph: &PluginHookSigs,
    want_jump_gate: bool,
    want_upload_slot: bool,
    outcome: &mut SyncOutcome,
) -> HookCaps {
    let mut newly_attached = HookCaps::NONE;
    let mg = &ph.message_gates;

    if want_jump_gate
        && crate::plugins::message_pipeline::is_no_unblock_to_jump_active()
        && ORIG_JUMP_GATE.load(Ordering::Acquire) == 0
        && mg.has_jump_gate()
    {
        if let Some(defer_rva) = mg.jump_confirm_defer_rva {
            JUMP_CONFIRM_DEFER_FN.store(base_live.wrapping_add(defer_rva as usize), Ordering::Release);
        }
        // SAFETY: `jump_gate_rva` is the verified `show_jump_gate_dialog` entry matching `detour_jump_gate`.
        if unsafe {
            attach_once(
                base_live,
                mg.jump_gate_rva,
                detour_jump_gate as *const () as usize,
                &ORIG_JUMP_GATE,
                false,
                outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::CLIENT_GATES);
            log::info!("plugin_bus: lazily attached CLIENT_GATES hook (jump_gate)");
        }
    }

    if ACTIVE_OUTGOING.load(Ordering::Acquire)
        && ORIG_PARSE_JSON_VALUE.load(Ordering::Acquire) != 0
        && ORIG_FORUM_POST_TO_VALUE.load(Ordering::Acquire) == 0
        && mg.forum_post_to_value_rva.is_some()
    {
        // SAFETY: `forum_post_to_value_rva` is a validated `sret` entry matching `detour_forum_post_to_value`.
        if unsafe {
            attach_once(
                base_live,
                mg.forum_post_to_value_rva,
                detour_forum_post_to_value as *const () as usize,
                &ORIG_FORUM_POST_TO_VALUE,
                true,
                outcome,
            )
        } {
            log::info!("plugin_bus: lazily attached OUTGOING_MESSAGE forum_post_to_value hook");
        }
    }

    let need_upload_attach = ORIG_UPLOAD_SLOT_REQ.load(Ordering::Acquire) == 0
        || (mg.upload_slot_req_alt_rva.is_some()
            && ORIG_UPLOAD_SLOT_REQ_ALT.load(Ordering::Acquire) == 0);
    let has_alloc = DISCORD_ALLOC_FN.load(Ordering::Acquire) != 0;
    if want_upload_slot && !mg.has_upload_slot_rename_with_alloc(has_alloc) {
        report_rename_failure(RenameFailure::NotLocated);
    }
    if want_upload_slot && mg.has_upload_slot_rename_with_alloc(has_alloc) && need_upload_attach {
        if let (Some(off), Some(vf), Some(mi), Some(dp)) = (
            mg.upload_filename_off,
            mg.upload_value_from_str_rva,
            mg.upload_map_insert_rva,
            mg.upload_drop_opt_val_rva,
        ) {
            UPLOAD_FILENAME_OFF.store(off, Ordering::Release);
            if let Some(sf) = mg.upload_string_from_rva {
                UPLOAD_STRING_FROM_FN.store(base_live.wrapping_add(sf as usize), Ordering::Release);
            }
            UPLOAD_VALUE_FROM_STR_FN.store(base_live.wrapping_add(vf as usize), Ordering::Release);
            UPLOAD_MAP_INSERT_FN.store(base_live.wrapping_add(mi as usize), Ordering::Release);
            UPLOAD_DROP_OPT_VAL_FN.store(base_live.wrapping_add(dp as usize), Ordering::Release);
            UPLOAD_INSERT_RETURNS_FULL.store(mg.upload_insert_returns_full, Ordering::Release);
            UPLOAD_DROP_IS_BARE_VALUE.store(mg.upload_drop_is_bare_value, Ordering::Release);
        }
        // SAFETY: `upload_slot_req_rva` is a validated `sret` entry matching `detour_upload_slot_req`.
        let primary_ok = unsafe {
            attach_once(
                base_live,
                mg.upload_slot_req_rva,
                detour_upload_slot_req as *const () as usize,
                &ORIG_UPLOAD_SLOT_REQ,
                true,
                outcome,
            )
        };
        if mg.upload_slot_req_alt_rva.is_some() {
            // SAFETY: `upload_slot_req_alt_rva` is the validated sibling `sret` upload-slot builder.
            let _ = unsafe {
                attach_once(
                    base_live,
                    mg.upload_slot_req_alt_rva,
                    detour_upload_slot_req_alt as *const () as usize,
                    &ORIG_UPLOAD_SLOT_REQ_ALT,
                    true,
                    outcome,
                )
            };
        }
        if primary_ok {
            log::info!("plugin_bus: lazily attached upload-slot filename rename hooks");
        }
        let all_attached = ORIG_UPLOAD_SLOT_REQ.load(Ordering::Acquire) != 0
            && (mg.upload_slot_req_alt_rva.is_none()
                || ORIG_UPLOAD_SLOT_REQ_ALT.load(Ordering::Acquire) != 0);
        if !all_attached && !outcome.busy {
            report_rename_failure(RenameFailure::NotAttached);
        }
        let spawn_ok = unsafe { super::upload_spawn::attach_upload_spawn(base_live, mg, outcome) };
        crate::plugins::chat_input::set_upload_toggle_ready(all_attached && spawn_ok);
    }

    newly_attached
}

#[cfg(test)]
pub(super) fn set_filename_off_for_tests(off: usize) {
    UPLOAD_FILENAME_OFF.store(off, Ordering::Release);
}

#[cfg(test)]
#[path = "tests_message_gates_detours.rs"]
mod tests;
