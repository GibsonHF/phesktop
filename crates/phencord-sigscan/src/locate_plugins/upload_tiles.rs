use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{decode_func, decode_func_at, find_callers, through_outlined, Step, StepOp};
use crate::image::{Arch, BinaryImage};

const RCX: u8 = 1;
const RSP: u8 = 4;
const RSI: u8 = 6;

fn callers_of(img: &BinaryImage<'_>, targets: &BTreeSet<u64>) -> BTreeSet<u64> {
    let targets: HashSet<u64> = targets.iter().copied().collect();
    find_callers(img, &targets)
        .into_iter()
        .filter_map(|(site, _)| img.find_function(site).map(|f| f.start))
        .collect()
}

pub(super) fn locate_upload_id_off(
    img: &BinaryImage<'_>,
    action_bar_funcs: &BTreeSet<u64>,
    filename_off: usize,
) -> Option<usize> {
    if img.arch != Arch::X64 || action_bar_funcs.is_empty() {
        return None;
    }
    let wrappers = callers_of(img, action_bar_funcs);
    let mut offsets = BTreeSet::new();
    for tray in callers_of(img, &wrappers) {
        let steps = decode_func_at(img, tray);
        for (idx, step) in steps.iter().enumerate() {
            let StepOp::Call { target } = step.op else {
                continue;
            };
            if wrappers.contains(&through_outlined(img, target)) {
                offsets.extend(id_off_at_call(&steps, idx, filename_off as i64));
            }
        }
    }
    (offsets.len() == 1).then(|| offsets.pop_first()).flatten()
}

fn id_off_at_call(steps: &[Step], call_idx: usize, filename_off: i64) -> Option<usize> {
    let slot = steps[call_idx.saturating_sub(16)..call_idx]
        .iter()
        .rev()
        .find_map(|s| match s.op {
            StepOp::Load {
                reg: RSI,
                base: RSP,
                offset,
                size: 8,
            } => Some(offset),
            _ => None,
        })?;
    steps.windows(2).find_map(|pair| {
        let (
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            },
            StepOp::Store {
                reg: Some(stored),
                base: RSP,
                offset: stored_at,
                size: 8,
                ..
            },
        ) = (pair[0].op, pair[1].op)
        else {
            return None;
        };
        let loads_field = |want: i64| {
            steps.iter().any(|s| {
                matches!(s.op, StepOp::Load { base: b, offset: o, .. } if b == base && o == want)
            })
        };
        let same_upload = stored == reg
            && stored_at == slot
            && base != RSP
            && loads_field(filename_off + 8)
            && loads_field(filename_off + 16);
        same_upload.then(|| usize::try_from(offset).ok()).flatten()
    })
}

pub(super) fn locate_upload_spawn(img: &BinaryImage<'_>, id_off: usize) -> Option<u64> {
    if img.arch != Arch::X64 {
        return None;
    }
    let mut found = BTreeSet::new();
    for (at, window) in img.text.bytes.windows(8).enumerate() {
        let Some((base, field)) = cmp_dword_field_one(window) else {
            continue;
        };
        if field >= id_off {
            continue;
        }
        let Some(func) = img.find_function(img.text.va + at as u64) else {
            continue;
        };
        if !found.contains(&func.start)
            && loads_upload_id(&decode_func(img, func.start, func.end), base, id_off as i64)
        {
            found.insert(func.start);
        }
    }
    (found.len() == 1).then(|| found.pop_first()).flatten()
}

fn cmp_dword_field_one(window: &[u8]) -> Option<(u8, usize)> {
    let (high, rest) = match window {
        [0x41, rest @ ..] => (8, rest),
        rest => (0, rest),
    };
    let &[0x83, modrm, ref tail @ ..] = rest else {
        return None;
    };
    if modrm & 0xf8 != 0xb8 {
        return None;
    }
    let low = modrm & 7;
    let tail = match (low, tail) {
        (4, [0x24, tail @ ..]) => tail,
        (4, _) => return None,
        _ => tail,
    };
    let &[a, b, c, d, 1, ..] = tail else {
        return None;
    };
    Some((high + low, u32::from_le_bytes([a, b, c, d]) as usize))
}

fn loads_upload_id(steps: &[Step], base: u8, id_off: i64) -> bool {
    steps
        .iter()
        .take(32)
        .any(|s| matches!(s.op, StepOp::MovReg { rd, rm: RCX } if rd == base))
        && steps.iter().any(|s| {
            matches!(s.op, StepOp::Load { base: b, offset, size: 8, .. } if b == base && offset == id_off)
        })
}

#[cfg(test)]
#[path = "tests_upload_tiles.rs"]
mod tests;
