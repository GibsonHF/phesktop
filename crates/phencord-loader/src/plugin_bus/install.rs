//! Lazy capability synchronization, reversible code patches, and message/typing hook attachment.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::PoisonError;

use phencord_common::health::{self, HookState};
use phencord_hook::{HookError, InlineHook};
use phencord_sigscan::FakeNitroSigs;

use crate::plugins::api::HookCaps;

use super::install_plugin_hooks::{attach_once, attach_plugin_hooks};
use super::messages::{
    detour_create_message_to_value, detour_edit_message_poll, detour_from_str_message,
    detour_json_str_to_value, detour_json_str_to_value_indirect, detour_parse_json_value,
    detour_sched_message_to_value, detour_trigger_typing,
};
use super::retry::{clear_caps_retry, schedule_caps_retry, RetryOutcome, SyncOutcome};
use super::{
    set_active_caps, ACTIVE_ACCOUNTS, ATTACHED_CAPS, ATTACH_LOCK, LOADING_QUOTE_BRANCH_PATCHED,
    ORIG_CREATE_MSG_TO_VALUE, ORIG_EDIT_MSG_POLL, ORIG_FROM_STR_MESSAGE, ORIG_JSON_STR_TO_VALUE,
    ORIG_PARSE_JSON_VALUE, ORIG_SCHED_MSG_TO_VALUE, ORIG_TRIGGER_TYPING, PLUGIN_HOOK_TARGETS,
    TARGETS, TYPING_DOTS_ANIM_PATCHED, TYPING_DOTS_LEAF_ANIM_PATCHED,
};

pub(super) static DESIRED_CAPS: AtomicU32 = AtomicU32::new(0);
pub(super) static BUS_HEALTH_REPORTED: AtomicBool = AtomicBool::new(false);

/// Applies or restores a reversible in-memory [`phencord_sigscan::CodePatch`] lazily.
/// Never touches executable memory when `enable == false` and the patch was never applied.
unsafe fn sync_code_patch(
    base_live: usize,
    patch: &phencord_sigscan::CodePatch,
    patched_flag: &AtomicBool,
    enable: bool,
    label: &str,
    outcome: &mut SyncOutcome,
) -> bool {
    let currently_patched = patched_flag.load(Ordering::Acquire);
    if enable == currently_patched {
        return currently_patched;
    }
    let addr = base_live.wrapping_add(patch.rva as usize);
    let expected = if enable {
        patch.orig_bytes.as_slice()
    } else {
        patch.patch_bytes.as_slice()
    };
    let next = if enable {
        patch.patch_bytes.as_slice()
    } else {
        patch.orig_bytes.as_slice()
    };
    // SAFETY: `base_live + patch.rva` is a validated code address registered via `unsafe init_plugin_hooks`.
    let live = unsafe { std::slice::from_raw_parts(addr as *const u8, expected.len()) };
    if live != expected {
        log::warn!(
            "plugin_bus: {label} bytes mismatch at rva={:#x}, skipping patch toggle (enable={enable})",
            patch.rva
        );
        outcome.failed = true;
        return currently_patched;
    }
    // SAFETY: Live bytes matched `expected` and `patch_bytes` handles W^X/thread-park/icache.
    match unsafe { phencord_hook::patch_bytes(addr, next) } {
        Ok(_) => {
            patched_flag.store(enable, Ordering::Release);
            log::info!(
                "plugin_bus: {} {label} at rva={:#x}",
                if enable { "applied" } else { "restored" },
                patch.rva
            );
            enable
        }
        Err(HookError::Busy { .. }) => {
            outcome.busy = true;
            log::warn!(
                "plugin_bus: {label} busy at rva={:#x} (enable={enable}), will retry",
                patch.rva
            );
            currently_patched
        }
        Err(e) => {
            outcome.failed = true;
            log::warn!(
                "plugin_bus: failed to toggle {label} at rva={:#x}: {e}",
                patch.rva
            );
            currently_patched
        }
    }
}

/// Hooks to attach for `needed`. Incoming plugins (`FakeNitro` aside) change only what other users
/// wrote, so they also get the Gateway observer, which then reads `READY` for the signed-in accounts.
pub(super) fn hooks_for(needed: HookCaps, incoming_plugins: bool) -> HookCaps {
    if incoming_plugins {
        needed.union(HookCaps::GATEWAY)
    } else {
        needed
    }
}

/// Lazily attaches ONLY the native hooks requested by `needed` that are not already attached.
///
/// Only touches targets previously validated and registered via `unsafe` `init` / `init_plugin_hooks`.
/// Transient `HookError::Busy` errors trigger a bounded background retry and surface in `health`.
pub fn ensure_caps(needed: HookCaps) {
    let _attach_guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    DESIRED_CAPS.store(needed.0, Ordering::Release);
    if sync_caps_locked(needed, false) == RetryOutcome::Busy {
        schedule_caps_retry();
    } else {
        clear_caps_retry();
    }
}

/// Re-applies the latest desired capabilities from the bounded background retry worker.
pub(super) fn retry_desired_caps(is_final: bool) -> RetryOutcome {
    let _attach_guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let desired = HookCaps(DESIRED_CAPS.load(Ordering::Acquire));
    sync_caps_locked(desired, is_final)
}

/// Synchronizes active capability flags, reversible code patches, and lazy hooks.
/// Caller MUST hold `ATTACH_LOCK` so `DESIRED_CAPS`, active flags, and retry state stay ordered.
fn sync_caps_locked(needed: HookCaps, is_final_retry: bool) -> RetryOutcome {
    // Preserve every capability required by currently active native plugins so partial callers
    // (such as `FakeNitro` asking only for its shared message hooks) never wipe other flags or
    // restore active reversible patches.
    let effective_needed = needed.union(crate::plugins::active_caps());
    set_active_caps(effective_needed);
    // `needed` also carries `FakeNitro`'s message caps; only native incoming plugins need accounts.
    let incoming_plugins = crate::plugins::has_active_cap(HookCaps::INCOMING_MESSAGE);
    ACTIVE_ACCOUNTS.store(incoming_plugins, Ordering::Release);
    let (badge_busy, badge_failed) = crate::system_badge::sync_active(
        effective_needed.contains(HookCaps::SYSTEM_BADGE),
        is_final_retry,
    );
    crate::open_in_app::sync_active(effective_needed.contains(HookCaps::OPEN_URL));
    crate::ui_tap::sync(effective_needed.contains(HookCaps::UI));
    let want_os_notif_sound = crate::plugins::notifications_state::is_one_ping_per_dm_enabled()
        || crate::plugins::voice_audio::notification_volume_state().enabled;
    super::mac_notifications::sync_active(want_os_notif_sound);

    let ph_targets = {
        let guard = PLUGIN_HOOK_TARGETS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.as_ref().map(|t| (t.base_live, t.sigs.clone()))
    };

    let mut bus_outcome = SyncOutcome::default();

    // Sync reversible Wave 2 code patches (strictly lazy: zero memory writes if never enabled).
    if let Some((base_live, ref ph)) = ph_targets {
        let want_no_typing_anim = effective_needed.contains(HookCaps::TYPING_ANIMATION);
        let mut any_typing_patched = false;
        if let Some(ref patch) = ph.typing_dots_anim_patch {
            // SAFETY: `ph` was validated and registered via `unsafe init_plugin_hooks`.
            if unsafe {
                sync_code_patch(
                    base_live,
                    patch,
                    &TYPING_DOTS_ANIM_PATCHED,
                    want_no_typing_anim,
                    "typing_dots_anim_patch",
                    &mut bus_outcome,
                )
            } {
                any_typing_patched = true;
            }
        }
        if let Some(ref patch) = ph.typing_dots_leaf_anim_patch {
            // SAFETY: `ph` was validated and registered via `unsafe init_plugin_hooks`.
            if unsafe {
                sync_code_patch(
                    base_live,
                    patch,
                    &TYPING_DOTS_LEAF_ANIM_PATCHED,
                    want_no_typing_anim,
                    "typing_dots_leaf_anim_patch",
                    &mut bus_outcome,
                )
            } {
                any_typing_patched = true;
            }
        }
        if any_typing_patched {
            ATTACHED_CAPS.fetch_or(HookCaps::TYPING_ANIMATION.0, Ordering::AcqRel);
        } else {
            ATTACHED_CAPS.fetch_and(!HookCaps::TYPING_ANIMATION.0, Ordering::AcqRel);
        }

        let want_loading_quotes = effective_needed.contains(HookCaps::LOADING_QUOTES);
        if let Some(ref patch) = ph.loading_quote_branch_patch {
            // SAFETY: `ph` was validated and registered via `unsafe init_plugin_hooks`.
            let _ = unsafe {
                sync_code_patch(
                    base_live,
                    patch,
                    &LOADING_QUOTE_BRANCH_PATCHED,
                    want_loading_quotes,
                    "loading_quote_branch_patch",
                    &mut bus_outcome,
                )
            };
        }

        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        // SAFETY: `ph` was validated and registered via `unsafe init_plugin_hooks`.
        unsafe {
            super::ghost_keep::sync_ghost_hook(base_live, ph, &mut bus_outcome);
            super::invites_paused::sync_invites_hook(base_live, ph, &mut bus_outcome);
            super::hidden_channels::sync_hidden_channels_hook(base_live, ph, &mut bus_outcome);
            super::better_folders::sync_better_folders_hook(base_live, ph, &mut bus_outcome);
            super::profile_theme::sync_profile_theme_hook(base_live, ph, &mut bus_outcome);
            super::friend_rows::sync_friend_rows_hook(base_live, ph, &mut bus_outcome);
        }

        // SAFETY: `ph` was validated and registered via `unsafe init_plugin_hooks`.
        unsafe {
            super::avatar_zoom::sync_avatar_zoom(base_live, ph, &mut bus_outcome);
        }

        // Sync per-plugin composer & client-gate detours (strictly lazy: each detour attaches
        // only when its own plugin is active, even when sibling plugins share a HookCaps bit).
        if effective_needed.contains(HookCaps::PICKER_SEND)
            || effective_needed.contains(HookCaps::CLIENT_GATES)
        {
            // SAFETY: `ph.composer` was validated and registered via `unsafe init_plugin_hooks`.
            let composer_attached = unsafe {
                super::composer_hooks::sync_composer_hooks(
                    base_live,
                    &ph.composer,
                    effective_needed,
                    &mut bus_outcome,
                )
            };
            if !composer_attached.is_empty() {
                ATTACHED_CAPS.fetch_or(composer_attached.0, Ordering::AcqRel);
            }
        }
    }

    let already = HookCaps(ATTACHED_CAPS.load(Ordering::Acquire));
    let missing = HookCaps(hooks_for(effective_needed, incoming_plugins).0 & !already.0);
    let want_jump_gate = effective_needed.contains(HookCaps::CLIENT_GATES)
        && crate::plugins::message_pipeline::is_no_unblock_to_jump_active();
    let want_upload_slot = crate::plugins::chat_input::is_anonymise_file_names_active();
    let want_forum_post = effective_needed.contains(HookCaps::OUTGOING_MESSAGE);
    if !missing.is_empty() || want_jump_gate || want_upload_slot || want_forum_post {
        let targets = {
            let guard = TARGETS.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|t| (t.base_live, t.sigs.clone()))
        };

        let mut newly_attached = HookCaps::NONE;

        if !missing.is_empty() {
            if let Some((base_live, sigs)) = targets {
                // SAFETY: `targets` were registered via `unsafe init` with validated Discord Phoenix RVAs.
                let (attached, outcome) =
                    unsafe { attach_message_and_typing_hooks(base_live, &sigs, missing) };
                newly_attached = newly_attached.union(attached);
                bus_outcome.merge(outcome);
            }
        }

        if let Some((base_live, ph)) = ph_targets {
            if !missing.is_empty() {
                // SAFETY: `ph_targets` were registered via `unsafe init_plugin_hooks` with validated RVAs.
                let (attached, outcome) = unsafe { attach_plugin_hooks(base_live, &ph, missing) };
                newly_attached = newly_attached.union(attached);
                bus_outcome.merge(outcome);
            }
            // SAFETY: `ph_targets` were registered via `unsafe init_plugin_hooks` with validated RVAs.
            let mg_attached = unsafe {
                super::message_gates::sync_message_gate_hooks(
                    base_live,
                    &ph,
                    want_jump_gate,
                    want_upload_slot,
                    &mut bus_outcome,
                )
            };
            newly_attached = newly_attached.union(mg_attached);
        }

        if !newly_attached.is_empty() {
            ATTACHED_CAPS.fetch_or(newly_attached.0, Ordering::AcqRel);
        }
    }

    if bus_outcome.busy && !is_final_retry {
        BUS_HEALTH_REPORTED.store(true, Ordering::Release);
        health::set_subsystem(
            "plugin_bus",
            HookState::Pending,
            "retrying busy hooks/patches",
        );
    } else if bus_outcome.busy || bus_outcome.failed {
        BUS_HEALTH_REPORTED.store(true, Ordering::Release);
        let detail = if bus_outcome.busy {
            "busy hook/patch retries exhausted"
        } else {
            "hook or code patch failed"
        };
        health::set_subsystem("plugin_bus", HookState::Failed, detail);
        if bus_outcome.busy {
            log::warn!("plugin_bus: {detail}; live hook state may diverge from config");
        }
    } else if BUS_HEALTH_REPORTED.load(Ordering::Acquire) {
        health::set_subsystem("plugin_bus", HookState::Active, "hooks and patches synced");
    }

    let any_busy = bus_outcome.busy || badge_busy;
    let any_failed = bus_outcome.failed || badge_failed;
    if any_busy && !is_final_retry {
        RetryOutcome::Busy
    } else if any_busy || any_failed {
        RetryOutcome::Failed
    } else {
        RetryOutcome::Synced
    }
}

unsafe fn attach_message_and_typing_hooks(
    base_live: usize,
    sigs: &FakeNitroSigs,
    missing: HookCaps,
) -> (HookCaps, SyncOutcome) {
    let mut newly_attached = HookCaps::NONE;
    let mut outcome = SyncOutcome::default();

    if missing.contains(HookCaps::OUTGOING_MESSAGE)
        && sigs.parse_json_value_rva.is_some()
        && (sigs.create_message_to_value_rva.is_some() || sigs.sched_message_to_value_rva.is_some())
    {
        // SAFETY: `parse_json_value` is a validated `sret` entry matching detour.
        let parse_ok = unsafe {
            attach_once(
                base_live,
                sigs.parse_json_value_rva,
                detour_parse_json_value as *const () as usize,
                &ORIG_PARSE_JSON_VALUE,
                true,
                &mut outcome,
            )
        };
        if parse_ok {
            // SAFETY: `create_message_to_value` and `sched_message_to_value` are validated `sret` entries.
            let create_attached = unsafe {
                attach_once(
                    base_live,
                    sigs.create_message_to_value_rva,
                    detour_create_message_to_value as *const () as usize,
                    &ORIG_CREATE_MSG_TO_VALUE,
                    true,
                    &mut outcome,
                )
            };
            let sched_attached = unsafe {
                attach_once(
                    base_live,
                    sigs.sched_message_to_value_rva,
                    detour_sched_message_to_value as *const () as usize,
                    &ORIG_SCHED_MSG_TO_VALUE,
                    true,
                    &mut outcome,
                )
            };
            let create_ok = sigs.create_message_to_value_rva.is_none() || create_attached;
            let sched_ok = sigs.sched_message_to_value_rva.is_none() || sched_attached;
            let any_sender = create_attached || sched_attached;
            if create_ok && sched_ok && any_sender {
                newly_attached = newly_attached.union(HookCaps::OUTGOING_MESSAGE);
                log::info!(
                    "plugin_bus: lazily attached OUTGOING_MESSAGE hooks (parse_json, create_msg, sched_msg)"
                );
            } else {
                log::warn!(
                    "plugin_bus: OUTGOING_MESSAGE hooks partially failed (create_ok={create_ok}, sched_ok={sched_ok})"
                );
            }
        }
    }

    if missing.contains(HookCaps::EDIT_MESSAGE)
        && sigs.edit_message_poll_rva.is_some()
        && sigs.json_str_to_value_rva.is_some()
    {
        let json_detour = if sigs.json_str_to_value_indirect {
            detour_json_str_to_value_indirect as *const () as usize
        } else {
            detour_json_str_to_value as *const () as usize
        };
        // SAFETY: `json_str_to_value` is a validated `sret` entry matching direct or indirect detour.
        let json_ok = unsafe {
            attach_once(
                base_live,
                sigs.json_str_to_value_rva,
                json_detour,
                &ORIG_JSON_STR_TO_VALUE,
                true,
                &mut outcome,
            )
        };
        if json_ok {
            if ORIG_EDIT_MSG_POLL.load(Ordering::Acquire) == 0 {
                if let Some(rva) = sigs.edit_message_poll_rva {
                    let addr = base_live.wrapping_add(rva as usize);
                    // SAFETY: `addr` is a validated `edit_message_poll` entry; trampoline published before patch.
                    match unsafe { attach_edit_message_poll(addr) } {
                        Ok(h) => {
                            let _ = h.leak();
                        }
                        Err(e) => {
                            outcome.record_hook_error(&e);
                            log::warn!("plugin_bus: edit_message_poll hook failed: {e}");
                        }
                    }
                }
            }
            if ORIG_EDIT_MSG_POLL.load(Ordering::Acquire) != 0 {
                newly_attached = newly_attached.union(HookCaps::EDIT_MESSAGE);
                log::info!("plugin_bus: lazily attached EDIT_MESSAGE hooks (json_str, edit_msg)");
            } else {
                log::warn!("plugin_bus: EDIT_MESSAGE hook attach failed for edit_message_poll");
            }
        }
    }

    if missing.contains(HookCaps::INCOMING_MESSAGE) {
        // SAFETY: `from_str_message` is a validated `sret` entry matching detour.
        if unsafe {
            attach_once(
                base_live,
                sigs.from_str_message_rva,
                detour_from_str_message as *const () as usize,
                &ORIG_FROM_STR_MESSAGE,
                true,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::INCOMING_MESSAGE);
            log::info!("plugin_bus: lazily attached INCOMING_MESSAGE hook (msg_in)");
        }
    }

    if missing.contains(HookCaps::TYPING) {
        // SAFETY: `trigger_typing` is a validated entry matching detour.
        if unsafe {
            attach_once(
                base_live,
                sigs.trigger_typing_rva,
                detour_trigger_typing as *const () as usize,
                &ORIG_TRIGGER_TYPING,
                false,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::TYPING);
            log::info!("plugin_bus: lazily attached TYPING hook (trigger_typing)");
        }
    }

    (newly_attached, outcome)
}

/// Attaches [`detour_edit_message_poll`] at `addr`. The poll returns `Poll<Result<..>>` through
/// the indirect-result register (`x8` on arm64, a hidden first argument on x86-64). The `sret`
/// hook hands `x8` to the detour as its first argument and restores it for the trampoline; a
/// plain hook would let the Rust detour clobber `x8` before Discord's poll writes its result.
///
/// # Safety
/// `addr` must be the entry of the located `edit_message_poll` function.
unsafe fn attach_edit_message_poll(addr: usize) -> phencord_hook::Result<InlineHook> {
    // SAFETY: the caller passes the `edit_message_poll` entry; `attach_sret_into` publishes the
    // trampoline into `ORIG_EDIT_MSG_POLL` before it patches the prologue.
    unsafe {
        InlineHook::attach_sret_into(
            addr,
            detour_edit_message_poll as *const () as usize,
            &ORIG_EDIT_MSG_POLL,
        )
    }
}

#[cfg(test)]
pub(super) mod tests;
