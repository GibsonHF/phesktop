//! Notice (`toast`, `confirm`), clipboard (`new_string`, `write_to_clipboard`, `detach`),
//! and `open_url` line-free locators.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::image::BinaryImage;
use crate::locate::find_code_refs;

use super::shapes::{has_normal_return, majority_winner, only, ordered_real_calls, size};
use super::shapes_abi::{
    is_new_string_shape, is_platform_slot_thunk_in, is_task_detach_shape, is_toast_shape,
};
use super::{Func, Funcs};

/// Locates native `toast` (by voting across `COPIED_TEXT` users + `is_toast_shape`) and
/// `confirm` (`OKCANCEL` primary, then `"CANCEL"`/`"Cancel"` i18n descriptor fallback, then
/// the host callback table shared with `save_to_downloads`).
pub(super) fn locate_notice(
    img: &BinaryImage<'_>,
    copied_text_funcs: &Funcs,
    ok_cancel_funcs: &Funcs,
    translate_rva: Option<u64>,
    save_to_downloads_rva: Option<u64>,
) -> (Option<u64>, Option<u64>) {
    let translate_va = translate_rva.map(|r| img.base_va.wrapping_add(r));
    let toast = locate_toast_vote(img, copied_text_funcs, translate_va);
    let confirm = locate_confirm_primary(img, ok_cancel_funcs, translate_va)
        .or_else(|| locate_confirm_fallback(img, translate_va))
        .or_else(|| locate_confirm_via_host_table(img, translate_va, save_to_downloads_rva));
    (
        toast.map(|va| img.va_to_rva(va)),
        confirm.map(|(s, _)| img.va_to_rva(s)),
    )
}

fn locate_toast_vote(
    img: &BinaryImage<'_>,
    copied_text_funcs: &Funcs,
    translate_va: Option<u64>,
) -> Option<u64> {
    let t = translate_va?;
    let mut votes: BTreeMap<u64, usize> = BTreeMap::new();
    for &f in copied_text_funcs {
        let calls = ordered_real_calls(img, f);
        for w in calls.windows(2) {
            if w[0] == t && is_toast_shape(img, w[1]) {
                *votes.entry(w[1]).or_insert(0) += 1;
            }
        }
    }
    majority_winner(votes, 2)
}

fn is_confirm_shape(img: &BinaryImage<'_>, f: Func, translate_va: Option<u64>) -> bool {
    (0x200..=0x800).contains(&size(f))
        && has_normal_return(img, f)
        && translate_va.is_none_or(|t| ordered_real_calls(img, f).contains(&t))
}

fn locate_confirm_primary(
    img: &BinaryImage<'_>,
    ok_cancel_funcs: &Funcs,
    translate_va: Option<u64>,
) -> Option<Func> {
    let filtered: Funcs = ok_cancel_funcs
        .iter()
        .copied()
        .filter(|&f| is_confirm_shape(img, f, translate_va))
        .collect();
    only(filtered)
}

/// Fallback when `"OK"` and `"CANCEL"` are not laid out contiguously in `.rdata`: finds the
/// i18n `{ ("CANCEL", 6), ("Cancel", 6) }` descriptor, scans code references to it, and picks
/// the unique function passing `is_confirm_shape` that also references `"Workspace"` and `"OK"`.
fn locate_confirm_fallback(img: &BinaryImage<'_>, translate_va: Option<u64>) -> Option<Func> {
    let cancel_key_vas: HashSet<u64> = img.find_bytes_in_rodata(b"CANCEL").into_iter().collect();
    let cancel_val_vas: HashSet<u64> = img.find_bytes_in_rodata(b"Cancel").into_iter().collect();
    if cancel_key_vas.is_empty() || cancel_val_vas.is_empty() {
        return None;
    }
    let mut desc_slots = HashSet::new();
    for sec in &img.data {
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = &sec.bytes;
        let mut off = align_pad;
        while off + 32 <= bytes.len() {
            let p0 = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap_or([0; 8]));
            let l0 = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap_or([0; 8]));
            if l0 == 6 && cancel_key_vas.contains(&p0) {
                let p1 = u64::from_le_bytes(bytes[off + 16..off + 24].try_into().unwrap_or([0; 8]));
                let l1 = u64::from_le_bytes(bytes[off + 24..off + 32].try_into().unwrap_or([0; 8]));
                if l1 == 6 && cancel_val_vas.contains(&p1) {
                    desc_slots.insert(sec.va + off as u64);
                }
            }
            off += 8;
        }
    }
    if desc_slots.is_empty() {
        return None;
    }
    let ok_vas: HashSet<u64> = img.find_bytes_in_rodata(b"OK").into_iter().collect();
    let ws_vas: HashSet<u64> = img
        .find_bytes_in_rodata(b"discord_desktop_workspace::workspace::Workspace")
        .into_iter()
        .collect();
    let mut targets = desc_slots.clone();
    targets.extend(&ok_vas);
    targets.extend(&ws_vas);
    let refs = find_code_refs(img, &targets);
    let mut masks: BTreeMap<Func, u8> = BTreeMap::new();
    for r in refs {
        let Some(fr) = img.find_function(r.insn_va) else {
            continue;
        };
        let f = (fr.start, fr.end);
        let entry = masks.entry(f).or_insert(0);
        if desc_slots.contains(&r.target_va) {
            *entry |= 1;
        }
        if ok_vas.contains(&r.target_va) {
            *entry |= 2;
        }
        if ws_vas.contains(&r.target_va) {
            *entry |= 4;
        }
    }
    only(
        masks
            .into_iter()
            .filter(|&(f, m)| m == 0b111 && is_confirm_shape(img, f, translate_va))
            .map(|(f, _)| f),
    )
}

/// Fallback via Discord's host callback table builder (the unique function referencing
/// `save_to_downloads`): `confirm` is the unique callback registered there passing `is_confirm_shape`
/// (size `0x200..=0x800`, normal return, calling `translate_i18n`).
fn locate_confirm_via_host_table(
    img: &BinaryImage<'_>,
    translate_va: Option<u64>,
    save_to_downloads_rva: Option<u64>,
) -> Option<Func> {
    let save_va = img.base_va.checked_add(save_to_downloads_rva?)?;
    let refs = find_code_refs(img, &HashSet::from([save_va]));
    let builder = only(
        refs.iter()
            .filter_map(|r| img.find_function(r.insn_va))
            .map(|f| (f.start, f.end))
            .collect::<Funcs>(),
    )?;
    let mut hits = BTreeSet::new();
    for s in crate::func_decode::decode_func(img, builder.0, builder.1) {
        let crate::func_decode::StepOp::Addr { target, .. } = s.op else {
            continue;
        };
        if target == save_va {
            continue;
        }
        let Some(r) = img.find_function(target) else {
            continue;
        };
        let f = (r.start, r.end);
        if f.0 == target && is_confirm_shape(img, f, translate_va) {
            hits.insert(f);
        }
    }
    only(hits.iter().copied()).or_else(|| {
        // When multiple host-table callbacks pass `is_confirm_shape`, pick the unique one
        // referencing the `"OK"` button label (e.g. `2.0.101686` Windows PE).
        only(hits.into_iter().filter(|&f| {
            crate::func_decode::decode_func(img, f.0, f.1)
                .iter()
                .any(|s| match s.op {
                    crate::func_decode::StepOp::Addr { target, .. } => {
                        img.read_va(target, 2) == Some(b"OK")
                    }
                    _ => false,
                })
        }))
    })
}

/// Locates `ClipboardItem::new_string`, `App::write_to_clipboard`, and `Task::detach` across
/// `chat/pane_message_actions.rs` functions using shape validation and strict-majority voting.
pub(super) fn locate_clipboard(
    img: &BinaryImage<'_>,
    pane_funcs: &Funcs,
    alloc_va: Option<u64>,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut votes: BTreeMap<(u64, u64, u64), usize> = BTreeMap::new();
    for &f in pane_funcs {
        let calls = ordered_real_calls(img, f);
        for (i, &c) in calls.iter().enumerate() {
            if i == 0 || !is_platform_slot_thunk_in(img, c, 0x200..=0x2c0) {
                continue;
            }
            let new_str = calls[i - 1];
            let Some(&detach) = calls.get(i + 1) else {
                continue;
            };
            if is_new_string_shape(img, new_str, alloc_va) && is_task_detach_shape(img, detach) {
                *votes.entry((new_str, c, detach)).or_insert(0) += 1;
            }
        }
    }
    match majority_winner(votes, 1) {
        Some((a, b, c)) => (
            Some(img.va_to_rva(a)),
            Some(img.va_to_rva(b)),
            Some(img.va_to_rva(c)),
        ),
        None => (None, None, None),
    }
}

/// Locates `App::open_url` from any `mana-foundation/src/external_url.rs` function by matching
/// its `Rc<dyn Platform>` vtable-dispatch tail-jump thunk (`+0xe0` in `101081`, `+0xf0` in `101686`).
pub(super) fn locate_open_url(img: &BinaryImage<'_>, ext_url_funcs: &Funcs) -> Option<u64> {
    let mut hits = BTreeSet::new();
    for &f in ext_url_funcs {
        for callee in ordered_real_calls(img, f) {
            if is_platform_slot_thunk_in(img, callee, 0xd0..=0x108) {
                hits.insert(callee);
            }
        }
    }
    only(hits).map(|va| img.va_to_rva(va))
}
