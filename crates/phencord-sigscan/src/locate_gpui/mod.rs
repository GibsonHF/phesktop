//! Build-independent GPUI / Mana widget builder locators (`Div`, `TextBlock`, `Switch`,
//! `Button`, `ActionRow`) anchored on `"set-devmodeDeveloper Mode"` and `"phoenix-upload-logs"`.

mod button;
mod div_switch;
mod interactivity;
mod select_img;
mod style;
mod ui_tap;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, StepOp};
use crate::image::{BinaryImage, CodeRef};
use crate::locate_settings::resolve_real_call;

pub use ui_tap::UiTapSigs;

/// Decoded `gpui::StyleRefinement` field offsets (read by field name from its derived `Debug::fmt`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct StyleOffsets {
    pub bytes: usize,
    pub font_weight: usize,
    pub font_size: usize,
    pub line_height: usize,
    pub text_color: usize,
    pub flex_grow: usize,
    pub flex_shrink: usize,
    pub opacity: usize,
    pub border_widths: usize,
    pub corner_radii: usize,
    pub background: usize,
    pub padding: usize,
    pub gap: usize,
    pub size: usize,
    pub min_size: usize,
    pub max_size: usize,
    pub margin: usize,
    pub inset: usize,
    pub border_color: usize,
    pub overflow: usize,
    pub position: usize,
    pub flex_wrap: usize,
    pub align_items: usize,
    pub justify_content: usize,
    pub mouse_cursor: usize,
    #[serde(default)]
    pub display: Option<usize>,
    #[serde(default)]
    pub flex_direction: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuiSigs {
    pub caller_loc_rva: u64,
    pub div_new_rva: u64,
    pub div_flex_rva: u64,
    pub div_flex_col_rva: u64,
    pub div_gap_rva: Option<u64>,
    pub div_style_mut_rva: Option<u64>,
    pub div_id_rva: Option<u64>,
    pub div_interactivity_rva: Option<u64>,
    pub div_child_div_rva: u64,
    pub div_child_button_rva: Option<u64>,
    pub div_child_str_rva: Option<u64>,
    #[serde(default)]
    pub img_from_url_rva: Option<u64>,
    #[serde(default)]
    pub img_into_element_rva: Option<u64>,
    #[serde(default)]
    pub div_child_img_rva: Option<u64>,
    pub div_into_any_rva: u64,
    pub stateful_into_any_rva: Option<u64>,
    pub div_push_any_rva: Option<u64>,
    pub interactivity_occlude_off: Option<usize>,
    #[serde(default)]
    pub interactivity_hover_style_off: Option<usize>,
    #[serde(default)]
    pub interactivity_style_size: Option<usize>,
    pub mouse_down_vec_off: Option<usize>,
    pub raw_vec_grow_rva: Option<u64>,
    pub hitbox_is_hovered_rva: Option<u64>,
    pub text_block_rva: u64,
    pub switch_new_rva: u64,
    pub switch_into_div_rva: u64,
    pub switch_label_off: usize,
    pub switch_desc_off: usize,
    pub switch_on_change_off: usize,
    pub button_new_rva: u64,
    pub button_on_click_off: usize,
    pub button_variant_off: Option<usize>,
    pub button_scale_off: Option<usize>,
    #[serde(default)]
    pub button_icon_off: Option<usize>,
    #[serde(default)]
    pub button_icon_only_off: Option<usize>,
    #[serde(default)]
    pub button_icon_size_off: Option<usize>,
    #[serde(default)]
    pub button_label_off: Option<usize>,
    #[serde(default)]
    pub button_min_width_off: Option<usize>,
    #[serde(default)]
    pub button_bg_off: Option<usize>,
    #[serde(default)]
    pub button_border_off: Option<usize>,
    #[serde(default)]
    pub button_fg_off: Option<usize>,
    #[serde(default)]
    pub button_hover_fg_off: Option<usize>,
    #[serde(default)]
    pub button_height_off: Option<usize>,
    #[serde(default)]
    pub button_pad_x_off: Option<usize>,
    #[serde(default)]
    pub select_new_rva: Option<u64>,
    #[serde(default)]
    pub select_options_rva: Option<u64>,
    /// `true` when `Select::options` takes `Vec<SelectOption>` by pointer (`(sret, select, *mut Vec)`)
    /// instead of a slice (`(sret, select, ptr, len)`), e.g. Windows `2.0.101686`.
    #[serde(default)]
    pub select_options_takes_vec: bool,
    /// `Select.options: Vec<SelectOption>` byte offset (`0x1f8` in `2.0.101081`, `0x200` in `2.0.101686`).
    #[serde(default)]
    pub select_options_vec_off: Option<usize>,
    #[serde(default)]
    pub div_child_select_rva: Option<u64>,
    #[serde(default)]
    pub select_selected_off: Option<usize>,
    #[serde(default)]
    pub select_placeholder_off: Option<usize>,
    #[serde(default)]
    pub select_on_change_off: Option<usize>,
    pub action_row_rva: u64,
    pub style: Option<StyleOffsets>,
    #[serde(default)]
    pub ui_tap: Option<UiTapSigs>,
}

/// Checks if a function is a tiny block copy or glue thunk (`<= 32` bytes).
pub(super) fn is_glue(img: &BinaryImage<'_>, va: u64) -> bool {
    img.find_function(va)
        .map(|r| r.end.saturating_sub(r.start) <= 32)
        .unwrap_or(true)
}

/// Extracts the `Option<SharedString>` field offset from `Switch::label` or `Switch::description`
/// (or its inner callee). Looks for `ldrb w*, [x*, #off]` or `add r, self, #off` followed by a
/// 16-byte store to `[self, #off]` where `0x20 <= off <= 0x180`.
pub(super) fn decode_switch_string_off(img: &BinaryImage<'_>, setter_va: u64) -> Option<usize> {
    let inspect = |fn_va: u64| -> Option<usize> {
        let steps = func_decode::decode_func_at(img, fn_va);
        steps.iter().take(32).find_map(|s| match s.op {
            StepOp::Load {
                base,
                offset,
                size: 1,
                ..
            } if !func_decode::is_stack_reg(img.arch, base)
                && (0x20..=0x180).contains(&offset) =>
            {
                Some(offset as usize)
            }
            _ => None,
        }).or_else(|| {
            // 2.0.101686 `Switch::description` drops in place via `add/lea r, self + #off`
            // followed immediately by a call to `drop_in_place`.
            steps.iter().take(24).enumerate().find_map(|(i, s)| match s.op {
                StepOp::AddImm { rn, imm, .. }
                    if !func_decode::is_stack_reg(img.arch, rn)
                        && (0x20..=0x180).contains(&imm)
                        && imm % 8 == 0
                        && steps[i + 1..].iter().take(4).any(|n| matches!(n.op, StepOp::Call { .. })) =>
                {
                    Some(imm as usize)
                }
                _ => None,
            })
        })
    };
    if let Some(off) = inspect(setter_va) {
        return Some(off);
    }
    // macOS arm64 wraps the setter in a small outer wrapper calling the real `Switch::label`/`description`.
    let outer_steps = func_decode::decode_func_at(img, setter_va);
    for s in outer_steps.iter().take(24) {
        if let StepOp::Call { target } = s.op {
            if let Some(real) = resolve_real_call(img, target) {
                if let Some(off) = inspect(real) {
                    return Some(off);
                }
            }
        }
    }
    None
}

/// Extracts `(rc_ptr, vtable_ptr)` field offset from `Switch::on_change`, `Button::on_click`, or `Select::on_change`.
/// Looks for `str x*, [x*, #off]` (`0x100..=0x480`, 8-byte aligned) followed shortly by an `Addr` (vtable).
pub(super) fn decode_handler_offset(img: &BinaryImage<'_>, setter_va: u64) -> Option<usize> {
    let inspect = |fn_va: u64| -> Option<usize> {
        let steps = func_decode::decode_func_at(img, fn_va);
        for (i, s) in steps.iter().enumerate() {
            if let StepOp::Store {
                base,
                offset,
                size: 8,
                ..
            } = s.op
            {
                if !func_decode::is_stack_reg(img.arch, base)
                    && (0x100..=0x480).contains(&offset)
                    && offset % 8 == 0
                {
                    // Confirm a vtable `Addr` appears right after this store (within 4 steps).
                    let has_vtable = steps[i + 1..]
                        .iter()
                        .take(4)
                        .any(|n| matches!(n.op, StepOp::Addr { .. }));
                    if has_vtable {
                        return Some(offset as usize);
                    }
                }
            }
        }
        None
    };
    if let Some(off) = inspect(setter_va) {
        return Some(off);
    }
    let outer = func_decode::decode_func_at(img, setter_va);
    for s in outer.iter().take(24) {
        if let StepOp::Call { target } = s.op {
            if let Some(off) = inspect(target) {
                return Some(off);
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn locate_gpui_from_refs(
    img: &BinaryImage<'_>,
    devmode_vas: &HashSet<u64>,
    a11y_switch_vas: &HashSet<u64>,
    upload_logs_vas: &HashSet<u64>,
    style_ref_vas: &HashSet<u64>,
    justify_vas: &HashSet<u64>,
    sidebar_landmark_vas: &HashSet<u64>,
    tooltip_hover_vas: &HashSet<u64>,
    banner_art_vas: &HashSet<u64>,
    add_game_select_vas: &HashSet<u64>,
    div_rs_slots: &HashSet<u64>,
    invalidation_rs_slots: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<GpuiSigs, String> {
    // 1. Anchor on `"set-devmode"` (2.0.101081) or `"phoenix-upload-logs"` + `"a11y-switch-icons"` (2.0.101686+).
    let ds = div_switch::locate_devmode_div_and_switch(
        img,
        devmode_vas,
        a11y_switch_vas,
        upload_logs_vas,
        refs,
    )?;

    // 2. Anchor on `"phoenix-upload-logs"` for `Button::new`, `Button::on_click`, and `ActionRow`.
    let btn = button::locate_button_and_action_row(
        img,
        upload_logs_vas,
        refs,
        ds.div_new_va,
        ds.div_flex_va,
    )?;

    // 3. Decode `ActionRow` to extract `div_gap`, `div_style_mut`, `text_block`, `div_child_div`,
    //    `div_child_button`, `div_into_any`, `div_push_any`, `div_child_str`.
    let ar = div_switch::locate_action_row_children(
        img,
        btn.action_row_va,
        ds.div_new_va,
        ds.div_flex_va,
    )?;

    // 4. `div_id`, `div_interactivity`, `stateful_into_any` anchored on `"user-settings-sidebar-landmark"`.
    let (div_id_va, stateful_into_any_va, div_interactivity_va) =
        interactivity::locate_sidebar_div_helpers(
            img,
            sidebar_landmark_vas,
            refs,
            ds.div_flex_va,
            ds.div_flex_col_va,
            ar.div_into_any_va,
        );

    let interactivity_occlude_off =
        interactivity::locate_interactivity_occlude_off(img, ds.div_new_va);
    let (mouse_down_vec_off, raw_vec_grow_rva, hitbox_is_hovered_rva) = match div_interactivity_va {
        Some(inter_va) => {
            interactivity::locate_mouse_down_helpers(img, tooltip_hover_vas, inter_va, refs)
        }
        None => (None, None, None),
    };
    let (img_from_url_rva, img_into_element_rva, div_child_img_rva) =
        select_img::locate_img_helpers(img, banner_art_vas, ds.div_new_va, refs);
    let (
        select_new_rva,
        select_options_rva,
        select_options_takes_vec,
        select_options_vec_off,
        div_child_select_rva,
        select_selected_off,
        select_placeholder_off,
        select_on_change_off,
    ) = select_img::locate_select_helpers(img, add_game_select_vas, ds.div_new_va, refs);

    let style = style::locate_style_offsets(img, style_ref_vas, justify_vas, refs);

    let ui_tap = ui_tap::locate_ui_tap(
        img,
        &ui_tap::UiTapAnchors {
            div_new_va: ds.div_new_va,
            div_into_any_va: ar.div_into_any_va,
            stateful_into_any_va,
            div_child_str_va: ar.div_child_str_va,
            div_id_va,
            div_style_mut_va: ar.div_style_mut_va,
            known_mouse_down_vec_off: mouse_down_vec_off,
            hitbox_is_hovered_rva,
            div_rs_slots,
            invalidation_rs_slots,
            refs,
        },
    );

    Ok(GpuiSigs {
        caller_loc_rva: img.va_to_rva(ds.caller_loc_va),
        div_new_rva: img.va_to_rva(ds.div_new_va),
        div_flex_rva: img.va_to_rva(ds.div_flex_va),
        div_flex_col_rva: img.va_to_rva(ds.div_flex_col_va),
        div_gap_rva: ar.div_gap_va.map(|v| img.va_to_rva(v)),
        div_style_mut_rva: ar.div_style_mut_va.map(|v| img.va_to_rva(v)),
        div_id_rva: div_id_va.map(|v| img.va_to_rva(v)),
        div_interactivity_rva: div_interactivity_va.map(|v| img.va_to_rva(v)),
        div_child_div_rva: img.va_to_rva(ar.div_child_div_va),
        div_child_button_rva: ar.div_child_button_va.map(|v| img.va_to_rva(v)),
        div_child_str_rva: ar.div_child_str_va.map(|v| img.va_to_rva(v)),
        img_from_url_rva,
        img_into_element_rva,
        div_child_img_rva,
        div_into_any_rva: img.va_to_rva(ar.div_into_any_va),
        stateful_into_any_rva: stateful_into_any_va.map(|v| img.va_to_rva(v)),
        div_push_any_rva: ar.div_push_any_va.map(|v| img.va_to_rva(v)),
        interactivity_occlude_off,
        interactivity_hover_style_off: ui_tap.as_ref().and_then(|t| {
            interactivity::locate_interactivity_hover_style_off(img, t.style_off)
        }),
        interactivity_style_size: ui_tap
            .as_ref()
            .and_then(|t| ui_tap::style_box_size(img, ds.div_new_va, t.style_off)),
        mouse_down_vec_off,
        raw_vec_grow_rva,
        hitbox_is_hovered_rva,
        text_block_rva: img.va_to_rva(ar.text_block_va),
        switch_new_rva: img.va_to_rva(ds.switch_new_va),
        switch_into_div_rva: img.va_to_rva(ds.switch_into_div_va),
        switch_label_off: ds.switch_label_off,
        switch_desc_off: ds.switch_desc_off,
        switch_on_change_off: ds.switch_on_change_off,
        button_new_rva: img.va_to_rva(btn.button_new_va),
        button_on_click_off: btn.button_on_click_off,
        button_variant_off: btn.button_variant_off,
        button_scale_off: btn.button_scale_off,
        button_icon_off: btn.button_icon_off,
        button_icon_only_off: btn.button_icon_only_off,
        button_icon_size_off: btn.button_icon_size_off,
        button_label_off: btn.button_label_off,
        button_min_width_off: btn.button_min_width_off,
        button_bg_off: btn.button_bg_off,
        button_border_off: btn.button_border_off,
        button_fg_off: btn.button_fg_off,
        button_hover_fg_off: btn.button_hover_fg_off,
        button_height_off: btn.button_height_off,
        button_pad_x_off: btn.button_pad_x_off,
        select_new_rva,
        select_options_rva,
        select_options_takes_vec,
        select_options_vec_off,
        div_child_select_rva,
        select_selected_off,
        select_placeholder_off,
        select_on_change_off,
        action_row_rva: img.va_to_rva(btn.action_row_va),
        style,
        ui_tap,
    })
}
