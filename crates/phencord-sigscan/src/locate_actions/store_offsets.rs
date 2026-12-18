//! Gateway table lookup and `State` map offset locators for `locate_actions::store`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::RangeInclusive;

use crate::func_decode::{self, is_stack_reg, Step, StepOp};
use crate::image::{Arch, BinaryImage};
use crate::locate::find_str_descriptor_slots;

use super::super::rest::{follow_stubs, resolved_calls};
use super::super::shapes::{majority_winner, only, size};
use super::{is_frame_base, Func};

fn step_offset_imm(img: &BinaryImage<'_>, step: &Step, include_load: bool) -> Option<i64> {
    match step.op {
        StepOp::Load { base, offset, size: 8, .. }
            if include_load && !is_frame_base(img.arch, base) =>
        {
            Some(offset)
        }
        StepOp::AddImm { rn, imm, .. } if !is_frame_base(img.arch, rn) => Some(imm),
        StepOp::MovImm { value, .. } => {
            // Skip ARM64 `movz` immediately followed by `movk` (64-bit constant such as DISCORD_EPOCH).
            if img.arch == Arch::Arm64 {
                if let Some(next_word) = img.read_u32(step.va.wrapping_add(4)) {
                    if (next_word & 0x7f80_0000) == 0x7280_0000 {
                        return None;
                    }
                }
            }
            i64::try_from(value).ok()
        }
        _ => None,
    }
}

fn single_cluster_min(hits: &BTreeSet<usize>, span: usize) -> Option<usize> {
    let min = *hits.first()?;
    let max = *hits.last()?;
    (max.saturating_sub(min) <= span).then_some(min)
}

/// Finds a gateway dispatch handler in Discord's static `{ name_ptr, name_len, handler_fn }`
/// table (stride `0x18`) by exact ASCII event name.
pub(super) fn find_gateway_handler(img: &BinaryImage<'_>, event_name: &str) -> Option<Func> {
    let vas: HashSet<u64> = img
        .find_bytes_in_rodata(event_name.as_bytes())
        .into_iter()
        .collect();
    if vas.is_empty() {
        return None;
    }
    let slots = find_str_descriptor_slots(img, &vas, event_name.len() as u64);
    let mut hits = BTreeSet::new();
    for slot in slots {
        let Some(handler_va) = img.read_ptr(slot.wrapping_add(16)) else {
            continue;
        };
        let Some(range) = img.find_function(handler_va) else {
            continue;
        };
        let f = (range.start, range.end);
        if f.0 != handler_va || size(f) < 0x80 {
            continue;
        }
        let neighbor_ok = [slot.wrapping_sub(24), slot.wrapping_add(24)]
            .into_iter()
            .any(|adj| is_gateway_table_entry(img, adj));
        if neighbor_ok {
            hits.insert(f);
        }
    }
    only(hits)
}

fn is_gateway_table_entry(img: &BinaryImage<'_>, slot: u64) -> bool {
    let (Some(ptr), Some(len), Some(fn_va)) = (
        img.read_ptr(slot),
        img.read_u64(slot.wrapping_add(8)),
        img.read_ptr(slot.wrapping_add(16)),
    ) else {
        return false;
    };
    if !(3..=64).contains(&len) || !img.text.contains_va(fn_va) {
        return false;
    }
    img.read_va(ptr, len as usize).is_some_and(|raw| {
        raw.iter()
            .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
}

pub(super) fn locate_guild_get_and_off(
    img: &BinaryImage<'_>,
    handler: Option<Func>,
) -> (Option<u64>, Option<usize>, Option<usize>, bool) {
    let Some(f) = handler else {
        return (None, None, None, false);
    };
    let steps = func_decode::decode_func(img, f.0, f.1);
    // 1. `2.0.101081`: `HashMap::<GuildId, Guild>::get(state + guilds_off, &guild_id)` (`sub #0x3b8`).
    let mut legacy_fns = BTreeSet::new();
    let mut legacy_offs = BTreeSet::new();
    for (i, s) in steps.iter().enumerate() {
        let StepOp::Call { target } = s.op else {
            continue;
        };
        let dst = follow_stubs(img, target);
        if guild_get_sub_imm(img, dst) != Some(0x3b8) {
            continue;
        }
        legacy_fns.insert(dst);
        for prev in steps[i.saturating_sub(8)..i].iter().rev() {
            if let Some(off) = step_offset_imm(img, prev, false) {
                if (0x8000..=0xD000).contains(&off) && off % 8 == 0 {
                    legacy_offs.insert(off as usize);
                    break;
                }
            }
        }
    }
    if let (Some(fn_va), Some(off)) = (only(legacy_fns), only(legacy_offs)) {
        return (Some(img.va_to_rva(fn_va)), Some(off), Some(0x3c0), false);
    }

    // 2. `2.0.101686+`: `HashMap::<GuildId, Guild>::get` is inlined into callers; locate
    // `State::is_guild_loaded(state: &State, guild_id: GuildId) -> bool`, which reads
    // `State.guilds` (`ctrl/mask/items/hasher` at `[arg0 + off .. +off+0x20]`) inline and
    // subtracts the exact `Guild` bucket stride (`0x3c8`) from `ctrl` to compare the bucket key.
    let arg0 = func_decode::arg0_reg(img);
    let mut state_hits = BTreeSet::new();
    for s in &steps {
        let StepOp::Call { target } = s.op else {
            continue;
        };
        let dst = follow_stubs(img, target);
        let Some(stride) = guild_get_sub_imm(img, dst) else {
            continue;
        };
        if let Some(off) = decode_inline_guilds_off_from_arg0(img, dst, arg0) {
            state_hits.insert((dst, off, stride));
        }
    }
    match only(state_hits) {
        Some((fn_va, off, stride)) => (Some(img.va_to_rva(fn_va)), Some(off), Some(stride), true),
        None => (None, None, None, false),
    }
}

fn guild_get_sub_imm(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let range = img.find_function(va)?;
    let len = size((range.start, range.end));
    if !(0xd0..=0x180).contains(&len) {
        return None;
    }
    // `guild_get` returns `bucket + 8 = ctrl - (stride - 8)` where `stride` is 16-byte aligned
    // (`0x3c0` -> `0x3b8`, `0x3d0` -> `0x3c8`), so `imm % 16 == 8` (excludes `stride` itself).
    match img.arch {
        Arch::X64 => {
            let subs: BTreeSet<usize> = func_decode::decode_func(img, range.start, range.end)
                .iter()
                .filter_map(|s| match s.op {
                    StepOp::AddImm { rn, imm, .. }
                        if !is_stack_reg(img.arch, rn)
                            && (-0x440..=-0x380).contains(&imm)
                            && (-imm) % 16 == 8 =>
                    {
                        Some((-imm) as usize)
                    }
                    _ => None,
                })
                .collect();
            only(subs)
        }
        Arch::Arm64 => {
            let bytes = img.text.slice_at(range.start, len as usize)?;
            let subs: BTreeSet<usize> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .filter_map(|w| {
                    if (w & 0xffc0_0000) != 0xd100_0000 {
                        return None;
                    }
                    let rn = ((w >> 5) & 0x1f) as u8;
                    let imm12 = ((w >> 10) & 0xfff) as usize;
                    (!is_stack_reg(Arch::Arm64, rn)
                        && (0x380..=0x440).contains(&imm12)
                        && imm12 % 16 == 8)
                        .then_some(imm12)
                })
                .collect();
            only(subs)
        }
    }
}

/// Extracts `State.guilds` offset from `State::guild_get(state: &State, guild_id: GuildId)` by
/// checking that `arg0` is indexed for `ctrl/mask/items/hasher` (`off .. off + 0x20`).
fn decode_inline_guilds_off_from_arg0(
    img: &BinaryImage<'_>,
    va: u64,
    arg0: u8,
) -> Option<usize> {
    let range = img.find_function(va)?;
    let steps = func_decode::decode_func(img, range.start, range.end);
    let prefix = &steps[..steps.len().min(36)];
    let mut offs = BTreeSet::new();
    match img.arch {
        Arch::Arm64 => {
            for (i, s) in prefix.iter().enumerate() {
                let StepOp::AddImm { rd, rn, imm: hi } = s.op else {
                    continue;
                };
                if rn != arg0 || hi < 0x8000 || hi % 0x1000 != 0 {
                    continue;
                }
                for n in &prefix[i + 1..] {
                    if let StepOp::Load { base, offset, size: 8, .. } = n.op {
                        if base == rd && (0..0x1000).contains(&offset) {
                            offs.insert((hi + offset) as usize);
                        }
                    }
                }
            }
        }
        Arch::X64 => {
            // Check arg0 (`rcx`) is copied or indexed directly with `disp32` in `0x8000..=0xF000`.
            let mut state_regs = HashSet::from([arg0]);
            for s in prefix {
                match s.op {
                    StepOp::MovReg { rd, rm } if state_regs.contains(&rm) => {
                        state_regs.insert(rd);
                    }
                    StepOp::Load { base, offset, size: 8, .. }
                        if state_regs.contains(&base)
                            && (0x8000..=0xF000).contains(&offset)
                            && offset % 8 == 0 =>
                    {
                        offs.insert(offset as usize);
                    }
                    _ => {}
                }
            }
        }
    }
    let min = *offs.first()?;
    (offs.contains(&(min + 8)) && offs.contains(&(min + 0x20))).then_some(min)
}

pub(super) fn locate_current_user_off(
    img: &BinaryImage<'_>,
    handler: Option<Func>,
) -> Option<usize> {
    let f = handler?;
    let mut hits = BTreeSet::new();
    match img.arch {
        Arch::Arm64 => {
            let steps = func_decode::decode_func(img, f.0, f.1);
            for (i, s) in steps.iter().enumerate() {
                let StepOp::Load { base, offset, size: 8, .. } = s.op else {
                    continue;
                };
                if is_stack_reg(img.arch, base)
                    || !(0x1000..=0x6000).contains(&offset)
                    || offset % 8 != 0
                {
                    continue;
                }
                let end = (i + 6).min(steps.len());
                if steps[i + 1..end].iter().any(|n| {
                    matches!(n.op, StepOp::Load { base: b2, offset: o2, size: 8, .. }
                        if b2 == base && o2 == offset + 0x28)
                }) {
                    hits.insert(offset as usize);
                }
            }
        }
        Arch::X64 => {
            // `cmp dword ptr [reg+disp32], 2` (`83 b8..bf <disp32> 02`, with a SIB byte for `r12`)
            // followed within 48 bytes by `[reg + disp32 + 0x28]` (`cmp [rbx+0x1478], rax`).
            let bytes = img.text.slice_at(f.0, size(f) as usize)?;
            for i in 0..bytes.len().saturating_sub(8) {
                let d = i + 2 + usize::from(bytes[i + 1] == 0xbc);
                if bytes[i] == 0x83 && (0xb8..=0xbf).contains(&bytes[i + 1]) && bytes[d + 4] == 2 {
                    let disp = i32::from_le_bytes(bytes[d..d + 4].try_into().ok()?);
                    if (0x1000..=0x6000).contains(&disp) && disp % 8 == 0 {
                        let id = (disp + 0x28).to_le_bytes();
                        if bytes[d + 5..(i + 56).min(bytes.len())].windows(4).any(|w| w == id) {
                            hits.insert(disp as usize);
                        }
                    }
                }
            }
        }
    }
    only(hits)
}

fn collect_state_offsets_in_range(
    img: &BinaryImage<'_>,
    f: Func,
    range: &RangeInclusive<i64>,
    exclude: Option<usize>,
    hits: &mut BTreeSet<usize>,
) {
    let is_excluded = |off: usize| exclude.is_some_and(|ex| (ex..=ex + 0x28).contains(&off));
    let steps = func_decode::decode_func(img, f.0, f.1);
    for (i, s) in steps.iter().enumerate() {
        // Combine ARM64 page-shifted `add rd, base, #(hi<<12)` + `ldr`/`add`/`ldp [rd + lo]`.
        if let StepOp::AddImm { rd, rn, imm: hi } = s.op {
            if !is_frame_base(img.arch, rn) && hi >= 0x1000 && hi % 0x1000 == 0 {
                let mut combined = false;
                for n in steps[i + 1..steps.len().min(i + 14)].iter() {
                    let lo_pair: Option<(i64, Option<i64>)> = match n.op {
                        StepOp::Load { base, offset, size: 8, .. } if base == rd => {
                            Some((offset, None))
                        }
                        StepOp::AddImm { rn: r2, imm, .. } if r2 == rd => Some((imm, None)),
                        _ if img.arch == Arch::Arm64 => {
                            img.read_u32(n.va).and_then(|w| {
                                if (w & 0xffc0_0000) != 0xa940_0000
                                    || ((w >> 5) & 0x1f) as u8 != rd
                                {
                                    return None;
                                }
                                let imm7 = ((w >> 15) & 0x7f) as i64;
                                let off = if imm7 >= 64 { (imm7 - 128) * 8 } else { imm7 * 8 };
                                (off >= 0).then_some((off, Some(off + 8)))
                            })
                        }
                        _ => None,
                    };
                    if let Some((lo0, lo1)) = lo_pair {
                        for lo in std::iter::once(lo0).chain(lo1) {
                            let off = hi + lo;
                            if range.contains(&off) && off % 8 == 0 && !is_excluded(off as usize) {
                                hits.insert(off as usize);
                                combined = true;
                            }
                        }
                    }
                    let overwrites_rd = matches!(
                        n.op,
                        StepOp::Load { reg, .. }
                            | StepOp::MovReg { rd: reg, .. }
                            | StepOp::MovImm { reg, .. }
                            | StepOp::AddImm { rd: reg, .. }
                            | StepOp::Addr { reg, .. }
                            if reg == rd
                    ) || (img.arch == Arch::Arm64
                        && img.read_u32(n.va).is_some_and(|w| {
                            (w & 0xffc0_0000) == 0xa940_0000
                                && (((w & 0x1f) as u8 == rd) || (((w >> 10) & 0x1f) as u8 == rd))
                        }));
                    if overwrites_rd {
                        break;
                    }
                }
                if combined {
                    continue;
                }
            }
        }
        if let Some(off) = step_offset_imm(img, s, true) {
            if range.contains(&off) && off % 8 == 0 && !is_excluded(off as usize) {
                hits.insert(off as usize);
            }
        }
    }
}

fn unique_cluster_min(hits: &BTreeSet<usize>, min_count: usize) -> Option<usize> {
    let mut clusters: Vec<(usize, usize)> = Vec::new();
    for &h in hits {
        if let Some(last) = clusters.last_mut() {
            if h.saturating_sub(last.0) <= 0x28 {
                last.1 += 1;
                continue;
            }
        }
        clusters.push((h, 1));
    }
    only(
        clusters
            .into_iter()
            .filter(|&(_, cnt)| cnt >= min_count)
            .map(|(min, _)| min),
    )
}

pub(super) fn locate_state_offset_in_range(
    img: &BinaryImage<'_>,
    handler: Option<Func>,
    range: RangeInclusive<i64>,
    exclude: Option<usize>,
) -> Option<usize> {
    let f = handler?;
    let mut hits = BTreeSet::new();
    collect_state_offsets_in_range(img, f, &range, exclude, &mut hits);
    // When a handler also touches an isolated single offset (e.g. `MESSAGE_ACK` in `2.0.101686`),
    // partition into `<= 0x28`-span clusters and pick the unique multi-field HashMap cluster.
    single_cluster_min(&hits, 0x28).or_else(|| unique_cluster_min(&hits, 2))
}

pub(super) fn state_off_before_call(
    img: &BinaryImage<'_>,
    f: Func,
    callee_va: u64,
    range: RangeInclusive<i64>,
) -> Option<usize> {
    let steps = func_decode::decode_func(img, f.0, f.1);
    let mut hits = BTreeSet::new();
    for (i, s) in steps.iter().enumerate() {
        let StepOp::Call { target } = s.op else {
            continue;
        };
        if follow_stubs(img, target) != callee_va {
            continue;
        }
        for prev in steps[i.saturating_sub(6)..i].iter().rev() {
            if let Some(off) = step_offset_imm(img, prev, false) {
                if range.contains(&off) && off % 8 == 0 {
                    hits.insert(off as usize);
                    break;
                }
            }
        }
    }
    only(hits)
}

pub(super) fn lock_adjusted_off_from_callers(
    img: &BinaryImage<'_>,
    getter_va: u64,
    range: RangeInclusive<i64>,
) -> Option<usize> {
    let mut targets = HashSet::new();
    targets.insert(getter_va);
    let mut counts = BTreeMap::<usize, usize>::new();
    for (site, _) in func_decode::find_callers(img, &targets).into_iter().take(64) {
        let start = site.saturating_sub(32).max(img.text.va);
        let steps = func_decode::decode_func(img, start, site);
        for prev in steps.iter().rev().take(6) {
            if let Some(off) = step_offset_imm(img, prev, false) {
                let adj = off - 0x10;
                if range.contains(&adj) && adj % 8 == 0 {
                    *counts.entry(adj as usize).or_insert(0) += 1;
                    break;
                }
            }
        }
    }
    majority_winner(counts, 3)
}

pub(super) fn locate_voice_guilds_off(img: &BinaryImage<'_>) -> Option<usize> {
    let handler = find_gateway_handler(img, "VOICE_STATE_UPDATE")?;
    let range = 0x2000..=0x3000;
    let pick = |cands: &BTreeSet<usize>| {
        single_cluster_min(cands, 0x28)
            .or_else(|| {
                let min = single_cluster_min(cands, 0x60)?;
                (cands.contains(&(min + 8))
                    && cands.contains(&(min + 0x18))
                    && cands.contains(&(min + 0x20)))
                .then_some(min)
            })
            .or_else(|| unique_cluster_min(cands, 3))
    };
    let mut depth1 = vec![handler];
    let mut depth2 = Vec::new();
    for c in resolved_calls(img, handler) {
        let Some(r) = img.find_function(c) else {
            continue;
        };
        let f = (r.start, r.end);
        if size(f) < 0x400 {
            continue;
        }
        depth1.push(f);
        for c2 in resolved_calls(img, f) {
            if let Some(r2) = img.find_function(c2).filter(|r2| size((r2.start, r2.end)) >= 0x100) {
                depth2.push((r2.start, r2.end));
            }
        }
    }
    let mut candidates = BTreeSet::new();
    for f in depth1 {
        collect_state_offsets_in_range(img, f, &range, None, &mut candidates);
    }
    if let Some(found) = pick(&candidates) {
        return Some(found);
    }
    for f in depth2 {
        collect_state_offsets_in_range(img, f, &range, None, &mut candidates);
    }
    pick(&candidates)
}
