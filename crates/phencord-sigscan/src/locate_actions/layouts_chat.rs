//! Code-derived `ChatPanesHost` and `ChatPane` vtable slot locators.

use std::collections::BTreeSet;

use crate::func_decode::{self, is_stack_reg, StepOp};
use crate::image::{Arch, BinaryImage};

use super::shapes::{
    decode_prefix, direct_call_or_tail_targets, has_normal_return, loads_field_offset, only,
    ordered_real_calls, size,
};
use super::shapes_abi::extract_rc_dyn_slot;
use super::Func;

/// Derives `panes_host_list_slot` (`+0x38`), `chat_pane_channel_slot` (`+0x40`),
/// `chat_pane_in_window_slot` (`+0x88`), and `chat_pane_insert_slot` (`+0xC8`) from `composer_mention`.
pub(super) fn derive_composer_vtable_slots(
    img: &BinaryImage<'_>,
    mention: Func,
    panes_off: usize,
) -> (Option<usize>, Option<usize>, Option<usize>, Option<usize>) {
    let steps = func_decode::decode_func(img, mention.0, mention.1);
    let host_list_slot = steps.iter().enumerate().find_map(|(i, s)| {
        if matches!(
            s.op,
            StepOp::Load { base, offset, size: 8, .. }
                if !is_stack_reg(img.arch, base) && offset == (panes_off + 8) as i64
        ) {
            steps[i + 1..steps.len().min(i + 10)].iter().find_map(|next| match next.op {
                StepOp::Load { base, offset, size: 8, .. }
                    if !is_stack_reg(img.arch, base)
                        && (0x18..=0x80).contains(&offset)
                        && offset % 8 == 0 =>
                {
                    Some(offset as usize)
                }
                _ => None,
            })
        } else {
            None
        }
    });

    let mut direct_pane_slots = Vec::new();
    let mut nested_channel_slots = BTreeSet::new();
    for target in direct_call_or_tail_targets(img, mention) {
        if let Some(slot) = extract_rc_dyn_slot(img, target) {
            if !direct_pane_slots.contains(&slot) {
                direct_pane_slots.push(slot);
            }
        } else if let Some(r) = img.find_function(target) {
            if (0x20..=0x200).contains(&size((r.start, r.end))) {
                for sub in direct_call_or_tail_targets(img, (r.start, r.end)) {
                    if let Some(slot) = extract_rc_dyn_slot(img, sub) {
                        nested_channel_slots.insert(slot);
                    }
                }
                if nested_channel_slots.is_empty() {
                    for slot in extract_inline_rc_dyn_slots(img, (r.start, r.end)) {
                        if Some(slot) != host_list_slot {
                            nested_channel_slots.insert(slot);
                        }
                    }
                }
            }
        }
    }
    if direct_pane_slots.is_empty() {
        for slot in extract_inline_rc_dyn_slots(img, mention) {
            if Some(slot) != host_list_slot && !direct_pane_slots.contains(&slot) {
                direct_pane_slots.push(slot);
            }
        }
    }
    let channel_slot = only(nested_channel_slots);
    let (in_window_slot, insert_slot) = match direct_pane_slots.as_slice() {
        [a, b] if a < b => (Some(*a), Some(*b)),
        _ => (None, None),
    };
    (host_list_slot, channel_slot, in_window_slot, insert_slot)
}

/// Extracts `Rc<dyn T>` vtable method slots inlined directly into `f`: `ldr align, [vt + 0x10]`
/// followed within 6 instructions by `ldr fn, [vt + slot]` (`slot` in `0x18..=0x200`, aligned to 8).
fn extract_inline_rc_dyn_slots(img: &BinaryImage<'_>, f: Func) -> Vec<usize> {
    let steps = func_decode::decode_func(img, f.0, f.1);
    let mut out = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        let StepOp::Load {
            base: vt_reg,
            offset: 0x10,
            size: 8,
            ..
        } = s.op
        else {
            continue;
        };
        if is_stack_reg(img.arch, vt_reg) {
            continue;
        }
        // Reject ordinary struct-field loads where the same base register is also loaded at
        // offset `0` or `8` right next to `+0x10` (inline `Rc<dyn>` only loads `align` at `+0x10`
        // and the trait method slot at `+0x18..+0x200` from the vtable pointer).
        let mut looks_like_struct_fields = false;
        let lo = i.saturating_sub(2);
        for near in steps[lo..i].iter().rev() {
            if let StepOp::Load { reg, base, offset, size: 8 } = near.op {
                if reg == vt_reg {
                    break;
                }
                if base == vt_reg && (offset == 0 || offset == 8) {
                    looks_like_struct_fields = true;
                    break;
                }
            }
        }
        let hi = (i + 5).min(steps.len());
        for near in &steps[i + 1..hi] {
            if let StepOp::Load { reg, base, offset, size: 8 } = near.op {
                if base == vt_reg && (offset == 0 || offset == 8) {
                    looks_like_struct_fields = true;
                    break;
                }
                if reg == vt_reg {
                    break;
                }
            }
        }
        if looks_like_struct_fields {
            continue;
        }
        if let Some(slot) = steps[i + 1..steps.len().min(i + 10)].iter().find_map(|next| {
            match next.op {
                StepOp::Load {
                    base,
                    offset,
                    size: 8,
                    ..
                } if base == vt_reg && (0x18..=0x200).contains(&offset) && offset % 8 == 0 => {
                    Some(offset as usize)
                }
                _ => None,
            }
        }) {
            if !out.contains(&slot) {
                out.push(slot);
            }
        }
    }
    out
}

/// Derives `chat_pane_get_text_slot` (`+0x118`) and `chat_pane_replace_slot` (`+0x120`) directly
/// from the `ChatPane` trait vtable in `.rdata` / `__DATA_CONST`, matched using the already
/// derived `channel`, `in_window`, and `insert` slots plus `EntityMap::read`.
pub(super) fn derive_chat_pane_text_slots(
    img: &BinaryImage<'_>,
    entity_map_read_va: Option<u64>,
    channel_slot: Option<usize>,
    in_window_slot: Option<usize>,
    insert_slot: Option<usize>,
) -> (Option<usize>, Option<usize>) {
    let (Some(ch_slot), Some(iw_slot), Some(ins_slot)) = (channel_slot, in_window_slot, insert_slot)
    else {
        return (None, None);
    };
    let mut valid_vts = BTreeSet::new();
    for sec in &img.data {
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = &sec.bytes;
        let mut off = align_pad;
        while off + 24 <= bytes.len() {
            let sz = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap_or([0; 8]));
            if (0x18..=0x40).contains(&sz) && sz.is_multiple_of(8) {
                let align =
                    u64::from_le_bytes(bytes[off + 16..off + 24].try_into().unwrap_or([0; 8]));
                if align == 8 {
                    let vt_va = sec.va + off as u64;
                    if is_chat_pane_vtable(img, vt_va, ch_slot, iw_slot, ins_slot, entity_map_read_va)
                    {
                        valid_vts.insert(vt_va);
                    }
                }
            }
            off += 8;
        }
    }
    let mut complete_pairs = BTreeSet::new();
    for &vt_va in &valid_vts {
        if let (Some(gt), Some(rep)) = extract_chat_pane_text_slots(img, vt_va, entity_map_read_va)
        {
            complete_pairs.insert((gt, rep));
        }
    }
    if let Some((gt, rep)) = only(complete_pairs) {
        return (Some(gt), Some(rep));
    }
    let Some(vt_va) = only(valid_vts) else {
        return (None, None);
    };
    extract_chat_pane_text_slots(img, vt_va, entity_map_read_va)
}

fn extract_chat_pane_text_slots(
    img: &BinaryImage<'_>,
    vt_va: u64,
    entity_map_read_va: Option<u64>,
) -> (Option<usize>, Option<usize>) {
    let mut get_text_hits = BTreeSet::new();
    let mut replace_hits = BTreeSet::new();
    for slot in (0x18usize..=0x180).step_by(8) {
        if img.read_u64(vt_va + slot as u64).is_none() {
            break;
        }
        let Some(fn_va) = img.read_ptr(vt_va + slot as u64) else {
            continue;
        };
        let Some(r) = img.find_function(fn_va) else {
            continue;
        };
        let f = (r.start, r.end);
        if is_chat_pane_get_text_fn(img, f, entity_map_read_va) {
            get_text_hits.insert(slot);
        }
        if is_chat_pane_replace_fn(img, f) {
            replace_hits.insert(slot);
        }
    }
    let mut get_text = only(get_text_hits.iter().copied());
    let replace = only(replace_hits).or_else(|| {
        let gt = get_text?;
        let next = gt + 8;
        let fn_va = img.read_ptr(vt_va + next as u64)?;
        let r = img.find_function(fn_va)?;
        is_chat_pane_replace_fn(img, (r.start, r.end)).then_some(next)
    });
    if get_text.is_none() {
        if let Some(rep) = replace {
            let prev = rep.saturating_sub(8);
            if get_text_hits.contains(&prev) {
                get_text = Some(prev);
            }
        }
    }
    (get_text, replace)
}

fn is_chat_pane_vtable(
    img: &BinaryImage<'_>,
    vt: u64,
    ch_slot: usize,
    iw_slot: usize,
    ins_slot: usize,
    entity_map_read_va: Option<u64>,
) -> bool {
    let fn_range = |slot: usize| -> Option<Func> {
        let va = img.read_ptr(vt + slot as u64)?;
        let r = img.find_function(va)?;
        (r.start == va).then_some((r.start, r.end))
    };
    if img.read_ptr(vt).is_none_or(|va| !img.text.contains_va(va)) {
        return false;
    }
    let Some(ch_f) = fn_range(ch_slot) else { return false };
    let Some(iw_f) = fn_range(iw_slot) else { return false };
    let Some(ins_f) = fn_range(ins_slot) else { return false };
    if ch_f == iw_f || iw_f == ins_f || ch_f == ins_f {
        return false;
    }
    if size(ch_f) > 0x100 || size(iw_f) > 0x100 || !(0x40..=0x180).contains(&size(ins_f)) {
        return false;
    }
    let reaches_em = |f: Func, em: u64| {
        ordered_real_calls(img, f).contains(&em)
            || direct_call_or_tail_targets(img, f).into_iter().any(|t| {
                img.find_function(t)
                    .is_some_and(|r| ordered_real_calls(img, (r.start, r.end)).contains(&em))
            })
    };
    entity_map_read_va.is_none_or(|em| {
        reaches_em(ch_f, em) && (size(ch_f) <= 0x48 || reaches_em(iw_f, em))
    })
}

fn is_chat_pane_get_text_fn(
    img: &BinaryImage<'_>,
    f: Func,
    entity_map_read_va: Option<u64>,
) -> bool {
    if (0x18..=0x48).contains(&size(f)) {
        let targets = direct_call_or_tail_targets(img, f);
        if targets.len() < 2 {
            return false;
        }
        let last = *targets.last().unwrap_or(&0);
        let reads_entity = entity_map_read_va.is_none_or(|em| {
            targets.iter().any(|&t| {
                t != last
                    && img
                        .find_function(t)
                        .is_some_and(|r| ordered_real_calls(img, (r.start, r.end)).contains(&em))
            })
        });
        let last_loads_rich_text = img.find_function(last).is_some_and(|r| {
            (0x18..=0x60).contains(&size((r.start, r.end)))
                && loads_field_offset(img, r.start, r.end, 0x38, 8)
                && (img.arch == Arch::Arm64 || loads_field_offset(img, r.start, r.end, 0x40, 8))
        });
        return reads_entity && last_loads_rich_text;
    }
    // `2.0.101686`: `ChatPane::get_text` inlines the `EntityMap::read` wrapper (`0x60..=0x120`
    // bytes), calling `EntityMap::read` directly followed by a `>= 0x60`-byte rich-text reader.
    let Some(em) = entity_map_read_va else {
        return false;
    };
    if !(0x60..=0x120).contains(&size(f)) {
        return false;
    }
    let calls = ordered_real_calls(img, f);
    let Some(em_pos) = calls.iter().position(|&c| c == em) else {
        return false;
    };
    calls[em_pos + 1..].iter().any(|&c| {
        c != em
            && img
                .find_function(c)
                .is_some_and(|r| (0x60..=0x240).contains(&size((r.start, r.end))))
    })
}

fn is_chat_pane_replace_fn(img: &BinaryImage<'_>, f: Func) -> bool {
    if !(0x50..=0x120).contains(&size(f)) || !has_normal_return(img, f) {
        return false;
    }
    if loads_field_offset(img, f.0, f.1, 0x10, 8) {
        return true;
    }
    if img.arch == Arch::Arm64 {
        for s in func_decode::decode_func(img, f.0, f.1).into_iter().take(12) {
            if let StepOp::Call { target } = s.op {
                let sub = decode_prefix(img, target, 24);
                if sub.iter().any(|st| {
                    matches!(st.op, StepOp::Load { base: 1, offset: 0x10, size: 8, .. })
                }) {
                    return true;
                }
            }
        }
    }
    false
}
