use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn strip_query_and_fragment(url: &str) -> &str {
    match url.find(['?', '#']) {
        Some(pos) => &url[..pos],
        None => url,
    }
}

pub(super) fn url_filename_segment(url: &str) -> Option<&str> {
    let clean = strip_query_and_fragment(url).trim_end_matches('/');
    let seg = clean.rsplit('/').next()?;
    if seg.is_empty() {
        None
    } else {
        Some(seg)
    }
}

pub(super) fn is_gif_url_or_name(s: &str) -> bool {
    let lower = strip_query_and_fragment(s).to_ascii_lowercase();
    lower.ends_with(".gif")
        || lower.ends_with(".gifv")
        || lower.contains("tenor.com/")
        || lower.contains("giphy.com/")
        || lower.contains("klipy.com/")
}

pub(super) fn is_gif_attachment(att: &Map<String, Value>) -> bool {
    if let Some(ct) = att.get("content_type").and_then(Value::as_str) {
        if ct.to_ascii_lowercase().starts_with("image/gif") {
            return true;
        }
    }
    for key in ["filename", "url", "proxy_url"] {
        if let Some(s) = att.get(key).and_then(Value::as_str) {
            if is_gif_url_or_name(s) {
                return true;
            }
        }
    }
    false
}

pub(super) fn is_gif_embed(embed: &Map<String, Value>) -> bool {
    if let Some(t) = embed.get("type").and_then(Value::as_str) {
        if t.eq_ignore_ascii_case("gifv") {
            return true;
        }
    }
    if let Some(u) = embed.get("url").and_then(Value::as_str) {
        if is_gif_url_or_name(u) {
            return true;
        }
    }
    for sub in ["image", "thumbnail", "video"] {
        if let Some(sub_obj) = embed.get(sub).and_then(Value::as_object) {
            for k in ["url", "proxy_url"] {
                if let Some(u) = sub_obj.get(k).and_then(Value::as_str) {
                    if is_gif_url_or_name(u) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(super) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
