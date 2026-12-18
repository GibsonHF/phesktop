//! User Settings page setters, GPUI window refresh, and full-window nav-overlay locators.

use std::collections::HashSet;

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage, CodeRef};

use super::resolve_real_call;
use super::sidebar::decode_raw_vec_grow_one_elem_size;

/// Locates `setter`, `page_changed`, `select`, and `App::notify` from stores to `[arg0 + page_offset]`.
pub(super) fn locate_page_setters(
    img: &BinaryImage<'_>,
    page_offset: usize,
) -> (Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
    let mut candidates = Vec::<u64>::new();
    let bytes = img.text.bytes;
    let base_va = img.text.va;

    match img.arch {
        Arch::Arm64 => {
            if page_offset < 0x1000 {
                // `strb w1, [x0, #page_offset]` = 0x3900_0001 | (page_offset << 10)
                let pat = 0x3900_0001u32 | ((page_offset as u32) << 10);
                for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
                    let w = u32::from_le_bytes(*chunk);
                    if w == pat {
                        let va = base_va + (i as u64) * 4;
                        if let Some(range) = img.find_function(va) {
                            if va.saturating_sub(range.start) <= 48 {
                                candidates.push(range.start);
                            }
                        }
                    }
                }
            }
        }
        Arch::X64 => {
            // `mov byte ptr [rdi + off], sil` (SysV: 40 88 b7 <off32>) or `[rcx + off], dl` (Win64: 88 91 <off32>)
            let off_bytes = (page_offset as u32).to_le_bytes();
            if bytes.len() >= 8 {
                for i in 0..bytes.len() - 7 {
                    let sysv = bytes[i] == 0x40
                        && bytes[i + 1] == 0x88
                        && bytes[i + 2] == 0xb7
                        && bytes[i + 3..i + 7] == off_bytes;
                    let win = bytes[i] == 0x88
                        && bytes[i + 1] == 0x91
                        && bytes[i + 2..i + 6] == off_bytes;
                    if sysv || win {
                        let va = base_va + i as u64;
                        if let Some(range) = img.find_function(va) {
                            if va.saturating_sub(range.start) <= 48 {
                                candidates.push(range.start);
                            }
                        }
                    }
                }
            }
        }
    }

    candidates.sort_unstable();
    candidates.dedup();
    if candidates.is_empty() {
        // 2.0.101686+: `setter(self, page, cx)` delegates the `[self + page_offset]` store to a
        // helper (`set_page_internal`), then calls `page_changed` and tail-jumps to `App::notify`.
        candidates = locate_delegated_page_setters(img, page_offset);
    }
    if candidates.is_empty() {
        return (None, None, None, None);
    }

    // Find callers of all candidate setters in one scan.
    let cand_set: HashSet<u64> = candidates.iter().copied().collect();
    let caller_sites = func_decode::find_callers(img, &cand_set);

    let mut chosen_setter = None;
    let mut chosen_select = None;

    for &(site, callee) in &caller_sites {
        let Some(range) = img.find_function(site) else {
            continue;
        };
        let steps = func_decode::decode_func(img, range.start, range.end);
        let Some(call_idx) = steps.iter().position(|s| s.va == site) else {
            continue;
        };
        // Look back up to 14 steps for a conditional branch preceded within 6 steps by a real call (`select`).
        let win_start = call_idx.saturating_sub(14);
        let win = &steps[win_start..call_idx];
        if let Some(br_rel) = win.iter().rposition(|s| matches!(s.op, StepOp::CondBranch)) {
            let before_br = &win[..br_rel];
            if let Some(sel_target) = before_br
                .iter()
                .rev()
                .take(6)
                .find_map(|s| match s.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                })
            {
                if sel_target != callee
                    && img
                        .find_function(sel_target)
                        .is_some_and(|r| r.end.saturating_sub(r.start) >= 128)
                {
                    chosen_setter = Some(callee);
                    chosen_select = Some(sel_target);
                    break;
                }
            }
        }
    }

    let setter_va = chosen_setter.or_else(|| candidates.first().copied());
    let mut page_changed_va = None;
    let mut app_notify_va = None;

    if let Some(sva) = setter_va {
        let steps = func_decode::decode_func_at(img, sva);
        // Find the tail jump (`cx.notify()`) and the last real call before it (`page_changed`).
        if let Some((tail_idx, cx_notify_va)) = steps.iter().enumerate().find_map(|(i, s)| {
            if let StepOp::Jump { target } = s.op {
                Some((i, target))
            } else {
                None
            }
        }) {
            page_changed_va = steps[..tail_idx].iter().rev().find_map(|s| match s.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            });
            // `cx.notify()` is either a tiny `<= 0x28`-byte thunk tail-calling `gpui::App::notify`
            // (2.0.101081) or an inlined direct tail-jump to `gpui::App::notify` (2.0.101686+).
            let resolved = resolve_real_call(img, cx_notify_va).unwrap_or(cx_notify_va);
            let is_tiny_thunk = img
                .find_function(resolved)
                .is_some_and(|r| r.end.saturating_sub(r.start) <= 0x28);
            app_notify_va = if is_tiny_thunk {
                let notify_steps = func_decode::decode_func_at(img, resolved);
                notify_steps.iter().take(12).find_map(|s| match s.op {
                    StepOp::Jump { target } | StepOp::Call { target } => {
                        resolve_real_call(img, target).or(Some(target))
                    }
                    _ => None,
                })
            } else {
                Some(resolved)
            };
        }
    }

    (
        setter_va.map(|v| img.va_to_rva(v)),
        page_changed_va.map(|v| img.va_to_rva(v)),
        chosen_select.map(|v| img.va_to_rva(v)),
        app_notify_va.map(|v| img.va_to_rva(v)),
    )
}

/// Fallback for 2.0.101686+: finds compact `setter` wrappers (`<= 0x80` bytes) that call a
/// `set_page_internal` helper storing 1 byte to `[non-stack + page_offset]`, then call
/// `page_changed` (`>= 0x400` bytes), and tail-jump to `App::notify`.
fn locate_delegated_page_setters(img: &BinaryImage<'_>, page_offset: usize) -> Vec<u64> {
    let bytes = img.text.bytes;
    let base_va = img.text.va;
    let mut helpers = HashSet::new();
    match img.arch {
        Arch::Arm64 if page_offset < 0x1000 => {
            let imm_bits = (page_offset as u32) << 10;
            for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
                let w = u32::from_le_bytes(*chunk);
                if (w & 0xffff_fc00) == (0x3900_0000 | imm_bits) && ((w >> 5) & 0x1f) != 31 {
                    if let Some(r) = img.find_function(base_va + (i as u64) * 4) {
                        if (0x80..=0x300).contains(&(r.end - r.start)) {
                            helpers.insert(r.start);
                        }
                    }
                }
            }
        }
        Arch::X64 => {
            let off_bytes = (page_offset as u32).to_le_bytes();
            for i in 2..bytes.len().saturating_sub(4) {
                if bytes[i..i + 4] == off_bytes
                    && bytes[i - 2] == 0x88
                    && (bytes[i - 1] & 0xc0) == 0x80
                    && (bytes[i - 1] & 7) != 4
                {
                    if let Some(r) = img.find_function(base_va + (i as u64) - 2) {
                        if (0x80..=0x300).contains(&(r.end - r.start)) {
                            helpers.insert(r.start);
                        }
                    }
                }
            }
        }
        _ => return Vec::new(),
    }
    if helpers.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (site, callee) in func_decode::find_callers(img, &helpers) {
        let Some(r) = img.find_function(site) else {
            continue;
        };
        if r.end.saturating_sub(r.start) > 0x80 {
            continue;
        }
        let steps = func_decode::decode_func(img, r.start, r.end);
        let calls: Vec<u64> = steps
            .iter()
            .filter_map(|s| match s.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            })
            .collect();
        let has_tail_jmp = steps.iter().any(|s| matches!(s.op, StepOp::Jump { .. }));
        if calls.len() == 2
            && calls[0] == callee
            && has_tail_jmp
            && img
                .find_function(calls[1])
                .is_some_and(|cr| cr.end - cr.start >= 0x400)
        {
            out.push(r.start);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Locates `(window_set_dirty_rva, window_invalidator_off, window_refreshing_off)` from the
/// `gpui::app` helper immediately preceding `App::notify`.
pub(super) fn locate_window_refresh(
    img: &BinaryImage<'_>,
    app_notify_rva: u64,
) -> (Option<u64>, Option<usize>, Option<usize>) {
    let notify_va = img.base_va + app_notify_rva;
    let Ok(idx) = img.function_starts.binary_search(&notify_va) else {
        return (None, None, None);
    };
    let arg1 = func_decode::arg1_reg(img);
    let start = idx.saturating_sub(24);
    for &cand in img.function_starts[start..idx].iter().rev() {
        let Some(range) = img.find_function(cand) else {
            continue;
        };
        if range.end.saturating_sub(range.start) > 0x200 {
            continue;
        }
        let steps = func_decode::decode_func(img, range.start, range.end);
        let Some((load_i, inv_off)) = steps.iter().enumerate().find_map(|(i, s)| match s.op {
            StepOp::Load {
                base,
                offset,
                size: 8,
                ..
            } if !func_decode::is_stack_reg(img.arch, base)
                && (0x2000..=0x6000).contains(&offset) =>
            {
                Some((i, offset as usize))
            }
            _ => None,
        }) else {
            continue;
        };
        for (rel, s) in steps[load_i + 1..].iter().enumerate() {
            let ref_off = match s.op {
                StepOp::MovImm { value, .. }
                    if (0x2000..=0x6000).contains(&value) && value as usize != inv_off =>
                {
                    value as usize
                }
                StepOp::Store {
                    base,
                    offset,
                    size: 1,
                    imm: Some(1),
                    ..
                } if !func_decode::is_stack_reg(img.arch, base)
                    && (0x2000..=0x6000).contains(&offset)
                    && offset as usize != inv_off =>
                {
                    offset as usize
                }
                _ => continue,
            };
            let pos = load_i + 1 + rel;
            let tail = &steps[pos + 1..];
            let has_set_one = tail
                .iter()
                .take(6)
                .any(|n| matches!(n.op, StepOp::MovImm { reg, value: 1 } if reg == arg1));
            let call_va = tail.iter().take(7).find_map(|n| match n.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            });
            if let (true, Some(dirty_va)) = (has_set_one, call_va) {
                return (
                    Some(img.va_to_rva(dirty_va)),
                    Some(inv_off),
                    Some(ref_off),
                );
            }
        }
    }
    (None, None, None)
}

/// Checks whether `va` is a compact `Vec<AnyElement>::push(&mut Vec<AnyElement>, &mut AnyElement)`
/// function (32-byte element stride: `add xd, xn, xm, lsl #5` on arm64, `shl reg, 5` on x64).
fn is_vec_push_any_element(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(range) = img.find_function(va) else {
        return false;
    };
    let size = range.end.saturating_sub(range.start) as usize;
    if !(0x20..=0x90).contains(&size) {
        return false;
    }
    let Some(bytes) = img.read_va(range.start, size) else {
        return false;
    };
    match img.arch {
        Arch::Arm64 => bytes.as_chunks::<4>().0.iter().any(|c| {
            let w = u32::from_le_bytes(*c);
            // `add xd, xn, xm, lsl #5`: sf=1, op=0, S=0, 01011, shift=00 (LSL), 0, rm, imm6=5
            (w & 0xffe0_fc00) == 0x8b00_1400
        }),
        Arch::X64 => bytes.windows(4).any(|w| {
            (w[0] == 0x48 || w[0] == 0x49)
                && w[1] == 0xc1
                && (w[2] & 0xf8) == 0xe0
                && w[3] == 5
        }),
    }
}

pub(super) type OverlayRvas = (
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
);

/// Locates the full-window nav-overlay layer stack renderer (`"nav-overlay"` + `"overlay-dialog"`),
/// its `Vec<AnyElement>::push` helper, and `<gpui::Deferred as IntoElement>::into_any_element`.
pub(super) fn locate_full_window_overlay(
    img: &BinaryImage<'_>,
    nav_overlay_vas: &HashSet<u64>,
    overlay_dialog_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> OverlayRvas {
    let mut nav_funcs = HashSet::new();
    let mut dlg_funcs = HashSet::new();
    for r in refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        if nav_overlay_vas.contains(&r.target_va) {
            nav_funcs.insert(range.start);
        }
        if overlay_dialog_vas.contains(&r.target_va) {
            dlg_funcs.insert(range.start);
        }
    }
    let both: Vec<u64> = nav_funcs.intersection(&dlg_funcs).copied().collect();
    if both.is_empty() {
        return (None, None, None, None, None, None);
    }

    // Two functions reference both strings: the outer layer-stack renderer (`Vec<AnyElement>`)
    // calls the inner single-overlay renderer. Pick the caller (or the sole match).
    let both_set: HashSet<u64> = both.iter().copied().collect();
    let overlay_va = if both.len() == 1 {
        both[0]
    } else {
        both.iter()
            .copied()
            .find(|&f| {
                func_decode::decode_func_at(img, f).iter().any(|s| {
                    matches!(s.op, StepOp::Call { target } if target != f && both_set.contains(&target))
                })
            })
            .unwrap_or(both[0])
    };

    // Inside `overlay_va`, locate `Vec<AnyElement>::push` near the tail of the overlay loop,
    // `<gpui::Deferred as IntoElement>::into_any_element` immediately preceding that push,
    // and the adjacent `(MaybeMarkModalLayer, WithLayerPriority)` wrapper pair in the same module.
    let steps = func_decode::decode_func_at(img, overlay_va);
    let mut is_grow_one = false;
    let push_hit = steps
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, s)| {
            let StepOp::Call { target } = s.op else {
                return None;
            };
            let real = resolve_real_call(img, target)?;
            is_vec_push_any_element(img, real).then_some((idx, real))
        })
        .or_else(|| {
            let hit = steps.iter().enumerate().rev().find_map(|(idx, s)| {
                let StepOp::Call { target } = s.op else {
                    return None;
                };
                let real = resolve_real_call(img, target)?;
                (decode_raw_vec_grow_one_elem_size(img, real) == Some(0x20))
                    .then_some((idx, real))
            });
            if hit.is_some() {
                is_grow_one = true;
            }
            hit
        });
    let (push_va, grow_va, deferred_va, with_prio_va, mark_modal_va) = match push_hit {
        Some((push_idx, pva)) => {
            let dva = steps[..push_idx].iter().rev().find_map(|s| {
                let StepOp::Call { target } = s.op else {
                    return None;
                };
                let real = resolve_real_call(img, target)?;
                if real == pva {
                    return None;
                }
                let r = img.find_function(real)?;
                let sz = r.end.saturating_sub(r.start);
                (0x18..=0x80).contains(&sz).then_some(real)
            });

            // Collect resolved calls up to `push_idx` and locate the adjacent
            // `(MaybeMarkModalLayer, WithLayerPriority)` pair: two small one-call wrappers
            // in the same module (`abs_diff <= 0x1000`) where `WithLayerPriority` is called
            // before `RawDeferred::into_any_element`.
            let calls: Vec<u64> = steps[..push_idx]
                .iter()
                .filter_map(|s| match s.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                })
                .collect();
            let is_tiny_wrapper = |va: u64| -> bool {
                let Some(r) = img.find_function(va) else {
                    return false;
                };
                let sz = r.end.saturating_sub(r.start);
                if !(0x18..=0x80).contains(&sz) {
                    return false;
                }
                let csteps = func_decode::decode_func_at(img, va);
                let call_cnt = csteps
                    .iter()
                    .filter(|st| matches!(st.op, StepOp::Call { .. }))
                    .count();
                call_cnt == 1
            };
            let pair = calls.windows(2).rev().find_map(|w| {
                let (mark, prio) = (w[0], w[1]);
                if mark == prio
                    || Some(mark) == dva
                    || Some(prio) == dva
                    || mark == pva
                    || prio == pva
                {
                    return None;
                }
                if mark.abs_diff(prio) > 0x1000 {
                    return None;
                }
                (is_tiny_wrapper(mark) && is_tiny_wrapper(prio)).then_some((prio, mark))
            });
            let (pv, gv) = if is_grow_one {
                (None, Some(pva))
            } else {
                (Some(pva), None)
            };
            match pair {
                Some((prio, mark)) => (pv, gv, dva, Some(prio), Some(mark)),
                None => (pv, gv, dva, None, None),
            }
        }
        None => (None, None, None, None, None),
    };

    (
        Some(img.va_to_rva(overlay_va)),
        push_va.map(|v| img.va_to_rva(v)),
        grow_va.map(|v| img.va_to_rva(v)),
        deferred_va.map(|v| img.va_to_rva(v)),
        with_prio_va.map(|v| img.va_to_rva(v)),
        mark_modal_va.map(|v| img.va_to_rva(v)),
    )
}
