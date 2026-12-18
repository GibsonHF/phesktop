//! Code-derived `App` and `PlatformState` struct offset locators for `locate_actions`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::func_decode::{self, is_stack_reg, Step, StepOp};
use crate::image::{Arch, BinaryImage};

use super::shapes::{
    decode_prefix, has_normal_return, loads_field_offset, majority_winner, only,
    ordered_real_calls, size,
};
use super::{Func, Funcs};

#[derive(Default)]
pub(super) struct DerivedLayouts {
    pub entity_map_off: Option<usize>,
    pub app_windows_ptr_off: Option<usize>,
    pub app_windows_len_off: Option<usize>,
    pub app_windows_slot_size: Option<usize>,
    pub app_weak_self_off: Option<usize>,
    pub app_platform_off: Option<usize>,
    pub platform_active_window_slot: Option<usize>,
    pub platform_state_ptr_off: Option<usize>,
    pub platform_state_len_off: Option<usize>,
    pub platform_state_entry_stride: Option<usize>,
    pub panes_host_list_slot: Option<usize>,
    pub chat_pane_channel_slot: Option<usize>,
    pub chat_pane_in_window_slot: Option<usize>,
    pub chat_pane_insert_slot: Option<usize>,
    pub chat_pane_get_text_slot: Option<usize>,
    pub chat_pane_replace_slot: Option<usize>,
}

/// Derives `App::entities` (`EntityMap`, `+0x28`) by voting across callers of `EntityMap::read`.
pub(super) fn derive_entity_map_off(
    img: &BinaryImage<'_>,
    entity_map_read_va: u64,
    callers: &Funcs,
) -> Option<usize> {
    let mut votes: BTreeMap<usize, usize> = BTreeMap::new();
    for &f in callers.iter().take(48) {
        let steps = func_decode::decode_func(img, f.0, f.1);
        for (i, s) in steps.iter().enumerate() {
            let is_call = matches!(
                s.op,
                StepOp::Call { target } | StepOp::Jump { target }
                    if target == entity_map_read_va
                        || func_decode::through_outlined(img, target) == entity_map_read_va
            );
            if !is_call {
                continue;
            }
            let start = i.saturating_sub(6);
            if let Some(off) = steps[start..i].iter().rev().find_map(|p| match p.op {
                StepOp::AddImm { rn, imm, .. }
                    if !is_stack_reg(img.arch, rn) && (8..=0x100).contains(&imm) && imm % 8 == 0 =>
                {
                    Some(imm as usize)
                }
                _ => None,
            }) {
                *votes.entry(off).or_insert(0) += 1;
            }
        }
    }
    let min_votes = if callers.len() >= 2 { 2 } else { 1 };
    majority_winner(votes, min_votes)
}

/// Derives `App::windows` `{ ptr_off (+0x108), len_off (+0x110), slot_size (16) }` from
/// `App::update_window`, located as the most-called callee of `"window not found"` functions.
pub(super) fn derive_app_windows_layout(
    img: &BinaryImage<'_>,
    window_not_found_funcs: &Funcs,
    pending_updates_off: Option<usize>,
) -> (Option<usize>, Option<usize>, Option<usize>) {
    let mut callee_counts: BTreeMap<u64, usize> = BTreeMap::new();
    for &f in window_not_found_funcs.iter().take(256) {
        for c in ordered_real_calls(img, f) {
            *callee_counts.entry(c).or_insert(0) += 1;
        }
    }
    let mut ranked: Vec<(usize, u64)> = callee_counts.into_iter().map(|(va, n)| (n, va)).collect();
    ranked.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));

    let mut matches = BTreeSet::new();
    for &(_, va) in ranked.iter().take(24) {
        if let Some(layout) = match_update_window_layout(img, va, pending_updates_off) {
            matches.insert(layout);
        }
    }
    match only(matches) {
        Some((ptr_off, len_off, stride)) => (Some(ptr_off), Some(len_off), Some(stride)),
        None => (None, None, None),
    }
}

fn match_update_window_layout(
    img: &BinaryImage<'_>,
    va: u64,
    pending_updates_off: Option<usize>,
) -> Option<(usize, usize, usize)> {
    let r = img.find_function(va)?;
    let f = (r.start, r.end);
    if size(f) < 0x180 || !has_normal_return(img, f) {
        return None;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let prefix_end = steps.get(56).map_or(f.1, |s| s.va);
    if let Some(poff) = pending_updates_off {
        let mut touches_pending = steps.iter().take(48).any(|s| {
            matches!(
                s.op,
                StepOp::Load { base, offset, size: 8, .. }
                    | StepOp::Store { base, offset, size: 8, .. }
                    if !is_stack_reg(img.arch, base) && offset == poff as i64
            )
        });
        if !touches_pending && img.arch == Arch::X64 {
            touches_pending = x64_has_inc_mem_disp32(img, f.0, prefix_end, poff);
        }
        if !touches_pending {
            return None;
        }
    }
    let (shift, shift_va) = find_index_shift_4(img, f.0, prefix_end)?;
    let prefix = &steps[..steps.len().min(56)];
    let mut off_set = BTreeSet::new();
    for s in prefix {
        if s.va >= shift_va {
            break;
        }
        if let StepOp::Load { base, offset, size: 8, .. } = s.op {
            if !is_stack_pointer(img.arch, base) && (0x80..=0x280).contains(&offset) && offset % 8 == 0
            {
                off_set.insert(offset as usize);
            }
        }
    }
    if img.arch == Arch::X64 {
        collect_x64_mem_disp32(img, f.0, shift_va, 0x80..=0x280, &mut off_set);
    }
    let pair = only(
        off_set
            .iter()
            .copied()
            .filter(|&o| off_set.contains(&(o + 8)))
            .map(|o| (o, o + 8)),
    )?;
    Some((pair.0, pair.1, 1usize << shift))
}

fn is_stack_pointer(arch: Arch, reg: u8) -> bool {
    match arch {
        Arch::Arm64 => is_stack_reg(arch, reg),
        Arch::X64 => reg == 4,
    }
}

fn x64_has_inc_mem_disp32(img: &BinaryImage<'_>, start: u64, end: u64, want: usize) -> bool {
    let Some(bytes) = img.text.slice_at(start, end.saturating_sub(start) as usize) else {
        return false;
    };
    for i in 0..bytes.len().saturating_sub(7) {
        if (bytes[i] == 0x48 || bytes[i] == 0x49)
            && bytes[i + 1] == 0xff
            && (bytes[i + 2] & 0xf8) == 0x80
        {
            let rm = bytes[i + 2] & 7;
            if rm != 4 && rm != 5 {
                let disp = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap_or([0; 4]));
                if disp >= 0 && disp as usize == want {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_x64_mem_disp32(
    img: &BinaryImage<'_>,
    start: u64,
    end: u64,
    range: std::ops::RangeInclusive<usize>,
    out: &mut BTreeSet<usize>,
) {
    let Some(bytes) = img.text.slice_at(start, end.saturating_sub(start) as usize) else {
        return;
    };
    for i in 0..bytes.len().saturating_sub(7) {
        if (bytes[i] == 0x48 || bytes[i] == 0x4c || bytes[i] == 0x49)
            && (bytes[i + 1] == 0x39 || bytes[i + 1] == 0x3b)
            && (bytes[i + 2] & 0xc0) == 0x80
        {
            let rm = bytes[i + 2] & 7;
            if rm != 4 && rm != 5 {
                let disp = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap_or([0; 4]));
                if disp > 0 && disp % 8 == 0 && range.contains(&(disp as usize)) {
                    out.insert(disp as usize);
                }
            }
        }
    }
}

fn find_index_shift_4(img: &BinaryImage<'_>, start: u64, end: u64) -> Option<(u32, u64)> {
    let bytes = img.text.slice_at(start, end.saturating_sub(start) as usize)?;
    match img.arch {
        Arch::X64 => {
            for (i, w) in bytes.windows(4).enumerate() {
                if (w[0] == 0x48 || w[0] == 0x49) && w[1] == 0xc1 && (w[2] & 0xf8) == 0xe0 && w[3] == 4 {
                    return Some((4, start + i as u64));
                }
            }
            None
        }
        Arch::Arm64 => {
            for (i, c) in bytes.as_chunks::<4>().0.iter().enumerate() {
                let w = u32::from_le_bytes(*c);
                if (w & 0xffe0_fc00) == 0x8b00_1000 {
                    return Some((4, start + (i as u64) * 4));
                }
            }
            None
        }
    }
}

/// Derives `App::platform` (`+0x308` Win / `+0x300` Mac), `Platform::active_window` slot (`+0xA0`),
/// and `App::this` weak self (`+0x300` Win / `+0x2F8` Mac).
pub(super) fn derive_app_platform_and_weak_self(
    img: &BinaryImage<'_>,
    active_win_funcs: &Funcs,
    active_win_ref_vas: &[u64],
    active_win_target_vas: &HashSet<u64>,
    open_url_va: Option<u64>,
    orb_stage_funcs: &Funcs,
) -> (Option<usize>, Option<usize>, Option<usize>) {
    let mut aw_funcs = active_win_funcs.clone();
    let mut aw_refs = active_win_ref_vas.to_vec();
    if aw_funcs.is_empty() && img.arch == Arch::X64 && !active_win_target_vas.is_empty() {
        for (site, func) in find_x64_xmm_rip_refs(img, active_win_target_vas) {
            aw_funcs.insert(func);
            aw_refs.push(site);
        }
    }
    let (aw_plat_off, active_slot) = match only(aw_funcs.iter().copied()) {
        Some(f) => decode_active_window_slot(img, f, &aw_refs).unzip(),
        None => (None, None),
    };
    let open_plat_off = open_url_va.and_then(|va| decode_open_url_platform_off(img, va));
    let plat_off = match (aw_plat_off, open_plat_off) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        _ => None,
    };
    let mut weak_offs = BTreeSet::new();
    for &f in orb_stage_funcs {
        for callee in ordered_real_calls(img, f) {
            if let Some(off) = match_app_to_async_weak_off(img, callee) {
                if plat_off.is_none_or(|p| off + 8 == p) {
                    weak_offs.insert(off);
                }
            }
        }
    }
    (only(weak_offs), plat_off, active_slot)
}

fn decode_open_url_platform_off(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let loads: Vec<i64> = decode_prefix(img, va, 0x30)
        .iter()
        .filter_map(|s| match s.op {
            StepOp::Load { base, offset, size: 8, .. }
                if !is_stack_reg(img.arch, base) && (0x200..=0x480).contains(&offset) =>
            {
                Some(offset)
            }
            _ => None,
        })
        .collect();
    loads.windows(2).find_map(|w| (w[1] == w[0] + 8).then_some(w[0] as usize))
}

fn find_x64_xmm_rip_refs(img: &BinaryImage<'_>, targets: &HashSet<u64>) -> Vec<(u64, Func)> {
    let mut out = Vec::new();
    let bytes = img.text.bytes;
    let base = img.text.va;
    for i in 0..bytes.len().saturating_sub(7) {
        if bytes[i] == 0x0f && bytes[i + 1] == 0x10 && (bytes[i + 2] & 0xc7) == 0x05 {
            let disp = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap_or([0; 4]));
            let site = base + i as u64;
            let dst = (site + 7).wrapping_add(disp as i64 as u64);
            if targets.contains(&dst) {
                if let Some(r) = img.find_function(site) {
                    out.push((site, (r.start, r.end)));
                }
            }
        }
    }
    out
}

fn decode_active_window_slot(
    img: &BinaryImage<'_>,
    f: Func,
    ref_vas: &[u64],
) -> Option<(usize, usize)> {
    let steps = func_decode::decode_func(img, f.0, f.1);
    let mut hits = BTreeSet::new();
    for &ref_va in ref_vas {
        if ref_va < f.0 || ref_va >= f.1 {
            continue;
        }
        let Some(pos) = steps.iter().position(|s| s.va >= ref_va) else {
            continue;
        };
        let window = &steps[pos..steps.len().min(pos + 24)];
        let (mut pair_off, mut has_align_10, mut slot, mut prev_off) = (None, false, None, None);
        for s in window {
            if let StepOp::Load { base, offset, size: 8, .. } = s.op {
                if !is_stack_reg(img.arch, base) {
                    if let Some(p) = prev_off {
                        if offset == p + 8 && (0x200..=0x480).contains(&p) {
                            pair_off = Some(p as usize);
                        }
                    }
                    if pair_off.is_some() {
                        if offset == 0x10 {
                            has_align_10 = true;
                        } else if has_align_10 && (0x40..=0x180).contains(&offset) && offset % 8 == 0
                        {
                            slot = Some(offset as usize);
                            break;
                        }
                    }
                    prev_off = Some(offset);
                }
            }
        }
        if let (Some(p), Some(sl)) = (pair_off, slot) {
            hits.insert((p, sl));
        }
    }
    only(hits)
}

fn match_app_to_async_weak_off(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let r = img.find_function(va)?;
    let f = (r.start, r.end);
    if !(0x60..=0x180).contains(&size(f)) || !has_normal_return(img, f) {
        return None;
    }
    if !ordered_real_calls(img, f).is_empty() {
        return None;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let first_load = steps.iter().take(6).find_map(|s| match s.op {
        StepOp::Load { base, offset, size: 8, .. }
            if !is_stack_reg(img.arch, base) && (0x200..=0x480).contains(&offset) && offset % 8 == 0 =>
        {
            Some(offset as usize)
        }
        _ => None,
    })?;
    let end = steps.get(12).map_or(f.1, |s| s.va);
    let has_weak_inc = match img.arch {
        Arch::X64 => img
            .text
            .slice_at(f.0, end.saturating_sub(f.0) as usize)
            .is_some_and(|b| b.windows(3).any(|w| w[0] == 0xff && (w[1] & 0xf8) == 0x40 && w[2] == 8)),
        Arch::Arm64 => {
            loads_field_offset(img, f.0, end, 8, 8)
                && steps.iter().take(12).any(|s| {
                    matches!(s.op, StepOp::Store { base, offset: 8, size: 8, .. } if !is_stack_reg(Arch::Arm64, base))
                })
        }
    };
    has_weak_inc.then_some(first_load)
}

/// Derives `PlatformState` `{ ptr_off (+8), len_off (+0x10), entry_stride (0x138) }` from
/// `deep_link`'s window-lookup helper right after its call to `try_global::<PlatformState>`.
pub(super) fn derive_platform_state_layout(
    img: &BinaryImage<'_>,
    helper: Func,
    try_global_plat_va: u64,
) -> (Option<usize>, Option<usize>, Option<usize>) {
    let steps = func_decode::decode_func(img, helper.0, helper.1);
    let Some(call_idx) = steps.iter().position(|s| {
        matches!(s.op, StepOp::Call { target }
            if target == try_global_plat_va
                || func_decode::through_outlined(img, target) == try_global_plat_va)
    }) else {
        return (None, None, None);
    };
    let after = &steps[call_idx + 1..steps.len().min(call_idx + 14)];
    let mut small_offs = BTreeSet::new();
    for s in after {
        if let StepOp::Load { base, offset, size: 8, .. } = s.op {
            if !is_stack_reg(img.arch, base) && (0..=0x40).contains(&offset) && offset % 8 == 0 {
                small_offs.insert(offset as usize);
            }
        } else if img.arch == Arch::Arm64 {
            // `ldp xA, xB, [xN, #imm7*8]` (unsigned-offset 64-bit pair load, `0xa940_0000`).
            if let Some(w) = img.read_u32(s.va) {
                if (w & 0xffc0_0000) == 0xa940_0000 {
                    let rn = ((w >> 5) & 0x1f) as u8;
                    let imm7 = ((w >> 15) & 0x7f) as i32;
                    let off = if imm7 >= 64 { (imm7 - 128) * 8 } else { imm7 * 8 };
                    if !is_stack_reg(Arch::Arm64, rn) && (0..=0x38).contains(&off) {
                        small_offs.insert(off as usize);
                        small_offs.insert(off as usize + 8);
                    }
                }
            }
        }
    }
    let Some((ptr_off, len_off)) = only(
        small_offs
            .iter()
            .copied()
            .filter(|&o| small_offs.contains(&(o + 8)))
            .map(|o| (o, o + 8)),
    ) else {
        return (None, None, None);
    };
    let slice_start = after.first().map_or(helper.0, |s| s.va);
    let slice_end = after.last().map_or(helper.1, |s| s.va + u64::from(s.len));
    (Some(ptr_off), Some(len_off), find_entry_stride(img, slice_start, slice_end, after))
}

fn find_entry_stride(img: &BinaryImage<'_>, start: u64, end: u64, steps: &[Step]) -> Option<usize> {
    match img.arch {
        Arch::X64 => {
            let bytes = img.text.slice_at(start, end.saturating_sub(start) as usize)?;
            let mut hits = BTreeSet::new();
            for i in 0..bytes.len().saturating_sub(7) {
                if (bytes[i] == 0x48 || bytes[i] == 0x4c || bytes[i] == 0x49)
                    && bytes[i + 1] == 0x69
                    && (bytes[i + 2] & 0xc0) == 0xc0
                {
                    let imm = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap_or([0; 4]));
                    if (0x80..=0x400).contains(&imm) && imm % 8 == 0 {
                        hits.insert(imm as usize);
                    }
                }
            }
            only(hits)
        }
        Arch::Arm64 => only(steps.iter().filter_map(|s| match s.op {
            StepOp::MovImm { value, .. } if (0x80..=0x400).contains(&value) && value % 8 == 0 => {
                Some(value as usize)
            }
            _ => None,
        })),
    }
}
