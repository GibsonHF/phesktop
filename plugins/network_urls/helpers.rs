//! Shared pure-Rust URL, JSON, and bounded user-asset cache helpers for `network_urls`.

use std::collections::{HashMap, VecDeque};

pub(super) const USER_ASSET_CACHE_CAPACITY: usize = 2048;

#[derive(Default)]
pub(super) struct BoundedUserMap {
    pub(super) entries: HashMap<String, String>,
    pub(super) order: VecDeque<String>,
}

impl BoundedUserMap {
    pub(super) fn insert(&mut self, user_id: String, value: String) {
        if !self.entries.contains_key(&user_id) {
            self.order.push_back(user_id.clone());
            while self.order.len() > USER_ASSET_CACHE_CAPACITY {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
        }
        self.entries.insert(user_id, value);
    }

    pub(super) fn get(&self, user_id: &str) -> Option<&str> {
        self.entries.get(user_id).map(String::as_str)
    }

    pub(super) fn hydrate_from_store(&mut self, store: &serde_json::Value) {
        self.clear();
        let Some(users) = store.get("users").and_then(|u| u.as_object()) else {
            return;
        };
        for (uid, val) in users {
            if let Some(raw) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                self.insert(uid.clone(), raw.to_owned());
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

// ---------------------------------------------------------------------------
// Shared Pure-Rust URL & JSON Helpers
// ---------------------------------------------------------------------------

pub(super) struct UrlParts<'a> {
    pub(super) scheme: &'a str,
    pub(super) authority: &'a str,
    pub(super) host_lower: String,
    pub(super) path: &'a str,
    pub(super) query: Option<&'a str>,
    pub(super) fragment: Option<&'a str>,
}

pub(super) fn parse_http_url(url: &str) -> Option<UrlParts<'_>> {
    if url.is_empty()
        || url.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"' | '\'')
        })
    {
        return None;
    }
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = &url[scheme_end + 3..];
    let (before_frag, fragment) = match rest.find('#') {
        Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
        None => (rest, None),
    };
    let (before_query, query) = match before_frag.find('?') {
        Some(idx) => (&before_frag[..idx], Some(&before_frag[idx + 1..])),
        None => (before_frag, None),
    };
    let (authority, path) = match before_query.find('/') {
        Some(idx) => (&before_query[..idx], &before_query[idx..]),
        None => (before_query, ""),
    };
    // Reject empty authority and `@` userinfo authority confusion tricks.
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let trailing = &authority[end + 1..];
        if !trailing.is_empty() {
            let port = trailing.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        &authority[..=end]
    } else if let Some((h, port)) = authority.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        h
    } else {
        authority
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'[' | b']' | b':'))
    {
        return None;
    }
    Some(UrlParts {
        scheme,
        authority,
        host_lower: host.to_ascii_lowercase(),
        path,
        query,
        fragment,
    })
}

pub(super) fn rebuild_url(
    scheme: &str,
    authority: &str,
    path: &str,
    query: Option<&str>,
    fragment: Option<&str>,
) -> String {
    let mut out = String::with_capacity(
        scheme.len()
            + 3
            + authority.len()
            + path.len()
            + query.map_or(0, |q| q.len() + 1)
            + fragment.map_or(0, |f| f.len() + 1),
    );
    out.push_str(scheme);
    out.push_str("://");
    out.push_str(authority);
    out.push_str(path);
    if let Some(q) = query {
        if !q.is_empty() {
            out.push('?');
            out.push_str(q);
        }
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

pub(super) fn host_matches(host_lower: &str, domain: &str) -> bool {
    host_lower == domain
        || (host_lower.len() > domain.len()
            && host_lower.ends_with(domain)
            && host_lower.as_bytes()[host_lower.len() - domain.len() - 1] == b'.')
}

pub(super) fn get_query_param<'a>(query: &'a str, target_key: &str) -> Option<&'a str> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut parts = pair.splitn(2, '=');
        let key = parts.next().unwrap_or("");
        if key.eq_ignore_ascii_case(target_key) {
            return Some(parts.next().unwrap_or(""));
        }
    }
    None
}

pub(super) fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn percent_decode(input: &str, plus_as_space: bool) -> String {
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
        if plus_as_space && bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8(out)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

pub(super) fn is_valid_id_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn is_snowflake(s: &str) -> bool {
    (17..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".avif")
        || lower.ends_with(".bmp")
        || lower.ends_with(".jfif")
}

pub(super) fn mutate_json_string_field<F>(obj: &mut serde_json::Map<String, serde_json::Value>, key: &str, mut f: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    let Some(cur) = obj.get(key).and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(next) = f(cur) else {
        return false;
    };
    if next == cur {
        return false;
    }
    obj.insert(key.to_owned(), serde_json::Value::String(next));
    true
}

pub(super) fn mutate_embed_urls<F>(msg: &mut serde_json::Value, mut rewrite: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    let Some(embeds) = msg.get_mut("embeds").and_then(|v| v.as_array_mut()) else {
        return false;
    };
    let mut changed = false;
    for embed in embeds {
        let Some(obj) = embed.as_object_mut() else {
            continue;
        };
        if mutate_json_string_field(obj, "url", &mut rewrite) {
            changed = true;
        }
    }
    changed
}

pub(super) fn is_discord_cdn_host(host_lower: &str) -> bool {
    matches!(
        host_lower,
        "cdn.discordapp.com" | "media.discordapp.net" | "cdn.discord.com" | "media.discord.com"
    )
}
