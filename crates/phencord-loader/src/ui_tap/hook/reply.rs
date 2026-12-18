#![forbid(unsafe_code)]
//! Pure reply-bar state machine tracked on `el#BODY` as its direct child `Div`s are laid out.

/// No reply-bar element seen yet.
pub(super) const REPLY_NONE: u8 = 0;
/// Saw the childless labelled `el` (`Jump To Reply` spine) at child ordinal 2 (`div 1`).
const REPLY_AFTER_SPINE: u8 = 1;
/// Saw an unlabelled `el` (avatar) at child ordinal 2 (`div 1`).
const REPLY_AFTER_AVATAR: u8 = 2;
/// Reply-bar author slot has already passed.
const REPLY_DONE: u8 = 3;

/// Minimum `Div` child count of Discord's clickable reply-author `el` (5 children: hover/focus
/// chrome, spacers, and text), distinguishing it from `Jump To Reply` (0), plain/excerpt buttons
/// (1), and link buttons (2).
const REPLY_AUTHOR_MIN_CHILDREN: usize = 5;

/// Updates an enclosing `el`'s reply-bar state for a direct child `Div` at 1-based `ordinal`,
/// returning whether this child is the reply author `el`.
///
/// In a message reply bar, Discord lays out one of three shapes directly under `el#BODY`:
/// - a childless labelled `el` (`Jump To Reply` spine, 0 children) at ordinal 2, an optional
///   unlabelled 16x16 avatar `el` at ordinal 3 (cozy only), then the labelled reply author `el`
///   (`>= 5` children) at ordinal 3 or 4,
/// - (cozy reply to an attachment/embed/sticker-only message with no spine) the unlabelled 16x16
///   avatar `el` at ordinal 2 immediately followed by the labelled reply author `el` (`>= 5`
///   children) at ordinal 3,
/// - (compact reply to an attachment/embed/sticker-only message with neither spine nor avatar) the
///   labelled reply author `el` (`>= 5` children) directly at ordinal 2.
///
/// Component buttons on normal or grouped messages never match: grouped empty-content buttons at
/// ordinal 2 have 1 or 2 children (plain or link button), and normal cozy messages have an unnamed
/// header wrapper at ordinal 3 after their 40x40 avatar.
///
/// Note: a slash-command invoker (`executed-command-line-*`, 5 children at ordinal 2 under
/// `el#BODY`) also satisfies the ordinal-2 `>= 5` children rule and sets `is_reply_author`; callers
/// pair `TextContext::is_reply_author` with the reply-bar element path (`…/{}/reveal/el/el`).
pub(super) fn advance_reply_bar(
    state: &mut u8,
    ordinal: u32,
    child_is_el: bool,
    has_label: bool,
    child_count: impl FnOnce() -> usize,
) -> bool {
    if !child_is_el {
        if *state == REPLY_AFTER_AVATAR && ordinal >= 3 {
            *state = REPLY_DONE;
        }
        return false;
    }
    match *state {
        REPLY_NONE if ordinal == 2 => {
            if has_label {
                let count = child_count();
                if count == 0 {
                    *state = REPLY_AFTER_SPINE;
                    false
                } else {
                    *state = REPLY_DONE;
                    count >= REPLY_AUTHOR_MIN_CHILDREN
                }
            } else {
                *state = REPLY_AFTER_AVATAR;
                false
            }
        }
        REPLY_AFTER_SPINE if ordinal <= 4 && has_label => {
            *state = REPLY_DONE;
            child_count() >= REPLY_AUTHOR_MIN_CHILDREN
        }
        REPLY_AFTER_SPINE if ordinal > 4 => {
            *state = REPLY_DONE;
            false
        }
        REPLY_AFTER_AVATAR => {
            *state = REPLY_DONE;
            ordinal == 3 && has_label && child_count() >= REPLY_AUTHOR_MIN_CHILDREN
        }
        _ => false,
    }
}
