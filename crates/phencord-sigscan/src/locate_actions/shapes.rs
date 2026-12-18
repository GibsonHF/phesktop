//! Core decoding, caller-batching, return/panic checks, and voting helpers for `locate_actions`.

use std::collections::{BTreeMap, HashSet};

use crate::func_decode::{self, is_stack_reg, Step, StepOp};
use crate::image::{Arch, BinaryImage};
use crate::locate_settings::resolve_real_call;

use super::{Func, Funcs};

pub(super) fn only<T>(items: impl IntoIterator<Item = T>) -> Option<T> {
    let mut items = items.into_iter();
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

pub(super) fn size(f: Func) -> u64 {
    f.1.saturating_sub(f.0)
}

/// Returns the strict majority winner (`votes >= min_votes` and strictly ahead of second place).
pub(super) fn majority_winner<T: Copy + Ord>(
    votes: BTreeMap<T, usize>,
    min_votes: usize,
) -> Option<T> {
    let mut ranked: Vec<(usize, T)> = votes.into_iter().map(|(k, n)| (n, k)).collect();
    ranked.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    match ranked.as_slice() {
        [(n, val)] if *n >= min_votes => Some(*val),
        [(n, val), (m, _), ..] if *n >= min_votes && n > m => Some(*val),
        _ => None,
    }
}

/// Ordered direct calls in `f` resolved past tiny `ret` stubs and LLVM outlined tail-jumps.
pub(super) fn ordered_real_calls(img: &BinaryImage<'_>, f: Func) -> Vec<u64> {
    func_decode::decode_func(img, f.0, f.1)
        .into_iter()
        .filter_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        })
        .collect()
}

/// Direct call and external tail-jump targets inside `f`, unwrapping single reg-shuffle stubs.
pub(super) fn direct_call_or_tail_targets(img: &BinaryImage<'_>, f: Func) -> Vec<u64> {
    let mut out = Vec::new();
    for s in func_decode::decode_func(img, f.0, f.1) {
        let raw = match s.op {
            StepOp::Call { target } => target,
            StepOp::Jump { target } if target < f.0 || target >= f.1 => target,
            _ => continue,
        };
        out.push(unwrap_reg_shuffle_stub(img, raw));
    }
    out
}

pub(super) fn unwrap_reg_shuffle_stub(img: &BinaryImage<'_>, target: u64) -> u64 {
    let Some(range) = img.find_function(target) else {
        return target;
    };
    let len = range.end.saturating_sub(target);
    if len == 0 || len > 16 {
        return target;
    }
    let mut dst = None;
    for s in func_decode::decode_func(img, target, range.end) {
        match s.op {
            StepOp::MovReg { .. } => {}
            StepOp::Jump { target: next } => {
                dst = Some(next);
                break;
            }
            _ => return target,
        }
    }
    dst.filter(|&d| d != target).unwrap_or(target)
}

/// Decodes a short prefix starting at `va` (handles Windows leaf functions with no `.pdata`),
/// stopping right after the first `Ret` or unconditional `Jump`.
pub(super) fn decode_prefix(img: &BinaryImage<'_>, va: u64, max_bytes: usize) -> Vec<Step> {
    let end = va.saturating_add(max_bytes as u64).min(img.text.end_va());
    let mut out = Vec::new();
    for s in func_decode::decode_func(img, va, end) {
        let stop = matches!(s.op, StepOp::Ret | StepOp::Jump { .. });
        out.push(s);
        if stop {
            break;
        }
    }
    out
}

/// Collects direct callers of every VA in `targets` in a single `.text` pass.
pub(super) fn batch_callers(img: &BinaryImage<'_>, targets: &[u64]) -> BTreeMap<u64, Funcs> {
    let mut out: BTreeMap<u64, Funcs> = BTreeMap::new();
    if targets.is_empty() {
        return out;
    }
    let target_set: HashSet<u64> = targets.iter().copied().collect();
    let mut raw_hits: BTreeMap<u64, Funcs> = BTreeMap::new();
    for (site, tgt) in func_decode::find_callers(img, &target_set) {
        if let Some(r) = img.find_function(site) {
            raw_hits.entry(tgt).or_default().insert((r.start, r.end));
        }
    }
    for (tgt, candidates) in raw_hits {
        let entry = out.entry(tgt).or_default();
        for f in candidates {
            let confirmed = func_decode::decode_func(img, f.0, f.1).iter().any(|s| match s.op {
                StepOp::Call { target } | StepOp::Jump { target } => {
                    target == tgt || func_decode::through_outlined(img, target) == tgt
                }
                _ => false,
            });
            if confirmed {
                entry.insert(f);
            }
        }
    }
    out
}

/// Returns `true` if `f` has a normal `Ret` or tail-jumps to an epilogue that returns
/// (rejecting `noreturn` panic stubs ending in `ud2` / `brk`).
pub(super) fn has_normal_return(img: &BinaryImage<'_>, f: Func) -> bool {
    let steps = func_decode::decode_func(img, f.0, f.1);
    if steps.iter().any(|s| matches!(s.op, StepOp::Ret)) {
        return true;
    }
    steps.iter().any(|s| match s.op {
        StepOp::Jump { target } if target < f.0 || target >= f.1 => {
            decode_prefix(img, target, 32)
                .iter()
                .any(|sub| matches!(sub.op, StepOp::Ret))
        }
        _ => false,
    })
}

/// Returns `true` when `f` looks like a panic/trap helper (ends in `ud2`/`brk`, no `Ret`).
pub(super) fn is_panic_stub(img: &BinaryImage<'_>, f: Func) -> bool {
    if has_normal_return(img, f) {
        return false;
    }
    let Some(bytes) = img.text.slice_at(f.0, size(f) as usize) else {
        return true;
    };
    match img.arch {
        Arch::X64 => bytes.windows(2).any(|w| w == [0x0f, 0x0b]) || bytes.contains(&0xcc),
        Arch::Arm64 => bytes.as_chunks::<4>().0.iter().any(|c| {
            let w = u32::from_le_bytes(*c);
            (w & 0xffe0_001f) == 0xd420_0000
        }),
    }
}

/// Checks whether `[start, end)` loads `[non_stack + offset]` with width `bytes` (including arm64 `LDP`).
pub(super) fn loads_field_offset(
    img: &BinaryImage<'_>,
    start: u64,
    end: u64,
    offset: i64,
    bytes: u8,
) -> bool {
    if func_decode::decode_func(img, start, end).iter().any(|s| {
        matches!(s.op, StepOp::Load { base, offset: o, size: z, .. }
            if o == offset && z == bytes && !is_stack_reg(img.arch, base))
    }) {
        return true;
    }
    if img.arch == Arch::Arm64 && (bytes == 4 || bytes == 8) {
        if let Some(code) = img.text.slice_at(start, end.saturating_sub(start) as usize) {
            let want_mask = if bytes == 8 { 0xa940_0000 } else { 0x2940_0000 };
            let scale = i64::from(bytes);
            for chunk in code.as_chunks::<4>().0 {
                let word = u32::from_le_bytes(*chunk);
                if (word & 0xffc0_0000) == want_mask {
                    let rn = ((word >> 5) & 0x1f) as u8;
                    let imm7 = ((((word >> 15) & 0x7f) as i64) << 57) >> 57;
                    if !is_stack_reg(Arch::Arm64, rn) && imm7 * scale == offset {
                        return true;
                    }
                }
            }
        }
    }
    false
}
