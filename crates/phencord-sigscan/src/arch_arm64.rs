use std::collections::HashSet;

use crate::image::{CodeRef, Section};

#[inline]
fn sign_extend(val: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((val << shift) as i64) >> shift
}

/// Decoded AArch64 instructions relevant to reference and layout scanning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arm64Insn {
    Adrp { rd: u8, page: u64 },
    Adr { rd: u8, target: u64 },
    AddImm { rd: u8, rn: u8, imm: u64 },
    LdrImm { rt: u8, rn: u8, offset: u64, size: u8 },
    StrImm { rt: u8, rn: u8, offset: u64, size: u8 },
    Bl { target: u64 },
    B { target: u64 },
    Ret,
    Other,
}

#[inline]
pub fn decode_insn(pc: u64, word: u32) -> Arm64Insn {
    // ADRP / ADR: bits[28:24] == 0b10000
    if (word & 0x1f00_0000) == 0x1000_0000 {
        let rd = (word & 0x1f) as u8;
        let immlo = ((word >> 29) & 0x3) as u64;
        let immhi = ((word >> 5) & 0x7ffff) as u64;
        let imm = sign_extend((immhi << 2) | immlo, 21);
        return if (word >> 31) != 0 {
            Arm64Insn::Adrp {
                rd,
                page: ((pc & !0xfff) as i64).wrapping_add(imm << 12) as u64,
            }
        } else {
            Arm64Insn::Adr {
                rd,
                target: (pc as i64).wrapping_add(imm) as u64,
            }
        };
    }

    // ADD (immediate, 64-bit): bits[31:23] == 0b100100010 (sf=1, op=0, S=0, 100010)
    if (word & 0xff80_0000) == 0x9100_0000 {
        let shift = ((word >> 22) & 1) * 12;
        let imm12 = ((word >> 10) & 0xfff) as u64;
        let rn = ((word >> 5) & 0x1f) as u8;
        let rd = (word & 0x1f) as u8;
        return Arm64Insn::AddImm {
            rd,
            rn,
            imm: imm12 << shift,
        };
    }

    // LDR/STR unsigned immediate (32-bit or 64-bit): bits[29:24] == 0b111001
    if (word & 0x3f00_0000) == 0x3900_0000 {
        let size_code = (word >> 30) & 3;
        let opc = (word >> 22) & 3;
        let imm12 = ((word >> 10) & 0xfff) as u64;
        let rn = ((word >> 5) & 0x1f) as u8;
        let rt = (word & 0x1f) as u8;
        let byte_size = 1u8 << size_code;
        let offset = imm12 * (byte_size as u64);
        if opc == 1 {
            return Arm64Insn::LdrImm {
                rt,
                rn,
                offset,
                size: byte_size,
            };
        } else if opc == 0 {
            return Arm64Insn::StrImm {
                rt,
                rn,
                offset,
                size: byte_size,
            };
        }
    }

    // BL / B: bits[30:26] == 0b00101
    if (word & 0x7c00_0000) == 0x1400_0000 {
        let imm26 = sign_extend((word & 0x03ff_ffff) as u64, 26) << 2;
        let target = (pc as i64).wrapping_add(imm26) as u64;
        return if (word >> 31) != 0 {
            Arm64Insn::Bl { target }
        } else {
            Arm64Insn::B { target }
        };
    }

    if word == 0xd65f_03c0 {
        return Arm64Insn::Ret;
    }

    Arm64Insn::Other
}

/// Scans `code` for `ADRP+ADD`, `ADRP+LDR`, and `ADR` references to any address in `targets`.
pub fn find_references(code: &Section<'_>, targets: &HashSet<u64>) -> Vec<CodeRef> {
    if targets.is_empty() {
        return Vec::new();
    }

    let mut target_pages = HashSet::with_capacity(targets.len());
    for &t in targets {
        target_pages.insert(t & !0xfff);
    }

    let mut refs = Vec::new();
    // Track last ADRP page per register (x0..x30) + remaining window (in insns).
    let mut reg_page = [0u64; 32];
    let mut reg_ttl = [0u8; 32];
    let mut active_mask: u32 = 0;

    let base_va = code.va;
    for (idx, chunk) in code.bytes.as_chunks::<4>().0.iter().enumerate() {
        let word = u32::from_le_bytes(*chunk);
        let pc = base_va + (idx as u64) * 4;

        // Fast check for ADRP / ADR (bits[28:24] == 0x10).
        if (word & 0x1f00_0000) == 0x1000_0000 {
            let rd = (word & 0x1f) as usize;
            let immlo = ((word >> 29) & 0x3) as u64;
            let immhi = ((word >> 5) & 0x7ffff) as u64;
            let imm = sign_extend((immhi << 2) | immlo, 21);
            if (word >> 31) != 0 {
                let page = ((pc & !0xfff) as i64).wrapping_add(imm << 12) as u64;
                if target_pages.contains(&page) {
                    reg_page[rd] = page;
                    reg_ttl[rd] = 12;
                    active_mask |= 1u32 << rd;
                } else if (active_mask & (1u32 << rd)) != 0 {
                    reg_ttl[rd] = 0;
                    active_mask &= !(1u32 << rd);
                }
            } else {
                let target = (pc as i64).wrapping_add(imm) as u64;
                if targets.contains(&target) {
                    refs.push(CodeRef {
                        insn_va: pc,
                        target_va: target,
                    });
                }
            }
            continue;
        }

        if active_mask == 0 {
            continue;
        }

        // ADD (immediate, 64-bit)
        if (word & 0xff80_0000) == 0x9100_0000 {
            let rn = ((word >> 5) & 0x1f) as usize;
            let rd = (word & 0x1f) as usize;
            if (active_mask & (1u32 << rn)) != 0 {
                let shift = ((word >> 22) & 1) * 12;
                let imm12 = ((word >> 10) & 0xfff) as u64;
                let cand = reg_page[rn].wrapping_add(imm12 << shift);
                if targets.contains(&cand) {
                    refs.push(CodeRef {
                        insn_va: pc,
                        target_va: cand,
                    });
                }
            }
            if rd != rn && (active_mask & (1u32 << rd)) != 0 {
                reg_ttl[rd] = 0;
                active_mask &= !(1u32 << rd);
            }
        } else if (word & 0x3fc0_0000) == 0x3940_0000 {
            // LDR unsigned immediate (1/2/4/8 byte)
            let rn = ((word >> 5) & 0x1f) as usize;
            let rt = (word & 0x1f) as usize;
            if (active_mask & (1u32 << rn)) != 0 {
                let size_code = (word >> 30) & 3;
                let imm12 = ((word >> 10) & 0xfff) as u64;
                let cand = reg_page[rn].wrapping_add(imm12 << size_code);
                if targets.contains(&cand) {
                    refs.push(CodeRef {
                        insn_va: pc,
                        target_va: cand,
                    });
                }
            }
            if rt != rn && (active_mask & (1u32 << rt)) != 0 {
                reg_ttl[rt] = 0;
                active_mask &= !(1u32 << rt);
            }
        } else if (word & 0x7c00_0000) == 0x1400_0000 || word == 0xd65f_03c0 {
            // Branch / Call / Ret resets ADRP tracking.
            active_mask = 0;
            continue;
        }

        // Decay active ADRP TTLs.
        let mut m = active_mask;
        while m != 0 {
            let r = m.trailing_zeros() as usize;
            m &= m - 1;
            reg_ttl[r] = reg_ttl[r].saturating_sub(1);
            if reg_ttl[r] == 0 {
                active_mask &= !(1u32 << r);
            }
        }
    }

    refs
}

/// Checks if a function's tail loads a 32-bit value from the returned pointer (`SemanticColors::get`)
/// vs returning the `&mut u32` pointer directly (`SemanticColors::get_mut`).
pub fn function_returns_loaded_u32(code: &Section<'_>, func_start: u64, func_end: u64) -> bool {
    let Some(bytes) = code.slice_at(func_start, (func_end - func_start) as usize) else {
        return false;
    };
    let mut saw_ldr_w0_from_x0_or_x8 = false;
    let insns: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    for (i, &w) in insns.iter().enumerate() {
        if w == 0xd65f_03c0 && i >= 1 {
            // Inspect up to 24 instructions before RET for 32-bit load into w0/w1 (epilogue can restore 6+ register pairs).
            let win_start = i.saturating_sub(24);
            for &prev in &insns[win_start..i] {
                // `ldr w0, [xn, #imm]` or `ldr w1, [xn, #imm]`: bits[31:22] == 0b1011100101 (0x2e5)
                if (prev & 0xffc0_0000) == 0xb940_0000 {
                    let rt = prev & 0x1f;
                    let rn = (prev >> 5) & 0x1f;
                    // Ignore stack restores (rn == sp == 31).
                    if (rt == 0 || rt == 1) && rn != 31 {
                        saw_ldr_w0_from_x0_or_x8 = true;
                    }
                }
            }
        }
    }
    saw_ldr_w0_from_x0_or_x8
}
