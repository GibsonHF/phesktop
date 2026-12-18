use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::plugins::api::PluginContext;

static ANON_RNG_SEQ: AtomicU64 = AtomicU64::new(1);

/// Reads a `SELECT` or `BOOL` plugin setting tolerantly whether stored as string, bool, or integer.
pub(super) fn read_setting_string_tolerant(ctx: &PluginContext<'_>, key: &str) -> String {
    if let Some(raw) = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get(key))
    {
        match raw {
            Value::String(s) => return s.clone(),
            Value::Bool(b) => return if *b { "true" } else { "false" }.to_owned(),
            Value::Number(n) => return n.to_string(),
            _ => {}
        }
    }
    ctx.str(key).to_owned()
}

pub(super) fn read_setting_bool_tolerant(
    ctx: &PluginContext<'_>,
    key: &str,
    default: bool,
) -> bool {
    if let Some(raw) = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get(key))
    {
        match raw {
            Value::Bool(b) => return *b,
            Value::String(s) => {
                let lower = s.trim().to_ascii_lowercase();
                if lower == "true" || lower == "1" {
                    return true;
                }
                if lower == "false" || lower == "0" {
                    return false;
                }
            }
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    return i != 0;
                }
            }
            _ => {}
        }
    }
    let fallback = ctx.str(key).trim().to_ascii_lowercase();
    match fallback.as_str() {
        "true" | "1" => true,
        "false" | "0" => false,
        _ => default,
    }
}

pub(super) fn is_snowflake(s: &str) -> bool {
    let trimmed = s.trim();
    (17..=20).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit())
}

fn next_random_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let seq = ANON_RNG_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    // `RandomState::new()` pulls fresh OS CSPRNG entropy on every call (getrandom/arc4random/BCrypt).
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(seq);
    hasher.write_u64(nanos);
    hasher.finish()
}

pub(super) fn random_filename_chars(len: usize) -> String {
    const ALPHABET: &[u8] = b"0123456789bdfhjkmnpqrstvwxz";
    let mut out = String::with_capacity(len);
    let mut state = next_random_u64();
    for i in 0..len {
        if i % 8 == 0 {
            state = next_random_u64();
        } else {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
        }
        let idx = (state as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

pub(super) fn split_filename_parts(filename: &str) -> (&str, &str, &str) {
    let (spoiler, rest) = match filename.strip_prefix("SPOILER_") {
        Some(r) => ("SPOILER_", r),
        None => ("", filename),
    };
    if let Some(tar) = rest.rfind(".tar.") {
        let ext = &rest[tar..];
        let suffix = &ext[".tar.".len()..];
        let is_word = !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if tar > 0 && is_word {
            return (spoiler, &rest[..tar], ext);
        }
    }
    if let Some(dot) = rest.rfind('.') {
        let stem = &rest[..dot];
        let ext = &rest[dot..];
        if !stem.is_empty() && ext.len() > 1 && !ext.contains('/') && !ext.contains('\\') {
            return (spoiler, stem, ext);
        }
    }
    (spoiler, rest, "")
}

pub(super) fn parse_custom_emoji_token(token: &str) -> Option<(bool, String, String)> {
    let t = token.trim();
    if let Some(inner) = t.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        let mut parts = inner.split(':');
        let prefix = parts.next()?;
        let name = parts.next()?;
        let id = parts.next()?;
        if parts.next().is_some() || name.is_empty() || !is_snowflake(id) {
            return None;
        }
        let animated = match prefix {
            "a" => true,
            "" => false,
            _ => return None,
        };
        return Some((animated, name.to_owned(), id.to_owned()));
    }
    // Discord CDN emoji URL: https://cdn.discordapp.com/emojis/<id>.<ext>
    if let Some(rest) = t
        .strip_prefix("https://cdn.discordapp.com/emojis/")
        .or_else(|| t.strip_prefix("https://media.discordapp.net/emojis/"))
    {
        let path = rest.split('?').next().unwrap_or(rest);
        let (id, ext) = path.split_once('.')?;
        if is_snowflake(id) {
            let animated = ext.eq_ignore_ascii_case("gif");
            return Some((animated, "emoji".to_owned(), id.to_owned()));
        }
    }
    None
}
