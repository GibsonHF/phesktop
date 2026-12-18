//! Shared pure-Rust helpers for `permissions_rpc_dev`.

use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::plugins::api::PluginContext;

// ============================================================================
// Shared Pure-Rust Helpers
// ============================================================================

/// Validates a Discord numeric snowflake string (1..=20 ASCII digits, non-zero `u64`).
pub fn validate_snowflake(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 20 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u64 = trimmed.parse().ok()?;
    if parsed == 0 {
        return None;
    }
    Some(trimmed)
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            let is_cgnat = a == 100 && (b & 0xC0) == 64;
            let is_benchmark = a == 198 && (b == 18 || b == 19);
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || is_cgnat
                || is_benchmark
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            let is_unique_local = (seg0 & 0xFE00) == 0xFC00;
            let is_link_local = (seg0 & 0xFFC0) == 0xFE80;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local
                || is_link_local
        }
    }
}

/// Validates an HTTPS URL rejecting userinfo (`@`), backslashes, whitespace, control/BiDi
/// characters, and loopback/private/local network hosts.
pub fn is_valid_http_url(raw: &str) -> bool {
    let s = raw.trim();
    let Some(rest) = s.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    if s.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || is_bidi_control(c)
            || matches!(c, '\\' | '"' | '\'' | '<' | '>')
    }) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    let (host_str, port_opt) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_inner, after_close)) = after_open.split_once(']') else {
            return false;
        };
        let port = if after_close.is_empty() {
            None
        } else if let Some(p) = after_close.strip_prefix(':') {
            Some(p)
        } else {
            return false;
        };
        (ipv6_inner, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.contains(':') {
            // Unbracketed IPv6 literal is malformed in URLs.
            return false;
        }
        (h, Some(p))
    } else {
        (authority, None)
    };

    if let Some(port) = port_opt {
        if port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u16>().ok().is_none_or(|p| p == 0)
        {
            return false;
        }
    }

    let host_lower = host_str.to_ascii_lowercase();
    if host_lower.is_empty()
        || host_lower.starts_with('.')
        || host_lower.ends_with('.')
        || host_lower.contains("..")
    {
        return false;
    }
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
        || host_lower.ends_with(".home.arpa")
    {
        return false;
    }

    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        return !is_disallowed_ip(ip);
    }

    // Reject single-label intranet hosts and numeric/hex/octal obfuscated IPv4 addresses.
    if !host_lower.contains('.') {
        return false;
    }
    if !host_lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return false;
    }
    let Some(tld) = host_lower.rsplit('.').next() else {
        return false;
    };
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    host_lower
        .split('.')
        .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
}

/// Formats a Discord 24-bit integer role color as lowercase `#rrggbb` (returns `None` for 0).
pub fn format_role_color_hex(color: u32) -> Option<String> {
    let rgb = color & 0x00FF_FFFF;
    if rgb == 0 {
        None
    } else {
        Some(format!("#{rgb:06x}"))
    }
}

/// Reads a select setting that may be stored either as a JSON string (`"0"`) or integer (`0`).
pub(super) fn read_select_setting(ctx: &PluginContext<'_>, key: &str, default: &str) -> String {
    if let Some(val) = ctx
        .config
        .plugin_settings
        .get(ctx.spec.id)
        .and_then(|m| m.get(key))
    {
        if let Some(s) = val.as_str() {
            return s.to_owned();
        }
        if let Some(i) = val.as_i64() {
            return i.to_string();
        }
        if let Some(u) = val.as_u64() {
            return u.to_string();
        }
    }
    let fallback = ctx.str(key);
    if fallback.is_empty() {
        default.to_owned()
    } else {
        fallback.to_owned()
    }
}

pub(super) fn current_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(super) fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn sanitize_rpc_text(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().take(max_chars).collect()
}
