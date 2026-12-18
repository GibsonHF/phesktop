//! Shape-based REST route helper locator (`options_default`, `request`, `box_request_future`,
//! `boxed_future_drop`, `response_drop`, `options_drop`) supporting both `2.0.101081` (standalone
//! `RequestOptions::default` & `HttpClient::request`) and `2.0.101686+` (inlined into routes while
//! `HttpClient::request` lives as a direct callee of `typing_poll` calling `box_request_future`).

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage};

use super::rest::{follow_stubs, resolved_calls};
use super::shapes::{has_normal_return, only, size};
use super::Funcs;

pub(super) struct RouteHelperSigs {
    pub(super) options_default_rva: Option<u64>,
    pub(super) request_rva: Option<u64>,
    pub(super) box_request_future_va: Option<u64>,
    pub(super) boxed_future_drop_rva: Option<u64>,
    pub(super) response_drop_rva: Option<u64>,
    pub(super) options_drop_rva: Option<u64>,
}

pub(super) fn locate_route_helpers(
    img: &BinaryImage<'_>,
    users_funcs: &Funcs,
    debug_funcs: &Funcs,
    alloc_rva: Option<u64>,
    dealloc_rva: Option<u64>,
) -> RouteHelperSigs {
    let empty = RouteHelperSigs {
        options_default_rva: None,
        request_rva: None,
        box_request_future_va: None,
        boxed_future_drop_rva: None,
        response_drop_rva: None,
        options_drop_rva: None,
    };
    let (Some(users_f), Some(debug_f)) = (
        only(users_funcs.iter().copied()),
        only(debug_funcs.iter().copied()),
    ) else {
        return empty;
    };
    let u_calls = resolved_calls(img, users_f);
    let d_set: HashSet<u64> = resolved_calls(img, debug_f).into_iter().collect();

    let mut freq = HashMap::<u64, usize>::new();
    for &c in &u_calls {
        *freq.entry(c).or_insert(0) += 1;
    }
    let mut seen = HashSet::new();
    let core_shared: Vec<u64> = u_calls
        .iter()
        .copied()
        .filter(|c| d_set.contains(c) && freq.get(c).copied().unwrap_or(0) <= 2 && seen.insert(*c))
        .filter(|&c| !is_chkstk_helper(img, c))
        .collect();

    if core_shared.len() < 4 {
        return empty;
    }
    let alloc_va = alloc_rva.map(|r| img.base_va.wrapping_add(r));
    let dealloc_va = dealloc_rva.map(|r| img.base_va.wrapping_add(r));
    let fn_size = |va: u64| img.find_function(va).map_or(0, |r| size((r.start, r.end)));

    // `2.0.101686+`: `RequestOptions::default` and `HttpClient::request` are inlined into routes,
    // so `core_shared[0]` is `box_request_future` (directly calls `alloc` with `0x1000..=0x4000`
    // bytes), `core_shared[1]` is `boxed_future_drop`, `core_shared[2]` is `response_drop`, and
    // the large `>= 0x180` function is `options_drop`.
    let first_is_box_future = alloc_va.is_some_and(|av| is_box_request_future(img, core_shared[0], av));
    if first_is_box_future {
        let box_fut = core_shared[0];
        let boxed_drop = core_shared[1..]
            .iter()
            .copied()
            .find(|&c| is_boxed_future_drop(img, c, dealloc_va))
            .unwrap_or(core_shared[1]);
        let Some(opts_drop) = core_shared[2..].iter().copied().find(|&c| fn_size(c) >= 0x180) else {
            return empty;
        };
        let pos_boxed = u_calls.iter().position(|&c| c == boxed_drop);
        let pos_opts = u_calls.iter().position(|&c| c == opts_drop);
        let resp_drop = match (pos_boxed, pos_opts) {
            (Some(a), Some(b)) if a + 1 < b => only(
                u_calls[a + 1..b]
                    .iter()
                    .copied()
                    .filter(|c| freq.get(c).copied().unwrap_or(0) == 1)
                    .collect::<BTreeSet<_>>(),
            ),
            _ => None,
        };
        return RouteHelperSigs {
            options_default_rva: None,
            request_rva: None,
            box_request_future_va: Some(box_fut),
            boxed_future_drop_rva: Some(img.va_to_rva(boxed_drop)),
            response_drop_rva: resp_drop.map(|va| img.va_to_rva(va)),
            options_drop_rva: Some(img.va_to_rva(opts_drop)),
        };
    }

    // `2.0.101081`: `[0]=options_default, [1]=request, [2]=boxed_future_drop, [3..]=options_drop`.
    let (opts_default, request, boxed_drop) = (core_shared[0], core_shared[1], core_shared[2]);
    let Some(opts_drop) = core_shared[3..].iter().copied().find(|&c| fn_size(c) >= 0x80) else {
        return empty;
    };
    if !(0x30..=0xc0).contains(&fn_size(request)) {
        return empty;
    }

    let pos_boxed = u_calls.iter().position(|&c| c == boxed_drop);
    let pos_opts = u_calls.iter().position(|&c| c == opts_drop);
    let resp_drop = match (pos_boxed, pos_opts) {
        (Some(a), Some(b)) if a + 1 < b => only(
            u_calls[a + 1..b]
                .iter()
                .copied()
                .filter(|c| freq.get(c).copied().unwrap_or(0) == 1)
                .collect::<BTreeSet<_>>(),
        ),
        _ => None,
    };

    RouteHelperSigs {
        options_default_rva: Some(img.va_to_rva(opts_default)),
        request_rva: Some(img.va_to_rva(request)),
        box_request_future_va: None,
        boxed_future_drop_rva: Some(img.va_to_rva(boxed_drop)),
        response_drop_rva: resp_drop.map(|va| img.va_to_rva(va)),
        options_drop_rva: Some(img.va_to_rva(opts_drop)),
    }
}

/// Rejects MSVC `__chkstk` stack-probe helpers (`sub r10, 1000h` / `test [r10], r10`, no calls).
fn is_chkstk_helper(img: &BinaryImage<'_>, va: u64) -> bool {
    if img.arch != Arch::X64 {
        return false;
    }
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let len = size((r.start, r.end));
    if !(0x20..=0x70).contains(&len) {
        return false;
    }
    let Some(bytes) = img.text.slice_at(r.start, len as usize) else {
        return false;
    };
    // `__chkstk` probes pages by subtracting `0x1000` (`00 10 00 00` or `-0x1000` = `00 f0 ff ff`)
    // in a loop with zero calls.
    bytes
        .windows(4)
        .any(|w| w == [0x00, 0x10, 0x00, 0x00] || w == [0x00, 0xf0, 0xff, 0xff])
        && resolved_calls(img, (r.start, r.end)).is_empty()
}

/// True for `Box::new(RequestFuture)` (`0x30..=0xa0` bytes, calls `alloc_va` with `0x1000..=0x4000`).
fn is_box_request_future(img: &BinaryImage<'_>, va: u64, alloc_va: u64) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let len = size((r.start, r.end));
    if !(0x30..=0xa0).contains(&len) || !has_normal_return(img, (r.start, r.end)) {
        return false;
    }
    let steps = func_decode::decode_func(img, r.start, r.end);
    let calls_alloc = steps
        .iter()
        .any(|s| matches!(s.op, StepOp::Call { target } if follow_stubs(img, target) == alloc_va));
    let has_big_size = steps
        .iter()
        .any(|s| matches!(s.op, StepOp::MovImm { value, .. } if (0x1000..=0x4000).contains(&value)));
    calls_alloc && has_big_size
}

/// True for `drop_in_place::<Box<dyn Future>>`: loads vtable at `[arg0 + 8]` and tails/calls `dealloc`.
fn is_boxed_future_drop(img: &BinaryImage<'_>, va: u64, dealloc_va: Option<u64>) -> bool {
    let Some(r) = img.find_function(va) else {
        return false;
    };
    let len = size((r.start, r.end));
    if !(0x38..=0xa0).contains(&len) || !has_normal_return(img, (r.start, r.end)) {
        return false;
    }
    let Some(dv) = dealloc_va else {
        return false;
    };
    func_decode::decode_func(img, r.start, r.end).iter().any(|s| match s.op {
        StepOp::Call { target } | StepOp::Jump { target } => follow_stubs(img, target) == dv,
        _ => false,
    })
}

/// Locates the standalone `HttpClient::request(&http, &method, path_ptr, path_len, opt_body, &opts)`
/// (`0x30..=0xc0` bytes) called by `typing_poll_va` that directly calls `box_request_future_va`.
pub(super) fn locate_request_via_typing_poll(
    img: &BinaryImage<'_>,
    typing_poll_va: Option<u64>,
    box_future_va: Option<u64>,
) -> Option<u64> {
    let (poll_va, box_va) = (typing_poll_va?, box_future_va?);
    let pr = img.find_function(poll_va)?;
    let mut hits = BTreeSet::new();
    for c in resolved_calls(img, (pr.start, pr.end)) {
        let Some(cr) = img.find_function(c) else {
            continue;
        };
        let len = size((cr.start, cr.end));
        if (0x30..=0xc0).contains(&len)
            && has_normal_return(img, (cr.start, cr.end))
            && resolved_calls(img, (cr.start, cr.end)).contains(&box_va)
        {
            hits.insert(c);
        }
    }
    only(hits).map(|va| img.va_to_rva(va))
}
