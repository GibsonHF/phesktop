//! Line-free signature locators for composer, picker, reaction, and message hover-bar hooks.
//!
//! Every locator relies strictly on string/descriptor/source-file anchors and structural call-graph
//! or instruction invariants (never source line numbers) and fails closed to `None` on ambiguity.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::composer_decode::{
    compares_return_reg_to_4, func_refs_target, func_refs_target_or_outlined,
    future_poll_from_vtable, picker_state_byte_offset, size, Func,
};
use super::composer_offsets::{decode_gif_url_off, resolve_toggle_burst, ToggleBurstInfo};
use super::find_location_slots_by_suffix;
use super::telemetry::PollSite;
use crate::func_decode::{self, is_stack_reg, StepOp};
use crate::image::{BinaryImage, CodeRef};
use crate::locate::find_str_descriptor_slots;

type Funcs = BTreeSet<Func>;

const GIF_SEND_CLOSURE: &[u8] = b"<discord_desktop_chat::chat::pane::ChatPaneView as discord_desktop_chat::chat::pane_pickers::PanePickers>::chat_send_gif_link::{{closure}}";
const STICKER_SEND_CLOSURE: &[u8] = b"<discord_desktop_chat::chat::pane::ChatPaneView as discord_desktop_chat::chat::pane_pickers::PanePickers>::chat_send_sticker_now::{{closure}}";
/// Exact `core::fmt::Arguments` piece table for `format!("[{sel}]({url})")`.
const MASKED_URL_FMT_PIECES: &[u8] = b"\x01[\xc0\x02](\xc0\x01)\x00";
const SEARCH_SUPER_REACTION: &str = "SEARCH_FOR_SUPER_REACTION";
const FIELD_STATE_TYPE: &[u8] = b"mana_gpui::field_state::FieldState";

/// Located RVAs for composer, picker, super-reaction, quick-reaction, and hover-bar plugins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComposerHookSigs {
    /// `chat_send_gif_link` async `Future::poll(sret, fut, cx)` (`GifPaste`).
    pub gif_picker_send: Option<PollSite>,
    /// Byte offset of `gif_url: String` (`{ cap, ptr, len }`) inside `chat_send_gif_link` future.
    pub gif_url_off: Option<usize>,
    /// `chat_send_sticker_now` async `Future::poll(sret, fut, cx)` (`StickerPaste`).
    pub sticker_picker_send: Option<PollSite>,
    /// Masked URL paste formatter `(sret, sel_ptr, sel_len, paste_ptr, paste_len)` (`NoMaskedUrlPaste`).
    pub masked_url_paste_rva: Option<u64>,
    /// Concurrent playing burst counter called by `start_burst` (`SuperReactionTweaks`).
    pub burst_playing_count_rva: Option<u64>,
    /// `ChatPaneView::open_emoji_picker` (`SuperReactionTweaks` default super reaction).
    pub open_emoji_picker_rva: Option<u64>,
    /// `ChatPaneView::toggle_burst(pane, window, cx)` (`2.0.101081`) or
    /// `EmojiPicker` search-sync helper `(picker, window, app)` (`2.0.101686`).
    pub toggle_burst_rva: Option<u64>,
    /// Byte offset of `ChatPaneView.picker` (`ActivePicker` tag / `EmojiPicker` start).
    pub chat_pane_picker_off: Option<usize>,
    /// Byte offset of `EmojiPicker.intention` relative to `ChatPaneView`.
    pub chat_pane_intention_off: Option<usize>,
    /// Byte offset of `EmojiPicker.burst` (`bool`) relative to `ChatPaneView`.
    pub chat_pane_burst_off: Option<usize>,
    /// When `true` (`2.0.101686+`), `toggle_burst_rva` takes `(&mut EmojiPicker, window, &mut App)`
    /// rather than `(&mut ChatPaneView, window, &mut Context)`.
    pub toggle_burst_takes_picker: bool,
    /// `Take::collect(sret, take_iter)` for quick reactions (`MoreQuickReactions`).
    pub quick_reactions_take_rva: Option<u64>,
    /// Hover-bar Shift visibility resolver `(sret, caps, shift_held, dev_mode, flag)` (`ShowAllMessageButtons`).
    pub hover_bar_shift_rva: Option<u64>,
}

impl ComposerHookSigs {
    pub const TOTAL_HOOKS: usize = 8;

    pub fn resolved_count(&self) -> usize {
        [
            self.gif_picker_send.is_some(),
            self.sticker_picker_send.is_some(),
            self.masked_url_paste_rva.is_some(),
            self.burst_playing_count_rva.is_some(),
            self.open_emoji_picker_rva.is_some(),
            self.toggle_burst_rva.is_some(),
            self.quick_reactions_take_rva.is_some(),
            self.hover_bar_shift_rva.is_some(),
        ]
        .into_iter()
        .filter(|&ok| ok)
        .count()
    }
}

/// Anchors collected once before the shared single-pass code-reference scan.
#[derive(Clone, Debug, Default)]
pub(crate) struct ComposerHookAnchors {
    gif_closure: HashSet<u64>,
    sticker_closure: HashSet<u64>,
    masked_url_fmt: HashSet<u64>,
    burst_src: HashSet<u64>,
    reactions_src: HashSet<u64>,
    pane_pickers_src: HashSet<u64>,
    message_reaction: HashSet<u64>,
    search_super_slots: HashSet<u64>,
    field_state: HashSet<u64>,
    default_reactions_arrays: HashSet<u64>,
    message_hover_bar: HashSet<u64>,
}

impl ComposerHookAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let rodata = |needle: &[u8]| -> HashSet<u64> {
            img.find_bytes_in_rodata(needle).into_iter().collect()
        };
        let source = |suffix: &str| -> HashSet<u64> {
            let mut out = HashSet::new();
            for sep in ['/', '\\'] {
                let path = suffix.replace('/', &sep.to_string());
                out.extend(find_location_slots_by_suffix(img, path.as_bytes()));
            }
            out
        };
        // Exclude `"message_reaction_emoji_picker"` by rejecting matches followed by `_`.
        let message_reaction = img
            .find_bytes_in_rodata(b"message_reaction")
            .into_iter()
            .filter(|&va| {
                img.read_va(va.saturating_add(16), 1)
                    .is_none_or(|b| b[0] != b'_')
            })
            .collect();
        let search_super_vas = rodata(SEARCH_SUPER_REACTION.as_bytes());
        let search_super_slots =
            find_str_descriptor_slots(img, &search_super_vas, SEARCH_SUPER_REACTION.len() as u64);

        Self {
            gif_closure: rodata(GIF_SEND_CLOSURE),
            sticker_closure: rodata(STICKER_SEND_CLOSURE),
            masked_url_fmt: rodata(MASKED_URL_FMT_PIECES),
            burst_src: source("chat/burst.rs"),
            reactions_src: source("accessories/reactions.rs"),
            pane_pickers_src: source("chat/pane_pickers.rs"),
            message_reaction,
            search_super_slots,
            field_state: rodata(FIELD_STATE_TYPE),
            default_reactions_arrays: find_default_reactions_arrays(img),
            message_hover_bar: rodata(b"MessageHoverBar"),
        }
    }

    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        for set in [
            &self.gif_closure,
            &self.sticker_closure,
            &self.masked_url_fmt,
            &self.burst_src,
            &self.reactions_src,
            &self.pane_pickers_src,
            &self.message_reaction,
            &self.search_super_slots,
            &self.field_state,
            &self.default_reactions_arrays,
            &self.message_hover_bar,
        ] {
            targets.extend(set);
        }
    }

    pub(crate) fn locate(&self, img: &BinaryImage<'_>, refs: &[CodeRef]) -> ComposerHookSigs {
        let funcs = |anchors: &HashSet<u64>| -> Funcs {
            refs.iter()
                .filter(|r| anchors.contains(&r.target_va))
                .filter_map(|r| img.find_function(r.insn_va))
                .map(|f| (f.start, f.end))
                .collect()
        };
        let rva = |f: Option<Func>| f.map(|(start, _)| img.va_to_rva(start));

        let gif_picker_send = locate_picker_poll(img, &funcs(&self.gif_closure));
        let gif_url_off = gif_picker_send
            .and_then(|s| img.base_va.checked_add(s.rva))
            .and_then(|va| decode_gif_url_off(img, va));
        let sticker_picker_send = locate_picker_poll(img, &funcs(&self.sticker_closure));
        let masked_url_paste_rva = rva(only(
            funcs(&self.masked_url_fmt)
                .into_iter()
                .filter(|&f| (0x60..=0x300).contains(&size(f))),
        ));
        let burst_playing_count = locate_burst_playing_count(
            img,
            &funcs(&self.burst_src),
            &funcs(&self.reactions_src),
        );
        let open_emoji_picker_rva = rva(only(
            funcs(&self.message_reaction)
                .intersection(&funcs(&self.pane_pickers_src))
                .copied(),
        ));
        let tb = locate_toggle_burst(
            img,
            &funcs(&self.search_super_slots),
            &funcs(&self.field_state),
            &self.search_super_slots,
            &self.field_state,
        );
        let quick_reactions_take_rva = rva(locate_quick_reactions_take(
            img,
            &funcs(&self.default_reactions_arrays),
        ));
        let hover_bar_shift_rva = rva(locate_hover_bar_shift(
            img,
            &funcs(&self.message_hover_bar),
        ));

        ComposerHookSigs {
            gif_picker_send,
            gif_url_off,
            sticker_picker_send,
            masked_url_paste_rva,
            burst_playing_count_rva: rva(burst_playing_count),
            open_emoji_picker_rva,
            toggle_burst_rva: rva(tb.toggle_fn),
            chat_pane_picker_off: tb.picker_off,
            chat_pane_intention_off: tb.intention_off,
            chat_pane_burst_off: tb.burst_off,
            toggle_burst_takes_picker: tb.toggle_burst_takes_picker,
            quick_reactions_take_rva,
            hover_bar_shift_rva,
        }
    }
}

fn only<T>(items: impl IntoIterator<Item = T>) -> Option<T> {
    let mut it = items.into_iter();
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn callees(img: &BinaryImage<'_>, f: Func) -> Funcs {
    func_decode::func_calls(img, f.0, f.1)
        .into_iter()
        .filter_map(|(_, dst)| img.find_function(dst))
        .map(|r| (r.start, r.end))
        .filter(|&c| c != f)
        .collect()
}

/// Resolves a boxed `Future::poll` from its unique closure-name box builder via its vtable `+0x18`.
fn locate_picker_poll(img: &BinaryImage<'_>, builders: &Funcs) -> Option<PollSite> {
    let builder = only(builders.iter().copied())?;
    let mut poll_candidates = BTreeSet::new();
    for step in func_decode::decode_func(img, builder.0, builder.1) {
        let StepOp::Addr { target, .. } = step.op else {
            continue;
        };
        if let Some(poll_va) = future_poll_from_vtable(img, target) {
            poll_candidates.insert(poll_va);
        }
    }
    let poll_va = only(poll_candidates)?;
    let range = img.find_function(poll_va)?;
    if range.start != poll_va {
        return None;
    }
    let state_offset = picker_state_byte_offset(img, range.start, range.end)?;
    Some(PollSite {
        rva: img.va_to_rva(poll_va),
        state_offset,
    })
}

/// Locates `burst_playing_count` from `reactions.rs` -> `burst.rs` -> `start_burst`.
fn locate_burst_playing_count(
    img: &BinaryImage<'_>,
    burst_funcs: &Funcs,
    reactions_funcs: &Funcs,
) -> Option<Func> {
    let owners: Vec<Func> = reactions_funcs
        .iter()
        .copied()
        .filter(|&rx| {
            callees(img, rx)
                .into_iter()
                .filter(|c| burst_funcs.contains(c))
                .count()
                >= 2
        })
        .collect();
    if owners.len() > 1 {
        return None;
    }
    if let Some(&reactions_owner) = owners.first() {
        let mut count_candidates = BTreeSet::new();
        for start_burst in callees(img, reactions_owner) {
            if !(0x40..=0x380).contains(&size(start_burst)) {
                continue;
            }
            if let Some(counter) = find_playing_count_callee(img, start_burst) {
                count_candidates.insert(counter);
            }
        }
        return only(count_candidates);
    }
    // `2.0.101686`: `reactions.rs` calls `start_burst` directly without referencing two panic
    // locations in `burst.rs`, and `burst_playing_count` inlines its helper (`<= 0x160` bytes).
    let mut all_candidates = BTreeSet::new();
    let mut checked = HashSet::new();
    for &rx in reactions_funcs {
        for start_burst in callees(img, rx) {
            if !(0x40..=0x380).contains(&size(start_burst)) || !checked.insert(start_burst) {
                continue;
            }
            if let Some(counter) = find_playing_count_callee(img, start_burst) {
                all_candidates.insert(counter);
            }
        }
    }
    only(all_candidates)
}

/// Finds a small leaf callee inside `start_burst` whose return value is compared against `4`
/// (`cmp rax, 4` on x64 / `cmp x0, #4` on arm64) shortly after the call.
fn find_playing_count_callee(img: &BinaryImage<'_>, start_burst: Func) -> Option<Func> {
    let steps = func_decode::decode_func(img, start_burst.0, start_burst.1);
    let mut hits = BTreeSet::new();
    for (idx, step) in steps.iter().enumerate() {
        let StepOp::Call { target } = step.op else {
            continue;
        };
        let resolved = func_decode::through_outlined(img, target);
        let Some(range) = img.find_function(resolved) else {
            continue;
        };
        let callee = (range.start, range.end);
        if callee == start_burst || !(0x14..=0x160).contains(&size(callee)) {
            continue;
        }
        let mut end_idx = (idx + 12).min(steps.len());
        if let Some(next_call) = steps[idx + 1..end_idx]
            .iter()
            .position(|s| matches!(s.op, StepOp::Call { .. }))
        {
            end_idx = idx + 1 + next_call;
        }
        if end_idx <= idx + 1 {
            continue;
        }
        let window_start = steps[idx + 1].va;
        let last = steps[end_idx - 1];
        let window_len = last
            .va
            .saturating_add(u64::from(last.len))
            .saturating_sub(window_start) as usize;
        if let Some(bytes) = img.text.slice_at(window_start, window_len) {
            if compares_return_reg_to_4(img.arch, window_start, bytes) {
                hits.insert(callee);
            }
        }
    }
    only(hits)
}

/// Locates `toggle_burst` and decodes `ChatPaneView` picker/intention/burst offsets & ABI shape
/// from the functions referencing both `"SEARCH_FOR_SUPER_REACTION"` and `FieldState`.
fn locate_toggle_burst(
    img: &BinaryImage<'_>,
    super_funcs: &Funcs,
    field_state_funcs: &Funcs,
    search_super_slots: &HashSet<u64>,
    field_state_vas: &HashSet<u64>,
) -> ToggleBurstInfo {
    if search_super_slots.is_empty() || field_state_vas.is_empty() {
        return ToggleBurstInfo::default();
    }
    let mut pool = BTreeSet::new();
    pool.extend(super_funcs.iter().copied());
    pool.extend(field_state_funcs.iter().copied());
    let matches: Vec<Func> = pool
        .into_iter()
        .filter(|&f| {
            size(f) <= 0x400 && {
                let has_super =
                    super_funcs.contains(&f) || func_refs_target(img, f, search_super_slots);
                let has_field = field_state_funcs.contains(&f)
                    || func_refs_target_or_outlined(img, f, field_state_vas);
                has_super && has_field
            }
        })
        .collect();
    resolve_toggle_burst(img, matches)
}

/// Finds `DEFAULT_REACTIONS` arrays in data: contiguous `(&str)` slots `("100", 3)`,
/// `("laughing", 8)`, `("sparkling_heart", 15)`.
fn find_default_reactions_arrays(img: &BinaryImage<'_>) -> HashSet<u64> {
    let s0: HashSet<u64> = img.find_bytes_in_rodata(b"100").into_iter().collect();
    let s1: HashSet<u64> = img.find_bytes_in_rodata(b"laughing").into_iter().collect();
    let s2: HashSet<u64> = img
        .find_bytes_in_rodata(b"sparkling_heart")
        .into_iter()
        .collect();
    if s0.is_empty() || s1.is_empty() || s2.is_empty() {
        return HashSet::new();
    }
    let slots0 = find_str_descriptor_slots(img, &s0, 3);
    let slots1 = find_str_descriptor_slots(img, &s1, 8);
    let slots2 = find_str_descriptor_slots(img, &s2, 15);
    slots0
        .into_iter()
        .filter(|&va| {
            slots1.contains(&va.saturating_add(16)) && slots2.contains(&va.saturating_add(32))
        })
        .collect()
}

/// Locates `Take::collect` for the hover bar's quick reactions: the unique call target inside a
/// `DEFAULT_REACTIONS` referrer immediately preceded by storing constant `3` into the `Take`
/// iterator's remaining count.
fn locate_quick_reactions_take(img: &BinaryImage<'_>, referrers: &Funcs) -> Option<Func> {
    let mut hits = BTreeSet::new();
    for &f in referrers {
        let steps = func_decode::decode_func(img, f.0, f.1);
        for (idx, step) in steps.iter().enumerate() {
            let StepOp::Call { target } = step.op else {
                continue;
            };
            let lo = idx.saturating_sub(8);
            let stores_three = steps[lo..idx].iter().any(|s| match s.op {
                StepOp::Store {
                    offset: 0x20,
                    size: 8,
                    imm: Some(3),
                    ..
                } => true,
                StepOp::MovImm { reg, value: 3 } => steps[lo..idx].iter().any(|st| {
                    matches!(
                        st.op,
                        StepOp::Store {
                            reg: Some(r),
                            size: 8,
                            ..
                        } if r == reg
                    )
                }),
                _ => false,
            });
            if !stores_three {
                continue;
            }
            let resolved = func_decode::through_outlined(img, target);
            if let Some(range) = img.find_function(resolved) {
                let callee = (range.start, range.end);
                if callee != f && (0x40..=0x200).contains(&size(callee)) {
                    hits.insert(callee);
                }
            }
        }
    }
    only(hits)
}

/// Locates the hover-bar Shift visibility resolver: the unique callee of a `"MessageHoverBar"`
/// builder that reads the capability flags at byte offsets `0x5, 0x6, 0x8, 0xa, 0x10` from the
/// same non-stack base register.
fn locate_hover_bar_shift(img: &BinaryImage<'_>, hover_builders: &Funcs) -> Option<Func> {
    const REQUIRED_CAPS_OFFSETS: [i64; 5] = [0x5, 0x6, 0x8, 0xa, 0x10];
    let mut hits = BTreeSet::new();
    for &builder in hover_builders {
        for callee in callees(img, builder) {
            if !(0x80..=0x300).contains(&size(callee)) {
                continue;
            }
            let steps = func_decode::decode_func(img, callee.0, callee.1);
            let mut by_base: [u8; 32] = [0; 32];
            for step in steps {
                if let StepOp::Load {
                    base,
                    offset,
                    size: 1,
                    ..
                } = step.op
                {
                    if (base as usize) < 32 && !is_stack_reg(img.arch, base) {
                        if let Some(bit) = REQUIRED_CAPS_OFFSETS.iter().position(|&o| o == offset) {
                            by_base[base as usize] |= 1 << bit;
                        }
                    }
                }
            }
            if by_base.contains(&0b1_1111) {
                hits.insert(callee);
            }
        }
    }
    only(hits)
}

#[cfg(test)]
#[path = "tests_composer.rs"]
mod tests;
