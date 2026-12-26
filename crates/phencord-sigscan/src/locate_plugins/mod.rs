//! Cross-platform (`aarch64` & `x86_64`) signature locators for native Phencord plugins:
//! - Sound command dispatcher (`SecretRingToneEnabler`, `NotificationVolume`, `OnePingPerDM`)
//! - Client functions behind the sound, voice and account plugins (`client_actions`)
//! - Call idle auto-disconnect future poll (`DisableCallIdle`)
//! - Wildcard Gateway dispatch observer (`RelationshipNotifier`, `VcNarrator`, `CallTimer`, etc.)
//! - Wave 2 UI hooks: `AlwaysExpandRoles`, `NoTypingAnimation`, `LoadingQuotes`, `NoMosaic`
//! - Presence loop (`CustomIdle`, forced presence publish)
//! - Telemetry upload futures (`NoTrack`)

mod audio_voice;
mod avatar_zoom;
#[cfg(test)]
mod tests_avatar_zoom;
mod client_actions;
#[cfg(test)]
mod client_actions_tests;
mod composer_decode;
mod composer_hooks;
mod composer_offsets;
mod gateway_event;
mod friend_rows;
mod ghost_alive;
mod ghost_persist;
mod profile_body;
mod better_folders;
mod hidden_channels;
mod invites_paused;
#[cfg(test)]
mod tests_better_folders;
#[cfg(test)]
mod tests_gateway_event;
#[cfg(test)]
mod tests_hidden_channels;
#[cfg(test)]
mod tests_invites_paused;
pub use avatar_zoom::{AvatarZoomSigs, FloatLoadSite};
pub use better_folders::BetterFolderSigs;
pub use hidden_channels::HiddenChannelSigs;
pub use gateway_event::{EventReg, GatewayEventLayout};
mod message_gates;
#[cfg(test)]
mod tests_message_gates;
#[cfg(test)]
mod tests_message_gates_extra;
mod upload_slots;
mod upload_tiles;
mod presence;
mod presence_update;
#[cfg(test)]
mod presence_tests;
mod taskbar_badge;
mod telemetry;
#[cfg(test)]
mod tests;
mod ui_quotes_mosaic;
mod ui_roles_typing;

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::image::{BinaryImage, CodeRef};
use crate::imports::import_slots;
use crate::locate_settings::VisibilityGuardSig;

pub(crate) use client_actions::ClientActionAnchors;
pub use client_actions::ClientActionSigs;
pub(crate) use composer_hooks::ComposerHookAnchors;
pub use composer_hooks::ComposerHookSigs;
pub(crate) use message_gates::{locate_message_gates, MessageGateAnchors};
pub use message_gates::MessageGateSigs;
pub use presence::PresenceLoopSigs;
pub(crate) use presence_update::PresenceUpdateAnchors;
pub(crate) use taskbar_badge::anchor_vas as taskbar_badge_anchor_vas;
pub(crate) use telemetry::{locate_telemetry, TelemetryAnchors};
pub use telemetry::{PollSite, TelemetrySigs};

/// Reversible in-memory code patch located dynamically in the Discord Phoenix binary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodePatch {
    /// Instruction RVA relative to `base_va`.
    pub rva: u64,
    /// Original instruction bytes expected at `rva` before patching.
    pub orig_bytes: Vec<u8>,
    /// Replacement instruction bytes written when the feature is enabled.
    pub patch_bytes: Vec<u8>,
}

/// Dynamically located RVAs & patch sites powering native audio, voice, call, and Gateway plugins.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginHookSigs {
    /// Sound command channel sender `send_sound_cmd(sret, channel, cmd: *mut SoundCmd) -> sret`.
    /// Powers `SecretRingToneEnabler`, `NotificationVolume`, and `OnePingPerDM`.
    pub sound_cmd_send_rva: Option<u64>,
    /// Async `Future::poll(self, cx) -> Poll<()>` for `"call_idle_disconnect"`.
    /// Powers `DisableCallIdle`.
    pub call_idle_poll_rva: Option<u64>,
    /// Exact 9-argument wildcard Gateway observer dispatcher (`event_name`, `payload_json`).
    /// Powers `RelationshipNotifier`, `VcNarrator`, `CallTimer`, `UserVoiceShow`, etc.
    pub gateway_dispatch_rva: Option<u64>,
    #[serde(default)]
    pub gateway_event_layout: Option<GatewayEventLayout>,
    /// Voice channel join guard `should_skip_voice_join(window, channel_id, flag, app) -> bool`.
    /// Powers `VoiceChatDoubleClick` (`vcDoubleClick`).
    pub voice_join_guard_rva: Option<u64>,
    /// User Settings page visibility gate `is_page_visible(page: u8, flags: u64) -> bool`.
    /// Powers `Experiments` (unlocks Discord's native Experiments, Build Overrides, and Developer Options tabs).
    pub experiments_page_vis_rva: Option<u64>,
    /// Outbound Gateway `PresenceUpdate` serializer `to_value(sret, presence: &PresenceUpdate) -> sret`.
    /// Powers `CustomIdle`, `IgnoreActivities`, `AutoDndWhilePlaying`, and `GameActivityToggle`.
    pub presence_update_rva: Option<u64>,
    /// Profile popout roles slice/truncation builder
    /// `compute_visible_roles(sret, roles_ptr, roles_len, limit, width_f32, expanded_bool) -> sret`.
    /// Powers `AlwaysExpandRoles`.
    #[serde(default)]
    pub expand_roles_rva: Option<u64>,
    /// Reversible patch disabling `evaluate_animation` in chat typing dots (`TypingDots::render_dots`).
    /// Powers `NoTypingAnimation`.
    #[serde(default)]
    pub typing_dots_anim_patch: Option<CodePatch>,
    /// Reversible patch disabling `evaluate_animation` in avatar/list typing dots (`typing-dots-leaf`).
    /// Powers `NoTypingAnimation`.
    #[serde(default)]
    pub typing_dots_leaf_anim_patch: Option<CodePatch>,
    /// Native i18n static-string translator `translate_i18n(sret, key_ptr, key_len, hash, fallback) -> sret`.
    /// Powers `LoadingQuotes`.
    #[serde(default)]
    pub translate_i18n_rva: Option<u64>,
    /// Reversible branch patch in `LoadingView::render` routing all 58 loading quote slots through
    /// the plain-text `POLLS_MARKETING_EASTER_EGG_LOADING_LINE` `translate_i18n` call.
    /// Powers `LoadingQuotes`.
    #[serde(default)]
    pub loading_quote_branch_patch: Option<CodePatch>,
    /// Media attachment mosaic grid layout builder
    /// `compute_mosaic_layout(sret, ratios_ptr, ratios_len, max_width_f32) -> sret`.
    /// Powers `NoMosaic`.
    #[serde(default)]
    pub mosaic_layout_rva: Option<u64>,
    /// Single-item full-width mosaic row builder
    /// `build_single_item_row(sret, ctx: &SingleRowCtx) -> sret`.
    /// Used by `NoMosaic` to stack each attachment cleanly with Discord's own allocator.
    #[serde(default)]
    pub mosaic_single_row_rva: Option<u64>,
    /// `RawVec::<MosaicRow>::grow_one(raw_vec)` (`elem_size = 0x20`).
    /// Used by `NoMosaic` to grow the output `Vec<MosaicRow>` using Discord's own allocator.
    #[serde(default)]
    pub mosaic_row_grow_rva: Option<u64>,
    /// Import slots of `shell32!ShellExecuteW`, which the Windows client calls to open a link.
    /// Powers `OpenInApp` and `ReplaceGoogleSearch`. Empty on macOS and Linux.
    #[serde(default)]
    pub shell_execute_slot_rvas: Vec<u64>,
    /// Reversible patch in the Windows taskbar badge updater: `SetOverlayIcon` gets no icon.
    /// Powers `NoSystemBadge`. `None` on macOS and Linux.
    #[serde(default)]
    pub taskbar_overlay_patch: Option<CodePatch>,
    /// Reversible patch in the Windows tray icon choice: the unread icon becomes the plain one.
    /// Powers `NoSystemBadge`. `None` on macOS and Linux.
    #[serde(default)]
    pub tray_unread_patch: Option<CodePatch>,
    /// Idle task, activity report and presence publisher (`CustomIdle`, forced presence publish).
    #[serde(default)]
    pub presence_loop: PresenceLoopSigs,
    /// Message alerts, account switches, voice and streamer mode actions.
    #[serde(default)]
    pub client: ClientActionSigs,
    /// `/science`, `/beaker` and `/metrics/v2` upload futures. Powers `NoTrack`.
    #[serde(default)]
    pub telemetry: TelemetrySigs,
    /// Composer, picker, super-reaction, quick-reaction, and hover-bar hooks.
    #[serde(default)]
    pub composer: ComposerHookSigs,
    /// Jump confirmation gate, forum post serializer, and upload-slot request builders.
    #[serde(default)]
    pub message_gates: MessageGateSigs,
    #[serde(default)]
    pub ghost_alive_rva: Option<u64>,
    #[serde(default)]
    pub ghost_animate_gate_rva: Option<u64>,
    #[serde(default)]
    pub ghost_stash_rva: Option<u64>,
    #[serde(default)]
    pub ghost_restore_rva: Option<u64>,
    #[serde(default)]
    pub ghost_reserve_slot_rva: Option<u64>,
    #[serde(default)]
    pub ghost_row_id_off: Option<u32>,
    #[serde(default)]
    pub invites_paused_rva: Option<u64>,
    #[serde(default)]
    pub hidden_channels: Option<HiddenChannelSigs>,
    #[serde(default)]
    pub better_folders: Option<BetterFolderSigs>,
    #[serde(default)]
    pub friend_rows_rva: Option<u64>,
    #[serde(default)]
    pub friend_rows_vec_off: Option<u32>,
    #[serde(default)]
    pub avatar_zoom: Option<AvatarZoomSigs>,
    #[serde(default)]
    pub profile_body_rva: Option<u64>,
}

/// Collects `core::panic::Location` descriptor slots pointing to source files ending in `suffix`.
///
/// Matches by exact string end VA (`ptr + len == hit_va + suffix.len()`) so adjacent non-NUL
/// Rust `&str` literals in `.rodata`/`.rdata` never break path boundary detection.
pub(crate) fn find_location_slots_by_suffix(
    img: &BinaryImage<'_>,
    suffix: &[u8],
) -> HashSet<u64> {
    const MAX_SOURCE_PATH_LEN: u64 = 512;

    let suffix_len = suffix.len() as u64;
    if suffix_len == 0 {
        return HashSet::new();
    }

    let end_vas: HashSet<u64> = img
        .find_bytes_in_rodata(suffix)
        .into_iter()
        .filter_map(|hit_va| hit_va.checked_add(suffix_len))
        .collect();
    if end_vas.is_empty() {
        return HashSet::new();
    }

    let mut out = HashSet::new();
    for sec in &img.data {
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = sec.bytes;
        if bytes.len() < align_pad + 16 {
            continue;
        }
        let mut off = align_pad;
        while off + 16 <= bytes.len() {
            let len_val = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
            if (suffix_len..=MAX_SOURCE_PATH_LEN).contains(&len_val) {
                let raw_ptr = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
                if let Some(decoded) = img.decode_pointer(raw_ptr) {
                    if decoded
                        .checked_add(len_val)
                        .is_some_and(|end_va| end_vas.contains(&end_va))
                    {
                        let slot = sec.va + off as u64;
                        if img.is_location_at(slot) {
                            out.insert(slot);
                        }
                    }
                }
            }
            off += 8;
        }
    }

    // ELF64 RELA relative relocations store pointers as addends while raw data bytes are zero.
    for rel in &img.relocs {
        if !rel.va.is_multiple_of(8) {
            continue;
        }
        let Some(len_va) = rel.va.checked_add(8) else {
            continue;
        };
        let Some(len_bytes) = img.read_va(len_va, 8) else {
            continue;
        };
        let len_val = u64::from_le_bytes(len_bytes.try_into().unwrap());
        if (suffix_len..=MAX_SOURCE_PATH_LEN).contains(&len_val)
            && rel
                .target_va
                .checked_add(len_val)
                .is_some_and(|end_va| end_vas.contains(&end_va))
            && img.is_location_at(rel.va)
        {
            out.insert(rel.va);
        }
    }
    out
}

/// Locates all native plugin hooks using the shared single-pass code-reference list.
#[allow(clippy::too_many_arguments)]
pub(crate) fn locate_plugin_hooks_from_refs(
    img: &BinaryImage<'_>,
    call_ringing_beat_vas: &HashSet<u64>,
    call_idle_vas: &HashSet<u64>,
    presence_update: &presence_update::PresenceUpdateAnchors,
    voice_joins_slots: &HashSet<u64>,
    roles_list_vas: &HashSet<u64>,
    typing_dots_vas: &HashSet<u64>,
    typing_dots_leaf_vas: &HashSet<u64>,
    loading_dyk_vas: &HashSet<u64>,
    embed_audio_hidden_vas: &HashSet<u64>,
    presence_ops_slots: &HashSet<u64>,
    select_panic_vas: &HashSet<u64>,
    dispatch_observer_rvas: &[u64],
    visibility_guards: &[VisibilityGuardSig],
    is_page_visible_rva: Option<u64>,
    translate_rva: Option<u64>,
    client_anchors: &ClientActionAnchors,
    all_refs: &[CodeRef],
) -> Result<PluginHookSigs, String> {
    let mut ringtone_funcs = BTreeSet::new();
    let mut call_idle_funcs = BTreeSet::new();
    let mut voice_join_funcs = BTreeSet::new();
    let mut roles_list_funcs = BTreeSet::new();
    let mut typing_dots_funcs = BTreeSet::new();
    let mut typing_dots_leaf_funcs = BTreeSet::new();
    let mut loading_dyk_refs: Vec<(u64, u64, u64)> = Vec::new();
    let mut mosaic_parent_funcs = BTreeSet::new();
    let mut presence_ops_funcs = BTreeSet::new();
    let mut select_funcs = BTreeSet::new();

    for r in all_refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        if call_ringing_beat_vas.contains(&r.target_va) {
            ringtone_funcs.insert((range.start, range.end));
        }
        if call_idle_vas.contains(&r.target_va) {
            call_idle_funcs.insert((range.start, range.end));
        }
        if voice_joins_slots.contains(&r.target_va) {
            voice_join_funcs.insert((range.start, range.end));
        }
        if roles_list_vas.contains(&r.target_va) {
            roles_list_funcs.insert((range.start, range.end));
        }
        if typing_dots_vas.contains(&r.target_va) {
            typing_dots_funcs.insert((range.start, range.end));
        }
        if typing_dots_leaf_vas.contains(&r.target_va) {
            typing_dots_leaf_funcs.insert((range.start, range.end));
        }
        if loading_dyk_vas.contains(&r.target_va) {
            loading_dyk_refs.push((r.insn_va, range.start, range.end));
        }
        if embed_audio_hidden_vas.contains(&r.target_va) {
            mosaic_parent_funcs.insert((range.start, range.end));
        }
        if presence_ops_slots.contains(&r.target_va) {
            presence_ops_funcs.insert((range.start, range.end));
        }
        if select_panic_vas.contains(&r.target_va) {
            select_funcs.insert((range.start, range.end));
        }
    }

    let sound_cmd_send_rva = audio_voice::locate_sound_cmd_send(img, &ringtone_funcs);
    let call_idle_poll_rva = audio_voice::locate_call_idle_poll(img, &call_idle_funcs);
    let gateway_dispatch_rva = audio_voice::locate_gateway_dispatch(img, dispatch_observer_rvas);
    let gateway_event_layout =
        gateway_dispatch_rva.and_then(|rva| gateway_event::locate_event_layout(img, rva));
    let voice_join_guard_rva = audio_voice::locate_voice_join_guard(img, &voice_join_funcs);
    let experiments_page_vis_rva = visibility_guards
        .iter()
        .find_map(|g| {
            let cmp_va = img.base_va.checked_add(g.cmp_rva)?;
            let fr = img.find_function(cmp_va)?;
            if cmp_va.saturating_sub(fr.start) >= 0x20 {
                Some(img.va_to_rva(fr.start))
            } else {
                None
            }
        })
        .or(is_page_visible_rva);

    let presence_update_rva = presence_update.locate(img, all_refs);

    let expand_roles_rva = ui_roles_typing::locate_expand_roles(img, &roles_list_funcs);
    let (typing_dots_anim_patch, typing_dots_leaf_anim_patch) =
        ui_roles_typing::locate_typing_dots_anim_patches(
            img,
            &typing_dots_funcs,
            &typing_dots_leaf_funcs,
        );
    let translate_i18n_rva = translate_rva;
    let loading_quote_branch_patch =
        ui_quotes_mosaic::locate_loading_quote_branch_patch(img, &loading_dyk_refs);
    let (mosaic_layout_rva, mosaic_single_row_rva, mosaic_row_grow_rva) =
        ui_quotes_mosaic::locate_mosaic_hooks(img, &mosaic_parent_funcs);
    let ghost_alive_rva = ghost_alive::locate_ghost_alive(img);
    let friend_rows = friend_rows::locate_friend_rows_site(img);
    let ghost_persist =
        ghost_alive_rva.and_then(|rva| ghost_persist::locate_ghost_persist(img, rva));
    let presence_loop = presence::locate_presence_loop(img, &presence_ops_funcs, &select_funcs);

    if sound_cmd_send_rva.is_none()
        && call_idle_poll_rva.is_none()
        && gateway_dispatch_rva.is_none()
        && voice_join_guard_rva.is_none()
        && experiments_page_vis_rva.is_none()
        && presence_update_rva.is_none()
        && expand_roles_rva.is_none()
        && typing_dots_anim_patch.is_none()
        && typing_dots_leaf_anim_patch.is_none()
        && translate_i18n_rva.is_none()
        && loading_quote_branch_patch.is_none()
        && mosaic_layout_rva.is_none()
        && presence_loop.idle_task_poll_rva.is_none()
        && presence_loop.presence_publish_rva.is_none()
    {
        return Err("no native plugin hook targets resolved".to_owned());
    }

    Ok(PluginHookSigs {
        sound_cmd_send_rva,
        call_idle_poll_rva,
        gateway_dispatch_rva,
        gateway_event_layout,
        voice_join_guard_rva,
        experiments_page_vis_rva,
        presence_update_rva,
        expand_roles_rva,
        typing_dots_anim_patch,
        typing_dots_leaf_anim_patch,
        translate_i18n_rva,
        loading_quote_branch_patch,
        mosaic_layout_rva,
        mosaic_single_row_rva,
        mosaic_row_grow_rva,
        shell_execute_slot_rvas: import_slots(img, "shell32.dll", "ShellExecuteW"),
        taskbar_overlay_patch: taskbar_badge::locate_taskbar_overlay_patch(img, all_refs),
        tray_unread_patch: taskbar_badge::locate_tray_unread_patch(img, all_refs),
        presence_loop,
        client: client_anchors.locate(img, all_refs),
        telemetry: TelemetrySigs::default(),
        composer: ComposerHookSigs::default(),
        message_gates: MessageGateSigs::default(),
        ghost_alive_rva,
        ghost_animate_gate_rva: ghost_alive_rva
            .and_then(|rva| ghost_alive::locate_ghost_animate_gate(img, rva)),
        ghost_stash_rva: ghost_persist.map(|sites| sites.stash_rva),
        ghost_restore_rva: ghost_persist.map(|sites| sites.restore_rva),
        ghost_reserve_slot_rva: ghost_persist.map(|sites| sites.reserve_slot_rva),
        ghost_row_id_off: ghost_alive::locate_ghost_row_id_off(img),
        invites_paused_rva: invites_paused::locate_invites_paused(img),
        hidden_channels: hidden_channels::locate_hidden_channels(img),
        better_folders: better_folders::locate_better_folders(img),
        friend_rows_rva: friend_rows.map(|(rva, _)| rva),
        friend_rows_vec_off: friend_rows.map(|(_, vec_off)| vec_off),
        avatar_zoom: avatar_zoom::locate_avatar_zoom(img),
        profile_body_rva: profile_body::locate_profile_body_return(img),
    })
}
