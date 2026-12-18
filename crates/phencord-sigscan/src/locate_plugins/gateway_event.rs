use serde::{Deserialize, Serialize};

use crate::image::{Arch, BinaryImage};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventReg {
    Rbx,
    R12,
    R13,
    R14,
    R15,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayEventLayout {
    pub name_ptr: EventReg,
    pub name_len: EventReg,
    pub observer_count: EventReg,
    pub client_slot: u64,
}

const MAX_CLIENT_SLOT: u64 = 0x40;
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
    let mut hooks = Vec::new();
    for &rva in dispatch_observer_rvas {
        let Some(fr) = img.find_function(img.base_va + rva) else {
            continue;
        };
        if fr.end - fr.start > MAX_FUNCTION_BYTES || !has_wildcard(fr.start, fr.end) {
            continue;
        }
        if let Some((va, _)) = event_hook(img, fr.start, fr.end) {
            hooks.push(va);
        }
    }
    hooks.sort_unstable();
    hooks.dedup();
    match hooks.as_slice() {
        [va] => Some(img.va_to_rva(*va)),
        _ => None,
    }
}

pub(super) fn locate_event_layout(img: &BinaryImage<'_>, hook_rva: u64) -> Option<GatewayEventLayout> {
    let hook_va = img.base_va + hook_rva;
    let fr = img.find_function(hook_va)?;
    event_hook(img, fr.start, fr.end).and_then(|(va, layout)| (va == hook_va).then_some(layout))
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn event_hook(
    img: &BinaryImage<'_>,
    start: u64,
    end: u64,
) -> Option<(u64, GatewayEventLayout)> {
    use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

    fn stack_disp(insn: &Instruction) -> Option<u64> {
        (insn.memory_base() == Register::RSP && insn.memory_index() == Register::None)
            .then(|| insn.memory_displacement64())
    }

    fn loaded_from_stack(insn: &Instruction) -> Option<Register> {
        if insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Memory
            && stack_disp(insn).is_some()
        {
            return Some(insn.op0_register());
        }
        None
    }

    fn loads_from_stack(insn: &Instruction, reg: Register) -> Option<u64> {
        if loaded_from_stack(insn) == Some(reg) {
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

    fn event_reg(reg: Register) -> Option<EventReg> {
        match reg {
            Register::RBX => Some(EventReg::Rbx),
            Register::R12 => Some(EventReg::R12),
            Register::R13 => Some(EventReg::R13),
            Register::R14 => Some(EventReg::R14),
            Register::R15 => Some(EventReg::R15),
            _ => None,
        }
    }

    let bytes = img.text.slice_at(start, (end - start) as usize)?;
    let insns: Vec<Instruction> = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE)
        .iter()
        .collect();

    let mut client_slots: Vec<u64> = insns
        .windows(2)
        .take(PROLOGUE_WINDOW)
        .filter(|w| {
            w[0].mnemonic() == Mnemonic::Mov
                && w[0].op0_register() == Register::RCX
                && w[0].op1_kind() == OpKind::Memory
                && w[0].memory_base() == Register::RAX
                && w[0].memory_displacement64() == 0
        })
        .filter_map(|w| {
            insns
                .iter()
                .skip_while(|i| i.ip() <= w[0].ip())
                .take(8)
                .find_map(|i| stores_to_stack(i, Register::RCX))
        })
        .collect();
    client_slots.sort_unstable();
    client_slots.dedup();
    let [client_slot] = client_slots[..] else {
        return None;
    };
    if client_slot >= MAX_CLIENT_SLOT {
        return None;
    }

    for (idx, w) in insns.windows(6).enumerate() {
        let name_ptr = loaded_from_stack(&w[0]).and_then(event_reg);
        let name_len = loaded_from_stack(&w[1]).and_then(event_reg);
        let payload_ptr = stores_to_stack(&w[4], Register::RAX);
        let payload_len = stores_to_stack(&w[5], Register::RDX);
        let is_payload_getter = w[2].mnemonic() == Mnemonic::Lea
            && w[2].op0_register() == Register::RDI
            && stack_disp(&w[2]).is_some()
            && w[3].mnemonic() == Mnemonic::Call
            && w[3].op0_kind() == OpKind::Memory
            && w[3].memory_base() == Register::RIP;
        let (Some(name_ptr), Some(name_len), Some(ptr_slot), Some(len_slot), true) =
            (name_ptr, name_len, payload_ptr, payload_len, is_payload_getter)
        else {
            continue;
        };
        if name_ptr == name_len || w[4].len() + w[5].len() < MIN_STOLEN_BYTES {
            continue;
        }

        let after = &insns[idx + 6..];
        let Some(count_check) = after.iter().take(NAME_TO_COUNT_WINDOW).position(|i| {
            i.mnemonic() == Mnemonic::Test
                && i.op0_register() == i.op1_register()
                && event_reg(i.op0_register())
                    .is_some_and(|reg| reg != name_ptr && reg != name_len)
        }) else {
            continue;
        };
        let count_reg = after[count_check].op0_register();
        let between = &after[..count_check];
        let count_untouched = between
            .iter()
            .all(|i| !(i.op0_kind() == OpKind::Register && i.op0_register() == count_reg));
        let name_kept = between.iter().any(|i| {
            event_reg(i.op1_register()) == Some(name_ptr) && stores_to_stack(i, i.op1_register()).is_some()
        }) && between.iter().any(|i| {
            event_reg(i.op1_register()) == Some(name_len) && stores_to_stack(i, i.op1_register()).is_some()
        });
        let branch_inside = insns.iter().any(|i| {
            matches!(i.op0_kind(), OpKind::NearBranch64) && i.near_branch64() == w[5].ip()
        });
        let handed_to_observer = insns.iter().any(|i| loads_from_stack(i, Register::RCX) == Some(ptr_slot))
            && insns.iter().any(|i| loads_from_stack(i, Register::R8) == Some(len_slot));
        if count_untouched && name_kept && !branch_inside && handed_to_observer {
            let layout = GatewayEventLayout {
                name_ptr,
                name_len,
                observer_count: event_reg(count_reg)?,
                client_slot,
            };
            return Some((w[4].ip(), layout));
        }
    }
    None
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn event_hook(
    _img: &BinaryImage<'_>,
    _start: u64,
    _end: u64,
) -> Option<(u64, GatewayEventLayout)> {
    None
}
