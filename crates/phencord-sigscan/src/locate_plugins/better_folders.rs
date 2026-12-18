use serde::{Deserialize, Serialize};

use std::collections::HashSet;

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage};

const TOGGLE_PROLOGUE: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x53, 0x48, 0x83, 0xec, 0x38, 0x89, 0xd3, 0x49, 0x89,
    0xf7, 0x49, 0x89, 0xfe,
];
const SILENT_SET_PUSHES: [u8; 5] = [0x55, 0x41, 0x57, 0x41, 0x56];
const SILENT_SET_EXTRA_PUSH: [u8; 2] = [0x41, 0x54];
const SILENT_SET_FRAME: [u8; 4] = [0x53, 0x48, 0x83, 0xec];
const SILENT_SET_ARGS: [u8; 8] = [0x89, 0xd5, 0x49, 0x89, 0xf6, 0x48, 0x89, 0xfb];
const COLLAPSE_ALL_PROLOGUE: [u8; 35] = [
    0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89, 0xfb, 0x48, 0xc7, 0x44, 0x24, 0x08, 0x00, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x08, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24,
    0x18, 0x00, 0x00, 0x00, 0x00,
];
const KEY_STORE_SLOT: [u8; 2] = [0x24, 0x30];
const KEY_VECTOR_LOAD: [u8; 3] = [0x0f, 0x10, 0x05];
const KEY_VECTOR_STORE: [u8; 5] = [0x0f, 0x29, 0x44, 0x24, 0x20];
const KEY_ARG: [u8; 5] = [0x48, 0x8d, 0x7c, 0x24, 0x20];
const KEY_CHECK_CALL: [u8; 2] = [0xff, 0x15];
const KEY_CHECK_TEST: [u8; 2] = [0x84, 0xc0];
const RSI_MOVE_LEN: usize = 3;
const MAX_TOGGLE_BYTES: u64 = 0x40;
const TOGGLE_FLIP: [u8; 2] = [0x34, 0x01];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BetterFolderSigs {
    pub toggle_rva: u64,
    pub silent_set_rva: u64,
    pub collapse_all_rva: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyStatics {
    id_va: u64,
    vector_va: u64,
    check_slot_va: Option<u64>,
}

pub(super) fn locate_better_folders(img: &BinaryImage<'_>) -> Option<BetterFolderSigs> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let toggles = candidates(img, &TOGGLE_PROLOGUE, true);
    let silent_sets = silent_set_candidates(img);
    let collapses = candidates(img, &COLLAPSE_ALL_PROLOGUE, false);
    let mut found = None;
    for &(silent_set_va, statics) in &silent_sets {
        let toggle = matching(&toggles, statics)
            .or_else(|| forwarding_toggle(img, silent_set_va).filter(|_| toggles.is_empty()));
        let (Some(toggle), Some(collapse_all_va)) = (toggle, matching(&collapses, statics)) else {
            continue;
        };
        let sigs = BetterFolderSigs {
            toggle_rva: img.va_to_rva(toggle),
            silent_set_rva: img.va_to_rva(silent_set_va),
            collapse_all_rva: img.va_to_rva(collapse_all_va),
        };
        if found.replace(sigs).is_some() {
            return None;
        }
    }
    found
}

fn forwarding_toggle(img: &BinaryImage<'_>, silent_set_va: u64) -> Option<u64> {
    let mut toggles: Vec<u64> = func_decode::find_callers(img, &HashSet::from([silent_set_va]))
        .into_iter()
        .filter_map(|(site, _)| img.find_function(site))
        .filter(|fr| fr.end - fr.start <= MAX_TOGGLE_BYTES)
        .filter(|fr| {
            let calls: Vec<u64> = func_decode::decode_func(img, fr.start, fr.end)
                .iter()
                .filter_map(|s| match s.op {
                    StepOp::Call { target } => Some(target),
                    _ => None,
                })
                .collect();
            let flips = img
                .text
                .slice_at(fr.start, (fr.end - fr.start) as usize)
                .is_some_and(|code| memchr::memmem::find(code, &TOGGLE_FLIP).is_some());
            calls.len() == 2 && calls[0] == silent_set_va && flips
        })
        .map(|fr| fr.start)
        .collect();
    toggles.sort_unstable();
    toggles.dedup();
    match toggles[..] {
        [toggle] => Some(toggle),
        _ => None,
    }
}

fn matching(list: &[(u64, KeyStatics)], statics: KeyStatics) -> Option<u64> {
    let mut hits = list.iter().filter(|(_, s)| {
        s.id_va == statics.id_va
            && s.vector_va == statics.vector_va
            && (s.check_slot_va.is_none()
                || statics.check_slot_va.is_none()
                || s.check_slot_va == statics.check_slot_va)
    });
    let first = hits.next()?.0;
    hits.next().is_none().then_some(first)
}

fn silent_set_candidates(img: &BinaryImage<'_>) -> Vec<(u64, KeyStatics)> {
    memchr::memmem::find_iter(img.text.bytes, &SILENT_SET_PUSHES)
        .filter_map(|off| {
            let mut at = off + SILENT_SET_PUSHES.len();
            if let Some(next) = expect(img, at, &SILENT_SET_EXTRA_PUSH) {
                at = next;
            }
            at = expect(img, at, &SILENT_SET_FRAME)? + 1;
            at = expect(img, at, &SILENT_SET_ARGS)?;
            let statics = read_statics(img, at, true)?;
            Some((img.text.va + off as u64, statics))
        })
        .collect()
}

fn candidates(
    img: &BinaryImage<'_>,
    prologue: &[u8],
    checks_key: bool,
) -> Vec<(u64, KeyStatics)> {
    memchr::memmem::find_iter(img.text.bytes, prologue)
        .filter_map(|off| {
            let statics = read_statics(img, off + prologue.len(), checks_key)?;
            Some((img.text.va + off as u64, statics))
        })
        .collect()
}

fn rip_target(img: &BinaryImage<'_>, disp_at: usize) -> Option<u64> {
    let raw = img.text.bytes.get(disp_at..disp_at + 4)?;
    let disp = i64::from(i32::from_le_bytes(raw.try_into().ok()?));
    let next = img.text.va as i64 + disp_at as i64 + 4;
    u64::try_from(next + disp).ok()
}

fn expect(img: &BinaryImage<'_>, at: usize, bytes: &[u8]) -> Option<usize> {
    let end = at + bytes.len();
    (img.text.bytes.get(at..end)? == bytes).then_some(end)
}

fn read_statics(img: &BinaryImage<'_>, at: usize, checks_key: bool) -> Option<KeyStatics> {
    let [rex, opcode, modrm] = img.text.bytes.get(at..at + 3)?.try_into().ok()?;
    if !matches!(rex, 0x48 | 0x4c) || opcode != 0x8b || modrm & 0xc7 != 0x05 {
        return None;
    }
    let key_reg = ((modrm >> 3) & 7) | ((rex & 4) << 1);
    let at = at + 3;
    let id_va = rip_target(img, at)?;
    let store = [rex, 0x89, 0x44 | ((key_reg & 7) << 3)];
    let at = expect(img, at + 4, &store)?;
    let at = expect(img, at, &KEY_STORE_SLOT)?;
    let at = expect(img, at, &KEY_VECTOR_LOAD)?;
    let vector_va = rip_target(img, at)?;
    let at = expect(img, at + 4, &KEY_VECTOR_STORE)?;
    let at = expect(img, at, &KEY_ARG)?;
    if !checks_key {
        return Some(KeyStatics {
            id_va,
            vector_va,
            check_slot_va: None,
        });
    }
    let at = expect(img, at + RSI_MOVE_LEN, &KEY_CHECK_CALL)?;
    let check_slot_va = rip_target(img, at)?;
    expect(img, at + 4, &KEY_CHECK_TEST)?;
    Some(KeyStatics {
        id_va,
        vector_va,
        check_slot_va: Some(check_slot_va),
    })
}
