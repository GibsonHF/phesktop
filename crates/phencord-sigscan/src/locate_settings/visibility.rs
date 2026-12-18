//! Page-range visibility guard (`is_page_visible`) locator for AArch64 and x86-64.

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
use std::collections::BTreeSet;

use crate::image::{Arch, BinaryImage};

use super::VisibilityGuardSig;

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn locate_visibility_guards_x64(img: &BinaryImage<'_>) -> Vec<VisibilityGuardSig> {
    use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

    fn gpr_id(r: Register) -> Option<u8> {
        Some(match r {
            Register::RAX | Register::EAX | Register::AX | Register::AL => 0,
            Register::RCX | Register::ECX | Register::CX | Register::CL => 1,
            Register::RDX | Register::EDX | Register::DX | Register::DL => 2,
            Register::RBX | Register::EBX | Register::BX | Register::BL => 3,
            Register::RSP | Register::ESP | Register::SP | Register::SPL => 4,
            Register::RBP | Register::EBP | Register::BP | Register::BPL => 5,
            Register::RSI | Register::ESI | Register::SI | Register::SIL => 6,
            Register::RDI | Register::EDI | Register::DI | Register::DIL => 7,
            Register::R8 | Register::R8D | Register::R8W | Register::R8L => 8,
            Register::R9 | Register::R9D | Register::R9W | Register::R9L => 9,
            Register::R10 | Register::R10D | Register::R10W | Register::R10L => 10,
            Register::R11 | Register::R11D | Register::R11W | Register::R11L => 11,
            Register::R12 | Register::R12D | Register::R12W | Register::R12L => 12,
            Register::R13 | Register::R13D | Register::R13W | Register::R13L => 13,
            Register::R14 | Register::R14D | Register::R14W | Register::R14L => 14,
            Register::R15 | Register::R15D | Register::R15W | Register::R15L => 15,
            _ => return None,
        })
    }

    fn imm_signed(insn: &Instruction, op: u32) -> Option<i64> {
        match insn.op_kind(op) {
            OpKind::Immediate8 => Some(insn.immediate8() as i8 as i64),
            OpKind::Immediate8to16 => Some(insn.immediate8to16() as i64),
            OpKind::Immediate8to32 => Some(insn.immediate8to32() as i64),
            OpKind::Immediate8to64 => Some(insn.immediate8to64()),
            OpKind::Immediate32 => Some(insn.immediate32() as i32 as i64),
            OpKind::Immediate32to64 => Some(insn.immediate32to64()),
            _ => None,
        }
    }

    fn is_sub9_producer(insn: &Instruction) -> Option<u8> {
        if insn.op0_kind() != OpKind::Register {
            return None;
        }
        let dst = gpr_id(insn.op0_register())?;
        match insn.mnemonic() {
            Mnemonic::Sub if imm_signed(insn, 1) == Some(9) => Some(dst),
            Mnemonic::Add if imm_signed(insn, 1) == Some(-9) => Some(dst),
            Mnemonic::Lea
                if insn.op1_kind() == OpKind::Memory
                    && insn.memory_base() != Register::None
                    && insn.memory_base() != Register::RIP
                    && insn.memory_index() == Register::None
                    && (insn.memory_displacement64() as i64) == -9 =>
            {
                Some(dst)
            }
            _ => None,
        }
    }

    fn is_unsigned_cmp_consumer(m: Mnemonic) -> bool {
        matches!(
            m,
            Mnemonic::Ja
                | Mnemonic::Jae
                | Mnemonic::Jb
                | Mnemonic::Jbe
                | Mnemonic::Seta
                | Mnemonic::Setae
                | Mnemonic::Setb
                | Mnemonic::Setbe
                | Mnemonic::Cmova
                | Mnemonic::Cmovae
                | Mnemonic::Cmovb
                | Mnemonic::Cmovbe
        )
    }

    let bytes = img.text.bytes;
    let base_va = img.text.va;
    if bytes.len() < 4 {
        return Vec::new();
    }

    // Fast pre-filter: locate functions containing an `imm8 == 0x0f` cmp byte pattern near entry,
    // then decode from the real function start with `iced-x86` to enforce instruction boundaries
    // and exact register matching.
    let mut candidate_funcs = BTreeSet::new();
    for i in 0..bytes.len().saturating_sub(2) {
        let is_cmp_0f = ((bytes[i] == 0x83 || bytes[i] == 0x80)
            && (bytes[i + 1] & 0xf8) == 0xf8
            && bytes[i + 2] == 0x0f)
            || (bytes[i] == 0x3c && bytes[i + 1] == 0x0f);
        if !is_cmp_0f {
            continue;
        }
        let va = base_va + i as u64;
        if let Some(range) = img.find_function(va) {
            if va.saturating_sub(range.start) < 160 {
                candidate_funcs.insert((range.start, range.end));
            }
        }
    }

    let mut found = Vec::new();
    let mut insns = Vec::with_capacity(64);

    for (fstart, fend) in candidate_funcs {
        let scan_len = fend.saturating_sub(fstart).min(180) as usize;
        let Some(fbytes) = img.text.slice_at(fstart, scan_len) else {
            continue;
        };
        insns.clear();
        let mut dec = Decoder::with_ip(64, fbytes, fstart, DecoderOptions::NONE);
        while dec.can_decode() {
            let insn = dec.decode();
            if insn.is_invalid() {
                break;
            }
            insns.push(insn);
        }

        for i in 0..insns.len() {
            let Some(dst_reg) = is_sub9_producer(&insns[i]) else {
                continue;
            };
            let max_j = (i + 4).min(insns.len());
            for j in (i + 1)..max_j {
                let cand = &insns[j];
                if cand.mnemonic() == Mnemonic::Cmp
                    && cand.op0_kind() == OpKind::Register
                    && gpr_id(cand.op0_register()) == Some(dst_reg)
                    && matches!(
                        cand.op1_kind(),
                        OpKind::Immediate8
                            | OpKind::Immediate8to16
                            | OpKind::Immediate8to32
                            | OpKind::Immediate8to64
                    )
                    && imm_signed(cand, 1) == Some(0x0f)
                {
                    if cand.ip().saturating_sub(fstart) < 160 {
                        let cmp_len = cand.len();
                        let last_byte = img
                            .text
                            .slice_at(cand.ip(), cmp_len)
                            .and_then(|s| s.last().copied());
                        let followed_by_unsigned = insns[j + 1..]
                            .iter()
                            .take(2)
                            .any(|n| is_unsigned_cmp_consumer(n.mnemonic()));
                        if last_byte == Some(0x0f) && followed_by_unsigned {
                            found.push(VisibilityGuardSig {
                                cmp_rva: img.va_to_rva(cand.ip()),
                                len: cmp_len as u8,
                            });
                        }
                    }
                    break;
                }
                // Stop searching if an intervening instruction overwrites `dst_reg`.
                if cand.op0_kind() == OpKind::Register
                    && gpr_id(cand.op0_register()) == Some(dst_reg)
                    && !matches!(cand.mnemonic(), Mnemonic::Cmp | Mnemonic::Test)
                {
                    break;
                }
            }
        }
    }

    found
}

/// Locates `is_page_visible(page: u8, flags: u64) -> bool` immediately after `page_name_va`
/// and extracts the `Phoenix Dev` page discriminant (`24` on 2.0.101081, `25` on 2.0.101686).
pub(super) fn locate_page_visible_after(
    img: &BinaryImage<'_>,
    page_name_va: u64,
) -> (Option<u64>, u8) {
    let Ok(idx) = img.function_starts.binary_search(&page_name_va) else {
        return (None, 24);
    };
    let end = (idx + 6).min(img.function_starts.len());
    for &cand in &img.function_starts[idx + 1..end] {
        let Some(range) = img.find_function(cand) else {
            continue;
        };
        let sz = range.end.saturating_sub(range.start) as usize;
        if !(0x40..=0x240).contains(&sz) {
            continue;
        }
        let Some(bytes) = img.text.slice_at(range.start, sz) else {
            continue;
        };
        match img.arch {
            Arch::Arm64 => {
                let mut has_bit32 = false;
                let mut has_bit40 = false;
                let mut max_page = 0u8;
                for chunk in bytes.as_chunks::<4>().0 {
                    let w = u32::from_le_bytes(*chunk);
                    // `ubfx xD, x1, #32, #1` (`0xd360_8020 | rd`)
                    if (w & 0xffff_ffe0) == 0xd360_8020 {
                        has_bit32 = true;
                    }
                    // `ubfx xD, x1, #40, #1` (`0xd368_a020 | rd`) or `#40, #8` (`0xd368_bc20 | rd`)
                    if (w & 0xffff_ffe0) == 0xd368_a020 || (w & 0xffff_ffe0) == 0xd368_bc20 {
                        has_bit40 = true;
                    }
                    // `cmp wN, #imm12` (`0x7100_001f`)
                    if (w & 0xffc0_001f) == 0x7100_001f {
                        let imm = (w >> 10) & 0xfff;
                        if (0x14..=0x28).contains(&imm) {
                            max_page = max_page.max(imm as u8);
                        }
                    }
                }
                if has_bit32 && has_bit40 {
                    let page = if max_page >= 0x14 { max_page } else { 24 };
                    return (Some(img.va_to_rva(range.start)), page);
                }
            }
            Arch::X64 => {
                #[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
                {
                    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind};
                    let mut dec = Decoder::with_ip(64, bytes, range.start, DecoderOptions::NONE);
                    let mut has_bit32 = false;
                    let mut has_bit40 = false;
                    let mut max_page = 0u8;
                    while dec.can_decode() {
                        let insn = dec.decode();
                        match insn.mnemonic() {
                            Mnemonic::Shr if insn.op1_kind() == OpKind::Immediate8 => {
                                match insn.immediate8() {
                                    0x20 => has_bit32 = true,
                                    0x28 => has_bit40 = true,
                                    _ => {}
                                }
                            }
                            Mnemonic::Cmp if insn.op0_kind() == OpKind::Register => {
                                let imm = match insn.op1_kind() {
                                    OpKind::Immediate8 => Some(insn.immediate8() as u64),
                                    OpKind::Immediate8to32 => Some(insn.immediate8to32() as u64),
                                    OpKind::Immediate32 => Some(insn.immediate32() as u64),
                                    _ => None,
                                };
                                if let Some(v) = imm {
                                    if (0x14..=0x28).contains(&v) {
                                        max_page = max_page.max(v as u8);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if has_bit32 && has_bit40 {
                        let page = if max_page >= 0x14 { max_page } else { 24 };
                        return (Some(img.va_to_rva(range.start)), page);
                    }
                }
            }
        }
    }
    (None, 24)
}

/// Locates `is_page_visible` page-range guards (`sub page, #9; cmp page, #15`).
pub fn locate_visibility_guards(img: &BinaryImage<'_>) -> Vec<VisibilityGuardSig> {
    let mut found = Vec::new();
    let bytes = img.text.bytes;
    let base_va = img.text.va;

    match img.arch {
        Arch::Arm64 => {
            let count = bytes.len() / 4;
            for i in 0..count.saturating_sub(5) {
                let w0 = u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
                // `sub wD, wN, #9`: 0x5100_2400 (bits[31:10] == 0x5100_2400 >> 10)
                if (w0 & 0xffff_fc00) == 0x5100_2400 {
                    let rd = w0 & 0x1f;
                    let expected_cmp = 0x7100_3c1f | (rd << 5); // `cmp wD, #15`
                    for j in 1..=3 {
                        let w1 = u32::from_le_bytes(
                            bytes[(i + j) * 4..(i + j) * 4 + 4].try_into().unwrap(),
                        );
                        if w1 == expected_cmp {
                            let va = base_va + (i as u64) * 4;
                            if let Some(range) = img.find_function(va) {
                                if va.saturating_sub(range.start) < 160 {
                                    let cmp_va = base_va + ((i + j) as u64) * 4;
                                    found.push(VisibilityGuardSig {
                                        cmp_rva: img.va_to_rva(cmp_va),
                                        len: 4,
                                    });
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
        Arch::X64 => {
            #[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
            {
                found = locate_visibility_guards_x64(img);
            }
        }
    }

    found.sort_by_key(|g| g.cmp_rva);
    found.dedup_by_key(|g| g.cmp_rva);
    found
}

#[cfg(all(test, any(target_arch = "x86_64", feature = "all-targets")))]
mod tests {
    use super::*;
    use crate::image::{BinaryFormat, PointerMode, Section};

    #[test]
    fn x64_visibility_guards_require_register_match_and_valid_decoding() {
        let base = 0x1000u64;
        // Function 0 (+0x00): valid `lea eax, [rdi - 9]; cmp eax, 0xf; ja +2; ret`
        //   8d 47 f7    lea eax, [rdi - 9]
        //   83 f8 0f    cmp eax, 0xf
        //   77 01       ja +1
        //   c3          ret
        // Function 1 (+0x10): mismatched register `lea eax, [rdi - 9]; cmp ebx, 0xf; ja +1; ret`
        //   8d 47 f7    lea eax, [rdi - 9]
        //   83 fb 0f    cmp ebx, 0xf
        //   77 01       ja +1
        //   c3          ret
        // Function 2 (+0x20): raw bytes inside `mov rax, imm64` (not a real cmp instruction!)
        //   48 b8 8d 47 f7 83 f8 0f 77 01   movabs rax, ...
        //   c3                              ret
        let mut text = vec![0x90u8; 0x40];
        text[0x00..0x09].copy_from_slice(&[0x8d, 0x47, 0xf7, 0x83, 0xf8, 0x0f, 0x77, 0x01, 0xc3]);
        text[0x10..0x19].copy_from_slice(&[0x8d, 0x47, 0xf7, 0x83, 0xfb, 0x0f, 0x77, 0x01, 0xc3]);
        text[0x20..0x2b].copy_from_slice(&[
            0x48, 0xb8, 0x8d, 0x47, 0xf7, 0x83, 0xf8, 0x0f, 0x77, 0x01, 0xc3,
        ]);

        let img = BinaryImage {
            format: BinaryFormat::Elf,
            arch: Arch::X64,
            base_va: base,
            slide: 0,
            text: Section {
                name: ".text".to_owned(),
                va: base,
                bytes: &text,
                executable: true,
            },
            rodata: Vec::new(),
            data: Vec::new(),
            function_starts: vec![base, base + 0x10, base + 0x20],
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        };

        let guards = locate_visibility_guards(&img);
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].cmp_rva, 3);
        assert_eq!(guards[0].len, 3);
    }
}
