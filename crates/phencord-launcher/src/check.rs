//! `phencord check` command: inspects a Discord Phoenix binary and prints signature scan results.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use phencord_common::paths::file_sha256;
use phencord_sigscan::{locate_all, BinaryImage, UiTapSigs};

use crate::{check_actions, platform};

fn hex_opt(v: Option<u64>) -> Option<String> {
    v.map(|r| format!("{r:#x}"))
}

fn hex_off(v: Option<usize>) -> Option<String> {
    v.map(|o| format!("{o:#x}"))
}

fn print_ui_tap(ui_tap: Option<UiTapSigs>) {
    match ui_tap {
        Some(t) => {
            let listeners_ok = t.mouse_down_vec_off.is_some()
                && t.mouse_up_vec_off.is_some()
                && t.click_vec_off.is_some()
                && t.aux_click_vec_off.is_some()
                && t.app_propagate_off.is_some()
                && t.hitbox_is_hovered_rva.is_some()
                && t.window_id_stack_off.is_some();
            let tag = if listeners_ok { "[OK]  " } else { "[WARN]" };
            println!(
                "{tag} ui_tap       -> div_layout={:#x}, text_model={:?}, alloc={:#x}, dealloc={:#x}, el_id={:#x}, style={:#x}, auto_id={:?}, md={:?}, mu={:?}, click={:?}, aux={:?}, prop={:?}, hovered={:?}, id_stack={:?}",
                t.div_layout_rva,
                hex_opt(t.text_model_rva),
                t.alloc_rva,
                t.dealloc_rva,
                t.element_id_off,
                t.style_off,
                hex_off(t.automation_id_off),
                hex_off(t.mouse_down_vec_off),
                hex_off(t.mouse_up_vec_off),
                hex_off(t.click_vec_off),
                hex_off(t.aux_click_vec_off),
                hex_off(t.app_propagate_off),
                hex_opt(t.hitbox_is_hovered_rva),
                hex_off(t.window_id_stack_off),
            );
        }
        None => println!("[FAIL] ui_tap       -> NONE"),
    }
}

pub(crate) fn cmd_check(app_arg: Option<PathBuf>, json_out: bool) -> Result<()> {
    let app_path = platform::find_phoenix_app(app_arg)?;
    let exe_path = platform::resolve_executable(&app_path)?;

    let t0 = Instant::now();
    let sha = file_sha256(&exe_path)?;
    let bytes = fs::read(&exe_path)
        .with_context(|| format!("failed to read executable {}", exe_path.display()))?;
    let image = BinaryImage::from_bytes(&bytes)?;
    let report = locate_all(&image);
    let elapsed = t0.elapsed();

    if json_out {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!("Binary:     {}", exe_path.display());
    println!("SHA-256:    {sha}");
    println!(
        "Format:     {:?} / {:?} (base {:#x}, .text {:.1} MiB, {} functions)",
        report.format,
        report.arch,
        report.base_va,
        report.text_size as f64 / (1024.0 * 1024.0),
        report.function_count
    );
    println!("Scan time:  {:.1} ms", elapsed.as_secs_f64() * 1000.0);
    println!();

    match &report.access_gate {
        Ok(g) => println!(
            "[OK]   access_gate  -> {} evaluator(s) {:?} (experiments: {:?})",
            g.evaluator_rvas.len(),
            g.evaluator_rvas
                .iter()
                .map(|r| format!("{r:#x}"))
                .collect::<Vec<_>>(),
            g.matched_experiments
        ),
        Err(e) => println!("[FAIL] access_gate  -> {e}"),
    }

    match &report.mana_theme {
        Ok(m) => println!(
            "[OK]   mana_theme   -> {} ref(s) {:?}, active={:?}, global={:?} (sz={:#x}), get_mut={:?}, get={:?} (table={:#x}, tag1={:#x}, candidates={})",
            m.mana_theme_ref_rvas.len(),
            m.mana_theme_ref_rvas
                .iter()
                .map(|r| format!("{r:#x}"))
                .collect::<Vec<_>>(),
            m.active_theme_rva.map(|r| format!("{r:#x}")),
            m.global_theme_rva.map(|r| format!("{r:#x}")),
            m.mana_theme_bytes,
            m.semantic_get_mut_rva.map(|r| format!("{r:#x}")),
            m.semantic_get_rva.map(|r| format!("{r:#x}")),
            m.semantic_table_bytes,
            m.semantic_tag1_offset,
            m.semantic_anchor_count
        ),
        Err(e) => println!("[FAIL] mana_theme   -> {e}"),
    }

    match &report.gateway {
        Ok(gw) => println!(
            "[OK]   gateway      -> adopt {:?}, dispatch {:?}",
            gw.socket_adopt_rvas
                .iter()
                .map(|r| format!("{r:#x}"))
                .collect::<Vec<_>>(),
            gw.dispatch_observer_rvas
                .iter()
                .map(|r| format!("{r:#x}"))
                .collect::<Vec<_>>()
        ),
        Err(e) => println!("[FAIL] gateway      -> {e}"),
    }

    match &report.settings {
        Ok(s) => {
            println!(
                "[OK]   settings     -> guards={:?}, page_vis={:?} (p{}), section={:?} (page_off={:?}), sidebar={:?}, overlay={:?} (vec_push={:?}, grow={:?}, defer={:?}, layer_prio={:?}, mark_modal={:?}), win_dirty={:?} (inv={:?}, ref={:?}), push={:?} (grow={:?}, entries={:?}, entry_sz={:?}), row={:?} (click_vt={:?}+{:?}), heading={:?}, exp={:?}, sep={:?}, selected={:?}@{:?}, setter={:?}, changed={:?}, select={:?}, notify={:?}, title={:?}/{:?}, icons={}",
                s.visibility_guards
                    .iter()
                    .map(|g| format!("{:#x}", g.cmp_rva))
                    .collect::<Vec<_>>(),
                s.is_page_visible_rva.map(|r| format!("{r:#x}")),
                s.phoenix_page,
                s.section_rva.map(|r| format!("{r:#x}")),
                s.page_offset.map(|o| format!("{o:#x}")),
                s.sidebar_rva.map(|r| format!("{r:#x}")),
                s.overlay_render_rva.map(|r| format!("{r:#x}")),
                s.overlay_vec_push_rva.map(|r| format!("{r:#x}")),
                s.overlay_grow_one_rva.map(|r| format!("{r:#x}")),
                s.overlay_deferred_into_any_rva.map(|r| format!("{r:#x}")),
                s.overlay_with_layer_priority_rva.map(|r| format!("{r:#x}")),
                s.overlay_mark_modal_rva.map(|r| format!("{r:#x}")),
                s.window_set_dirty_rva.map(|r| format!("{r:#x}")),
                s.window_invalidator_off.map(|o| format!("{o:#x}")),
                s.window_refreshing_off.map(|o| format!("{o:#x}")),
                s.push_rva.map(|r| format!("{r:#x}")),
                s.entry_grow_one_rva.map(|r| format!("{r:#x}")),
                s.sidebar_entries_rva.map(|r| format!("{r:#x}")),
                s.entry_size.map(|o| format!("{o:#x}")),
                s.row_rva.map(|r| format!("{r:#x}")),
                s.click_vtable_rva.map(|r| format!("{r:#x}")),
                s.click_offset.map(|o| format!("{o:#x}")),
                s.heading_rva.map(|r| format!("{r:#x}")),
                s.experience_desc_rva.map(|r| format!("{r:#x}")),
                s.separator_tag,
                s.selected_rva.map(|r| format!("{r:#x}")),
                s.selected_call_rva.map(|r| format!("{r:#x}")),
                s.setter_rva.map(|r| format!("{r:#x}")),
                s.page_changed_rva.map(|r| format!("{r:#x}")),
                s.select_rva.map(|r| format!("{r:#x}")),
                s.app_notify_rva.map(|r| format!("{r:#x}")),
                s.page_name_rva.map(|r| format!("{r:#x}")),
                s.title_helper_rva.map(|r| format!("{r:#x}")),
                s.icons.as_ref().map_or(0, |ic| ic.names.len()),
            );
        }
        Err(e) => println!("[FAIL] settings     -> {e}"),
    }

    match &report.gpui {
        Ok(g) => {
            println!(
                "[OK]   gpui         -> loc={:#x}, div_new={:#x}, flex={:#x}, flex_col={:#x}, gap={:?}, style_mut={:?}, div_id={:?}, inter={:?}, child_div={:#x}, child_btn={:?}, child_str={:?}, img=({:?}, {:?}, {:?}), select=({:?}, {:?}, vec={:?}, {:?}, sel={:?}, ph={:?}, chg={:?}), into_any={:#x}, st_any={:?}, push_any={:?}, occlude={:?}, md_off={:?}, vec_grow={:?}, hovered={:?}, text_block={:#x}, sw_new={:#x} (lbl={:#x}, desc={:#x}, chg={:#x}), sw_div={:#x}, btn_new={:#x} (clk={:#x}, var={:?}, scale={:?}, icon={:?}, io={:?}, isz={:?}, lbl={:?}, minw={:?}, bg={:?}, brd={:?}, fg={:?}, hfg={:?}, h={:?}, px={:?}), action_row={:#x}",
                g.caller_loc_rva,
                g.div_new_rva,
                g.div_flex_rva,
                g.div_flex_col_rva,
                g.div_gap_rva.map(|r| format!("{r:#x}")),
                g.div_style_mut_rva.map(|r| format!("{r:#x}")),
                g.div_id_rva.map(|r| format!("{r:#x}")),
                g.div_interactivity_rva.map(|r| format!("{r:#x}")),
                g.div_child_div_rva,
                g.div_child_button_rva.map(|r| format!("{r:#x}")),
                g.div_child_str_rva.map(|r| format!("{r:#x}")),
                g.img_from_url_rva.map(|r| format!("{r:#x}")),
                g.img_into_element_rva.map(|r| format!("{r:#x}")),
                g.div_child_img_rva.map(|r| format!("{r:#x}")),
                g.select_new_rva.map(|r| format!("{r:#x}")),
                g.select_options_rva.map(|r| format!("{r:#x}")),
                g.select_options_vec_off.map(|o| format!("{o:#x}")),
                g.div_child_select_rva.map(|r| format!("{r:#x}")),
                g.select_selected_off.map(|o| format!("{o:#x}")),
                g.select_placeholder_off.map(|o| format!("{o:#x}")),
                g.select_on_change_off.map(|o| format!("{o:#x}")),
                g.div_into_any_rva,
                g.stateful_into_any_rva.map(|r| format!("{r:#x}")),
                g.div_push_any_rva.map(|r| format!("{r:#x}")),
                g.interactivity_occlude_off.map(|o| format!("{o:#x}")),
                g.mouse_down_vec_off.map(|o| format!("{o:#x}")),
                g.raw_vec_grow_rva.map(|r| format!("{r:#x}")),
                g.hitbox_is_hovered_rva.map(|r| format!("{r:#x}")),
                g.text_block_rva,
                g.switch_new_rva,
                g.switch_label_off,
                g.switch_desc_off,
                g.switch_on_change_off,
                g.switch_into_div_rva,
                g.button_new_rva,
                g.button_on_click_off,
                g.button_variant_off.map(|o| format!("{o:#x}")),
                g.button_scale_off.map(|o| format!("{o:#x}")),
                g.button_icon_off.map(|o| format!("{o:#x}")),
                g.button_icon_only_off.map(|o| format!("{o:#x}")),
                g.button_icon_size_off.map(|o| format!("{o:#x}")),
                g.button_label_off.map(|o| format!("{o:#x}")),
                g.button_min_width_off.map(|o| format!("{o:#x}")),
                g.button_bg_off.map(|o| format!("{o:#x}")),
                g.button_border_off.map(|o| format!("{o:#x}")),
                g.button_fg_off.map(|o| format!("{o:#x}")),
                g.button_hover_fg_off.map(|o| format!("{o:#x}")),
                g.button_height_off.map(|o| format!("{o:#x}")),
                g.button_pad_x_off.map(|o| format!("{o:#x}")),
                g.action_row_rva,
            );
            if let Some(st) = g.style {
                println!(
                    "       style        -> bytes={:#x}, fw={:#x}, fs={:#x}, lh={:#x}, col={:#x}, grow={:#x}, shrink={:#x}, op={:#x}, bw={:#x}, rad={:#x}, bg={:#x}, pad={:#x}, gap={:#x}, inset={:#x}, sz={:#x}, min={:#x}, max={:#x}, mar={:#x}, bcol={:#x}, ov={:#x}, pos={:#x}, wrap={:#x}, align={:#x}, just={:#x}, cur={:#x}",
                    st.bytes, st.font_weight, st.font_size, st.line_height, st.text_color,
                    st.flex_grow, st.flex_shrink, st.opacity, st.border_widths, st.corner_radii,
                    st.background, st.padding, st.gap, st.inset, st.size, st.min_size, st.max_size,
                    st.margin, st.border_color, st.overflow, st.position, st.flex_wrap, st.align_items,
                    st.justify_content, st.mouse_cursor,
                );
            } else {
                println!("       style        -> NONE");
            }
            print_ui_tap(g.ui_tap);
        }
        Err(e) => println!("[FAIL] gpui         -> {e}"),
    }

    match &report.fake_nitro {
        Ok(f) => {
            let resolved = f.resolved_count();
            let total = phencord_sigscan::FakeNitroSigs::TOTAL_HOOKS;
            let tag = if resolved == total {
                "[OK]  "
            } else if resolved > 0 {
                "[WARN]"
            } else {
                "[FAIL]"
            };
            println!(
                "{tag} fake_nitro   -> ({resolved}/{total}) feat={:?}, caps={:?}, stream={:?}, themes={:?}, emoji={:?}, sticker={:?}, create_msg={:?}, sched_msg={:?}, parse_json={:?}, edit_poll={:?}, str_val={:?}, msg_in={:?}, ctx={:?}, perms={:?}, golive_promo={:?}, typing={:?}, sticker_send={:?}",
                f.has_premium_feature_rva.map(|r| format!("{r:#x}")),
                f.build_user_caps_rva.map(|r| format!("{r:#x}")),
                f.can_stream_core_rva.map(|r| format!("{r:#x}")),
                f.custom_themes_nitro_rva.map(|r| format!("{r:#x}")),
                f.emoji_disabled_reason_rva.map(|r| format!("{r:#x}")),
                f.sticker_pack_disabled_rva.map(|r| format!("{r:#x}")),
                f.create_message_to_value_rva.map(|r| format!("{r:#x}")),
                f.sched_message_to_value_rva.map(|r| format!("{r:#x}")),
                f.parse_json_value_rva.map(|r| format!("{r:#x}")),
                f.edit_message_poll_rva.map(|r| format!("{r:#x}")),
                f.json_str_to_value_rva.map(|r| format!("{r:#x}")),
                f.from_str_message_rva.map(|r| format!("{r:#x}")),
                f.emoji_ctx_builder_rva.map(|r| format!("{r:#x}")),
                f.channel_perms_rva.map(|r| format!("{r:#x}")),
                f.golive_promo_guard_rva.map(|r| format!("{r:#x}")),
                f.trigger_typing_rva.map(|r| format!("{r:#x}")),
                f.sticker_send_reason_rva.map(|r| format!("{r:#x}")),
            );
        }
        Err(e) => println!("[FAIL] fake_nitro   -> {e}"),
    }

    match &report.plugin_hooks {
        Ok(p) => {
            println!(
                "[OK]   plugin_hooks -> sound={:?}, call_idle={:?}, gateway_dispatch={:?}, voice_join={:?}, experiments={:?}, presence={:?}",
                p.sound_cmd_send_rva.map(|r| format!("{r:#x}")),
                p.call_idle_poll_rva.map(|r| format!("{r:#x}")),
                p.gateway_dispatch_rva.map(|r| format!("{r:#x}")),
                p.voice_join_guard_rva.map(|r| format!("{r:#x}")),
                p.experiments_page_vis_rva.map(|r| format!("{r:#x}")),
                p.presence_update_rva.map(|r| format!("{r:#x}")),
            );
            println!(
                "       wave2_ui     -> expand_roles={:?}, typing_anim=({:?}, {:?}), loading_quotes=({:?}, branch={:?}), mosaic=({:?}, single={:?}, grow={:?})",
                p.expand_roles_rva.map(|r| format!("{r:#x}")),
                p.typing_dots_anim_patch.as_ref().map(|c| format!("{:#x}", c.rva)),
                p.typing_dots_leaf_anim_patch.as_ref().map(|c| format!("{:#x}", c.rva)),
                p.translate_i18n_rva.map(|r| format!("{r:#x}")),
                p.loading_quote_branch_patch.as_ref().map(|c| format!("{:#x}", c.rva)),
                p.mosaic_layout_rva.map(|r| format!("{r:#x}")),
                p.mosaic_single_row_rva.map(|r| format!("{r:#x}")),
                p.mosaic_row_grow_rva.map(|r| format!("{r:#x}")),
            );
            println!(
                "       ghost_alive  -> {:?}, animate_gate={:?}, stash={:?}, restore={:?}, reserve_slot={:?}",
                hex_opt(p.ghost_alive_rva),
                hex_opt(p.ghost_animate_gate_rva),
                hex_opt(p.ghost_stash_rva),
                hex_opt(p.ghost_restore_rva),
                hex_opt(p.ghost_reserve_slot_rva)
            );
            println!("       invites_paused -> {:?}", hex_opt(p.invites_paused_rva));
            println!(
                "       hidden_channels -> entry_gate={:?}, can_view={:?}",
                p.hidden_channels.map(|h| format!("{:#x}", h.entry_gate_rva)),
                p.hidden_channels.map(|h| format!("{:#x}", h.can_view_rva)),
            );
            println!(
                "       better_folders -> toggle={:?}, silent_set={:?}, collapse_all={:?}",
                p.better_folders.map(|b| format!("{:#x}", b.toggle_rva)),
                p.better_folders.map(|b| format!("{:#x}", b.silent_set_rva)),
                p.better_folders.map(|b| format!("{:#x}", b.collapse_all_rva)),
            );
            println!(
                "       avatar_zoom  -> slider_max={:?}, clamp_max={:?}",
                p.avatar_zoom.map(|z| format!("{:#x}", z.slider_max.disp_rva)),
                p.avatar_zoom.map(|z| format!("{:#x}", z.clamp_max.disp_rva)),
            );
            check_actions::print_composer_hooks_report(p);
            print!("{}", check_actions::format_message_gates_report(&p.message_gates));
        }
        Err(e) => println!("[FAIL] plugin_hooks -> {e}"),
    }
    check_actions::print_extended_reports(&report);
    Ok(())
}
