//! Shared pure-Rust color, Markdown, snowflake, JSON, and URL helpers for native plugins.

use phencord_themes::Color;

// ---------------------------------------------------------------------------
// Shared Pure-Rust Helpers for Native Plugins
// ---------------------------------------------------------------------------

/// Parses a `#RGB`, `#RRGGBB`, `RRGGBB`, or `#RRGGBBAA` hex color string into [`Color`].
pub fn parse_hex_color(input: &str) -> Option<Color> {
    let s = input.trim().trim_start_matches('#');
    if !s.is_ascii() {
        return None;
    }
    match s.len() {
        3 => {
            let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
            Some(Color::rgba(r, g, b, 255))
        }
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            Some(Color::rgba(r, g, b, 255))
        }
        8 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            let a = u8::from_str_radix(&s[6..8], 16).ok()?;
            Some(Color::rgba(r, g, b, a))
        }
        _ => None,
    }
}

/// Converts HSL (`h` in `0..360`, `s`/`l` in `0..=100`) into opaque RGB [`Color`].
pub fn hsl_to_color(h: f64, s: f64, l: f64) -> Color {
    let h = h.rem_euclid(360.0);
    let s = (s / 100.0).clamp(0.0, 1.0);
    let l = (l / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Color::rgba(
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        255,
    )
}

/// Generates a deterministic IRC-style color from a Discord user ID and optional seed string.
#[allow(dead_code)]
pub fn deterministic_irc_color(user_id: &str, seed: &str, saturation: f64, lightness: f64) -> Color {
    // FNV-1a 64-bit hash for crisp, deterministic hue distribution.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in user_id.bytes().chain(b":" .iter().copied()).chain(seed.bytes()) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let hue = (hash % 360) as f64;
    hsl_to_color(hue, saturation, lightness)
}

/// Applies `transform` only to segments of `text` that lie outside fenced (```) and inline (`)
/// Markdown code spans, preventing accidental corruption of pasted code.
pub fn transform_outside_code<F>(text: &str, transform: F) -> String
where
    F: FnMut(&str) -> String,
{
    transform_segments(text, transform, |span, _| span.to_owned())
}

/// Like [`transform_outside_code`], but also hands every code span (backticks included) and its
/// backtick count to `code`.
pub fn transform_segments<F, C>(text: &str, mut transform: F, mut code: C) -> String
where
    F: FnMut(&str) -> String,
    C: FnMut(&str, usize) -> String,
{
    if text.is_empty() {
        return String::new();
    }
    let bytes = text.as_bytes();
    if !bytes.contains(&b'`') {
        return transform(text);
    }

    // Single linear pass to index all backtick runs by length (guarantees O(N) even on
    // pathological unmatched backtick sequences of varying lengths).
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut by_len: std::collections::HashMap<usize, (Vec<usize>, usize)> =
        std::collections::HashMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let len = i - start;
            let idx = runs.len();
            runs.push((start, len));
            by_len.entry(len).or_insert_with(|| (Vec::new(), 0)).0.push(idx);
        } else {
            i += 1;
        }
    }

    let mut out = String::with_capacity(text.len());
    let mut plain_start = 0usize;
    let mut r = 0usize;
    while r < runs.len() {
        let (start, ticks) = runs[r];
        let mut matched_close: Option<usize> = None;
        if let Some((indices, cursor)) = by_len.get_mut(&ticks) {
            while *cursor < indices.len() && indices[*cursor] <= r {
                *cursor += 1;
            }
            if *cursor < indices.len() {
                matched_close = Some(indices[*cursor]);
                *cursor += 1;
            }
        }
        if let Some(close_r) = matched_close {
            let (close_start, close_ticks) = runs[close_r];
            let end = close_start + close_ticks;
            if plain_start < start {
                out.push_str(&transform(&text[plain_start..start]));
            }
            out.push_str(&code(&text[start..end], ticks));
            plain_start = end;
            r = close_r + 1;
        } else {
            r += 1;
        }
    }

    if plain_start < text.len() {
        out.push_str(&transform(&text[plain_start..]));
    }
    out
}

/// Extracts a Discord snowflake's UTC creation timestamp in milliseconds since Unix epoch.
pub fn snowflake_timestamp_ms(id: &str) -> Option<u64> {
    let raw: u64 = id.trim().parse().ok()?;
    Some((raw >> 22) + 1_420_070_400_000)
}

/// Reads the snowflake that ends a dash separated element id name, `42` in `message-header-42`.
pub fn trailing_snowflake(id_name: &str) -> Option<u64> {
    let tail = id_name.rsplit('-').next()?;
    if tail.len() < 15 || !tail.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    tail.parse().ok()
}

/// Splits a comma/semicolon/newline-separated list setting into trimmed non-empty entries.
pub fn parse_id_list(raw: &str) -> Vec<&str> {
    raw.split(|c: char| c == ',' || c == ';' || c == '\n' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Characters that end a URL written in chat: whitespace, angle brackets, closing brackets and
/// straight or typographic quotes.
fn is_url_terminator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '<' | '>' | ')' | ']' | '"' | '\'' | '«' | '»' | '“' | '”' | '„' | '‘' | '’'
        )
}

/// Markdown spans opened before a URL and not yet closed where it starts.
#[derive(Default)]
struct OpenSpans {
    spoiler: bool,
    bold: bool,
    strike: bool,
    underline: bool,
    star_italic: bool,
    underscore_italic: bool,
}

/// Counts delimiter runs in `before`: each pair in a run opens or closes `||`, `**`, `~~` or
/// `__`, a leftover single `*` or word-initial `_` opens or closes italics.
fn open_markdown_spans(before: &str) -> OpenSpans {
    let bytes = before.as_bytes();
    let mut open = OpenSpans::default();
    let mut i = 0usize;
    while i < bytes.len() {
        let d = bytes[i];
        if !matches!(d, b'|' | b'*' | b'~' | b'_') {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] == d {
            i += 1;
        }
        let run = i - start;
        let pair_flips = run / 2 % 2 == 1;
        let single = run % 2 == 1;
        let word_start = before[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        match d {
            b'|' => open.spoiler ^= pair_flips,
            b'~' => open.strike ^= pair_flips,
            b'*' => {
                open.bold ^= pair_flips;
                open.star_italic ^= single;
            }
            _ => {
                open.underline ^= pair_flips;
                open.underscore_italic ^= single && word_start;
            }
        }
    }
    open
}

/// Length of the URL at the start of `after`: up to the first terminator, the first closer of
/// a span opened before it, and without trailing punctuation or italic closers.
fn url_len(after: &str, open: &OpenSpans) -> usize {
    let mut end = after.find(is_url_terminator).unwrap_or(after.len());
    for (closer, is_open) in [
        ("||", open.spoiler),
        ("**", open.bold),
        ("~~", open.strike),
        ("__", open.underline),
    ] {
        if is_open {
            if let Some(i) = after[..end].find(closer) {
                end = i;
            }
        }
    }
    let mut url = &after[..end];
    while let Some(last) = url.chars().last() {
        let strip = matches!(last, '.' | ',' | ';' | ':' | '!' | '?')
            || (last == '*' && open.star_italic)
            || (last == '_' && open.underscore_italic);
        if !strip || url.len() <= "http://".len() {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url.len()
}

/// Replaces every HTTP(S) URL inside `text` by passing it to `rewrite_url`.
/// Returns `Some(updated)` only when at least one URL changed. Markdown closers, closing quotes
/// and trailing punctuation after a URL are never handed to `rewrite_url`, so they survive.
pub fn rewrite_urls_in_text<F>(text: &str, mut rewrite_url: F) -> Option<String>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut changed = false;
    // Plain text of earlier chunks: a span opened before a code span is still open after it.
    let mut earlier = String::new();
    let out = transform_outside_code(text, |chunk| {
        let mut res = String::with_capacity(chunk.len());
        let mut rest = chunk;
        while let Some(pos) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
            res.push_str(&rest[..pos]);
            let url_start = chunk.len() - rest.len() + pos;
            let after = &rest[pos..];
            let before = format!("{earlier}{}", &chunk[..url_start]);
            let len = url_len(after, &open_markdown_spans(&before));
            let url = &after[..len];
            if let Some(new_url) = rewrite_url(url) {
                if new_url != url {
                    changed = true;
                }
                res.push_str(&new_url);
            } else {
                res.push_str(url);
            }
            rest = &after[len..];
        }
        res.push_str(rest);
        earlier.push_str(chunk);
        res
    });
    if changed { Some(out) } else { None }
}

/// Helper to read & mutate `msg["content"]` safely on a Discord JSON message object.
pub fn mutate_json_content<F>(msg: &mut serde_json::Value, mut f: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    let Some(content) = msg.get("content").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(updated) = f(content) else {
        return false;
    };
    if updated == content {
        return false;
    }
    if let Some(obj) = msg.as_object_mut() {
        obj.insert("content".to_owned(), serde_json::Value::String(updated));
        true
    } else {
        false
    }
}

/// Strips a query parameter set from a URL cleanly (preserves path, remaining params, and fragment).
pub fn filter_url_query_params<F>(url: &str, mut should_drop: F) -> Option<String>
where
    F: FnMut(&str) -> bool,
{
    let (before_frag, frag) = match url.find('#') {
        Some(f) => (&url[..f], &url[f..]),
        None => (url, ""),
    };
    let q_pos = before_frag.find('?')?;
    let (base, after_q) = before_frag.split_at(q_pos);
    let query = &after_q[1..];
    let mut kept = Vec::new();
    let mut dropped = false;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("");
        if should_drop(key) {
            dropped = true;
        } else {
            kept.push(pair);
        }
    }
    if !dropped {
        return None;
    }
    let mut rebuilt = String::with_capacity(url.len());
    rebuilt.push_str(base);
    if !kept.is_empty() {
        rebuilt.push('?');
        rebuilt.push_str(&kept.join("&"));
    }
    rebuilt.push_str(frag);
    Some(rebuilt)
}

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod tests;
