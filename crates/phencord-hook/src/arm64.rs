use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::memory::{self, TrampolinePage};
use crate::{HookError, InlineHook, Result};

const DETOUR_BYTES: usize = 16;

fn emit_u32(buf: &mut Vec<u8>, word: u32) {
    buf.extend_from_slice(&word.to_le_bytes());
}

fn emit_u64(buf: &mut Vec<u8>, value: u64) {
    buf.extend_from_slice(&value.to_le_bytes());
}

/// Emits an absolute 64-bit jump using scratch register `x16`:
/// `ldr x16, #8; br x16; .quad dest` (16 bytes).
fn emit_abs_jump(buf: &mut Vec<u8>, dest: u64) {
    emit_u32(buf, 0x5800_0050); // ldr x16, #8
    emit_u32(buf, 0xd61f_0200); // br x16
    emit_u64(buf, dest);
}

/// Emits a 4-instruction sequence loading a 64-bit immediate into `rd` (`0..=30`).
fn emit_mov_u64(buf: &mut Vec<u8>, rd: u32, val: u64) {
    let rd = rd & 0x1f;
    let hw0 = (val & 0xffff) as u32;
    let hw1 = ((val >> 16) & 0xffff) as u32;
    let hw2 = ((val >> 32) & 0xffff) as u32;
    let hw3 = ((val >> 48) & 0xffff) as u32;
    emit_u32(buf, 0xd280_0000 | (hw0 << 5) | rd); // movz xd, #hw0
    emit_u32(buf, 0xf2a0_0000 | (hw1 << 5) | rd); // movk xd, #hw1, lsl #16
    emit_u32(buf, 0xf2c0_0000 | (hw2 << 5) | rd); // movk xd, #hw2, lsl #32
    emit_u32(buf, 0xf2e0_0000 | (hw3 << 5) | rd); // movk xd, #hw3, lsl #48
}

fn sign_extend(value: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((value << shift) as i64) >> shift
}

/// Relocates a single AArch64 instruction from `pc` into `tramp`.
/// Rejects branches/loads whose target lies inside `[prologue_start, prologue_end)`.
fn relocate_insn(
    tramp: &mut Vec<u8>,
    prologue_start: u64,
    prologue_end: u64,
    pc: u64,
    word: u32,
) -> Result<()> {
    let check_not_intra_prologue = |target: u64| -> Result<()> {
        if target >= prologue_start && target < prologue_end {
            return Err(HookError::UnsupportedInstruction {
                addr: pc as usize,
                word,
            });
        }
        Ok(())
    };

    // ADRP / ADR: op[31] (1=ADRP, 0=ADR), bits[28:24] == 0b10000
    if (word & 0x1f00_0000) == 0x1000_0000 {
        let is_adrp = (word >> 31) != 0;
        let rd = word & 0x1f;
        let immlo = ((word >> 29) & 0x3) as u64;
        let immhi = ((word >> 5) & 0x7ffff) as u64;
        let imm = sign_extend((immhi << 2) | immlo, 21);
        let target = if is_adrp {
            ((pc & !0xfff) as i64).wrapping_add(imm << 12) as u64
        } else {
            (pc as i64).wrapping_add(imm) as u64
        };
        emit_mov_u64(tramp, rd, target);
        return Ok(());
    }

    // B / BL: bits[30:26] == 0b00101
    if (word & 0x7c00_0000) == 0x1400_0000 {
        let is_bl = (word >> 31) != 0;
        let imm26 = sign_extend((word & 0x03ff_ffff) as u64, 26) << 2;
        let target = (pc as i64).wrapping_add(imm26) as u64;
        check_not_intra_prologue(target)?;
        if is_bl {
            // adr x30, #20 (skip over ldr+br+quad to next instruction in trampoline)
            emit_u32(tramp, 0x1000_00be); // adr x30, #20
            emit_abs_jump(tramp, target);
        } else {
            emit_abs_jump(tramp, target);
        }
        return Ok(());
    }

    // B.cond: bits[31:24] == 0b01010100 && bit[4] == 0
    if (word & 0xff00_0010) == 0x5400_0000 {
        let cond = word & 0xf;
        let imm19 = sign_extend(((word >> 5) & 0x7ffff) as u64, 19) << 2;
        let target = (pc as i64).wrapping_add(imm19) as u64;
        check_not_intra_prologue(target)?;
        if cond >= 0xe {
            // B.AL (0xe) and B.NV (0xf) always branch unconditionally in AArch64.
            emit_abs_jump(tramp, target);
        } else {
            // Emit inverted condition jumping +20 bytes (past the 16-byte abs jump).
            let inv_cond = cond ^ 1;
            emit_u32(tramp, 0x5400_0000 | (5 << 5) | inv_cond);
            emit_abs_jump(tramp, target);
        }
        return Ok(());
    }

    // CBZ / CBNZ: bits[30:25] == 0b011010
    if (word & 0x7e00_0000) == 0x3400_0000 {
        let imm19 = sign_extend(((word >> 5) & 0x7ffff) as u64, 19) << 2;
        let target = (pc as i64).wrapping_add(imm19) as u64;
        check_not_intra_prologue(target)?;
        // Invert bit 24 (CBZ <-> CBNZ), branch +20 bytes (+5 insns) over abs jump.
        let inv = (word & 0xff00_001f) ^ (1 << 24) | (5 << 5);
        emit_u32(tramp, inv);
        emit_abs_jump(tramp, target);
        return Ok(());
    }

    // TBZ / TBNZ: bits[30:25] == 0b011011
    if (word & 0x7e00_0000) == 0x3600_0000 {
        let imm14 = sign_extend(((word >> 5) & 0x3fff) as u64, 14) << 2;
        let target = (pc as i64).wrapping_add(imm14) as u64;
        check_not_intra_prologue(target)?;
        let inv = (word & 0xfff8_001f) ^ (1 << 24) | (5 << 5);
        emit_u32(tramp, inv);
        emit_abs_jump(tramp, target);
        return Ok(());
    }

    // LDR (literal) 32-bit/64-bit GPR: bits[29:24] == 0b011000 && bit[26] == 0
    if (word & 0x3f00_0000) == 0x1800_0000 {
        let opc = (word >> 30) & 0x3;
        let rt = word & 0x1f;
        let imm19 = sign_extend(((word >> 5) & 0x7ffff) as u64, 19) << 2;
        let target = (pc as i64).wrapping_add(imm19) as u64;
        check_not_intra_prologue(target)?;
        if opc == 0 || opc == 1 {
            emit_mov_u64(tramp, 16, target);
            let ldr = if opc == 1 {
                0xf940_0200 | rt // ldr xt, [x16]
            } else {
                0xb940_0200 | rt // ldr wt, [x16]
            };
            emit_u32(tramp, ldr);
            return Ok(());
        }
        return Err(HookError::UnsupportedInstruction {
            addr: pc as usize,
            word,
        });
    }

    // LDR (literal) SIMD/FP: bits[29:24] == 0b011100
    if (word & 0x3f00_0000) == 0x1c00_0000 {
        return Err(HookError::UnsupportedInstruction {
            addr: pc as usize,
            word,
        });
    }

    // Non-PC-relative instruction: copy verbatim.
    emit_u32(tramp, word);
    Ok(())
}

fn emit_mov_reg(buf: &mut Vec<u8>, rd: u32, rm: u32) {
    // ORR Xd, XZR, Xm -> 0xaa00_03e0 | (rm << 16) | rd
    emit_u32(buf, 0xaa00_03e0 | ((rm & 0x1f) << 16) | (rd & 0x1f));
}

/// Emits instructions shifting Rust `(x0=sret, x1..x7=a0..a6)` -> ARM64 `(x8=sret, x0..x6=a0..a6)`.
fn emit_sret_rust_to_arm64(buf: &mut Vec<u8>) {
    emit_mov_reg(buf, 8, 0);
    emit_mov_reg(buf, 0, 1);
    emit_mov_reg(buf, 1, 2);
    emit_mov_reg(buf, 2, 3);
    emit_mov_reg(buf, 3, 4);
    emit_mov_reg(buf, 4, 5);
    emit_mov_reg(buf, 5, 6);
    emit_mov_reg(buf, 6, 7);
}

/// Emits instructions shifting ARM64 `(x8=sret, x0..x6=a0..a6)` -> Rust `(x0=sret, x1..x7=a0..a6)`.
fn emit_sret_arm64_to_rust(buf: &mut Vec<u8>) {
    emit_mov_reg(buf, 7, 6);
    emit_mov_reg(buf, 6, 5);
    emit_mov_reg(buf, 5, 4);
    emit_mov_reg(buf, 4, 3);
    emit_mov_reg(buf, 3, 2);
    emit_mov_reg(buf, 2, 1);
    emit_mov_reg(buf, 1, 0);
    emit_mov_reg(buf, 0, 8);
}

/// Allocates a permanent executable thunk wrapping an ARM64 `x8`-sret function `target`
/// so Rust can call it as `extern "C" fn(sret: *mut T, a0, a1, ..., a6)`.
pub fn make_sret_caller(target: usize) -> Result<usize> {
    let mut code = Vec::with_capacity(64);
    emit_sret_rust_to_arm64(&mut code);
    emit_abs_jump(&mut code, target as u64);
    let page = TrampolinePage::from_code(&code)?;
    let ptr = page.as_ptr() as usize;
    std::mem::forget(page);
    Ok(ptr)
}

/// Installs an AArch64 inline detour at `target`, optionally publishing the trampoline into `slot`
/// with `Ordering::Release` before patching.
///
/// # Safety
/// `target` must be a valid 4-byte-aligned function entry with matching ABI to `detour`.
pub unsafe fn attach_with_slot(
    target: usize,
    detour: usize,
    slot: Option<&AtomicUsize>,
) -> Result<InlineHook> {
    unsafe { attach_inner(target, detour, false, slot) }
}

/// Installs an AArch64 indirect-return (`x8` sret) inline detour at `target`, optionally publishing
/// the trampoline into `slot` with `Ordering::Release` before patching.
///
/// # Safety
/// `target` must be a valid 4-byte-aligned sret-returning function entry with matching ABI to `detour`.
pub unsafe fn attach_sret_with_slot(
    target: usize,
    detour: usize,
    slot: Option<&AtomicUsize>,
) -> Result<InlineHook> {
    unsafe { attach_inner(target, detour, true, slot) }
}

unsafe fn attach_inner(
    target: usize,
    detour: usize,
    sret: bool,
    slot: Option<&AtomicUsize>,
) -> Result<InlineHook> {
    if !target.is_multiple_of(4) {
        return Err(HookError::InvalidTarget { addr: target });
    }

    let mut original = vec![0u8; DETOUR_BYTES];
    unsafe {
        std::ptr::copy_nonoverlapping(target as *const u8, original.as_mut_ptr(), DETOUR_BYTES);
    }

    let prologue_start = target as u64;
    let prologue_end = (target + DETOUR_BYTES) as u64;
    let mut tramp_code = Vec::with_capacity(160);
    if sret {
        emit_sret_rust_to_arm64(&mut tramp_code);
    }
    for idx in 0..4 {
        let off = idx * 4;
        let word = u32::from_le_bytes(original[off..off + 4].try_into().unwrap());
        relocate_insn(
            &mut tramp_code,
            prologue_start,
            prologue_end,
            (target + off) as u64,
            word,
        )?;
    }
    emit_abs_jump(&mut tramp_code, (target + DETOUR_BYTES) as u64);

    let trampoline = TrampolinePage::from_code(&tramp_code)?;

    let (jump_dest, entry_thunk) = if sret {
        let mut entry = Vec::with_capacity(64);
        emit_sret_arm64_to_rust(&mut entry);
        emit_abs_jump(&mut entry, detour as u64);
        let page = TrampolinePage::from_code(&entry)?;
        let addr = page.as_ptr() as usize;
        (addr, Some(page))
    } else {
        (detour, None)
    };

    let mut patch = Vec::with_capacity(DETOUR_BYTES);
    emit_abs_jump(&mut patch, jump_dest as u64);
    debug_assert_eq!(patch.len(), DETOUR_BYTES);

    if let Some(s) = slot {
        s.store(trampoline.as_ptr() as usize, Ordering::Release);
    }

    // SAFETY: Caller guarantees `target` is a valid executable function entry covering `DETOUR_BYTES`.
    if let Err(err) = unsafe { memory::write_code(target, &patch) } {
        let mut cur = [0u8; DETOUR_BYTES];
        // SAFETY: `target` remains readable code memory (just read into `original`).
        unsafe {
            std::ptr::copy_nonoverlapping(target as *const u8, cur.as_mut_ptr(), DETOUR_BYTES);
        }
        if cur.as_slice() != original.as_slice() {
            // Target was overwritten before a post-write protection restore failed; attempt rollback.
            // SAFETY: Restoring original prologue bytes at the validated hook target.
            let _ = unsafe { memory::write_code(target, &original) };
            // SAFETY: Re-reading `target` to verify whether rollback restored the original prologue.
            unsafe {
                std::ptr::copy_nonoverlapping(target as *const u8, cur.as_mut_ptr(), DETOUR_BYTES);
            }
        }
        if cur.as_slice() == original.as_slice() {
            if let Some(s) = slot {
                s.store(0, Ordering::Release);
            }
        } else {
            // Target still jumps to `detour` / `entry_thunk`; keep `slot` published and leak the
            // executable pages so concurrent callers never jump into freed memory or a null slot.
            std::mem::forget(trampoline);
            std::mem::forget(entry_thunk);
        }
        return Err(err);
    }

    Ok(InlineHook {
        target,
        original,
        trampoline: ManuallyDrop::new(trampoline),
        entry_thunk: entry_thunk.map(ManuallyDrop::new),
        detached: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_intra_prologue_branches() {
        let base = 0x1000_0000u64;
        let end = base + DETOUR_BYTES as u64;
        let mut tramp = Vec::new();

        // `b +8` at base -> target = base + 8 (inside [base, base + 16))
        let b_intra = 0x1400_0002u32;
        assert!(matches!(
            relocate_insn(&mut tramp, base, end, base, b_intra),
            Err(HookError::UnsupportedInstruction { .. })
        ));

        // `bl +4` at base -> target = base + 4 (inside prologue)
        let bl_intra = 0x9400_0001u32;
        assert!(matches!(
            relocate_insn(&mut tramp, base, end, base, bl_intra),
            Err(HookError::UnsupportedInstruction { .. })
        ));

        // `b.eq +8` at base -> target = base + 8 (inside prologue)
        let bcond_intra = 0x5400_0040u32;
        assert!(matches!(
            relocate_insn(&mut tramp, base, end, base, bcond_intra),
            Err(HookError::UnsupportedInstruction { .. })
        ));

        // `cbz x0, +8` at base -> target = base + 8 (inside prologue)
        let cbz_intra = 0xb400_0040u32;
        assert!(matches!(
            relocate_insn(&mut tramp, base, end, base, cbz_intra),
            Err(HookError::UnsupportedInstruction { .. })
        ));

        // `tbz x0, #0, +8` at base -> target = base + 8 (inside prologue)
        let tbz_intra = 0x3600_0040u32;
        assert!(matches!(
            relocate_insn(&mut tramp, base, end, base, tbz_intra),
            Err(HookError::UnsupportedInstruction { .. })
        ));

        // Branch outside prologue (`b +0x40`) must succeed.
        let b_out = 0x1400_0010u32;
        assert!(relocate_insn(&mut tramp, base, end, base, b_out).is_ok());
    }

    #[test]
    fn b_al_and_b_nv_emit_unconditional_jump() {
        let base = 0x1000_0000u64;
        let end = base + DETOUR_BYTES as u64;

        for cond in [0xeu32, 0xfu32] {
            let mut tramp = Vec::new();
            // `b.{al,nv} +0x40` (imm19 = 16 -> 16 << 5 = 0x200)
            let word = 0x5400_0200 | cond;
            relocate_insn(&mut tramp, base, end, base, word).unwrap();
            // Must be a pure 16-byte unconditional abs jump (`ldr x16, #8; br x16; .quad dest`),
            // NOT a 20-byte inverted conditional branch!
            assert_eq!(tramp.len(), 16);
            assert_eq!(u32::from_le_bytes(tramp[0..4].try_into().unwrap()), 0x5800_0050);
            assert_eq!(u32::from_le_bytes(tramp[4..8].try_into().unwrap()), 0xd61f_0200);
            assert_eq!(
                u64::from_le_bytes(tramp[8..16].try_into().unwrap()),
                base + 0x40
            );
        }
    }

    static ORIG_OUTLINED_SRET: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn detour_outlined_sret(
        out: *mut [u64; 4],
        a: u64,
        b: u64,
    ) -> *mut [u64; 4] {
        let orig: unsafe extern "C" fn(*mut [u64; 4], u64, u64) -> *mut [u64; 4] =
            unsafe { std::mem::transmute(ORIG_OUTLINED_SRET.load(Ordering::Acquire)) };
        unsafe {
            orig(out, a + 10, b + 20);
            (*out)[3] += 1;
        }
        out
    }

    #[test]
    fn attach_sret_relocates_outlined_prologue_bl_cleanly() {
        // Target mimics LLVM's outlined prologue (`mov x4, x30; bl helper; mov x30, x4; stp x29, x30`).
        let insns: &[u32] = &[
            0xaa1e_03e4, // 0x00: mov x4, x30
            0x9400_000f, // 0x04: bl +0x3c -> 0x40 (outlined helper)
            0xaa04_03fe, // 0x08: mov x30, x4
            0xa901_7bfd, // 0x0c: stp x29, x30, [sp, #0x10]
            0x9100_43fd, // 0x10: add x29, sp, #0x10
            0x8b01_0009, // 0x14: add x9, x0, x1
            0xa900_0109, // 0x18: stp x9, x0, [x8]
            0xa901_4d01, // 0x1c: stp x1, x19, [x8, #0x10]
            0xaa08_03e0, // 0x20: mov x0, x8
            0xa941_7bfd, // 0x24: ldp x29, x30, [sp, #0x10]
            0xa8c2_4ff4, // 0x28: ldp x20, x19, [sp], #0x20
            0xd65f_03c0, // 0x2c: ret
            0xd503_201f, // 0x30: nop
            0xd503_201f, // 0x34: nop
            0xd503_201f, // 0x38: nop
            0xd503_201f, // 0x3c: nop
            // 0x40: outlined callee-save helper
            0xa9be_4ff4, // 0x40: stp x20, x19, [sp, #-0x20]!
            0xd280_0853, // 0x44: mov x19, #0x42
            0xd65f_03c0, // 0x48: ret
        ];
        let mut code = Vec::with_capacity(insns.len() * 4);
        for &w in insns {
            emit_u32(&mut code, w);
        }
        let page = TrampolinePage::from_code(&code).expect("alloc outlined target page");
        let target = page.as_ptr() as usize;
        let caller = make_sret_caller(target).expect("make_sret_caller");
        let call_fn: unsafe extern "C" fn(*mut [u64; 4], u64, u64) -> *mut [u64; 4] =
            unsafe { std::mem::transmute(caller) };

        let mut out = [0u64; 4];
        unsafe { call_fn(&mut out, 3, 5) };
        assert_eq!(out, [8, 3, 5, 0x42]);

        ORIG_OUTLINED_SRET.store(0, Ordering::Release);
        {
            let _hook = unsafe {
                InlineHook::attach_sret_into(
                    target,
                    detour_outlined_sret as *const () as usize,
                    &ORIG_OUTLINED_SRET,
                )
                .expect("attach_sret_into on outlined prologue")
            };
            let mut hooked_out = [0u64; 4];
            unsafe { call_fn(&mut hooked_out, 3, 5) };
            assert_eq!(hooked_out, [38, 13, 25, 0x43]);
        }
        let mut restored = [0u64; 4];
        unsafe { call_fn(&mut restored, 3, 5) };
        assert_eq!(restored, [8, 3, 5, 0x42]);
    }
}
