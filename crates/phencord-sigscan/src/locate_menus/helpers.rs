//! Structural graph and instruction helpers for `locate_menus`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};
use crate::locate_settings::resolve_real_call;

pub(super) type Func = (u64, u64);
pub(super) type Funcs = BTreeSet<Func>;

pub(super) fn only<T>(items: impl IntoIterator<Item = T>) -> Option<T> {
    let mut it = items.into_iter();
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

pub(super) fn intersect2(a: &Funcs, b: &Funcs) -> Funcs {
    a.intersection(b).copied().collect()
}

pub(super) fn intersect3(a: &Funcs, b: &Funcs, c: &Funcs) -> Funcs {
    a.iter()
        .copied()
        .filter(|f| b.contains(f) && c.contains(f))
        .collect()
}

/// Locates `convert_app_menu` (Pipeline 1 converter, `0x210`- or `0x220`-byte item stride) by
/// finding the unique callee invoked by at least 4 functions referencing
/// `discord-desktop-workspace/src/menu.rs` whose body is `0x300..0x1400` bytes and computes a
/// supported `MenuItem` stride. Returns `(va, stride)`.
pub(super) fn locate_convert_app_menu(
    img: &BinaryImage<'_>,
    menu_rs_funcs: &Funcs,
) -> Option<(u64, usize)> {
    let mut votes: BTreeMap<u64, usize> = BTreeMap::new();
    for &(start, end) in menu_rs_funcs {
        let mut seen = BTreeSet::new();
        for s in func_decode::decode_func(img, start, end) {
            let target = match s.op {
                StepOp::Call { target } => target,
                StepOp::Jump { target } if target < start || target >= end => target,
                _ => continue,
            };
            let resolved = resolve_real_call(img, target)
                .unwrap_or_else(|| func_decode::through_outlined(img, target));
            if seen.insert(resolved) {
                *votes.entry(resolved).or_default() += 1;
            }
        }
    }

    let candidates: Vec<(u64, usize)> = votes
        .into_iter()
        .filter(|&(_, count)| count >= 4)
        .filter_map(|(va, _)| {
            let r = img.find_function(va)?;
            if r.start != va {
                return None;
            }
            let sz = r.end.saturating_sub(r.start);
            if !(0x300..0x1400).contains(&sz) {
                return None;
            }
            detect_menu_item_stride(img, r.start, r.end).map(|stride| (va, stride))
        })
        .collect();
    only(candidates)
}

/// Decodes `MessageMenuTarget`'s `*const Message` field offset (`0x70` in `2.0.101081`,
/// `0x80` in `2.0.101686`) from the prologue of `msg_menu_items(sret, target, ...)`.
pub(super) fn detect_msg_target_msg_off(img: &BinaryImage<'_>, func: Func) -> Option<usize> {
    let steps = func_decode::decode_func(img, func.0, func.1);
    // On ARM64, `sret` occupies `x8`, so `target` arrives in `arg0` (`x0`).
    // On x86_64 (Win64 and SysV), `sret` occupies `arg0`, so `target` arrives in `arg1`.
    let target_arg = match img.arch {
        Arch::Arm64 => func_decode::arg0_reg(img),
        Arch::X64 => func_decode::arg1_reg(img),
    };
    let mut target_regs = HashSet::from([target_arg]);
    let mut target_spills: HashSet<(u8, i64)> = HashSet::new();
    for s in steps.iter().take(64) {
        match s.op {
            StepOp::MovReg { rd, rm } => {
                if target_regs.contains(&rm) {
                    target_regs.insert(rd);
                } else {
                    target_regs.remove(&rd);
                }
            }
            StepOp::Store {
                reg: Some(sr),
                base,
                offset,
                size: 8,
                ..
            } if func_decode::is_stack_reg(img.arch, base) => {
                if target_regs.contains(&sr) {
                    target_spills.insert((base, offset));
                } else {
                    target_spills.remove(&(base, offset));
                }
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } => {
                if target_regs.contains(&base)
                    && (0x60..=0xa0).contains(&offset)
                    && offset % 8 == 0
                {
                    return Some(offset as usize);
                }
                if func_decode::is_stack_reg(img.arch, base)
                    && target_spills.contains(&(base, offset))
                {
                    target_regs.insert(reg);
                } else {
                    target_regs.remove(&reg);
                }
            }
            StepOp::AddImm { rd, rn, imm } => {
                if target_regs.contains(&rn) && (0x60..=0xa0).contains(&imm) && imm % 8 == 0 {
                    return Some(imm as usize);
                }
                if !func_decode::is_stack_reg(img.arch, rd) {
                    target_regs.remove(&rd);
                }
            }
            StepOp::MovImm { reg, .. }
            | StepOp::Addr { reg, .. }
            | StepOp::Load { reg, .. } => {
                target_regs.remove(&reg);
            }
            StepOp::Call { target } => {
                // Prologue stack-probe (`__chkstk`) and outlined register-save stubs preserve arg
                // registers; normal calls clobber the volatile argument register while callee-saved
                // registers and stack spills persist.
                let is_prologue_stub = img
                    .find_function(target)
                    .is_some_and(|r| r.end.saturating_sub(r.start) <= 0x60);
                if !is_prologue_stub {
                    target_regs.remove(&target_arg);
                }
            }
            _ => {}
        }
    }
    None
}

/// Decodes `leyline::hosted::menu::MenuItem` stride (`0xE0` in `2.0.101081`, `0xE8` in `2.0.101686`)
/// from `hosted_menu_render` and its direct callees (or `expr_picker_menu` callees as fallback).
pub(super) fn detect_hosted_item_stride(
    img: &BinaryImage<'_>,
    render_fn: Option<Func>,
    expr_fn: Option<Func>,
) -> Option<usize> {
    let mut candidates: Vec<Func> = Vec::new();
    for f in [render_fn, expr_fn].into_iter().flatten() {
        candidates.push(f);
        for s in func_decode::decode_func(img, f.0, f.1) {
            if let StepOp::Call { target } = s.op {
                let dst = resolve_real_call(img, target)
                    .unwrap_or_else(|| func_decode::through_outlined(img, target));
                if let Some(r) = img.find_function(dst) {
                    if r.start == dst {
                        candidates.push((r.start, r.end));
                    }
                }
            }
        }
    }
    for (start, end) in candidates {
        let Some(bytes) = img.text.slice_at(start, end.saturating_sub(start) as usize) else {
            continue;
        };
        match img.arch {
            Arch::X64 => {
                for stride in [0xE8usize, 0xE0usize] {
                    let imm = (stride as u32).to_le_bytes();
                    if bytes.windows(7).any(|w| {
                        matches!(w[0], 0x48 | 0x49 | 0x4c | 0x4d) && w[1] == 0x69 && w[3..7] == imm
                    }) {
                        return Some(stride);
                    }
                }
            }
            Arch::Arm64 => {
                let words = bytes.as_chunks::<4>().0;
                for win in words.windows(3) {
                    let w0 = u32::from_le_bytes(win[0]);
                    // `mov wN, #0xe8` (`0x5280_1d00`) or `mov wN, #0xe0` (`0x5280_1c00`),
                    // followed within 2 insns by `madd`/`mul` (`0x9b00_0000`).
                    let stride = match w0 & 0xffff_ffe0 {
                        0x5280_1d00 => Some(0xE8),
                        0x5280_1c00 => Some(0xE0),
                        _ => None,
                    };
                    if let Some(sz) = stride {
                        let has_mul = win[1..].iter().any(|c| {
                            let w = u32::from_le_bytes(*c);
                            (w & 0xffe0_0000) == 0x9b00_0000
                        });
                        if has_mul {
                            return Some(sz);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Checks whether `[start, end)` encodes the `app_api::menu::MenuItem` element stride
/// (`0x210` in `2.0.101081`, `0x218` in the Linux `2.0.101652`, `0x220` in `2.0.101686`):
/// - x86_64: `imul r64, r64, 0x210|0x218|0x220` (`48|49|4c|4d 69 <modrm> (10|18|20) 02 00 00`),
///   refused when more than one of them occurs
/// - arm64: `add xd, xn, xn, lsl #5` + `lsl x?, xd, #4` (`33 * 16 = 0x210`),
///   `add xd, xn, xn, lsl #4` + `lsl x?, xd, #5` (`17 * 32 = 0x220`),
///   or an explicit `add xd, xn, #0x210|#0x220` on a non-stack loop cursor register.
fn detect_menu_item_stride(img: &BinaryImage<'_>, start: u64, end: u64) -> Option<usize> {
    let bytes = img.text.slice_at(start, end.saturating_sub(start) as usize)?;
    match img.arch {
        Arch::X64 => {
            let found: Vec<usize> = [0x210usize, 0x218, 0x220]
                .into_iter()
                .filter(|&stride| {
                    let imm = (stride as u32).to_le_bytes();
                    bytes.windows(7).any(|w| {
                        matches!(w[0], 0x48 | 0x49 | 0x4c | 0x4d) && w[1] == 0x69 && w[3..7] == imm
                    })
                })
                .collect();
            only(found)
        }
        Arch::Arm64 => {
            let words: Vec<u32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect();
            for i in 0..words.len() {
                let w = words[i];
                // 64-bit `ADD Xd, Xn, Xm, LSL #5` with `Xn == Xm` (`x * 33`), followed by `LSL #4` (`0x210`).
                if (w & 0xffe0_fc00) == 0x8b00_1400 {
                    let rd = w & 0x1f;
                    let rn = (w >> 5) & 0x1f;
                    let rm = (w >> 16) & 0x1f;
                    if rn == rm {
                        for &next in words.iter().skip(i + 1).take(3) {
                            if (next & 0xffff_fc00) == 0xd37c_ec00 && ((next >> 5) & 0x1f) == rd {
                                return Some(0x210);
                            }
                        }
                    }
                }
                // 64-bit `ADD Xd, Xn, Xm, LSL #4` with `Xn == Xm` (`x * 17`), followed by `LSL #5` (`0x220`).
                if (w & 0xffe0_fc00) == 0x8b00_1000 {
                    let rd = w & 0x1f;
                    let rn = (w >> 5) & 0x1f;
                    let rm = (w >> 16) & 0x1f;
                    if rn == rm {
                        for &next in words.iter().skip(i + 1).take(3) {
                            if (next & 0xffff_fc00) == 0xd37b_e800 && ((next >> 5) & 0x1f) == rd {
                                return Some(0x220);
                            }
                        }
                    }
                }
                // Explicit `ADD Xd, Xn, #0x210|#0x220` on a non-stack cursor register.
                if (w & 0xffc0_0000) == 0x9100_0000 {
                    let imm12 = (w >> 10) & 0xfff;
                    let rn = (w >> 5) & 0x1f;
                    if (imm12 == 0x220 || imm12 == 0x210) && rn != 31 && rn != 29 {
                        return Some(imm12 as usize);
                    }
                }
            }
            None
        }
    }
}

/// Splits the tiny `Copy Role ID` builders into the profile role-pill builder (caller outside
/// `roles_page.rs` and `discord-desktop/src/nav/menus.rs`) and the Guild Settings roles-page
/// builder (caller inside `roles_page.rs`).
pub(super) fn classify_role_menus(
    img: &BinaryImage<'_>,
    candidates: &Funcs,
    callers_map: &BTreeMap<u64, Funcs>,
    roles_page_funcs: &Funcs,
    desktop_menus_funcs: &Funcs,
) -> (Option<u64>, Option<u64>) {
    let mut profile = Vec::new();
    let mut settings = Vec::new();
    for &(va, _) in candidates {
        let Some(callers) = callers_map.get(&va) else {
            continue;
        };
        if callers.is_empty() {
            continue;
        }
        if callers.iter().any(|c| roles_page_funcs.contains(c)) {
            settings.push(img.va_to_rva(va));
        } else if !callers.iter().any(|c| desktop_menus_funcs.contains(c)) {
            profile.push(img.va_to_rva(va));
        }
    }
    (only(profile), only(settings))
}

/// Locates the three `crates/search-query/src/query.rs` query serialization helpers:
/// - `core`: in `query.rs` and references `"replied_to_user_id"`
/// - `serialize`: references `"replied_to_user_id"` outside `query.rs`
/// - `params`: in `query.rs` and directly calls `core`
pub(super) fn locate_search_query_serializers(
    img: &BinaryImage<'_>,
    query_rs_funcs: &Funcs,
    replied_funcs: &Funcs,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    let core_fn = only(intersect2(query_rs_funcs, replied_funcs));
    let serialize_fn = only(
        replied_funcs
            .iter()
            .copied()
            .filter(|f| !query_rs_funcs.contains(f)),
    );
    let params_fn = core_fn.and_then(|(core_va, _)| {
        only(query_rs_funcs.iter().copied().filter(|&(s, e)| {
            s != core_va
                && func_decode::func_calls(img, s, e)
                    .into_iter()
                    .any(|(_, tgt)| tgt == core_va)
        }))
    });
    (
        serialize_fn.map(|(va, _)| img.va_to_rva(va)),
        params_fn.map(|(va, _)| img.va_to_rva(va)),
        core_fn.map(|(va, _)| img.va_to_rva(va)),
    )
}

/// Locates `floating/motion.rs` enter & exit transitions without line numbers:
/// `enter` calls `exit` (and references `"appear"`), while `exit` is called by `enter`
/// (and references `"scale"`).
pub(super) fn locate_floating_motion(
    img: &BinaryImage<'_>,
    motion_funcs: &Funcs,
    appear_funcs: &Funcs,
    scale_funcs: &Funcs,
) -> (Option<u64>, Option<u64>) {
    let mut pairs: Vec<(u64, u64)> = Vec::new();
    for &(s, e) in motion_funcs {
        let callees: BTreeSet<u64> = func_decode::func_calls(img, s, e)
            .into_iter()
            .map(|(_, tgt)| tgt)
            .collect();
        for &(other_s, other_e) in motion_funcs {
            if other_s == s || !callees.contains(&other_s) {
                continue;
            }
            if appear_funcs.contains(&(s, e)) && scale_funcs.contains(&(other_s, other_e)) {
                pairs.push((s, other_s));
            }
        }
    }
    match only(pairs) {
        Some((enter_va, exit_va)) => (Some(img.va_to_rva(enter_va)), Some(img.va_to_rva(exit_va))),
        None => (None, None),
    }
}

/// Collects direct callers of every VA in `targets` in a single `.text` pass.
pub(super) fn batch_direct_callers(img: &BinaryImage<'_>, targets: &[u64]) -> BTreeMap<u64, Funcs> {
    let mut out: BTreeMap<u64, Funcs> = BTreeMap::new();
    if targets.is_empty() {
        return out;
    }
    let target_set: HashSet<u64> = targets.iter().copied().collect();
    let mut raw: BTreeMap<u64, Funcs> = BTreeMap::new();
    for (site, tgt) in func_decode::find_callers(img, &target_set) {
        if let Some(r) = img.find_function(site) {
            raw.entry(tgt).or_default().insert((r.start, r.end));
        }
    }
    for (tgt, candidates) in raw {
        let entry = out.entry(tgt).or_default();
        for f in candidates {
            let confirmed = func_decode::decode_func(img, f.0, f.1)
                .iter()
                .any(|s| match s.op {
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
