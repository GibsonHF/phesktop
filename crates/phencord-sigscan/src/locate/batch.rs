//! Single-pass batched Phoenix binary scanner (`locate_all`).

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::image::BinaryImage;
use crate::{
    locate_actions, locate_fakenitro, locate_gpui, locate_menus, locate_plugins, locate_settings,
};

use super::core::{build_mana_theme_sigs, defaults_to_two};
use super::{
    find_access_gate_slots, find_code_refs, fn_returns_loaded_u32, AccessGateSigs, GatewaySigs,
    ScanReport, ACCESS_EXPERIMENTS, SCAN_SCHEMA_VERSION,
};

fn rodata_set(img: &BinaryImage<'_>, needle: &[u8]) -> HashSet<u64> {
    img.find_bytes_in_rodata(needle).into_iter().collect()
}

/// Runs all Phoenix locators in a single batched pass over `__TEXT,__text` for maximum speed.
pub fn locate_all(img: &BinaryImage<'_>) -> ScanReport {
    // Collect ALL target addresses up front so we only scan the 140MB text section ONCE!
    let mut access_direct_slots = HashSet::new();
    let mut access_struct_slots = HashSet::new();
    let mut matched_exps = Vec::new();
    for &exp in ACCESS_EXPERIMENTS {
        let vas = rodata_set(img, exp.as_bytes());
        if !vas.is_empty() {
            matched_exps.push(exp.to_owned());
            let (direct, structs) = find_access_gate_slots(img, &vas, exp.len() as u64);
            access_direct_slots.extend(direct);
            access_struct_slots.extend(structs);
        }
    }

    let mana_vas = rodata_set(img, b"mana_gpui::theme::ManaTheme");
    let tok_a_vas = rodata_set(img, b"activity-timebar-progress-background");
    let tok_b_vas = rodata_set(img, b"android-navigation-bar-background");
    let tok_c_vas = rodata_set(img, b"android-navigation-scrim-background");
    let adopt_vas = rodata_set(img, b"gateway connect adopted the early socket");
    let dispatch_vas = rodata_set(img, b"dispatch observer panicked");
    let settings_vas = rodata_set(img, b"DESKTOP_PHOENIX");
    let family_loading_vas = rodata_set(img, b"family-center-loading");
    let accessibility_loading_vas = rodata_set(img, b"accessibility-loading");
    let logout_vas = rodata_set(img, b"us-logout");
    let lang_time_vas = rodata_set(img, b"LANGUAGE_AND_TIME");
    let devmode_vas = rodata_set(img, b"set-devmode");
    let a11y_switch_vas = rodata_set(img, b"a11y-switch-icons");
    let upload_logs_vas = rodata_set(img, b"phoenix-upload-logs");
    let style_ref_vas = rodata_set(img, b"StyleRefinement");
    let justify_vas = rodata_set(img, b"justify_content");
    let sidebar_landmark_vas = rodata_set(img, b"user-settings-sidebar-landmark");
    let nav_overlay_vas = rodata_set(img, b"nav-overlay");
    let overlay_dialog_vas = rodata_set(img, b"overlay-dialog");
    let tooltip_hover_vas = rodata_set(img, b"mana-tooltip-hover");
    let fn_can_stream_vas = rodata_set(img, b"canStreamWithSettings");
    let fn_custom_theme_vas = rodata_set(img, b"New! Custom Themes");
    let fn_premium_locked_vas = rodata_set(img, b"PREMIUM_LOCKED");
    let fn_sticker_ids_vas = rodata_set(img, b"sticker_ids");
    let fn_shared_theme_vas = rodata_set(img, b"shared_client_theme");
    let fn_sched_ts_vas = rodata_set(img, b"scheduled_timestamp");
    let fn_edit_url_vas = rodata_set(img, b"\n/channels/\xc0\n/messages/\xc0\x00");
    let fn_allowed_mentions_vas = rodata_set(img, b"allowed_mentions");
    let fn_msg_struct_vas = rodata_set(img, b"Messagemembertimestamp");
    let fn_msg_fields = locate_fakenitro::MessageFieldAnchors::collect(img);
    let fn_golive_promo_vas = rodata_set(img, b"GoLiveModal.GO_LIVE_MODAL_GET_NITRO");
    let fn_typing_url_vas = rodata_set(img, b"\n/channels/\xc0\x07/typing\x00");
    let banner_art_vas = rodata_set(img, b"custom-themes-banner-art");
    let add_game_select_vas = rodata_set(img, b"add-game-select");
    let pl_ringtone_vas = rodata_set(img, b"call_ringing_beat");
    let pl_call_idle_vas = rodata_set(img, b"call_idle_disconnect");
    let pl_presence_update = locate_plugins::PresenceUpdateAnchors::collect(img);
    let pl_roles_list_vas = rodata_set(img, b"pb-roles-list");
    let pl_typing_dots_vas = rodata_set(img, b"typing-dots");
    let pl_typing_dots_leaf_vas = rodata_set(img, b"typing-dots-leaf");
    let pl_loading_dyk_vas = rodata_set(img, b"LOADING_DID_YOU_KNOW");
    let pl_embed_audio_hidden_vas = rodata_set(img, b"embed-audio-hidden");
    let mut pl_voice_joins_slots =
        locate_plugins::find_location_slots_by_suffix(img, b"voice\\joins.rs");
    if pl_voice_joins_slots.is_empty() {
        pl_voice_joins_slots =
            locate_plugins::find_location_slots_by_suffix(img, b"voice/joins.rs");
    }
    let mut pl_presence_ops_slots =
        locate_plugins::find_location_slots_by_suffix(img, b"ops\\presence.rs");
    if pl_presence_ops_slots.is_empty() {
        pl_presence_ops_slots =
            locate_plugins::find_location_slots_by_suffix(img, b"ops/presence.rs");
    }
    let mut gpui_div_rs_slots =
        locate_plugins::find_location_slots_by_suffix(img, b"elements\\div.rs");
    if gpui_div_rs_slots.is_empty() {
        gpui_div_rs_slots =
            locate_plugins::find_location_slots_by_suffix(img, b"elements/div.rs");
    }
    let mut gpui_invalidation_rs_slots =
        locate_plugins::find_location_slots_by_suffix(img, b"window\\discord_invalidation.rs");
    if gpui_invalidation_rs_slots.is_empty() {
        gpui_invalidation_rs_slots =
            locate_plugins::find_location_slots_by_suffix(img, b"window/discord_invalidation.rs");
    }
    let pl_select_panic_vas: HashSet<u64> = img
        .find_bytes_in_rodata(b"all branches are disabled and there is no else branch")
        .into_iter()
        .collect();
    let pl_client_anchors = locate_plugins::ClientActionAnchors::collect(img);

    let mut all_targets = HashSet::new();
    all_targets.extend(&access_direct_slots);
    all_targets.extend(&access_struct_slots);
    all_targets.extend(&mana_vas);
    all_targets.extend(&tok_a_vas);
    all_targets.extend(&tok_b_vas);
    all_targets.extend(&tok_c_vas);
    all_targets.extend(&adopt_vas);
    all_targets.extend(&dispatch_vas);
    all_targets.extend(&settings_vas);
    all_targets.extend(&family_loading_vas);
    all_targets.extend(&accessibility_loading_vas);
    all_targets.extend(&logout_vas);
    all_targets.extend(&lang_time_vas);
    all_targets.extend(&devmode_vas);
    all_targets.extend(&a11y_switch_vas);
    all_targets.extend(&upload_logs_vas);
    all_targets.extend(&style_ref_vas);
    all_targets.extend(&justify_vas);
    all_targets.extend(&sidebar_landmark_vas);
    all_targets.extend(&nav_overlay_vas);
    all_targets.extend(&overlay_dialog_vas);
    all_targets.extend(&tooltip_hover_vas);
    all_targets.extend(&fn_can_stream_vas);
    all_targets.extend(&fn_custom_theme_vas);
    all_targets.extend(&fn_premium_locked_vas);
    all_targets.extend(&fn_sticker_ids_vas);
    all_targets.extend(&fn_shared_theme_vas);
    all_targets.extend(&fn_sched_ts_vas);
    all_targets.extend(&fn_edit_url_vas);
    all_targets.extend(&fn_allowed_mentions_vas);
    all_targets.extend(&fn_msg_struct_vas);
    fn_msg_fields.extend_targets(&mut all_targets);
    all_targets.extend(&fn_golive_promo_vas);
    all_targets.extend(&fn_typing_url_vas);
    all_targets.extend(&banner_art_vas);
    all_targets.extend(&add_game_select_vas);
    all_targets.extend(&pl_ringtone_vas);
    all_targets.extend(&pl_call_idle_vas);
    pl_presence_update.extend_targets(&mut all_targets);
    all_targets.extend(&pl_roles_list_vas);
    all_targets.extend(&pl_typing_dots_vas);
    all_targets.extend(&pl_typing_dots_leaf_vas);
    all_targets.extend(&pl_loading_dyk_vas);
    all_targets.extend(&pl_embed_audio_hidden_vas);
    all_targets.extend(&pl_voice_joins_slots);
    all_targets.extend(locate_plugins::taskbar_badge_anchor_vas(img));
    all_targets.extend(&pl_presence_ops_slots);
    all_targets.extend(&gpui_div_rs_slots);
    all_targets.extend(&gpui_invalidation_rs_slots);
    all_targets.extend(&pl_select_panic_vas);
    pl_client_anchors.extend_targets(&mut all_targets);

    let pl_telemetry = locate_plugins::TelemetryAnchors::collect(img);
    all_targets.extend(pl_telemetry.vas());

    let pl_composer = locate_plugins::ComposerHookAnchors::collect(img);
    pl_composer.extend_targets(&mut all_targets);

    let pl_message_gates = locate_plugins::MessageGateAnchors::collect(img);
    pl_message_gates.extend_targets(&mut all_targets);

    let action_anchors = locate_actions::ActionAnchors::collect(img);
    action_anchors.extend_targets(&mut all_targets);

    let menu_anchors = locate_menus::MenuAnchors::collect(img);
    menu_anchors.extend_targets(&mut all_targets);

    let refs = find_code_refs(img, &all_targets);

    let mut gate_direct_funcs = BTreeSet::new();
    let mut gate_struct_funcs = BTreeSet::new();
    let mut mana_funcs = BTreeSet::new();
    let mut tok_hits: BTreeMap<u64, (u64, u8)> = BTreeMap::new();
    let mut adopt_funcs = BTreeSet::new();
    let mut dispatch_funcs = BTreeSet::new();

    for r in &refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        let rva = img.va_to_rva(range.start);
        if access_direct_slots.contains(&r.target_va) {
            if defaults_to_two(img, range.start, range.end) {
                gate_direct_funcs.insert(rva);
            }
        } else if access_struct_slots.contains(&r.target_va)
            && defaults_to_two(img, range.start, range.end)
        {
            gate_struct_funcs.insert(rva);
        }
        if mana_vas.contains(&r.target_va) {
            mana_funcs.insert(rva);
        }
        let mut bit = 0u8;
        if tok_a_vas.contains(&r.target_va) {
            bit |= 1;
        }
        if tok_b_vas.contains(&r.target_va) {
            bit |= 2;
        }
        if tok_c_vas.contains(&r.target_va) {
            bit |= 4;
        }
        if bit != 0 {
            let entry = tok_hits.entry(range.start).or_insert((range.end, 0));
            entry.1 |= bit;
        }
        if adopt_vas.contains(&r.target_va) {
            adopt_funcs.insert(rva);
        }
        if dispatch_vas.contains(&r.target_va) {
            dispatch_funcs.insert(rva);
        }
    }

    let gate_funcs = if gate_direct_funcs.is_empty() {
        gate_struct_funcs
    } else {
        gate_direct_funcs
    };
    let access_gate = if matched_exps.is_empty() {
        Err("no phoenix-app-access experiment strings found".to_owned())
    } else if gate_funcs.is_empty() {
        Err("no code references resolved to access gate functions".to_owned())
    } else {
        Ok(AccessGateSigs {
            evaluator_rvas: gate_funcs.into_iter().collect(),
            matched_experiments: matched_exps,
        })
    };

    let semantic_candidates: Vec<(u64, u64)> = tok_hits
        .into_iter()
        .filter(|(_, (_, mask))| *mask == 0b111)
        .map(|(s, (e, _))| (s, e))
        .collect();
    let mut semantic_get_rva = None;
    let mut semantic_get_mut_rva = None;
    for &(start, end) in &semantic_candidates {
        if fn_returns_loaded_u32(img, start, end) {
            semantic_get_rva = Some(img.va_to_rva(start));
        } else {
            semantic_get_mut_rva = Some(img.va_to_rva(start));
        }
    }

    let mana_theme = if mana_vas.is_empty() {
        Err("missing mana_gpui::theme::ManaTheme anchor".to_owned())
    } else {
        Ok(build_mana_theme_sigs(
            img,
            &mana_funcs,
            semantic_get_mut_rva,
            semantic_get_rva,
            semantic_candidates.len(),
        ))
    };

    let gateway = if adopt_vas.is_empty() && dispatch_vas.is_empty() {
        Err("missing gateway anchors".to_owned())
    } else {
        Ok(GatewaySigs {
            socket_adopt_rvas: adopt_funcs.into_iter().collect(),
            dispatch_observer_rvas: dispatch_funcs.into_iter().collect(),
        })
    };

    let settings = locate_settings::locate_settings_from_refs(
        img,
        &settings_vas,
        &family_loading_vas,
        &accessibility_loading_vas,
        &logout_vas,
        &lang_time_vas,
        &nav_overlay_vas,
        &overlay_dialog_vas,
        &sidebar_landmark_vas,
        &refs,
    );

    let gpui = locate_gpui::locate_gpui_from_refs(
        img,
        &devmode_vas,
        &a11y_switch_vas,
        &upload_logs_vas,
        &style_ref_vas,
        &justify_vas,
        &sidebar_landmark_vas,
        &tooltip_hover_vas,
        &banner_art_vas,
        &add_game_select_vas,
        &gpui_div_rs_slots,
        &gpui_invalidation_rs_slots,
        &refs,
    );

    let fake_nitro = locate_fakenitro::locate_fakenitro_from_refs(
        img,
        &fn_can_stream_vas,
        &fn_custom_theme_vas,
        &fn_premium_locked_vas,
        &fn_sticker_ids_vas,
        &fn_shared_theme_vas,
        &fn_sched_ts_vas,
        &fn_edit_url_vas,
        &fn_allowed_mentions_vas,
        &fn_msg_struct_vas,
        &fn_msg_fields,
        &fn_golive_promo_vas,
        &fn_typing_url_vas,
        &refs,
    );

    let dispatch_rvas: &[u64] = gateway
        .as_ref()
        .map(|g| g.dispatch_observer_rvas.as_slice())
        .unwrap_or(&[]);
    let visibility_guards = settings.as_ref().map(|s| s.visibility_guards.as_slice()).unwrap_or(&[]);
    let is_page_visible_rva = settings.as_ref().ok().and_then(|s| s.is_page_visible_rva);
    let translate_rva = settings.as_ref().ok().and_then(|s| s.translate_rva);
    let plugin_hooks = locate_plugins::locate_plugin_hooks_from_refs(
        img,
        &pl_ringtone_vas,
        &pl_call_idle_vas,
        &pl_presence_update,
        &pl_voice_joins_slots,
        &pl_roles_list_vas,
        &pl_typing_dots_vas,
        &pl_typing_dots_leaf_vas,
        &pl_loading_dyk_vas,
        &pl_embed_audio_hidden_vas,
        &pl_presence_ops_slots,
        &pl_select_panic_vas,
        dispatch_rvas,
        visibility_guards,
        is_page_visible_rva,
        translate_rva,
        &pl_client_anchors,
        &refs,
    );

    let app_notify_rva = settings.as_ref().ok().and_then(|s| s.app_notify_rva);
    let ui_tap_sigs = gpui.as_ref().ok().and_then(|g| g.ui_tap);
    let fn_sigs_ok = fake_nitro.as_ref().ok();
    let parse_json_value_rva = fn_sigs_ok.and_then(|f| f.parse_json_value_rva);
    let create_message_to_value_rva = fn_sigs_ok.and_then(|f| f.create_message_to_value_rva);
    let sched_message_to_value_rva = fn_sigs_ok.and_then(|f| f.sched_message_to_value_rva);
    let actions = action_anchors.locate_all_actions(
        img,
        &refs,
        app_notify_rva,
        translate_rva,
        ui_tap_sigs.map(|t| t.alloc_rva),
        ui_tap_sigs.map(|t| t.dealloc_rva),
        parse_json_value_rva,
        fn_sigs_ok.and_then(|f| f.trigger_typing_rva),
    );
    let menus = menu_anchors.locate(
        img,
        &refs,
        ui_tap_sigs.map(|t| t.alloc_rva),
        ui_tap_sigs.map(|t| t.dealloc_rva),
    );

    ScanReport {
        schema_version: SCAN_SCHEMA_VERSION,
        format: img.format,
        arch: img.arch,
        base_va: img.base_va,
        text_size: img.text.bytes.len(),
        function_count: img.function_starts.len(),
        access_gate,
        mana_theme,
        gateway,
        settings,
        gpui,
        fake_nitro,
        plugin_hooks: plugin_hooks.map(|mut hooks| {
            hooks.telemetry = locate_plugins::locate_telemetry(img, &pl_telemetry, &refs);
            hooks.composer = pl_composer.locate(img, &refs);
            hooks.message_gates = locate_plugins::locate_message_gates(
                img,
                &pl_message_gates,
                &refs,
                parse_json_value_rva,
                create_message_to_value_rva,
                sched_message_to_value_rva,
            );
            hooks
        }),
        actions,
        menus,
        epoll_wait_sites: super::event_loop::locate_epoll_wait_sites(img),
    }
}
