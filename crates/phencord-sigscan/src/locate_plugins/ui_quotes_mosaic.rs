//! Wave 2 UI hook locators for `LoadingQuotes` and `NoMosaic`.

use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

use super::CodePatch;

/// Locates the `cmp idx, N; b.hi/ja default` jump-table range guard immediately following
/// `"LOADING_DID_YOU_KNOW"` in `LoadingView::render` (or in the outlined quote-selector callee
/// invoked immediately afterward in `2.0.101686`) and builds a reversible patch making it branch
/// unconditionally to the plain-text default loading tip.
pub(super) fn locate_loading_quote_branch_patch(
    img: &BinaryImage<'_>,
    loading_dyk_refs: &[(u64, u64, u64)],
) -> Option<CodePatch> {
    for &(ref_va, _start, end) in loading_dyk_refs {
        let scan_end = end.min(ref_va.saturating_add(0x300));
        if let Some(patch) = find_loading_quote_branch_in(img, ref_va, scan_end) {
            return Some(patch);
        }
        let mut seen = HashSet::new();
        for (_, callee_va) in func_decode::func_calls(img, ref_va, scan_end) {
            if !seen.insert(callee_va) {
                continue;
            }
            let Some(fr) = img.find_function(callee_va) else {
                continue;
            };
            let cend = fr.end.min(fr.start.saturating_add(0x100));
            if let Some(patch) = find_loading_quote_branch_in(img, fr.start, cend) {
                return Some(patch);
            }
        }
    }
    None
}

fn find_loading_quote_branch_in(
    img: &BinaryImage<'_>,
    scan_start: u64,
    scan_end: u64,
) -> Option<CodePatch> {
    let scan_len = scan_end.saturating_sub(scan_start) as usize;
    if scan_len < 16 {
        return None;
    }
    let bytes = img.text.slice_at(scan_start, scan_len)?;
    match img.arch {
        Arch::Arm64 => {
            let (chunks, _) = bytes.as_chunks::<4>();
            for i in 0..chunks.len().saturating_sub(1) {
                let w0 = u32::from_le_bytes(chunks[i]);
                let w1 = u32::from_le_bytes(chunks[i + 1]);
                // `cmp xN, #imm12` (`subs xzr, xN, #imm12`: 0xf100_001f mask 0xffc0_001f)
                if (w0 & 0xffc0_001f) == 0xf100_001f {
                    let imm12 = (w0 >> 10) & 0xfff;
                    // `b.hi target` (`0x5400_0008`, mask `0xff00_001f`)
                    if (20..=200).contains(&imm12) && (w1 & 0xff00_001f) == 0x5400_0008 {
                        let patched = (w1 & !0xf) | 0xe; // `b.al target`
                        return Some(CodePatch {
                            rva: img.va_to_rva(scan_start + ((i + 1) * 4) as u64),
                            orig_bytes: w1.to_le_bytes().to_vec(),
                            patch_bytes: patched.to_le_bytes().to_vec(),
                        });
                    }
                }
            }
            None
        }
        Arch::X64 => find_loading_quote_branch_x64(img, scan_start, bytes),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn find_loading_quote_branch_x64(
    img: &BinaryImage<'_>,
    ref_va: u64,
    bytes: &[u8],
) -> Option<CodePatch> {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind};

    let mut dec = Decoder::with_ip(64, bytes, ref_va, DecoderOptions::NONE);
    let mut prev_was_range_cmp = false;

    while dec.can_decode() {
        let insn = dec.decode();
        if prev_was_range_cmp && insn.mnemonic() == Mnemonic::Ja && insn.len() == 6 {
            let off = (insn.ip() - ref_va) as usize;
            let raw = bytes.get(off..off + 6)?;
            if raw[0] == 0x0f && raw[1] == 0x87 {
                let mut patched = raw.to_vec();
                patched[0] = 0x90; // nop
                patched[1] = 0xe9; // jmp rel32 (preserves exact rel32 target)
                return Some(CodePatch {
                    rva: img.va_to_rva(insn.ip()),
                    orig_bytes: raw.to_vec(),
                    patch_bytes: patched,
                });
            }
        }
        prev_was_range_cmp = insn.mnemonic() == Mnemonic::Cmp
            && matches!(
                insn.op1_kind(),
                OpKind::Immediate8 | OpKind::Immediate8to64 | OpKind::Immediate32to64
            )
            && (20..=200).contains(&insn.immediate(1));
    }
    None
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn find_loading_quote_branch_x64(
    _img: &BinaryImage<'_>,
    _ref_va: u64,
    _bytes: &[u8],
) -> Option<CodePatch> {
    None
}

/// Locates `compute_mosaic_layout`, `build_single_item_row`, and `RawVec::<MosaicRow>::grow_one`
/// directly from the unique `"embed-audio-hidden"` media attachment renderer.
pub(super) fn locate_mosaic_hooks(
    img: &BinaryImage<'_>,
    mosaic_parent_funcs: &BTreeSet<(u64, u64)>,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    for &(ps, pe) in mosaic_parent_funcs {
        let mut seen = HashSet::new();
        for (_, callee_va) in func_decode::func_calls(img, ps, pe) {
            if !seen.insert(callee_va) {
                continue;
            }
            let Some(fr) = img.find_function(callee_va) else {
                continue;
            };
            let size = fr.end.saturating_sub(fr.start);
            if !(0x280..=0xa00).contains(&size) {
                continue;
            }
            if !has_mosaic_max_height_350(img, fr.start, fr.end) {
                continue;
            }
            let mut single_row_rva = None;
            let mut row_grow_rva = None;
            let mut sub_seen = HashSet::new();
            for (_, sub_va) in func_decode::func_calls(img, fr.start, fr.end) {
                if !sub_seen.insert(sub_va) {
                    continue;
                }
                let Some(sfr) = img.find_function(sub_va) else {
                    continue;
                };
                if single_row_rva.is_none() && is_mosaic_single_row_fn(img, sfr.start, sfr.end) {
                    single_row_rva = Some(img.va_to_rva(sfr.start));
                }
                if row_grow_rva.is_none() && is_mosaic_row_grow_fn(img, sfr.start, sfr.end) {
                    row_grow_rva = Some(img.va_to_rva(sfr.start));
                }
            }
            if row_grow_rva.is_some()
                && (single_row_rva.is_some() || has_mosaic_clamp_280(img, fr.start, fr.end))
            {
                return (Some(img.va_to_rva(fr.start)), single_row_rva, row_grow_rva);
            }
        }
    }
    (None, None, None)
}

/// Checks for Discord's `350.0f32` (`0x43af_0000`) mosaic row max-height constant inside
/// `compute_mosaic_layout`.
fn has_mosaic_max_height_350(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    let steps = func_decode::decode_func(img, start, end);
    steps.iter().any(|s| {
        matches!(
            s.op,
            StepOp::MovImm {
                value: 0x43af_0000,
                ..
            } | StepOp::Store {
                imm: Some(0x43af_0000),
                ..
            }
        )
    })
}

/// Checks whether `[start, end)` is `build_single_item_row` (compact `0x70..=0x160` builder
/// clamping height to `280.0f32` = `0x438c_0000`).
fn is_mosaic_single_row_fn(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    let size = end.saturating_sub(start);
    (0x70..=0x160).contains(&size) && has_mosaic_clamp_280(img, start, end)
}

fn has_mosaic_clamp_280(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    match img.arch {
        Arch::Arm64 => {
            let steps = func_decode::decode_func(img, start, end);
            steps.iter().any(|s| {
                matches!(
                    s.op,
                    StepOp::MovImm {
                        value: 0x438c_0000,
                        ..
                    }
                )
            })
        }
        Arch::X64 => is_mosaic_single_row_x64(img, start, end),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn is_mosaic_single_row_x64(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic};

    let Some(bytes) = img
        .text
        .slice_at(start, end.saturating_sub(start).min(0xa00) as usize)
    else {
        return false;
    };
    let mut dec = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE);
    while dec.can_decode() {
        let insn = dec.decode();
        if insn.mnemonic() == Mnemonic::Minss && insn.is_ip_rel_memory_operand() {
            let tgt = insn.ip_rel_memory_address();
            if img.read_va(tgt, 4) == Some(&280.0f32.to_le_bytes()[..]) {
                return true;
            }
        }
    }
    false
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn is_mosaic_single_row_x64(_img: &BinaryImage<'_>, _start: u64, _end: u64) -> bool {
    false
}

/// Checks whether `[start, end)` is `RawVec::<MosaicRow>::grow_one` (`size 0x18..=0x60`,
/// passes `elem_size = 0x20` and calls `RawVecInner::grow_one`).
fn is_mosaic_row_grow_fn(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    let size = end.saturating_sub(start);
    if !(0x18..=0x60).contains(&size) {
        return false;
    }
    let steps = func_decode::decode_func(img, start, end);
    let has_elem_32 = steps.iter().any(|s| {
        matches!(
            s.op,
            StepOp::MovImm { value: 0x20, .. }
                | StepOp::Store {
                    imm: Some(0x20),
                    ..
                }
        )
    });
    let call_count = steps
        .iter()
        .filter(|s| matches!(s.op, StepOp::Call { .. }))
        .count();
    let has_tail = steps
        .iter()
        .any(|s| matches!(s.op, StepOp::Jump { target } if target < start || target >= end));
    has_elem_32 && ((2..=4).contains(&call_count) || ((1..=2).contains(&call_count) && has_tail))
}
