//! AArch64 instruction decoder into normalized [`Step`]s.

use super::{sign_extend, Step, StepOp};

pub(super) fn decode_arm64(start: u64, bytes: &[u8]) -> Vec<Step> {
    let mut out = Vec::with_capacity(bytes.len() / 4);
    let mut adrp_page = [0u64; 32];
    let mut adrp_valid = [false; 32];

    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let word = u32::from_le_bytes(*chunk);
        let pc = start + (idx as u64) * 4;

        // ADRP / ADR
        if (word & 0x1f00_0000) == 0x1000_0000 {
            let rd = (word & 0x1f) as usize;
            let immlo = ((word >> 29) & 0x3) as u64;
            let immhi = ((word >> 5) & 0x7ffff) as u64;
            let imm = sign_extend((immhi << 2) | immlo, 21);
            if (word >> 31) != 0 {
                let page = ((pc & !0xfff) as i64).wrapping_add(imm << 12) as u64;
                adrp_page[rd] = page;
                adrp_valid[rd] = true;
                out.push(Step {
                    va: pc,
                    len: 4,
                    op: StepOp::Other,
                });
            } else {
                let target = (pc as i64).wrapping_add(imm) as u64;
                adrp_valid[rd] = false;
                out.push(Step {
                    va: pc,
                    len: 4,
                    op: StepOp::Addr {
                        reg: rd as u8,
                        target,
                    },
                });
            }
            continue;
        }

        // ADD immediate (64-bit)
        if (word & 0xff80_0000) == 0x9100_0000 {
            let shift = ((word >> 22) & 1) * 12;
            let imm12 = ((word >> 10) & 0xfff) as u64;
            let rn = ((word >> 5) & 0x1f) as usize;
            let rd = (word & 0x1f) as usize;
            let imm = imm12 << shift;
            if adrp_valid[rn] {
                let target = adrp_page[rn].wrapping_add(imm);
                if rd != rn {
                    adrp_valid[rd] = false;
                }
                out.push(Step {
                    va: pc,
                    len: 4,
                    op: StepOp::Addr {
                        reg: rd as u8,
                        target,
                    },
                });
            } else {
                adrp_valid[rd] = false;
                out.push(Step {
                    va: pc,
                    len: 4,
                    op: StepOp::AddImm {
                        rd: rd as u8,
                        rn: rn as u8,
                        imm: imm as i64,
                    },
                });
            }
            continue;
        }

        // MOV Xd, Xm (`ORR Xd, XZR, Xm`): 0xaa00_03e0
        if (word & 0xffe0_ffe0) == 0xaa00_03e0 {
            let rd = (word & 0x1f) as u8;
            let rm = ((word >> 16) & 0x1f) as u8;
            adrp_valid[rd as usize] = false;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::MovReg { rd, rm },
            });
            continue;
        }

        // B / BL
        if (word & 0x7c00_0000) == 0x1400_0000 {
            let imm26 = sign_extend((word & 0x03ff_ffff) as u64, 26) << 2;
            let target = (pc as i64).wrapping_add(imm26) as u64;
            adrp_valid = [false; 32];
            let op = if (word >> 31) != 0 {
                StepOp::Call { target }
            } else {
                StepOp::Jump { target }
            };
            out.push(Step { va: pc, len: 4, op });
            continue;
        }

        // Conditional branches (B.cond, CBZ/CBNZ, TBZ/TBNZ)
        if (word & 0xff00_0010) == 0x5400_0000
            || (word & 0x7e00_0000) == 0x3400_0000
            || (word & 0x7e00_0000) == 0x3600_0000
        {
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::CondBranch,
            });
            continue;
        }

        // RET
        if word == 0xd65f_03c0 {
            adrp_valid = [false; 32];
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::Ret,
            });
            continue;
        }

        // MOVZ (32-bit or 64-bit): bits[30:23] == 0b10100101
        if (word & 0x7f80_0000) == 0x5280_0000 {
            let hw = ((word >> 21) & 3) * 16;
            let imm16 = ((word >> 5) & 0xffff) as u64;
            let rd = (word & 0x1f) as u8;
            adrp_valid[rd as usize] = false;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::MovImm {
                    reg: rd,
                    value: imm16 << hw,
                },
            });
            continue;
        }

        // MOVN (32-bit or 64-bit): bits[30:23] == 0b00100101 (e.g. `mov w9, #-1`)
        if (word & 0x7f80_0000) == 0x1280_0000 {
            let is64 = (word >> 31) != 0;
            let hw = ((word >> 21) & 3) * 16;
            let imm16 = ((word >> 5) & 0xffff) as u64;
            let rd = (word & 0x1f) as u8;
            let val = if is64 {
                !(imm16 << hw)
            } else {
                (!(imm16 << hw) as u32) as u64
            };
            adrp_valid[rd as usize] = false;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::MovImm { reg: rd, value: val },
            });
            continue;
        }

        // LDR / STR unsigned immediate (1, 2, 4, 8 bytes): bits[29:24] == 0b111001
        if (word & 0x3f00_0000) == 0x3900_0000 {
            let size_code = (word >> 30) & 3;
            let opc = (word >> 22) & 3;
            let imm12 = ((word >> 10) & 0xfff) as i64;
            let rn = ((word >> 5) & 0x1f) as u8;
            let rt = (word & 0x1f) as u8;
            let byte_size = 1u8 << size_code;
            let offset = imm12 * (byte_size as i64);
            if opc == 1 {
                adrp_valid[rt as usize] = false;
                out.push(Step {
                    va: pc,
                    len: 4,
                    op: StepOp::Load {
                        reg: rt,
                        base: rn,
                        offset,
                        size: byte_size,
                    },
                });
                continue;
            } else if opc == 0 {
                out.push(Step {
                    va: pc,
                    len: 4,
                    op: StepOp::Store {
                        reg: Some(rt),
                        base: rn,
                        offset,
                        size: byte_size,
                        imm: if rt == 31 { Some(0) } else { None },
                    },
                });
                continue;
            }
        }

        // Any pre-indexed load/store (`ldr/ldrb/ldr q [xn, #imm9]!`): (word & 0x3b20_0c00) == 0x3800_0c00
        if (word & 0x3b20_0c00) == 0x3800_0c00 {
            let imm9 = sign_extend(((word >> 12) & 0x1ff) as u64, 9);
            let rn = ((word >> 5) & 0x1f) as u8;
            let rt = (word & 0x1f) as u8;
            adrp_valid[rt as usize] = false;
            // For LDRB pre-indexed specifically, Switch::label/desc also matches `StepOp::Load { size: 1 }`.
            let op = if (word & 0xffe0_0c00) == 0x3840_0c00
                && (0x20..=0x180).contains(&imm9)
                && rn != 3
            {
                StepOp::Load {
                    reg: rt,
                    base: rn,
                    offset: imm9,
                    size: 1,
                }
            } else {
                StepOp::PreIdxLoad {
                    base: rn,
                    offset: imm9,
                }
            };
            out.push(Step { va: pc, len: 4, op });
            continue;
        }

        // STUR 64-bit unscaled signed offset (`stur xt, [xn, #simm9]`): bits[31:21] == 0xf80, bits[11:10] == 00
        if (word & 0xffe0_0c00) == 0xf800_0000 {
            let imm9 = sign_extend(((word >> 12) & 0x1ff) as u64, 9);
            let rn = ((word >> 5) & 0x1f) as u8;
            let rt = (word & 0x1f) as u8;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::Store {
                    reg: Some(rt),
                    base: rn,
                    offset: imm9,
                    size: 8,
                    imm: if rt == 31 { Some(0) } else { None },
                },
            });
            continue;
        }

        // STP 64-bit signed offset (`stp xt1, xt2, [xn, #imm7*8]`): bits[31:22] == 0b1010100100 (0xa900_0000)
        if (word & 0xffc0_0000) == 0xa900_0000 {
            let imm7 = sign_extend(((word >> 15) & 0x7f) as u64, 7) * 8;
            let rn = ((word >> 5) & 0x1f) as u8;
            let rt1 = (word & 0x1f) as u8;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::Store {
                    reg: Some(rt1),
                    base: rn,
                    offset: imm7,
                    size: 8,
                    imm: None,
                },
            });
            continue;
        }

        // SIMD 128-bit STR unsigned offset (`str qt, [xn, #imm12*16]`): 0x3d80_0000
        if (word & 0xffc0_0000) == 0x3d80_0000 {
            let imm12 = ((word >> 10) & 0xfff) as i64;
            let rn = ((word >> 5) & 0x1f) as u8;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::Store {
                    reg: None,
                    base: rn,
                    offset: imm12 * 16,
                    size: 16,
                    imm: None,
                },
            });
            continue;
        }

        // SIMD 128-bit STUR unscaled signed offset (`stur qt, [xn, #imm9]`): 0x3c80_0000
        if (word & 0xffe0_0c00) == 0x3c80_0000 {
            let imm9 = sign_extend(((word >> 12) & 0x1ff) as u64, 9);
            let rn = ((word >> 5) & 0x1f) as u8;
            out.push(Step {
                va: pc,
                len: 4,
                op: StepOp::Store {
                    reg: None,
                    base: rn,
                    offset: imm9,
                    size: 16,
                    imm: None,
                },
            });
            continue;
        }

        out.push(Step {
            va: pc,
            len: 4,
            op: StepOp::Other,
        });
    }

    out
}
