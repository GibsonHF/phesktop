use serde::{Deserialize, Serialize};

use crate::image::{Arch, BinaryFormat, BinaryImage};

const TOGGLE_PROLOGUE: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x53, 0x48, 0x83, 0xec, 0x38, 0x89, 0xd3, 0x49, 0x89,
    0xf7, 0x49, 0x89, 0xfe,
];
const SILENT_SET_PROLOGUE: [u8; 18] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x53, 0x48, 0x83, 0xec, 0x38, 0x89, 0xd5, 0x49, 0x89, 0xf6,
    0x48, 0x89, 0xfb,
];
const COLLAPSE_ALL_PROLOGUE: [u8; 35] = [
    0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89, 0xfb, 0x48, 0xc7, 0x44, 0x24, 0x08, 0x00, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x08, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24,
    0x18, 0x00, 0x00, 0x00, 0x00,
];
const KEY_LOAD: [u8; 3] = [0x48, 0x8b, 0x05];
const KEY_STORE: [u8; 5] = [0x48, 0x89, 0x44, 0x24, 0x30];
const KEY_VECTOR_LOAD: [u8; 3] = [0x0f, 0x10, 0x05];
const KEY_VECTOR_STORE: [u8; 5] = [0x0f, 0x29, 0x44, 0x24, 0x20];
const KEY_ARG: [u8; 5] = [0x48, 0x8d, 0x7c, 0x24, 0x20];
const KEY_CHECK_CALL: [u8; 2] = [0xff, 0x15];
const KEY_CHECK_TEST: [u8; 2] = [0x84, 0xc0];
const RSI_MOVE_LEN: usize = 3;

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
    let silent_sets = candidates(img, &SILENT_SET_PROLOGUE, true);
    let collapses = candidates(img, &COLLAPSE_ALL_PROLOGUE, false);
    let mut found = None;
    for &(toggle, statics) in &toggles {
        let silent = matching(&silent_sets, statics);
        let collapse = matching(&collapses, statics);
        let (Some(silent_set_va), Some(collapse_all_va)) = (silent, collapse) else {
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
    let at = expect(img, at, &KEY_LOAD)?;
    let id_va = rip_target(img, at)?;
    let at = expect(img, at + 4, &KEY_STORE)?;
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
