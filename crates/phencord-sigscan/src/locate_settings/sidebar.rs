//! User Settings sidebar render, entry layout, category heading, separator, and selected-page locators.

use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryImage, CodeRef};

use super::resolve_real_call;

pub(super) struct SidebarSigs {
    pub(super) sidebar_va: Option<u64>,
    pub(super) push_rva: Option<u64>,
    pub(super) entry_grow_one_rva: Option<u64>,
    pub(super) sidebar_entries_rva: Option<u64>,
    pub(super) entry_size: Option<usize>,
    pub(super) row_rva: Option<u64>,
    pub(super) click_vtable_rva: Option<u64>,
    pub(super) click_offset: Option<usize>,
    pub(super) heading_rva: Option<u64>,
    pub(super) experience_desc_rva: Option<u64>,
    pub(super) experience_kind: Option<usize>,
    pub(super) separator_tag: Option<u32>,
    pub(super) selected_rva: Option<u64>,
    pub(super) selected_call_rva: Option<u64>,
}

/// Decodes a sidebar category descriptor `{ kind: u64, key_ptr: u64, key_len: u64, ... }`.
fn category_key<'a>(img: &'a BinaryImage<'_>, va: u64) -> Option<(usize, &'a [u8])> {
    let kind = img.read_u64(va)? as usize;
    if kind > 1 {
        return None;
    }
    let key_ptr = img.read_ptr(va + 8)?;
    let key_len = img.read_u64(va + 16)? as usize;
    if !(4..=64).contains(&key_len) {
        return None;
    }
    let key = img.read_va(key_ptr, key_len)?;
    Some((kind, key))
}

/// Returns `true` if `va` is a compact `RawVec::grow_one(&mut RawVec)` (`<= 0x50` bytes,
/// passes `1`, `8`, and an element size in `0x20..=0x200` to `RawVecInner::grow_one`).
pub(super) fn decode_raw_vec_grow_one_elem_size(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let range = img.find_function(va)?;
    if range.end.saturating_sub(range.start) > 0x60 {
        return None;
    }
    let steps = func_decode::decode_func(img, range.start, range.end);
    let mut saw_one = false;
    let mut saw_eight = false;
    let mut elem_sz = None;
    for s in steps.iter().take(24) {
        let val = match s.op {
            StepOp::MovImm { value, .. } => Some(value),
            StepOp::Store { imm: Some(value), .. } => Some(value),
            _ => None,
        };
        if let Some(v) = val {
            if v == 1 {
                saw_one = true;
            } else if v == 8 {
                saw_eight = true;
            } else if (0x20..=0x200).contains(&v) && v % 8 == 0 && elem_sz.is_none() {
                elem_sz = Some(v as usize);
            }
        }
    }
    (saw_one && saw_eight).then_some(elem_sz).flatten()
}

/// Locates the `[bridge_vtable + 0x120]` sidebar entries renderer (`render_sidebar_entries`)
/// by walking `user-settings-sidebar-landmark` -> sole caller (`[+0x138]`) -> bridge init `- 0x18`.
fn locate_sidebar_entries_consumer(
    img: &BinaryImage<'_>,
    sidebar_landmark_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Option<u64> {
    let landmark_fn = refs.iter().find_map(|r| {
        sidebar_landmark_vas
            .contains(&r.target_va)
            .then(|| img.find_function(r.insn_va).map(|f| f.start))
            .flatten()
    })?;
    let mut targets = HashSet::new();
    targets.insert(landmark_fn);
    let callers = func_decode::find_callers(img, &targets);
    let wrapper_fn = callers
        .iter()
        .find_map(|&(site, _)| img.find_function(site).map(|f| f.start))?;

    let mut wrapper_set = HashSet::new();
    wrapper_set.insert(wrapper_fn);
    let init_refs = crate::locate::find_code_refs(img, &wrapper_set);
    for r in init_refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        let steps = func_decode::decode_func(img, range.start, range.end);
        let Some(idx) = steps.iter().position(|s| s.va == r.insn_va) else {
            continue;
        };
        let StepOp::Addr { reg: wreg, .. } = steps[idx].op else {
            continue;
        };
        let Some((base, off)) = steps[idx + 1..].iter().take(6).find_map(|s| match s.op {
            StepOp::Store {
                reg: Some(sr),
                base,
                offset,
                size: 8,
                ..
            } if sr == wreg => Some((base, offset)),
            _ => None,
        }) else {
            continue;
        };
        let want_off = off - 0x18;
        let win_start = idx.saturating_sub(24);
        let mut reg_target: std::collections::HashMap<u8, u64> = std::collections::HashMap::new();
        for s in &steps[win_start..idx] {
            match s.op {
                StepOp::Addr { reg, target } => {
                    reg_target.insert(reg, target);
                }
                StepOp::Store {
                    reg: Some(sr),
                    base: sb,
                    offset: so,
                    size: 8,
                    ..
                } if sb == base && so == want_off => {
                    if let Some(&cand) = reg_target.get(&sr) {
                        if img.text.contains_va(cand) {
                            return Some(img.va_to_rva(cand));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Locates `sidebar_render`, `push`, `entry_size`, `row`, `click_vtable`, `click_offset`,
/// category `heading`, `Experience` descriptor, `separator` tag, and `selected` mapper.
pub(super) fn locate_sidebar(
    img: &BinaryImage<'_>,
    logout_vas: &HashSet<u64>,
    logout_funcs: &BTreeSet<u64>,
    sidebar_landmark_vas: &HashSet<u64>,
    refs: &[CodeRef],
    page_offset: Option<usize>,
) -> SidebarSigs {
    let mut sidebar_va = None;
    let mut push_va = None;
    let mut row_va = None;
    let mut sidebar_steps: Vec<Step> = Vec::new();

    for &cand_va in logout_funcs {
        let steps = func_decode::decode_func_at(img, cand_va);
        let Some(load_idx) = steps.iter().position(|s| {
            matches!(s.op, StepOp::Addr { target, .. } if logout_vas.contains(&target))
        }) else {
            continue;
        };
        let mut real_calls = steps[load_idx + 1..]
            .iter()
            .filter_map(|s| match s.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            });
        let (Some(r_fn), Some(p_fn)) = (real_calls.next(), real_calls.next()) else {
            continue;
        };
        let push_count = steps
            .iter()
            .filter(|s| matches!(s.op, StepOp::Call { target } if func_decode::through_outlined(img, target) == p_fn))
            .count();
        if push_count >= 3 {
            sidebar_va = Some(cand_va);
            row_va = Some(r_fn);
            push_va = Some(p_fn);
            sidebar_steps = steps;
            break;
        }
    }

    let mut push_rva = None;
    let mut entry_grow_one_rva = None;
    let entry_size = push_va.and_then(|pva| {
        if let Some(gsz) = decode_raw_vec_grow_one_elem_size(img, pva) {
            entry_grow_one_rva = Some(img.va_to_rva(pva));
            return Some(gsz);
        }
        push_rva = Some(img.va_to_rva(pva));
        let steps = func_decode::decode_func_at(img, pva);
        steps.iter().find_map(|s| match s.op {
            StepOp::MovImm { value, .. } if (0x20..=0x200).contains(&value) => Some(value as usize),
            StepOp::Store { imm: Some(value), .. } if (0x20..=0x200).contains(&value) => {
                Some(value as usize)
            }
            _ => None,
        })
    });
    let sidebar_entries_rva = if entry_grow_one_rva.is_some() {
        locate_sidebar_entries_consumer(img, sidebar_landmark_vas, refs)
    } else {
        None
    };

    let (click_vtable_rva, click_offset) = match (row_va, entry_size) {
        (Some(rva), Some(esize)) => {
            let steps = func_decode::decode_func_at(img, rva);
            let found = steps.iter().enumerate().rev().find_map(|(i, s)| {
                let StepOp::Addr { reg, target } = s.op else {
                    return None;
                };
                steps[i + 1..].iter().take(4).find_map(|next| match next.op {
                    StepOp::Store {
                        reg: Some(sr),
                        offset,
                        size: 8,
                        ..
                    } if sr == reg && offset >= 8 && (offset as usize) + 8 <= esize => {
                        Some((img.va_to_rva(target), offset as usize))
                    }
                    _ => None,
                })
            });
            match found {
                Some((v, o)) => (Some(v), Some(o)),
                None => (None, None),
            }
        }
        _ => (None, None),
    };

    // Category descriptor (`USER_SETTINGS_UTILITY_SECTION` -> `heading_rva`, `Experience`, `separator_tag`).
    let mut heading_rva = None;
    let mut experience_desc_rva = None;
    let mut experience_kind = None;
    let mut separator_tag = None;

    if let (Some(p_fn), false) = (push_va, sidebar_steps.is_empty()) {
        if let Some((util_idx, util_va)) = sidebar_steps.iter().enumerate().find_map(|(i, s)| {
            let StepOp::Addr { target, .. } = s.op else {
                return None;
            };
            let (_, key) = category_key(img, target)?;
            (key == b"USER_SETTINGS_UTILITY_SECTION").then_some((i, target))
        }) {
            heading_rva = sidebar_steps[util_idx + 1..]
                .iter()
                .take(8)
                .find_map(|s| match s.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                })
                .map(|v| img.va_to_rva(v));

            // Walk backward up to 512 bytes from `USER_SETTINGS_UTILITY_SECTION` descriptor for `EXPERIENCE`.
            let search_start = util_va.saturating_sub(512);
            let mut probe = search_start;
            while probe < util_va {
                if let Some((kind, key)) = category_key(img, probe) {
                    if key == b"USER_SETTINGS_EXPERIENCE_SECTION" {
                        experience_desc_rva = Some(img.va_to_rva(probe));
                        experience_kind = Some(kind);
                        break;
                    }
                }
                probe += 8;
            }

            // Separator tag: immediate written right before the `push` preceding `USER_SETTINGS_UTILITY_SECTION`.
            // Prefer 4-byte discriminant stores (`mov dword ptr [rdx], 7`) or values `>= 2` so Windows SEH
            // drop-flag writes (`mov al, 1; mov [rbp+...], al`) never mask the enum tag.
            let back_start = util_idx.saturating_sub(64);
            if let Some(push_rel) = sidebar_steps[back_start..util_idx].iter().rposition(|s| {
                matches!(s.op, StepOp::Call { target } if func_decode::through_outlined(img, target) == p_fn)
            }) {
                let push_idx = back_start + push_rel;
                let win = &sidebar_steps[push_idx.saturating_sub(8)..push_idx];
                separator_tag = win
                    .iter()
                    .rev()
                    .find_map(|s| match s.op {
                        StepOp::Store {
                            base,
                            offset: 0,
                            size: 4,
                            imm: Some(value),
                            ..
                        } if !func_decode::is_stack_reg(img.arch, base)
                            && (2..32).contains(&value) =>
                        {
                            Some(value as u32)
                        }
                        _ => None,
                    })
                    .or_else(|| {
                        win.iter().rev().find_map(|s| match s.op {
                            StepOp::MovImm { value, .. } if (2..32).contains(&value) => {
                                Some(value as u32)
                            }
                            StepOp::Store {
                                imm: Some(value), ..
                            } if (2..32).contains(&value) => Some(value as u32),
                            _ => None,
                        })
                    });
            }
        }
    }

    // `selected` mapper & call site inside `sidebar_render`.
    let (selected_rva, selected_call_rva) = match (page_offset, sidebar_steps.is_empty()) {
        (Some(poff), false) => {
            let found = sidebar_steps.iter().enumerate().find_map(|(i, s)| {
                let StepOp::Load {
                    offset,
                    size: 1 | 4,
                    ..
                } = s.op
                else {
                    return None;
                };
                if offset as usize != poff {
                    return None;
                }
                sidebar_steps[i + 1..].iter().take(4).find_map(|next| {
                    if let StepOp::Call { target } = next.op {
                        let resolved = func_decode::through_outlined(img, target);
                        let min_len = match img.arch {
                            Arch::Arm64 => 16,
                            Arch::X64 => 14,
                        };
                        let hookable = img
                            .find_function(resolved)
                            .is_some_and(|r| r.end.saturating_sub(r.start) >= min_len);
                        let sel = hookable.then(|| img.va_to_rva(resolved));
                        Some((sel, img.va_to_rva(next.va)))
                    } else {
                        None
                    }
                })
            });
            match found {
                Some((s, c)) => (s, Some(c)),
                None => (None, None),
            }
        }
        _ => (None, None),
    };

    SidebarSigs {
        sidebar_va,
        push_rva,
        entry_grow_one_rva,
        sidebar_entries_rva,
        entry_size,
        row_rva: row_va.map(|v| img.va_to_rva(v)),
        click_vtable_rva,
        click_offset,
        heading_rva,
        experience_desc_rva,
        experience_kind,
        separator_tag,
        selected_rva,
        selected_call_rva,
    }
}
