use serde_json::{json, Map, Value};

use super::discord::ApiError;

pub(super) fn assert_snowflake(value: Option<&str>, name: &str) -> Result<(), ApiError> {
    match value {
        Some(id) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => Ok(()),
        _ => Err(ApiError::new(
            500,
            format!("Invalid {name}, expected a numeric id"),
        )),
    }
}

pub(super) fn js_number(raw: &str) -> f64 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    let numeric = trimmed
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'));
    if !numeric {
        return f64::NAN;
    }
    trimmed.parse().unwrap_or(f64::NAN)
}

pub(super) fn percent_encode(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len());
    for &byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

pub(super) fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' => match bytes.get(index + 1..index + 3).and_then(hex_pair) {
                Some(byte) => {
                    out.push(byte);
                    index += 2;
                }
                None => out.push(b'%'),
            },
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_pair(pair: &[u8]) -> Option<u8> {
    let high = (pair[0] as char).to_digit(16)?;
    let low = (pair[1] as char).to_digit(16)?;
    Some((high * 16 + low) as u8)
}

pub(super) fn with_query(path: &str, query: &[(&str, Option<&str>)]) -> String {
    let pairs: Vec<String> = query
        .iter()
        .filter_map(|(key, value)| {
            let value = value.filter(|v| !v.is_empty())?;
            Some(format!("{key}={}", percent_encode(value)))
        })
        .collect();
    if pairs.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", pairs.join("&"))
    }
}

pub(super) fn iso_timestamp(epoch_ms: u64) -> String {
    let days = (epoch_ms / 86_400_000) as i64;
    let ms_of_day = epoch_ms % 86_400_000;
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1000 % 60,
        ms_of_day % 1000
    )
}

fn last_activity(message_id: Option<&Value>) -> Option<String> {
    let id = message_id?.as_str()?;
    crate::plugins::api::snowflake_timestamp_ms(id).map(iso_timestamp)
}

fn author_name(message: &Value) -> Value {
    let author = &message["author"];
    match &author["global_name"] {
        Value::Null => author["username"].clone(),
        name => name.clone(),
    }
}

pub(super) fn format_message(
    message: &Value,
    channel_name: Option<Value>,
    guild_id: &str,
) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), message["id"].clone());
    out.insert("channelId".into(), message["channel_id"].clone());
    if let Some(name) = channel_name {
        out.insert("channelName".into(), name);
    }
    out.insert("authorName".into(), author_name(message));
    out.insert("content".into(), message["content"].clone());
    out.insert("timestamp".into(), message["timestamp"].clone());
    if let Some(reply) = message["message_reference"].get("message_id") {
        out.insert("replyTo".into(), reply.clone());
    }
    if let Some(attachments) = message["attachments"].as_array() {
        let urls: Vec<Value> = attachments.iter().map(|a| a["url"].clone()).collect();
        out.insert("attachments".into(), Value::Array(urls));
    }
    let channel_id = message["channel_id"].as_str().unwrap_or_default();
    let message_id = message["id"].as_str().unwrap_or_default();
    out.insert(
        "link".into(),
        json!(format!(
            "https://discord.com/channels/{guild_id}/{channel_id}/{message_id}"
        )),
    );
    Value::Object(out)
}

pub(super) fn format_thread(thread: &Value) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), thread["id"].clone());
    out.insert("name".into(), thread["name"].clone());
    out.insert("parentId".into(), thread["parent_id"].clone());
    out.insert("messageCount".into(), thread["message_count"].clone());
    if let Some(activity) = last_activity(thread.get("last_message_id")) {
        out.insert("lastActivity".into(), json!(activity));
    }
    out.insert(
        "archived".into(),
        json!(thread["thread_metadata"]["archived"]
            .as_bool()
            .unwrap_or(false)),
    );
    Value::Object(out)
}

pub(super) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}
