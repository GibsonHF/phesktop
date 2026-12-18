//! x86-64 instruction decoder into normalized [`Step`]s.

use super::Step;

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
pub(super) fn decode_x64<F>(
    start: u64,
    bytes: &[u8],
    vtable_calls_as_loads: bool,
    resolve_got: F,
) -> Vec<Step>
where
    F: Fn(u64) -> Option<u64>,
{
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
    use super::StepOp;

    fn reg_id(r: Register) -> u8 {
        match r {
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
            _ => 255,
        }
    }

    fn mem_bytes(sz: iced_x86::MemorySize) -> u8 {
        use iced_x86::MemorySize;
        match sz {
            MemorySize::UInt8 | MemorySize::Int8 => 1,
            MemorySize::UInt16 | MemorySize::Int16 => 2,
            MemorySize::UInt32 | MemorySize::Int32 | MemorySize::Float32 => 4,
            _ => 8,
        }
    }

    fn imm_signed(insn: &iced_x86::Instruction, op: u32) -> Option<i64> {
        match insn.op_kind(op) {
            OpKind::Immediate8 => Some(insn.immediate8() as i8 as i64),
            OpKind::Immediate8to16 => Some(insn.immediate8to16() as i64),
            OpKind::Immediate8to32 => Some(insn.immediate8to32() as i64),
            OpKind::Immediate8to64 => Some(insn.immediate8to64()),
            OpKind::Immediate16 => Some(insn.immediate16() as i16 as i64),
            OpKind::Immediate32 => Some(insn.immediate32() as i32 as i64),
            OpKind::Immediate32to64 => Some(insn.immediate32to64()),
            OpKind::Immediate64 => Some(insn.immediate64() as i64),
            _ => None,
        }
    }

    fn imm_unsigned(insn: &iced_x86::Instruction, op: u32) -> Option<u64> {
        match insn.op_kind(op) {
            OpKind::Immediate8
            | OpKind::Immediate8to16
            | OpKind::Immediate8to32
            | OpKind::Immediate8to64
            | OpKind::Immediate16
            | OpKind::Immediate32
            | OpKind::Immediate32to64
            | OpKind::Immediate64 => Some(insn.immediate(op)),
            _ => None,
        }
    }

    let mut dec = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE);
    let mut out = Vec::new();
    let mut pending_push_imm: Option<u64> = None;
    let mut addr_regs: [Option<u64>; 16] = [None; 16];
    while dec.can_decode() {
        let insn = dec.decode();
        let va = insn.ip();
        let len = insn.len() as u8;
        let mn = insn.mnemonic();

        if mn == Mnemonic::Push {
            if let Some(v) = imm_unsigned(&insn, 0) {
                pending_push_imm = Some(v);
                out.push(Step {
                    va,
                    len,
                    op: StepOp::Other,
                });
                continue;
            }
        }
        let pushed_imm = pending_push_imm.take();
        let mut loaded_from_got = false;

        let op = match mn {
            Mnemonic::Pop if insn.op0_kind() == OpKind::Register && pushed_imm.is_some() => {
                StepOp::MovImm {
                    reg: reg_id(insn.op0_register()),
                    value: pushed_imm.unwrap(),
                }
            }
            Mnemonic::Call if insn.op0_kind() == OpKind::NearBranch64 => StepOp::Call {
                target: insn.near_branch64(),
            },
            Mnemonic::Call
                if insn.op0_kind() == OpKind::Memory && insn.memory_base() == Register::RIP =>
            {
                match resolve_got(insn.memory_displacement64()) {
                    Some(target) => StepOp::Call { target },
                    None => StepOp::Other,
                }
            }
            Mnemonic::Call if insn.op0_kind() == OpKind::Register => {
                match addr_regs.get(reg_id(insn.op0_register()) as usize).copied().flatten() {
                    Some(target) => StepOp::Call { target },
                    None => StepOp::Other,
                }
            }
            Mnemonic::Jmp if insn.op0_kind() == OpKind::Register => {
                match addr_regs.get(reg_id(insn.op0_register()) as usize).copied().flatten() {
                    Some(target) => StepOp::Jump { target },
                    None => StepOp::Other,
                }
            }
            Mnemonic::Jmp if insn.op0_kind() == OpKind::NearBranch64 => StepOp::Jump {
                target: insn.near_branch64(),
            },
            Mnemonic::Jmp
                if insn.op0_kind() == OpKind::Memory && insn.memory_base() == Register::RIP =>
            {
                match resolve_got(insn.memory_displacement64()) {
                    Some(target) => StepOp::Jump { target },
                    None => StepOp::Other,
                }
            }
            Mnemonic::Call | Mnemonic::Jmp
                if vtable_calls_as_loads
                    && insn.op0_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None
                    && insn.memory_index() == Register::None =>
            {
                StepOp::Load {
                    reg: 255,
                    base: reg_id(insn.memory_base()),
                    offset: insn.memory_displacement64() as i64,
                    size: 8,
                }
            }
            Mnemonic::Je
            | Mnemonic::Jne
            | Mnemonic::Ja
            | Mnemonic::Jae
            | Mnemonic::Jb
            | Mnemonic::Jbe
            | Mnemonic::Jg
            | Mnemonic::Jge
            | Mnemonic::Jl
            | Mnemonic::Jle => StepOp::CondBranch,
            Mnemonic::Ret => StepOp::Ret,
            Mnemonic::Lea
                if insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Memory
                    && insn.memory_base() == Register::RIP =>
            {
                StepOp::Addr {
                    reg: reg_id(insn.op0_register()),
                    target: insn.memory_displacement64(),
                }
            }
            Mnemonic::Lea
                if insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None
                    && insn.memory_index() == Register::None =>
            {
                StepOp::AddImm {
                    rd: reg_id(insn.op0_register()),
                    rn: reg_id(insn.memory_base()),
                    imm: insn.memory_displacement64() as i64,
                }
            }
            Mnemonic::Add if insn.op0_kind() == OpKind::Register => {
                if let Some(imm) = imm_signed(&insn, 1) {
                    let r = reg_id(insn.op0_register());
                    StepOp::AddImm { rd: r, rn: r, imm }
                } else {
                    StepOp::Other
                }
            }
            Mnemonic::Sub if insn.op0_kind() == OpKind::Register => {
                if let Some(imm) = imm_signed(&insn, 1) {
                    let r = reg_id(insn.op0_register());
                    StepOp::AddImm {
                        rd: r,
                        rn: r,
                        imm: imm.wrapping_neg(),
                    }
                } else {
                    StepOp::Other
                }
            }
            Mnemonic::Xor
                if insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Register
                    && reg_id(insn.op0_register()) == reg_id(insn.op1_register()) =>
            {
                StepOp::MovImm {
                    reg: reg_id(insn.op0_register()),
                    value: 0,
                }
            }
            Mnemonic::Mov
                if insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Register =>
            {
                StepOp::MovReg {
                    rd: reg_id(insn.op0_register()),
                    rm: reg_id(insn.op1_register()),
                }
            }
            Mnemonic::Mov
                if insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Memory
                    && insn.memory_base() == Register::RIP =>
            {
                match resolve_got(insn.memory_displacement64()) {
                    Some(target) => {
                        loaded_from_got = true;
                        StepOp::Addr {
                            reg: reg_id(insn.op0_register()),
                            target,
                        }
                    }
                    None => StepOp::Other,
                }
            }
            Mnemonic::Mov | Mnemonic::Movzx
                if insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None =>
            {
                let sz = mem_bytes(insn.memory_size());
                StepOp::Load {
                    reg: reg_id(insn.op0_register()),
                    base: reg_id(insn.memory_base()),
                    offset: insn.memory_displacement64() as i64,
                    size: sz,
                }
            }
            Mnemonic::Cmp | Mnemonic::Test
                if insn.op0_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None =>
            {
                let sz = mem_bytes(insn.memory_size());
                StepOp::Load {
                    reg: 255,
                    base: reg_id(insn.memory_base()),
                    offset: insn.memory_displacement64() as i64,
                    size: sz,
                }
            }
            Mnemonic::Mov
                if insn.op0_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None =>
            {
                let sz = mem_bytes(insn.memory_size());
                let (reg, imm) = match insn.op1_kind() {
                    OpKind::Register => (Some(reg_id(insn.op1_register())), None),
                    _ => (None, imm_unsigned(&insn, 1)),
                };
                StepOp::Store {
                    reg,
                    base: reg_id(insn.memory_base()),
                    offset: insn.memory_displacement64() as i64,
                    size: sz,
                    imm,
                }
            }
            Mnemonic::And
                if insn.op0_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None
                    && imm_unsigned(&insn, 1) == Some(0) =>
            {
                let sz = mem_bytes(insn.memory_size());
                StepOp::Store {
                    reg: None,
                    base: reg_id(insn.memory_base()),
                    offset: insn.memory_displacement64() as i64,
                    size: sz,
                    imm: Some(0),
                }
            }
            Mnemonic::Or
                if insn.op0_kind() == OpKind::Memory
                    && insn.memory_base() != Register::RIP
                    && insn.memory_base() != Register::None
                    && imm_signed(&insn, 1) == Some(-1) =>
            {
                let sz = mem_bytes(insn.memory_size());
                let all_ones = match sz {
                    1 => 0xff,
                    2 => 0xffff,
                    4 => 0xffff_ffff,
                    _ => u64::MAX,
                };
                StepOp::Store {
                    reg: None,
                    base: reg_id(insn.memory_base()),
                    offset: insn.memory_displacement64() as i64,
                    size: sz,
                    imm: Some(all_ones),
                }
            }
            Mnemonic::Mov if insn.op0_kind() == OpKind::Register => {
                if let Some(value) = imm_unsigned(&insn, 1) {
                    StepOp::MovImm {
                        reg: reg_id(insn.op0_register()),
                        value,
                    }
                } else {
                    StepOp::Other
                }
            }
            _ => StepOp::Other,
        };
        match op {
            StepOp::Addr { reg, target } if loaded_from_got => {
                if let Some(slot) = addr_regs.get_mut(reg as usize) {
                    *slot = Some(target);
                }
            }
            StepOp::Call { .. } => {
                for reg in [0, 1, 2, 6, 7, 8, 9, 10, 11] {
                    addr_regs[reg] = None;
                }
            }
            _ if insn.op0_kind() == OpKind::Register => {
                if let Some(slot) = addr_regs.get_mut(reg_id(insn.op0_register()) as usize) {
                    *slot = None;
                }
            }
            _ => {}
        }
        out.push(Step { va, len, op });
    }
    out
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
pub(super) fn decode_x64<F>(
    _start: u64,
    _bytes: &[u8],
    _vtable_calls_as_loads: bool,
    _resolve_got: F,
) -> Vec<Step>
where
    F: Fn(u64) -> Option<u64>,
{
    Vec::new()
}

#[cfg(all(test, any(target_arch = "x86_64", feature = "all-targets")))]
mod tests {
    use super::super::StepOp;
    use super::*;

    #[test]
    fn decode_x64_emits_add_mov_zero_push_pop_cmp_and_or_ops() {
        let code: &[u8] = &[
            0x48, 0x8d, 0x81, 0x80, 0x01, 0x00, 0x00, // lea rax, [rcx + 0x180]
            0x48, 0x81, 0xc0, 0x80, 0xfe, 0xff, 0xff, // add rax, -0x180
            0x48, 0x83, 0xec, 0x28, // sub rsp, 0x28
            0x31, 0xc0, // xor eax, eax
            0x48, 0x89, 0xca, // mov rdx, rcx
            0x6a, 0x07, // push 7
            0x58, // pop rax
            0x80, 0xb9, 0x5c, 0x06, 0x00, 0x00, 0x07, // cmp byte ptr [rcx + 0x65c], 7
            0x48, 0x83, 0x61, 0x10, 0x00, // and qword ptr [rcx + 0x10], 0
            0x83, 0x49, 0x20, 0xff, // or dword ptr [rcx + 0x20], -1
        ];
        let steps = decode_x64(0x1000, code, false, |_| None);
        let ops: Vec<StepOp> = steps.into_iter().map(|s| s.op).collect();
        assert_eq!(
            ops,
            vec![
                StepOp::AddImm {
                    rd: 0,
                    rn: 1,
                    imm: 0x180
                },
                StepOp::AddImm {
                    rd: 0,
                    rn: 0,
                    imm: -0x180
                },
                StepOp::AddImm {
                    rd: 4,
                    rn: 4,
                    imm: -0x28
                },
                StepOp::MovImm { reg: 0, value: 0 },
                StepOp::MovReg { rd: 2, rm: 1 },
                StepOp::Other, // push 7
                StepOp::MovImm { reg: 0, value: 7 },
                StepOp::Load {
                    reg: 255,
                    base: 1,
                    offset: 0x65c,
                    size: 1
                },
                StepOp::Store {
                    reg: None,
                    base: 1,
                    offset: 0x10,
                    size: 8,
                    imm: Some(0)
                },
                StepOp::Store {
                    reg: None,
                    base: 1,
                    offset: 0x20,
                    size: 4,
                    imm: Some(0xffff_ffff)
                },
            ]
        );
    }
}
