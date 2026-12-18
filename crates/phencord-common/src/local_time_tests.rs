use super::*;

fn utc(year: i64, month: u32, day: u32, h: i64, m: i64, s: i64) -> i64 {
    days_from_civil(year, month, day) * SECS_PER_DAY + h * 3600 + m * 60 + s
}

#[test]
fn civil_round_trip() {
    assert_eq!(days_from_civil(1970, 1, 1), 0);
    assert_eq!(
        civil_from_days(days_from_civil(2026, 12, 13)),
        (2026, 12, 13)
    );
    assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
}

#[test]
fn posix_rule_switches_at_the_exact_local_times() {
    let berlin = LocalZone::from_posix_tz("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
    assert_eq!(berlin.utc_offset_at(utc(2026, 1, 15, 12, 0, 0)), 3600);
    assert_eq!(berlin.utc_offset_at(utc(2026, 7, 1, 12, 0, 0)), 7200);
    // Last Sunday of March 2026 is the 29th, 02:00 CET = 01:00 UTC.
    assert_eq!(berlin.utc_offset_at(utc(2026, 3, 29, 0, 59, 59)), 3600);
    assert_eq!(berlin.utc_offset_at(utc(2026, 3, 29, 1, 0, 0)), 7200);
    // Last Sunday of October 2026 is the 25th, 03:00 CEST = 01:00 UTC.
    assert_eq!(berlin.utc_offset_at(utc(2026, 10, 25, 0, 59, 59)), 7200);
    assert_eq!(berlin.utc_offset_at(utc(2026, 10, 25, 1, 0, 0)), 3600);

    let new_york = LocalZone::from_posix_tz("EST5EDT,M3.2.0,M11.1.0").unwrap();
    assert_eq!(new_york.utc_offset_at(utc(2026, 3, 8, 6, 59, 59)), -18_000);
    assert_eq!(new_york.utc_offset_at(utc(2026, 3, 8, 7, 0, 0)), -14_400);
    assert_eq!(new_york.utc_offset_at(utc(2026, 11, 1, 5, 59, 59)), -14_400);
    assert_eq!(new_york.utc_offset_at(utc(2026, 11, 1, 6, 0, 0)), -18_000);
}

#[test]
fn posix_rule_handles_southern_hemisphere_and_quoted_names() {
    let sydney = LocalZone::from_posix_tz("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
    assert_eq!(sydney.utc_offset_at(utc(2026, 1, 15, 0, 0, 0)), 39_600);
    assert_eq!(sydney.utc_offset_at(utc(2026, 7, 1, 0, 0, 0)), 36_000);
    // First Sunday of April 2026 is the 5th, 03:00 AEDT = 4 April 16:00 UTC.
    assert_eq!(sydney.utc_offset_at(utc(2026, 4, 4, 15, 59, 59)), 39_600);
    assert_eq!(sydney.utc_offset_at(utc(2026, 4, 4, 16, 0, 0)), 36_000);
    assert_eq!(sydney.utc_offset_at(utc(2026, 12, 31, 20, 0, 0)), 39_600);

    let moscow = LocalZone::from_posix_tz("<+03>-3").unwrap();
    assert_eq!(moscow.utc_offset_at(utc(2026, 7, 1, 0, 0, 0)), 10_800);
    let nuuk = LocalZone::from_posix_tz("<-02>2<-01>,M3.5.0/-1,M10.5.0/0").unwrap();
    assert_eq!(nuuk.utc_offset_at(utc(2026, 1, 1, 0, 0, 0)), -7200);
    assert_eq!(nuuk.utc_offset_at(utc(2026, 7, 1, 0, 0, 0)), -3600);
}

#[test]
fn posix_julian_dates_and_default_rule() {
    // J60 is March 1 in every year; 60 (zero based) is March 1 only in leap years.
    let j1 = LocalZone::from_posix_tz("AAA0BBB,J60/0,J300/0").unwrap();
    assert_eq!(j1.utc_offset_at(utc(2024, 2, 29, 12, 0, 0)), 0);
    assert_eq!(j1.utc_offset_at(utc(2024, 3, 1, 12, 0, 0)), 3600);
    let j0 = LocalZone::from_posix_tz("AAA0BBB,59/0,299/0").unwrap();
    assert_eq!(j0.utc_offset_at(utc(2024, 2, 29, 12, 0, 0)), 3600);
    assert_eq!(j0.utc_offset_at(utc(2023, 3, 1, 12, 0, 0)), 3600);
    assert_eq!(j0.utc_offset_at(utc(2023, 2, 28, 12, 0, 0)), 0);
    let us_default = LocalZone::from_posix_tz("EST5EDT").unwrap();
    assert_eq!(us_default.utc_offset_at(utc(2026, 7, 1, 0, 0, 0)), -14_400);
}

#[test]
fn posix_rejects_malformed_strings() {
    for bad in [
        "",
        "C-1",
        "CET",
        "CET-1CEST,M13.1.0,M10.5.0",
        "CET-1CEST,M3.5.0",
        "CET-1CEST,M3.6.0,M10.5.0",
        "CET-1CEST,M3.5.7,M10.5.0",
        "CET-1CEST,J0,J10",
        "<+03",
        "CET-1CEST,M3.5.0,M10.5.0junk",
    ] {
        assert!(
            LocalZone::from_posix_tz(bad).is_none(),
            "{bad:?} must be rejected"
        );
    }
}

#[test]
fn local_to_utc_uses_the_offset_of_that_day() {
    let berlin = LocalZone::from_posix_tz("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
    assert_eq!(
        berlin.local_to_utc(utc(2026, 7, 1, 12, 0, 0)),
        utc(2026, 7, 1, 10, 0, 0)
    );
    assert_eq!(
        berlin.local_to_utc(utc(2026, 12, 1, 12, 0, 0)),
        utc(2026, 12, 1, 11, 0, 0)
    );
    // Next to a switch the offset of the target instant counts, not that of the same clock
    // reading taken as UTC.
    assert_eq!(
        berlin.local_to_utc(utc(2026, 3, 29, 1, 30, 0)),
        utc(2026, 3, 29, 0, 30, 0)
    );
    let new_york = LocalZone::from_posix_tz("EST5EDT,M3.2.0,M11.1.0").unwrap();
    assert_eq!(
        new_york.local_to_utc(utc(2026, 3, 8, 3, 30, 0)),
        utc(2026, 3, 8, 7, 30, 0)
    );
    let fixed = LocalZone::fixed(10_800);
    assert_eq!(
        fixed.local_to_utc(utc(2026, 12, 13, 12, 30, 0)),
        utc(2026, 12, 13, 9, 30, 0)
    );
}

/// Builds TZif data: a v1 block with the same transitions in 32 bits, then a v2 block and footer.
fn tzif(version: u8, transitions: &[(i64, u8)], types: &[i32], footer: &str) -> Vec<u8> {
    let header = |out: &mut Vec<u8>| {
        out.extend_from_slice(b"TZif");
        out.push(version);
        out.extend_from_slice(&[0; 15]);
        for count in [0, 0, 0, transitions.len(), types.len(), 4] {
            out.extend_from_slice(&(count as u32).to_be_bytes());
        }
    };
    let block = |out: &mut Vec<u8>, wide: bool| {
        for &(t, _) in transitions {
            if wide {
                out.extend_from_slice(&t.to_be_bytes());
            } else {
                out.extend_from_slice(&(t as i32).to_be_bytes());
            }
        }
        out.extend(transitions.iter().map(|&(_, i)| i));
        for &off in types {
            out.extend_from_slice(&off.to_be_bytes());
            out.extend_from_slice(&[0, 0]);
        }
        out.extend_from_slice(b"LMT\0");
    };
    let mut out = Vec::new();
    header(&mut out);
    block(&mut out, false);
    if version >= b'2' {
        header(&mut out);
        block(&mut out, true);
        out.extend_from_slice(format!("\n{footer}\n").as_bytes());
    }
    out
}

#[test]
fn tzif_uses_transitions_then_the_footer_rule() {
    let t1 = utc(2011, 3, 27, 0, 0, 0);
    let t2 = utc(2014, 10, 26, 0, 0, 0);
    let data = tzif(
        b'2',
        &[(t1, 1), (t2, 0)],
        &[10_800, 14_400],
        "CET-1CEST,M3.5.0,M10.5.0/3",
    );
    let zone = LocalZone::from_tzif(&data).unwrap();
    assert_eq!(
        zone.utc_offset_at(t1 - 1),
        10_800,
        "before the first transition: type 0"
    );
    assert_eq!(zone.utc_offset_at(t1), 14_400);
    assert_eq!(zone.utc_offset_at(t2 - 1), 14_400);
    assert_eq!(
        zone.utc_offset_at(utc(2026, 7, 1, 0, 0, 0)),
        7200,
        "after the last: footer"
    );

    let no_footer = tzif(b'2', &[(t1, 1)], &[10_800, 14_400], "");
    let zone = LocalZone::from_tzif(&no_footer).unwrap();
    assert_eq!(zone.utc_offset_at(utc(2026, 7, 1, 0, 0, 0)), 14_400);

    let v1 = tzif(0, &[(t1, 1)], &[10_800, 14_400], "");
    let zone = LocalZone::from_tzif(&v1).unwrap();
    assert_eq!(zone.utc_offset_at(t1 - 1), 10_800);
    assert_eq!(zone.utc_offset_at(t1 + 1), 14_400);
}

#[test]
fn tzif_rejects_broken_data_without_panicking() {
    let good = tzif(b'2', &[(0, 1)], &[0, 3600], "UTC0");
    assert!(LocalZone::from_tzif(&good).is_some());
    for cut in [0, 4, 30, 44, 60, good.len() - 20] {
        assert!(LocalZone::from_tzif(&good[..cut]).is_none(), "cut at {cut}");
    }
    let mut huge = good.clone();
    huge[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(LocalZone::from_tzif(&huge).is_none());
    let mut bad_index = tzif(0, &[(0, 7)], &[0], "");
    assert!(LocalZone::from_tzif(&bad_index).is_none());
    bad_index[0] = b'X';
    assert!(LocalZone::from_tzif(&bad_index).is_none());
}

fn systemtime(month: u16, weekday: u16, week: u16, hour: u16) -> Vec<u8> {
    [0u16, month, weekday, week, hour, 0, 0, 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

#[test]
fn windows_registry_rule_matches_the_posix_rule() {
    // W. Europe Standard Time: Bias -60, DaylightBias -60, DST from the last Sunday of March 02:00
    // to the last Sunday of October 03:00.
    let rule = rule_from_windows(
        -60,
        0,
        -60,
        &systemtime(10, 0, 5, 3),
        &systemtime(3, 0, 5, 2),
        false,
    );
    let windows = LocalZone {
        transitions: Vec::new(),
        initial_offset: rule.std_offset,
        rule: Some(rule),
    };
    let posix = LocalZone::from_posix_tz("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
    for t in [
        utc(2026, 1, 15, 0, 0, 0),
        utc(2026, 3, 29, 0, 59, 59),
        utc(2026, 3, 29, 1, 0, 0),
        utc(2026, 7, 1, 0, 0, 0),
        utc(2026, 10, 25, 0, 59, 59),
        utc(2026, 10, 25, 1, 0, 0),
    ] {
        assert_eq!(windows.utc_offset_at(t), posix.utc_offset_at(t), "at {t}");
    }

    // Russian Standard Time: no daylight dates.
    let moscow = rule_from_windows(-180, 0, -60, &[0; 16], &[0; 16], false);
    assert_eq!(
        moscow,
        PosixRule {
            std_offset: 10_800,
            dst: None
        }
    );
    // "Adjust for daylight saving time automatically" switched off.
    let off = rule_from_windows(
        -60,
        0,
        -60,
        &systemtime(10, 0, 5, 3),
        &systemtime(3, 0, 5, 2),
        true,
    );
    assert_eq!(off.dst, None);
    // Truncated values fall back to standard time.
    let short = rule_from_windows(300, 0, -60, &[0; 4], &systemtime(3, 0, 2, 2), false);
    assert_eq!(
        short,
        PosixRule {
            std_offset: -18_000,
            dst: None
        }
    );
}

#[test]
fn windows_zone_database_entries() {
    // "Russian Standard Time" exactly as Wine stores it: bias -180, daylight bias -60, no dates.
    let mut moscow = vec![0x4c, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0xc4, 0xff, 0xff, 0xff];
    moscow.resize(44, 0);
    assert_eq!(
        rule_from_tzi(&moscow),
        Some(PosixRule {
            std_offset: 10_800,
            dst: None
        })
    );
    // "Eastern Standard Time": standard time from the first Sunday of November 02:00,
    // daylight time from the second Sunday of March 02:00.
    let mut eastern: Vec<u8> = [300i32, 0, -60]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    eastern.extend(systemtime(11, 0, 1, 2));
    eastern.extend(systemtime(3, 0, 2, 2));
    let posix = LocalZone::from_posix_tz("EST5EDT,M3.2.0,M11.1.0").unwrap();
    assert_eq!(rule_from_tzi(&eastern), posix.rule);
    assert_eq!(rule_from_tzi(&eastern[..43]), None);
}

#[cfg(unix)]
#[test]
fn real_zone_files_when_present() {
    let read = |name: &str| std::fs::read(format!("/usr/share/zoneinfo/{name}")).ok();
    if let Some(data) = read("Europe/Berlin") {
        let zone = LocalZone::from_tzif(&data).expect("Europe/Berlin parses");
        assert_eq!(zone.utc_offset_at(utc(2026, 1, 15, 12, 0, 0)), 3600);
        assert_eq!(zone.utc_offset_at(utc(2026, 7, 1, 12, 0, 0)), 7200);
        assert_eq!(zone.utc_offset_at(utc(2040, 7, 1, 12, 0, 0)), 7200);
    }
    if let Some(data) = read("Europe/Moscow") {
        let zone = LocalZone::from_tzif(&data).expect("Europe/Moscow parses");
        assert_eq!(zone.utc_offset_at(utc(2026, 12, 13, 12, 0, 0)), 10_800);
        assert_eq!(zone.utc_offset_at(utc(2012, 7, 1, 12, 0, 0)), 14_400);
    }
}
