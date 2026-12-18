//! Locators for the thin `ChannelMap::get` wrappers of `2.0.101989` and the `ChannelMap` entries offset.

use std::collections::BTreeSet;

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

use super::super::shapes::{has_normal_return, only, size};
use super::Func;

const THIN_GETTER_LOOKBACK: usize = 4;

pub(super) fn locate_thin_getters(img: &BinaryImage<'_>, anchors: &[Func]) -> (Option<u64>, Option<u64>) {
    if img.arch != Arch::X64 {
        return (None, None);
    }
    let mut users = BTreeSet::new();
    let mut channels = BTreeSet::new();
    for &anchor in anchors {
        let mut at = anchor.0;
        for _ in 0..THIN_GETTER_LOOKBACK {
            let Some(prev) = img.find_function(at.wrapping_sub(1)) else {
                break;
            };
            at = prev.start;
            match thin_getter_stride(img, (prev.start, prev.end)) {
                Some(0x90) => {
                    users.insert(prev.start);
                }
                Some(0xc0) => {
                    channels.insert(prev.start);
                }
                _ => {}
            }
        }
    }
    (
        only(users).map(|va| img.va_to_rva(va)),
        only(channels).map(|va| img.va_to_rva(va)),
    )
}

/// Matches `ChannelMap::get` as `call index_of; lea r, [i + i*k]; shl r, n; add r, [map + off];
/// cmp i, [map + off + 8]; cmovae; cmove; ret`.
fn thin_getter_stride(img: &BinaryImage<'_>, f: Func) -> Option<usize> {
    if !(0x20..=0x40).contains(&size(f)) || !has_normal_return(img, f) {
        return None;
    }
    let calls = func_decode::decode_func(img, f.0, f.1)
        .iter()
        .filter(|s| matches!(s.op, StepOp::Call { .. }))
        .count();
    if calls != 1 {
        return None;
    }
    let bytes = img.text.slice_at(f.0, size(f) as usize)?;
    let (stride, entries_off) = index_map_stride_and_entries_off(bytes)?;
    let len_off = u8::try_from(entries_off + 8).ok()?;
    let checks_len = bytes
        .windows(4)
        .any(|w| w[0] == 0x48 && w[1] == 0x3b && (w[2] & 0xc0) == 0x40 && w[3] == len_off);
    checks_len.then_some(stride)
}

/// Finds `lea r, [i + i*k]; shl r, n; add r, [map + disp8]` and returns the entry stride with `disp8`.
fn index_map_stride_and_entries_off(bytes: &[u8]) -> Option<(usize, usize)> {
    bytes.windows(12).find_map(|w| {
        let is_lea = w[0] == 0x48 && w[1] == 0x8d;
        let is_shl = w[4] == 0x48 && w[5] == 0xc1;
        let is_add = w[8] == 0x48 && w[9] == 0x03 && (w[10] & 0xc0) == 0x40;
        if !(is_lea && is_shl && is_add) {
            return None;
        }
        match (w[3] & 0xc0, w[7]) {
            (0xc0, 4) => Some((0x90, usize::from(w[11]))),
            (0x40, 6) => Some((0xc0, usize::from(w[11]))),
            _ => None,
        }
    })
}

pub(super) fn getter_entries_off(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    if img.arch != Arch::X64 {
        return None;
    }
    let f = img.find_function(va)?;
    let bytes = img.text.slice_at(f.start, size((f.start, f.end)) as usize)?;
    index_map_stride_and_entries_off(bytes).map(|(_, off)| off)
}
