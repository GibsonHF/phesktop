//! x86-64 Krisp `host_check` CAS start-gate and verdict fallback locators.

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
use anyhow::Context;
use anyhow::{bail, Result};

use crate::image::BinaryImage;

use super::KrispPatchPlan;
#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
use super::{
    KrispByteEdit, KrispVerdictState, KRISP_STATE_PENDING, KRISP_STATE_SIGNED,
    KRISP_STATE_UNSIGNED,
};

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn gpr_family(reg: iced_x86::Register) -> Option<u8> {
    use iced_x86::Register as R;
    Some(match reg {
        R::AL | R::AX | R::EAX | R::RAX => 0,
        R::CL | R::CX | R::ECX | R::RCX => 1,
        R::DL | R::DX | R::EDX | R::RDX => 2,
        R::BL | R::BX | R::EBX | R::RBX => 3,
        R::SPL | R::SP | R::ESP | R::RSP => 4,
        R::BPL | R::BP | R::EBP | R::RBP => 5,
        R::SIL | R::SI | R::ESI | R::RSI => 6,
        R::DIL | R::DI | R::EDI | R::RDI => 7,
        R::R8L | R::R8W | R::R8D | R::R8 => 8,
        R::R9L | R::R9W | R::R9D | R::R9 => 9,
        R::R10L | R::R10W | R::R10D | R::R10 => 10,
        R::R11L | R::R11W | R::R11D | R::R11 => 11,
        R::R12L | R::R12W | R::R12D | R::R12 => 12,
        R::R13L | R::R13W | R::R13D | R::R13 => 13,
        R::R14L | R::R14W | R::R14D | R::R14 => 14,
        R::R15L | R::R15W | R::R15D | R::R15 => 15,
        _ => return None,
    })
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
pub(super) fn locate_krisp_start_x64(
    img: &BinaryImage<'_>,
    bytes: &[u8],
    text_file_off: usize,
    func_start: u64,
    ref_va: u64,
    func_end: u64,
) -> Result<KrispPatchPlan> {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind};

    let len =
        usize::try_from(ref_va.saturating_sub(func_start)).context("x64 CAS scan len overflow")?;
    let slice = img
        .text
        .slice_at(func_start, len)
        .context("x64 CAS scan slice out of bounds")?;

    let mut dec = Decoder::with_ip(64, slice, func_start, DecoderOptions::NONE);
    let mut decoded = Vec::new();
    while dec.can_decode() {
        let insn = dec.decode();
        if insn.is_invalid() {
            break;
        }
        let offsets = dec.get_constant_offsets(&insn);
        decoded.push((insn, offsets));
    }

    let mut matches: Vec<KrispPatchPlan> = Vec::new();
    for i in 0..decoded.len() {
        let (cas_insn, _) = decoded[i];
        if cas_insn.mnemonic() != Mnemonic::Cmpxchg
            || !cas_insn.has_lock_prefix()
            || cas_insn.op1_kind() != OpKind::Register
        {
            continue;
        }
        let Some(desired_fam) = gpr_family(cas_insn.op1_register()) else {
            continue;
        };

        // Find the preceding `MOV <desired_reg>, 1` (stock) or `2` (patched).
        let mut mov_found: Option<(KrispByteEdit, KrispVerdictState)> = None;
        for back in 1..=5usize {
            if i < back {
                break;
            }
            let (m_insn, m_off) = decoded[i - back];
            if m_insn.mnemonic() == Mnemonic::Mov
                && m_insn.op0_kind() == OpKind::Register
                && gpr_family(m_insn.op0_register()) == Some(desired_fam)
                && matches!(
                    m_insn.op1_kind(),
                    OpKind::Immediate8 | OpKind::Immediate32 | OpKind::Immediate32to64
                )
            {
                let imm = m_insn.immediate(1);
                let state = if imm == u64::from(KRISP_STATE_PENDING) {
                    KrispVerdictState::StockUnsigned
                } else if imm == u64::from(KRISP_STATE_SIGNED) {
                    KrispVerdictState::PatchedSigned
                } else {
                    continue;
                };
                if !m_off.has_immediate() || m_off.immediate_size() == 0 {
                    continue;
                }
                let rel = usize::try_from(m_insn.ip() - img.text.va)
                    .context("x64 CAS mov offset overflow")?;
                let imm_file_off = text_file_off
                    .checked_add(rel)
                    .and_then(|o| o.checked_add(m_off.immediate_offset()))
                    .context("x64 CAS mov imm offset overflow")?;
                let raw = bytes
                    .get(imm_file_off..imm_file_off + m_off.immediate_size())
                    .context("x64 CAS mov imm out of bounds")?;
                if raw[0] != imm as u8 || raw[1..].iter().any(|&b| b != 0) {
                    continue;
                }
                mov_found = Some((
                    KrispByteEdit {
                        file_offset: imm_file_off,
                        insn_va: m_insn.ip(),
                        patch_bytes: [KRISP_STATE_SIGNED, 0, 0, 0],
                        stock_bytes: [KRISP_STATE_PENDING, 0, 0, 0],
                        len: 1,
                    },
                    state,
                ));
                break;
            }
        }

        // Inspect the branch immediately after `LOCK CMPXCHG`.
        let br_idx = i + 1;
        if br_idx >= decoded.len() {
            continue;
        }
        let (br_insn, _) = decoded[br_idx];
        let br_rel = usize::try_from(br_insn.ip() - img.text.va)
            .context("x64 CAS branch offset overflow")?;
        let br_file_off = text_file_off
            .checked_add(br_rel)
            .context("x64 CAS branch file offset overflow")?;

        let br_found: Option<(KrispByteEdit, KrispVerdictState)> =
            if br_insn.mnemonic() == Mnemonic::Jne && br_insn.len() == 6 {
                let target = br_insn.near_branch_target();
                if target > br_insn.ip()
                    && target < func_end
                    && bytes.get(br_file_off..br_file_off + 2) == Some(&[0x0f, 0x85])
                {
                    Some((
                        KrispByteEdit {
                            file_offset: br_file_off,
                            insn_va: br_insn.ip(),
                            patch_bytes: [0x90, 0xe9, 0, 0],
                            stock_bytes: [0x0f, 0x85, 0, 0],
                            len: 2,
                        },
                        KrispVerdictState::StockUnsigned,
                    ))
                } else {
                    None
                }
            } else if br_insn.mnemonic() == Mnemonic::Jne && br_insn.len() == 2 {
                let target = br_insn.near_branch_target();
                if target > br_insn.ip()
                    && target < func_end
                    && bytes.get(br_file_off) == Some(&0x75)
                {
                    Some((
                        KrispByteEdit {
                            file_offset: br_file_off,
                            insn_va: br_insn.ip(),
                            patch_bytes: [0xeb, 0, 0, 0],
                            stock_bytes: [0x75, 0, 0, 0],
                            len: 1,
                        },
                        KrispVerdictState::StockUnsigned,
                    ))
                } else {
                    None
                }
            } else if br_insn.mnemonic() == Mnemonic::Nop
                && br_insn.len() == 1
                && br_idx + 1 < decoded.len()
                && decoded[br_idx + 1].0.mnemonic() == Mnemonic::Jmp
                && decoded[br_idx + 1].0.len() == 5
            {
                let jmp_insn = decoded[br_idx + 1].0;
                let target = jmp_insn.near_branch_target();
                if target > jmp_insn.ip()
                    && target < func_end
                    && bytes.get(br_file_off..br_file_off + 2) == Some(&[0x90, 0xe9])
                {
                    Some((
                        KrispByteEdit {
                            file_offset: br_file_off,
                            insn_va: br_insn.ip(),
                            patch_bytes: [0x90, 0xe9, 0, 0],
                            stock_bytes: [0x0f, 0x85, 0, 0],
                            len: 2,
                        },
                        KrispVerdictState::PatchedSigned,
                    ))
                } else {
                    None
                }
            } else if br_insn.mnemonic() == Mnemonic::Jmp && br_insn.len() == 2 {
                let target = br_insn.near_branch_target();
                if target > br_insn.ip()
                    && target < func_end
                    && bytes.get(br_file_off) == Some(&0xeb)
                {
                    Some((
                        KrispByteEdit {
                            file_offset: br_file_off,
                            insn_va: br_insn.ip(),
                            patch_bytes: [0xeb, 0, 0, 0],
                            stock_bytes: [0x75, 0, 0, 0],
                            len: 1,
                        },
                        KrispVerdictState::PatchedSigned,
                    ))
                } else {
                    None
                }
            } else {
                None
            };

        if let (Some((mov_edit, mov_state)), Some((br_edit, br_state))) = (mov_found, br_found) {
            if mov_state == br_state {
                matches.push(KrispPatchPlan {
                    state: mov_state,
                    edits: vec![mov_edit, br_edit],
                });
            }
        }
    }

    if matches.len() != 1 {
        bail!(
            "expected exactly 1 x86_64 Krisp host-check CAS gate in {func_start:#x}..{ref_va:#x}, found {}",
            matches.len()
        );
    }
    Ok(matches.into_iter().next().unwrap())
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
pub(super) fn locate_krisp_start_x64(
    _img: &BinaryImage<'_>,
    _bytes: &[u8],
    _text_file_off: usize,
    _func_start: u64,
    _ref_va: u64,
    _func_end: u64,
) -> Result<KrispPatchPlan> {
    bail!("x86_64 Krisp decoder requires x86_64 target or `all-targets` feature")
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
pub(super) fn locate_krisp_verdict_x64(
    img: &BinaryImage<'_>,
    bytes: &[u8],
    text_file_off: usize,
    ref_va: u64,
    scan_end: u64,
    func_start: u64,
    func_end: u64,
) -> Result<KrispPatchPlan> {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

    let len =
        usize::try_from(scan_end.saturating_sub(ref_va)).context("x64 scan window overflow")?;
    let slice = img
        .text
        .slice_at(ref_va, len)
        .context("x64 Krisp verdict scan slice out of bounds")?;

    let mut dec = Decoder::with_ip(64, slice, ref_va, DecoderOptions::NONE);
    let mut decoded = Vec::new();
    while dec.can_decode() {
        let insn = dec.decode();
        if insn.is_invalid() {
            break;
        }
        let offsets = dec.get_constant_offsets(&insn);
        let stop = matches!(insn.mnemonic(), Mnemonic::Jmp | Mnemonic::Ret);
        decoded.push((insn, offsets));
        if stop {
            break;
        }
    }

    let mut matches: Vec<KrispPatchPlan> = Vec::new();
    for i in 0..decoded.len().saturating_sub(1) {
        let (insn, offsets) = decoded[i];
        let (next, _) = decoded[i + 1];

        if insn.mnemonic() != Mnemonic::Mov || insn.op0_kind() != OpKind::Register {
            continue;
        }
        if !matches!(
            insn.op1_kind(),
            OpKind::Immediate8 | OpKind::Immediate32 | OpKind::Immediate32to64
        ) {
            continue;
        }
        let imm = insn.immediate(1);
        if imm != u64::from(KRISP_STATE_UNSIGNED) && imm != u64::from(KRISP_STATE_SIGNED) {
            continue;
        }

        let next_is_exit = match next.mnemonic() {
            Mnemonic::Jmp => {
                if matches!(next.op0_kind(), OpKind::NearBranch32 | OpKind::NearBranch64) {
                    let target = next.near_branch_target();
                    target >= func_start && target < func_end
                } else {
                    false
                }
            }
            Mnemonic::Ret | Mnemonic::Pop => true,
            Mnemonic::Add => {
                next.op0_kind() == OpKind::Register && next.op0_register() == Register::RSP
            }
            Mnemonic::Mov => {
                next.op0_kind() == OpKind::Register
                    && matches!(
                        next.op0_register(),
                        Register::AL | Register::EAX | Register::RAX
                    )
            }
            _ => false,
        };
        if !next_is_exit {
            continue;
        }

        if !offsets.has_immediate() || offsets.immediate_size() == 0 {
            continue;
        }
        let insn_rel =
            usize::try_from(insn.ip() - img.text.va).context("x64 insn offset overflow")?;
        let imm_file_off = text_file_off
            .checked_add(insn_rel)
            .and_then(|o| o.checked_add(offsets.immediate_offset()))
            .context("x64 immediate file offset overflow")?;
        let imm_size = offsets.immediate_size();
        let raw_imm = bytes
            .get(
                imm_file_off
                    ..imm_file_off
                        .checked_add(imm_size)
                        .context("imm end overflow")?,
            )
            .context("x64 immediate outside file bounds")?;
        if raw_imm[0] != imm as u8 || raw_imm[1..].iter().any(|&b| b != 0) {
            bail!("x64 immediate byte mismatch at {imm_file_off:#x}");
        }

        let state = if imm == u64::from(KRISP_STATE_UNSIGNED) {
            KrispVerdictState::StockUnsigned
        } else {
            KrispVerdictState::PatchedSigned
        };
        matches.push(KrispPatchPlan {
            state,
            edits: vec![KrispByteEdit {
                file_offset: imm_file_off,
                insn_va: insn.ip(),
                patch_bytes: [KRISP_STATE_SIGNED, 0, 0, 0],
                stock_bytes: [KRISP_STATE_UNSIGNED, 0, 0, 0],
                len: 1,
            }],
        });
    }

    if matches.len() != 1 {
        bail!(
            "expected exactly 1 x86_64 Krisp host-check verdict instruction in {ref_va:#x}..{scan_end:#x}, found {}",
            matches.len()
        );
    }
    Ok(matches.into_iter().next().unwrap())
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
pub(super) fn locate_krisp_verdict_x64(
    _img: &BinaryImage<'_>,
    _bytes: &[u8],
    _text_file_off: usize,
    _ref_va: u64,
    _scan_end: u64,
    _func_start: u64,
    _func_end: u64,
) -> Result<KrispPatchPlan> {
    bail!("x86_64 Krisp verdict decoder requires x86_64 target or `all-targets` feature")
}
