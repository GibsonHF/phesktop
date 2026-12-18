//! Human-readable `phencord check` formatters for `ActionSigs` and `MenuSigs`.

use std::fmt::Write as _;

use phencord_sigscan::{ActionSigs, ComposerHookSigs, MenuSigs, MessageGateSigs, ScanReport};

/// Formats the `actions` section of `phencord check`, showing core (`n/25`) and total (`m/75`)
/// counts plus an explicit `[OK]` or `[FAIL]` line for every field.
pub(crate) fn format_actions_report(actions: &Result<ActionSigs, String>) -> String {
    let mut out = String::new();
    match actions {
        Ok(a) => {
            let core_ok = a.core_resolved_count();
            let total_ok = a.resolved_count();
            let total = ActionSigs::TOTAL_FIELDS;
            let inlined_opts_ok = a.rest.options_default_rva.is_none()
                && a.rest.request_rva.is_some()
                && a.rest.options_drop_rva.is_some();
            let effective_ok = total_ok + usize::from(inlined_opts_ok);
            let status = if core_ok == ActionSigs::CORE_FIELDS && effective_ok == total {
                "[OK]  "
            } else {
                "[FAIL]"
            };
            let _ = writeln!(
                out,
                "{status} actions      -> ({core_ok}/{} core, {total_ok}/{total} total)",
                ActionSigs::CORE_FIELDS
            );
            for (name, val) in a.all_fields() {
                match val {
                    Some(v) => {
                        let _ = writeln!(out, "       [OK]   {name:<34} = {v:#x}");
                    }
                    None if name == "rest.options_default_rva" && inlined_opts_ok => {
                        let _ = writeln!(out, "       [SKIP] {name:<34} = inlined (inline init)");
                    }
                    None => {
                        let _ = writeln!(out, "       [FAIL] {name:<34} = NONE");
                    }
                }
            }
        }
        Err(e) => {
            let _ = writeln!(out, "[FAIL] actions      -> {e}");
        }
    }
    out
}

/// Formats the `menus` section of `phencord check`, showing total resolved count plus an explicit
/// `[OK]` or `[FAIL]` line for every context-menu, search, and floating-motion field.
pub(crate) fn format_menus_report(menus: &Result<MenuSigs, String>) -> String {
    let mut out = String::new();
    match menus {
        Ok(m) => {
            let total_ok = m.resolved_count();
            let total = MenuSigs::TOTAL_FIELDS;
            let status = if total_ok == total {
                "[OK]  "
            } else {
                "[FAIL]"
            };
            let _ = writeln!(
                out,
                "{status} menus        -> ({total_ok}/{total} total, p1={}, p2={}, search={}, motion={}, item={:?}, target_msg={:?}, hosted={:?})",
                m.has_pipeline1(),
                m.has_pipeline2(),
                m.has_search_serializer(),
                m.has_motion_fade(),
                m.menu_item_stride.map(|v| format!("{v:#x}")),
                m.msg_target_msg_off.map(|v| format!("{v:#x}")),
                m.hosted_item_stride.map(|v| format!("{v:#x}")),
            );
            for (name, val) in m.all_fields() {
                match val {
                    Some(v) => {
                        let _ = writeln!(out, "       [OK]   {name:<34} = {v:#x}");
                    }
                    None => {
                        let _ = writeln!(out, "       [FAIL] {name:<34} = NONE");
                    }
                }
            }
        }
        Err(e) => {
            let _ = writeln!(out, "[FAIL] menus        -> {e}");
        }
    }
    out
}

pub(crate) fn print_extended_reports(report: &ScanReport) {
    print!("{}", format_actions_report(&report.actions));
    print!("{}", format_menus_report(&report.menus));
}

pub(crate) fn format_message_gates_report(mg: &MessageGateSigs) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "       msg_gates    -> jump_alert={:?}, jump_gate={:?}, jump_defer={:?}, forum_post={:?}, upload_slot=({:?}, alt={:?}, fn_off={:?}, str={:?}, val={:?}, ins={:?}, drop={:?}, full={}, bare_drop={})",
        mg.jump_alert_rva.map(|r| format!("{r:#x}")),
        mg.jump_gate_rva.map(|r| format!("{r:#x}")),
        mg.jump_confirm_defer_rva.map(|r| format!("{r:#x}")),
        mg.forum_post_to_value_rva.map(|r| format!("{r:#x}")),
        mg.upload_slot_req_rva.map(|r| format!("{r:#x}")),
        mg.upload_slot_req_alt_rva.map(|r| format!("{r:#x}")),
        mg.upload_filename_off.map(|o| format!("{o:#x}")),
        mg.upload_string_from_rva.map(|r| format!("{r:#x}")),
        mg.upload_value_from_str_rva.map(|r| format!("{r:#x}")),
        mg.upload_map_insert_rva.map(|r| format!("{r:#x}")),
        mg.upload_drop_opt_val_rva.map(|r| format!("{r:#x}")),
        mg.upload_insert_returns_full,
        mg.upload_drop_is_bare_value,
    );
    out
}

pub(crate) fn format_composer_hooks_report(c: &ComposerHookSigs) -> String {
    let fmt_rva = |v: Option<u64>| v.map(|r| format!("{r:#x}"));
    let fmt_poll = |p: Option<phencord_sigscan::locate_plugins::PollSite>| {
        p.map(|s| format!("{:#x}@{:#x}", s.rva, s.state_offset))
    };
    format!(
        "       composer     -> ({}/{}) gif_send={:?} (url_off={:?}), sticker_send={:?}, masked_paste={:?}, burst_count={:?}, emoji_picker={:?}, toggle_burst={:?} (picker={:?}, intent={:?}, burst={:?}, takes_picker={}), quick_react={:?}, hover_shift={:?}\n",
        c.resolved_count(),
        ComposerHookSigs::TOTAL_HOOKS,
        fmt_poll(c.gif_picker_send),
        c.gif_url_off.map(|o| format!("{o:#x}")),
        fmt_poll(c.sticker_picker_send),
        fmt_rva(c.masked_url_paste_rva),
        fmt_rva(c.burst_playing_count_rva),
        fmt_rva(c.open_emoji_picker_rva),
        fmt_rva(c.toggle_burst_rva),
        c.chat_pane_picker_off.map(|o| format!("{o:#x}")),
        c.chat_pane_intention_off.map(|o| format!("{o:#x}")),
        c.chat_pane_burst_off.map(|o| format!("{o:#x}")),
        c.toggle_burst_takes_picker,
        fmt_rva(c.quick_reactions_take_rva),
        fmt_rva(c.hover_bar_shift_rva),
    )
}

pub(crate) fn print_composer_hooks_report(p: &phencord_sigscan::PluginHookSigs) {
    println!(
        "       client       -> message_alert={:?}, afk=({:?}, {:?}), remote_volume={:?}, select_channel={:?}, voice_tick={:?}, streamer_mode=(set={:?}, get={:?})",
        p.client.message_alert_rva.map(|r| format!("{r:#x}")),
        p.client.afk_move_rva.map(|r| format!("{r:#x}")),
        p.client.afk_disconnect_rva.map(|r| format!("{r:#x}")),
        p.client.remote_volume_rva.map(|r| format!("{r:#x}")),
        p.client.select_channel_rva.map(|r| format!("{r:#x}")),
        p.client.voice_tick_rva.map(|r| format!("{r:#x}")),
        p.client.streamer_set_rva.map(|r| format!("{r:#x}")),
        p.client.streamer_get_rva.map(|r| format!("{r:#x}")),
    );
    print!("{}", format_composer_hooks_report(&p.composer));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_every_action_field_with_ok_or_fail_and_counts() {
        let mut sigs = ActionSigs {
            app_borrow_mut_rva: Some(0x1234),
            entity_map_off: Some(0x28),
            ..ActionSigs::default()
        };
        sigs.rest.request_rva = Some(0x5678);
        sigs.store.read_lock_rva = Some(0x9abc);
        sigs.ops.pick_status_rva = Some(0xdef0);
        let text = format_actions_report(&Ok(sigs));
        assert!(text.starts_with("[FAIL] actions      -> (1/25 core, 5/75 total)\n"));
        assert!(text.contains("[OK]   app_borrow_mut_rva                 = 0x1234\n"));
        assert!(text.contains("[OK]   entity_map_off                     = 0x28\n"));
        assert!(text.contains("[OK]   rest.request_rva                   = 0x5678\n"));
        assert!(text.contains("[OK]   store.read_lock_rva                = 0x9abc\n"));
        assert!(text.contains("[OK]   ops.pick_status_rva                = 0xdef0\n"));
        assert!(text.contains("[FAIL] toast_rva                          = NONE\n"));
        // 1 summary line + 75 field lines.
        assert_eq!(text.lines().count(), 1 + ActionSigs::TOTAL_FIELDS);
    }

    #[test]
    fn formats_err_as_single_fail_line() {
        let text = format_actions_report(&Err("no action anchors resolved".to_owned()));
        assert_eq!(text, "[FAIL] actions      -> no action anchors resolved\n");
    }

    #[test]
    fn formats_every_menu_field_with_ok_or_fail_and_counts() {
        let sigs = MenuSigs {
            convert_app_menu_rva: Some(0x70c_138f),
            hosted_menu_render_rva: Some(0x8a3_f4b0),
            alloc_rva: Some(0x100),
            dealloc_rva: Some(0x200),
            search_query_serialize_rva: Some(0xc6a_d38f),
            motion_enter_rva: Some(0x97c_8610),
            ..MenuSigs::default()
        };
        let text = format_menus_report(&Ok(sigs));
        assert!(text.starts_with(
            "[FAIL] menus        -> (6/20 total, p1=true, p2=true, search=true, motion=false, item=None, target_msg=None, hosted=None)\n"
        ));
        assert!(text.contains("[OK]   convert_app_menu_rva               = 0x70c138f\n"));
        assert!(text.contains("[FAIL] motion_exit_rva                    = NONE\n"));
        assert_eq!(text.lines().count(), 1 + MenuSigs::TOTAL_FIELDS);
        assert_eq!(
            format_menus_report(&Err("missing".to_owned())),
            "[FAIL] menus        -> missing\n"
        );
    }
}
