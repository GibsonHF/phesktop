use crate::image::{Arch, BinaryImage};

pub const GATEWAY_EVENT_CLIENT_SLOT: u64 = 0x18;

const MAX_FUNCTION_BYTES: u64 = 0x10000;
const MIN_STOLEN_BYTES: usize = 14;
const NAME_TO_COUNT_WINDOW: usize = 24;
const PROLOGUE_WINDOW: usize = 64;

pub(super) fn locate_event_hook(
    img: &BinaryImage<'_>,
    dispatch_observer_rvas: &[u64],
    has_wildcard: impl Fn(u64, u64) -> bool,
) -> Option<u64> {
    if img.arch != Arch::X64 {
        return None;
    }
    for &rva in dispatch_observer_rvas {
        let Some(fr) = img.find_function(img.base_va + rva) else {
            continue;
        };
        if fr.end - fr.start > MAX_FUNCTION_BYTES || !has_wildcard(fr.start, fr.end) {
            continue;
        }
        if let Some(va) = event_hook_va(img, fr.start, fr.end) {
            return Some(img.va_to_rva(va));
        }
    }
    None
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn event_hook_va(img: &BinaryImage<'_>, start: u64, end: u64) -> Option<u64> {
    use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

    fn stack_disp(insn: &Instruction) -> Option<u64> {
        (insn.memory_base() == Register::RSP && insn.memory_index() == Register::None)
            .then(|| insn.memory_displacement64())
    }

    fn loads_from_stack(insn: &Instruction, reg: Register) -> Option<u64> {
        if insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op0_register() == reg
            && insn.op1_kind() == OpKind::Memory
        {
            return stack_disp(insn);
        }
        None
    }

    fn stores_to_stack(insn: &Instruction, reg: Register) -> Option<u64> {
        if insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Memory
            && insn.op1_kind() == OpKind::Register
            && insn.op1_register() == reg
        {
            return stack_disp(insn);
        }
        None
    }

    let bytes = img.text.slice_at(start, (end - start) as usize)?;
    let insns: Vec<Instruction> = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE)
        .iter()
        .collect();

    let client_saved = insns.windows(2).take(PROLOGUE_WINDOW).any(|w| {
        w[0].mnemonic() == Mnemonic::Mov
            && w[0].op0_register() == Register::RCX
            && w[0].op1_kind() == OpKind::Memory
            && w[0].memory_base() == Register::RAX
            && w[0].memory_displacement64() == 0
            && insns
                .iter()
                .skip_while(|i| i.ip() <= w[0].ip())
                .take(8)
                .any(|i| stores_to_stack(i, Register::RCX) == Some(GATEWAY_EVENT_CLIENT_SLOT))
    });
    if !client_saved {
        return None;
    }

    for (idx, w) in insns.windows(6).enumerate() {
        let name_ptr = loads_from_stack(&w[0], Register::R13);
        let name_len = loads_from_stack(&w[1], Register::R14);
        let payload_ptr = stores_to_stack(&w[4], Register::RAX);
        let payload_len = stores_to_stack(&w[5], Register::RDX);
        let is_payload_getter = w[2].mnemonic() == Mnemonic::Lea
            && w[2].op0_register() == Register::RDI
            && stack_disp(&w[2]).is_some()
            && w[3].mnemonic() == Mnemonic::Call
            && w[3].op0_kind() == OpKind::Memory
            && w[3].memory_base() == Register::RIP;
        let (Some(_), Some(_), Some(ptr_slot), Some(len_slot), true) =
            (name_ptr, name_len, payload_ptr, payload_len, is_payload_getter)
        else {
            continue;
        };
        if w[4].len() + w[5].len() < MIN_STOLEN_BYTES {
            continue;
        }

        let after = &insns[idx + 6..];
        let Some(count_check) = after
            .iter()
            .take(NAME_TO_COUNT_WINDOW)
            .position(|i| {
                i.mnemonic() == Mnemonic::Test
                    && i.op0_register() == Register::RBX
                    && i.op1_register() == Register::RBX
            })
        else {
            continue;
        };
        let between = &after[..count_check];
        let rbx_untouched = between
            .iter()
            .all(|i| !(i.op0_kind() == OpKind::Register && i.op0_register() == Register::RBX));
        let name_kept = between
            .iter()
            .any(|i| stores_to_stack(i, Register::R13).is_some())
            && between
                .iter()
                .any(|i| stores_to_stack(i, Register::R14).is_some());
        let branch_inside = insns.iter().any(|i| {
            matches!(i.op0_kind(), OpKind::NearBranch64) && i.near_branch64() == w[5].ip()
        });
        let handed_to_observer = insns.iter().any(|i| loads_from_stack(i, Register::RCX) == Some(ptr_slot))
            && insns.iter().any(|i| loads_from_stack(i, Register::R8) == Some(len_slot));
        if rbx_untouched && name_kept && !branch_inside && handed_to_observer {
            return Some(w[4].ip());
        }
    }
    None
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn event_hook_va(_img: &BinaryImage<'_>, _start: u64, _end: u64) -> Option<u64> {
    None
}
