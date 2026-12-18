use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use crate::memory::{self, TrampolinePage};
use crate::{HookError, InlineHook, Result};

/// 14-byte absolute jump: `jmp qword ptr [rip + 0]; .quad dest`
const DETOUR_BYTES: usize = 14;

fn emit_abs_jump(buf: &mut Vec<u8>, dest: u64) {
    buf.extend_from_slice(&[0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
    buf.extend_from_slice(&dest.to_le_bytes());
}

/// Emits a 19-byte register- and flag-preserving `jmp qword ptr [abs_slot]` (`push rax; movabs
/// rax, slot; mov rax, [rax]; xchg [rsp], rax; ret`) for trampolines >2 GiB from `slot`.
fn emit_far_indirect_jmp(buf: &mut Vec<u8>, slot_addr: u64) {
    buf.push(0x50); // push rax
    buf.extend_from_slice(&[0x48, 0xb8]); // movabs rax, slot_addr
    buf.extend_from_slice(&slot_addr.to_le_bytes());
    buf.extend_from_slice(&[0x48, 0x8b, 0x00]); // mov rax, qword ptr [rax]
    buf.extend_from_slice(&[0x48, 0x87, 0x04, 0x24]); // xchg qword ptr [rsp], rax
    buf.push(0xc3); // ret
}

/// Emits a 26-byte register-, flag-, and stack-frame-preserving `call qword ptr [abs_slot]`
/// (`call +2; jmp short +0x13; <19-byte indirect jmp>`) for trampolines >2 GiB from `slot`.
fn emit_far_indirect_call(buf: &mut Vec<u8>, slot_addr: u64) {
    buf.extend_from_slice(&[0xe8, 0x02, 0x00, 0x00, 0x00]); // call +2 (pushes +0x05)
    buf.extend_from_slice(&[0xeb, 0x13]); // jmp short +0x13 (lands at +0x1a after return)
    emit_far_indirect_jmp(buf, slot_addr);
}

/// Emits a RIP-relative indirect `call`/`jmp qword ptr [rip+disp32]` (`ff 15` / `ff 25`) directly
/// when `slot_addr` is within ±2 GiB of `tramp_base`, or falls back to a register/flag/stack-safe
/// absolute-slot thunk when farther than ±2 GiB.
fn emit_rip_indirect_branch(
    buf: &mut Vec<u8>,
    is_call: bool,
    slot_addr: u64,
    tramp_base: Option<u64>,
) {
    if let Some(base) = tramp_base {
        let next_rip = (base as i128) + (buf.len() as i128) + 6;
        let disp = (slot_addr as i128) - next_rip;
        if let Ok(disp32) = i32::try_from(disp) {
            buf.push(0xff);
            buf.push(if is_call { 0x15 } else { 0x25 });
            buf.extend_from_slice(&disp32.to_le_bytes());
            return;
        }
    }
    if is_call {
        emit_far_indirect_call(buf, slot_addr);
    } else {
        emit_far_indirect_jmp(buf, slot_addr);
    }
}

fn gpr64_encoding(reg: Register) -> Option<(u8, u8)> {
    // Returns `(rex_b, low3)` for `movabs r64, imm64` (`48/49 B8+low3 imm64`).
    Some(match reg {
        Register::RAX => (0x48, 0),
        Register::RCX => (0x48, 1),
        Register::RDX => (0x48, 2),
        Register::RBX => (0x48, 3),
        Register::RSP => (0x48, 4),
        Register::RBP => (0x48, 5),
        Register::RSI => (0x48, 6),
        Register::RDI => (0x48, 7),
        Register::R8 => (0x49, 0),
        Register::R9 => (0x49, 1),
        Register::R10 => (0x49, 2),
        Register::R11 => (0x49, 3),
        Register::R12 => (0x49, 4),
        Register::R13 => (0x49, 5),
        Register::R14 => (0x49, 6),
        Register::R15 => (0x49, 7),
        _ => return None,
    })
}

fn jcc_short_opcode(m: Mnemonic) -> Option<u8> {
    Some(match m {
        Mnemonic::Jo => 0x70,
        Mnemonic::Jno => 0x71,
        Mnemonic::Jb => 0x72,
        Mnemonic::Jae => 0x73,
        Mnemonic::Je => 0x74,
        Mnemonic::Jne => 0x75,
        Mnemonic::Jbe => 0x76,
        Mnemonic::Ja => 0x77,
        Mnemonic::Js => 0x78,
        Mnemonic::Jns => 0x79,
        Mnemonic::Jp => 0x7a,
        Mnemonic::Jnp => 0x7b,
        Mnemonic::Jl => 0x7c,
        Mnemonic::Jge => 0x7d,
        Mnemonic::Jle => 0x7e,
        Mnemonic::Jg => 0x7f,
        _ => return None,
    })
}

/// Relocates stolen x86-64 prologue bytes into `tramp_code` (excluding the final jump back).
#[cfg(test)]
pub(crate) fn relocate_prologue(target: u64, probe: &[u8]) -> Result<(usize, Vec<u8>)> {
    relocate_prologue_at(target, probe, None)
}

/// Relocates stolen x86-64 prologue bytes into `tramp_code`, optionally using `tramp_base` to
/// re-encode RIP-relative GOT-indirect `call`/`jmp [rip+disp32]` within ±2 GiB in place.
pub(crate) fn relocate_prologue_at(
    target: u64,
    probe: &[u8],
    tramp_base: Option<u64>,
) -> Result<(usize, Vec<u8>)> {
    let mut decoder = Decoder::with_ip(64, probe, target, DecoderOptions::NONE);
    let mut stolen = 0usize;
    let mut insns = Vec::new();
    while stolen < DETOUR_BYTES {
        let insn = decoder.decode();
        if insn.is_invalid() || insn.len() == 0 {
            return Err(HookError::InvalidTarget {
                addr: target as usize,
            });
        }
        insns.push(insn);
        stolen += insn.len();
    }

    let mut tramp_code = Vec::with_capacity(stolen + 96);

    for insn in &insns {
        let offset = (insn.ip() - target) as usize;
        let raw = &probe[offset..offset + insn.len()];
        if insn.is_ip_rel_memory_operand() {
            if insn.mnemonic() == Mnemonic::Lea && insn.op0_kind() == OpKind::Register {
                if let Some((rex, low3)) = gpr64_encoding(insn.op0_register()) {
                    let abs_addr = insn.ip_rel_memory_address();
                    tramp_code.push(rex);
                    tramp_code.push(0xb8 + low3);
                    tramp_code.extend_from_slice(&abs_addr.to_le_bytes());
                    continue;
                }
            }
            if matches!(insn.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
                && insn.op0_kind() == OpKind::Memory
                && insn.memory_base() == Register::RIP
                && insn.memory_index() == Register::None
            {
                let slot_addr = insn.ip_rel_memory_address();
                emit_rip_indirect_branch(
                    &mut tramp_code,
                    insn.mnemonic() == Mnemonic::Call,
                    slot_addr,
                    tramp_base,
                );
                continue;
            }
            return Err(HookError::UnsupportedInstruction {
                addr: insn.ip() as usize,
                word: u32::from_le_bytes([
                    raw[0],
                    *raw.get(1).unwrap_or(&0),
                    *raw.get(2).unwrap_or(&0),
                    *raw.get(3).unwrap_or(&0),
                ]),
            });
        }
        if insn.op0_kind() == OpKind::NearBranch64 {
            let dest = insn.near_branch64();
            if dest >= target && dest < target + stolen as u64 {
                return Err(HookError::UnsupportedInstruction {
                    addr: insn.ip() as usize,
                    word: raw[0] as u32,
                });
            }
            match insn.mnemonic() {
                Mnemonic::Jmp => emit_abs_jump(&mut tramp_code, dest),
                Mnemonic::Call => {
                    // call qword ptr [rip + 2]; jmp short +8; .quad dest
                    tramp_code.extend_from_slice(&[0xff, 0x15, 0x02, 0x00, 0x00, 0x00, 0xeb, 0x08]);
                    tramp_code.extend_from_slice(&dest.to_le_bytes());
                }
                other => {
                    if let Some(jcc_op) = jcc_short_opcode(other) {
                        // jcc short +2; jmp short +14; jmp qword ptr [rip+0]; .quad dest
                        tramp_code.extend_from_slice(&[jcc_op, 0x02, 0xeb, 0x0e]);
                        emit_abs_jump(&mut tramp_code, dest);
                    } else {
                        return Err(HookError::UnsupportedInstruction {
                            addr: insn.ip() as usize,
                            word: raw[0] as u32,
                        });
                    }
                }
            }
        } else {
            tramp_code.extend_from_slice(raw);
        }
    }

    emit_abs_jump(&mut tramp_code, target + stolen as u64);
    Ok((stolen, tramp_code))
}

/// Installs an x86-64 inline detour at `target`, optionally publishing the trampoline into `slot`
/// with `Ordering::Release` before patching.
///
/// # Safety
/// `target` must be a valid function entry with matching ABI to `detour`.
pub unsafe fn attach_with_slot(
    target: usize,
    detour: usize,
    slot: Option<&AtomicUsize>,
) -> Result<InlineHook> {
    let mut probe = [0u8; 32];
    unsafe {
        std::ptr::copy_nonoverlapping(target as *const u8, probe.as_mut_ptr(), probe.len());
    }

    let mut stolen = 0usize;
    let trampoline = TrampolinePage::from_builder_near(target, 512, |tramp_va| {
        let (n, code) = relocate_prologue_at(target as u64, &probe, Some(tramp_va as u64))?;
        stolen = n;
        Ok(code)
    })?;
    let original = probe[..stolen].to_vec();
    unsafe { install_entry_patch(target, detour, slot, trampoline, original) }
}

unsafe fn install_entry_patch(
    target: usize,
    detour: usize,
    slot: Option<&AtomicUsize>,
    trampoline: TrampolinePage,
    original: Vec<u8>,
) -> Result<InlineHook> {
    let stolen = original.len();

    let mut patch = Vec::with_capacity(stolen);
    emit_abs_jump(&mut patch, detour as u64);
    patch.resize(stolen, 0x90);

    if let Some(s) = slot {
        s.store(trampoline.as_ptr() as usize, Ordering::Release);
    }

    // SAFETY: Caller guarantees `target` is a valid executable function entry covering `stolen` bytes.
    if let Err(err) = unsafe { memory::write_code(target, &patch) } {
        let mut cur = vec![0u8; stolen];
        // SAFETY: `target` remains readable code memory covering `stolen` bytes (just read above).
        unsafe {
            std::ptr::copy_nonoverlapping(target as *const u8, cur.as_mut_ptr(), stolen);
        }
        if cur != original {
            // Target was overwritten before a post-write protection restore failed; attempt rollback.
            // SAFETY: Restoring original prologue bytes at the validated hook target.
            let _ = unsafe { memory::write_code(target, &original) };
            // SAFETY: Re-reading `target` to verify whether rollback restored the original prologue.
            unsafe {
                std::ptr::copy_nonoverlapping(target as *const u8, cur.as_mut_ptr(), stolen);
            }
        }
        if cur == original {
            if let Some(s) = slot {
                s.store(0, Ordering::Release);
            }
        } else {
            // Target still jumps to `detour`; keep `slot` published and leak the trampoline page
            // so concurrent callers never jump into freed memory or dereference a zeroed slot.
            std::mem::forget(trampoline);
        }
        return Err(err);
    }

    Ok(InlineHook {
        target,
        original,
        trampoline: ManuallyDrop::new(trampoline),
        entry_thunk: None,
        detached: false,
    })
}

const RED_ZONE: usize = 128;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MidContext {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub rflags: u64,
}

impl MidContext {
    pub fn rsp(&self) -> u64 {
        std::ptr::from_ref(self) as u64 + size_of::<Self>() as u64 + RED_ZONE as u64
    }
}

pub type MidHandler = extern "sysv64" fn(&mut MidContext);

fn emit_mid_stub(buf: &mut Vec<u8>, handler: u64) {
    buf.extend_from_slice(&[0x48, 0x8d, 0x64, 0x24, 0x80]);
    buf.push(0x9c);
    for reg in [0x50, 0x51, 0x52, 0x53, 0x55, 0x56, 0x57] {
        buf.push(reg);
    }
    for reg in 0x50..=0x57 {
        buf.extend_from_slice(&[0x41, reg]);
    }
    buf.extend_from_slice(&[0x48, 0x89, 0xe7]);
    buf.extend_from_slice(&[0x48, 0x89, 0xe3]);
    buf.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]);
    buf.extend_from_slice(&[0x48, 0x81, 0xec, 0x00, 0x02, 0x00, 0x00]);
    buf.extend_from_slice(&[0x48, 0x0f, 0xae, 0x04, 0x24]);
    buf.push(0xfc);
    buf.extend_from_slice(&[0x48, 0xb8]);
    buf.extend_from_slice(&handler.to_le_bytes());
    buf.extend_from_slice(&[0xff, 0xd0]);
    buf.extend_from_slice(&[0x48, 0x0f, 0xae, 0x0c, 0x24]);
    buf.extend_from_slice(&[0x48, 0x89, 0xdc]);
    for reg in (0x58..=0x5f).rev() {
        buf.extend_from_slice(&[0x41, reg]);
    }
    for reg in [0x5f, 0x5e, 0x5d, 0x5b, 0x5a, 0x59, 0x58] {
        buf.push(reg);
    }
    buf.push(0x9d);
    buf.extend_from_slice(&[0x48, 0x8d, 0xa4, 0x24, 0x80, 0x00, 0x00, 0x00]);
}

/// # Safety
/// `target` must be a valid function entry; `handler` must be sound to run on its registers.
pub unsafe fn attach_mid_with_slot(
    target: usize,
    handler: MidHandler,
    slot: Option<&AtomicUsize>,
) -> Result<InlineHook> {
    if target == 0 {
        return Err(HookError::InvalidTarget { addr: target });
    }
    let mut probe = [0u8; 32];
    unsafe {
        std::ptr::copy_nonoverlapping(target as *const u8, probe.as_mut_ptr(), probe.len());
    }

    let mut stolen = 0usize;
    let trampoline = TrampolinePage::from_builder_near(target, 1024, |tramp_va| {
        let mut code = Vec::with_capacity(256);
        emit_mid_stub(&mut code, handler as usize as u64);
        let relocated_va = tramp_va as u64 + code.len() as u64;
        let (n, relocated) = relocate_prologue_at(target as u64, &probe, Some(relocated_va))?;
        stolen = n;
        code.extend_from_slice(&relocated);
        Ok(code)
    })?;
    let original = probe[..stolen].to_vec();
    let entry = trampoline.as_ptr() as usize;

    unsafe { install_entry_patch(target, entry, slot, trampoline, original) }
}

#[cfg(test)]
#[path = "x64_tests.rs"]
mod tests;
