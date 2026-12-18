use std::collections::HashSet;

use crate::image::{CodeRef, Section};

/// Scans x86-64 code for RIP-relative `LEA` / `MOV` references to any VA in `targets`.
pub fn find_references(code: &Section<'_>, targets: &HashSet<u64>) -> Vec<CodeRef> {
    if targets.is_empty() || code.bytes.len() < 7 {
        return Vec::new();
    }

    let min_t = *targets.iter().min().unwrap();
    let max_t = *targets.iter().max().unwrap();

    let mut refs = Vec::new();
    let bytes = code.bytes;
    let base_va = code.va;

    // Fast byte scan for REX.W (0x48/0x4c) + LEA (0x8d) / MOV (0x8b) + ModRM (mod=00, rm=101 -> (b & 0xc7) == 0x05).
    for i in 0..bytes.len() - 6 {
        let rex = bytes[i];
        if rex != 0x48 && rex != 0x4c {
            continue;
        }
        let op = bytes[i + 1];
        if op != 0x8d && op != 0x8b {
            continue;
        }
        let modrm = bytes[i + 2];
        if (modrm & 0xc7) != 0x05 {
            continue;
        }
        let disp = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap()) as i64;
        let next_rip = base_va + (i + 7) as u64;
        let cand = (next_rip as i64).wrapping_add(disp) as u64;
        if cand >= min_t && cand <= max_t && targets.contains(&cand) {
            refs.push(CodeRef {
                insn_va: base_va + i as u64,
                target_va: cand,
            });
        }
    }

    refs
}

/// Checks if an x86-64 function's epilogue dereferences a 32-bit color value (`mov eax, [reg]`)
/// vs returning `&mut u32` pointer directly.
pub fn function_returns_loaded_u32(code: &Section<'_>, func_start: u64, func_end: u64) -> bool {
    let Some(bytes) = code.slice_at(func_start, (func_end - func_start) as usize) else {
        return false;
    };
    #[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
    {
        use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
        let mut dec = Decoder::with_ip(64, bytes, func_start, DecoderOptions::NONE);
        let mut insns = Vec::new();
        while dec.can_decode() {
            insns.push(dec.decode());
        }
        for (i, insn) in insns.iter().enumerate() {
            if insn.mnemonic() == Mnemonic::Ret && i >= 1 {
                let win_start = i.saturating_sub(32);
                for prev in &insns[win_start..i] {
                    if prev.mnemonic() == Mnemonic::Mov
                        && prev.op0_kind() == OpKind::Register
                        && matches!(prev.op0_register(), Register::EAX | Register::EDX)
                        && prev.op1_kind() == OpKind::Memory
                        && prev.memory_base() != Register::RSP
                        && prev.memory_base() != Register::RBP
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
    #[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
    {
        let _ = bytes;
        false
    }
}
