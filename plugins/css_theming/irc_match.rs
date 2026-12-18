//! Structural user-name matcher for `IrcColors`.
//!
//! Runs inside `on_ui_text` on every text inside `msg#` and `member#` scopes, so non-candidates
//! are rejected from `id_path` and `TextContext` alone without walking ancestor `Div`s.

use crate::plugins::api::TextContext;

/// GPUI component name around a member list Nitro display-name style.
pub(super) const DISPLAY_NAME_COMPONENT: &str =
    "discord_desktop_base::features_ui::display_name::DisplayName";

/// Where a user name sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NameIn {
    /// Message header (cozy or compact), thread-card last author, or slash-command invoker.
    Chat(Option<u64>),
    /// Reply preview author (carrying the enclosing channel id, if known).
    Reply(Option<u64>),
    /// Member list row (regular or Nitro `DisplayName`).
    MemberList,
}

/// Name string to hash for deterministic IRC colour assignment.
///
/// Strips one leading `@` only when Discord itself prepended it for a reply mention
/// (`strip_reply_at`), so a user whose own display name starts with `@` keeps the same colour in
/// quiet replies (`@home`) and ping replies (`@@home`) as in their message header (`@home`).
///
/// Known narrow REST-history edge cases (see `irc_reply_state`): a ping reply to `X` (`@X`)
/// collides if another user is literally named `@X`, and a quiet reply to an unseen `@far` strips
/// `@` until `@far`'s header or member-list row renders and triggers a one-shot relayout.
pub(super) fn hash_name(place: NameIn, text: &str, strip_reply_at: bool) -> &str {
    match place {
        NameIn::Reply(_) if strip_reply_at => text.strip_prefix('@').unwrap_or(text),
        NameIn::Reply(_) | NameIn::Chat(_) | NameIn::MemberList => text,
    }
}

/// Tells a user name from other texts inside `msg#` and `member#` scopes.
///
/// Chat targets:
/// - Cozy header author: `…/{}/reveal/el/el/el`, 2 unnamed `Div`s below leaf `el` (`a11y == text`),
///   next named `Div` above leaf `el` is unlabelled `el#BODY` (rejects forum `OP` badge at 0
///   unnamed `Div`s and poll answers at 1 unnamed `Div` under labelled `Poll options`).
/// - Compact header author: `…/{}/reveal/el/message-content-<id>/el/el` with the same `Div` shape
///   (rejects compact `OP` badge at 0 unnamed `Div`s and mentions under `chat-row-…/{}/text`).
/// - Reply preview author: `…/{}/reveal/el/el` with `ctx.is_reply_author` and leaf `el` directly
///   under unlabelled `el#BODY` (rejects buttons, poll footer links, and excerpts).
/// - Thread-card last-message author: `…/{}/reveal/el/el/thread-card-bottom/el` directly under
///   `thread-card-bottom` with `a11y == text`.
/// - Slash-command invoker: `…/{}/reveal/el/executed-command-line-<id>/el` at `ctx.div_ordinal == 2`
///   directly under unlabelled `el#BODY` (never matches the command name at ordinal >= 3).
///
/// Member list targets:
/// - Regular row: directly under `member` (`ctx.text_ordinal == 1`, rejecting bot tags like `APP`
///   at ordinal >= 2), matched as a whole whitespace-bounded segment against the name part of
///   `member`'s label.
/// - Nitro display-name style: `…/member/…/DisplayName/name` with `name` label `== text` and
///   matching `member` row label.
pub(super) fn name_in<'a>(
    text: &str,
    mut path: impl DoubleEndedIterator<Item = Option<&'a str>>,
    ctx: TextContext,
    mut divs: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>,
    message: impl FnOnce() -> Option<u64>,
    channel: impl FnOnce() -> Option<u64>,
) -> Option<NameIn> {
    if text.trim().is_empty() {
        return None;
    }
    match path.next_back()? {
        Some("el") => match_chat_el(text, path, ctx, divs, message, channel),
        Some("member") => {
            if ctx.text_ordinal != 1 {
                return None;
            }
            let Some((Some("member"), Some(label))) = divs.next() else {
                return None;
            };
            member_label_matches_name(label, text, ctx.member_avatar_label_len)
                .then_some(NameIn::MemberList)
        }
        Some("name") => match_member_display_name(text, path, ctx, divs),
        _ => None,
    }
}

fn match_chat_el<'a>(
    text: &str,
    mut path: impl DoubleEndedIterator<Item = Option<&'a str>>,
    ctx: TextContext,
    mut divs: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>,
    message: impl FnOnce() -> Option<u64>,
    channel: impl FnOnce() -> Option<u64>,
) -> Option<NameIn> {
    match path.next_back()? {
        Some("el") => match path.next_back()? {
            Some("el") => {
                // Cozy header author: …/{}/reveal/el/el/el
                if path.next_back() == Some(Some("{}/reveal"))
                    && is_header_author_divs(text, divs)
                    && message().is_some()
                {
                    return Some(NameIn::Chat(channel()));
                }
                None
            }
            Some(mc) if mc.starts_with("message-content-") => {
                // Compact header author: …/{}/reveal/el/message-content-<id>/el/el
                if path.next_back() == Some(Some("el"))
                    && path.next_back() == Some(Some("{}/reveal"))
                    && is_header_author_divs(text, divs)
                    && message().is_some()
                {
                    return Some(NameIn::Chat(channel()));
                }
                None
            }
            Some("{}/reveal") => {
                // Reply preview author: …/{}/reveal/el/el (gated by reply-bar state).
                if ctx.is_reply_author && is_direct_body_el(text, divs) && message().is_some() {
                    return Some(NameIn::Reply(channel()));
                }
                None
            }
            _ => None,
        },
        Some("thread-card-bottom") => {
            // Thread-card last-message author: …/{}/reveal/el/el/thread-card-bottom/el
            if path.next_back() == Some(Some("el"))
                && path.next_back() == Some(Some("el"))
                && path.next_back() == Some(Some("{}/reveal"))
                && divs.next() == Some((Some("el"), Some(text)))
                && divs
                    .next()
                    .is_some_and(|(id, _)| id == Some("thread-card-bottom"))
                && message().is_some()
            {
                return Some(NameIn::Chat(channel()));
            }
            None
        }
        Some(cmd) if cmd.starts_with("executed-command-line-") => {
            // Slash-command invoker: …/{}/reveal/el/executed-command-line-<id>/el at ordinal 2.
            if ctx.div_ordinal == 2
                && path.next_back() == Some(Some("el"))
                && path.next_back() == Some(Some("{}/reveal"))
                && is_direct_body_el(text, divs)
                && message().is_some()
            {
                return Some(NameIn::Chat(channel()));
            }
            None
        }
        _ => None,
    }
}

/// Cozy and compact message header author names sit inside two unnamed layout `Div`s under the
/// labelled `el#NAME`, whose next named `Div` ancestor is the unlabelled `el#BODY`.
///
/// Rejects forum `OP` badges (0 unnamed `Div`s below leaf `el`) and poll answers (1 unnamed `Div`
/// below leaf `el`, and next named `Div` is labelled `"Poll options"`).
fn is_header_author_divs<'a>(
    text: &str,
    mut divs: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>,
) -> bool {
    divs.next() == Some((None, None))
        && divs.next() == Some((None, None))
        && divs.next() == Some((Some("el"), Some(text)))
        && divs.find(|(id, _)| id.is_some()) == Some((Some("el"), None))
}

/// Direct text inside a labelled `el` immediately under the unlabelled `el#BODY`.
fn is_direct_body_el<'a>(
    text: &str,
    mut divs: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>,
) -> bool {
    divs.next() == Some((Some("el"), Some(text))) && divs.next() == Some((Some("el"), None))
}

/// Member list row drawn with a Nitro display-name style:
/// `…/member/mh.0.kmember-list-rows…/DisplayName/name`.
fn match_member_display_name<'a>(
    text: &str,
    mut path: impl DoubleEndedIterator<Item = Option<&'a str>>,
    ctx: TextContext,
    mut divs: impl Iterator<Item = (Option<&'a str>, Option<&'a str>)>,
) -> Option<NameIn> {
    if path.next_back() != Some(Some(DISPLAY_NAME_COMPONENT)) {
        return None;
    }
    if !path.rev().take(4).any(|p| p == Some("member")) {
        return None;
    }
    if divs.next() != Some((Some("name"), Some(text))) {
        return None;
    }
    let Some((_, Some(member_label))) = divs.find(|(id, _)| *id == Some("member")) else {
        return None;
    };
    member_label_matches_name(member_label, text, ctx.member_avatar_label_len)
        .then_some(NameIn::MemberList)
}

/// Whether `text` matches the display-name segment of a `member#` accessibility label
/// (`"<username>[, <status>] <display_name>[ <badges/status>...]"`), as a whole
/// whitespace-delimited segment rather than an arbitrary substring.
pub(super) fn member_label_matches_name(
    label: &str,
    text: &str,
    avatar_label_len: usize,
) -> bool {
    if text.is_empty() {
        return false;
    }
    if avatar_label_len > 0 {
        let Some(after_avatar) = label
            .get(avatar_label_len..)
            .and_then(|s| s.strip_prefix(' '))
        else {
            return false;
        };
        return starts_with_segment(after_avatar, text);
    }
    let Some((_, rest)) = label.split_once(' ') else {
        return false;
    };
    contains_whole_segment(rest, text)
}

fn starts_with_segment(haystack: &str, needle: &str) -> bool {
    let Some(tail) = haystack.strip_prefix(needle) else {
        return false;
    };
    tail.is_empty() || tail.starts_with(char::is_whitespace)
}

fn contains_whole_segment(haystack: &str, needle: &str) -> bool {
    let mut rem = haystack;
    while let Some(pos) = rem.find(needle) {
        let before_ok = pos == 0 || rem[..pos].ends_with(char::is_whitespace);
        let after = &rem[pos + needle.len()..];
        let after_ok = after.is_empty() || after.starts_with(char::is_whitespace);
        if before_ok && after_ok {
            return true;
        }
        let Some(ch) = rem[pos..].chars().next() else {
            break;
        };
        rem = &rem[pos + ch.len_utf8()..];
    }
    false
}
