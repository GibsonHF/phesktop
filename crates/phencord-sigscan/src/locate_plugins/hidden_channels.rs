use serde::{Deserialize, Serialize};

use crate::image::{Arch, BinaryFormat, BinaryImage};

const PROLOGUE: [u8; 15] = [
    0x49, 0x89, 0xc5, 0x0f, 0xb7, 0x80, 0xbc, 0x00, 0x00, 0x00, 0x83, 0xf8, 0x12, 0x0f, 0x87,
];
const DM_KIND_TEST: [u8; 10] = [0xb9, 0x0a, 0x00, 0x04, 0x00, 0x0f, 0xa3, 0xc1, 0x0f, 0x83];
const GATE_START: [u8; 8] = [0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xfe, 0xff, 0x15];
const GATE_END: [u8; 4] = [0x84, 0xc0, 0x0f, 0x85];
const KIND_LOAD_OFFSET: usize = 3;
const JA_DISP_OFFSET: usize = PROLOGUE.len();
const JAE_DISP_OFFSET: usize = JA_DISP_OFFSET + 4 + DM_KIND_TEST.len();
const SLOT_DISP_OFFSET: usize = GATE_START.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenChannelSigs {
    pub entry_gate_rva: u64,
    pub can_view_rva: u64,
}

pub(super) fn locate_hidden_channels(img: &BinaryImage<'_>) -> Option<HiddenChannelSigs> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let mut found = None;
    for off in memchr::memmem::find_iter(img.text.bytes, &PROLOGUE) {
        let Some(sigs) = verify_gate(img, off) else {
            continue;
        };
        if found.replace(sigs).is_some() {
            return None;
        }
    }
    found
}

fn rel32(bytes: &[u8], at: usize) -> Option<i64> {
    let raw = bytes.get(at..at + 4)?;
    Some(i64::from(i32::from_le_bytes(raw.try_into().ok()?)))
}

fn verify_gate(img: &BinaryImage<'_>, off: usize) -> Option<HiddenChannelSigs> {
    let bytes = img.text.bytes;
    let ja_end = off + JA_DISP_OFFSET + 4;
    let jae_end = off + JAE_DISP_OFFSET + 4;
    if bytes.get(ja_end..ja_end + DM_KIND_TEST.len())? != DM_KIND_TEST {
        return None;
    }
    let ja_target = ja_end as i64 + rel32(bytes, off + JA_DISP_OFFSET)?;
    let jae_target = jae_end as i64 + rel32(bytes, off + JAE_DISP_OFFSET)?;
    if ja_target != jae_target {
        return None;
    }
    let gate = usize::try_from(ja_target).ok()?;
    let call_end = gate + GATE_START.len() + 4;
    if bytes.get(gate..gate + GATE_START.len())? != GATE_START
        || bytes.get(call_end..call_end + GATE_END.len())? != GATE_END
    {
        return None;
    }
    let slot_va = img.text.va as i64 + call_end as i64 + rel32(bytes, gate + SLOT_DISP_OFFSET)?;
    let can_view_va = img.read_ptr(u64::try_from(slot_va).ok()?)?;
    Some(HiddenChannelSigs {
        entry_gate_rva: img.va_to_rva(img.text.va + (off + KIND_LOAD_OFFSET) as u64),
        can_view_rva: img.va_to_rva(can_view_va),
    })
}
