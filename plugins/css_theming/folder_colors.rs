//! Gateway-backed folder tint colour cache for `PlainFolderIcon`.
//!
//! Decodes Discord's `READY` (`user_settings_proto` base64 `PreloadedUserSettings` field 14 or
//! `user_settings.guild_folders` JSON) and `USER_SETTINGS_PROTO_UPDATE` payloads into a
//! `folder_id -> 0x00RRGGBB` lookup table without external protobuf or base64 dependencies.

use std::collections::HashMap;
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

const MAX_PROTO_B64_LEN: usize = 256 * 1024;
const MAX_FOLDER_COLORS: usize = 512;

static FOLDER_COLORS: LazyLock<RwLock<HashMap<u64, u32>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Returns the custom `0x00RRGGBB` folder colour learned for `folder_id`, if any.
pub(super) fn folder_color(folder_id: u64) -> Option<u32> {
    FOLDER_COLORS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&folder_id)
        .copied()
}

/// Clears cached folder colours when `PlainFolderIcon` is disabled.
pub(super) fn clear_folder_colors() {
    FOLDER_COLORS
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// Ingests `READY` or `USER_SETTINGS_PROTO_UPDATE` payloads. Returns `true` when cached folder
/// colours changed so the caller can trigger a UI refresh.
pub(super) fn ingest_gateway(event: &str, data: &Value) -> bool {
    let parsed = match event {
        "READY" => parse_ready_folder_colors(data),
        "USER_SETTINGS_PROTO_UPDATE" => parse_proto_update_folder_colors(data),
        _ => None,
    };
    let Some(next) = parsed else {
        return false;
    };
    let mut map = FOLDER_COLORS
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    if *map == next {
        return false;
    }
    *map = next;
    true
}

fn parse_ready_folder_colors(data: &Value) -> Option<HashMap<u64, u32>> {
    if let Some(proto_b64) = data.get("user_settings_proto").and_then(Value::as_str) {
        if let Some(bytes) = decode_base64(proto_b64) {
            if let Some(map) = parse_preloaded_guild_folder_colors(&bytes) {
                return Some(map);
            }
        }
    }
    let folders = data
        .get("user_settings")
        .and_then(|u| u.get("guild_folders"))
        .and_then(Value::as_array)?;
    Some(parse_json_guild_folder_colors(folders))
}

fn parse_proto_update_folder_colors(data: &Value) -> Option<HashMap<u64, u32>> {
    let settings = data.get("settings");
    if let Some(ty) = settings.and_then(|s| s.get("type")).and_then(Value::as_u64) {
        // Type 1 is `PreloadedUserSettings`; ignore Frecency (type 2) or unknown proto updates.
        if ty != 1 {
            return None;
        }
    }
    let proto_b64 = settings
        .and_then(|s| s.get("proto"))
        .or_else(|| data.get("proto"))
        .and_then(Value::as_str)?;
    let bytes = decode_base64(proto_b64)?;
    parse_preloaded_guild_folder_colors(&bytes)
}

fn parse_json_guild_folder_colors(folders: &[Value]) -> HashMap<u64, u32> {
    let mut out = HashMap::new();
    for entry in folders {
        if out.len() >= MAX_FOLDER_COLORS {
            break;
        }
        let Some(id) = entry
            .get("id")
            .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()))
            .filter(|&id| id != 0)
        else {
            continue;
        };
        let Some(rgb) = entry
            .get("color")
            .and_then(Value::as_u64)
            .map(|c| (c as u32) & 0x00ff_ffff)
            .filter(|&c| c != 0)
        else {
            continue;
        };
        out.insert(id, rgb);
    }
    out
}

/// Parses `PreloadedUserSettings` field 14 (`GuildFolders`) into `folder_id -> 0x00RRGGBB`.
/// Returns `None` when field 14 is absent so partial proto updates keep existing colours.
pub(super) fn parse_preloaded_guild_folder_colors(bytes: &[u8]) -> Option<HashMap<u64, u32>> {
    let mut pos = 0usize;
    let mut saw_guild_folders = false;
    let mut out = HashMap::new();
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 14 && wire_type == 2 {
            let slice = read_len_delimited(bytes, &mut pos)?;
            saw_guild_folders = true;
            parse_guild_folders_msg(slice, &mut out);
        } else {
            skip_field(wire_type, bytes, &mut pos)?;
        }
    }
    saw_guild_folders.then_some(out)
}

fn parse_guild_folders_msg(bytes: &[u8], out: &mut HashMap<u64, u32>) {
    let mut pos = 0usize;
    while pos < bytes.len() && out.len() < MAX_FOLDER_COLORS {
        let Some(tag) = read_varint(bytes, &mut pos) else {
            return;
        };
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 1 && wire_type == 2 {
            let Some(folder_bytes) = read_len_delimited(bytes, &mut pos) else {
                return;
            };
            if let Some((id, rgb)) = parse_single_folder_msg(folder_bytes) {
                out.insert(id, rgb);
            }
        } else if skip_field(wire_type, bytes, &mut pos).is_none() {
            return;
        }
    }
}

fn parse_single_folder_msg(bytes: &[u8]) -> Option<(u64, u32)> {
    let mut pos = 0usize;
    let mut folder_id: Option<u64> = None;
    let mut color: Option<u32> = None;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        match (field_num, wire_type) {
            (2, 2) => {
                let inner = read_len_delimited(bytes, &mut pos)?;
                folder_id = parse_wrapped_varint(inner);
            }
            (2, 0) => folder_id = Some(read_varint(bytes, &mut pos)?),
            (4, 2) => {
                let inner = read_len_delimited(bytes, &mut pos)?;
                color = parse_wrapped_varint(inner).map(|v| (v as u32) & 0x00ff_ffff);
            }
            (4, 0) => color = Some((read_varint(bytes, &mut pos)? as u32) & 0x00ff_ffff),
            _ => skip_field(wire_type, bytes, &mut pos)?,
        }
    }
    let id = folder_id.filter(|&id| id != 0)?;
    let rgb = color.filter(|&c| c != 0)?;
    Some((id, rgb))
}

fn parse_wrapped_varint(bytes: &[u8]) -> Option<u64> {
    let mut pos = 0usize;
    let mut val = None;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 1 && wire_type == 0 {
            val = Some(read_varint(bytes, &mut pos)?);
        } else {
            skip_field(wire_type, bytes, &mut pos)?;
        }
    }
    val
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        out |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(out);
        }
        shift += 7;
    }
    None
}

fn read_len_delimited<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_varint(bytes, pos)?).ok()?;
    let end = pos.checked_add(len)?;
    let slice = bytes.get(*pos..end)?;
    *pos = end;
    Some(slice)
}

fn skip_field(wire_type: u64, bytes: &[u8], pos: &mut usize) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(bytes, pos)?;
            Some(())
        }
        1 => {
            let end = pos.checked_add(8)?;
            if end > bytes.len() {
                return None;
            }
            *pos = end;
            Some(())
        }
        2 => {
            read_len_delimited(bytes, pos)?;
            Some(())
        }
        5 => {
            let end = pos.checked_add(4)?;
            if end > bytes.len() {
                return None;
            }
            *pos = end;
            Some(())
        }
        _ => None,
    }
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let raw = input.trim();
    if raw.is_empty() || raw.len() > MAX_PROTO_B64_LEN {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in raw.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}
