//! Line-free locators for `Interactivity` listener vectors (`mouse_down`, `mouse_up`, `click`,
//! `aux_click`) and `App::propagate_event`.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef};

/// `size_of::<Vec<Box<dyn Fn>>>()` / `size_of::<Vec<Rc<dyn Fn>>>()`.
const VEC_STRIDE: i64 = 0x18;
/// Discord's GPUI fork drains nine consecutive mouse listener `Vec`s in `paint_mouse_listeners`.
const MOUSE_VEC_COUNT: i64 = 9;
/// Consecutive `mem::take` `Vec`s right after `base_style` load: `drop`, `click`, `aux_click`.
const TAKE_VEC_COUNT: i64 = 3;
/// Plausible byte offset range for `Interactivity` listener vectors.
const MIN_VEC_OFF: i64 = 0x80;
const MAX_VEC_OFF: i64 = 0x400;
/// Plausible byte offset range for `App::propagate_event` (`0x5e8` Mac, `0x5f0` Win).
const MIN_PROPAGATE_OFF: i64 = 0x400;
const MAX_PROPAGATE_OFF: i64 = 0x900;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ListenerOffsets {
    pub(super) mouse_down: usize,
    pub(super) mouse_up: usize,
    pub(super) click: usize,
    pub(super) aux_click: usize,
}

/// Locates `(mouse_down, mouse_up, click, aux_click)` offsets inside `Interactivity` from
/// `Interactivity::paint_mouse_listeners` (anchored solely on the `elements/div.rs` file suffix).
pub(super) fn locate_listener_offsets(
    img: &BinaryImage<'_>,
    div_rs_slots: &HashSet<u64>,
    refs: &[CodeRef],
    style_off: usize,
    element_id_off: usize,
    known_mouse_down_off: Option<usize>,
) -> Option<ListenerOffsets> {
    let mut funcs = BTreeSet::new();
    for r in refs {
        if div_rs_slots.contains(&r.target_va) {
            if let Some(range) = img.find_function(r.insn_va) {
                funcs.insert((range.start, range.end));
            }
        }
    }
    let mut found: Option<ListenerOffsets> = None;
    for (start, end) in funcs {
        let steps = func_decode::decode_func(img, start, end);
        let Some(offsets) = extract_listener_offsets(
            img.arch,
            &steps,
            style_off,
            element_id_off,
            known_mouse_down_off,
        ) else {
            continue;
        };
        match found {
            None => found = Some(offsets),
            Some(prev) if prev == offsets => {}
            Some(_) => return None,
        }
    }
    found
}

/// Extracts listener offsets from a candidate `paint_mouse_listeners` instruction sequence.
pub(super) fn extract_listener_offsets(
    arch: Arch,
    steps: &[Step],
    style_off: usize,
    element_id_off: usize,
    known_mouse_down_off: Option<usize>,
) -> Option<ListenerOffsets> {
    let (bases, mouse_down) = find_nine_mouse_drains(
        arch,
        steps,
        element_id_off as i64,
        known_mouse_down_off.map(|v| v as i64),
    )?;
    let drop_off = find_three_take_vecs(
        arch,
        steps,
        &bases,
        style_off as i64,
        mouse_down + MOUSE_VEC_COUNT * VEC_STRIDE,
        element_id_off as i64,
    )?;
    Some(ListenerOffsets {
        mouse_down: mouse_down as usize,
        mouse_up: (mouse_down + VEC_STRIDE) as usize,
        click: (drop_off + VEC_STRIDE) as usize,
        aux_click: (drop_off + 2 * VEC_STRIDE) as usize,
    })
}

/// Finds the unique `(base_regs, first_off)` where `steps` form the addresses of 9 consecutive
/// `Vec`s at stride `0x18` (`first_off + k * 0x18` for `k in 0..9`) in ascending order.
fn find_nine_mouse_drains(
    arch: Arch,
    steps: &[Step],
    element_id_off: i64,
    known_mouse_down_off: Option<i64>,
) -> Option<(Vec<u8>, i64)> {
    let mut all_adds: Vec<(u8, i64)> = Vec::new();
    let mut by_base: HashMap<u8, Vec<i64>> = HashMap::new();
    for s in steps {
        if let StepOp::AddImm { rn, imm, .. } = s.op {
            if !func_decode::is_stack_reg(arch, rn)
                && (MIN_VEC_OFF..=MAX_VEC_OFF).contains(&imm)
                && imm % 8 == 0
            {
                all_adds.push((rn, imm));
                by_base.entry(rn).or_default().push(imm);
            }
        }
    }

    let mut match_hit: Option<(u8, i64)> = None;
    for (base, offs) in by_base {
        let mut tried = HashSet::new();
        for (start_idx, &md) in offs.iter().enumerate() {
            if !tried.insert(md)
                || md + MOUSE_VEC_COUNT * VEC_STRIDE > element_id_off
                || known_mouse_down_off.is_some_and(|exp| exp != md)
            {
                continue;
            }
            if has_ordered_progression(&offs[start_idx..], md, MOUSE_VEC_COUNT, VEC_STRIDE) {
                match match_hit {
                    None => match_hit = Some((base, md)),
                    Some(prev) if prev == (base, md) => {}
                    Some(_) => return None,
                }
            }
        }
    }
    if let Some((base, md)) = match_hit {
        return Some((vec![base], md));
    }

    // Fallback for split base registers (e.g. Linux `2.0.101686` where drain 0 uses `r12` and
    // drains 1..9 reload the spilled pointer into `r15`).
    let mut split_hit: Option<(Vec<u8>, i64)> = None;
    let mut tried = HashSet::new();
    for (start_idx, &(_, md)) in all_adds.iter().enumerate() {
        if !tried.insert(md)
            || md + MOUSE_VEC_COUNT * VEC_STRIDE > element_id_off
            || known_mouse_down_off.is_some_and(|exp| exp != md)
        {
            continue;
        }
        let mut need = 0i64;
        let mut used_bases = Vec::new();
        for &(rn, off) in &all_adds[start_idx..] {
            if off == md + need * VEC_STRIDE {
                if !used_bases.contains(&rn) {
                    used_bases.push(rn);
                }
                need += 1;
                if need == MOUSE_VEC_COUNT {
                    break;
                }
            }
        }
        if need == MOUSE_VEC_COUNT && used_bases.len() <= 2 {
            match &split_hit {
                None => split_hit = Some((used_bases, md)),
                Some((_, prev_md)) if *prev_md == md => {}
                Some(_) => return None,
            }
        }
    }
    split_hit
}

/// Returns `true` if `offs` contains `start + k * stride` for `k in 0..count` in order.
fn has_ordered_progression(offs: &[i64], start: i64, count: i64, stride: i64) -> bool {
    let mut need = 0i64;
    for &o in offs {
        if o == start + need * stride {
            need += 1;
            if need == count {
                return true;
            }
        }
    }
    false
}

/// Finds the unique offset of the first of three consecutive `mem::take` `Vec` resets
/// (`drop`, `click`, `aux_click`) following a load of `[base + style_off]`.
fn find_three_take_vecs(
    arch: Arch,
    steps: &[Step],
    bases: &[u8],
    style_off: i64,
    min_off: i64,
    element_id_off: i64,
) -> Option<i64> {
    let mut found: Option<i64> = None;
    for (idx, s) in steps.iter().enumerate() {
        let StepOp::Load {
            base: lb,
            offset,
            size: 8,
            ..
        } = s.op
        else {
            continue;
        };
        if !bases.contains(&lb) || offset != style_off {
            continue;
        }
        let Some(drop_off) = scan_take_window(arch, steps, idx, lb, min_off, element_id_off)
        else {
            continue;
        };
        match found {
            None => found = Some(drop_off),
            Some(prev) if prev == drop_off => {}
            Some(_) => return None,
        }
    }
    found
}

fn scan_take_window(
    arch: Arch,
    steps: &[Step],
    style_idx: usize,
    base: u8,
    min_off: i64,
    element_id_off: i64,
) -> Option<i64> {
    // Seed register constants from the straight-line block immediately before the style load
    // (on arm64, `mov w8, #8` may precede the style load).
    let lookback_start = steps[..style_idx]
        .iter()
        .rposition(|s| matches!(s.op, StepOp::Call { .. } | StepOp::Jump { .. } | StepOp::Ret))
        .map_or(0, |p| p + 1);
    let mut regs: HashMap<u8, u64> = HashMap::new();
    let mut saw_dangling_8 = false;
    for s in &steps[lookback_start..style_idx] {
        update_const_regs(arch, s.op, &mut regs, &mut saw_dangling_8);
    }

    let mut const_qwords: HashMap<i64, u64> = HashMap::new();
    let mut covered_slots: HashSet<i64> = HashSet::new();
    let mut base_offs: HashMap<u8, i64> = HashMap::from([(base, 0)]);
    let mut saw_simd16 = false;
    for s in steps[style_idx + 1..].iter().take(128) {
        match s.op {
            StepOp::Call { .. } | StepOp::Jump { .. } | StepOp::Ret => break,
            StepOp::Store {
                reg,
                base: sb,
                offset,
                size,
                imm,
            } => {
                if let Some(&b_off) = base_offs.get(&sb) {
                    let eff = b_off + offset;
                    if size == 8 {
                        covered_slots.insert(eff);
                        if let Some(v) = imm.or_else(|| reg.and_then(|r| regs.get(&r).copied())) {
                            if v == 8 {
                                saw_dangling_8 = true;
                            }
                            const_qwords.insert(eff, v);
                        }
                    } else if size == 16 {
                        saw_simd16 = true;
                        covered_slots.insert(eff);
                        covered_slots.insert(eff + 8);
                    }
                }
            }
            other => {
                update_base_offs(other, &mut base_offs);
                update_const_regs(arch, other, &mut regs, &mut saw_dangling_8);
            }
        }
    }

    let mut candidates = Vec::new();
    let max_drop = element_id_off - TAKE_VEC_COUNT * VEC_STRIDE;
    let mut cand = min_off;
    while cand <= max_drop {
        let exact_scalar = (0..TAKE_VEC_COUNT).all(|k| {
            let y = cand + k * VEC_STRIDE;
            const_qwords.get(&y) == Some(&0)
                && const_qwords.get(&(y + 8)) == Some(&8)
                && const_qwords.get(&(y + 0x10)) == Some(&0)
        });
        let arm64_simd = arch == Arch::Arm64
            && (saw_dangling_8 || saw_simd16)
            && (0..TAKE_VEC_COUNT).all(|k| {
                let y = cand + k * VEC_STRIDE;
                covered_slots.contains(&y)
                    && covered_slots.contains(&(y + 8))
                    && covered_slots.contains(&(y + 0x10))
                    && const_qwords.get(&y) != Some(&8)
                    && const_qwords.get(&(y + 0x10)) != Some(&8)
                    && const_qwords.get(&(y + 8)) != Some(&0)
                    && (const_qwords.get(&y) == Some(&0)
                        || const_qwords.get(&(y + 0x10)) == Some(&0)
                        || const_qwords.get(&(y + 8)) == Some(&8))
            });
        if exact_scalar || arm64_simd {
            candidates.push(cand);
        }
        cand += 8;
    }
    match candidates[..] {
        [only] => Some(only),
        _ => None,
    }
}

fn update_base_offs(op: StepOp, base_offs: &mut HashMap<u8, i64>) {
    match op {
        StepOp::AddImm { rd, rn, imm } => match base_offs.get(&rn).copied() {
            Some(off) => { base_offs.insert(rd, off + imm); }
            None => { base_offs.remove(&rd); }
        },
        StepOp::MovReg { rd, rm } => match base_offs.get(&rm).copied() {
            Some(off) => { base_offs.insert(rd, off); }
            None => { base_offs.remove(&rd); }
        },
        StepOp::MovImm { reg, .. } | StepOp::Addr { reg, .. } | StepOp::Load { reg, .. } => {
            base_offs.remove(&reg);
        }
        _ => {}
    }
}

fn update_const_regs(
    arch: Arch,
    op: StepOp,
    regs: &mut HashMap<u8, u64>,
    saw_dangling_8: &mut bool,
) {
    match op {
        StepOp::MovImm { reg, value } => {
            if value == 8 {
                *saw_dangling_8 = true;
            }
            regs.insert(reg, value);
        }
        StepOp::MovReg { rd, rm } => {
            if let Some(&v) = regs.get(&rm) {
                regs.insert(rd, v);
            } else {
                regs.remove(&rd);
            }
        }
        StepOp::Addr { reg, .. } | StepOp::Load { reg, .. } => {
            regs.remove(&reg);
        }
        StepOp::AddImm { rd, .. } => {
            regs.remove(&rd);
        }
        StepOp::Call { .. } => regs.retain(|&r, _| super::is_callee_saved(arch, r)),
        _ => {}
    }
}

/// Locates `App::propagate_event` byte offset from `Window::dispatch_mouse_event`
/// (anchored solely on the `window/discord_invalidation.rs` file suffix).
pub(super) fn locate_app_propagate_off(
    img: &BinaryImage<'_>,
    invalidation_rs_slots: &HashSet<u64>,
    refs: &[CodeRef],
) -> Option<usize> {
    let mut funcs = BTreeSet::new();
    for r in refs {
        if invalidation_rs_slots.contains(&r.target_va) {
            if let Some(range) = img.find_function(r.insn_va) {
                funcs.insert((range.start, range.end));
            }
        }
    }
    let mut found: Option<usize> = None;
    for (start, end) in funcs {
        let steps = func_decode::decode_func(img, start, end);
        let Some(off) = extract_app_propagate_off(img, &steps) else {
            continue;
        };
        match found {
            None => found = Some(off),
            Some(prev) if prev == off => {}
            Some(_) => return None,
        }
    }
    found
}

/// Extracts `App::propagate_event` from `dispatch_mouse_event`: tracks the fourth parameter
/// (`&mut App`) through register moves and stack spills and finds the unique byte field in
/// `0x400..=0x900` tested before a conditional branch at least twice (Capture + Bubble loops).
pub(super) fn extract_app_propagate_off(img: &BinaryImage<'_>, steps: &[Step]) -> Option<usize> {
    let arch = img.arch;
    let mut app_regs: HashSet<u8> = HashSet::new();
    app_regs.insert(func_decode::arg3_reg(img));
    let mut app_slots: HashSet<(u8, i64)> = HashSet::new();
    let mut counts: HashMap<i64, usize> = HashMap::new();

    for (i, s) in steps.iter().enumerate() {
        match s.op {
            StepOp::Load {
                reg,
                base,
                offset,
                size: 1,
            } => {
                if app_regs.contains(&base)
                    && (MIN_PROPAGATE_OFF..=MAX_PROPAGATE_OFF).contains(&offset)
                    && steps[i + 1..]
                        .iter()
                        .take(2)
                        .any(|n| matches!(n.op, StepOp::CondBranch))
                {
                    *counts.entry(offset).or_insert(0) += 1;
                }
                if reg != 255 {
                    app_regs.remove(&reg);
                }
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if func_decode::is_stack_reg(arch, base) => {
                if app_slots.contains(&(base, offset)) {
                    app_regs.insert(reg);
                } else {
                    app_regs.remove(&reg);
                }
            }
            StepOp::Load { reg, .. } => {
                if reg != 255 {
                    app_regs.remove(&reg);
                }
            }
            StepOp::Store {
                reg: Some(r),
                base,
                offset,
                size: 8,
                ..
            } if func_decode::is_stack_reg(arch, base) => {
                if app_regs.contains(&r) {
                    app_slots.insert((base, offset));
                } else {
                    app_slots.remove(&(base, offset));
                }
            }
            StepOp::MovReg { rd, rm } => {
                if app_regs.contains(&rm) {
                    app_regs.insert(rd);
                } else {
                    app_regs.remove(&rd);
                }
            }
            StepOp::MovImm { reg, .. } | StepOp::Addr { reg, .. } => {
                app_regs.remove(&reg);
            }
            StepOp::AddImm { rd, .. } => {
                app_regs.remove(&rd);
            }
            StepOp::Call { .. } => {
                app_regs.retain(|&r| is_callee_saved_for_abi(img, r));
            }
            _ => {}
        }
    }

    let repeated: Vec<i64> = counts
        .into_iter()
        .filter_map(|(off, n)| (n >= 2).then_some(off))
        .collect();
    match repeated[..] {
        [only] => Some(only as usize),
        _ => None,
    }
}

pub(super) fn is_callee_saved_for_abi(img: &BinaryImage<'_>, reg: u8) -> bool {
    match (img.arch, img.format) {
        (Arch::Arm64, _) => (19..=28).contains(&reg),
        (Arch::X64, BinaryFormat::Pe) => matches!(reg, 3 | 6 | 7 | 12..=15),
        (Arch::X64, _) => matches!(reg, 3 | 12..=15),
    }
}
