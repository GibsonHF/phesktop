//! AArch64 Krisp `host_check` CAS start-gate and verdict fallback locators.

use anyhow::{bail, Context, Result};

use crate::image::BinaryImage;

use super::{
    KrispByteEdit, KrispPatchPlan, KrispVerdictState, KRISP_STATE_PENDING, KRISP_STATE_SIGNED,
    KRISP_STATE_UNSIGNED,
};

#[inline]
fn sign_extend_i64(val: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    ((val << shift) as i64) >> shift
}

pub(super) fn locate_krisp_start_arm64(
    img: &BinaryImage<'_>,
    text_file_off: usize,
    func_start: u64,
    ref_va: u64,
    func_end: u64,
) -> Result<KrispPatchPlan> {
    let mut matches: Vec<KrispPatchPlan> = Vec::new();
    let mut pc = func_start;
    while pc + 8 <= ref_va {
        let Some(cas_word) = img.read_u32(pc) else {
            break;
        };
        // Byte compare-and-swap: `CASB/CASAB/CASLB/CASALB Ws, Wt, [Xn]`.
        if (cas_word & 0xffa0_7c00) == 0x08a0_7c00 {
            let rs = (cas_word >> 16) & 0x1f;
            let rt = cas_word & 0x1f;

            // Search backward up to 4 instructions for `MOVZ Wt, #1` (stock) or `#2` (patched).
            let mut mov_found: Option<(u64, u32, KrispVerdictState)> = None;
            for back in 1..=4u64 {
                if pc < func_start + back * 4 {
                    break;
                }
                let mov_pc = pc - back * 4;
                let Some(w) = img.read_u32(mov_pc) else {
                    break;
                };
                if (w & 0x7fe0_001f) == (0x5280_0000 | rt) {
                    let imm16 = (w >> 5) & 0xffff;
                    if imm16 == u32::from(KRISP_STATE_PENDING) {
                        mov_found = Some((mov_pc, w, KrispVerdictState::StockUnsigned));
                        break;
                    } else if imm16 == u32::from(KRISP_STATE_SIGNED) {
                        mov_found = Some((mov_pc, w, KrispVerdictState::PatchedSigned));
                        break;
                    }
                }
            }

            let br_pc = pc + 4;
            let Some(br_word) = img.read_u32(br_pc) else {
                break;
            };
            let br_found: Option<(u32, u32, KrispVerdictState)> =
                if (br_word & 0xff00_001f) == (0x3500_0000 | rs) {
                    // Stock `CBNZ Ws, target`.
                    let imm19 = sign_extend_i64(u64::from((br_word >> 5) & 0x7ffff), 19);
                    let target = (br_pc as i64).wrapping_add(imm19 << 2) as u64;
                    if target > br_pc && target < func_end {
                        let patch_br = 0x1400_0000 | ((imm19 as u32) & 0x03ff_ffff);
                        Some((br_word, patch_br, KrispVerdictState::StockUnsigned))
                    } else {
                        None
                    }
                } else if (br_word & 0xfc00_0000) == 0x1400_0000 {
                    // Patched `B target`.
                    let imm26 = sign_extend_i64(u64::from(br_word & 0x03ff_ffff), 26);
                    let target = (br_pc as i64).wrapping_add(imm26 << 2) as u64;
                    let fits_imm19 = (-(1i64 << 18)..(1i64 << 18)).contains(&imm26);
                    if fits_imm19 && target > br_pc && target < func_end {
                        let stock_br = 0x3500_0000 | (((imm26 as u32) & 0x7ffff) << 5) | rs;
                        Some((stock_br, br_word, KrispVerdictState::PatchedSigned))
                    } else {
                        None
                    }
                } else {
                    None
                };

            if let (Some((mov_pc, mov_word, mov_state)), Some((stock_br, patch_br, br_state))) =
                (mov_found, br_found)
            {
                if mov_state == br_state {
                    let base_mov = mov_word & !0x001f_ffe0;
                    let stock_mov = base_mov | (u32::from(KRISP_STATE_PENDING) << 5);
                    let patch_mov = base_mov | (u32::from(KRISP_STATE_SIGNED) << 5);
                    let mov_rel = usize::try_from(mov_pc - img.text.va)
                        .context("ARM64 CAS mov offset overflow")?;
                    let br_rel = usize::try_from(br_pc - img.text.va)
                        .context("ARM64 CAS branch offset overflow")?;
                    matches.push(KrispPatchPlan {
                        state: mov_state,
                        edits: vec![
                            KrispByteEdit {
                                file_offset: text_file_off
                                    .checked_add(mov_rel)
                                    .context("ARM64 CAS mov file offset overflow")?,
                                insn_va: mov_pc,
                                patch_bytes: patch_mov.to_le_bytes(),
                                stock_bytes: stock_mov.to_le_bytes(),
                                len: 4,
                            },
                            KrispByteEdit {
                                file_offset: text_file_off
                                    .checked_add(br_rel)
                                    .context("ARM64 CAS branch file offset overflow")?,
                                insn_va: br_pc,
                                patch_bytes: patch_br.to_le_bytes(),
                                stock_bytes: stock_br.to_le_bytes(),
                                len: 4,
                            },
                        ],
                    });
                }
            }
        }
        pc += 4;
    }

    if matches.len() != 1 {
        bail!(
            "expected exactly 1 ARM64 Krisp host-check CAS gate in {func_start:#x}..{ref_va:#x}, found {}",
            matches.len()
        );
    }
    Ok(matches.into_iter().next().unwrap())
}

fn is_arm64_epilogue_or_branch(word: u32, pc: u64, func_start: u64, func_end: u64) -> bool {
    match crate::arch_arm64::decode_insn(pc, word) {
        crate::arch_arm64::Arm64Insn::B { target } => target >= func_start && target < func_end,
        crate::arch_arm64::Arm64Insn::Ret => true,
        _ => {
            (word & 0xff80_03ff) == 0x9100_03ff
                || (word & 0x3bc0_03e0) == 0x2940_03e0
                || (word & 0x3bc0_03e0) == 0x28c0_03e0
        }
    }
}

pub(super) fn locate_krisp_verdict_arm64(
    img: &BinaryImage<'_>,
    text_file_off: usize,
    ref_va: u64,
    scan_end: u64,
    func_start: u64,
    func_end: u64,
) -> Result<KrispPatchPlan> {
    let mut matches: Vec<KrispPatchPlan> = Vec::new();
    let mut pc = ref_va;
    while pc + 8 <= scan_end {
        let Some(word) = img.read_u32(pc) else {
            break;
        };
        let Some(next_word) = img.read_u32(pc + 4) else {
            break;
        };

        let masked = word & 0x7fe0_0000;
        if masked == 0x5280_0000 {
            let imm16 = (word >> 5) & 0xffff;
            if (imm16 == u32::from(KRISP_STATE_UNSIGNED) || imm16 == u32::from(KRISP_STATE_SIGNED))
                && is_arm64_epilogue_or_branch(next_word, pc + 4, func_start, func_end)
            {
                let base_word = word & !0x001f_ffe0;
                let stock_word = base_word | (u32::from(KRISP_STATE_UNSIGNED) << 5);
                let patch_word = base_word | (u32::from(KRISP_STATE_SIGNED) << 5);
                let state = if imm16 == u32::from(KRISP_STATE_UNSIGNED) {
                    KrispVerdictState::StockUnsigned
                } else {
                    KrispVerdictState::PatchedSigned
                };
                let rel =
                    usize::try_from(pc - img.text.va).context("ARM64 verdict offset overflow")?;
                matches.push(KrispPatchPlan {
                    state,
                    edits: vec![KrispByteEdit {
                        file_offset: text_file_off
                            .checked_add(rel)
                            .context("ARM64 verdict file offset overflow")?,
                        insn_va: pc,
                        patch_bytes: patch_word.to_le_bytes(),
                        stock_bytes: stock_word.to_le_bytes(),
                        len: 4,
                    }],
                });
            }
        }

        if matches!(
            crate::arch_arm64::decode_insn(pc, word),
            crate::arch_arm64::Arm64Insn::B { .. } | crate::arch_arm64::Arm64Insn::Ret
        ) {
            break;
        }
        pc += 4;
    }

    if matches.len() != 1 {
        bail!(
            "expected exactly 1 ARM64 Krisp host-check verdict instruction in {ref_va:#x}..{scan_end:#x}, found {}",
            matches.len()
        );
    }
    Ok(matches.into_iter().next().unwrap())
}
