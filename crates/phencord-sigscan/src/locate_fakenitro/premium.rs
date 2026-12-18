//! FakeNitro capability, GoLive, custom theme, emoji/sticker lock, and promo guard locators.

use std::collections::{BTreeMap, HashSet};

use crate::func_decode::{self, StepOp};
use crate::image::BinaryImage;

use super::{
    detect_stream_t1_off, final_tail_jump, follow_tail_jumps, looks_like_emoji_ctx_builder,
    looks_like_emoji_disabled_reason, FakeNitroSigs,
};

/// 1. GoLive: `build_user_caps_rva` & `can_stream_core_rva` from `canStreamWithSettings`.
pub(super) fn locate_golive_caps(
    img: &BinaryImage<'_>,
    can_stream_fns: &HashSet<u64>,
    sigs: &mut FakeNitroSigs,
) -> Option<u64> {
    let mut build_user_caps_va: Option<u64> = None;
    for &fn_start in can_stream_fns {
        let Some(range) = img.find_function(fn_start) else {
            continue;
        };
        let calls = func_decode::func_calls(img, range.start, range.end);
        for pair in calls.windows(2) {
            let prev_dst = follow_tail_jumps(img, pair[0].1, 4);
            let curr_dst = follow_tail_jumps(img, pair[1].1, 4);
            if let Some(t1_off) = detect_stream_t1_off(img, curr_dst) {
                build_user_caps_va = Some(prev_dst);
                sigs.build_user_caps_rva = Some(img.va_to_rva(prev_dst));
                sigs.can_stream_core_rva = Some(img.va_to_rva(curr_dst));
                sigs.stream_t1_off = Some(t1_off);
                break;
            }
        }
        if sigs.can_stream_core_rva.is_some() {
            break;
        }
    }
    build_user_caps_va
}

/// 2. Custom Themes Picker Nitro check (`custom_themes_nitro_rva`).
pub(super) fn locate_custom_themes_nitro(
    img: &BinaryImage<'_>,
    build_user_caps_va: Option<u64>,
    custom_theme_refs: &[(u64, u64)],
    sigs: &mut FakeNitroSigs,
) {
    let Some(caps_va) = build_user_caps_va else {
        return;
    };
    'themes: for &(fn_start, ref_va) in custom_theme_refs {
        let Some(range) = img.find_function(fn_start) else {
            continue;
        };
        let calls = func_decode::func_calls(img, range.start, range.end);
        for &(site, raw_dst) in calls.iter().rev() {
            if site >= ref_va {
                continue;
            }
            let dst = follow_tail_jumps(img, raw_dst, 3);
            let Some(sub_range) = img.find_function(dst) else {
                continue;
            };
            if sub_range.end.saturating_sub(sub_range.start) > 0x90 {
                continue;
            }
            let sub_calls = func_decode::func_calls(img, sub_range.start, sub_range.end);
            let hits_premium_store = sub_calls.iter().any(|&(_, c)| {
                let target = follow_tail_jumps(img, c, 4);
                target.abs_diff(caps_va) <= 0x10000
            });
            if hits_premium_store {
                sigs.custom_themes_nitro_rva = Some(img.va_to_rva(dst));
                break 'themes;
            }
        }
    }
}

/// 3. Emoji Picker (`emoji_disabled_reason_rva`), `emoji_ctx_builder_rva`,
///    central `has_premium_feature_rva`, and `channel_perms_rva`.
pub(super) fn locate_emoji_and_premium_feature(
    img: &BinaryImage<'_>,
    build_user_caps_va: Option<u64>,
    premium_locked_refs: &[(u64, u64)],
    sigs: &mut FakeNitroSigs,
) -> (Option<u64>, Option<u64>) {
    // `"PREMIUM_LOCKED"` -> lookup helper -> evaluator wrapper -> (ctx_builder, disabled_reason).
    let mut emoji_ctx_builder_va: Option<u64> = None;
    let mut emoji_disabled_va: Option<u64> = None;
    'emoji: for &(fn_start, ref_va) in premium_locked_refs {
        let Some(range) = img.find_function(fn_start) else {
            continue;
        };
        let calls = func_decode::func_calls(img, range.start, range.end);
        for &(site, raw_dst) in &calls {
            if site < ref_va {
                continue;
            }
            let mid = follow_tail_jumps(img, raw_dst, 3);
            let Some(mid_range) = img.find_function(mid) else {
                continue;
            };
            let mid_calls = func_decode::func_calls(img, mid_range.start, mid_range.end);
            for &(_, wrap_raw) in mid_calls.iter().rev() {
                let wrap = follow_tail_jumps(img, wrap_raw, 3);
                let Some(wrap_range) = img.find_function(wrap) else {
                    continue;
                };
                if wrap_range.end.saturating_sub(wrap_range.start) > 0x80 {
                    continue;
                }
                let wrap_calls = func_decode::func_calls(img, wrap_range.start, wrap_range.end);
                let mut found_ctx = None;
                let mut found_reason = None;
                for &(_, c) in &wrap_calls {
                    let dst = follow_tail_jumps(img, c, 3);
                    if found_ctx.is_none() && looks_like_emoji_ctx_builder(img, dst) {
                        found_ctx = Some(dst);
                    } else if found_ctx.is_some() {
                        let resolved = final_tail_jump(img, dst)
                            .filter(|&tail| looks_like_emoji_disabled_reason(img, tail))
                            .or_else(|| {
                                img.find_function(dst)
                                    .filter(|r| {
                                        r.end.saturating_sub(r.start) >= 0x40
                                            && looks_like_emoji_disabled_reason(img, dst)
                                    })
                                    .map(|_| dst)
                            });
                        if let Some(tail) = resolved {
                            found_reason = Some(tail);
                            break;
                        }
                    }
                }
                if let (Some(ctx_va), Some(reason_va)) = (found_ctx, found_reason) {
                    emoji_ctx_builder_va = Some(ctx_va);
                    emoji_disabled_va = Some(reason_va);
                    sigs.emoji_disabled_reason_rva = Some(img.va_to_rva(reason_va));
                    break 'emoji;
                }
            }
        }
    }

    // Extract `has_premium_feature_rva` and `channel_perms_rva` from `emoji_ctx_builder`:
    // it calls `compute_channel_permissions` (near the premium store cluster) right before
    // two small feature-0 / feature-1 wrappers that tail-jump to the SAME `has_premium_feature`.
    if let Some(ctx_va) = emoji_ctx_builder_va {
        sigs.emoji_ctx_builder_rva = Some(img.va_to_rva(ctx_va));
        if let Some(ctx_range) = img.find_function(ctx_va) {
            let calls = func_decode::func_calls(img, ctx_range.start, ctx_range.end);
            let mut target_counts: BTreeMap<u64, usize> = BTreeMap::new();
            let mut resolved_seq: Vec<u64> = Vec::with_capacity(calls.len());
            for &(_, c) in &calls {
                let dst = follow_tail_jumps(img, c, 5);
                resolved_seq.push(dst);
                if let Some(caps_va) = build_user_caps_va {
                    if dst.abs_diff(caps_va) <= 0x10000 {
                        *target_counts.entry(dst).or_insert(0) += 1;
                    }
                } else {
                    *target_counts.entry(dst).or_insert(0) += 1;
                }
            }
            if let Some((&feat_va, _)) = target_counts
                .iter()
                .filter(|&(_, &cnt)| cnt >= 2)
                .max_by_key(|&(_, &cnt)| cnt)
            {
                sigs.has_premium_feature_rva = Some(img.va_to_rva(feat_va));
                // `compute_channel_permissions` is called immediately before the first `has_premium_feature` call.
                if let Some(first_feat_idx) = resolved_seq.iter().position(|&d| d == feat_va) {
                    if first_feat_idx > 0 {
                        for &cand in resolved_seq[..first_feat_idx].iter().rev() {
                            if let Some(cr) = img.find_function(cand) {
                                if cr.end.saturating_sub(cr.start) >= 0x40 {
                                    sigs.channel_perms_rva = Some(img.va_to_rva(cand));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    (emoji_ctx_builder_va, emoji_disabled_va)
}

/// 4a. Sticker pack disabled evaluator (`sticker_pack_disabled_rva`):
///     In the expression-picker caller that calls BOTH `emoji_disabled_reason` and `emoji_ctx_builder`,
///     the call right before `emoji_ctx_builder` tail-jumps into `sticker_pack_disabled` (which calls
///     `effective_premium_tier` in the same store cluster as `build_user_caps`).
pub(super) fn locate_sticker_pack_disabled(
    img: &BinaryImage<'_>,
    emoji_disabled_va: Option<u64>,
    emoji_ctx_builder_va: Option<u64>,
    build_user_caps_va: Option<u64>,
    caller_hits: &[(u64, u64)],
    sigs: &mut FakeNitroSigs,
) {
    let (Some(ed_va), Some(ctx_va)) = (emoji_disabled_va, emoji_ctx_builder_va) else {
        return;
    };
    for &(site, dst) in caller_hits {
        if dst != ed_va {
            continue;
        }
        let Some(caller_range) = img.find_function(site) else {
            continue;
        };
        let calls = func_decode::func_calls(img, caller_range.start, caller_range.end);
        for pair in calls.windows(2) {
            if follow_tail_jumps(img, pair[1].1, 3) == ctx_va {
                let cand = follow_tail_jumps(img, pair[0].1, 4);
                // Verify `cand` calls into the premium store (`effective_premium_tier`)
                // and returns `2` (`PREMIUM_LOCKED`).
                if let Some(cand_range) = img.find_function(cand) {
                    let cand_calls = func_decode::func_calls(img, cand_range.start, cand_range.end);
                    let calls_store = build_user_caps_va.is_none_or(|caps_va| {
                        cand_calls.iter().any(|&(_, c)| {
                            follow_tail_jumps(img, c, 4).abs_diff(caps_va) <= 0x10000
                        })
                    });
                    if calls_store {
                        sigs.sticker_pack_disabled_rva = Some(img.va_to_rva(cand));
                        break;
                    }
                }
            }
        }
        if sigs.sticker_pack_disabled_rva.is_some() {
            break;
        }
    }

    // 2.0.101686 fallback: `sticker_pack_disabled` is in the same module as `emoji_disabled_reason`,
    // contains bitmask `#0x145d`, and calls into the premium store (`effective_premium_tier`).
    if sigs.sticker_pack_disabled_rva.is_none() {
        let lo = ed_va.saturating_sub(0x40_000);
        let hi = ed_va.saturating_add(0x40_000);
        let start_idx = img.function_starts.partition_point(|&v| v < lo);
        for &fn_va in img.function_starts[start_idx..]
            .iter()
            .take_while(|&&v| v <= hi)
        {
            if fn_va == ed_va {
                continue;
            }
            let Some(range) = img.find_function(fn_va) else {
                continue;
            };
            let size = range.end.saturating_sub(range.start);
            if !(0x80..=0x300).contains(&size) {
                continue;
            }
            let steps = func_decode::decode_func(img, range.start, range.end);
            let has_pack_mask = steps
                .iter()
                .any(|s| matches!(s.op, StepOp::MovImm { value: 0x145d, .. }));
            if !has_pack_mask {
                continue;
            }
            let cand_calls = func_decode::func_calls(img, range.start, range.end);
            let calls_store = build_user_caps_va.is_none_or(|caps_va| {
                cand_calls
                    .iter()
                    .any(|&(_, c)| follow_tail_jumps(img, c, 4).abs_diff(caps_va) <= 0x10_000)
            });
            if calls_store {
                sigs.sticker_pack_disabled_rva = Some(img.va_to_rva(fn_va));
                break;
            }
        }
    }
}

/// 7. GoLive Nitro HD streaming promo banner guard (`golive_promo_guard_rva`):
///    Inside the function referencing `"GoLiveModal.GO_LIVE_MODAL_GET_NITRO"`, the entry guard
///    calls a compact bool helper (`0x18..=0x60` bytes) immediately followed by a conditional
///    branch skipping banner construction when false. Require `2..=5` calls with a `MovImm(1)`
///    premium tier argument so we never mis-match generic context accessors.
pub(super) fn locate_golive_promo_guard(
    img: &BinaryImage<'_>,
    golive_promo_refs: &[(u64, u64)],
    sigs: &mut FakeNitroSigs,
) {
    'golive_promo: for &(fn_start, ref_va) in golive_promo_refs {
        let Some(range) = img.find_function(fn_start) else {
            continue;
        };
        let steps = func_decode::decode_func(img, range.start, ref_va);
        for (i, s) in steps.iter().enumerate().take(28) {
            if let StepOp::Call { target } = s.op {
                let next_is_branch = steps
                    .get(i + 1..=(i + 2).min(steps.len().saturating_sub(1)))
                    .is_some_and(|w| w.iter().any(|n| matches!(n.op, StepOp::CondBranch)));
                if !next_is_branch {
                    continue;
                }
                let dst = follow_tail_jumps(img, target, 3);
                let Some(dr) = img.find_function(dst) else {
                    continue;
                };
                let dsz = dr.end.saturating_sub(dr.start);
                if (0x18..=0x60).contains(&dsz) {
                    let dsteps = func_decode::decode_func(img, dr.start, dr.end);
                    let calls_count = dsteps
                        .iter()
                        .filter(|st| matches!(st.op, StepOp::Call { .. }))
                        .count();
                    let has_ret = dsteps.iter().any(|st| matches!(st.op, StepOp::Ret));
                    let has_tier_one = dsteps
                        .iter()
                        .any(|st| matches!(st.op, StepOp::MovImm { value: 1, .. }));
                    if has_ret && has_tier_one && (2..=5).contains(&calls_count) {
                        sigs.golive_promo_guard_rva = Some(img.va_to_rva(dst));
                        break 'golive_promo;
                    }
                }
            }
        }
    }
}
