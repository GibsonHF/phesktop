//! SendTimestamps plugin.

use std::cell::Cell;
use std::sync::{Arc, PoisonError, RwLock};

use phencord_common::local_time::LocalZone;
use serde_json::Value;

use crate::plugins::api::{
    mutate_json_content, transform_segments, HookCaps, NativePlugin, PluginContext, PluginSpec,
    SettingDef, SettingKind,
};

use super::helpers::{days_from_civil, days_in_month, unix_now_secs};

/// Time zone of this machine, read in `on_enable` so the send hook never touches the disk.
static LOCAL_ZONE: RwLock<Option<Arc<LocalZone>>> = RwLock::new(None);

/// A parsed time: an absolute instant, or a wall clock time of the local zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum When {
    Utc(i64),
    Local(i64),
}

impl When {
    fn resolve(self, zone: Option<&LocalZone>) -> Option<i64> {
        match self {
            Self::Utc(unix) => Some(unix),
            Self::Local(wall) => zone.map(|z| z.local_to_utc(wall)),
        }
    }
}

// ===========================================================================
// 10. SendTimestamps
// ===========================================================================

static SEND_TIMESTAMPS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "replaceMessageContents",
    label: "Replace Message Contents",
    description: "Replace timestamps in message contents",
    kind: SettingKind::Bool { default: true },
    requires_restart: false,
}];

static SEND_TIMESTAMPS_SPEC: PluginSpec = PluginSpec {
    id: "sendTimestamps",
    name: "SendTimestamps",
    description: "Send timestamps easily via chat box button & text shortcuts. Read the extended description!",
    authors: &["GibsonHF"],
    tags: &["Chat", "Commands"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0 | HookCaps::EDIT_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0,
    ),
    settings: SEND_TIMESTAMPS_SETTINGS,
};

pub(super) struct SendTimestampsPlugin;

fn is_valid_ts_format(ch: char) -> bool {
    matches!(ch, 't' | 'T' | 'd' | 'D' | 'f' | 'F' | 'R')
}

fn is_ts_token_boundary_before(s: &str, idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let Some(prev) = s[..idx].chars().next_back() else {
        return true;
    };
    prev.is_whitespace() || matches!(prev, '(' | '[' | '{' | '"' | '\'' | ',')
}

fn is_ts_token_boundary_after(s: &str, idx: usize) -> bool {
    if idx >= s.len() {
        return true;
    }
    let Some(next) = s[idx..].chars().next() else {
        return true;
    };
    next.is_whitespace() || matches!(next, ')' | ']' | '}' | '"' | '\'' | ',' | '.' | '!' | '?')
}

/// Parses optional `:FMT` suffix at start of `s`, returning `(format_char, consumed_bytes)`.
fn parse_optional_fmt(s: &str) -> Option<(char, usize)> {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b':' {
        let ch = bytes[1] as char;
        if is_valid_ts_format(ch) && is_ts_token_boundary_after(s, 2) {
            return Some((ch, 2));
        }
    }
    None
}

/// Parses `YYYY-MM-DD[ T]HH:MM(:SS)?(Z)?(:FMT)?` at the start of `s`; without `Z` it is local time.
fn parse_datetime_prefix(s: &str) -> Option<(When, char, usize)> {
    let bytes = s.as_bytes();
    if bytes.len() < 16 {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b' ' | b'T') || bytes[13] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let min: u32 = s.get(14..16)?.parse().ok()?;
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || min > 59
    {
        return None;
    }
    let mut pos = 16usize;
    let mut sec: u32 = 0;
    if bytes.len() >= pos + 3
        && bytes[pos] == b':'
        && bytes[pos + 1].is_ascii_digit()
        && bytes[pos + 2].is_ascii_digit()
    {
        let parsed_sec: u32 = s.get(pos + 1..pos + 3)?.parse().ok()?;
        if parsed_sec <= 59 {
            sec = parsed_sec;
            pos += 3;
        }
    }
    let utc = bytes.get(pos) == Some(&b'Z');
    if utc {
        pos += 1;
    }
    let mut fmt = 'f';
    if let Some((f, consumed)) = parse_optional_fmt(&s[pos..]) {
        fmt = f;
        pos += consumed;
    }
    if !is_ts_token_boundary_after(s, pos) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec);
    Some((if utc { When::Utc(secs) } else { When::Local(secs) }, fmt, pos))
}

/// Parses relative time expressions like `+30m`, `+2h`, `+1d3h`, `-15m`, `+45s:t`.
fn parse_relative_prefix(s: &str, now_unix: i64) -> Option<(When, char, usize)> {
    let bytes = s.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let sign: i64 = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let mut pos = 1usize;
    let mut total_secs: i64 = 0;
    let mut units_found = 0usize;

    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        let num_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos >= bytes.len() {
            return None;
        }
        let amount: i64 = s.get(num_start..pos)?.parse().ok()?;
        let mult: i64 = match bytes[pos] {
            b's' | b'S' => 1,
            b'm' | b'M' => 60,
            b'h' | b'H' => 3_600,
            b'd' | b'D' => 86_400,
            b'w' | b'W' => 604_800,
            _ => return None,
        };
        total_secs = total_secs.checked_add(amount.checked_mul(mult)?)?;
        pos += 1;
        units_found += 1;
    }

    if units_found == 0 {
        return None;
    }
    let mut fmt = 'R';
    if let Some((f, consumed)) = parse_optional_fmt(&s[pos..]) {
        fmt = f;
        pos += consumed;
    }
    if !is_ts_token_boundary_after(s, pos) {
        return None;
    }
    let target = now_unix.checked_add(sign.checked_mul(total_secs)?)?;
    Some((When::Utc(target), fmt, pos))
}

/// Parses clock time `HH:MM(:SS)?(:FMT)?` on the local date `today` (days since 1970-01-01).
fn parse_clock_time_prefix(s: &str, today: i64) -> Option<(When, char, usize)> {
    let bytes = s.as_bytes();
    let colon = if bytes.len() >= 4 && bytes[0].is_ascii_digit() && bytes[1] == b':' {
        1
    } else if bytes.len() >= 5
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b':'
    {
        2
    } else {
        return None;
    };
    if bytes.len() < colon + 3
        || !bytes[colon + 1].is_ascii_digit()
        || !bytes[colon + 2].is_ascii_digit()
    {
        return None;
    }
    let hour: u32 = s.get(0..colon)?.parse().ok()?;
    let min: u32 = s.get(colon + 1..colon + 3)?.parse().ok()?;
    if hour > 23 || min > 59 {
        return None;
    }
    let mut pos = colon + 3;
    let mut sec: u32 = 0;
    let mut fmt = 't';
    if bytes.len() >= pos + 3
        && bytes[pos] == b':'
        && bytes[pos + 1].is_ascii_digit()
        && bytes[pos + 2].is_ascii_digit()
    {
        let parsed_sec: u32 = s.get(pos + 1..pos + 3)?.parse().ok()?;
        if parsed_sec > 59 {
            return None;
        }
        sec = parsed_sec;
        fmt = 'T';
        pos += 3;
    }
    if let Some((f, consumed)) = parse_optional_fmt(&s[pos..]) {
        fmt = f;
        pos += consumed;
    }
    if !is_ts_token_boundary_after(s, pos) {
        return None;
    }
    let wall = today * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec);
    Some((When::Local(wall), fmt, pos))
}

/// Parses `/ts <spec>` command shortcut at start of `s`.
fn parse_slash_ts_prefix(s: &str, now_unix: i64, today: i64) -> Option<(When, char, usize)> {
    let rest = s.strip_prefix("/ts ")?;
    let prefix_len = 4;

    if let Some((when, fmt, consumed)) = parse_datetime_prefix(rest) {
        return Some((when, fmt, prefix_len + consumed));
    }
    if let Some((when, fmt, consumed)) = parse_relative_prefix(rest, now_unix) {
        return Some((when, fmt, prefix_len + consumed));
    }
    if let Some((when, fmt, consumed)) = parse_clock_time_prefix(rest, today) {
        return Some((when, fmt, prefix_len + consumed));
    }
    if let Some(after_now) = rest.strip_prefix("now") {
        let mut pos = 3;
        let mut fmt = 'f';
        if let Some((f, consumed)) = parse_optional_fmt(after_now) {
            fmt = f;
            pos += consumed;
        }
        if is_ts_token_boundary_after(rest, pos) {
            return Some((When::Utc(now_unix), fmt, prefix_len + pos));
        }
    }
    // Raw Unix timestamp: `/ts 1700000000` or `/ts 1700000000:R`
    let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if (9..=11).contains(&digit_len) {
        if let Ok(unix) = rest[..digit_len].parse::<i64>() {
            let mut pos = digit_len;
            let mut fmt = 'f';
            if let Some((f, consumed)) = parse_optional_fmt(&rest[pos..]) {
                fmt = f;
                pos += consumed;
            }
            if is_ts_token_boundary_after(rest, pos) {
                return Some((When::Utc(unix), fmt, prefix_len + pos));
            }
        }
    }
    None
}

/// Parses the inside of a backticked time the way Vencord does (`` `\d{1,2}:\d{2} ?(AM|PM)?` ``):
/// `HH:MM`, `H:MM`, `24:00`, or 0..=12 hours with AM/PM. Returns seconds after local midnight.
fn parse_backtick_time(s: &str) -> Option<i64> {
    let (clock, meridiem) = match s.len().checked_sub(2).and_then(|i| s.get(i..)) {
        Some(m) if m.eq_ignore_ascii_case("am") || m.eq_ignore_ascii_case("pm") => {
            let clock = &s[..s.len() - 2];
            (clock.strip_suffix(' ').unwrap_or(clock), Some(m.eq_ignore_ascii_case("pm")))
        }
        _ => (s, None),
    };
    let (h, m) = clock.split_once(':')?;
    let digits = |d: &str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit());
    if !(1..=2).contains(&h.len()) || m.len() != 2 || !digits(h) || !digits(m) {
        return None;
    }
    let (mut hour, min): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    if min > 59 {
        return None;
    }
    match meridiem {
        Some(pm) if hour <= 12 => hour = hour % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None if hour < 24 || (hour == 24 && min == 0) => {}
        None => return None,
    }
    Some(hour * 3600 + min * 60)
}

/// Rewrites backticked times (`` `12:30` ``) and `/ts ...` commands into `<t:UNIX:FMT>` tags.
/// Times without a zone are local times of `zone`; without a zone they are left as typed.
pub fn rewrite_timestamps_at(
    text: &str,
    now_unix: i64,
    zone: Option<&LocalZone>,
) -> Option<String> {
    let today = zone.map(|z| (now_unix + z.utc_offset_at(now_unix)).div_euclid(86_400));
    let changed = Cell::new(false);
    let out = transform_segments(
        text,
        |chunk| {
            let mut res = String::with_capacity(chunk.len());
            let mut i = 0usize;
            while i < chunk.len() {
                let tail = &chunk[i..];

                // Skip existing Discord tags (<t:...>, <@...>, <:emoji:...>) verbatim.
                if tail.starts_with('<') {
                    if let Some(close) = tail.find('>') {
                        let tag = &tail[..close + 1];
                        if tag.starts_with("<t:")
                            || tag.starts_with("<@")
                            || tag.starts_with("<#")
                            || tag.starts_with("<:")
                            || tag.starts_with("<a:")
                        {
                            res.push_str(tag);
                            i += close + 1;
                            continue;
                        }
                    }
                }

                // Skip HTTP(S) URLs verbatim so ports/paths are never rewritten.
                if tail.starts_with("http://") || tail.starts_with("https://") {
                    let end = tail
                        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ')' | ']'))
                        .unwrap_or(tail.len());
                    res.push_str(&tail[..end]);
                    i += end;
                    continue;
                }

                if is_ts_token_boundary_before(chunk, i) {
                    let parsed = parse_slash_ts_prefix(tail, now_unix, today.unwrap_or(0))
                        .and_then(|(when, fmt, used)| Some((when.resolve(zone)?, fmt, used)));
                    if let Some((unix, fmt, consumed)) = parsed {
                        res.push_str(&format!("<t:{unix}:{fmt}>"));
                        changed.set(true);
                        i += consumed;
                        continue;
                    }
                }

                let Some(ch) = tail.chars().next() else {
                    break;
                };
                res.push(ch);
                i += ch.len_utf8();
            }
            res
        },
        |span, ticks| {
            let inner = &span[ticks..span.len() - ticks];
            let time = (ticks == 1).then(|| parse_backtick_time(inner)).flatten();
            // Like Vencord, a time that has already passed today means tomorrow.
            let unix = today.zip(time).and_then(|(day, secs)| {
                let on = |day: i64| When::Local(day * 86_400 + secs).resolve(zone);
                on(day).and_then(|unix| if unix < now_unix { on(day + 1) } else { Some(unix) })
            });
            match unix {
                Some(unix) => {
                    changed.set(true);
                    format!("<t:{unix}:t>")
                }
                None => span.to_owned(),
            }
        },
    );

    if changed.get() {
        Some(out)
    } else {
        None
    }
}

fn current_zone() -> Option<Arc<LocalZone>> {
    LOCAL_ZONE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn load_zone() {
    let zone = LocalZone::load();
    if zone.is_none() {
        log::warn!("[sendTimestamps] local time zone unknown, times are left as typed");
    }
    *LOCAL_ZONE.write().unwrap_or_else(PoisonError::into_inner) = zone.map(Arc::new);
}

impl NativePlugin for SendTimestampsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SEND_TIMESTAMPS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        load_zone();
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        load_zone();
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *LOCAL_ZONE.write().unwrap_or_else(PoisonError::into_inner) = None;
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ".vc-st-modal { padding: 12px; border-radius: 8px; }\n\
             [class*=\"timestamp\"][data-phencord-ts=\"true\"] { font-variant-numeric: tabular-nums; }"
                .to_owned(),
        )
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        if !ctx.bool("replaceMessageContents") {
            return false;
        }
        let now = unix_now_secs();
        let zone = current_zone();
        mutate_json_content(msg, |c| rewrite_timestamps_at(c, now, zone.as_deref()))
    }

    fn on_edit_message(&self, content: &mut String, ctx: &PluginContext<'_>) -> bool {
        if !ctx.bool("replaceMessageContents") {
            return false;
        }
        let now = unix_now_secs();
        let zone = current_zone();
        if let Some(updated) = rewrite_timestamps_at(content, now, zone.as_deref()) {
            *content = updated;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
#[path = "tests_timestamps.rs"]
mod tests;
