//! FakeNitro outgoing/incoming message serialization, edit, JSON helper, and typing locators.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

use super::{follow_tail_jumps, FakeNitroSigs};

/// 4b. Outgoing `CreateMessage` / `ScheduledMessage` `serde_json::to_value` + `parse_json_value`.
pub(super) fn locate_outgoing_json_helpers(
    img: &BinaryImage<'_>,
    create_ser_vas: &[u64],
    sched_ser_va: Option<u64>,
    caller_hits: &[(u64, u64)],
    sigs: &mut FakeNitroSigs,
) {
    let mut create_pairs: Vec<(u64, u64)> = Vec::new();
    let mut sched_callers: Vec<u64> = Vec::new();
    for &(site, dst) in caller_hits {
        let Some(caller_range) = img.find_function(site) else {
            continue;
        };
        if create_ser_vas.contains(&dst) && !create_pairs.contains(&(caller_range.start, dst)) {
            create_pairs.push((caller_range.start, dst));
        }
        if Some(dst) == sched_ser_va && !sched_callers.contains(&caller_range.start) {
            sched_callers.push(caller_range.start);
        }
    }

    // Collect `serde_json::from_str::<Value>` candidates from all `sched_ser_va` callers so we can
    // disambiguate when `create_ser_va` has an earlier unrelated caller (e.g. Win `2.0.101686`).
    let mut sched_targets: HashSet<u64> = HashSet::new();
    let mut sched_to_val_va: Option<u64> = None;
    for &stv_va in &sched_callers {
        if let Some(srange) = img.find_function(stv_va) {
            let sz = srange.end.saturating_sub(srange.start);
            if sched_to_val_va.is_none() || sz <= 0x200 {
                sched_to_val_va = Some(stv_va);
            }
            for (_, c) in func_decode::func_calls(img, srange.start, srange.end) {
                sched_targets.insert(follow_tail_jumps(img, c, 3));
            }
        }
    }
    if let Some(stv_va) = sched_to_val_va {
        sigs.sched_message_to_value_rva = Some(img.va_to_rva(stv_va));
    }

    // `parse_json_value` is called inside `create_message_to_value` after `create_ser_va`.
    // It is distinguished from REST error/drop helpers by:
    //  - being outside the local REST crate (`abs_diff > 0x200000` from `create_to_val_va`),
    //  - having a real function body (`size >= 0x40`, not an outlined stub),
    //  - and NOT being the unwind resume stub at the very end of the function.
    let find_parse_in = |ctv_va: u64, cser_va: u64| -> Option<u64> {
        let range = img.find_function(ctv_va)?;
        let calls = func_decode::func_calls(img, range.start, range.end);
        let ser_idx = calls
            .iter()
            .position(|&(_, c)| follow_tail_jumps(img, c, 3) == cser_va)?;
        for &(_, c) in &calls[ser_idx + 1..] {
            let dst = follow_tail_jumps(img, c, 3);
            if dst.abs_diff(ctv_va) <= 0x200000 {
                continue;
            }
            let Some(dr) = img.find_function(dst) else {
                continue;
            };
            let dsz = dr.end.saturating_sub(dr.start);
            if !(0x40..=0x400).contains(&dsz) {
                continue;
            }
            if !sched_targets.is_empty() && !sched_targets.contains(&dst) {
                continue;
            }
            let dsteps = func_decode::decode_func(img, dr.start, dr.end);
            if dsteps.iter().any(|s| matches!(s.op, StepOp::Ret)) {
                return Some(dst);
            }
        }
        None
    };

    if !create_pairs.is_empty() {
        let mut chosen_create = None;
        for &(ctv_va, cser_va) in &create_pairs {
            if let Some(parse_va) = find_parse_in(ctv_va, cser_va) {
                chosen_create = Some(ctv_va);
                sigs.parse_json_value_rva = Some(img.va_to_rva(parse_va));
                break;
            }
        }
        let ctv = chosen_create.or_else(|| create_pairs.first().map(|&(va, _)| va));
        if let Some(ctv_va) = ctv {
            sigs.create_message_to_value_rva = Some(img.va_to_rva(ctv_va));
        }
    }
}

/// Returns true for an arm64 machine-outliner snippet that only materialises an address (plus
/// constants) and returns, e.g. `adrp x0, page; add x0, x0, #off; ret`. A string it loads is used
/// by the function that calls it, not by the snippet.
pub(super) fn is_addr_snippet(img: &BinaryImage<'_>, range: &Range<u64>) -> bool {
    if img.arch != Arch::Arm64 || range.end.saturating_sub(range.start) > 0x20 {
        return false;
    }
    let Some(bytes) = img
        .text
        .slice_at(range.start, (range.end - range.start) as usize)
    else {
        return false;
    };
    let mut saw_addr = false;
    for chunk in bytes.as_chunks::<4>().0 {
        let word = u32::from_le_bytes(*chunk);
        if word == 0xd65f_03c0 {
            return saw_addr; // ret
        }
        let is_addr = (word & 0x1f00_0000) == 0x1000_0000; // adrp / adr
        let is_const = (word & 0xff80_0000) == 0x9100_0000 // add xd, xn, #imm
            || (word & 0x7f80_0000) == 0x5280_0000 // movz
            || (word & 0x7f80_0000) == 0x1280_0000 // movn
            || (word & 0xffe0_ffe0) == 0xaa00_03e0; // mov xd, xm
        if !is_addr && !is_const {
            return false;
        }
        saw_addr |= is_addr;
    }
    false
}

/// Returns true if the arm64 function writes the `serde_json::Value::String` discriminant, as
/// `json_str_to_value` does: `mov xN, #0x8000_0000_0000_0003` (`orr xN, xzr, #imm`, the only
/// encoding of that constant).
fn arm64_writes_str_tag(img: &BinaryImage<'_>, range: &Range<u64>) -> bool {
    img.text
        .slice_at(range.start, range.end.saturating_sub(range.start) as usize)
        .is_some_and(|bytes| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .any(|c| (u32::from_le_bytes(*c) & 0xffff_ffe0) == 0xb241_0be0)
        })
}

/// Credits the anchor bits of arm64 address snippets to every function that calls them with `bl`
/// (a `b` to a snippet is a branch island or a tail jump, not a use of the address).
pub(super) fn credit_snippet_callers(
    img: &BinaryImage<'_>,
    snippets: &BTreeMap<u64, u8>,
    caller_hits: &[(u64, u64)],
    hits: &mut BTreeMap<u64, u8>,
) {
    for &(site, dst) in caller_hits {
        let Some(&bits) = snippets.get(&dst) else {
            continue;
        };
        if img.read_u32(site).is_none_or(|word| word >> 31 == 0) {
            continue;
        }
        if let Some(range) = img.find_function(site) {
            *hits.entry(range.start).or_insert(0) |= bits;
        }
    }
}

/// 5. `EditMessage` (`PATCH /channels/{id}/messages/{id}`):
///    `edit_message_poll_rva` references both `"\n/channels/\xc0\n/messages/\xc0\x00"` and
///    `"allowed_mentions"`. Inside it, the `"content"` key (`0x6f63` = `"co"`, `0x6574` = `"te"`)
///    is immediately followed by `bl serde_json::to_value::<&String>` which tail-jumps to
///    `json_str_to_value_rva` (`(sret, ptr, len)`).
///    On arm64 the route may be loaded by an address snippet ([`credit_snippet_callers`]).
pub(super) fn locate_edit_message_helpers(
    img: &BinaryImage<'_>,
    edit_hits: &BTreeMap<u64, u8>,
    sigs: &mut FakeNitroSigs,
) {
    let Some((&edit_va, _)) = edit_hits.iter().find(|(_, &mask)| mask == 0b11) else {
        return;
    };
    sigs.edit_message_poll_rva = Some(img.va_to_rva(edit_va));
    let Some(erange) = img.find_function(edit_va) else {
        return;
    };
    let steps = func_decode::decode_func(img, erange.start, erange.end);
    // Look for `"content"` inline literal (`0x6f63` / `0x6574` on arm64, `0x746e6f63` on x64)
    // or a `.rodata` reference to `"content"` (MSVC/LLVM x64), then inspect following calls
    // for `serde_json::to_value::<&String>` tail-jumping to `json_str_to_value_rva`.
    'edit_search: for (i, s) in steps.iter().enumerate() {
        let is_content_lit = match s.op {
            StepOp::MovImm { value, .. } => {
                value == 0x6f63 || value == 0x746e_6f63 || value == 0x746e_6574
            }
            StepOp::Store { imm: Some(v), .. } => v == 0x746e_6f63 || v == 0x746e_6574,
            StepOp::Addr { target, .. } => img.read_va(target, 7) == Some(b"content"),
            _ => false,
        };
        if !is_content_lit {
            continue;
        }
        let window_end = (i + 24).min(steps.len());
        for st in &steps[i + 1..window_end] {
            let StepOp::Call { target: call_dst } = st.op else {
                continue;
            };
            let resolved = follow_tail_jumps(img, call_dst, 4);
            let Some(rr) = img.find_function(resolved) else {
                continue;
            };
            let rsz = rr.end.saturating_sub(rr.start);
            if !(0x18..=0xb0).contains(&rsz) {
                continue;
            }
            let rsteps = func_decode::decode_func(img, rr.start, rr.end);
            if img.arch == Arch::X64 {
                // Skip `String::from("content")`; `json_str_to_value` sets `Value::String`
                // discriminant (`0x8000_0000_0000_0003`) or is reached via `&String -> &str` thunk.
                let writes_str_tag = rsteps.iter().any(|rs| {
                    matches!(
                        rs.op,
                        StepOp::MovImm {
                            value: 0x8000_0000_0000_0003,
                            ..
                        } | StepOp::Store {
                            imm: Some(0x8000_0000_0000_0003),
                            ..
                        }
                    )
                });
                if !writes_str_tag && resolved == call_dst {
                    continue;
                }
            } else if !arm64_writes_str_tag(img, &rr) {
                // Skip `String::from("content")`, an outlined `mov w1, #7; b <to_owned>` that a
                // tail jump cannot tell apart from the `&String -> &str` thunk.
                continue;
            }
            sigs.json_str_to_value_rva = Some(img.va_to_rva(resolved));
            sigs.json_str_to_value_indirect = is_indirect_str_arg(img, &rr, &rsteps);
            break 'edit_search;
        }
    }
}

/// Returns `true` when `json_str_to_value` takes an indirect `&&str` pointer (`[arg + 0]`, `[arg + 8]`)
/// rather than direct `(ptr, len)` scalar args (`2.0.101686` vs `2.0.101081`).
fn is_indirect_str_arg(img: &BinaryImage<'_>, range: &Range<u64>, steps: &[func_decode::Step]) -> bool {
    let str_arg_reg = match img.arch {
        Arch::Arm64 => 0,                      // x0 (sret is x8)
        Arch::X64 => func_decode::arg1_reg(img), // rdx on PE, rsi on SysV (sret is rcx/rdi)
    };
    if img.arch == Arch::Arm64 {
        // Arm64 loads `[x0]` via `ldp x*, x*, [x0]` (`0xa940_0000` with `rn == 0`, `imm7 == 0`).
        if let Some(bytes) = img.text.slice_at(range.start, range.end.saturating_sub(range.start).min(0x40) as usize) {
            if bytes.as_chunks::<4>().0.iter().any(|c| {
                let w = u32::from_le_bytes(*c);
                (w & 0xffc0_03e0) == 0xa940_0000 && ((w >> 5) & 0x1f) == 0 && ((w >> 15) & 0x7f) == 0
            }) {
                return true;
            }
        }
    }
    let loads0 = steps.iter().take(16).any(|s| {
        matches!(s.op, StepOp::Load { base, offset: 0, size: 8, .. } if base == str_arg_reg)
    });
    let loads8 = steps.iter().take(16).any(|s| {
        matches!(s.op, StepOp::Load { base, offset: 8, size: 8, .. } if base == str_arg_reg)
    });
    loads0 && loads8
}

/// 6. Incoming `Message` JSON parser (`from_str_message_rva`):
///    Anchored on `"Messagemembertimestamp"` (unique `"Message"` struct name descriptor in serde),
///    taking `(sret, ptr, len, a2, a3, a4)` and storing `0x80` (serde_json recursion limit = 128).
///    When that string pool anchor is absent, walks up from the `Message` field-name visitor to
///    the capture-aware wrapper that stores its fourth argument.
pub(super) fn locate_incoming_message_parser(
    img: &BinaryImage<'_>,
    msg_deser_fns: &HashSet<u64>,
    field_visitor_fns: &HashSet<u64>,
    sigs: &mut FakeNitroSigs,
) {
    if let Some(va) = msg_deser_fns
        .iter()
        .copied()
        .find(|&va| has_recursion_limit_shape(img, va))
    {
        sigs.from_str_message_rva = Some(img.va_to_rva(va));
        return;
    }
    let mut frontier = field_visitor_fns.clone();
    let mut seen = frontier.clone();
    let mut parsers = BTreeSet::new();
    for _ in 0..3 {
        let callers: HashSet<u64> = func_decode::find_callers(img, &frontier)
            .into_iter()
            .filter_map(|(site, _)| img.find_function(site).map(|r| r.start))
            .filter(|&start| seen.insert(start))
            .collect();
        parsers.extend(
            callers
                .iter()
                .copied()
                .filter(|&va| has_recursion_limit_shape(img, va) && stores_capture_arg(img, va)),
        );
        if callers.is_empty() {
            break;
        }
        frontier = callers;
    }
    if parsers.len() == 1 {
        sigs.from_str_message_rva = parsers.first().map(|&va| img.va_to_rva(va));
    }
}

fn has_recursion_limit_shape(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    if !(0x80..=0x300).contains(&r.end.saturating_sub(r.start)) {
        return false;
    }
    func_decode::decode_func(img, r.start, r.end)
        .iter()
        .take(35)
        .any(|s| {
            matches!(
                s.op,
                StepOp::MovImm { value: 0x80, .. } | StepOp::Store { imm: Some(0x80), .. }
            )
        })
}

fn stores_capture_arg(img: &BinaryImage<'_>, va: u64) -> bool {
    let capture_reg = func_decode::arg3_reg(img);
    func_decode::decode_func_at(img, va).iter().take(24).any(|s| {
        matches!(
            s.op,
            StepOp::Store { reg: Some(reg), base, .. }
                if reg == capture_reg && func_decode::is_stack_reg(img.arch, base)
        )
    })
}

/// 8. Outbound typing trigger (`trigger_typing_rva`, used by `SilentTyping`):
///    Walk from the unique `"\n/channels/\xc0\x07/typing\x00"` Future::poll body -> its
///    vtable slot (`vtable + 0x18`) in `.rdata`/`.data` -> the single `trigger_typing`
///    function that spawns the task (`fn(client, flag, channel_id, ...) -> ()`).
pub(super) fn locate_trigger_typing(
    img: &BinaryImage<'_>,
    typing_poll_fns: &HashSet<u64>,
    sigs: &mut FakeNitroSigs,
) {
    if typing_poll_fns.is_empty() {
        return;
    }
    let mut vtable_bases = HashSet::new();
    for sec in &img.data {
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = sec.bytes;
        if bytes.len() < align_pad + 8 {
            continue;
        }
        let mut off = align_pad;
        while off + 8 <= bytes.len() {
            let raw = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            if img
                .decode_pointer(raw)
                .is_some_and(|d| typing_poll_fns.contains(&d))
            {
                let slot_va = sec.va + off as u64;
                if slot_va >= 0x18 {
                    vtable_bases.insert(slot_va - 0x18);
                }
            }
            off += 8;
        }
    }
    for rel in &img.relocs {
        if typing_poll_fns.contains(&rel.target_va) && rel.va >= 0x18 && rel.va % 8 == 0 {
            vtable_bases.insert(rel.va - 0x18);
        }
    }
    if !vtable_bases.is_empty() {
        let vt_refs = crate::locate::find_code_refs(img, &vtable_bases);
        for r in vt_refs {
            let Some(range) = img.find_function(r.insn_va) else {
                continue;
            };
            if range.end.saturating_sub(range.start) >= 0x100 {
                sigs.trigger_typing_rva = Some(img.va_to_rva(range.start));
                break;
            }
        }
    }
}
