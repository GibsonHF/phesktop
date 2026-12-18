//! Shared internal helpers and Discord message/user flag constants for `message_pipeline`.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

// Discord Message & User flag constants.
pub(super) const MSG_FLAG_SUPPRESS_EMBEDS: u64 = 1 << 2;
pub(super) const MSG_FLAG_EPHEMERAL: u64 = 1 << 6;
#[cfg(test)]
pub(super) const MSG_FLAG_SPAM_COLLAPSE: u64 = 1 << 10;
pub(super) const MSG_FLAG_SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;
pub(super) const USER_FLAG_SPAMMER: u64 = 1 << 20;

#[cfg(test)]
pub(super) const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

pub(super) fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

pub(super) fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0)
}

pub(super) fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub(super) fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days formula (days since 1970-01-01).
pub(super) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil inverse formula (UTC Gregorian date).
pub(super) fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

pub(super) fn format_iso8601_from_ms(ts_ms: u64) -> String {
    let secs = (ts_ms / 1000) as i64;
    let millis = ts_ms % 1000;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

pub(super) fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s[..cut].to_owned()
}

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = s.chars().take(keep).collect();
    if max_chars >= 3 {
        out.push_str("...");
    }
    out
}

pub(super) fn is_valid_avatar_hash(hash: &str) -> bool {
    let body = hash.strip_prefix("a_").unwrap_or(hash);
    !body.is_empty() && body.len() <= 64 && body.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn is_snowflake(s: &str) -> bool {
    let len = s.len();
    (15..=22).contains(&len) && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn json_str_id(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        if !s.is_empty() {
            return Some(s.to_owned());
        }
    } else if let Some(n) = val.as_u64() {
        return Some(n.to_string());
    }
    None
}

pub(super) fn msg_author_id(msg: &Value) -> Option<String> {
    msg.get("author")
        .and_then(|a| a.get("id"))
        .and_then(json_str_id)
}

pub(super) fn msg_author_name(msg: &Value) -> String {
    let Some(author) = msg.get("author") else {
        return "Unknown".to_owned();
    };
    author
        .get("global_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            author
                .get("username")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("Unknown")
        .to_owned()
}

pub(super) fn is_msg_self(msg: &Value, self_user_id: Option<&str>) -> bool {
    if msg.get("is_self").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if let Some(cur) = msg
        .get("current_user_id")
        .and_then(json_str_id)
        .or_else(|| self_user_id.map(str::to_owned))
    {
        if !cur.is_empty() && msg_author_id(msg).as_deref() == Some(cur.as_str()) {
            return true;
        }
    }
    msg_author_id(msg)
        .and_then(|id| id.parse::<u64>().ok())
        .is_some_and(crate::plugins::api::is_own_account)
}

/// `true` only when the author is known and is none of the signed-in accounts (known from READY).
pub(super) fn is_foreign_author(msg: &Value) -> bool {
    msg_author_id(msg)
        .and_then(|id| id.parse::<u64>().ok())
        .is_some_and(crate::plugins::api::is_foreign_user)
}

pub(super) fn clear_u64_flag_field(obj: &mut Map<String, Value>, key: &str, mask: u64) -> bool {
    let Some(cur) = obj.get(key).and_then(Value::as_u64) else {
        return false;
    };
    if (cur & mask) == 0 {
        return false;
    }
    obj.insert(key.to_owned(), Value::from(cur & !mask));
    true
}

pub(super) fn set_u64_flag_field(obj: &mut Map<String, Value>, key: &str, mask: u64) -> bool {
    let cur = obj.get(key).and_then(Value::as_u64).unwrap_or(0);
    if (cur & mask) == mask && obj.contains_key(key) {
        return false;
    }
    obj.insert(key.to_owned(), Value::from(cur | mask));
    true
}

pub(super) fn is_blocked_message_flag(msg: &Value) -> bool {
    if msg.get("blocked").and_then(Value::as_bool) == Some(true)
        || msg.get("relationship_type").and_then(Value::as_u64) == Some(2)
    {
        return true;
    }
    if let Some(author) = msg.get("author") {
        if author.get("blocked").and_then(Value::as_bool) == Some(true)
            || author.get("relationship_type").and_then(Value::as_u64) == Some(2)
        {
            return true;
        }
    }
    false
}

pub(super) fn is_ignored_message_flag(msg: &Value) -> bool {
    if msg.get("ignored").and_then(Value::as_bool) == Some(true)
        || msg.get("is_ignored").and_then(Value::as_bool) == Some(true)
    {
        return true;
    }
    if let Some(author) = msg.get("author") {
        if author.get("ignored").and_then(Value::as_bool) == Some(true)
            || author.get("is_ignored").and_then(Value::as_bool) == Some(true)
        {
            return true;
        }
    }
    false
}
