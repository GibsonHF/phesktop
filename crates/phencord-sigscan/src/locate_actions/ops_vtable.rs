//! Poll-vtable async menu op locators (`mark_channel_read`, `mark_guilds_read`) for `locate_actions::ops`.

use std::collections::{BTreeSet, HashSet};
use std::ops::RangeInclusive;

use crate::func_decode::{self, StepOp};
use crate::image::BinaryImage;
use crate::locate::find_code_refs;

use super::rest::{follow_stubs, resolved_calls};
use super::shapes::{has_normal_return, only, size};
use super::{Func, Funcs};

/// Locates an async menu op's `(spawn_rva, detach_rva, fut_size)` without line numbers:
/// scans click handlers in `menu_funcs` that load two distinct `menu_locs` slots in sequence,
/// extracts the `(spawn_va, detach_va)` calls following each slot, verifies that `spawn_va` (or
/// its bridge helper) constructs a `dyn Future` vtable whose `+0x18` poll slot equals `poll_va`,
/// and reads the exact future size from `vtable + 0x08`. Falls back to direct vtable scanning
/// when the click handler lives outside `menu_locs` (e.g. `2.0.101686` `guild-rail-view`).
pub(super) fn locate_op_via_poll_vtable(
    img: &BinaryImage<'_>,
    menu_funcs: &Funcs,
    menu_locs: &HashSet<u64>,
    poll_va: Option<u64>,
    fut_size_range: RangeInclusive<usize>,
) -> (Option<u64>, Option<u64>, Option<usize>) {
    let Some(poll_va) = poll_va else {
        return (None, None, None);
    };
    let mut matches = BTreeSet::new();
    for &f in menu_funcs {
        if !(0x60..=0x240).contains(&size(f)) || !has_normal_return(img, f) {
            continue;
        }
        let Some((spawn_va, detach_va)) = extract_spawn_and_detach(img, f, menu_locs) else {
            continue;
        };
        let Some(fut_size) = vtable_fut_size_for_poll(img, spawn_va, poll_va, &fut_size_range)
        else {
            continue;
        };
        matches.insert((spawn_va, detach_va, fut_size));
    }
    match only(matches) {
        Some((s, d, sz)) => (Some(img.va_to_rva(s)), Some(img.va_to_rva(d)), Some(sz)),
        None => locate_op_via_poll_vtable_direct(img, poll_va, &fut_size_range),
    }
}

fn locate_op_via_poll_vtable_direct(
    img: &BinaryImage<'_>,
    poll_va: u64,
    range: &RangeInclusive<usize>,
) -> (Option<u64>, Option<u64>, Option<usize>) {
    let mut candidates = BTreeSet::new();
    for sec in &img.data {
        let pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = sec.bytes;
        let mut off = pad;
        while off + 0x20 <= bytes.len() {
            let raw_poll = u64::from_le_bytes(bytes[off + 0x18..off + 0x20].try_into().unwrap());
            if img.decode_pointer(raw_poll) == Some(poll_va) {
                candidates.insert(sec.va + off as u64);
            }
            off += 8;
        }
    }
    candidates.extend(
        img.relocs
            .iter()
            .filter(|r| r.target_va == poll_va)
            .filter_map(|r| r.va.checked_sub(0x18)),
    );
    let mut vts = BTreeSet::new();
    for vt_va in candidates {
        if let (Some(drop_va), Some(sz), Some(align)) = (
            img.read_ptr(vt_va),
            img.read_u64(vt_va + 8),
            img.read_u64(vt_va + 16),
        ) {
            if let Ok(sz) = usize::try_from(sz) {
                if img.text.contains_va(drop_va)
                    && align.is_power_of_two()
                    && align <= 64
                    && range.contains(&sz)
                    && sz.is_multiple_of(8)
                {
                    vts.insert((vt_va, sz));
                }
            }
        }
    }
    let Some((vt_va, fut_size)) = only(vts) else {
        return (None, None, None);
    };
    let holder_va = only(
        find_code_refs(img, &HashSet::from([vt_va]))
            .into_iter()
            .filter_map(|r| img.find_function(r.insn_va))
            .map(|f| f.start)
            .collect::<BTreeSet<_>>(),
    );
    let Some(holder_va) = holder_va else {
        return (None, None, None);
    };
    // If `vt_va` is embedded inside a compact `Box::new(fut)` helper (`< 0xe0` B, e.g. `2.0.101686`
    // `mark_guilds_read`), step up one caller to reach the actual `spawn(out, k0, k1, app, fut, loc)`.
    let holder_is_box = img
        .find_function(holder_va)
        .is_some_and(|r| size((r.start, r.end)) < 0xe0);
    let spawn_va = if holder_is_box {
        let Some(sp) = only(
            func_decode::find_callers(img, &HashSet::from([holder_va]))
                .into_iter()
                .filter_map(|(site, _)| img.find_function(site))
                .map(|f| f.start)
                .collect::<BTreeSet<_>>(),
        ) else {
            return (None, None, None);
        };
        sp
    } else {
        holder_va
    };
    let caller = only(
        func_decode::find_callers(img, &HashSet::from([spawn_va]))
            .into_iter()
            .filter_map(|(site, _)| img.find_function(site))
            .map(|f| (f.start, f.end))
            .collect::<BTreeSet<_>>(),
    );
    let Some(caller) = caller else {
        return (None, None, None);
    };
    let calls = resolved_calls(img, caller);
    let detach_va = calls
        .iter()
        .position(|&c| c == spawn_va)
        .and_then(|pos| {
            calls[pos + 1..].iter().copied().find(|&c| {
                c != spawn_va
                    && img
                        .find_function(c)
                        .is_some_and(|r| size((r.start, r.end)) >= 0x40)
            })
        });
    match detach_va {
        Some(d) => (Some(img.va_to_rva(spawn_va)), Some(img.va_to_rva(d)), Some(fut_size)),
        None => (None, None, None),
    }
}

fn extract_spawn_and_detach(
    img: &BinaryImage<'_>,
    f: Func,
    menu_locs: &HashSet<u64>,
) -> Option<(u64, u64)> {
    let steps = func_decode::decode_func(img, f.0, f.1);
    let mut loc_positions: Vec<(usize, u64)> = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        if let StepOp::Addr { target, .. } = s.op {
            if menu_locs.contains(&target) && !loc_positions.iter().any(|&(_, t)| t == target) {
                loc_positions.push((i, target));
                if loc_positions.len() == 2 {
                    break;
                }
            }
        }
    }
    if loc_positions.len() < 2 {
        return None;
    }
    let first_call = first_real_call_in(&steps[loc_positions[0].0 + 1..loc_positions[1].0], img)?;
    let second_call = first_real_call_in(&steps[loc_positions[1].0 + 1..], img)?;
    (first_call != second_call).then_some((first_call, second_call))
}

fn first_real_call_in(steps: &[func_decode::Step], img: &BinaryImage<'_>) -> Option<u64> {
    for s in steps {
        if let StepOp::Call { target } = s.op {
            let dst = follow_stubs(img, target);
            if img.text.contains_va(dst) {
                if let Some(r) = img.find_function(dst) {
                    if size((r.start, r.end)) >= 0x40 {
                        return Some(dst);
                    }
                }
            }
        }
    }
    None
}

fn vtable_fut_size_for_poll(
    img: &BinaryImage<'_>,
    spawn_va: u64,
    poll_va: u64,
    range: &RangeInclusive<usize>,
) -> Option<usize> {
    let r = img.find_function(spawn_va)?;
    let spawn_f = (r.start, r.end);
    let mut to_check = vec![spawn_f];
    for c in resolved_calls(img, spawn_f) {
        if let Some(cr) = img.find_function(c) {
            let cf = (cr.start, cr.end);
            if size(cf) <= 0x200 {
                to_check.push(cf);
            }
        }
    }
    let mut sizes = BTreeSet::new();
    for f in to_check {
        for s in func_decode::decode_func(img, f.0, f.1) {
            let StepOp::Addr { target, .. } = s.op else {
                continue;
            };
            if img.read_ptr(target.wrapping_add(0x18)) != Some(poll_va) {
                continue;
            }
            let Some(drop_va) = img.read_ptr(target) else {
                continue;
            };
            let (Some(sz), Some(align)) = (
                img.read_u64(target.wrapping_add(8)),
                img.read_u64(target.wrapping_add(16)),
            ) else {
                continue;
            };
            let Ok(sz) = usize::try_from(sz) else {
                continue;
            };
            if img.text.contains_va(drop_va)
                && align.is_power_of_two()
                && align <= 64
                && range.contains(&sz)
                && sz.is_multiple_of(8)
            {
                sizes.insert(sz);
            }
        }
    }
    only(sizes)
}
