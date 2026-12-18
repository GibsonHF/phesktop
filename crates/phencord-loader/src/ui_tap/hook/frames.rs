#![forbid(unsafe_code)]
//! Pure per-`Div` frame counters that assemble [`TextContext`] as the `Div` stack opens and closes.

use super::reply::{advance_reply_bar, REPLY_NONE};
use crate::ui_tap::text::TextContext;

/// Layout counters for one open `Div` frame, kept free of raw GPUI pointers so the state machine
/// can be unit-tested directly against real Discord `Div` sequences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FrameMeta {
    /// Child `Div`s laid out so far, the 1-based ordinal of the next child.
    pub(super) calls: u32,
    /// 1-based ordinal of this `Div` among its parent `Div`'s children (`0` for a pass root).
    pub(super) ordinal: u32,
    /// Direct texts laid out inside this `Div` so far.
    pub(super) texts: u32,
    /// Byte length of the `member-avatar-*` label seen inside this `member` `Div`.
    pub(super) member_avatar_label_len: u16,
    /// Reply-bar state tracked on `el#BODY` (`REPLY_*`).
    pub(super) reply_bar: u8,
    /// Whether this `Div` is the reply author `el` inside `el#BODY`.
    pub(super) reply_author: bool,
    /// Whether this `Div`'s own element id name is `"el"`.
    pub(super) is_el: bool,
    /// Whether this `Div`'s own element id name is `"member"`.
    pub(super) is_member: bool,
    /// Plugins whose text scope includes this `Div`.
    pub(super) scopes: u64,
    /// `Table::within_hits` bits active on this `Div` and inherited by its descendants.
    pub(super) within: u64,
}

/// Access to the pure [`FrameMeta`] inside either the hook's `Frame` or a test stack of
/// `FrameMeta`s.
pub(super) trait HasMeta {
    fn meta(&self) -> &FrameMeta;
    fn meta_mut(&mut self) -> &mut FrameMeta;
}

impl HasMeta for FrameMeta {
    fn meta(&self) -> &FrameMeta {
        self
    }

    fn meta_mut(&mut self) -> &mut FrameMeta {
        self
    }
}

/// Updates the enclosing stack for a child `Div` about to be laid out and returns its initial
/// [`FrameMeta`] (with `scopes` left `0` for the caller to populate once scopes are resolved).
pub(super) fn enter_div<F: HasMeta>(
    stack: &mut [F],
    id_name: Option<&str>,
    label: Option<&str>,
    child_count: impl FnOnce() -> usize,
) -> FrameMeta {
    let is_el = id_name == Some("el");
    let is_member = id_name == Some("member");
    let mut ordinal = 0;
    let mut reply_author = false;
    let mut parent_scopes = 0;
    if let Some(parent) = stack.last_mut().map(HasMeta::meta_mut) {
        parent.calls += 1;
        ordinal = parent.calls;
        parent_scopes = parent.scopes;
        if parent.scopes != 0 && parent.is_el {
            reply_author = advance_reply_bar(
                &mut parent.reply_bar,
                parent.calls,
                is_el,
                label.is_some(),
                child_count,
            );
        }
    }
    if parent_scopes != 0 && id_name.is_some_and(|n| n.starts_with("member-avatar-")) {
        if let Some(lbl) = label {
            if let Some(member) = stack
                .iter_mut()
                .rev()
                .take(3)
                .map(HasMeta::meta_mut)
                .find(|f| f.is_member)
            {
                member.member_avatar_label_len = u16::try_from(lbl.len()).unwrap_or(0);
            }
        }
    }
    FrameMeta {
        calls: 0,
        ordinal,
        texts: 0,
        member_avatar_label_len: 0,
        reply_bar: REPLY_NONE,
        reply_author,
        is_el,
        is_member,
        scopes: 0,
        within: 0,
    }
}

/// Advances the direct text count on the innermost open `Div` and builds the [`TextContext`] for
/// the text currently being laid out.
pub(super) fn next_text_context<F: HasMeta>(stack: &mut [F]) -> TextContext {
    let Some(top) = stack.last_mut().map(HasMeta::meta_mut) else {
        return TextContext::default();
    };
    top.texts = top.texts.saturating_add(1);
    let div_ordinal = top.ordinal;
    let text_ordinal = top.texts;
    let is_reply_author = top.reply_author;
    let member_avatar_label_len = stack
        .iter()
        .rev()
        .take(4)
        .map(HasMeta::meta)
        .find(|f| f.is_member)
        .map_or(0, |f| usize::from(f.member_avatar_label_len));
    TextContext {
        div_ordinal,
        text_ordinal,
        is_reply_author,
        member_avatar_label_len,
    }
}
