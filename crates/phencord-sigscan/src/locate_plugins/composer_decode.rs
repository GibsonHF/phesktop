//! Instruction-shape helpers shared by the line-free composer, picker, reaction, and hover-bar
//! locators (`composer_hooks`).

use std::collections::HashSet;

use super::telemetry::state_byte_offset;
use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

pub(super) type Func = (u64, u64);

pub(super) fn size(f: Func) -> u64 {
    f.1.saturating_sub(f.0)
}

pub(super) fn read_u64(img: &BinaryImage<'_>, va: u64) -> Option<u64> {
    let bytes = img.read_va(va, 8)?;
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}

pub(super) fn read_ptr(img: &BinaryImage<'_>, va: u64) -> Option<u64> {
    if let Some(rel) = img.relocs.iter().find(|r| r.va == va) {
        return Some(rel.target_va);
    }
    img.decode_pointer(read_u64(img, va)?)
}

/// Checks whether `vtable_va` is a Rust `Future` vtable `[drop_fn, size, align, poll_fn]` and
/// returns `poll_fn` when valid.
pub(super) fn future_poll_from_vtable(img: &BinaryImage<'_>, vtable_va: u64) -> Option<u64> {
    if !vtable_va.is_multiple_of(8) {
        return None;
    }
    let drop_fn = read_ptr(img, vtable_va)?;
    let obj_size = read_u64(img, vtable_va.checked_add(8)?)?;
    let align = read_u64(img, vtable_va.checked_add(16)?)?;
    let poll_fn = read_ptr(img, vtable_va.checked_add(24)?)?;
    let text_lo = img.text.va;
    let text_hi = text_lo.saturating_add(img.text.bytes.len() as u64);
    let in_text = |va: u64| va >= text_lo && va < text_hi;
    if in_text(drop_fn)
        && in_text(poll_fn)
        && (0x100..=0x4000).contains(&obj_size)
        && align == 8
    {
        Some(poll_fn)
    } else {
        None
    }
}

/// Decodes the first state-byte load of a `Future::poll(sret, self, cx)` including large ARM64
/// split offsets (`add xM, x0, #0x1000; ldrb wN, [xM, #0x64a]`).
pub(super) fn picker_state_byte_offset(img: &BinaryImage<'_>, start: u64, end: u64) -> Option<u32> {
    if let Some(off) = state_byte_offset(img, start, end, true) {
        return Some(off);
    }
    if img.arch != Arch::Arm64 {
        return None;
    }
    let steps = func_decode::decode_func(img, start, end.min(start.saturating_add(160)));
    let mut offsets: [Option<i64>; 32] = [None; 32];
    offsets[0] = Some(0);
    for step in steps.iter().take(36) {
        match step.op {
            StepOp::AddImm { rd, rn, imm } if (rd as usize) < 32 && (rn as usize) < 32 => {
                offsets[rd as usize] = offsets[rn as usize].and_then(|b| b.checked_add(imm));
            }
            StepOp::MovReg { rd, rm } if (rd as usize) < 32 && (rm as usize) < 32 => {
                offsets[rd as usize] = offsets[rm as usize];
            }
            StepOp::Load {
                base,
                offset,
                size: 1,
                ..
            } if (base as usize) < 32 => {
                if let Some(total) = offsets[base as usize].and_then(|b| b.checked_add(offset)) {
                    if total > 0 && total < 0x1_0000 {
                        return u32::try_from(total).ok();
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Checks whether `bytes` compare the integer return register (`x0`/`w0` or `rax`/`eax`) to `4`.
pub(super) fn compares_return_reg_to_4(arch: Arch, start: u64, bytes: &[u8]) -> bool {
    match arch {
        Arch::Arm64 => bytes.as_chunks::<4>().0.iter().any(|w| {
            // `cmp x0, #4` (`subs xzr, x0, #4`) = 0xf100_101f or `cmp w0, #4` = 0x7100_101f.
            matches!(u32::from_le_bytes(*w), 0xf100_101f | 0x7100_101f)
        }),
        Arch::X64 => compares_rax_to_4_x64(start, bytes),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn compares_rax_to_4_x64(start: u64, bytes: &[u8]) -> bool {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

    Decoder::with_ip(64, bytes, start, DecoderOptions::NONE)
        .into_iter()
        .any(|insn| {
            insn.mnemonic() == Mnemonic::Cmp
                && insn.op_count() == 2
                && insn.op0_kind() == OpKind::Register
                && matches!(insn.op0_register(), Register::RAX | Register::EAX)
                && matches!(
                    insn.op1_kind(),
                    OpKind::Immediate8to64 | OpKind::Immediate8to32 | OpKind::Immediate8
                )
                && insn.immediate(1) == 4
        })
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn compares_rax_to_4_x64(_start: u64, _bytes: &[u8]) -> bool {
    false
}

/// Checks whether `f` directly references any address in `targets` (including RIP-relative XMM
/// loads such as `movups xmm0, [rip + disp]` on x86-64).
pub(super) fn func_refs_target(img: &BinaryImage<'_>, f: Func, targets: &HashSet<u64>) -> bool {
    match img.arch {
        Arch::Arm64 => func_decode::decode_func(img, f.0, f.1)
            .into_iter()
            .any(|s| matches!(s.op, StepOp::Addr { target, .. } if targets.contains(&target))),
        Arch::X64 => func_refs_rip_target_x64(img, f, targets),
    }
}

/// Like [`func_refs_target`], plus 1-hop tiny (`<= 24`-byte) ARM64 outlined address-loader stubs.
pub(super) fn func_refs_target_or_outlined(
    img: &BinaryImage<'_>,
    f: Func,
    targets: &HashSet<u64>,
) -> bool {
    if func_refs_target(img, f, targets) {
        return true;
    }
    if img.arch != Arch::Arm64 {
        return false;
    }
    for (_, dst) in func_decode::func_calls(img, f.0, f.1) {
        if let Some(range) = img.find_function(dst) {
            if size((range.start, range.end)) <= 24
                && func_refs_target(img, (range.start, range.end), targets)
            {
                return true;
            }
        }
    }
    false
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn func_refs_rip_target_x64(img: &BinaryImage<'_>, f: Func, targets: &HashSet<u64>) -> bool {
    use iced_x86::{Decoder, DecoderOptions, Register};
    let Some(bytes) = img.text.slice_at(f.0, size(f) as usize) else {
        return false;
    };
    Decoder::with_ip(64, bytes, f.0, DecoderOptions::NONE)
        .into_iter()
        .any(|insn| {
            insn.is_ip_rel_memory_operand()
                && insn.memory_base() == Register::RIP
                && targets.contains(&insn.ip_rel_memory_address())
        })
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn func_refs_rip_target_x64(_img: &BinaryImage<'_>, _f: Func, _targets: &HashSet<u64>) -> bool {
    false
}
