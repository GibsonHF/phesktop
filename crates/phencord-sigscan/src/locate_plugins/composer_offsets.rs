//! Dynamic offset & ABI decoders for composer/picker hooks (`GifPaste` & `SuperReactionTweaks`).
//!
//! Decodes `gif_url: String` offset inside `chat_send_gif_link::poll` and `ChatPaneView` picker,
//! intention, and burst offsets (plus whether `toggle_burst` takes `&mut EmojiPicker` vs
//! `&mut ChatPaneView`) strictly from instruction patterns without hardcoded version tables.

use std::collections::{BTreeSet, HashSet};

use super::composer_decode::Func;
use crate::func_decode::{self, is_stack_reg, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage};

/// Decoded `toggle_burst` target, `ChatPaneView` picker offsets, and calling-convention shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ToggleBurstInfo {
    pub(super) toggle_fn: Option<Func>,
    pub(super) picker_off: Option<usize>,
    pub(super) intention_off: Option<usize>,
    pub(super) burst_off: Option<usize>,
    pub(super) toggle_burst_takes_picker: bool,
}

/// Decodes the byte offset of `gif_url: String` (`{ cap, ptr, len }`) inside the
/// `chat_send_gif_link` async future from its `Future::poll(sret, self, cx)` body.
///
/// Right after loading `"chat_input"` (`len = 10`), Discord computes `&self.next_field` via
/// `AddImm(fut, next_off)` (`0x68` on `2.0.101081`, `0x70` on `2.0.101686`) and then loads
/// `(gif_url.ptr, gif_url.len)` at `(ptr_off, ptr_off + 8)` (`0x40` -> `0x38` on `2.0.101081`,
/// `0x48` -> `0x40` on `2.0.101686`).
pub(super) fn decode_gif_url_off(img: &BinaryImage<'_>, poll_va: u64) -> Option<usize> {
    let range = img.find_function(poll_va)?;
    let end = range.end.min(range.start.saturating_add(0x280));
    let steps = func_decode::decode_func(img, range.start, end);

    let fut_arg = match (img.arch, img.format) {
        (Arch::Arm64, _) => 0u8,
        (Arch::X64, BinaryFormat::Pe) => 2u8, // rdx (sret in rcx)
        (Arch::X64, _) => 6u8,                // rsi (sret in rdi)
    };
    let mut fut_regs: HashSet<u8> = HashSet::from([fut_arg]);
    let mut fut_slots: HashSet<(u8, i64)> = HashSet::new();
    let mut chat_input_idx = None;
    let mut next_field_off: Option<(usize, i64)> = None;

    for (idx, step) in steps.iter().enumerate() {
        match step.op {
            StepOp::MovReg { rd, rm } => {
                if fut_regs.contains(&rm) {
                    fut_regs.insert(rd);
                } else {
                    fut_regs.remove(&rd);
                }
            }
            StepOp::Store {
                reg: Some(r),
                base,
                offset,
                size: 8,
                ..
            } if is_stack_reg(img.arch, base) => {
                if fut_regs.contains(&r) {
                    fut_slots.insert((base, offset));
                } else {
                    fut_slots.remove(&(base, offset));
                }
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if is_stack_reg(img.arch, base) => {
                if fut_slots.contains(&(base, offset)) {
                    fut_regs.insert(reg);
                } else {
                    fut_regs.remove(&reg);
                }
            }
            StepOp::Addr { reg, target } => {
                fut_regs.remove(&reg);
                if chat_input_idx.is_none() && img.read_va(target, 10) == Some(b"chat_input") {
                    chat_input_idx = Some(idx);
                }
            }
            StepOp::AddImm { rd, rn, imm } => {
                if chat_input_idx.is_some()
                    && next_field_off.is_none()
                    && fut_regs.contains(&rn)
                    && (0x50..=0xc0).contains(&imm)
                    && imm % 8 == 0
                {
                    next_field_off = Some((idx, imm));
                    break;
                }
                fut_regs.remove(&rd);
            }
            StepOp::MovImm { reg, .. } | StepOp::Load { reg, .. } if reg != 255 => {
                fut_regs.remove(&reg);
            }
            _ => {}
        }
    }

    let (start_idx, bound_off) = next_field_off?;
    let mut seen_loads: Vec<i64> = Vec::new();
    for step in steps[start_idx + 1..].iter().take(20) {
        match step.op {
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if is_stack_reg(img.arch, base) => {
                if fut_slots.contains(&(base, offset)) {
                    fut_regs.insert(reg);
                } else {
                    fut_regs.remove(&reg);
                }
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if fut_regs.contains(&base) => {
                if (0x28..bound_off).contains(&offset) && offset % 8 == 0 {
                    if let Some(prev) = seen_loads.last().copied() {
                        if offset == prev + 8 {
                            return usize::try_from(prev - 8).ok();
                        }
                    }
                    seen_loads.push(offset);
                }
                if reg != 255 {
                    fut_regs.remove(&reg);
                }
            }
            StepOp::Other if img.arch == Arch::Arm64 => {
                if let Some((rn, off)) = decode_arm64_ldp_64(img, step.va) {
                    if fut_regs.contains(&rn) && (0x28..bound_off).contains(&off) && off % 8 == 0 {
                        return usize::try_from(off - 8).ok();
                    }
                }
            }
            StepOp::Call { .. } | StepOp::Ret => break,
            _ => {}
        }
    }
    None
}

/// Decodes `toggle_burst` target, `ChatPaneView` picker/intention/burst offsets, and ABI shape
/// from the functions referencing both `"SEARCH_FOR_SUPER_REACTION"` and `FieldState`.
pub(super) fn resolve_toggle_burst(img: &BinaryImage<'_>, matches: Vec<Func>) -> ToggleBurstInfo {
    if matches.len() == 1 {
        let toggle_fn = matches[0];
        let Some((picker_off, burst_off)) = extract_pane_picker_and_burst(img, toggle_fn) else {
            return ToggleBurstInfo {
                toggle_fn: Some(toggle_fn),
                ..ToggleBurstInfo::default()
            };
        };
        return ToggleBurstInfo {
            toggle_fn: Some(toggle_fn),
            picker_off: Some(picker_off),
            intention_off: Some(picker_off + 0x78),
            burst_off: Some(burst_off),
            toggle_burst_takes_picker: false,
        };
    }

    if matches.len() != 2 {
        return ToggleBurstInfo::default();
    }
    // `2.0.101686`: `ChatPaneView::toggle_burst` was inlined into its 4-arg `Entity::update`
    // closure (which moves `arg3` in the prologue), while the 3-arg `EmojiPicker` search-sync
    // helper `(picker: &mut EmojiPicker, window, app)` does not touch `arg3`.
    let arg3 = func_decode::arg3_reg(img);
    let mut closures = Vec::new();
    let mut helpers = Vec::new();
    for f in matches {
        let reads_arg3 = func_decode::decode_func(img, f.0, f.1)
            .iter()
            .take(16)
            .any(|s| matches!(s.op, StepOp::MovReg { rm, .. } if rm == arg3));
        if reads_arg3 {
            closures.push(f);
        } else {
            helpers.push(f);
        }
    }
    if closures.len() != 1 || helpers.len() != 1 {
        return ToggleBurstInfo::default();
    }
    let (closure_fn, picker_fn) = (closures[0], helpers[0]);
    let offsets = extract_pane_picker_and_burst(img, closure_fn).and_then(|(picker_off, burst_off)| {
        let (intention_delta, burst_delta) = extract_picker_deltas(img, picker_fn)?;
        (picker_off.checked_add(burst_delta) == Some(burst_off))
            .then(|| (picker_off, picker_off + intention_delta, burst_off))
    });
    match offsets {
        Some((picker_off, intention_off, burst_off)) => ToggleBurstInfo {
            toggle_fn: Some(picker_fn),
            picker_off: Some(picker_off),
            intention_off: Some(intention_off),
            burst_off: Some(burst_off),
            toggle_burst_takes_picker: true,
        },
        None => ToggleBurstInfo {
            toggle_fn: Some(picker_fn),
            toggle_burst_takes_picker: true,
            ..ToggleBurstInfo::default()
        },
    }
}

/// Extracts `(picker_off, burst_off)` from `ChatPaneView::toggle_burst` (or its inlined closure).
fn extract_pane_picker_and_burst(img: &BinaryImage<'_>, pane_fn: Func) -> Option<(usize, usize)> {
    let steps = func_decode::decode_func(img, pane_fn.0, pane_fn.1);
    let arg0 = func_decode::arg0_reg(img);

    // `picker_off` is passed to `EmojiPicker::inner_mut(&mut self.picker)` right before a
    // byte load on the returned `Inner` pointer (`[ret + dirty_off]`).
    let mut picker_hits = BTreeSet::new();
    for (idx, step) in steps.iter().enumerate() {
        let StepOp::AddImm { rd, rn, imm } = step.op else {
            continue;
        };
        if is_stack_reg(img.arch, rn) || !(0x400..0x1800).contains(&imm) || imm % 8 != 0 {
            continue;
        }
        let mut arg_regs = HashSet::from([rd]);
        let mut called_inner = false;
        for next in steps[idx + 1..].iter().take(6) {
            match next.op {
                StepOp::MovReg { rd: d, rm: m } if arg_regs.contains(&m) => {
                    arg_regs.insert(d);
                }
                StepOp::Call { .. } if arg_regs.contains(&arg0) => {
                    let call_idx = idx
                        + 1
                        + steps[idx + 1..]
                            .iter()
                            .position(|s| s.va == next.va)
                            .unwrap_or(0);
                    called_inner = steps[call_idx + 1..].iter().take(4).any(|after| {
                        matches!(
                            after.op,
                            StepOp::Load {
                                base: 0,
                                offset,
                                size: 1,
                                ..
                            } if (0x100..0x800).contains(&offset)
                        )
                    });
                    break;
                }
                StepOp::Call { .. } | StepOp::Jump { .. } | StepOp::Ret => break,
                _ => {}
            }
        }
        if called_inner {
            picker_hits.insert(imm as usize);
        }
    }
    if picker_hits.len() != 1 {
        return None;
    }
    let picker_off = *picker_hits.iter().next()?;
    let burst_lo = picker_off + 0x200;
    let burst_hi = picker_off + 0x1000;

    let mut burst_hits = BTreeSet::new();
    for (idx, step) in steps.iter().enumerate() {
        match step.op {
            StepOp::Load {
                base,
                offset,
                size: 1,
                ..
            } if !is_stack_reg(img.arch, base)
                && offset > 0
                && (burst_lo..burst_hi).contains(&(offset as usize)) =>
            {
                burst_hits.insert(offset as usize);
            }
            StepOp::MovImm { reg, value }
                if img.arch == Arch::Arm64
                    && (burst_lo as u64..burst_hi as u64).contains(&value) =>
            {
                let used_by_ldrb = steps[idx + 1..].iter().take(4).any(|next| {
                    matches!(next.op, StepOp::Other)
                        && is_arm64_ldrb_reg(img, next.va, reg)
                });
                if used_by_ldrb {
                    burst_hits.insert(value as usize);
                }
            }
            _ => {}
        }
    }
    (burst_hits.len() == 1).then(|| (picker_off, *burst_hits.iter().next().unwrap()))
}

/// Extracts `(intention_delta, burst_delta)` relative to `&mut EmojiPicker` from the 3-arg
/// `EmojiPicker` search-placeholder sync helper (`2.0.101686`).
fn extract_picker_deltas(img: &BinaryImage<'_>, picker_fn: Func) -> Option<(usize, usize)> {
    let steps = func_decode::decode_func(img, picker_fn.0, picker_fn.1);
    let mut picker_regs = HashSet::from([func_decode::arg0_reg(img)]);
    let mut intention_hits = BTreeSet::new();
    let mut burst_hits = BTreeSet::new();

    for (idx, step) in steps.iter().enumerate() {
        match step.op {
            StepOp::MovReg { rd, rm } => {
                if picker_regs.contains(&rm) {
                    picker_regs.insert(rd);
                } else {
                    picker_regs.remove(&rd);
                }
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if picker_regs.contains(&base) => {
                let branches_soon = steps[idx + 1..]
                    .iter()
                    .take(4)
                    .any(|s| matches!(s.op, StepOp::CondBranch));
                if (0x20..0x200).contains(&offset) && offset % 8 == 0 && branches_soon {
                    intention_hits.insert(offset as usize);
                }
                if reg != 255 {
                    picker_regs.remove(&reg);
                }
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 1,
            } if picker_regs.contains(&base) => {
                let branches_soon = steps[idx + 1..]
                    .iter()
                    .take(2)
                    .any(|s| matches!(s.op, StepOp::CondBranch));
                if (0x200..0x1000).contains(&offset) && branches_soon {
                    burst_hits.insert(offset as usize);
                }
                if reg != 255 {
                    picker_regs.remove(&reg);
                }
            }
            StepOp::MovImm { reg, .. } | StepOp::Addr { reg, .. } | StepOp::Load { reg, .. }
                if reg != 255 =>
            {
                picker_regs.remove(&reg);
            }
            StepOp::AddImm { rd, .. } => {
                picker_regs.remove(&rd);
            }
            StepOp::Call { .. } => {
                picker_regs.retain(|&r| is_callee_saved_reg(img, r));
            }
            _ => {}
        }
    }
    if intention_hits.len() == 1 && burst_hits.len() == 1 {
        Some((
            *intention_hits.iter().next()?,
            *burst_hits.iter().next()?,
        ))
    } else {
        None
    }
}

fn is_callee_saved_reg(img: &BinaryImage<'_>, reg: u8) -> bool {
    match (img.arch, img.format) {
        (Arch::Arm64, _) => (19..=28).contains(&reg),
        (Arch::X64, BinaryFormat::Pe) => matches!(reg, 3 | 6 | 7 | 12..=15),
        (Arch::X64, _) => matches!(reg, 3 | 12..=15),
    }
}

/// Decodes ARM64 64-bit signed-offset `LDP xT1, xT2, [xN, #imm]` -> `(rn, imm)`.
fn decode_arm64_ldp_64(img: &BinaryImage<'_>, va: u64) -> Option<(u8, i64)> {
    let bytes = img.text.slice_at(va, 4)?;
    let w = u32::from_le_bytes(bytes.try_into().ok()?);
    if (w & 0xffc0_0000) != 0xa940_0000 {
        return None;
    }
    let rn = ((w >> 5) & 0x1f) as u8;
    let imm7 = ((w >> 15) & 0x7f) as i64;
    let signed = if imm7 & 0x40 != 0 { imm7 - 0x80 } else { imm7 };
    Some((rn, signed * 8))
}

/// Checks whether `va` is an ARM64 register-offset `LDRB wD, [xN, xM]` using index `rm_want`
/// on a non-stack base register `xN`.
fn is_arm64_ldrb_reg(img: &BinaryImage<'_>, va: u64, rm_want: u8) -> bool {
    let Some(bytes) = img.text.slice_at(va, 4) else {
        return false;
    };
    let Ok(arr) = <[u8; 4]>::try_from(bytes) else {
        return false;
    };
    let w = u32::from_le_bytes(arr);
    if (w & 0xffe0_0c00) != 0x3860_0800 {
        return false;
    }
    let rm = ((w >> 16) & 0x1f) as u8;
    let rn = ((w >> 5) & 0x1f) as u8;
    rm == rm_want && !is_stack_reg(Arch::Arm64, rn)
}

#[cfg(test)]
#[path = "tests_composer_offsets.rs"]
mod tests;
