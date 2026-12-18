//! Build-independent signature locator for Phencord's built-in `FakeNitro` plugin.
//!
//! Resolves native Discord Phoenix RVAs across `aarch64` and `x86_64` from stable
//! string anchors and structural call-graph checks (no brittle byte patterns or
//! hardcoded addresses):
//! - `has_premium_feature_rva`: central Nitro feature gate (`feature_id: u8 -> bool`)
//! - `build_user_caps_rva`: `UserPremiumCapabilities` struct builder (`0x58` bytes sret)
//! - `can_stream_core_rva`: GoLive stream quality/FPS validator
//! - `custom_themes_nitro_rva`: Custom Themes picker Nitro tier check
//! - `emoji_disabled_reason_rva`: Emoji Picker lock evaluator
//! - `sticker_pack_disabled_rva`: Nitro Sticker Pack lock evaluator
//! - `create_message_to_value_rva`: `CreateMessageRequest` JSON serializer wrapper
//! - `sched_message_to_value_rva`: `ScheduledMessageCreateArgs` JSON serializer wrapper
//! - `parse_json_value_rva`: `serde_json::from_str::<Value>(ptr, len) -> sret`
//! - `edit_message_poll_rva`: `PATCH /channels/{id}/messages/{id}` async poll function
//! - `json_str_to_value_rva`: `serde_json::to_value::<&str>(ptr, len) -> sret`
//! - `sticker_send_reason_rva`: whether a sticker may be sent in a channel

mod messages;
mod premium;
mod stickers;
#[cfg(all(test, any(target_arch = "x86_64", feature = "all-targets")))]
mod tests;
#[cfg(test)]
mod tests_arm64;

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, StepOp};
use crate::image::{Arch, BinaryImage, CodeRef};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FakeNitroSigs {
    pub has_premium_feature_rva: Option<u64>,
    pub build_user_caps_rva: Option<u64>,
    pub can_stream_core_rva: Option<u64>,
    /// Offset of `stream_t1` inside `UserCapabilities` (`0x4f` before 2.0.101686, `0x50` on 2.0.101686).
    #[serde(default)]
    pub stream_t1_off: Option<usize>,
    pub custom_themes_nitro_rva: Option<u64>,
    pub emoji_disabled_reason_rva: Option<u64>,
    pub sticker_pack_disabled_rva: Option<u64>,
    pub create_message_to_value_rva: Option<u64>,
    pub sched_message_to_value_rva: Option<u64>,
    pub parse_json_value_rva: Option<u64>,
    pub edit_message_poll_rva: Option<u64>,
    pub json_str_to_value_rva: Option<u64>,
    /// True when `json_str_to_value_rva` takes `(sret, &&str)` (indirect pointer to `[ptr, len]`,
    /// as in `2.0.101686`) instead of direct `(sret, ptr, len)` (`2.0.101081`).
    #[serde(default)]
    pub json_str_to_value_indirect: bool,
    pub from_str_message_rva: Option<u64>,
    pub emoji_ctx_builder_rva: Option<u64>,
    pub channel_perms_rva: Option<u64>,
    /// GoLive modal Nitro HD streaming promo banner guard (`fn(cx) -> bool`).
    pub golive_promo_guard_rva: Option<u64>,
    /// Outbound typing indicator trigger (`POST /channels/{id}/typing` task spawner).
    #[serde(default)]
    pub trigger_typing_rva: Option<u64>,
    /// Sticker send check `fn(ctx, sticker) -> u8` (`0` sendable, `1` needs Nitro).
    #[serde(default)]
    pub sticker_send_reason_rva: Option<u64>,
}

impl FakeNitroSigs {
    pub const TOTAL_HOOKS: usize = 17;

    pub fn resolved_count(&self) -> usize {
        [
            self.has_premium_feature_rva,
            self.build_user_caps_rva,
            self.can_stream_core_rva,
            self.custom_themes_nitro_rva,
            self.emoji_disabled_reason_rva,
            self.sticker_pack_disabled_rva,
            self.create_message_to_value_rva,
            self.sched_message_to_value_rva,
            self.parse_json_value_rva,
            self.edit_message_poll_rva,
            self.json_str_to_value_rva,
            self.from_str_message_rva,
            self.emoji_ctx_builder_rva,
            self.channel_perms_rva,
            self.golive_promo_guard_rva,
            self.trigger_typing_rva,
            self.sticker_send_reason_rva,
        ]
        .into_iter()
        .flatten()
        .count()
    }
}

/// Follows up to `max_hops` tiny branch-island / outlined tail-jump stubs without
/// relying on `LC_FUNCTION_STARTS` splitting contiguous branch-island tables.
pub(super) fn follow_tail_jumps(img: &BinaryImage<'_>, mut va: u64, max_hops: usize) -> u64 {
    for _ in 0..max_hops {
        let end = (va + 24).min(img.text.end_va());
        if end <= va {
            break;
        }
        let steps = func_decode::decode_func(img, va, end);
        let mut next = None;
        for (i, s) in steps.iter().enumerate() {
            if i > 5 {
                break;
            }
            match s.op {
                StepOp::Jump { target } => {
                    next = Some(target);
                    break;
                }
                StepOp::Call { .. } | StepOp::Ret | StepOp::CondBranch => {
                    next = None;
                    break;
                }
                _ => {}
            }
        }
        match next {
            Some(dst) if dst != va => va = dst,
            _ => break,
        }
    }
    va
}

/// Detects `stream_t1_off` (`0x4f` -> `(0x4f, 0x50)` or `0x50` -> `(0x50, 0x51)`) from the
/// entry byte loads of `can_stream_core`.
pub(super) fn detect_stream_t1_off(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let arg0_regs: &[u8] = match img.arch {
        Arch::Arm64 => &[0],  // x0
        Arch::X64 => &[7, 1], // rdi (SysV) or rcx (Win64)
    };
    let steps = func_decode::decode_func_at(img, va);
    let mut saw_4f = false;
    let mut saw_50 = false;
    let mut saw_51 = false;
    for s in steps.iter().take(24) {
        if let StepOp::Load {
            base,
            offset,
            size: 1,
            ..
        } = s.op
        {
            if arg0_regs.contains(&base) {
                match offset {
                    0x4f => saw_4f = true,
                    0x50 => saw_50 = true,
                    0x51 => saw_51 = true,
                    _ => {}
                }
            }
        }
    }
    if saw_4f && saw_50 {
        Some(0x4f)
    } else if saw_50 && saw_51 {
        Some(0x50)
    } else {
        None
    }
}

/// Returns true if `va` is a function whose entry instructions inspect `UserPremiumCapabilities`
/// stream flags `(t1, t1 + 1)`.
#[cfg(all(test, any(target_arch = "x86_64", feature = "all-targets")))]
pub(super) fn looks_like_can_stream_core(img: &BinaryImage<'_>, va: u64) -> bool {
    detect_stream_t1_off(img, va).is_some()
}

/// Returns true if `va` looks like `emoji_ctx_builder`, which stores flags at offsets
/// `+0x18`, `+0x19`, `+0x1a`, `+0x1c` into the output context struct.
pub(super) fn looks_like_emoji_ctx_builder(img: &BinaryImage<'_>, va: u64) -> bool {
    let steps = func_decode::decode_func_at(img, va);
    let mut saw_18 = false;
    let mut saw_19 = false;
    let mut saw_1a = false;
    let mut saw_1c = false;
    for s in &steps {
        if let StepOp::Store {
            offset, size: 1, ..
        } = s.op
        {
            match offset {
                0x18 => saw_18 = true,
                0x19 => saw_19 = true,
                0x1a => saw_1a = true,
                0x1c => saw_1c = true,
                _ => {}
            }
        }
    }
    saw_18 && saw_19 && saw_1a && saw_1c
}

/// Returns true if `va` looks like the 5-argument `emoji_disabled_reason`, which reads the
/// context flags (`+0x18`, `+0x1a`, `+0x1b`, `+0x1c`) and the emoji's `available` byte (`+0x4a`),
/// distinguishing it from the 2-argument guild lookup helper called right before it.
pub(super) fn looks_like_emoji_disabled_reason(img: &BinaryImage<'_>, va: u64) -> bool {
    let mut seen = [false; 5];
    for s in func_decode::decode_func_at(img, va) {
        if let StepOp::Load {
            offset, size: 1, ..
        } = s.op
        {
            match offset {
                0x18 => seen[0] = true,
                0x1a => seen[1] = true,
                0x1b => seen[2] = true,
                0x1c => seen[3] = true,
                0x4a => seen[4] = true,
                _ => {}
            }
        }
    }
    seen.iter().all(|&b| b)
}

/// Returns the final tail-jump (or Win64 non-tail forwarding call) destination of a short
/// wrapper function (`<= 0x80` bytes), if any.
pub(super) fn final_tail_jump(img: &BinaryImage<'_>, va: u64) -> Option<u64> {
    let range = img.find_function(va)?;
    if range.end.saturating_sub(range.start) > 0x80 {
        return None;
    }
    let steps = func_decode::decode_func(img, range.start, range.end);
    // Trim trailing alignment padding (`nop` / `int3`) after the function epilogue.
    let body_end = steps
        .iter()
        .rposition(|s| !matches!(s.op, StepOp::Other))
        .map(|i| i + 1)
        .unwrap_or(0);
    let body = &steps[..body_end];
    if let Some(dst) = body.iter().rev().take(4).find_map(|s| match s.op {
        StepOp::Jump { target } => Some(follow_tail_jumps(img, target, 4)),
        _ => None,
    }) {
        return Some(dst);
    }
    // On Win64 x64, 5+ argument wrappers pass stack arguments and cannot tail-call optimize,
    // so the forwarding target appears as a `call` right before the stack epilogue and `ret`.
    if body.last().is_some_and(|s| matches!(s.op, StepOp::Ret)) {
        return body.iter().rev().take(10).find_map(|s| match s.op {
            StepOp::Call { target } => Some(follow_tail_jumps(img, target, 4)),
            _ => None,
        });
    }
    None
}

#[derive(Default)]
pub struct MessageFieldAnchors {
    mention_everyone: HashSet<u64>,
    message_snapshots: HashSet<u64>,
    referenced_message: HashSet<u64>,
}

impl MessageFieldAnchors {
    pub fn collect(img: &BinaryImage<'_>) -> Self {
        let find = |needle: &[u8]| -> HashSet<u64> {
            img.find_bytes_in_rodata(needle).into_iter().collect()
        };
        Self {
            mention_everyone: find(b"mention_everyone"),
            message_snapshots: find(b"message_snapshots"),
            referenced_message: find(b"referenced_message"),
        }
    }

    pub fn extend_targets(&self, targets: &mut HashSet<u64>) {
        targets.extend(&self.mention_everyone);
        targets.extend(&self.message_snapshots);
        targets.extend(&self.referenced_message);
    }

    fn bit(&self, va: u64) -> u8 {
        u8::from(self.mention_everyone.contains(&va))
            | u8::from(self.message_snapshots.contains(&va)) << 1
            | u8::from(self.referenced_message.contains(&va)) << 2
    }
}

/// Resolves all `FakeNitro` hook targets using anchor references collected in the single
/// batched `locate_all` `.text` scan.
#[allow(clippy::too_many_arguments)]
pub fn locate_fakenitro_from_refs(
    img: &BinaryImage<'_>,
    can_stream_vas: &HashSet<u64>,
    custom_theme_hdr_vas: &HashSet<u64>,
    premium_locked_vas: &HashSet<u64>,
    sticker_ids_vas: &HashSet<u64>,
    shared_theme_vas: &HashSet<u64>,
    sched_ts_vas: &HashSet<u64>,
    edit_url_vas: &HashSet<u64>,
    allowed_mentions_vas: &HashSet<u64>,
    msg_struct_vas: &HashSet<u64>,
    msg_fields: &MessageFieldAnchors,
    golive_promo_vas: &HashSet<u64>,
    typing_url_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<FakeNitroSigs, String> {
    let mut sigs = FakeNitroSigs::default();

    let mut can_stream_fns: HashSet<u64> = HashSet::new();
    let mut custom_theme_refs: Vec<(u64, u64)> = Vec::new(); // (fn_start, ref_insn_va)
    let mut premium_locked_refs: Vec<(u64, u64)> = Vec::new();
    let mut ser_hits: BTreeMap<u64, u8> = BTreeMap::new(); // bit0=sticker_ids, bit1=shared_client_theme, bit2=scheduled_timestamp
    let mut edit_hits: BTreeMap<u64, u8> = BTreeMap::new(); // bit0=edit_url, bit1=allowed_mentions
    let mut edit_snippets: BTreeMap<u64, u8> = BTreeMap::new(); // arm64 address snippets, same bits
    let mut msg_deser_fns: HashSet<u64> = HashSet::new();
    let mut msg_field_hits: BTreeMap<u64, u8> = BTreeMap::new();
    let mut golive_promo_refs: Vec<(u64, u64)> = Vec::new();
    let mut typing_poll_fns: HashSet<u64> = HashSet::new();

    for r in refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        if can_stream_vas.contains(&r.target_va) {
            can_stream_fns.insert(range.start);
        }
        if custom_theme_hdr_vas.contains(&r.target_va) {
            custom_theme_refs.push((range.start, r.insn_va));
        }
        if premium_locked_vas.contains(&r.target_va) {
            premium_locked_refs.push((range.start, r.insn_va));
        }
        if msg_struct_vas.contains(&r.target_va) {
            msg_deser_fns.insert(range.start);
        }
        let field_bit = msg_fields.bit(r.target_va);
        if field_bit != 0 {
            *msg_field_hits.entry(range.start).or_insert(0) |= field_bit;
        }
        if golive_promo_vas.contains(&r.target_va) {
            golive_promo_refs.push((range.start, r.insn_va));
        }
        if typing_url_vas.contains(&r.target_va) {
            typing_poll_fns.insert(range.start);
        }
        let mut sbit = 0u8;
        if sticker_ids_vas.contains(&r.target_va) {
            sbit |= 1;
        }
        if shared_theme_vas.contains(&r.target_va) {
            sbit |= 2;
        }
        if sched_ts_vas.contains(&r.target_va) {
            sbit |= 4;
        }
        if sbit != 0 {
            *ser_hits.entry(range.start).or_insert(0) |= sbit;
        }

        let mut ebit = 0u8;
        if edit_url_vas.contains(&r.target_va) {
            ebit |= 1;
        }
        if allowed_mentions_vas.contains(&r.target_va) {
            ebit |= 2;
        }
        if ebit != 0 {
            let hits = if messages::is_addr_snippet(img, &range) {
                &mut edit_snippets
            } else {
                &mut edit_hits
            };
            *hits.entry(range.start).or_insert(0) |= ebit;
        }
    }

    // 1. GoLive: `build_user_caps_rva` & `can_stream_core_rva` from `canStreamWithSettings`.
    let build_user_caps_va = premium::locate_golive_caps(img, &can_stream_fns, &mut sigs);

    // 2. Custom Themes Picker Nitro check (`custom_themes_nitro_rva`).
    premium::locate_custom_themes_nitro(img, build_user_caps_va, &custom_theme_refs, &mut sigs);

    // 3. Emoji Picker (`emoji_disabled_reason_rva`) & central `has_premium_feature_rva` + `channel_perms_rva`.
    let (emoji_ctx_builder_va, emoji_disabled_va) = premium::locate_emoji_and_premium_feature(
        img,
        build_user_caps_va,
        &premium_locked_refs,
        &mut sigs,
    );

    // 4. Batched `find_callers` pass for:
    //    - `emoji_disabled_va` -> caller that also calls `emoji_ctx_builder_va` -> `sticker_pack_disabled_rva`
    //    - `create_msg_ser_va` (`sticker_ids` + `shared_client_theme`) -> `create_message_to_value_rva`
    //    - `sched_msg_ser_va` (`sticker_ids` + `scheduled_timestamp`) -> `sched_message_to_value_rva`
    let create_ser_vas: Vec<u64> = ser_hits
        .iter()
        .filter(|(_, &mask)| (mask & 0b011) == 0b011)
        .map(|(&va, _)| va)
        .collect();
    let sched_ser_va = ser_hits
        .iter()
        .find(|(_, &mask)| (mask & 0b101) == 0b101)
        .map(|(&va, _)| va);

    let mut caller_targets = HashSet::new();
    if let Some(va) = emoji_disabled_va {
        caller_targets.insert(va);
    }
    for &va in &create_ser_vas {
        caller_targets.insert(va);
    }
    if let Some(va) = sched_ser_va {
        caller_targets.insert(va);
    }
    if let Some(va) = build_user_caps_va {
        caller_targets.insert(va);
    }
    caller_targets.extend(edit_snippets.keys().copied());

    let caller_hits = func_decode::find_callers(img, &caller_targets);

    // 4a. Sticker pack disabled evaluator (`sticker_pack_disabled_rva`).
    premium::locate_sticker_pack_disabled(
        img,
        emoji_disabled_va,
        emoji_ctx_builder_va,
        build_user_caps_va,
        &caller_hits,
        &mut sigs,
    );

    // 4b. Sticker send check (`sticker_send_reason_rva`) among small `build_user_caps` callers.
    stickers::locate_sticker_send_reason(img, build_user_caps_va, &caller_hits, &mut sigs);

    // 4c. Outgoing `CreateMessage` / `ScheduledMessage` `serde_json::to_value` + `parse_json_value`.
    messages::locate_outgoing_json_helpers(img, &create_ser_vas, sched_ser_va, &caller_hits, &mut sigs);

    // 5. `EditMessage` (`PATCH /channels/{id}/messages/{id}`) + `json_str_to_value_rva`.
    messages::credit_snippet_callers(img, &edit_snippets, &caller_hits, &mut edit_hits);
    messages::locate_edit_message_helpers(img, &edit_hits, &mut sigs);

    // 6. Incoming `Message` JSON parser (`from_str_message_rva`).
    let msg_field_visitor_fns: HashSet<u64> = msg_field_hits
        .into_iter()
        .filter(|&(_, mask)| mask == 0b111)
        .map(|(va, _)| va)
        .collect();
    messages::locate_incoming_message_parser(
        img,
        &msg_deser_fns,
        &msg_field_visitor_fns,
        &mut sigs,
    );

    // 7. GoLive Nitro HD streaming promo banner guard (`golive_promo_guard_rva`).
    premium::locate_golive_promo_guard(img, &golive_promo_refs, &mut sigs);

    // 8. Outbound typing trigger (`trigger_typing_rva`, used by `SilentTyping`).
    messages::locate_trigger_typing(img, &typing_poll_fns, &mut sigs);

    if sigs.resolved_count() == 0 {
        return Err("no FakeNitro targets located".to_owned());
    }
    Ok(sigs)
}
