//! Lazy attachment for sound, voice, gateway, presence, experiments, and Wave 2 UI hooks.

use std::sync::atomic::{AtomicUsize, Ordering};

use phencord_hook::InlineHook;
use phencord_sigscan::PluginHookSigs;

use crate::plugins::api::HookCaps;

use super::audio_voice::{
    detour_call_idle_poll, detour_remote_volume, detour_send_sound_cmd, detour_voice_join_guard,
};
use super::client_actions::{
    detour_afk_disconnect, detour_afk_move, detour_message_alert, detour_select_channel,
    detour_voice_tick,
};
use super::double_click::os_double_click_ms;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::gateway::{gateway_event_hook, GATEWAY_EVENT_LAYOUT};
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
use super::gateway::detour_gateway_dispatch;
use super::presence::detour_presence_update_to_value;
use super::retry::SyncOutcome;
use super::wave2_ui::{
    detour_compute_mosaic_layout, detour_expand_roles, detour_translate_i18n,
};
use super::{
    DISCORD_ALLOC_FN, MOSAIC_ROW_GROW_FN, MOSAIC_SINGLE_ROW_FN, ORIG_AFK_DISCONNECT, ORIG_AFK_MOVE,
    ORIG_CALL_IDLE_POLL, ORIG_EXPAND_ROLES, ORIG_GATEWAY_DISPATCH, ORIG_MESSAGE_ALERT,
    ORIG_MOSAIC_LAYOUT, ORIG_PRESENCE_UPDATE, ORIG_REMOTE_VOLUME, ORIG_SELECT_CHANNEL,
    ORIG_SOUND_CMD_SEND, ORIG_TRANSLATE_I18N, ORIG_VOICE_JOIN_GUARD, ORIG_VOICE_TICK,
    STREAMER_GET_FN, STREAMER_SET_FN,
};

/// Attaches `detour` at `rva` unless `slot` already holds a trampoline; records errors into
/// `outcome` and returns whether `slot` now holds a trampoline.
///
/// # Safety
/// `rva` must be a validated entry of a function whose ABI matches `detour` (with `sret` exposed
/// as the first argument when `sret` is set).
pub(super) unsafe fn attach_once(
    base_live: usize,
    rva: Option<u64>,
    detour: usize,
    slot: &AtomicUsize,
    sret: bool,
    outcome: &mut SyncOutcome,
) -> bool {
    if slot.load(Ordering::Acquire) == 0 {
        if let Some(rva) = rva {
            let addr = base_live.wrapping_add(rva as usize);
            // SAFETY: Upheld by the caller; the trampoline is published before the patch.
            let hook = unsafe {
                if sret {
                    InlineHook::attach_sret_into(addr, detour, slot)
                } else {
                    InlineHook::attach_into(addr, detour, slot)
                }
            };
            match hook {
                Ok(h) => {
                    let _ = h.leak();
                }
                Err(e) => {
                    outcome.record_hook_error(&e);
                    log::warn!("plugin_bus: failed to hook rva={rva:#x}: {e}");
                }
            }
        }
    }
    slot.load(Ordering::Acquire) != 0
}

/// Attaches a mid-function `handler` at `rva` unless `slot` already holds a stub; records errors
/// into `outcome` and returns whether `slot` now holds a stub.
///
/// # Safety
/// `rva` must be a validated hook site whose displaced instructions `handler` may replace.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn attach_mid_once(
    base_live: usize,
    rva: Option<u64>,
    handler: phencord_hook::x64::MidHandler,
    slot: &AtomicUsize,
    outcome: &mut SyncOutcome,
) -> bool {
    if slot.load(Ordering::Acquire) == 0 {
        if let Some(rva) = rva {
            let addr = base_live.wrapping_add(rva as usize);
            // SAFETY: Upheld by the caller; the stub is published before the patch.
            match unsafe { InlineHook::attach_mid_into(addr, handler, slot) } {
                Ok(h) => {
                    let _ = h.leak();
                }
                Err(e) => {
                    outcome.record_hook_error(&e);
                    log::warn!("plugin_bus: failed to hook rva={rva:#x}: {e}");
                }
            }
        }
    }
    slot.load(Ordering::Acquire) != 0
}

pub(super) unsafe fn attach_plugin_hooks(
    base_live: usize,
    ph: &PluginHookSigs,
    missing: HookCaps,
) -> (HookCaps, SyncOutcome) {
    let mut newly_attached = HookCaps::NONE;
    let mut outcome = SyncOutcome::default();

    if missing.contains(HookCaps::SOUND) {
        // SAFETY: `sound_cmd_send` is a validated `sret` entry matching `detour_send_sound_cmd`.
        if unsafe {
            attach_once(
                base_live,
                ph.sound_cmd_send_rva,
                detour_send_sound_cmd as *const () as usize,
                &ORIG_SOUND_CMD_SEND,
                true,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::SOUND);
            log::info!("plugin_bus: lazily attached SOUND hook (send_sound_cmd)");
        }
    }

    if missing.contains(HookCaps::VOICE_VOLUME) {
        let c = &ph.client;
        // SAFETY: `remote_volume` is a validated `sret` entry matching `detour_remote_volume`.
        if unsafe {
            attach_once(
                base_live,
                c.remote_volume_rva,
                detour_remote_volume as *const () as usize,
                &ORIG_REMOTE_VOLUME,
                true,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::VOICE_VOLUME);
            log::info!("plugin_bus: lazily attached VOICE_VOLUME hook (remote_volume)");
        }
    }

    if missing.contains(HookCaps::CALL_IDLE) {
        // SAFETY: `call_idle_poll` is a validated entry matching `detour_call_idle_poll`.
        let poll_ok = unsafe {
            attach_once(
                base_live,
                ph.call_idle_poll_rva,
                detour_call_idle_poll as *const () as usize,
                &ORIG_CALL_IDLE_POLL,
                false,
                &mut outcome,
            )
        };
        let c = &ph.client;
        // SAFETY: Both AFK bodies are validated entries returning nothing; the detours forward
        // six argument words.
        let afk = unsafe {
            (
                attach_once(
                    base_live,
                    c.afk_move_rva,
                    detour_afk_move as *const () as usize,
                    &ORIG_AFK_MOVE,
                    false,
                    &mut outcome,
                ),
                attach_once(
                    base_live,
                    c.afk_disconnect_rva,
                    detour_afk_disconnect as *const () as usize,
                    &ORIG_AFK_DISCONNECT,
                    false,
                    &mut outcome,
                ),
            )
        };
        let move_ok = c.afk_move_rva.is_none() || afk.0;
        let disc_ok = c.afk_disconnect_rva.is_none() || afk.1;
        if poll_ok && move_ok && disc_ok {
            newly_attached = newly_attached.union(HookCaps::CALL_IDLE);
            log::info!(
                "plugin_bus: lazily attached CALL_IDLE hooks (call_idle_poll, afk_move={}, afk_disconnect={})",
                afk.0,
                afk.1
            );
        } else {
            log::warn!(
                "plugin_bus: CALL_IDLE hooks incomplete (poll_ok={poll_ok}, move_ok={move_ok}, disc_ok={disc_ok}); keeping CALL_IDLE pending"
            );
        }
    }

    if missing.contains(HookCaps::GATEWAY) {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let gateway_site = ph
            .gateway_dispatch_rva
            .filter(|_| ph.gateway_event_layout.is_some());
        *GATEWAY_EVENT_LAYOUT
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ph.gateway_event_layout;
        // SAFETY: `gateway_dispatch` is a validated mid-function site matching `gateway_event_hook`.
        let attached = unsafe {
            attach_mid_once(
                base_live,
                gateway_site,
                gateway_event_hook,
                &ORIG_GATEWAY_DISPATCH,
                &mut outcome,
            )
        };
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        // SAFETY: `gateway_dispatch` is a validated entry matching `detour_gateway_dispatch`.
        let attached = unsafe {
            attach_once(
                base_live,
                ph.gateway_dispatch_rva,
                detour_gateway_dispatch as *const () as usize,
                &ORIG_GATEWAY_DISPATCH,
                false,
                &mut outcome,
            )
        };
        if attached {
            newly_attached = newly_attached.union(HookCaps::GATEWAY);
            log::info!("plugin_bus: lazily attached GATEWAY hook (dispatch_observer)");
        }
    }

    if missing.contains(HookCaps::VOICE_JOIN) {
        // SAFETY: `voice_join_guard` and `select_channel` are validated entries matching detours.
        let guard_ok = unsafe {
            attach_once(
                base_live,
                ph.voice_join_guard_rva,
                detour_voice_join_guard as *const () as usize,
                &ORIG_VOICE_JOIN_GUARD,
                false,
                &mut outcome,
            )
        };
        let rows = unsafe {
            attach_once(
                base_live,
                ph.client.select_channel_rva,
                detour_select_channel as *const () as usize,
                &ORIG_SELECT_CHANNEL,
                false,
                &mut outcome,
            )
        };
        if guard_ok && rows {
            if let Some(ms) = os_double_click_ms() {
                crate::plugins::voice_audio::set_double_click_threshold_ms(ms);
            }
            newly_attached = newly_attached.union(HookCaps::VOICE_JOIN);
            log::info!(
                "plugin_bus: lazily attached VOICE_JOIN hooks (voice_join_guard, select_channel)"
            );
        }
    }

    if missing.contains(HookCaps::EXPERIMENTS) {
        // Coordinates with `settings::visibility` so `is_page_visible` is hooked at most once even
        // on `2.0.101686+` where Settings already attached it at boot.
        // SAFETY: `experiments_page_vis_rva` is a validated `is_page_visible(u8, u64) -> u8` entry.
        match unsafe {
            crate::settings::ensure_is_page_visible_hook(base_live, ph.experiments_page_vis_rva)
        } {
            Ok(true) => {
                newly_attached = newly_attached.union(HookCaps::EXPERIMENTS);
                log::info!("plugin_bus: lazily activated EXPERIMENTS hook (shared is_page_visible)");
            }
            Ok(false) => {}
            Err(e) => {
                outcome.record_hook_error(&e);
                log::warn!("plugin_bus: failed to hook experiments is_page_visible: {e}");
            }
        }
    }

    if missing.contains(HookCaps::PRESENCE) {
        // SAFETY: `ph.presence_loop` was located in the same live image as every other RVA in `ph`.
        let loop_outcome =
            unsafe { super::presence_loop::attach_presence_loop(base_live, &ph.presence_loop) };
        outcome.merge(loop_outcome);
        // SAFETY: `PresenceUpdate::to_value` is a validated `sret` entry matching detour.
        let update_ok = unsafe {
            attach_once(
                base_live,
                ph.presence_update_rva,
                detour_presence_update_to_value as *const () as usize,
                &ORIG_PRESENCE_UPDATE,
                true,
                &mut outcome,
            )
        };
        if update_ok && !loop_outcome.busy && !loop_outcome.failed {
            newly_attached = newly_attached.union(HookCaps::PRESENCE);
            log::info!(
                "plugin_bus: lazily attached PRESENCE hooks (PresenceUpdate::to_value + loop)"
            );
        } else if update_ok {
            log::warn!(
                "plugin_bus: PRESENCE loop hooks incomplete (busy={}, failed={}); keeping PRESENCE pending",
                loop_outcome.busy,
                loop_outcome.failed
            );
        }
    }

    if missing.contains(HookCaps::EXPAND_ROLES) {
        // SAFETY: `compute_visible_roles` is a validated `sret` entry matching `detour_expand_roles`.
        if unsafe {
            attach_once(
                base_live,
                ph.expand_roles_rva,
                detour_expand_roles as *const () as usize,
                &ORIG_EXPAND_ROLES,
                true,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::EXPAND_ROLES);
            log::info!("plugin_bus: lazily attached EXPAND_ROLES hook (compute_visible_roles)");
        }
    }

    if missing.contains(HookCaps::LOADING_QUOTES) {
        // SAFETY: `translate_static` is a validated `sret` entry matching `detour_translate_i18n`.
        if unsafe {
            attach_once(
                base_live,
                ph.translate_i18n_rva,
                detour_translate_i18n as *const () as usize,
                &ORIG_TRANSLATE_I18N,
                true,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::LOADING_QUOTES);
            log::info!("plugin_bus: lazily attached LOADING_QUOTES hook (translate_i18n)");
        }
    }

    if missing.contains(HookCaps::NO_MOSAIC) {
        if let (Some(layout_rva), Some(grow_rva)) = (ph.mosaic_layout_rva, ph.mosaic_row_grow_rva) {
            if let Some(single_rva) = ph.mosaic_single_row_rva {
                if MOSAIC_SINGLE_ROW_FN.load(Ordering::Acquire) == 0 {
                    let single_addr = base_live.wrapping_add(single_rva as usize);
                    if let Ok(caller) = phencord_hook::sret_caller(single_addr) {
                        MOSAIC_SINGLE_ROW_FN.store(caller, Ordering::Release);
                    }
                }
            }
            if MOSAIC_ROW_GROW_FN.load(Ordering::Acquire) == 0 {
                MOSAIC_ROW_GROW_FN
                    .store(base_live.wrapping_add(grow_rva as usize), Ordering::Release);
            }
            let can_build_row = MOSAIC_SINGLE_ROW_FN.load(Ordering::Acquire) != 0
                || DISCORD_ALLOC_FN.load(Ordering::Acquire) != 0;
            if can_build_row && MOSAIC_ROW_GROW_FN.load(Ordering::Acquire) != 0 {
                // SAFETY: `compute_mosaic_layout` is a validated `sret` entry matching detour.
                let _ = unsafe {
                    attach_once(
                        base_live,
                        Some(layout_rva),
                        detour_compute_mosaic_layout as *const () as usize,
                        &ORIG_MOSAIC_LAYOUT,
                        true,
                        &mut outcome,
                    )
                };
            }
        }
        if ORIG_MOSAIC_LAYOUT.load(Ordering::Acquire) != 0 {
            newly_attached = newly_attached.union(HookCaps::NO_MOSAIC);
            log::info!("plugin_bus: lazily attached NO_MOSAIC hook (compute_mosaic_layout)");
        }
    }

    if missing.contains(HookCaps::MESSAGE_ALERT) {
        // SAFETY: `message_alert` is a validated `sret` entry matching `detour_message_alert`.
        if unsafe {
            attach_once(
                base_live,
                ph.client.message_alert_rva,
                detour_message_alert as *const () as usize,
                &ORIG_MESSAGE_ALERT,
                true,
                &mut outcome,
            )
        } {
            newly_attached = newly_attached.union(HookCaps::MESSAGE_ALERT);
            log::info!("plugin_bus: lazily attached MESSAGE_ALERT hook (message_alert)");
        }
    }

    if missing.contains(HookCaps::STREAMER_MODE) {
        let c = &ph.client;
        if let (Some(set), Some(get)) = (c.streamer_set_rva, c.streamer_get_rva) {
            STREAMER_SET_FN.store(base_live.wrapping_add(set as usize), Ordering::Release);
            STREAMER_GET_FN.store(base_live.wrapping_add(get as usize), Ordering::Release);
            // SAFETY: `check_voice_sounds(app)` is a validated entry matching `detour_voice_tick`.
            if unsafe {
                attach_once(
                    base_live,
                    c.voice_tick_rva,
                    detour_voice_tick as *const () as usize,
                    &ORIG_VOICE_TICK,
                    false,
                    &mut outcome,
                )
            } {
                newly_attached = newly_attached.union(HookCaps::STREAMER_MODE);
                log::info!("plugin_bus: lazily attached STREAMER_MODE hook (check_voice_sounds)");
            }
        }
    }

    (newly_attached, outcome)
}
