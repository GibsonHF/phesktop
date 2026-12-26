//! Signature-scan availability projection derived from [`phencord_sigscan::ScanReport`].

use phencord_sigscan::ScanReport;

/// Snapshot of hook targets located in the running Discord binary's [`ScanReport`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanAvailability {
    pub access_gate: bool,
    pub mana_theme: bool,
    pub settings: bool,
    pub ui_tap_div: bool,
    pub ui_tap_text: bool,
    pub ui_tap_display: bool,
    pub ui_tap_listeners: bool,
    pub ui_tap_icons: bool,
    pub nitro_premium_feature: bool,
    pub nitro_user_caps: bool,
    pub nitro_stream_quality: bool,
    pub nitro_golive_promo: bool,
    pub nitro_custom_themes: bool,
    pub nitro_emoji_picker: bool,
    pub nitro_sticker_picker: bool,
    pub nitro_sticker_check: bool,
    pub nitro_embed_perms: bool,
    pub outgoing_message: bool,
    pub edit_message: bool,
    pub incoming_message: bool,
    pub trigger_typing: bool,
    pub sound_cmd_send: bool,
    pub remote_volume: bool,
    pub call_idle_poll: bool,
    pub afk_move: bool,
    pub afk_disconnect: bool,
    pub gateway_dispatch: bool,
    pub voice_join_guard: bool,
    pub select_channel: bool,
    pub experiments_page_vis: bool,
    pub presence_update: bool,
    pub idle_task_poll: bool,
    pub profile_body: bool,
    pub presence_force_publish: bool,
    pub expand_roles: bool,
    pub typing_animation: bool,
    pub avatar_zoom: bool,
    pub translate_i18n: bool,
    pub loading_quote_branch: bool,
    pub mosaic_layout: bool,
    pub message_alert: bool,
    pub streamer_mode: bool,
    pub shell_execute_slots: bool,
    pub taskbar_overlay_patch: bool,
    pub tray_unread_patch: bool,
    pub telemetry_science: bool,
    pub telemetry_beaker: bool,
    pub telemetry_metrics: bool,
    pub gif_picker_send: bool,
    pub sticker_picker_send: bool,
    pub masked_url_paste: bool,
    pub burst_playing_count: bool,
    pub super_react_default: bool,
    pub quick_reactions_take: bool,
    pub hover_bar_shift: bool,
    pub actions_view_raw: bool,
    pub actions_keep_current_channel: bool,
    pub actions_toast: bool,
    pub actions_rest: bool,
    pub actions_store: bool,
    pub actions_set_status: bool,
    pub actions_composer_insert: bool,
    pub actions_composer_mention: bool,
    pub actions_composer_text: bool,
    pub menus_pipeline1: bool,
    pub menus_pipeline2: bool,
    pub search_serializer: bool,
    pub motion_fade: bool,
    pub actions_fetch_attachment: bool,
    pub jump_gate: bool,
    pub invites_paused: bool,
    pub better_folders: bool,
    pub forum_post_to_value: bool,
    pub upload_slot_rename: bool,
    pub upload_toggle: bool,
}

impl ScanAvailability {
    /// Derives hook availability directly from the signature scan of the running Discord binary.
    pub fn from_report(report: &ScanReport) -> Self {
        let mut out = Self {
            access_gate: report
                .access_gate
                .as_ref()
                .is_ok_and(|g| !g.evaluator_rvas.is_empty()),
            mana_theme: report.mana_theme.as_ref().is_ok_and(|m| {
                m.semantic_get_mut_rva.is_some()
                    && (1..=0x4000).contains(&m.semantic_table_bytes)
                    && (0x20..=0x400).contains(&m.mana_theme_bytes)
                    && (m.active_theme_rva.is_some() || m.global_theme_rva.is_some())
            }),
            settings: report.settings.is_ok(),
            ..Self::default()
        };

        if let Ok(gpui) = &report.gpui {
            out.ui_tap_div = gpui.ui_tap.is_some() && gpui.div_interactivity_rva.is_some();
            out.ui_tap_text = gpui.ui_tap.and_then(|t| t.text_model_rva).is_some();
            out.ui_tap_display = gpui.style.as_ref().and_then(|s| s.display).is_some();
            out.ui_tap_listeners = gpui.style.is_some()
                && gpui.ui_tap.is_some_and(|t| {
                    t.click_vec_off.is_some()
                        && t.aux_click_vec_off.is_some()
                        && t.mouse_down_vec_off.is_some()
                        && t.mouse_up_vec_off.is_some()
                        && t.app_propagate_off.is_some()
                        && (t.hitbox_is_hovered_rva.is_some()
                            || gpui.hitbox_is_hovered_rva.is_some())
                        && t.window_id_stack_off.is_some()
                });
            out.ui_tap_icons = report.settings.as_ref().is_ok_and(|s| s.icons.is_some())
                && gpui.button_icon_off.is_some()
                && gpui.button_icon_only_off.is_some();
        }

        if let Ok(fn_sigs) = &report.fake_nitro {
            out.nitro_premium_feature = fn_sigs.has_premium_feature_rva.is_some();
            out.nitro_user_caps = fn_sigs.build_user_caps_rva.is_some();
            out.nitro_stream_quality = fn_sigs.can_stream_core_rva.is_some();
            out.nitro_golive_promo = fn_sigs.golive_promo_guard_rva.is_some();
            out.nitro_custom_themes = fn_sigs.custom_themes_nitro_rva.is_some();
            out.nitro_emoji_picker = fn_sigs.emoji_disabled_reason_rva.is_some();
            out.nitro_sticker_picker = fn_sigs.sticker_pack_disabled_rva.is_some();
            out.nitro_sticker_check = fn_sigs.sticker_send_reason_rva.is_some();
            out.nitro_embed_perms =
                fn_sigs.emoji_ctx_builder_rva.is_some() && fn_sigs.channel_perms_rva.is_some();
            out.outgoing_message = fn_sigs.parse_json_value_rva.is_some()
                && (fn_sigs.create_message_to_value_rva.is_some()
                    || fn_sigs.sched_message_to_value_rva.is_some());
            out.edit_message = fn_sigs.edit_message_poll_rva.is_some()
                && fn_sigs.json_str_to_value_rva.is_some();
            out.incoming_message = fn_sigs.from_str_message_rva.is_some();
            out.trigger_typing = fn_sigs.trigger_typing_rva.is_some();
        }

        if let Ok(ph) = &report.plugin_hooks {
            out.sound_cmd_send = ph.sound_cmd_send_rva.is_some();
            out.remote_volume = ph.client.remote_volume_rva.is_some();
            out.call_idle_poll = ph.call_idle_poll_rva.is_some();
            out.afk_move = ph.client.afk_move_rva.is_some();
            out.afk_disconnect = ph.client.afk_disconnect_rva.is_some();
            out.gateway_dispatch = ph.gateway_dispatch_rva.is_some();
            out.profile_body = ph.profile_body_rva.is_some();
            out.voice_join_guard = ph.voice_join_guard_rva.is_some();
            out.select_channel = ph.client.select_channel_rva.is_some();
            out.experiments_page_vis = ph.experiments_page_vis_rva.is_some();
            out.presence_update = ph.presence_update_rva.is_some();
            out.idle_task_poll = ph.presence_loop.idle_task_poll_rva.is_some()
                && ph.presence_loop.idle_threshold_ms.is_some();
            out.presence_force_publish = ph.presence_loop.note_activity_rva.is_some()
                && ph.presence_loop.presence_publish_rva.is_some();
            out.expand_roles = ph.expand_roles_rva.is_some();
            out.typing_animation = ph.typing_dots_anim_patch.is_some()
                || ph.typing_dots_leaf_anim_patch.is_some();
            out.avatar_zoom = ph.avatar_zoom.is_some();
            out.translate_i18n = ph.translate_i18n_rva.is_some();
            out.loading_quote_branch = ph.loading_quote_branch_patch.is_some();
            out.mosaic_layout = ph.mosaic_layout_rva.is_some()
                && ph.mosaic_row_grow_rva.is_some()
                && (ph.mosaic_single_row_rva.is_some() || out.ui_tap_div);
            out.message_alert = ph.client.message_alert_rva.is_some();
            out.streamer_mode = ph.client.streamer_set_rva.is_some()
                && ph.client.streamer_get_rva.is_some()
                && ph.client.voice_tick_rva.is_some();
            out.shell_execute_slots = !ph.shell_execute_slot_rvas.is_empty();
            out.taskbar_overlay_patch = ph.taskbar_overlay_patch.is_some();
            out.tray_unread_patch = ph.tray_unread_patch.is_some();
            out.telemetry_science = ph.telemetry.science.is_some();
            out.telemetry_beaker = ph.telemetry.beaker.is_some();
            out.telemetry_metrics = ph.telemetry.metrics.is_some();
            out.gif_picker_send = ph.composer.gif_picker_send.is_some();
            out.sticker_picker_send = ph.composer.sticker_picker_send.is_some();
            out.masked_url_paste = ph.composer.masked_url_paste_rva.is_some();
            out.burst_playing_count = ph.composer.burst_playing_count_rva.is_some();
            out.super_react_default = ph.composer.open_emoji_picker_rva.is_some()
                && ph.composer.toggle_burst_rva.is_some();
            out.quick_reactions_take = ph.composer.quick_reactions_take_rva.is_some();
            out.hover_bar_shift = ph.composer.hover_bar_shift_rva.is_some();
            out.jump_gate = ph.message_gates.has_jump_gate();
            out.invites_paused = ph.invites_paused_rva.is_some();
            out.better_folders = ph.better_folders.is_some();
            out.forum_post_to_value = ph.message_gates.forum_post_to_value_rva.is_some();
            out.upload_slot_rename = ph
                .message_gates
                .has_upload_slot_rename_with_alloc(out.ui_tap_div);
            out.upload_toggle = out.upload_slot_rename
                && out.ui_tap_div
                && ph.message_gates.upload_id_off.is_some();
        }
        if let Ok(act) = &report.actions {
            out.actions_view_raw = crate::actions::has_view_raw_sigs(act);
            out.actions_keep_current_channel = crate::actions::has_keep_current_channel_sigs(act);
            out.actions_toast = crate::actions::has_toast_sigs(act);
            out.actions_rest = crate::actions::has_rest_sigs(act);
            out.actions_store = crate::actions::has_store_sigs(act);
            out.actions_set_status = crate::actions::has_set_status_sigs(act);
            out.actions_composer_insert = crate::actions::has_composer_insert_sigs(act);
            out.actions_composer_mention = crate::actions::has_composer_mention_sigs(act);
            out.actions_composer_text = crate::actions::has_composer_text_sigs(act);
            out.actions_fetch_attachment = crate::actions::has_fetch_attachment_sigs(act);
        }
        if let Ok(menus) = &report.menus {
            out.menus_pipeline1 = menus.has_pipeline1();
            out.menus_pipeline2 = menus.has_pipeline2();
            out.search_serializer = menus.has_search_serializer();
            out.motion_fade = menus.has_motion_fade();
        }
        out
    }

    /// Whether at least one of FakeNitro's 8 functional Nitro bypass hooks was located.
    /// (`nitro_embed_perms` alone only observes channel permissions and unlocks no Nitro features.)
    pub const fn has_any_core_nitro_hook(&self) -> bool {
        self.nitro_premium_feature
            || self.nitro_user_caps
            || self.nitro_stream_quality
            || self.nitro_golive_promo
            || self.nitro_custom_themes
            || self.nitro_emoji_picker
            || self.nitro_sticker_picker
            || self.nitro_sticker_check
    }

    #[cfg(test)]
    pub const fn all_present() -> Self {
        Self {
            access_gate: true, mana_theme: true, settings: true, ui_tap_div: true,
            ui_tap_text: true, ui_tap_display: true, ui_tap_listeners: true, ui_tap_icons: true,
            nitro_premium_feature: true, nitro_user_caps: true, nitro_stream_quality: true,
            nitro_golive_promo: true, nitro_custom_themes: true, nitro_emoji_picker: true,
            nitro_sticker_picker: true, nitro_sticker_check: true, nitro_embed_perms: true,
            outgoing_message: true, edit_message: true, incoming_message: true,
            trigger_typing: true, sound_cmd_send: true, remote_volume: true,
            call_idle_poll: true, afk_move: true, afk_disconnect: true,
            gateway_dispatch: true, voice_join_guard: true, select_channel: true,
            experiments_page_vis: true, presence_update: true, idle_task_poll: true, profile_body: true,
            presence_force_publish: true, expand_roles: true, typing_animation: true,
            avatar_zoom: true,
            translate_i18n: true, loading_quote_branch: true, mosaic_layout: true,
            message_alert: true, streamer_mode: true, shell_execute_slots: true,
            taskbar_overlay_patch: true, tray_unread_patch: true,
            telemetry_science: true, telemetry_beaker: true, telemetry_metrics: true,
            gif_picker_send: true, sticker_picker_send: true, masked_url_paste: true,
            burst_playing_count: true, super_react_default: true,
            quick_reactions_take: true, hover_bar_shift: true,
            actions_view_raw: true, actions_keep_current_channel: true,
            actions_toast: true, actions_rest: true, actions_store: true, actions_set_status: true,
            actions_composer_insert: true, actions_composer_mention: true,
            actions_composer_text: true, menus_pipeline1: true, menus_pipeline2: true,
            search_serializer: true, motion_fade: true, actions_fetch_attachment: true,
            jump_gate: true, forum_post_to_value: true, upload_slot_rename: true,
            upload_toggle: true,
            invites_paused: true,
            better_folders: true,
        }
    }

    #[cfg(test)]
    pub fn clear_all_nitro_hooks(&mut self) {
        self.nitro_premium_feature = false;
        self.nitro_user_caps = false;
        self.nitro_stream_quality = false;
        self.nitro_golive_promo = false;
        self.nitro_custom_themes = false;
        self.nitro_emoji_picker = false;
        self.nitro_sticker_picker = false;
        self.nitro_sticker_check = false;
        self.nitro_embed_perms = false;
    }
}
