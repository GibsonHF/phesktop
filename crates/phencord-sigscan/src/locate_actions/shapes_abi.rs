//! Structural ABI and code-shape matchers for `locate_actions` (TypeId, toast, EntityMap,
//! clipboard, App update wrapper, and `Rc<dyn>` vtable-dispatch thunks).

use std::collections::BTreeSet;

use crate::func_decode::{self, is_stack_reg, Step, StepOp};
use crate::image::{Arch, BinaryImage};

use super::shapes::{
    decode_prefix, has_normal_return, is_panic_stub, loads_field_offset, only, ordered_real_calls,
    size,
};
use super::Func;

/// Checks `toast` wrapper shape: size `0x18..=0x88`, normal return, 1..=2 real calls, stores `1`.
pub(super) fn is_toast_shape(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let f = (r.start, r.end);
    if !(0x18..=0x88).contains(&size(f)) || !has_normal_return(img, f) {
        return false;
    }
    if !(1..=2).contains(&ordered_real_calls(img, f).len()) {
        return false;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    steps.iter().any(|s| matches!(s.op, StepOp::Store { imm: Some(1), .. }))
        || (steps.iter().any(|s| matches!(s.op, StepOp::MovImm { value: 1, .. }))
            && steps
                .iter()
                .any(|s| matches!(s.op, StepOp::Store { base, .. } if is_stack_reg(img.arch, base))))
}

/// Checks `EntityMap::read` shape (`app/entity_map.rs`): normal return, size `0x60..=0x350`,
/// borrows `[map + 0x48]`, inspects Vec `[map + 0x60]` / `[map + 0x58]`, inline fallback `+0xB8`.
pub(super) fn is_entity_map_read_shape(img: &BinaryImage<'_>, f: Func) -> bool {
    if !(0x60..=0x350).contains(&size(f)) || !has_normal_return(img, f) {
        return false;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let touches_borrow = steps.iter().any(|s| {
        matches!(s.op, StepOp::Store { base, offset: 0x48, size: 8, .. }
            if !is_stack_reg(img.arch, base))
    });
    let loads_vec_len = loads_field_offset(img, f.0, f.1, 0x60, 8);
    let loads_vec_ptr = loads_field_offset(img, f.0, f.1, 0x58, 8);
    let has_inline_b8 = steps.iter().any(|s| {
        matches!(s.op, StepOp::AddImm { rn, imm: 0xb8, .. } if !is_stack_reg(img.arch, rn))
    });
    touches_borrow && loads_vec_len && loads_vec_ptr && has_inline_b8
}

/// Extracts `(type_id: [u8; 16], globals_off: usize, is_try_global: bool)` from an
/// `App::try_global::<T>` or `App::global::<T>` function.
pub(super) fn inspect_global_getter(
    img: &BinaryImage<'_>,
    va: u64,
) -> Option<([u8; 16], usize, bool)> {
    let r = img.find_function(va)?;
    let f = (r.start, r.end);
    if !(0x28..=0x200).contains(&size(f)) || !has_normal_return(img, f) {
        return None;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let mut globals_off = find_globals_add_imm(img, &steps);
    let mut checks_type_id_slot =
        loads_field_offset(img, f.0, f.1, 0x18, 8) || calls_type_id_slot(img, f);
    let mut type_id = extract_type_id_bytes(img, f.0, f.1);

    if img.arch == Arch::Arm64 {
        let mut last_addr: Option<u64> = None;
        for s in &steps {
            match s.op {
                StepOp::Addr { target, .. } => last_addr = Some(target),
                StepOp::Call { target } | StepOp::Jump { target }
                    if target < f.0 || target >= f.1 =>
                {
                    let sub = decode_prefix(img, target, 40);
                    if globals_off.is_none() {
                        globals_off = find_globals_add_imm(img, &sub);
                    }
                    if !checks_type_id_slot {
                        checks_type_id_slot = sub.iter().any(|st| {
                            matches!(st.op, StepOp::Load { base, offset: 0x18, size: 8, .. }
                                if !is_stack_reg(Arch::Arm64, base))
                        });
                    }
                    if type_id.is_none() {
                        if let Some(addr) = last_addr {
                            if let Some(raw) = img.read_va(addr, 16) {
                                if raw.iter().any(|&b| b != 0) {
                                    let mut tid = [0u8; 16];
                                    tid.copy_from_slice(raw);
                                    type_id = Some(tid);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let globals_off = globals_off?;
    let type_id = type_id?;
    if !checks_type_id_slot {
        return None;
    }
    Some((type_id, globals_off, classify_is_try_global(img, f, &steps)))
}

fn calls_type_id_slot(img: &BinaryImage<'_>, f: Func) -> bool {
    img.arch == Arch::X64
        && img
            .text
            .slice_at(f.0, size(f) as usize)
            .is_some_and(|code| {
                code.windows(3)
                    .any(|w| w[0] == 0xff && (w[1] & 0xf8) == 0x50 && w[2] == 0x18)
            })
}

fn find_globals_add_imm(img: &BinaryImage<'_>, steps: &[Step]) -> Option<usize> {
    steps.iter().find_map(|s| match s.op {
        StepOp::AddImm { rn, imm, .. }
            if !is_stack_reg(img.arch, rn) && (0x380..=0x680).contains(&imm) =>
        {
            Some(imm as usize)
        }
        _ => None,
    })
}

fn classify_is_try_global(img: &BinaryImage<'_>, f: Func, steps: &[Step]) -> bool {
    let panic_calls = ordered_real_calls(img, f)
        .iter()
        .filter(|&&c| img.find_function(c).is_some_and(|r| is_panic_stub(img, (r.start, r.end))))
        .count();
    let len = size(f);
    if len <= 0x60 {
        return panic_calls == 0 && !steps.is_empty();
    }
    if panic_calls >= 2 || len > 0x200 {
        return false;
    }
    // `2.0.101686+`: `try_global::<T>` inlines the hashbrown probe loop (`>= 2` conditional
    // branches, at most `__stack_chk_fail`, never `"no global"` panic strings).
    let cond_branches = steps
        .iter()
        .filter(|s| matches!(s.op, StepOp::CondBranch))
        .count();
    let loads_panic_msg = steps.iter().any(|s| {
        matches!(s.op, StepOp::Addr { target, .. }
            if img.read_va(target, 10).is_some_and(|b| {
                b.starts_with(b"no global") || b.starts_with(b"global ")
            }))
    });
    !loads_panic_msg && cond_branches >= 2
}

/// Extracts the 16-byte `TypeId` constant loaded from `.rdata` by x64 `movdqu`/`movups`/`pcmpeqb`
/// or arm64 `adrp`+`add`.
fn extract_type_id_bytes(img: &BinaryImage<'_>, start: u64, end: u64) -> Option<[u8; 16]> {
    let code = img.text.slice_at(start, end.saturating_sub(start) as usize)?;
    match img.arch {
        Arch::X64 => {
            for i in 0..code.len() {
                let target = if i + 8 <= code.len()
                    && ((code[i] == 0xf3 && code[i + 1] == 0x0f && code[i + 2] == 0x6f)
                        || (code[i] == 0x66 && code[i + 1] == 0x0f && code[i + 2] == 0x74))
                    && (code[i + 3] & 0xc7) == 0x05
                {
                    let disp = i32::from_le_bytes(code[i + 4..i + 8].try_into().ok()?);
                    Some((start + i as u64 + 8).wrapping_add(disp as i64 as u64))
                } else if i + 7 <= code.len()
                    && code[i] == 0x0f
                    && code[i + 1] == 0x10
                    && (code[i + 2] & 0xc7) == 0x05
                {
                    let disp = i32::from_le_bytes(code[i + 3..i + 7].try_into().ok()?);
                    Some((start + i as u64 + 7).wrapping_add(disp as i64 as u64))
                } else {
                    None
                };
                if let Some(va) = target {
                    if let Some(raw) = img.read_va(va, 16) {
                        if raw.iter().any(|&b| b != 0) {
                            let mut out = [0u8; 16];
                            out.copy_from_slice(raw);
                            return Some(out);
                        }
                    }
                }
            }
            None
        }
        Arch::Arm64 => {
            for s in func_decode::decode_func(img, start, end) {
                if let StepOp::Addr { target, .. } = s.op {
                    if let Some(raw) = img.read_va(target, 16) {
                        let lo = u64::from_le_bytes(raw[0..8].try_into().ok()?);
                        let hi = u64::from_le_bytes(raw[8..16].try_into().ok()?);
                        let looks_like_loc = img.read_va(lo, 4).is_some() && hi < 0x1000;
                        if !looks_like_loc && (lo != 0 || hi != 0) {
                            let mut out = [0u8; 16];
                            out.copy_from_slice(raw);
                            return Some(out);
                        }
                    }
                }
            }
            None
        }
    }
}

/// Checks `ClipboardItem::new_string`: normal return, size `0x40..=0x110`, calls `alloc_va`
/// (if known), loads `[str + 0x10]`, and writes `[out + 0x10]`.
pub(super) fn is_new_string_shape(img: &BinaryImage<'_>, va: u64, alloc_va: Option<u64>) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let f = (r.start, r.end);
    if !(0x40..=0x110).contains(&size(f)) || !has_normal_return(img, f) {
        return false;
    }
    if let Some(alloc) = alloc_va {
        if !ordered_real_calls(img, f).contains(&alloc) {
            return false;
        }
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let stores_len_one = steps.iter().any(|s| {
        matches!(s.op, StepOp::Store { base, offset: 0x10, size: 8, .. }
            if !is_stack_reg(img.arch, base))
    });
    stores_len_one && loads_field_offset(img, f.0, f.1, 0x10, 8)
}

/// Checks `Task::detach`: normal return, size `0x48..=0x130`, >= 2 calls, loads `[loc + 0x10]`,
/// and stores immediate `1`.
pub(super) fn is_task_detach_shape(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let f = (r.start, r.end);
    if !(0x48..=0x130).contains(&size(f)) || !has_normal_return(img, f) {
        return false;
    }
    if ordered_real_calls(img, f).len() < 2 {
        return false;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let stores_one = steps.iter().any(|s| matches!(s.op, StepOp::Store { imm: Some(1), .. }))
        || steps.iter().any(|s| matches!(s.op, StepOp::MovImm { value: 1, .. }));
    loads_field_offset(img, f.0, f.1, 0x10, 8) && stores_one
}

/// Matches GPUI's `Rc<dyn Platform>` vtable-dispatch tail-jump thunks (loads `App::platform`
/// pair `(off, off+8)` in `0x200..=0x480` and a vtable slot inside `slot_range`).
pub(super) fn is_platform_slot_thunk_in(
    img: &BinaryImage<'_>,
    va: u64,
    slot_range: std::ops::RangeInclusive<i64>,
) -> bool {
    let max_bytes = img
        .find_function(va)
        .map_or(56usize, |r| r.end.saturating_sub(va).min(56) as usize);
    let mut saw_slot = false;
    let mut saw_plat_load = false;
    for s in decode_prefix(img, va, max_bytes).iter().take(14) {
        match s.op {
            StepOp::Load { base, offset, size: 8, .. } if !is_stack_reg(img.arch, base) => {
                if (0x200..=0x480).contains(&offset) && offset % 8 == 0 {
                    saw_plat_load = true;
                }
                if slot_range.contains(&offset) && offset % 8 == 0 {
                    saw_slot = true;
                }
            }
            StepOp::Call { .. } | StepOp::Ret => return false,
            _ => {}
        }
    }
    saw_slot && (saw_plat_load || *slot_range.end() <= 0x108)
}

/// Extracts the vtable method slot offset from an `Rc<dyn T>` dispatch thunk.
pub(super) fn extract_rc_dyn_slot(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let steps = decode_rc_dyn_thunk(img, va);
    let mut loads_vt = steps.iter().any(|s| {
        matches!(s.op, StepOp::Load { base, offset: 8, size: 8, .. } if !is_stack_reg(img.arch, base))
    });
    if !loads_vt && img.arch == Arch::Arm64 {
        loads_vt = loads_field_offset(img, va, va.saturating_add(16).min(img.text.end_va()), 0, 8);
    }
    let mut loads_align = steps.iter().any(|s| {
        matches!(s.op, StepOp::Load { base, offset: 0x10, size: 8, .. } if !is_stack_reg(img.arch, base))
    });
    let mut adds_rc_hdr = steps.iter().any(|s| {
        matches!(s.op, StepOp::AddImm { rn, imm: 0x10, .. } if !is_stack_reg(img.arch, rn))
    });
    let mut slots: BTreeSet<usize> = BTreeSet::new();
    for s in &steps {
        match s.op {
            StepOp::Load { base, offset, size: 8, .. }
                if !is_stack_reg(img.arch, base)
                    && (0x18..=0x200).contains(&offset)
                    && offset % 8 == 0 =>
            {
                slots.insert(offset as usize);
            }
            StepOp::Call { target } | StepOp::Jump { target } if img.arch == Arch::Arm64 => {
                for sub in decode_prefix(img, target, 32) {
                    if matches!(sub.op, StepOp::Load { base, offset: 0x10, size: 8, .. } if !is_stack_reg(Arch::Arm64, base))
                    {
                        loads_align = true;
                    }
                    if matches!(sub.op, StepOp::AddImm { rn, imm: 0x10, .. } if !is_stack_reg(Arch::Arm64, rn))
                    {
                        adds_rc_hdr = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !(loads_vt && loads_align && adds_rc_hdr) {
        return None;
    }
    only(slots)
}

fn decode_rc_dyn_thunk(img: &BinaryImage<'_>, va: u64) -> Vec<Step> {
    let max_bytes = match img.arch {
        Arch::X64 => 0x38u64,
        Arch::Arm64 => 0x2cu64,
    };
    let end = img
        .find_function(va)
        .filter(|r| r.start == va && r.end > va && r.end - va <= max_bytes)
        .map_or_else(|| va.saturating_add(max_bytes), |r| r.end)
        .min(img.text.end_va());
    let mut out = Vec::new();
    for s in func_decode::decode_func(img, va, end) {
        if img.arch == Arch::X64 {
            if let Some(b) = img.text.slice_at(s.va, 3) {
                if b[0] == 0xcc {
                    break;
                }
                let tail = if (0x40..=0x4f).contains(&b[0]) { &b[1..] } else { b };
                if tail.len() >= 2 && tail[0] == 0xff && (tail[1] == 0x25 || (tail[1] & 0xf8) == 0xe0)
                {
                    out.push(s);
                    break;
                }
            }
        }
        let stop = matches!(s.op, StepOp::Ret | StepOp::Jump { .. });
        out.push(s);
        if stop {
            break;
        }
    }
    out
}

pub(super) fn is_shared_client_leaf(steps: &[Step], arg0: u8) -> bool {
    matches!(
        steps,
        [Step { op: StepOp::AddImm { rd: 0, rn, imm: 0x20 }, .. }, Step { op: StepOp::Ret, .. }, ..]
            if *rn == arg0
    )
}

pub(super) fn is_account_key_leaf(steps: &[Step], arg0: u8) -> bool {
    let prefix: Vec<StepOp> = steps.iter().take(10).map(|s| s.op).collect();
    let loads_30 = prefix.iter().any(|op| {
        matches!(op, StepOp::Load { base, offset: 0x30, size: 8, .. } if *base == arg0)
    });
    let adds_20 = prefix.iter().any(|op| {
        matches!(op, StepOp::AddImm { rn, imm: 0x20, .. } if *rn == arg0)
    });
    loads_30
        && adds_20
        && prefix
            .iter()
            .any(|op| matches!(op, StepOp::Jump { .. } | StepOp::Call { .. }))
}

pub(super) fn is_app_borrow_mut(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let f = (r.start, r.end);
    if !(0x50..=0x140).contains(&size(f)) || !has_normal_return(img, f) {
        return false;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let checks_flag = steps.iter().any(|s| {
        matches!(s.op, StepOp::Store { base, offset: 0x68, size: 8, .. } if !is_stack_reg(img.arch, base))
    });
    let adds_app_off = steps.iter().any(|s| {
        matches!(s.op, StepOp::AddImm { rn, imm: 0x70, .. } if !is_stack_reg(img.arch, rn))
    });
    let sets_mutable_len = steps.iter().any(|s| {
        matches!(s.op, StepOp::MovImm { value: 7, .. } | StepOp::Store { imm: Some(7), .. })
    });
    checks_flag && adds_app_off && sets_mutable_len
}

pub(super) fn is_guard_drop(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let f = (r.start, r.end);
    (0x18..=0x60).contains(&size(f))
        && has_normal_return(img, f)
        && loads_field_offset(img, f.0, f.1, 8, 8)
        && !is_panic_stub(img, f)
}

/// Matches `App::finish_update` by shape: size `0x20..=0x70`, normal return, 1 real call to a
/// large `flush_effects` function (`>= 0x400`), loads + stores the same 8-byte field in `0x400..=0x900`.
pub(super) fn match_finish_shape(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let r = img.find_function(va)?;
    let f = (r.start, r.end);
    if !(0x20..=0x70).contains(&size(f)) || !has_normal_return(img, f) {
        return None;
    }
    let calls = ordered_real_calls(img, f);
    if calls.len() != 1 {
        return None;
    }
    let flush_size = img.find_function(calls[0]).map(|fr| fr.end.saturating_sub(fr.start))?;
    if flush_size < 0x400 {
        return None;
    }
    let steps = func_decode::decode_func(img, f.0, f.1);
    let pending_off = steps.iter().find_map(|s| match s.op {
        StepOp::Load { base, offset, size: 8, .. }
            if !is_stack_reg(img.arch, base) && (0x400..=0x900).contains(&offset) =>
        {
            Some(offset as usize)
        }
        _ => None,
    })?;
    let stores_same = steps.iter().any(|s| {
        matches!(s.op, StepOp::Store { base, offset, size: 8, .. }
            if !is_stack_reg(img.arch, base) && offset == pending_off as i64)
    });
    stores_same.then_some(pending_off)
}
