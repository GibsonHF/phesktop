use std::collections::HashSet;
use std::sync::atomic::Ordering;

use super::outgoing::is_escaped_at;
use super::state::{
    BOOT_HOOKED, MASTER_ENABLED, TRANSFORM_COMPOUND, TRANSFORM_EMOJIS, TRANSFORM_STICKERS,
};

/// Entry point invoked by `plugin_bus` on incoming `Message` JSON deserialization.
pub fn rewrite_incoming_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    if !BOOT_HOOKED.load(Ordering::Relaxed)
        || !MASTER_ENABLED.load(Ordering::Relaxed)
        || (!TRANSFORM_EMOJIS.load(Ordering::Relaxed) && !TRANSFORM_STICKERS.load(Ordering::Relaxed))
    {
        return None;
    }
    let has_cdn = raw
        .windows(11)
        .any(|w| w == b"discordapp." || w == b"discord.com");
    if !has_cdn {
        return None;
    }
    let cfg = IncomingTransformCfg {
        transform_emojis: TRANSFORM_EMOJIS.load(Ordering::Relaxed),
        transform_stickers: TRANSFORM_STICKERS.load(Ordering::Relaxed),
        transform_compound: TRANSFORM_COMPOUND.load(Ordering::Relaxed),
    };
    transform_incoming_message_json(raw, &cfg)
}

// ---------------------------------------------------------------------------
// Incoming Message Transformer (`Transform Emojis`, `Transform Stickers`,
// `Transform Compound Sentence`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub(super) struct IncomingTransformCfg {
    pub(super) transform_emojis: bool,
    pub(super) transform_stickers: bool,
    pub(super) transform_compound: bool,
}

#[derive(Clone, Debug)]
enum ParsedFakeMedia {
    Emoji {
        id: String,
        name: String,
        animated: bool,
    },
    Sticker {
        id: String,
        name: String,
        format_type: u64,
    },
}

fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let before_frag = url.split('#').next().unwrap_or(url);
    let (_, q) = before_frag.split_once('?')?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn sanitize_emoji_name(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return "FakeNitroEmoji".to_owned();
    };
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "FakeNitroEmoji".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_sticker_name(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return "FakeNitroSticker".to_owned();
    };
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "FakeNitroSticker".to_owned()
    } else {
        cleaned
    }
}

fn parse_fake_media_url(url: &str) -> Option<ParsedFakeMedia> {
    let after_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path_and_query) = after_scheme.split_once('/')?;
    if !(host.eq_ignore_ascii_case("cdn.discordapp.com")
        || host.eq_ignore_ascii_case("media.discordapp.net"))
    {
        return None;
    }
    let path = path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or(path_and_query);

    // `/emojis/{id}.{png|webp|gif}`
    if let Some(rest) = path.strip_prefix("emojis/") {
        if let Some((id, ext)) = rest.split_once('.') {
            if (15..=22).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_digit())
                && matches!(ext, "png" | "webp" | "gif")
            {
                let animated = ext == "gif" || query_param(url, "animated") == Some("true");
                let name = sanitize_emoji_name(query_param(url, "name"));
                return Some(ParsedFakeMedia::Emoji {
                    id: id.to_owned(),
                    name,
                    animated,
                });
            }
        }
    }

    // `/stickers/{id}.{png|webp|gif}`
    if let Some(rest) = path.strip_prefix("stickers/") {
        if let Some((id, ext)) = rest.split_once('.') {
            if (15..=22).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_digit())
                && matches!(ext, "png" | "webp" | "gif")
            {
                let format_type = if ext == "gif" { 4 } else { 1 };
                let name = sanitize_sticker_name(query_param(url, "name"));
                return Some(ParsedFakeMedia::Sticker {
                    id: id.to_owned(),
                    name,
                    format_type,
                });
            }
        }
    }

    None
}

/// Finds all FakeNitro link spans `(start_byte, end_byte, url, media)` inside `content`,
/// skipping links wrapped in `<https://...>` (suppressed embeds) and Markdown code blocks.
fn find_fake_link_spans(content: &str) -> Vec<(usize, usize, String, ParsedFakeMedia)> {
    let bytes = content.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;
    let mut in_fenced = false;
    let mut in_inline = false;
    let mut no_more_masked = false;
    let mut cached_mid: Option<usize> = None;
    let mut failed_mid: Option<usize> = None;

    while i < bytes.len() {
        if !in_inline && bytes[i..].starts_with(b"```") && !is_escaped_at(content, i) {
            in_fenced = !in_fenced;
            i += 3;
            continue;
        }
        if !in_fenced && bytes[i] == b'`' && !is_escaped_at(content, i) {
            in_inline = !in_inline;
            i += 1;
            continue;
        }
        if in_fenced || in_inline {
            let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
            continue;
        }

        // Masked Markdown hyperlink `[label](https://...)`
        if !no_more_masked && bytes[i] == b'[' && !is_escaped_at(content, i) {
            let mid = match cached_mid {
                Some(m) if m > i => Some(m),
                _ => {
                    let found = content[i + 1..].find("](").map(|rel| i + 1 + rel);
                    cached_mid = found;
                    if found.is_none() {
                        no_more_masked = true;
                    }
                    found
                }
            };
            if let Some(mid_pos) = mid {
                if failed_mid != Some(mid_pos) {
                    let url_start = mid_pos + 2;
                    let rest = &content[url_start..];
                    if rest.starts_with("https://") || rest.starts_with("http://") {
                        if let Some(close_rel) = rest.find(')') {
                            let url = &rest[..close_rel];
                            if !url.chars().any(char::is_whitespace) {
                                if let Some(media) = parse_fake_media_url(url) {
                                    let end = url_start + close_rel + 1;
                                    spans.push((i, end, url.to_owned(), media));
                                    i = end;
                                    continue;
                                }
                            }
                            failed_mid = Some(mid_pos);
                        } else {
                            no_more_masked = true;
                        }
                    } else {
                        failed_mid = Some(mid_pos);
                    }
                }
            }
        }

        // Bare URL `https://...` (skip if preceded by `<` which suppresses Discord embeds)
        if (bytes[i..].starts_with(b"https://") || bytes[i..].starts_with(b"http://"))
            && (i == 0 || bytes[i - 1] != b'<')
        {
            let rest = &content[i..];
            let end_rel = rest
                .find(|c: char| c.is_whitespace() || c == '>' || c == ')')
                .unwrap_or(rest.len());
            let url = &rest[..end_rel];
            if let Some(media) = parse_fake_media_url(url) {
                spans.push((i, i + end_rel, url.to_owned(), media));
                i += end_rel;
                continue;
            }
            i += end_rel.max(1);
            continue;
        }

        let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    spans
}

pub(super) fn transform_incoming_message_json(
    raw: &[u8],
    cfg: &IncomingTransformCfg,
) -> Option<Vec<u8>> {
    if !cfg.transform_emojis && !cfg.transform_stickers {
        return None;
    }
    let raw_str = std::str::from_utf8(raw).ok()?;
    let maybe_emoji = cfg.transform_emojis && raw_str.contains("/emojis/");
    let maybe_sticker = cfg.transform_stickers && raw_str.contains("/stickers/");
    if !maybe_emoji && !maybe_sticker {
        return None;
    }

    let mut val: serde_json::Value = serde_json::from_str(raw_str).ok()?;
    let obj = val.as_object_mut()?;
    let content = obj.get("content").and_then(|v| v.as_str())?.to_owned();
    if content.is_empty() {
        return None;
    }

    let spans = find_fake_link_spans(&content);
    if spans.is_empty() {
        return None;
    }

    // Check Vencord's `transformCompoundSentence`:
    // If false, only transform when the entire trimmed message is a single fake emoji/sticker link.
    let trimmed = content.trim();
    let is_single_link = spans.len() == 1
        && content[..spans[0].0].trim().is_empty()
        && content[spans[0].1..].trim().is_empty()
        && !trimmed.is_empty();
    if !is_single_link && !cfg.transform_compound {
        return None;
    }

    let mut new_content = String::with_capacity(content.len());
    let mut last = 0usize;
    let mut modified = false;
    let mut stripped_urls: HashSet<String> = HashSet::new();
    let mut stripped_media_ids: HashSet<String> = HashSet::new();
    let mut added_stickers: Vec<(String, String, u64)> = Vec::new();

    for (start, end, url, media) in &spans {
        match media {
            ParsedFakeMedia::Emoji { id, name, animated } if cfg.transform_emojis => {
                new_content.push_str(&content[last..*start]);
                if *animated {
                    new_content.push_str(&format!("<a:{name}:{id}>"));
                } else {
                    new_content.push_str(&format!("<:{name}:{id}>"));
                }
                stripped_urls.insert(url.clone());
                stripped_media_ids.insert(id.clone());
                last = *end;
                modified = true;
            }
            ParsedFakeMedia::Sticker {
                id,
                name,
                format_type,
            } if cfg.transform_stickers => {
                new_content.push_str(&content[last..*start]);
                added_stickers.push((id.clone(), name.clone(), *format_type));
                stripped_urls.insert(url.clone());
                stripped_media_ids.insert(id.clone());
                last = *end;
                modified = true;
            }
            _ => {}
        }
    }

    if !modified {
        return None;
    }
    new_content.push_str(&content[last..]);

    // Clean up whitespace left behind if a sticker link was removed.
    let final_content = if !added_stickers.is_empty() {
        new_content.trim().to_owned()
    } else {
        new_content
    };
    obj.insert(
        "content".to_owned(),
        serde_json::Value::String(final_content),
    );

    // Append transformed fake stickers to `sticker_items`.
    if !added_stickers.is_empty() {
        let arr = obj
            .entry("sticker_items".to_owned())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
        if let Some(items) = arr.as_array_mut() {
            for (sid, sname, fmt) in added_stickers {
                let exists = items
                    .iter()
                    .any(|it| it.get("id").and_then(|v| v.as_str()) == Some(sid.as_str()));
                if !exists {
                    items.push(serde_json::json!({
                        "id": sid,
                        "name": sname,
                        "format_type": fmt
                    }));
                }
            }
        }
    }

    // Remove duplicate `type == "image"` embeds for transformed links (matching Vencord `shouldIgnoreEmbed`).
    if let Some(embeds) = obj.get_mut("embeds").and_then(|v| v.as_array_mut()) {
        embeds.retain(|emb| {
            if emb.get("type").and_then(|v| v.as_str()) != Some("image") {
                return true;
            }
            let eurl = emb
                .get("url")
                .and_then(|v| v.as_str())
                .or_else(|| {
                    emb.get("image")
                        .and_then(|img| img.get("url"))
                        .and_then(|v| v.as_str())
                });
            let Some(u) = eurl else {
                return true;
            };
            if stripped_urls.contains(u) {
                return false;
            }
            if let Some(media) = parse_fake_media_url(u) {
                let mid = match media {
                    ParsedFakeMedia::Emoji { id, .. } | ParsedFakeMedia::Sticker { id, .. } => id,
                };
                if stripped_media_ids.contains(&mid) {
                    return false;
                }
            }
            true
        });
    }

    serde_json::to_vec(&val).ok()
}
