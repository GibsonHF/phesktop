//! Future layout proof for the `mark_guilds_read` op: flat (`2.0.101652`) or wrapped by Discord's
//! guard constructor (`2.0.101989`).

use std::collections::HashSet;

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

use super::rest::{follow_stubs, resolved_calls};
use super::shapes::{only, size};

const WRAPPER_MAX_SIZE: u64 = 0x80;

/// How the spawn caller builds the future it passes to `spawn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FutureLayout {
    /// `{ Vec<u64> @0, Arc<Client> @0x18, .., state byte @ fut_size - 8 }` handed to `spawn` directly.
    Flat,
    /// The same inner future (`inner_size` bytes) wrapped by `wrap_va(out, &Arc<Client>, &inner)`.
    Wrapped { wrap_va: u64, inner_size: usize },
}

pub(super) fn guild_future_layout(
    img: &BinaryImage<'_>,
    spawn_va: u64,
    fut_size: usize,
) -> Option<FutureLayout> {
    if img.arch != Arch::X64 {
        return Some(FutureLayout::Flat);
    }
    let caller = only(
        func_decode::find_callers(img, &HashSet::from([spawn_va]))
            .into_iter()
            .filter_map(|(site, _)| img.find_function(site))
            .map(|f| (f.start, f.end))
            .collect::<std::collections::BTreeSet<_>>(),
    )?;
    let bytes = img.text.slice_at(caller.0, size(caller) as usize)?;
    let inner_size = only(inner_future_sizes(bytes))?;
    if inner_size == fut_size {
        return Some(FutureLayout::Flat);
    }
    let calls = resolved_calls(img, caller);
    let pos = calls.iter().position(|&c| follow_stubs(img, c) == spawn_va)?;
    let wrap_va = *calls.get(pos.checked_sub(1)?)?;
    wrapper_matches(img, wrap_va, inner_size, fut_size)
        .then_some(FutureLayout::Wrapped { wrap_va, inner_size })
}

/// Sizes `S` of futures initialised as `[b] = Vec.cap, [b+8] = ptr, [b+0x10] = len,
/// [b+0x18] = Arc` with the state byte zeroed at `[b + S - 8]` (same base register `b`).
fn inner_future_sizes(bytes: &[u8]) -> Vec<usize> {
    let base_of = |i: usize, modrm: u8| {
        let rex_b = i > 0 && bytes[i - 1] & 0xf1 == 0x41;
        (usize::from(rex_b) << 3) | usize::from(modrm & 7)
    };
    let stores_qword = |base: usize, disp: u8| {
        bytes.windows(4).any(|w| {
            w[0] & 0xf8 == 0x48
                && w[1] == 0x89
                && w[2] & 0xc0 == 0x40
                && w[2] & 7 != 4
                && w[3] == disp
                && ((usize::from(w[0] & 1) << 3) | usize::from(w[2] & 7)) == base
        })
    };
    let mut sizes = Vec::new();
    for i in 1..bytes.len().saturating_sub(4) {
        let w = &bytes[i..i + 4];
        if w[0] != 0xc6 || w[1] & 0xf8 != 0x40 || w[1] & 7 == 4 || w[3] != 0 || w[2] <= 0x18 {
            continue;
        }
        let base = base_of(i, w[1]);
        if [0x08, 0x10, 0x18].into_iter().all(|d| stores_qword(base, d)) {
            sizes.push(usize::from(w[2]) + 8);
        }
    }
    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

/// `wrap(out, args, inner)`: one call before the return (the guard constructor), `rep movsq` of `inner_size / 8`
/// words into `out + 8`, and the outer state byte zeroed at `out + fut_size - 8`.
fn wrapper_matches(img: &BinaryImage<'_>, va: u64, inner_size: usize, fut_size: usize) -> bool {
    let va = follow_stubs(img, va);
    let Some(range) = img.find_function(va) else {
        return false;
    };
    let f = (range.start, range.end);
    if f.0 != va || size(f) > WRAPPER_MAX_SIZE {
        return false;
    }
    let calls = func_decode::decode_func(img, f.0, f.1)
        .iter()
        .take_while(|s| !matches!(s.op, StepOp::Ret))
        .filter(|s| matches!(s.op, StepOp::Call { .. }))
        .count();
    let Some(bytes) = img.text.slice_at(f.0, size(f) as usize) else {
        return false;
    };
    let words = u32::try_from(inner_size / 8).unwrap_or(0).to_le_bytes();
    let copies_inner = bytes.windows(5).any(|w| w[0] == 0xb9 && w[1..] == words)
        && bytes.windows(3).any(|w| w == [0xf3, 0x48, 0xa5]);
    let state_disp = u32::try_from(fut_size - 8).unwrap_or(0).to_le_bytes();
    let zeroes_state = bytes.windows(7).any(|w| {
        w[0] == 0xc6 && w[1] & 0xf8 == 0x80 && w[1] & 7 != 4 && w[2..6] == state_disp && w[6] == 0
    });
    calls == 1 && inner_size + 8 < fut_size && copies_inner && zeroes_state
}
