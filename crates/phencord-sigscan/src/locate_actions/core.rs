//! Build-independent, line-number-free locators for Discord Phoenix core action entry points.
//!
//! Every locator relies on file-name anchors (never line or column numbers), structural code-shape
//! checks, 16-byte `TypeId` cross-checks, and uniqueness or strict-majority voting.

use std::collections::{BTreeMap, BTreeSet};

use crate::func_decode::{self, arg0_reg, is_stack_reg, StepOp};
use crate::image::BinaryImage;

use super::layouts::derive_platform_state_layout;
use super::layouts_chat::derive_composer_vtable_slots;
use super::shapes::{
    decode_prefix, direct_call_or_tail_targets, has_normal_return, loads_field_offset, only,
    ordered_real_calls, size,
};
use super::shapes_abi::{
    inspect_global_getter, is_account_key_leaf, is_app_borrow_mut, is_entity_map_read_shape,
    is_guard_drop, is_shared_client_leaf, match_finish_shape,
};
use super::{Func, Funcs};

#[derive(Default)]
pub(super) struct AppUpdateLocs {
    pub borrow_mut_rva: Option<u64>,
    pub finish_update_rva: Option<u64>,
    pub guard_drop_rva: Option<u64>,
    pub pending_updates_off: Option<usize>,
    pub handoffs: BTreeSet<u64>,
}

/// Locates `AppCell::borrow_mut`, `App::finish_update`, the borrow-guard drop glue, and
/// `App::pending_updates` offset from any `deep_links.rs` function by code shape alone.
pub(super) fn locate_app_update(img: &BinaryImage<'_>, deep_links_funcs: &Funcs) -> AppUpdateLocs {
    let mut tuples = BTreeSet::new();
    let mut handoffs = BTreeSet::new();
    for &f in deep_links_funcs {
        let calls = ordered_real_calls(img, f);
        let Some((finish_idx, finish_va, pending_off)) =
            calls.iter().enumerate().find_map(|(idx, &callee)| {
                Some((idx, callee, match_finish_shape(img, callee)?))
            })
        else {
            continue;
        };
        let Some(borrow_va) = only(
            calls[..finish_idx]
                .iter()
                .copied()
                .filter(|&c| is_app_borrow_mut(img, c))
                .collect::<BTreeSet<_>>(),
        ) else {
            continue;
        };
        let Some(guard_drop_va) = calls
            .get(finish_idx + 1)
            .copied()
            .filter(|&c| is_guard_drop(img, c))
        else {
            continue;
        };
        tuples.insert((borrow_va, finish_va, guard_drop_va, pending_off));
        handoffs.insert(f.0);
    }
    match only(tuples) {
        Some((b, f, g, off)) => AppUpdateLocs {
            borrow_mut_rva: Some(img.va_to_rva(b)),
            finish_update_rva: Some(img.va_to_rva(f)),
            guard_drop_rva: Some(img.va_to_rva(g)),
            pending_updates_off: Some(off),
            handoffs,
        },
        None => AppUpdateLocs::default(),
    }
}

/// Locates `EntityMap::read` across all functions referencing `app/entity_map.rs` by code shape.
pub(super) fn locate_entity_map_read(
    img: &BinaryImage<'_>,
    entity_map_funcs: &Funcs,
) -> Option<u64> {
    let hits: BTreeSet<u64> = entity_map_funcs
        .iter()
        .copied()
        .filter(|&f| is_entity_map_read_shape(img, f))
        .map(|(s, _)| s)
        .collect();
    only(hits)
}

pub(super) struct DeepLinkProbe {
    pub deep_link_va: Option<u64>,
    pub shared_client_rva: Option<u64>,
    pub account_key_rva: Option<u64>,
    pub try_global_plat: Option<(u64, [u8; 16], usize)>,
    pub plat_ptr_off: Option<usize>,
    pub plat_len_off: Option<usize>,
    pub plat_entry_stride: Option<usize>,
    pub fallback_accounts_type_id: Option<([u8; 16], usize)>,
}

/// Locates `handle_deep_link`, `shared_client`, `account_key`, and inspects `deep_link`'s
/// window-lookup helper for `try_global::<PlatformState>`, `PlatformState` slice/stride layout,
/// and the fallback `try_global::<Accounts>` TypeId.
pub(super) fn locate_deep_link_and_shared(
    img: &BinaryImage<'_>,
    nothing_funcs: &Funcs,
    callers_of_nothing: &Funcs,
) -> DeepLinkProbe {
    let Some(nothing) = only(nothing_funcs.iter().copied()) else {
        return DeepLinkProbe {
            deep_link_va: None,
            shared_client_rva: None,
            account_key_rva: None,
            try_global_plat: None,
            plat_ptr_off: None,
            plat_len_off: None,
            plat_entry_stride: None,
            fallback_accounts_type_id: None,
        };
    };
    let dl_candidates: Vec<Func> = callers_of_nothing
        .iter()
        .copied()
        .filter(|&f| size(f) >= 0x40 && has_normal_return(img, f))
        .collect();
    let arg0 = arg0_reg(img);
    let mut shared_client = BTreeSet::new();
    let mut account_key = BTreeSet::new();
    for target in direct_call_or_tail_targets(img, nothing) {
        let steps = decode_prefix(img, target, 24);
        if is_shared_client_leaf(&steps, arg0) {
            shared_client.insert(target);
        }
        if is_account_key_leaf(&steps, arg0) {
            account_key.insert(target);
        }
    }

    let mut deep_link: Option<Func> = (dl_candidates.len() == 1).then(|| dl_candidates[0]);
    let mut try_global_plat = None;
    let mut plat_ptr_off = None;
    let mut plat_len_off = None;
    let mut plat_entry_stride = None;
    let mut fallback_accounts_type_id = None;

    let mut helper_matches = Vec::new();
    for &dl in &dl_candidates {
        for &callee in ordered_real_calls(img, dl).iter().take(3) {
            let Some(r) = img.find_function(callee) else {
                continue;
            };
            let helper = (r.start, r.end);
            if !(0x50..=0x200).contains(&size(helper)) || !has_normal_return(img, helper) {
                continue;
            }
            let h_calls = ordered_real_calls(img, helper);
            let try_plats: BTreeSet<(u64, [u8; 16], usize)> = h_calls
                .iter()
                .copied()
                .filter_map(|c| {
                    let (tid, goff, is_try) = inspect_global_getter(img, c)?;
                    is_try.then_some((c, tid, goff))
                })
                .collect();
            if let Some((plat_va, tid, goff)) = only(try_plats) {
                let (p_off, l_off, stride) = derive_platform_state_layout(img, helper, plat_va);
                if p_off.is_some() && l_off.is_some() && stride.is_some() {
                    let fb = find_fallback_accounts_type_id(img, &h_calls, plat_va, tid);
                    helper_matches.push((dl, (plat_va, tid, goff), p_off, l_off, stride, fb));
                    break;
                }
            }
        }
    }
    if let Some((dl, plat, p_off, l_off, stride, fb)) = only(helper_matches) {
        deep_link = Some(dl);
        try_global_plat = Some(plat);
        plat_ptr_off = p_off;
        plat_len_off = l_off;
        plat_entry_stride = stride;
        fallback_accounts_type_id = fb;
    }

    DeepLinkProbe {
        deep_link_va: deep_link.map(|(s, _)| s),
        shared_client_rva: only(shared_client).map(|va| img.va_to_rva(va)),
        account_key_rva: only(account_key).map(|va| img.va_to_rva(va)),
        try_global_plat,
        plat_ptr_off,
        plat_len_off,
        plat_entry_stride,
        fallback_accounts_type_id,
    }
}

fn find_fallback_accounts_type_id(
    img: &BinaryImage<'_>,
    helper_calls: &[u64],
    plat_va: u64,
    plat_tid: [u8; 16],
) -> Option<([u8; 16], usize)> {
    let mut hits = BTreeSet::new();
    for &c in helper_calls {
        if c == plat_va {
            continue;
        }
        let Some(r) = img.find_function(c) else {
            continue;
        };
        let f = (r.start, r.end);
        if !(0x28..=0x90).contains(&size(f)) {
            continue;
        }
        for sub in ordered_real_calls(img, f) {
            if let Some((tid, goff, true)) = inspect_global_getter(img, sub) {
                if tid != plat_tid {
                    hits.insert((tid, goff));
                }
            }
        }
    }
    only(hits)
}

/// Locates `App::try_global::<Accounts>` (checked by `try_global` shape + 16-byte `TypeId`)
/// and `first_account` inside the `DISCORD_DESKTOP_STRICT_SCOPES` function (`bridge.rs`).
pub(super) fn locate_accounts(
    img: &BinaryImage<'_>,
    bridge_funcs: &Funcs,
    fallback_accounts_tid: Option<([u8; 16], usize)>,
    plat_tid: Option<([u8; 16], usize)>,
) -> (Option<u64>, Option<u64>) {
    let Some(bridge) = only(bridge_funcs.iter().copied()) else {
        return (None, None);
    };
    let calls = ordered_real_calls(img, bridge);
    let try_global_hits: BTreeSet<u64> = calls
        .iter()
        .copied()
        .filter(|&va| {
            let Some((tid, goff, is_try)) = inspect_global_getter(img, va) else {
                return false;
            };
            if !is_try {
                return false;
            }
            if let Some((exp_tid, exp_goff)) = fallback_accounts_tid {
                if tid != exp_tid || goff != exp_goff {
                    return false;
                }
            }
            if let Some((p_tid, p_goff)) = plat_tid {
                if tid == p_tid || goff != p_goff {
                    return false;
                }
            }
            true
        })
        .collect();
    let try_global = only(try_global_hits);

    let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
    for &c in &calls {
        *counts.entry(c).or_insert(0) += 1;
    }
    let first_account = only(counts.into_iter().filter_map(|(va, n)| {
        if n != 2 {
            return None;
        }
        let range = img.find_function(va)?;
        let f = (range.start, range.end);
        ((0x28..=0x180).contains(&size(f))
            && has_normal_return(img, f)
            && loads_field_offset(img, f.0, f.1, 0x40, 8))
        .then_some(va)
    }));
    (
        try_global.map(|va| img.va_to_rva(va)),
        first_account.map(|va| img.va_to_rva(va)),
    )
}

#[derive(Default)]
pub(super) struct ComposerLocs {
    pub platform_state_rva: Option<u64>,
    pub window_workspace_rva: Option<u64>,
    pub window_workspace_takes_window_id: bool,
    pub entry_window_off: Option<usize>,
    pub composer_mention_rva: Option<u64>,
    pub workspace_panes_off: Option<usize>,
    pub panes_host_list_slot: Option<usize>,
    pub chat_pane_channel_slot: Option<usize>,
    pub chat_pane_in_window_slot: Option<usize>,
    pub chat_pane_insert_slot: Option<usize>,
}

/// Locates `try_global::<PlatformState>` (TypeId-verified against `window_workspaces.rs`),
/// `window_workspace`, `entry_window_off`, `composer_mention`, `workspace_panes_off`, and the
/// four vtable slots used by `composer_mention`.
pub(super) fn locate_composer(
    img: &BinaryImage<'_>,
    win_ws_funcs: &Funcs,
    overlay_callers: &Funcs,
    try_global_plat: Option<(u64, [u8; 16], usize)>,
) -> ComposerLocs {
    let mut ws_tuples = BTreeSet::new();
    for &win_ws in win_ws_funcs {
        let calls = ordered_real_calls(img, win_ws);
        let plat_getters: BTreeSet<(u64, [u8; 16], usize, bool)> = calls
            .iter()
            .copied()
            .filter_map(|va| {
                let (tid, goff, is_try) = inspect_global_getter(img, va)?;
                Some((va, tid, goff, is_try))
            })
            .collect();
        let Some((ws_plat_va, ws_tid, ws_goff, ws_is_try)) = only(plat_getters) else {
            continue;
        };
        let mut ws_hits = BTreeSet::new();
        for target in direct_call_or_tail_targets(img, win_ws) {
            if let Some(off) = match_window_workspace_leaf(img, target) {
                ws_hits.insert((target, off, false));
            }
        }
        if ws_hits.is_empty() {
            if let Some((ws_va, off)) = match_window_workspace_by_id(img, win_ws) {
                ws_hits.insert((ws_va, off, true));
            }
        }
        if let Some((ws_va, off, by_id)) = only(ws_hits) {
            ws_tuples.insert((ws_plat_va, ws_tid, ws_goff, ws_is_try, ws_va, off, by_id));
        }
    }
    let (platform_state, window_workspace, entry_window_off, takes_win_id) = match only(ws_tuples) {
        Some((ws_plat_va, ws_tid, ws_goff, ws_is_try, ws_va, off, by_id)) => {
            let verified_try_plat = match try_global_plat {
                Some((try_va, try_tid, try_goff)) if try_tid == ws_tid && try_goff == ws_goff => {
                    Some(try_va)
                }
                None if ws_is_try => Some(ws_plat_va),
                _ => None,
            };
            (verified_try_plat, Some(ws_va), Some(off), by_id)
        }
        None => (None, None, None, false),
    };

    let mut mention_hits = BTreeSet::new();
    for &cand in overlay_callers {
        if size(cand) < 0x100 || !has_normal_return(img, cand) {
            continue;
        }
        let Some(panes_off) = decode_workspace_panes_off(img, cand) else {
            continue;
        };
        let (host_slot, ch_slot, iw_slot, ins_slot) =
            derive_composer_vtable_slots(img, cand, panes_off);
        if host_slot.is_some() {
            mention_hits.insert((cand, panes_off, host_slot, ch_slot, iw_slot, ins_slot));
        }
    }
    let (mention_va, panes_off, host_slot, ch_slot, iw_slot, ins_slot) = match only(mention_hits) {
        Some((m, po, hs, cs, iw, ins)) => (Some(m.0), Some(po), hs, cs, iw, ins),
        None => (None, None, None, None, None, None),
    };

    ComposerLocs {
        platform_state_rva: platform_state.map(|va| img.va_to_rva(va)),
        window_workspace_rva: window_workspace.map(|va| img.va_to_rva(va)),
        window_workspace_takes_window_id: takes_win_id,
        entry_window_off,
        composer_mention_rva: mention_va.map(|va| img.va_to_rva(va)),
        workspace_panes_off: panes_off,
        panes_host_list_slot: host_slot,
        chat_pane_channel_slot: ch_slot,
        chat_pane_in_window_slot: iw_slot,
        chat_pane_insert_slot: ins_slot,
    }
}

fn match_window_workspace_by_id(img: &BinaryImage<'_>, win_ws: Func) -> Option<(u64, usize)> {
    let steps = func_decode::decode_func(img, win_ws.0, win_ws.1);
    for (i, s) in steps.iter().enumerate() {
        let off = match img.arch {
            crate::image::Arch::Arm64 => {
                // `ldp wA, wB, [xN, #imm7*4]` (`0x2940_0000`, 32-bit unsigned-offset pair load).
                let Some(w) = img.read_u32(s.va) else {
                    continue;
                };
                if (w & 0xffc0_0000) != 0x2940_0000 {
                    continue;
                }
                let rn = ((w >> 5) & 0x1f) as u8;
                let imm7 = ((w >> 15) & 0x7f) as i32;
                let byte_off = if imm7 >= 64 { (imm7 - 128) * 4 } else { imm7 * 4 };
                if is_stack_reg(crate::image::Arch::Arm64, rn)
                    || !(0x80..=0x200).contains(&byte_off)
                {
                    continue;
                }
                byte_off as usize
            }
            crate::image::Arch::X64 => {
                let StepOp::Load { base, offset, size: 4, .. } = s.op else {
                    continue;
                };
                if is_stack_reg(crate::image::Arch::X64, base)
                    || !(0x80..=0x200).contains(&offset)
                    || offset % 4 != 0
                {
                    continue;
                }
                let has_hi = steps[i + 1..steps.len().min(i + 4)].iter().any(|n| {
                    matches!(n.op, StepOp::Load { base: b2, offset: o2, size: 4, .. }
                        if b2 == base && o2 == offset + 4)
                });
                if !has_hi {
                    continue;
                }
                offset as usize
            }
        };
        if let Some(target) = steps[i + 1..steps.len().min(i + 8)].iter().find_map(|n| {
            let StepOp::Call { target } = n.op else {
                return None;
            };
            let dst = func_decode::through_outlined(img, target);
            let r = img.find_function(dst)?;
            (0x80..=0x180).contains(&size((r.start, r.end))).then_some(dst)
        }) {
            return Some((target, off));
        }
    }
    None
}

fn match_window_workspace_leaf(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let steps = decode_prefix(img, va, 24);
    if !steps.iter().take(6).any(|s| matches!(s.op, StepOp::Jump { .. })) {
        return None;
    }
    let end = va.saturating_add(24).min(img.text.end_va());
    (0x80..=0x200)
        .step_by(4)
        .find(|&off| loads_field_offset(img, va, end, off, 4))
        .map(|off| off as usize)
}

fn decode_workspace_panes_off(img: &BinaryImage<'_>, f: Func) -> Option<usize> {
    let loads: Vec<i64> = func_decode::decode_func(img, f.0, f.1)
        .iter()
        .filter_map(|s| match s.op {
            StepOp::Load { base, offset, size: 8, .. }
                if !is_stack_reg(img.arch, base) && (0x800..=0x2000).contains(&offset) =>
            {
                Some(offset)
            }
            _ => None,
        })
        .collect();
    loads.windows(2).find_map(|w| (w[1] == w[0] + 8).then_some(w[0] as usize))
}
