//! Sticker send check (`sticker_send_reason_rva`).
//!
//! A small store wrapper builds `UserCapabilities`, copies its "custom stickers everywhere" byte
//! into a check context and asks `fn(ctx, sticker) -> u8` whether the sticker may be sent in the
//! channel. The send validation, the sticker picker and sticker autocomplete all ask it.

use std::collections::{BTreeSet, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::BinaryImage;

use super::{FakeNitroSigs, follow_tail_jumps};

/// Largest store wrapper around the check (`0xEA` bytes on Windows x64, `0x244` on macOS arm64).
const MAX_WRAPPER_SIZE: u64 = 0x400;

/// Largest standalone sticker context-builder wrapper (`0xE0` bytes on Windows x64 `2.0.101321`)
/// when `sticker_send_reason` is called by the parent wrapper instead of directly.
const MAX_CTX_WRAPPER_SIZE: u64 = 0x180;
const MAX_PARENT_WRAPPER_SIZE: u64 = 0x100;

/// Returns true if `va` reads the sticker's `available` (`+0x118`) and `type` (`+0x119`) bytes and
/// the context's "stickers everywhere" (`+0x30`) and external-sticker permission (`+0x31`) bytes.
pub(super) fn looks_like_sticker_send_reason(img: &BinaryImage<'_>, va: u64) -> bool {
    let mut seen = [false; 4];
    for s in func_decode::decode_func_at(img, va) {
        if let StepOp::Load {
            offset, size: 1, ..
        } = s.op
        {
            match offset {
                0x118 => seen[0] = true,
                0x119 => seen[1] = true,
                0x30 => seen[2] = true,
                0x31 => seen[3] = true,
                _ => {}
            }
        }
    }
    seen.iter().all(|&b| b)
}

/// Finds the check among the callees of small `build_user_caps` callers. Fails closed unless
/// exactly one function matches.
pub(super) fn locate_sticker_send_reason(
    img: &BinaryImage<'_>,
    build_user_caps_va: Option<u64>,
    caller_hits: &[(u64, u64)],
    sigs: &mut FakeNitroSigs,
) {
    let Some(caps_va) = build_user_caps_va else {
        return;
    };
    let wrappers: BTreeSet<(u64, u64)> = caller_hits
        .iter()
        .filter(|&&(_, dst)| dst == caps_va)
        .filter_map(|&(site, _)| img.find_function(site))
        .filter(|r| r.end.saturating_sub(r.start) <= MAX_WRAPPER_SIZE)
        .map(|r| (r.start, r.end))
        .collect();
    let mut found = BTreeSet::new();
    for &(start, end) in &wrappers {
        for (_, raw) in func_decode::func_calls(img, start, end) {
            let dst = follow_tail_jumps(img, raw, 3);
            if dst != caps_va && looks_like_sticker_send_reason(img, dst) {
                found.insert(dst);
            }
        }
    }
    if found.is_empty() {
        // In builds such as `2.0.101321`, a tiny wrapper calls a small `build_user_caps`
        // context-builder helper and then calls `sticker_send_reason` directly.
        let ctx_wrappers: HashSet<u64> = wrappers
            .iter()
            .filter(|&&(s, e)| e.saturating_sub(s) <= MAX_CTX_WRAPPER_SIZE)
            .map(|&(s, _)| s)
            .collect();
        let parent_wrappers: BTreeSet<(u64, u64)> = func_decode::find_callers(img, &ctx_wrappers)
            .into_iter()
            .filter_map(|(site, _)| img.find_function(site))
            .filter(|r| r.end.saturating_sub(r.start) <= MAX_PARENT_WRAPPER_SIZE)
            .map(|r| (r.start, r.end))
            .collect();
        for (start, end) in parent_wrappers {
            for (_, raw) in func_decode::func_calls(img, start, end) {
                let dst = follow_tail_jumps(img, raw, 3);
                if dst != caps_va
                    && !ctx_wrappers.contains(&dst)
                    && looks_like_sticker_send_reason(img, dst)
                {
                    found.insert(dst);
                }
            }
        }
    }
    if found.len() == 1 {
        sigs.sticker_send_reason_rva = found.first().map(|&va| img.va_to_rva(va));
    }
}
