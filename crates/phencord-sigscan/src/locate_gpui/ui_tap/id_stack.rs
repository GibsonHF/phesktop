//! Locator for `Window::element_id_stack` (`SmallVec<[ElementId; 32]>`).

use std::collections::{HashMap, HashSet};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryImage};

/// Inline byte capacity of `Window::element_id_stack` (`SmallVec<[ElementId; 32]>`, `32 * 0x28`).
const ID_STACK_CAP_STRIDE: i64 = 0x500;

/// Extracts `Window::element_id_stack` from helpers called by `Drawable<Div>::request_layout`
/// before `div_layout_va`: it loads `(heap_ptr, heap_len, cap)` at `(base, base + 8, base + 0x500)`.
pub(super) fn locate_window_id_stack_off(
    img: &BinaryImage<'_>,
    layouts: &[Vec<Step>],
    div_layout_va: u64,
) -> Option<usize> {
    let mut found = HashSet::new();
    for steps in layouts {
        for step in steps {
            let StepOp::Call { target } = step.op else {
                continue;
            };
            let Some(callee) = crate::locate_settings::resolve_real_call(img, target) else {
                continue;
            };
            if callee == div_layout_va {
                break;
            }
            let callee_steps = func_decode::decode_func_at(img, callee);
            if let Some(off) = find_window_id_stack_in_steps(img.arch, &callee_steps)
                .or_else(|| find_window_id_stack_wrapper(img, &callee_steps))
            {
                found.insert(off);
            }
        }
    }
    (found.len() == 1).then(|| found.into_iter().next()).flatten()
}

/// `2.0.101686`: `Window::with_element_id` forms `window + off` (`AddImm` on x64, `MovImm` + `add`
/// on arm64) and passes it directly into `SmallVec<[ElementId; 32]>::push`, which loads `[ptr + 8]`
/// and `[ptr + 0x500]`.
fn find_window_id_stack_wrapper(img: &BinaryImage<'_>, steps: &[Step]) -> Option<usize> {
    if steps.len() > 24 {
        return None;
    }
    for (idx, s) in steps.iter().enumerate() {
        let StepOp::Call { target } = s.op else {
            continue;
        };
        let Some(inner) = crate::locate_settings::resolve_real_call(img, target) else {
            continue;
        };
        let inner_steps = func_decode::decode_func_at(img, inner);
        let mut by_base: HashMap<u8, HashSet<i64>> = HashMap::new();
        for is in &inner_steps {
            if let StepOp::Load {
                base,
                offset,
                size: 8,
                ..
            } = is.op
            {
                if !func_decode::is_stack_reg(img.arch, base) {
                    by_base.entry(base).or_default().insert(offset);
                }
            }
        }
        let is_id_stack_push = by_base
            .values()
            .any(|offs| offs.contains(&8) && offs.contains(&ID_STACK_CAP_STRIDE));
        if !is_id_stack_push {
            continue;
        }
        if let Some(off) = steps[..idx].iter().rev().take(4).find_map(|prev| match prev.op {
            StepOp::AddImm { rn, imm, .. }
                if !func_decode::is_stack_reg(img.arch, rn)
                    && (0x1000..=0x8000).contains(&imm)
                    && imm % 8 == 0 =>
            {
                Some(imm as usize)
            }
            StepOp::MovImm { value, .. }
                if img.arch == Arch::Arm64
                    && (0x1000..=0x8000).contains(&value)
                    && value % 8 == 0 =>
            {
                Some(value as usize)
            }
            _ => None,
        }) {
            return Some(off);
        }
    }
    None
}

pub(super) fn find_window_id_stack_in_steps(arch: Arch, steps: &[Step]) -> Option<usize> {
    let mut loads_by_base: HashMap<u8, HashSet<i64>> = HashMap::new();
    for step in steps {
        if let StepOp::Load {
            base,
            offset,
            size: 8,
            ..
        } = step.op
        {
            if !func_decode::is_stack_reg(arch, base) && offset >= 0x1000 && offset % 8 == 0 {
                loads_by_base.entry(base).or_default().insert(offset);
            }
        }
    }
    let mut hits = HashSet::new();
    for offsets in loads_by_base.values() {
        for &off in offsets {
            if offsets.contains(&(off + 8)) && offsets.contains(&(off + ID_STACK_CAP_STRIDE)) {
                hits.insert(off as usize);
            }
        }
    }
    (hits.len() == 1).then(|| hits.into_iter().next()).flatten()
}
