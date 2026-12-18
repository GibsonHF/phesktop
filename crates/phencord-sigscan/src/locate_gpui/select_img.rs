//! `gpui::Img` and `Mana::Select` widget builder locators.

use std::collections::HashSet;

use crate::func_decode::{self, StepOp};
use crate::image::{BinaryImage, CodeRef};
use crate::locate_settings::resolve_real_call;

use super::{decode_handler_offset, is_glue};

/// Decodes `(img_from_url_rva, img_into_element_rva, div_child_img_rva)` anchored on `"custom-themes-banner-art"`.
pub(super) fn locate_img_helpers(
    img: &BinaryImage<'_>,
    banner_art_vas: &HashSet<u64>,
    div_new_va: u64,
    refs: &[CodeRef],
) -> (Option<u64>, Option<u64>, Option<u64>) {
    for r in refs {
        if !banner_art_vas.contains(&r.target_va) {
            continue;
        }
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        let steps = func_decode::decode_func(img, range.start, range.end);
        let Some(id_idx) = steps.iter().position(|s| s.va == r.insn_va) else {
            continue;
        };
        // Walk backward for `"https://"` URL load -> first real call after it is `img_from_url`.
        let img_from_url = steps[..id_idx]
            .iter()
            .enumerate()
            .rev()
            .take(24)
            .find(|(_, s)| {
                matches!(s.op, StepOp::Addr { target, .. } if img.read_va(target, 8) == Some(b"https://"))
            })
            .and_then(|(u_idx, _)| {
                steps[u_idx + 1..id_idx].iter().find_map(|s| match s.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                })
            });
        // First non-glue call after `"custom-themes-banner-art"` is `img_into_element(sret, ptr, id_ptr, id_len)`.
        let img_into = steps[id_idx + 1..]
            .iter()
            .enumerate()
            .take(8)
            .find_map(|(rel, s)| {
                let StepOp::Call { target } = s.op else {
                    return None;
                };
                let real = resolve_real_call(img, target)?;
                let r = img.find_function(real)?;
                (r.end.saturating_sub(r.start) >= 0x40).then_some((id_idx + 1 + rel, real))
            });
        let Some((into_idx, img_into_va)) = img_into else {
            continue;
        };
        // Walk forward up to the next `div()` constructor (`div_new_va`) — intermediate `.w()`/`.h()`
        // calls may load `#[track_caller]` `Location`s in `2.0.101686` — and pick `div_child_img`.
        let mut div_child_img = None;
        for s in steps[into_idx + 1..].iter().take(72) {
            if let StepOp::Call { target } = s.op {
                if let Some(real) = resolve_real_call(img, target) {
                    if real == div_new_va {
                        break;
                    }
                    if let Some(cr) = img.find_function(real) {
                        let sz = cr.end.saturating_sub(cr.start);
                        if (0x28..=0x100).contains(&sz) {
                            let csteps = func_decode::decode_func(img, cr.start, cr.end);
                            let has_vt = csteps.iter().any(|cs| matches!(cs.op, StepOp::Addr { .. }))
                                || csteps
                                    .iter()
                                    .find_map(|cs| match cs.op {
                                        StepOp::Call { target } => resolve_real_call(img, target),
                                        _ => None,
                                    })
                                    .is_some_and(|first_callee| {
                                        func_decode::decode_func_at(img, first_callee)
                                            .iter()
                                            .any(|fs| matches!(fs.op, StepOp::Addr { .. }))
                                    });
                            let call_cnt = csteps
                                .iter()
                                .filter(|cs| matches!(cs.op, StepOp::Call { .. }))
                                .count();
                            if has_vt && call_cnt >= 2 {
                                div_child_img = Some(real);
                            }
                        }
                    }
                }
            }
        }
        if let (Some(u), Some(c)) = (img_from_url, div_child_img) {
            return (
                Some(img.va_to_rva(u)),
                Some(img.va_to_rva(img_into_va)),
                Some(img.va_to_rva(c)),
            );
        }
    }
    (None, None, None)
}

/// Decodes native `Mana::Select` helpers anchored on `"add-game-select"`.
/// Returns `(select_new, select_options, options_takes_vec, options_vec_off, div_child_select, selected_off, placeholder_off, on_change_off)`.
#[allow(clippy::type_complexity)]
pub(super) fn locate_select_helpers(
    img: &BinaryImage<'_>,
    add_game_select_vas: &HashSet<u64>,
    div_new_va: u64,
    refs: &[CodeRef],
) -> (
    Option<u64>,
    Option<u64>,
    bool,
    Option<usize>,
    Option<u64>,
    Option<usize>,
    Option<usize>,
    Option<usize>,
) {
    for r in refs {
        if !add_game_select_vas.contains(&r.target_va) {
            continue;
        }
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        let steps = func_decode::decode_func(img, range.start, range.end);
        let Some(id_idx) = steps.iter().position(|s| s.va == r.insn_va) else {
            continue;
        };

        // Collect all non-glue calls after `"add-game-select"` up to the next `div()` constructor
        // (intermediate fluent builders may load `#[track_caller]` `Location`s in `2.0.101686`).
        let mut calls: Vec<u64> = Vec::new();
        for s in steps[id_idx + 1..].iter().take(160) {
            if let StepOp::Call { target } = s.op {
                if let Some(real) = resolve_real_call(img, target) {
                    if real == div_new_va {
                        break;
                    }
                    if !is_glue(img, real) {
                        calls.push(real);
                    }
                }
            }
        }

        // First substantial call is `Select::new` (`>= 0x100` bytes).
        let Some(select_new_va) = calls.iter().copied().find(|&va| {
            img.find_function(va)
                .map(|fn_r| fn_r.end.saturating_sub(fn_r.start) >= 0x100)
                .unwrap_or(false)
        }) else {
            continue;
        };

        // Decode `placeholder_off` from `Select::placeholder` (reads `ldrb [x0, #off]` where `off` in `0x200..=0x380`).
        let mut placeholder_off = None;
        let mut placeholder_fn_va = None;
        let mut selected_off = None;
        let mut selected_fn_va = None;
        let mut on_change_off = None;
        let mut on_change_pos = None;
        let new_byte_offsets: Vec<usize> = func_decode::decode_func_at(img, select_new_va)
            .iter()
            .filter_map(|s| match s.op {
                StepOp::Store {
                    base,
                    offset,
                    size: 1,
                    ..
                } if !func_decode::is_stack_reg(img.arch, base) => Some(offset as usize),
                _ => None,
            })
            .collect();

        for (idx, &callee) in calls.iter().enumerate() {
            if callee == select_new_va {
                continue;
            }
            let csteps = func_decode::decode_func_at(img, callee);
            if placeholder_off.is_none() {
                if let Some(off) = csteps.iter().take(20).find_map(|s| match s.op {
                    StepOp::Load {
                        base,
                        offset,
                        size: 1,
                        ..
                    } if !func_decode::is_stack_reg(img.arch, base)
                        && (0x200..=0x380).contains(&offset) =>
                    {
                        Some(offset as usize)
                    }
                    _ => None,
                }) {
                    placeholder_off = Some(off);
                    placeholder_fn_va = Some(callee);
                    continue;
                }
            }
            if selected_off.is_none() {
                if let Some(off) =
                    decode_selected_off(img, callee, select_new_va, &new_byte_offsets)
                {
                    selected_off = Some(off);
                    selected_fn_va = Some(callee);
                    continue;
                }
            }
            if on_change_off.is_none() {
                if let Some(off) = decode_handler_offset(img, callee) {
                    if off >= 0x300 {
                        on_change_off = Some(off);
                        on_change_pos = Some(idx);
                    }
                }
            }
        }

        // `div_child_select` is the very next non-glue call after `Select::on_change`.
        let div_child_select_va = on_change_pos.and_then(|p| calls.get(p + 1).copied());

        // `Select::options(&[SelectOption])` sits immediately after `Select::selected` (skipping any SEH funclets),
        // adding the options Vec offset (`0x1f8`/`0x200`, in `0x180..=0x260`) and calling the slice-clone helper (`0x138` stride).
        let arg0 = func_decode::arg0_reg(img);
        let search_anchor = selected_fn_va.unwrap_or(select_new_va);
        let mut select_options_takes_vec = false;
        let mut slice_vec_off: Option<usize> = None;
        let mut select_options_va = img.find_function(search_anchor).and_then(|anchor_r| {
            let start_idx = img.function_starts.partition_point(|&va| va < anchor_r.end);
            for &cand in img.function_starts[start_idx..].iter().take(10) {
                let Some(cr) = img.find_function(cand) else {
                    continue;
                };
                let sz = cr.end.saturating_sub(cr.start);
                if !(0x20..=0x70).contains(&sz) {
                    continue;
                }
                let csteps = func_decode::decode_func(img, cr.start, cr.end);
                let vec_off = csteps.iter().find_map(|s| match s.op {
                    StepOp::AddImm { rd, rn, imm }
                        if rd == arg0
                            && !func_decode::is_stack_reg(img.arch, rn)
                            && (0x180..=0x260).contains(&imm) =>
                    {
                        Some(imm as usize)
                    }
                    _ => None,
                });
                let calls_clone = csteps.iter().any(|s| {
                    if let StepOp::Call { target } = s.op {
                        // Genuine `Vec<SelectOption>::extend_from_slice` clones `0x138`-byte
                        // `SelectOption` structs (~0x500..=0x800 B), rejecting small `Map<Iter>`
                        // monomorphizations (`~0x150` B) whose item type is not `SelectOption`.
                        let inner_sz = img
                            .find_function(target)
                            .map(|r| r.end.saturating_sub(r.start))
                            .unwrap_or(0);
                        if inner_sz < 0x280 {
                            return false;
                        }
                        let inner = func_decode::decode_func_at(img, target);
                        inner
                            .iter()
                            .take(32)
                            .any(|cs| matches!(cs.op, StepOp::MovImm { value: 0x138, .. }))
                    } else {
                        false
                    }
                });
                if let Some(off) = vec_off {
                    if calls_clone {
                        slice_vec_off = Some(off);
                        return Some(cand);
                    }
                }
            }
            None
        });

        let options_vec_off = slice_vec_off.or_else(|| decode_select_options_vec_off(img, select_new_va));

        // Windows `2.0.101686`: `Select::options(Vec<SelectOption>)` sits near `Select::placeholder`
        // (`0x80..=0x1a0` bytes, inline `imul 0x138` + options `Vec` loads in `0x1e0..=0x230`).
        if select_options_va.is_none() {
            if let Some(ph_va) = placeholder_fn_va {
                if let Some(found) = locate_select_options_vec_near(img, ph_va) {
                    select_options_va = Some(found);
                    select_options_takes_vec = true;
                }
            }
        }

        if (select_options_va.is_some() || options_vec_off.is_some())
            && div_child_select_va.is_some()
        {
            return (
                Some(img.va_to_rva(select_new_va)),
                select_options_va.map(|v| img.va_to_rva(v)),
                select_options_takes_vec,
                options_vec_off,
                div_child_select_va.map(|v| img.va_to_rva(v)),
                selected_off,
                placeholder_off,
                on_change_off,
            );
        }
    }
    (None, None, false, None, None, None, None, None)
}

fn decode_selected_off(
    img: &BinaryImage<'_>,
    callee: u64,
    select_new_va: u64,
    new_byte_offsets: &[usize],
) -> Option<usize> {
    let near = callee.abs_diff(select_new_va) <= 0x400;
    func_decode::decode_func_at(img, callee)
        .iter()
        .find_map(|s| match s.op {
            StepOp::Store {
                base,
                offset,
                size: 1,
                ..
            } if !func_decode::is_stack_reg(img.arch, base)
                && (0x200..=0x380).contains(&offset)
                && (near || new_byte_offsets.contains(&(offset as usize))) =>
            {
                Some(offset as usize)
            }
            _ => None,
        })
}

/// Decodes `Select.options: Vec<SelectOption>` offset (`0x1f8` in `2.0.101081`, `0x200` in
/// `2.0.101686`) from `Select::new` by finding its first empty-`Vec` dangling pointer store
/// (`[self + off + 8] = 8` with `off` in `0x1d0..=0x230`).
fn decode_select_options_vec_off(img: &BinaryImage<'_>, select_new_va: u64) -> Option<usize> {
    let steps = func_decode::decode_func_at(img, select_new_va);
    let mut eight_regs: HashSet<u8> = HashSet::new();
    for s in &steps {
        match s.op {
            StepOp::MovImm { reg, value: 8 } => {
                eight_regs.insert(reg);
            }
            StepOp::MovImm { reg, .. } | StepOp::Load { reg, .. } | StepOp::Addr { reg, .. } => {
                eight_regs.remove(&reg);
            }
            StepOp::Store {
                reg: Some(sr),
                base,
                offset,
                size: 8,
                ..
            } if eight_regs.contains(&sr)
                && !func_decode::is_stack_reg(img.arch, base)
                && (0x1d8..=0x238).contains(&offset)
                && offset % 8 == 0 =>
            {
                return Some((offset - 8) as usize);
            }
            _ => {}
        }
    }
    None
}

fn locate_select_options_vec_near(img: &BinaryImage<'_>, ph_va: u64) -> Option<u64> {
    let start_idx = img.function_starts.partition_point(|&va| va < ph_va);
    let stride_bytes = 0x138u32.to_le_bytes();
    for &cand in img.function_starts[start_idx..].iter().take(96) {
        let Some(cr) = img.find_function(cand) else {
            continue;
        };
        let sz = cr.end.saturating_sub(cr.start);
        if !(0x80..=0x1a0).contains(&sz) {
            continue;
        }
        let Some(code) = img.text.slice_at(cr.start, sz as usize) else {
            continue;
        };
        if !code.windows(4).any(|w| w == stride_bytes) {
            continue;
        }
        let steps = func_decode::decode_func(img, cr.start, cr.end);
        let loads_opt_vec = steps.iter().any(|s| {
            matches!(
                s.op,
                StepOp::Load { base, offset, size: 8, .. }
                    if !func_decode::is_stack_reg(img.arch, base)
                        && (0x1e0..=0x230).contains(&offset)
            )
        });
        if loads_opt_vec {
            return Some(cand);
        }
    }
    None
}

#[cfg(test)]
mod tests;
