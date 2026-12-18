//! The machine's local time zone, read without `unsafe`: TZif data or a POSIX `TZ` string on
//! Unix, the `TimeZoneInformation` registry key on Windows.
//!
//! Loading touches the disk or the registry, so callers load once outside hot paths and keep the
//! [`LocalZone`]; evaluating it is pure.

const SECS_PER_DAY: i64 = 86_400;
/// Zone files are a few KiB; anything far larger is not a zone file.
#[cfg(not(target_os = "windows"))]
const MAX_ZONE_FILE_BYTES: u64 = 256 * 1024;

/// Offset rules of one time zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalZone {
    /// `(utc instant, utc offset in seconds)` from a zone file, sorted by instant.
    transitions: Vec<(i64, i64)>,
    /// Offset before the first transition.
    initial_offset: i64,
    /// Rule after the last transition (POSIX `TZ` footer, `TZ` variable or Windows rule).
    rule: Option<PosixRule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PosixRule {
    /// Standard offset, seconds east of UTC.
    std_offset: i64,
    dst: Option<DstRule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DstRule {
    /// Daylight offset, seconds east of UTC.
    dst_offset: i64,
    /// Start day and local standard time of day (seconds) of daylight time.
    start: (RuleDate, i64),
    /// End day and local daylight time of day (seconds) of daylight time.
    end: (RuleDate, i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuleDate {
    /// `Jn`: day 1..=365, February 29 is never counted.
    Julian1(i64),
    /// `n`: day 0..=365, February 29 is counted in leap years.
    Julian0(i64),
    /// `Mm.w.d`: month, week 1..=5 (5 = last), weekday 0..=6 (0 = Sunday).
    MonthWeekDay(u32, i64, i64),
}

impl LocalZone {
    /// A zone that is always `offset_secs` east of UTC.
    pub fn fixed(offset_secs: i64) -> Self {
        Self {
            transitions: Vec::new(),
            initial_offset: offset_secs,
            rule: None,
        }
    }

    /// Reads the zone of this machine. `None` when it cannot be determined.
    pub fn load() -> Option<Self> {
        load_system_zone()
    }

    /// Parses a POSIX `TZ` rule string such as `CET-1CEST,M3.5.0,M10.5.0/3`.
    pub fn from_posix_tz(tz: &str) -> Option<Self> {
        let rule = parse_posix_tz(tz)?;
        Some(Self {
            transitions: Vec::new(),
            initial_offset: rule.std_offset,
            rule: Some(rule),
        })
    }

    /// Parses TZif data (RFC 8536, versions 1 to 4).
    pub fn from_tzif(data: &[u8]) -> Option<Self> {
        parse_tzif(data)
    }

    /// Seconds east of UTC in effect at the UTC instant `unix`.
    pub fn utc_offset_at(&self, unix: i64) -> i64 {
        match self.transitions.last() {
            Some(&(last, last_offset)) if unix >= last => self
                .rule
                .as_ref()
                .map_or(last_offset, |r| r.offset_at(unix)),
            Some(_) => {
                let idx = self.transitions.partition_point(|&(t, _)| t <= unix);
                if idx == 0 {
                    self.initial_offset
                } else {
                    self.transitions[idx - 1].1
                }
            }
            None => self
                .rule
                .as_ref()
                .map_or(self.initial_offset, |r| r.offset_at(unix)),
        }
    }

    /// UTC instant of the local wall clock time `local` (seconds since 1970-01-01 00:00 local).
    pub fn local_to_utc(&self, local: i64) -> i64 {
        let guess = local - self.utc_offset_at(local);
        local - self.utc_offset_at(guess)
    }
}

impl PosixRule {
    fn offset_at(&self, unix: i64) -> i64 {
        let Some(dst) = &self.dst else {
            return self.std_offset;
        };
        let year = civil_from_days((unix + self.std_offset).div_euclid(SECS_PER_DAY)).0;
        let start = rule_day(year, dst.start.0) * SECS_PER_DAY + dst.start.1 - self.std_offset;
        let end = rule_day(year, dst.end.0) * SECS_PER_DAY + dst.end.1 - dst.dst_offset;
        let in_dst = if start < end {
            unix >= start && unix < end
        } else {
            // Southern hemisphere: daylight time spans the new year.
            unix >= start || unix < end
        };
        if in_dst {
            dst.dst_offset
        } else {
            self.std_offset
        }
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(year) => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month, day)` of a day count since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn rule_day(year: i64, date: RuleDate) -> i64 {
    let jan1 = days_from_civil(year, 1, 1);
    match date {
        RuleDate::Julian1(n) => jan1 + n - 1 + i64::from(is_leap(year) && n >= 60),
        RuleDate::Julian0(n) => jan1 + n,
        RuleDate::MonthWeekDay(month, week, weekday) => {
            let first = days_from_civil(year, month, 1);
            // 1970-01-01 was a Thursday (weekday 4).
            let first_weekday = (first + 4).rem_euclid(7);
            let mut day = first + (weekday - first_weekday).rem_euclid(7) + 7 * (week - 1);
            while day >= first + days_in_month(year, month) {
                day -= 7;
            }
            day
        }
    }
}

/// Parses `[+-]hh[:mm[:ss]]` into seconds, returning the rest of the input.
fn parse_hms(s: &str) -> Option<(i64, &str)> {
    let (sign, s) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => (1, s),
    };
    let mut total = 0i64;
    let mut rest = s;
    for (i, mult) in [3600i64, 60, 1].into_iter().enumerate() {
        if i > 0 {
            match rest.strip_prefix(':') {
                Some(r) => rest = r,
                None => break,
            }
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 3 {
            return None;
        }
        total += rest[..digits].parse::<i64>().ok()? * mult;
        rest = &rest[digits..];
    }
    Some((sign * total, rest))
}

/// Parses a zone abbreviation (`CET` or `<+03>`), returning the rest of the input.
fn parse_tz_name(s: &str) -> Option<&str> {
    if let Some(quoted) = s.strip_prefix('<') {
        let close = quoted.find('>')?;
        return Some(&quoted[close + 1..]);
    }
    let len = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    (len >= 3).then(|| &s[len..])
}

fn parse_rule_date(s: &str) -> Option<(RuleDate, &str)> {
    if let Some(rest) = s.strip_prefix('M') {
        let mut parts = [0i64; 3];
        let mut rest = rest;
        for (i, part) in parts.iter_mut().enumerate() {
            if i > 0 {
                rest = rest.strip_prefix('.')?;
            }
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            *part = rest[..digits].parse().ok()?;
            rest = &rest[digits..];
        }
        let [month, week, weekday] = parts;
        if !(1..=12).contains(&month) || !(1..=5).contains(&week) || !(0..=6).contains(&weekday) {
            return None;
        }
        return Some((RuleDate::MonthWeekDay(month as u32, week, weekday), rest));
    }
    let (julian1, rest) = match s.strip_prefix('J') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let n: i64 = rest.get(..digits)?.parse().ok()?;
    let date = match (julian1, n) {
        (true, 1..=365) => RuleDate::Julian1(n),
        (false, 0..=365) => RuleDate::Julian0(n),
        _ => return None,
    };
    Some((date, &rest[digits..]))
}

/// One `,date[/time]` part of a POSIX rule; the default time is 02:00.
fn parse_transition(s: &str) -> Option<((RuleDate, i64), &str)> {
    let (date, rest) = parse_rule_date(s.strip_prefix(',')?)?;
    match rest.strip_prefix('/') {
        Some(t) => {
            let (secs, rest) = parse_hms(t)?;
            Some(((date, secs), rest))
        }
        None => Some(((date, 7200), rest)),
    }
}

fn parse_posix_tz(tz: &str) -> Option<PosixRule> {
    let rest = parse_tz_name(tz)?;
    let (std_west, rest) = parse_hms(rest)?;
    let std_offset = -std_west;
    if rest.is_empty() {
        return Some(PosixRule {
            std_offset,
            dst: None,
        });
    }
    let rest = parse_tz_name(rest)?;
    let (dst_offset, rest) = if rest.is_empty() || rest.starts_with(',') {
        (std_offset + 3600, rest)
    } else {
        let (dst_west, rest) = parse_hms(rest)?;
        (-dst_west, rest)
    };
    // Without a rule POSIX leaves the dates to the implementation; use the US rule like glibc.
    let rule = if rest.is_empty() {
        ",M3.2.0,M11.1.0"
    } else {
        rest
    };
    let (start, rest) = parse_transition(rule)?;
    let (end, rest) = parse_transition(rest)?;
    if !rest.is_empty() {
        return None;
    }
    Some(PosixRule {
        std_offset,
        dst: Some(DstRule {
            dst_offset,
            start,
            end,
        }),
    })
}

fn be_u32(data: &[u8], at: usize) -> Option<usize> {
    let b = data.get(at..at + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn parse_tzif(data: &[u8]) -> Option<LocalZone> {
    const HEADER: usize = 44;
    let header = |at: usize| -> Option<[usize; 6]> {
        if data.get(at..at + 4)? != b"TZif" {
            return None;
        }
        let mut counts = [0usize; 6];
        for (i, c) in counts.iter_mut().enumerate() {
            *c = be_u32(data, at + 20 + 4 * i)?;
        }
        Some(counts)
    };
    let block_len = |c: &[usize; 6], time_size: usize| {
        let [isut, isstd, leap, time, typ, chr] = *c;
        time * time_size + time + typ * 6 + chr + leap * (time_size + 4) + isstd + isut
    };
    let version = *data.get(4)?;
    let v1 = header(0)?;
    let (counts, base, time_size) = if version >= b'2' {
        let second = HEADER + block_len(&v1, 4);
        (header(second)?, second + HEADER, 8)
    } else {
        (v1, HEADER, 4)
    };
    let [_, _, _, timecnt, typecnt, _] = counts;
    let footer_at = base + block_len(&counts, time_size);
    if typecnt == 0 || data.len() < footer_at {
        return None;
    }
    let idx_at = base + timecnt * time_size;
    let types_at = idx_at + timecnt;
    let mut offsets = Vec::with_capacity(typecnt);
    for i in 0..typecnt {
        let b = data.get(types_at + 6 * i..types_at + 6 * i + 4)?;
        offsets.push(i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])));
    }
    let mut transitions = Vec::with_capacity(timecnt);
    for i in 0..timecnt {
        let at = base + i * time_size;
        let t = if time_size == 8 {
            let b = data.get(at..at + 8)?;
            i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        } else {
            let b = data.get(at..at + 4)?;
            i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        };
        let offset = *offsets.get(usize::from(*data.get(idx_at + i)?))?;
        transitions.push((t, offset));
    }
    let rule = if time_size == 8 {
        data.get(footer_at..)
            .and_then(|f| std::str::from_utf8(f).ok())
            .and_then(|f| f.strip_prefix('\n'))
            .and_then(|f| f.split('\n').next())
            .filter(|f| !f.is_empty())
            .and_then(parse_posix_tz)
    } else {
        None
    };
    Some(LocalZone {
        transitions,
        initial_offset: offsets[0],
        rule,
    })
}

/// Windows `TIME_ZONE_INFORMATION` values: biases in minutes (UTC = local + bias) and the two
/// `SYSTEMTIME` transition dates as stored in the registry (16 little-endian bytes each).
#[cfg(any(target_os = "windows", test))]
fn rule_from_windows(
    bias: i32,
    std_bias: i32,
    dst_bias: i32,
    std_start: &[u8],
    dst_start: &[u8],
    dst_disabled: bool,
) -> PosixRule {
    let std_offset = -i64::from(bias + std_bias) * 60;
    // SYSTEMTIME: year, month, weekday, day (week 1..=5 when year is 0), hour, minute, second.
    let field = |st: &[u8], i: usize| -> Option<i64> {
        let b = st.get(2 * i..2 * i + 2)?;
        Some(i64::from(u16::from_le_bytes([b[0], b[1]])))
    };
    let transition = |st: &[u8]| -> Option<(RuleDate, i64)> {
        let (year, month) = (field(st, 0)?, field(st, 1)?);
        if year != 0 || !(1..=12).contains(&month) {
            return None;
        }
        let (weekday, week) = (field(st, 2)?, field(st, 3)?);
        if !(0..=6).contains(&weekday) || !(1..=5).contains(&week) {
            return None;
        }
        let time = field(st, 4)? * 3600 + field(st, 5)? * 60 + field(st, 6)?;
        Some((RuleDate::MonthWeekDay(month as u32, week, weekday), time))
    };
    let dst = if dst_disabled {
        None
    } else {
        match (transition(dst_start), transition(std_start)) {
            (Some(start), Some(end)) => Some(DstRule {
                dst_offset: -i64::from(bias + dst_bias) * 60,
                start,
                end,
            }),
            _ => None,
        }
    };
    PosixRule { std_offset, dst }
}

/// A zone's `TZI` value from the Windows zone database: three biases, then the standard and
/// daylight start dates.
#[cfg(any(target_os = "windows", test))]
fn rule_from_tzi(tzi: &[u8]) -> Option<PosixRule> {
    let long = |i: usize| {
        Some(i32::from_le_bytes(
            tzi.get(4 * i..4 * i + 4)?.try_into().ok()?,
        ))
    };
    let (std_date, dst_date) = (tzi.get(12..28)?, tzi.get(28..44)?);
    Some(rule_from_windows(
        long(0)?,
        long(1)?,
        long(2)?,
        std_date,
        dst_date,
        false,
    ))
}

#[cfg(target_os = "windows")]
#[path = "local_time_windows.rs"]
mod windows;
#[cfg(target_os = "windows")]
use windows::load_system_zone;

#[cfg(not(target_os = "windows"))]
fn read_small_file(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_ZONE_FILE_BYTES)
        .read_to_end(&mut data)
        .ok()?;
    Some(data)
}

#[cfg(not(target_os = "windows"))]
fn load_system_zone() -> Option<LocalZone> {
    use std::path::Path;

    let tz = std::env::var("TZ").unwrap_or_default();
    let tz = tz.strip_prefix(':').unwrap_or(&tz);
    if tz.is_empty() {
        return LocalZone::from_tzif(&read_small_file(Path::new("/etc/localtime"))?);
    }
    if tz.starts_with('/') {
        return LocalZone::from_tzif(&read_small_file(Path::new(tz))?);
    }
    let is_zone_name = !tz.split('/').any(|p| p.is_empty() || p == "." || p == "..");
    if is_zone_name {
        for dir in [
            "/usr/share/zoneinfo",
            "/var/db/timezone/zoneinfo",
            "/usr/lib/zoneinfo",
        ] {
            if let Some(data) = read_small_file(&Path::new(dir).join(tz)) {
                return LocalZone::from_tzif(&data);
            }
        }
    }
    LocalZone::from_posix_tz(tz)
}

#[cfg(test)]
#[path = "local_time_tests.rs"]
mod tests;
