//! Audio, call idle, voice join guard, and wildcard Gateway dispatch locators.

use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage};

/// Locates the shared non-generic `voice_join_guard(window, channel_id, flag, app) -> bool`
/// called at the entry of `select_voice_channel` (either via a tiny tail-jump thunk in `101081`
/// or directly across multiple `voice/joins.rs` callers in `101686`).
pub(super) fn locate_voice_join_guard(
    img: &BinaryImage<'_>,
    voice_join_funcs: &BTreeSet<(u64, u64)>,
) -> Option<u64> {
    let mut direct_counts = std::collections::BTreeMap::<u64, usize>::new();
    let mut tail_thunks = Vec::<u64>::new();
    for &(start, end) in voice_join_funcs {
        let size = end.saturating_sub(start);
        if !(0x120..=0x450).contains(&size) {
            continue;
        }
        let steps = func_decode::decode_func(img, start, end);
        for s in steps.iter().take(48) {
            let StepOp::Call { target } = s.op else {
                continue;
            };
            let Some(callee) = img.find_function(target) else {
                continue;
            };
            let csize = callee.end.saturating_sub(callee.start);
            if (8..=0x20).contains(&csize) {
                let wsteps = func_decode::decode_func(img, callee.start, callee.end);
                let has_calls = wsteps.iter().any(|ws| matches!(ws.op, StepOp::Call { .. }));
                let tail_target = wsteps.iter().rev().find_map(|ws| match ws.op {
                    StepOp::Jump { target: t } => Some(t),
                    _ => None,
                });
                if !has_calls && wsteps.len() <= 6 {
                    if let Some(inner_va) = tail_target {
                        if let Some(inner) = img.find_function(inner_va) {
                            let isize = inner.end.saturating_sub(inner.start);
                            if (0x30..=0x120).contains(&isize) {
                                tail_thunks.push(inner.start);
                                break;
                            }
                        }
                    }
                }
            } else if (0x30..=0x120).contains(&csize)
                && looks_like_voice_join_guard(img, callee.start, callee.end)
            {
                *direct_counts.entry(callee.start).or_insert(0) += 1;
                break;
            }
        }
    }
    // `2.0.101081`: `select_voice_channel` calls a tiny tail-jump thunk into `voice_join_guard`
    // as its first guard call.
    if let Some(&va) = tail_thunks.first() {
        return Some(img.va_to_rva(va));
    }
    // `2.0.101686+`: all `select_voice_channel` monomorphizations call `voice_join_guard` directly
    // as their first call (count >= 4). Exclude helpers (like `first_account`) called BY the guard.
    let multi: Vec<(u64, usize)> = direct_counts
        .into_iter()
        .filter(|&(_, cnt)| cnt >= 2)
        .collect();
    if !multi.is_empty() {
        let called_by_candidate: HashSet<u64> = multi
            .iter()
            .filter_map(|&(va, _)| img.find_function(va))
            .flat_map(|fr| func_decode::func_calls(img, fr.start, fr.end))
            .filter_map(|(_, dst)| img.find_function(dst).map(|r| r.start))
            .collect();
        let top: Vec<u64> = multi
            .iter()
            .filter(|&&(va, _)| !called_by_candidate.contains(&va))
            .map(|&(va, _)| va)
            .collect();
        if top.len() == 1 {
            return Some(img.va_to_rva(top[0]));
        }
    }
    None
}

/// Checks `voice_join_guard(window, channel_id, flag, app) -> bool`: 2..=4 direct calls (up to 8
/// on ELF x64, where it also has to keep all four arguments), at least one conditional branch
/// (short-circuit check before calling the modal helper), and normal return.
pub(super) fn looks_like_voice_join_guard(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    let steps = func_decode::decode_func(img, start, end);
    let calls = steps
        .iter()
        .filter(|s| matches!(s.op, StepOp::Call { .. }))
        .count();
    let has_branch = steps.iter().any(|s| matches!(s.op, StepOp::CondBranch));
    let has_ret = steps.iter().any(|s| matches!(s.op, StepOp::Ret));
    let sysv = img.arch == Arch::X64 && img.format == BinaryFormat::Elf;
    let max_calls = if sysv { 8 } else { 4 };
    (2..=max_calls).contains(&calls)
        && has_branch
        && has_ret
        && (!sysv || keeps_sysv_arguments(&steps))
}

fn keeps_sysv_arguments(steps: &[func_decode::Step]) -> bool {
    [7, 6, 2, 1].into_iter().all(|arg| {
        steps
            .iter()
            .take(16)
            .any(|s| matches!(s.op, StepOp::MovReg { rm, .. } if rm == arg))
    })
}

pub(super) fn locate_sound_cmd_send(
    img: &BinaryImage<'_>,
    ringtone_funcs: &BTreeSet<(u64, u64)>,
) -> Option<u64> {
    let mut first_hop = Vec::new();
    let mut seen = HashSet::new();
    for &(start, end) in ringtone_funcs {
        for s in func_decode::decode_func(img, start, end) {
            let StepOp::Call { target } = s.op else {
                continue;
            };
            if !seen.insert(target) {
                continue;
            }
            let Some(fr) = img.find_function(target) else {
                continue;
            };
            let size = fr.end.saturating_sub(fr.start);
            if (0x60..=0x260).contains(&size) && is_sound_cmd_send_fn(img, fr.start, fr.end) {
                return Some(img.va_to_rva(fr.start));
            }
            if (0x40..=0x180).contains(&size) {
                first_hop.push((fr.start, fr.end));
            }
        }
    }
    // `2.0.101686`: `call_ringing_beat` calls a small dispatch wrapper that calls `Sender::<SoundCmd>::send`.
    for (start, end) in first_hop {
        for s in func_decode::decode_func(img, start, end) {
            let StepOp::Call { target } = s.op else {
                continue;
            };
            if !seen.insert(target) {
                continue;
            }
            let Some(fr) = img.find_function(target) else {
                continue;
            };
            let size = fr.end.saturating_sub(fr.start);
            if (0x60..=0x260).contains(&size) && is_sound_cmd_send_fn(img, fr.start, fr.end) {
                return Some(img.va_to_rva(fr.start));
            }
        }
    }
    None
}

fn is_sound_cmd_send_fn(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    let steps = func_decode::decode_func(img, start, end);
    let mut cond_branches = 0usize;
    let mut has_cmd_size_imm = false;
    let mut neg1_count = 0usize;
    let mut call_targets = Vec::new();

    for s in &steps {
        match s.op {
            StepOp::CondBranch => cond_branches += 1,
            StepOp::MovImm { value, .. } if (0x60..=0x100).contains(&value) && value % 8 == 0 => {
                has_cmd_size_imm = true;
            }
            StepOp::MovImm { value, .. } if value == 0xffff_ffff || value == u64::MAX => {
                neg1_count += 1;
            }
            StepOp::Call { target } => call_targets.push(target),
            _ => {}
        }
    }
    if cond_branches < 2 || call_targets.len() < 3 {
        return false;
    }
    if has_cmd_size_imm || copies_cmd_with_rep_movsq(img, &steps) {
        return true;
    }
    // When LLVM copies `SoundCmd` (`0x70` bytes) with SIMD `ldp/stp q*` instead of `memcpy`,
    // `Sender::send` still passes `-1` (no deadline) to bounded/zero send and calls unbounded
    // send whose slot stride (`sizeof(SoundCmd) + 8 = 0x78`) appears as an immediate.
    neg1_count >= 2
        && call_targets.into_iter().any(|t| {
            img.find_function(t).is_some_and(|fr| {
                let sz = fr.end.saturating_sub(fr.start);
                (0x60..=0x200).contains(&sz)
                    && func_decode::decode_func(img, fr.start, fr.end).iter().any(|cs| {
                        matches!(
                            cs.op,
                            StepOp::MovImm { value, .. }
                                if (0x68..=0x108).contains(&value) && value % 8 == 0
                        )
                    })
            })
        })
}

fn copies_cmd_with_rep_movsq(img: &BinaryImage<'_>, steps: &[func_decode::Step]) -> bool {
    img.arch == Arch::X64
        && steps.iter().any(|s| {
            matches!(s.op, StepOp::MovImm { reg: 1, value } if (12..=32).contains(&value))
                && img
                    .read_va(s.va + u64::from(s.len), 8)
                    .is_some_and(|next| next.windows(3).any(|w| w == [0xf3, 0x48, 0xa5]))
        })
}

pub(super) fn locate_call_idle_poll(
    img: &BinaryImage<'_>,
    call_idle_funcs: &BTreeSet<(u64, u64)>,
) -> Option<u64> {
    for &(start, end) in call_idle_funcs {
        let size = end.saturating_sub(start);
        if (0x300..=0x2000).contains(&size) {
            return Some(img.va_to_rva(start));
        }
    }
    None
}

pub(super) fn locate_gateway_dispatch(
    img: &BinaryImage<'_>,
    dispatch_observer_rvas: &[u64],
) -> Option<u64> {
    if img.format == BinaryFormat::Elf {
        return super::gateway_event::locate_event_hook(img, dispatch_observer_rvas, |start, end| {
            has_wildcard_star_constant(img, start, end)
        });
    }
    for &rva in dispatch_observer_rvas {
        let va = img.base_va + rva;
        let Some(fr) = img.find_function(va) else {
            continue;
        };
        if has_wildcard_star_constant(img, fr.start, fr.end) {
            return Some(img.va_to_rva(fr.start));
        }
    }
    None
}

fn has_wildcard_star_constant(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    match img.arch {
        Arch::Arm64 => {
            let Some(bytes) = img
                .text
                .slice_at(start, end.saturating_sub(start).min(0x1000) as usize)
            else {
                return false;
            };
            let (chunks, _) = bytes.as_chunks::<4>();
            // `movz wRd, #0x2a` ('*' wildcard observer pattern check)
            chunks
                .iter()
                .any(|c| (u32::from_le_bytes(*c) & 0xffff_ffe0) == 0x5280_0540)
        }
        Arch::X64 => has_wildcard_star_x64(img, start, end),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn has_wildcard_star_x64(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind};

    let Some(bytes) = img
        .text
        .slice_at(start, end.saturating_sub(start).min(0x4000) as usize)
    else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE);
    while dec.can_decode() {
        let insn = dec.decode();
        if insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Memory
            && matches!(
                insn.op1_kind(),
                OpKind::Immediate32 | OpKind::Immediate32to64 | OpKind::Immediate8
            )
            && insn.immediate(1) == 0x2a
        {
            return true;
        }
    }
    false
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn has_wildcard_star_x64(_img: &BinaryImage<'_>, _start: u64, _end: u64) -> bool {
    false
}
