//! `Div`, `Switch`, `TextBlock`, and `ActionRow` child builder locators.

use std::collections::HashSet;

use crate::func_decode::{self, StepOp};
use crate::image::{BinaryImage, CodeRef};
use crate::locate_settings::resolve_real_call;

use super::{decode_handler_offset, decode_switch_string_off, is_glue};

pub(super) struct DevmodeDivSwitch {
    pub(super) caller_loc_va: u64,
    pub(super) div_new_va: u64,
    pub(super) div_flex_va: u64,
    pub(super) div_flex_col_va: u64,
    pub(super) switch_new_va: u64,
    pub(super) switch_into_div_va: u64,
    pub(super) switch_label_off: usize,
    pub(super) switch_desc_off: usize,
    pub(super) switch_on_change_off: usize,
}

pub(super) struct ActionRowDivs {
    pub(super) div_gap_va: Option<u64>,
    pub(super) div_style_mut_va: Option<u64>,
    pub(super) text_block_va: u64,
    pub(super) div_child_div_va: u64,
    pub(super) div_child_button_va: Option<u64>,
    pub(super) div_into_any_va: u64,
    pub(super) div_push_any_va: Option<u64>,
    pub(super) div_child_str_va: Option<u64>,
}

/// Locates `div_new`/`div_flex`/`div_flex_col` and `Switch` methods.
///
/// Tries `"set-devmode"` first (`2.0.101081`); falls back to `"phoenix-upload-logs"` for `div_*`
/// and `"a11y-switch-icons"` for `Switch::*` (`2.0.101686+`).
pub(super) fn locate_devmode_div_and_switch(
    img: &BinaryImage<'_>,
    devmode_vas: &HashSet<u64>,
    a11y_switch_vas: &HashSet<u64>,
    upload_logs_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<DevmodeDivSwitch, String> {
    if let Ok(ds) = locate_from_single_anchor(img, devmode_vas, refs) {
        return Ok(ds);
    }
    let (caller_loc_va, div_new_va, div_flex_va, div_flex_col_va) =
        locate_div_triple_after_upload_logs(img, upload_logs_vas, refs)?;
    let (switch_new_va, switch_into_div_va, switch_label_off, switch_desc_off, switch_on_change_off) =
        locate_switch_from_anchor(img, a11y_switch_vas, refs)?;
    Ok(DevmodeDivSwitch {
        caller_loc_va,
        div_new_va,
        div_flex_va,
        div_flex_col_va,
        switch_new_va,
        switch_into_div_va,
        switch_label_off,
        switch_desc_off,
        switch_on_change_off,
    })
}

fn locate_from_single_anchor(
    img: &BinaryImage<'_>,
    anchor_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<DevmodeDivSwitch, String> {
    let dev_ref = refs
        .iter()
        .find(|r| anchor_vas.contains(&r.target_va))
        .ok_or_else(|| "set-devmode reference not found".to_owned())?;
    let dev_fn = img
        .find_function(dev_ref.insn_va)
        .ok_or_else(|| "set-devmode function bounds not found".to_owned())?;
    let dev_steps = func_decode::decode_func(img, dev_fn.start, dev_fn.end);
    let dev_idx = dev_steps
        .iter()
        .position(|s| s.va == dev_ref.insn_va)
        .ok_or_else(|| "set-devmode instruction not decoded".to_owned())?;

    // Walk backward from `set-devmode` to find the `Location` load before `div_new`.
    let (loc_idx, caller_loc_va) = dev_steps[..dev_idx]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, s)| match s.op {
            StepOp::Addr { target, .. } if img.is_location_at(target) => Some((i, target)),
            _ => None,
        })
        .ok_or_else(|| "div_new caller Location not found before set-devmode".to_owned())?;

    let mut pre_calls = dev_steps[loc_idx + 1..dev_idx]
        .iter()
        .filter_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        });
    let div_new_va = pre_calls
        .next()
        .ok_or_else(|| "div_new not found after Location".to_owned())?;
    let div_flex_va = pre_calls
        .next()
        .ok_or_else(|| "div_flex not found after div_new".to_owned())?;
    let div_flex_col_va = pre_calls
        .next()
        .ok_or_else(|| "div_flex_col not found after div_flex".to_owned())?;

    let (switch_new_va, switch_into_div_va, switch_label_off, switch_desc_off, switch_on_change_off) =
        decode_switch_after_ref(img, &dev_steps, dev_idx, dev_ref.target_va)?;

    Ok(DevmodeDivSwitch {
        caller_loc_va,
        div_new_va,
        div_flex_va,
        div_flex_col_va,
        switch_new_va,
        switch_into_div_va,
        switch_label_off,
        switch_desc_off,
        switch_on_change_off,
    })
}

fn locate_div_triple_after_upload_logs(
    img: &BinaryImage<'_>,
    upload_logs_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<(u64, u64, u64, u64), String> {
    let uref = refs
        .iter()
        .find(|r| upload_logs_vas.contains(&r.target_va))
        .ok_or_else(|| "phoenix-upload-logs reference not found".to_owned())?;
    let ufn = img
        .find_function(uref.insn_va)
        .ok_or_else(|| "phoenix-upload-logs function bounds not found".to_owned())?;
    let steps = func_decode::decode_func(img, ufn.start, ufn.end);
    let uidx = steps
        .iter()
        .position(|s| s.va == uref.insn_va)
        .ok_or_else(|| "phoenix-upload-logs instruction not decoded".to_owned())?;
    for (rel, s) in steps[uidx + 1..].iter().enumerate() {
        let StepOp::Addr { target, .. } = s.op else {
            continue;
        };
        if !img.is_location_at(target) {
            continue;
        }
        let loc_idx = uidx + 1 + rel;
        let mut calls = steps[loc_idx + 1..]
            .iter()
            .take(18)
            .filter_map(|n| match n.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            });
        if let (Some(dnew), Some(dflex), Some(dflex_col)) =
            (calls.next(), calls.next(), calls.next())
        {
            if dnew != dflex
                && dflex != dflex_col
                && dnew != dflex_col
                && dflex.abs_diff(dflex_col) <= 0x2000
                && dnew.abs_diff(dflex) <= 0x100000
            {
                return Ok((target, dnew, dflex, dflex_col));
            }
        }
    }
    Err("div_new/div_flex/div_flex_col triple not found after phoenix-upload-logs".to_owned())
}

fn locate_switch_from_anchor(
    img: &BinaryImage<'_>,
    anchor_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<(u64, u64, usize, usize, usize), String> {
    let sref = refs
        .iter()
        .find(|r| anchor_vas.contains(&r.target_va))
        .ok_or_else(|| "a11y-switch-icons reference not found".to_owned())?;
    let sfn = img
        .find_function(sref.insn_va)
        .ok_or_else(|| "a11y-switch-icons function bounds not found".to_owned())?;
    let steps = func_decode::decode_func(img, sfn.start, sfn.end);
    let sidx = steps
        .iter()
        .position(|s| s.va == sref.insn_va)
        .ok_or_else(|| "a11y-switch-icons instruction not decoded".to_owned())?;
    decode_switch_after_ref(img, &steps, sidx, sref.target_va)
}

fn decode_switch_after_ref(
    img: &BinaryImage<'_>,
    dev_steps: &[func_decode::Step],
    dev_idx: usize,
    blob_start: u64,
) -> Result<(u64, u64, usize, usize, usize), String> {
    let blob_end = blob_start + 0x400;
    let after_calls: Vec<(usize, u64)> = dev_steps[dev_idx + 1..]
        .iter()
        .enumerate()
        .filter_map(|(rel, s)| match s.op {
            StepOp::Call { target } => {
                resolve_real_call(img, target).map(|c| (dev_idx + 1 + rel, c))
            }
            _ => None,
        })
        .collect();

    let &(sw_idx, switch_new_va) = after_calls
        .first()
        .ok_or_else(|| "Switch::new not found after switch anchor".to_owned())?;

    // Collect non-glue calls after `Switch::new` that don't load i18n literals from the same blob.
    // Ignore repeated calls to the same helper (e.g. `memcpy` on Windows MSVC, where `memcpy` is
    // larger than 32 bytes and repeats between every large-struct builder call).
    let mut call_counts: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    for &(_, callee) in after_calls.iter().skip(1).take(24) {
        *call_counts.entry(callee).or_insert(0) += 1;
    }
    let mut setters = Vec::new();
    let mut prev_call_idx = sw_idx;
    for &(c_idx, callee) in after_calls.iter().skip(1) {
        let gap_loads_blob = dev_steps[prev_call_idx + 1..c_idx].iter().any(|s| {
            matches!(s.op, StepOp::Addr { target, .. } if target >= blob_start && target < blob_end)
        });
        prev_call_idx = c_idx;
        if !gap_loads_blob
            && !is_glue(img, callee)
            && call_counts.get(&callee).copied().unwrap_or(0) <= 2
        {
            setters.push(callee);
            if setters.len() == 10 {
                break;
            }
        }
    }
    if setters.len() < 4 {
        return Err(format!(
            "expected at least 4 Switch setters after switch anchor, got {}",
            setters.len()
        ));
    }

    let (lbl_pos, switch_label_off) = setters
        .iter()
        .enumerate()
        .find_map(|(i, &va)| decode_switch_string_off(img, va).map(|o| (i, o)))
        .ok_or_else(|| "Switch::label offset not decoded".to_owned())?;
    let (desc_pos, switch_desc_off) = setters
        .iter()
        .enumerate()
        .skip(lbl_pos + 1)
        .find_map(|(i, &va)| {
            decode_switch_string_off(img, va)
                .filter(|&o| o != switch_label_off)
                .map(|o| (i, o))
        })
        .ok_or_else(|| "Switch::description offset not decoded".to_owned())?;
    let (chg_pos, switch_on_change_off) = setters
        .iter()
        .enumerate()
        .skip(desc_pos + 1)
        .find_map(|(i, &va)| decode_handler_offset(img, va).map(|o| (i, o)))
        .ok_or_else(|| "Switch::on_change offset not decoded".to_owned())?;
    let switch_into_div_va = *setters
        .get(chg_pos + 1)
        .ok_or_else(|| "Switch::into_div not found after Switch::on_change".to_owned())?;

    Ok((
        switch_new_va,
        switch_into_div_va,
        switch_label_off,
        switch_desc_off,
        switch_on_change_off,
    ))
}

/// 3. Decode `ActionRow` to extract `div_gap`, `div_style_mut`, `text_block`, `div_child_div`,
///    `div_child_button`, `div_into_any`, `div_push_any`, and `div_child_str`.
pub(super) fn locate_action_row_children(
    img: &BinaryImage<'_>,
    action_row_va: u64,
    div_new_va: u64,
    div_flex_va: u64,
) -> Result<ActionRowDivs, String> {
    let ar_calls: Vec<u64> = func_decode::decode_func_at(img, action_row_va)
        .into_iter()
        .filter_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        })
        .collect();

    let first_div = ar_calls
        .iter()
        .position(|&c| c == div_new_va)
        .ok_or_else(|| "ActionRow missing first div_new".to_owned())?;
    let second_div = ar_calls[first_div + 1..]
        .iter()
        .position(|&c| c == div_new_va)
        .map(|rel| first_div + 1 + rel)
        .ok_or_else(|| "ActionRow missing second div_new".to_owned())?;

    if second_div < 4 {
        return Err("ActionRow layout unexpected before second div_new".to_owned());
    }
    let div_child_div_va = ar_calls[second_div - 1];
    let text_block_va = ar_calls[second_div - 4];
    let div_child_button_va = ar_calls
        .iter()
        .rposition(|&c| c == div_child_div_va)
        .filter(|&pos| pos > second_div + 1)
        .map(|pos| ar_calls[pos - 1]);

    // Look for `div_gap` / `div_py` between `first_div` and `div_flex`: its body calls `div_style_mut` first.
    let mut div_gap_va = None;
    let mut div_style_mut_va = None;
    for &callee in &ar_calls[first_div + 1..second_div] {
        if callee == div_flex_va {
            break;
        }
        let csteps = func_decode::decode_func_at(img, callee);
        let first_call = csteps.iter().take(12).find_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        });
        let stores_two_qwords_to_x0 = csteps
            .iter()
            .take(16)
            .filter(|s| {
                matches!(
                    s.op,
                    StepOp::Store {
                        base: 0,
                        size: 8,
                        offset,
                        ..
                    } if (0x100..=0x300).contains(&offset)
                )
            })
            .count()
            >= 2;
        if let (Some(sm), true) = (first_call, stores_two_qwords_to_x0) {
            div_gap_va = Some(callee);
            div_style_mut_va = Some(sm);
            break;
        }
    }

    // Inside `div_child_div`: 1st real call = `div_into_any`, 2nd real call = `div_push_any`.
    let child_calls: Vec<u64> = func_decode::decode_func_at(img, div_child_div_va)
        .into_iter()
        .filter_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        })
        .collect();
    let div_into_any_va = *child_calls
        .first()
        .ok_or_else(|| "div_into_any not found inside div_child_div".to_owned())?;
    let div_push_any_va = child_calls.get(1).copied();

    // `div_child_str` sits right next to `div_child_div` (same shape before `ret`: calls `<SharedString as IntoElement>::into_any_element`
    // then `div_push_any`, optionally followed by a `memcpy` on Windows MSVC).
    let div_child_str_va = div_push_any_va.and_then(|push_va| {
        let idx = img.function_starts.binary_search(&div_child_div_va).ok()?;
        let start = idx.saturating_sub(3);
        let end = (idx + 8).min(img.function_starts.len());
        for &cand in &img.function_starts[start..end] {
            if cand == div_child_div_va {
                continue;
            }
            let ccalls: Vec<u64> = func_decode::decode_func_at(img, cand)
                .into_iter()
                .take_while(|s| !matches!(s.op, StepOp::Ret))
                .filter_map(|s| match s.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                })
                .collect();
            if (ccalls.len() == 2 || ccalls.len() == 3)
                && ccalls[1] == push_va
                && ccalls[0] != div_into_any_va
            {
                return Some(cand);
            }
        }
        None
    });

    Ok(ActionRowDivs {
        div_gap_va,
        div_style_mut_va,
        text_block_va,
        div_child_div_va,
        div_child_button_va,
        div_into_any_va,
        div_push_any_va,
        div_child_str_va,
    })
}
