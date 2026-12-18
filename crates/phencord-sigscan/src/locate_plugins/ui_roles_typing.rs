//! Wave 2 UI hook locators for `AlwaysExpandRoles` and `NoTypingAnimation`.

use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

use super::CodePatch;

/// Locates `compute_visible_roles(sret, roles_ptr, roles_len, limit, width_f32, expanded_bool)`
/// by walking 2 callers up from `"pb-roles-list"` into the profile popout renderer and selecting
/// the branchless single-call slice/truncation helper invoked immediately beforehand.
pub(super) fn locate_expand_roles(
    img: &BinaryImage<'_>,
    roles_list_funcs: &BTreeSet<(u64, u64)>,
) -> Option<u64> {
    let list_starts: HashSet<u64> = roles_list_funcs.iter().map(|&(s, _)| s).collect();
    if list_starts.is_empty() {
        return None;
    }

    let mut wrapper_starts = HashSet::new();
    for (site, _) in func_decode::find_callers(img, &list_starts) {
        if let Some(fr) = img.find_function(site) {
            wrapper_starts.insert(fr.start);
        }
    }
    if wrapper_starts.is_empty() {
        return None;
    }

    let sret = func_decode::sret_reg(img);
    let mut checked_parents = HashSet::new();
    for (site, _) in func_decode::find_callers(img, &wrapper_starts) {
        let Some(parent) = img.find_function(site) else {
            continue;
        };
        if parent.end.saturating_sub(parent.start) < 0x1000 {
            continue;
        }
        // Check each call site in the parent (avoid re-decoding identical call site).
        if !checked_parents.insert(site) {
            continue;
        }
        let steps = func_decode::decode_func(img, parent.start, parent.end);
        let Some(call_idx) = steps.iter().position(|s| s.va == site) else {
            continue;
        };
        let lookback_start = call_idx.saturating_sub(64);
        for s in steps[lookback_start..call_idx].iter().rev() {
            let StepOp::Call { target } = s.op else {
                continue;
            };
            let resolved = func_decode::through_outlined(img, target);
            let Some(cand) = img.find_function(resolved) else {
                continue;
            };
            let csize = cand.end.saturating_sub(cand.start);
            if !(0x50..=0x100).contains(&csize) {
                continue;
            }
            if is_compute_visible_roles_fn(img, cand.start, cand.end, sret) {
                return Some(img.va_to_rva(cand.start));
            }
        }
    }
    None
}

fn is_compute_visible_roles_fn(img: &BinaryImage<'_>, start: u64, end: u64, sret: u8) -> bool {
    let steps = func_decode::decode_func(img, start, end);
    let mut call_targets = Vec::new();
    let mut cond_branches = 0usize;
    let mut saves_sret = false;

    for s in &steps {
        match s.op {
            StepOp::Call { target } => call_targets.push(target),
            StepOp::CondBranch => cond_branches += 1,
            StepOp::MovReg { rm, .. } if rm == sret => saves_sret = true,
            _ => {}
        }
    }
    if cond_branches != 0 || !saves_sret || call_targets.len() != 1 {
        return false;
    }
    let inner_va = func_decode::through_outlined(img, call_targets[0]);
    let Some(inner) = img.find_function(inner_va) else {
        return false;
    };
    (0x40..=0x140).contains(&inner.end.saturating_sub(inner.start))
}

/// Locates both `evaluate_animation` call sites powering chat typing dots (`"typing-dots"`) and
/// avatar/member-list typing dots (`"typing-dots-leaf"`), cross-verifying that both resolve to
/// the exact same GPUI animation evaluator function before building reversible `CodePatch`es.
pub(super) fn locate_typing_dots_anim_patches(
    img: &BinaryImage<'_>,
    typing_dots_funcs: &BTreeSet<(u64, u64)>,
    typing_dots_leaf_funcs: &BTreeSet<(u64, u64)>,
) -> (Option<CodePatch>, Option<CodePatch>) {
    let chat_render = find_chat_typing_dots_render_fn(img, typing_dots_funcs);
    let leaf_render = find_leaf_typing_dots_render_fn(img, typing_dots_leaf_funcs);

    let chat_calls: Vec<(u64, u64)> = chat_render
        .map(|(s, e)| {
            func_decode::func_calls(img, s, e)
                .into_iter()
                .filter(|&(_, tgt)| is_evaluate_animation_fn(img, tgt))
                .collect()
        })
        .unwrap_or_default();

    let leaf_calls: Vec<(u64, u64)> = leaf_render
        .map(|(s, e)| {
            func_decode::func_calls(img, s, e)
                .into_iter()
                .filter(|&(_, tgt)| is_evaluate_animation_fn(img, tgt))
                .collect()
        })
        .unwrap_or_default();

    // Prefer the exact `evaluate_animation` target shared by BOTH typing-dots renderers.
    let shared_eval: Option<u64> = chat_calls
        .iter()
        .find_map(|&(_, ct)| leaf_calls.iter().any(|&(_, lt)| lt == ct).then_some(ct));

    let chat_site = shared_eval
        .and_then(|ev| chat_calls.iter().find(|&&(_, t)| t == ev).map(|&(va, _)| va))
        .or_else(|| (chat_calls.len() == 1).then(|| chat_calls[0].0));

    let leaf_site = shared_eval
        .and_then(|ev| leaf_calls.iter().find(|&&(_, t)| t == ev).map(|&(va, _)| va))
        .or_else(|| (leaf_calls.len() == 1).then(|| leaf_calls[0].0));

    (
        chat_site.and_then(|va| make_call_return_zero_patch(img, va)),
        leaf_site.and_then(|va| make_call_return_zero_patch(img, va)),
    )
}

/// Finds vtable slot 4 (`+0x20`) from a GPUI element constructor that copies a `0x280`-byte
/// `StyleRefinement` and writes a vtable pointer at `[sret + 0x2e0]`.
fn find_vtable_slot4_from_elem_ctor(img: &BinaryImage<'_>, start: u64, end: u64) -> Option<u64> {
    let size = end.saturating_sub(start);
    if !(0xe0..=0x260).contains(&size) {
        return None;
    }
    let steps = func_decode::decode_func(img, start, end);
    let has_style_copy = steps
        .iter()
        .any(|s| matches!(s.op, StepOp::MovImm { value: 0x280, .. }));
    if !has_style_copy {
        return None;
    }
    let mut last_addr: Option<(u8, u64)> = None;
    for s in &steps {
        match s.op {
            StepOp::Addr { reg, target } => last_addr = Some((reg, target)),
            StepOp::Store {
                reg: Some(r),
                base,
                offset: 0x2e0,
                ..
            } if !func_decode::is_stack_reg(img.arch, base) => {
                if let Some((areg, vtable_va)) = last_addr {
                    if areg == r {
                        let slot4_va = img.read_ptr(vtable_va.checked_add(0x20)?)?;
                        return Some(func_decode::through_outlined(img, slot4_va));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn find_chat_typing_dots_render_fn(
    img: &BinaryImage<'_>,
    typing_dots_funcs: &BTreeSet<(u64, u64)>,
) -> Option<(u64, u64)> {
    for &(s, e) in typing_dots_funcs {
        let size = e.saturating_sub(s);
        if !(0x120..=0x280).contains(&size) {
            continue;
        }
        for (_, b_va) in func_decode::func_calls(img, s, e) {
            let Some(b_fr) = img.find_function(b_va) else {
                continue;
            };
            if !(0x1c0..=0x3c0).contains(&b_fr.end.saturating_sub(b_fr.start)) {
                continue;
            }
            for (_, c_va) in func_decode::func_calls(img, b_fr.start, b_fr.end) {
                let Some(c_fr) = img.find_function(c_va) else {
                    continue;
                };
                let Some(slot4_va) = find_vtable_slot4_from_elem_ctor(img, c_fr.start, c_fr.end)
                else {
                    continue;
                };
                let Some(slot4_fr) = img.find_function(slot4_va) else {
                    continue;
                };
                for (_, r_va) in func_decode::func_calls(img, slot4_fr.start, slot4_fr.end) {
                    let Some(r_fr) = img.find_function(r_va) else {
                        continue;
                    };
                    if (0x1c0..=0x3c0).contains(&r_fr.end.saturating_sub(r_fr.start))
                        && func_decode::func_calls(img, r_fr.start, r_fr.end)
                            .iter()
                            .any(|&(_, t)| is_evaluate_animation_fn(img, t))
                    {
                        return Some((r_fr.start, r_fr.end));
                    }
                }
            }
        }
    }
    None
}

fn find_leaf_typing_dots_render_fn(
    img: &BinaryImage<'_>,
    typing_dots_leaf_funcs: &BTreeSet<(u64, u64)>,
) -> Option<(u64, u64)> {
    for &(s, e) in typing_dots_leaf_funcs {
        let size = e.saturating_sub(s);
        if !(0x180..=0x400).contains(&size) {
            continue;
        }
        for (_, c_va) in func_decode::func_calls(img, s, e) {
            let Some(c_fr) = img.find_function(c_va) else {
                continue;
            };
            let Some(slot4_va) = find_vtable_slot4_from_elem_ctor(img, c_fr.start, c_fr.end)
            else {
                continue;
            };
            let Some(slot4_fr) = img.find_function(slot4_va) else {
                continue;
            };
            if (0x240..=0x600).contains(&slot4_fr.end.saturating_sub(slot4_fr.start))
                && func_decode::func_calls(img, slot4_fr.start, slot4_fr.end)
                    .iter()
                    .any(|&(_, t)| is_evaluate_animation_fn(img, t))
            {
                return Some((slot4_fr.start, slot4_fr.end));
            }
        }
    }
    None
}

/// Validates that `va` is GPUI's `evaluate_animation` (checks size and `1_000_000_000` ns/s
/// `Duration` arithmetic constant `0x3b9a_c9ff` / `0x3b9a_ca00`).
fn is_evaluate_animation_fn(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(fr) = img.find_function(va) else {
        return false;
    };
    let size = fr.end.saturating_sub(fr.start);
    if !(0x200..=0x480).contains(&size) {
        return false;
    }
    let Some(bytes) = img.text.slice_at(fr.start, size.min(0x480) as usize) else {
        return false;
    };
    match img.arch {
        Arch::Arm64 => {
            // `movk wRd, #0x3b9a, lsl #16` (`0x72a7_7340 | rd`) for `999_999_999` / `1_000_000_000`.
            let (chunks, _) = bytes.as_chunks::<4>();
            chunks
                .iter()
                .any(|c| (u32::from_le_bytes(*c) & 0xffff_ffe0) == 0x72a7_7340)
        }
        Arch::X64 => bytes
            .windows(4)
            .any(|w| w == 0x3b9a_ca00u32.to_le_bytes() || w == 0x3b9a_c9ffu32.to_le_bytes()),
    }
}

/// Builds a reversible `CodePatch` turning a direct call (`bl` / `call rel32`) into `return 0`
/// (`mov w0, #0` on ARM64, `xor eax, eax; nop; nop; nop` on x86_64, or `xor eax, eax; pxor xmm0, xmm0`
/// for a GOT call).
fn make_call_return_zero_patch(img: &BinaryImage<'_>, call_va: u64) -> Option<CodePatch> {
    match img.arch {
        Arch::Arm64 => {
            let raw = img.read_va(call_va, 4)?;
            let word = u32::from_le_bytes(raw.try_into().unwrap());
            if (word & 0xfc00_0000) != 0x9400_0000 {
                return None;
            }
            Some(CodePatch {
                rva: img.va_to_rva(call_va),
                orig_bytes: raw.to_vec(),
                patch_bytes: 0x5280_0000u32.to_le_bytes().to_vec(), // `mov w0, #0`
            })
        }
        Arch::X64 => {
            let raw = img.read_va(call_va, 6)?;
            let patch_bytes = match raw {
                [0xe8, ..] => vec![0x31, 0xc0, 0x90, 0x90, 0x90],
                [0xff, 0x15, ..] => vec![0x31, 0xc0, 0x66, 0x0f, 0xef, 0xc0],
                _ => return None,
            };
            Some(CodePatch {
                rva: img.va_to_rva(call_va),
                orig_bytes: raw[..patch_bytes.len()].to_vec(),
                patch_bytes,
            })
        }
    }
}
