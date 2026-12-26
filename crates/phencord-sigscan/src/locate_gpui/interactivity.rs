//! GPUI `Interactivity`, `Stateful<Div>`, mouse-down listener, and hitbox helper locators.

use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryImage, CodeRef};
use crate::locate_settings::resolve_real_call;

/// Decodes `Interactivity::hitbox_behavior` (`occlude_mouse`) offset from `Interactivity::default` (called by `div_new`).
///
/// `Interactivity::default` coalesces eight 1-byte fields into a single 8-byte store ending on
/// `hitbox_behavior: HitboxBehavior` (`+7`, immediately before `Option<CursorStyle>` at `+8`).
pub(super) fn locate_interactivity_occlude_off(
    img: &BinaryImage<'_>,
    div_new_va: u64,
) -> Option<usize> {
    let steps = func_decode::decode_func_at(img, div_new_va);
    for s in steps {
        let StepOp::Call { target } = s.op else {
            continue;
        };
        let Some(callee) = resolve_real_call(img, target) else {
            continue;
        };
        let Some(range) = img.find_function(callee) else {
            continue;
        };
        if range.end.saturating_sub(range.start) < 0x100 {
            continue;
        }
        let csteps = func_decode::decode_func(img, range.start, range.end);
        for (i, cs) in csteps.iter().enumerate() {
            if let StepOp::Store {
                base,
                offset,
                size: 8,
                ..
            } = cs.op
            {
                if (0x380..=0x700).contains(&offset) {
                    let has_prev_zero = csteps[i + 1..].iter().take(3).any(|n| {
                        matches!(
                            n.op,
                            StepOp::Store {
                                base: b2,
                                offset: o2,
                                size: 4,
                                imm: Some(0),
                                ..
                            } if b2 == base && o2 == offset - 8
                        )
                    });
                    if has_prev_zero {
                        // The 8-byte store writes `[offset .. offset + 8]`; byte `+7` is `HitboxBehavior`
                        // (`0 = Normal`, `1 = BlockMouse`, `2 = BlockMouseExceptScroll`).
                        return Some((offset as usize) + 7);
                    }
                }
            }
        }
    }
    None
}

/// Decodes `(mouse_down_vec_off, raw_vec_grow_rva, hitbox_is_hovered_rva)` anchored on `"mana-tooltip-hover"`.
pub(super) fn locate_mouse_down_helpers(
    img: &BinaryImage<'_>,
    tooltip_hover_vas: &HashSet<u64>,
    div_interactivity_va: u64,
    refs: &[CodeRef],
) -> (Option<usize>, Option<u64>, Option<u64>) {
    let arg0 = func_decode::arg0_reg(img);
    let mut best: Option<(usize, u64, u64)> = None;
    let mut seen_fns = HashSet::new();
    for r in refs {
        if !tooltip_hover_vas.contains(&r.target_va) {
            continue;
        }
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        if !seen_fns.insert(range.start) {
            continue;
        }
        let steps = func_decode::decode_func(img, range.start, range.end);
        for (i, s) in steps.iter().enumerate() {
            let StepOp::Call { target } = s.op else {
                continue;
            };
            if resolve_real_call(img, target) != Some(div_interactivity_va) {
                continue;
            }
            let Some(push_md_va) = steps[i + 1..].iter().take(6).find_map(|n| match n.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            }) else {
                continue;
            };
            let psteps = func_decode::decode_func_at(img, push_md_va);
            // `mouse_down_listeners` is a `Vec` in `Interactivity` (`+0x198`, before `mouse_up` `+0x1b0`
            // and `key_down` `+0x270`). Require its vtable `call_mut` to call `Hitbox::is_hovered` early.
            let Some((add_idx, md_off)) =
                psteps.iter().enumerate().find_map(|(k, ps)| match ps.op {
                    StepOp::AddImm { rd, rn, imm }
                        if rd == arg0
                            && !func_decode::is_stack_reg(img.arch, rn)
                            && (0x100..=0x260).contains(&imm) =>
                    {
                        Some((k, imm as usize))
                    }
                    _ => None,
                })
            else {
                continue;
            };
            let grow_va = psteps[add_idx + 1..]
                .iter()
                .take(4)
                .find_map(|ps| match ps.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                });
            let hovered_va = psteps[add_idx + 1..]
                .iter()
                .find_map(|ps| match ps.op {
                    StepOp::Addr { target, .. } => img.read_ptr(target + 32),
                    _ => None,
                })
                .and_then(|call_mut| {
                    func_decode::decode_func_at(img, call_mut)
                        .into_iter()
                        .take(16)
                        .find_map(|cs| match cs.op {
                            StepOp::Call { target } => resolve_real_call(img, target),
                            _ => None,
                        })
                });
            if let (Some(grow), Some(hov)) = (grow_va, hovered_va) {
                if best.is_none_or(|(prev_off, _, _)| md_off < prev_off) {
                    best = Some((md_off, img.va_to_rva(grow), img.va_to_rva(hov)));
                }
            }
        }
    }
    match best {
        Some((off, grow, hov)) => (Some(off), Some(grow), Some(hov)),
        None => (None, None, None),
    }
}

/// 4. Locates `(div_id_va, stateful_into_any_va, div_interactivity_va)` anchored on `"user-settings-sidebar-landmark"`.
pub(super) fn locate_sidebar_div_helpers(
    img: &BinaryImage<'_>,
    sidebar_landmark_vas: &HashSet<u64>,
    refs: &[CodeRef],
    div_flex_va: u64,
    div_flex_col_va: u64,
    div_into_any_va: u64,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut div_id_va = None;
    let mut stateful_into_any_va = None;
    if let Some(lm_ref) = refs
        .iter()
        .find(|r| sidebar_landmark_vas.contains(&r.target_va))
    {
        if let Some(lm_fn) = img.find_function(lm_ref.insn_va) {
            let lm_steps = func_decode::decode_func(img, lm_fn.start, lm_fn.end);
            if let Some(lm_idx) = lm_steps.iter().position(|s| s.va == lm_ref.insn_va) {
                div_id_va = lm_steps[lm_idx + 1..]
                    .iter()
                    .take(12)
                    .find_map(|s| match s.op {
                        StepOp::Call { target } => resolve_real_call(img, target),
                        _ => None,
                    });
            }
            // `Stateful<Div>::into_any` lives right next to `Div::into_any` (macOS) or is the first call
            // inside `Div::child(Stateful<Div>)` called in `lm_fn` (Windows, next to `div_flex_col`).
            stateful_into_any_va = lm_steps
                .iter()
                .rev()
                .find_map(|s| {
                    let StepOp::Call { target } = s.op else {
                        return None;
                    };
                    let mut real = resolve_real_call(img, target)?;
                    if let Some(Step {
                        op: StepOp::Jump { target: dst },
                        ..
                    }) = func_decode::decode_func(img, real, real + 8).first().copied()
                    {
                        real = dst;
                    }
                    if real != div_into_any_va && real.abs_diff(div_into_any_va) <= 0x2000 {
                        let r = img.find_function(real)?;
                        if r.end.saturating_sub(r.start) >= 0x100 {
                            return Some(real);
                        }
                    }
                    None
                })
                .or_else(|| {
                    lm_steps.iter().rev().find_map(|s| {
                        let StepOp::Call { target } = s.op else {
                            return None;
                        };
                        let wrapper = resolve_real_call(img, target)?;
                        let wr = img.find_function(wrapper)?;
                        let wsz = wr.end.saturating_sub(wr.start);
                        if !(0x40..=0x100).contains(&wsz) {
                            return None;
                        }
                        let first_inner = func_decode::decode_func(img, wr.start, wr.end)
                            .into_iter()
                            .take(24)
                            .find_map(|cs| match cs.op {
                                StepOp::Call { target } => resolve_real_call(img, target),
                                _ => None,
                            })?;
                        if first_inner == div_into_any_va
                            || first_inner == div_flex_va
                            || first_inner == div_flex_col_va
                        {
                            return None;
                        }
                        if first_inner.abs_diff(div_flex_col_va) <= 0x2000
                            || first_inner.abs_diff(div_into_any_va) <= 0x2000
                        {
                            let r = img.find_function(first_inner)?;
                            if r.end.saturating_sub(r.start) >= 0x100 {
                                return Some(first_inner);
                            }
                        }
                        None
                    })
                });
        }
    }

    let div_interactivity_va = div_id_va.and_then(|id_va| {
        func_decode::decode_func_at(img, id_va)
            .into_iter()
            .take(24)
            .find_map(|s| match s.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            })
    });

    (div_id_va, stateful_into_any_va, div_interactivity_va)
}

const RSP: u8 = 4;
const RSI: u8 = 6;

/// Decodes `Interactivity::hover_style` from the style computation that refines it over `base_style`.
pub(super) fn locate_interactivity_hover_style_off(
    img: &BinaryImage<'_>,
    style_off: usize,
) -> Option<usize> {
    if img.arch != Arch::X64 {
        return None;
    }
    let mut needle = [0x48, 0x8b, 0xb6, 0, 0, 0, 0];
    needle[3..].copy_from_slice(&u32::try_from(style_off).ok()?.to_le_bytes());
    let mut offsets = BTreeSet::new();
    let funcs: BTreeSet<(u64, u64)> = img
        .text
        .bytes
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .filter_map(|(at, _)| img.find_function(img.text.va + at as u64))
        .map(|f| (f.start, f.end))
        .collect();
    for (start, end) in funcs {
        let steps = func_decode::decode_func(img, start, end);
        offsets.extend(hover_style_off_in(&steps, style_off as i64));
    }
    (offsets.len() == 1).then(|| offsets.pop_first()).flatten()
}

fn call_taking_rsi(steps: &[Step], after: usize) -> Option<u64> {
    for s in steps.get(after + 1..)?.iter().take(4) {
        match s.op {
            StepOp::Call { target } => return Some(target),
            StepOp::Load { reg: RSI, .. } | StepOp::MovReg { rd: RSI, .. } => return None,
            _ => {}
        }
    }
    None
}

fn hover_style_off_in(steps: &[Step], style_off: i64) -> Option<usize> {
    let (base_at, refine) = steps.iter().enumerate().find_map(|(at, s)| match s.op {
        StepOp::Load {
            reg: RSI,
            offset,
            size: 8,
            ..
        } if offset == style_off => Some((at, call_taking_rsi(steps, at)?)),
        _ => None,
    })?;
    let (group_at, this) = steps
        .iter()
        .enumerate()
        .skip(base_at + 1)
        .find_map(|(at, s)| match s.op {
            StepOp::Load {
                reg: RSI,
                base,
                offset,
                size: 8,
            } if base != RSP
                && offset != style_off
                && call_taking_rsi(steps, at) == Some(refine) =>
            {
                Some((at, base))
            }
            _ => None,
        })?;
    steps
        .iter()
        .enumerate()
        .skip(group_at + 1)
        .find_map(|(at, s)| match s.op {
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if base == this => steps
                .iter()
                .enumerate()
                .skip(at + 1)
                .take(96)
                .any(|(mov, n)| {
                    matches!(n.op, StepOp::MovReg { rd: RSI, rm } if rm == reg)
                        && call_taking_rsi(steps, mov) == Some(refine)
                })
                .then(|| usize::try_from(offset).ok())
                .flatten(),
            _ => None,
        })
}

#[cfg(test)]
#[path = "tests_hover_style.rs"]
mod tests;
