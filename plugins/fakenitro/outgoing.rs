use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use super::state::{
    BOOT_HOOKED, CURRENT_CHAT_HAS_EMBED_PERM, ChatEmojiCtx, DISABLE_EMBED_CHECK, EMOJI_BYPASS,
    EMOJI_SIZE, EMOJI_TRACKER, HYPERLINK_TEXT, MASTER_ENABLED, ORIG_STICKER_SEND_REASON,
    REAL_CAN_ANIMATED_EMOJIS, REAL_CAN_CUSTOM_STICKERS, REAL_MAX_MESSAGE_LEN, STICKER_BYPASS,
    STICKER_SIZE, STICKER_TRACKER, StickerVerdict, USE_HYPERLINKS,
};
use super::verdict::sticker_link_url;

/// Entry point invoked by `plugin_bus` on outgoing `CreateMessage` / `ScheduledMessage` JSON.
pub fn rewrite_outgoing_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    if !BOOT_HOOKED.load(Ordering::Relaxed)
        || !MASTER_ENABLED.load(Ordering::Relaxed)
        || (!EMOJI_BYPASS.load(Ordering::Relaxed) && !STICKER_BYPASS.load(Ordering::Relaxed))
    {
        return None;
    }
    // Fast byte pre-filter so plain text messages never lock `EMOJI_TRACKER`.
    let maybe_emoji = raw.windows(2).any(|w| w == b"<:" || w == b"<a");
    let maybe_sticker = raw.windows(11).any(|w| w == b"sticker_ids");
    if !maybe_emoji && !maybe_sticker {
        return None;
    }
    rewrite_outgoing_message_json(raw)
}

/// Entry point invoked by `plugin_bus` on edited message content text.
pub fn rewrite_edit_text(content: &str) -> Option<String> {
    if !BOOT_HOOKED.load(Ordering::Relaxed)
        || !MASTER_ENABLED.load(Ordering::Relaxed)
        || !EMOJI_BYPASS.load(Ordering::Relaxed)
    {
        return None;
    }
    if !content.contains("<:") && !content.contains("<a:") {
        return None;
    }
    rewrite_current_message_content(content)
}

// ---------------------------------------------------------------------------
// Outgoing Message JSON & Content Rewriter (Vencord-compatible format)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct RewriteContext {
    pub(super) emoji_bypass: bool,
    pub(super) emoji_size: u32,
    pub(super) sticker_bypass: bool,
    pub(super) sticker_size: u32,
    pub(super) use_hyperlinks: bool,
    pub(super) hyperlink_text: String,
    pub(super) disable_embed_check: bool,
    pub(super) has_embed_perm: bool,
    pub(super) real_can_animated: bool,
    pub(super) real_can_stickers: bool,
    pub(super) max_len: u32,
    pub(super) last_ctx: ChatEmojiCtx,
    pub(super) bypassed_emojis: HashSet<u64>,
    /// Discord's sticker check is hooked, so `sticker_verdicts` is authoritative.
    pub(super) sticker_check_hooked: bool,
    pub(super) sticker_verdicts: HashMap<u64, StickerVerdict>,
}

fn collect_referenced_emoji_ids(text: &str) -> Vec<u64> {
    if !text.contains("<:") && !text.contains("<a:") {
        return Vec::new();
    }
    let mut ids = Vec::new();
    let mut rest = text;
    let mut offset = 0usize;
    while let Some(rel) = rest.find('<') {
        let pos = offset + rel;
        if let Some((end, _, _, _, id_u64)) = parse_custom_emoji(text, pos) {
            if !ids.contains(&id_u64) {
                ids.push(id_u64);
            }
            offset = end;
        } else {
            offset = pos + 1;
        }
        rest = &text[offset..];
    }
    ids
}

fn snapshot_rewrite_ctx_for_ids(referenced_ids: &[u64], with_stickers: bool) -> Option<RewriteContext> {
    if !MASTER_ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let emoji_bypass = EMOJI_BYPASS.load(Ordering::Relaxed);
    let sticker_bypass = STICKER_BYPASS.load(Ordering::Relaxed);
    if !emoji_bypass && !sticker_bypass {
        return None;
    }
    let hyperlink_text = HYPERLINK_TEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let (last_ctx, bypassed_emojis) = {
        let tr = EMOJI_TRACKER
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut bypassed = HashSet::with_capacity(referenced_ids.len());
        for &id in referenced_ids {
            if tr.bypassed.contains(&id) {
                bypassed.insert(id);
            }
        }
        (tr.last_ctx, bypassed)
    };
    Some(RewriteContext {
        emoji_bypass,
        emoji_size: EMOJI_SIZE.load(Ordering::Relaxed),
        sticker_bypass,
        sticker_size: STICKER_SIZE.load(Ordering::Relaxed),
        use_hyperlinks: USE_HYPERLINKS.load(Ordering::Relaxed),
        hyperlink_text,
        disable_embed_check: DISABLE_EMBED_CHECK.load(Ordering::Relaxed),
        has_embed_perm: CURRENT_CHAT_HAS_EMBED_PERM.load(Ordering::Relaxed),
        real_can_animated: REAL_CAN_ANIMATED_EMOJIS.load(Ordering::Relaxed),
        real_can_stickers: REAL_CAN_CUSTOM_STICKERS.load(Ordering::Relaxed),
        max_len: REAL_MAX_MESSAGE_LEN.load(Ordering::Relaxed),
        last_ctx,
        bypassed_emojis,
        sticker_check_hooked: ORIG_STICKER_SEND_REASON.load(Ordering::Relaxed) != 0,
        sticker_verdicts: if with_stickers {
            STICKER_TRACKER
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        } else {
            HashMap::new()
        },
    })
}

/// `false` when the links will not embed (guild channel without `EMBED_LINKS`) and the user
/// asked to be told about it ("Disable Embed Permission Check" off).
pub(super) fn can_embed_links(ctx: &RewriteContext) -> bool {
    ctx.disable_embed_check || !ctx.last_ctx.is_guild_channel || ctx.has_embed_perm
}

/// Discord cannot ask before sending, so the links are sent anyway (a raw locked emoji or sticker
/// would be refused by the server) and the user is told afterwards.
fn warn_if_links_cannot_embed(ctx: &RewriteContext) {
    if can_embed_links(ctx) {
        return;
    }
    phencord_backdrop::toast::show_update_toast(
        "FakeNitro",
        "You cannot embed links in this channel, so your emojis and stickers were sent as plain links.",
    );
}

fn rewrite_outgoing_message_json(raw: &[u8]) -> Option<Vec<u8>> {
    let raw_str = std::str::from_utf8(raw).ok()?;
    let ids = collect_referenced_emoji_ids(raw_str);
    let maybe_sticker = raw_str.contains("\"sticker_ids\"");
    if ids.is_empty() && !maybe_sticker {
        return None;
    }
    let ctx = snapshot_rewrite_ctx_for_ids(&ids, maybe_sticker)?;
    let out = rewrite_message_json_with_ctx(raw, &ctx)?;
    warn_if_links_cannot_embed(&ctx);
    Some(out)
}

fn rewrite_current_message_content(content: &str) -> Option<String> {
    let ids = collect_referenced_emoji_ids(content);
    if ids.is_empty() {
        return None;
    }
    let ctx = snapshot_rewrite_ctx_for_ids(&ids, false)?;
    if !ctx.emoji_bypass {
        return None;
    }
    let out = rewrite_emojis_within_limit(content, &ctx)?;
    warn_if_links_cannot_embed(&ctx);
    Some(out)
}

/// `bypassed_emojis` holds Discord's own answer for the real account (refreshed by the send
/// validation for the target channel right before the message is serialized).
fn is_emoji_unusable(id: u64, animated: bool, ctx: &RewriteContext) -> bool {
    if animated && !ctx.real_can_animated {
        return true;
    }
    ctx.bypassed_emojis.contains(&id)
}

/// Length in UTF-16 units, never shorter than Discord's own count.
fn message_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Like [`rewrite_emojis_in_text`], but never longer than the account's message limit: masked
/// links fall back to plain links, and if even those do not fit the text stays as Discord wrote it
/// (the server then shows the emojis as `:name:`, which is better than refusing the message).
pub(super) fn rewrite_emojis_within_limit(content: &str, ctx: &RewriteContext) -> Option<String> {
    let max = ctx.max_len as usize;
    let out = rewrite_emojis_in_text(content, ctx)?;
    if message_len(&out) <= max {
        return Some(out);
    }
    if ctx.use_hyperlinks {
        let plain = rewrite_emojis_inner(content, ctx, false)?;
        if message_len(&plain) <= max {
            return Some(plain);
        }
    }
    None
}

fn format_fake_link(url: &str, name: &str, use_hyperlinks: bool, template: &str) -> String {
    if !use_hyperlinks {
        return url.to_owned();
    }
    let label = template.replace("{{NAME}}", name);
    if label.is_empty() {
        url.to_owned()
    } else {
        format!("[{label}]({url})")
    }
}

/// Parses an unescaped custom Discord emoji `<(a?):([A-Za-z0-9_]+):([0-9]+)>` at `s[start..]`.
/// Returns `(end_byte_idx, animated, name, id_str, id_u64)`.
fn parse_custom_emoji(s: &str, start: usize) -> Option<(usize, bool, &str, &str, u64)> {
    let rest = s.get(start..)?;
    if !rest.starts_with('<') {
        return None;
    }
    let (animated, after_prefix) = if let Some(r) = rest.strip_prefix("<a:") {
        (true, r)
    } else {
        (false, rest.strip_prefix("<:")?)
    };

    let colon = after_prefix.find(':')?;
    if colon == 0 || colon > 64 {
        return None;
    }
    let name = &after_prefix[..colon];
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }

    let after_colon = &after_prefix[colon + 1..];
    let gt = after_colon.find('>')?;
    if !(15..=22).contains(&gt) {
        return None;
    }
    let id_str = &after_colon[..gt];
    if !id_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id_u64 = id_str.parse::<u64>().ok()?;
    let prefix_len = if animated { 3 } else { 2 };
    let total_len = prefix_len + colon + 1 + gt + 1;
    Some((start + total_len, animated, name, id_str, id_u64))
}

pub(super) fn is_escaped_at(s: &str, byte_idx: usize) -> bool {
    let bytes = s.as_bytes();
    let mut backslashes = 0usize;
    let mut i = byte_idx;
    while i > 0 && bytes[i - 1] == b'\\' {
        backslashes += 1;
        i -= 1;
    }
    backslashes % 2 == 1
}

/// Rewrites unusable custom emojis in `content` using Vencord's exact CDN URL and word-boundary
/// spacing rules. Returns `None` if no changes are needed.
pub(super) fn rewrite_emojis_in_text(content: &str, ctx: &RewriteContext) -> Option<String> {
    rewrite_emojis_inner(content, ctx, ctx.use_hyperlinks)
}

fn rewrite_emojis_inner(content: &str, ctx: &RewriteContext, use_hyperlinks: bool) -> Option<String> {
    if !content.contains("<:") && !content.contains("<a:") {
        return None;
    }

    let bytes = content.as_bytes();
    let mut out = String::with_capacity(content.len() + 64);
    let mut last_copied = 0usize;
    let mut i = 0usize;
    let mut changed = false;

    let mut in_fenced_code = false;
    let mut in_inline_code = false;

    while i < bytes.len() {
        if !in_inline_code && bytes[i..].starts_with(b"```") && !is_escaped_at(content, i) {
            in_fenced_code = !in_fenced_code;
            i += 3;
            continue;
        }
        if !in_fenced_code && bytes[i] == b'`' && !is_escaped_at(content, i) {
            in_inline_code = !in_inline_code;
            i += 1;
            continue;
        }

        if !in_fenced_code && !in_inline_code && bytes[i] == b'<' && !is_escaped_at(content, i) {
            if let Some((end, animated, name, id_str, id_u64)) = parse_custom_emoji(content, i) {
                if is_emoji_unusable(id_u64, animated, ctx) {
                    out.push_str(&content[last_copied..i]);

                    let need_leading_space = out
                        .chars()
                        .next_back()
                        .is_some_and(|c| !c.is_whitespace());
                    if need_leading_space {
                        out.push(' ');
                    }

                    let ext = if animated { "gif" } else { "webp" };
                    let url = format!(
                        "https://cdn.discordapp.com/emojis/{id_str}.{ext}?size={}&name={name}&lossless=true",
                        ctx.emoji_size
                    );
                    out.push_str(&format_fake_link(
                        &url,
                        name,
                        use_hyperlinks,
                        &ctx.hyperlink_text,
                    ));

                    let need_trailing_space = content[end..]
                        .chars()
                        .next()
                        .is_some_and(|c| !c.is_whitespace());
                    if need_trailing_space {
                        out.push(' ');
                    }

                    last_copied = end;
                    i = end;
                    changed = true;
                    continue;
                }
                i = end;
                continue;
            }
        }

        let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    if !changed {
        return None;
    }
    out.push_str(&content[last_copied..]);
    Some(out)
}

pub(super) fn rewrite_message_json_with_ctx(raw: &[u8], ctx: &RewriteContext) -> Option<Vec<u8>> {
    let raw_str = std::str::from_utf8(raw).ok()?;
    let might_have_emoji =
        ctx.emoji_bypass && (raw_str.contains("<:") || raw_str.contains("<a:"));
    let might_have_sticker = ctx.sticker_bypass && raw_str.contains("\"sticker_ids\"");
    if !might_have_emoji && !might_have_sticker {
        return None;
    }

    let mut val: serde_json::Value = serde_json::from_str(raw_str).ok()?;
    let obj = val.as_object_mut()?;
    let mut modified = false;

    if might_have_emoji {
        if let Some(content_str) = obj.get("content").and_then(|v| v.as_str()) {
            if let Some(rewritten) = rewrite_emojis_within_limit(content_str, ctx) {
                obj.insert("content".to_owned(), serde_json::Value::String(rewritten));
                modified = true;
            }
        }
    }

    if might_have_sticker && rewrite_stickers(obj, ctx) {
        modified = true;
    }

    if !modified {
        return None;
    }
    serde_json::to_vec(&val).ok()
}

/// `Some(format_type)` if the sticker has to be sent as a link.
fn sticker_link_format(id: u64, ctx: &RewriteContext) -> Option<u8> {
    match ctx.sticker_verdicts.get(&id) {
        Some(v) => v.needs_link.then_some(v.format),
        // Without Discord's answer every sticker of an account without Nitro becomes a link.
        None if !ctx.sticker_check_hooked && !ctx.real_can_stickers => Some(1),
        None => None,
    }
}

/// Replaces the stickers this account may not send with links appended to `content`. Stickers it
/// may send stay in `sticker_ids`. A link that would push the message over the length limit is
/// dropped together with its sticker, because the server would refuse the whole message.
fn rewrite_stickers(obj: &mut serde_json::Map<String, serde_json::Value>, ctx: &RewriteContext) -> bool {
    let Some(items) = obj.get("sticker_ids").and_then(|v| v.as_array()) else {
        return false;
    };
    let mut kept = Vec::new();
    let mut urls = Vec::new();
    for item in items {
        let id = item
            .as_str()
            .map(str::to_owned)
            .or_else(|| item.as_u64().map(|n| n.to_string()))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        match id.as_deref().and_then(|s| Some((s, sticker_link_format(s.parse().ok()?, ctx)?))) {
            Some((s, format)) => urls.push(sticker_link_url(s, format, ctx.sticker_size)),
            None => kept.push(item.clone()),
        }
    }
    if urls.is_empty() {
        return false;
    }

    let mut content = obj
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let max = ctx.max_len as usize;
    for url in &urls {
        let masked = format_fake_link(url, "sticker", ctx.use_hyperlinks, &ctx.hyperlink_text);
        let plain = format_fake_link(url, "sticker", false, &ctx.hyperlink_text);
        for link in [masked, plain] {
            let sep = if content.is_empty() || content.ends_with(char::is_whitespace) {
                ""
            } else {
                " "
            };
            let next = format!("{content}{sep}{link}");
            if message_len(&next) <= max {
                content = next;
                break;
            }
        }
    }
    obj.insert("content".to_owned(), serde_json::Value::String(content));
    if kept.is_empty() {
        obj.remove("sticker_ids");
    } else {
        obj.insert("sticker_ids".to_owned(), serde_json::Value::Array(kept));
    }
    true
}
