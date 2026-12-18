use phencord_common::local_time::LocalZone;

use super::reply_timestamp::reply_timestamp_text;

const DAY_MS: u64 = 86_400_000;
const NOON_MS: u64 = 1_750_000_000_000 - 1_750_000_000_000 % DAY_MS + 12 * 3_600_000;

fn text(reply_ms: u64, base_ms: u64, now_ms: u64) -> String {
    reply_timestamp_text(reply_ms, base_ms, now_ms, &LocalZone::fixed(0))
}

#[test]
fn same_day_replies_show_only_the_time() {
    assert_eq!(text(NOON_MS + 5 * 60_000, NOON_MS + 3_600_000, NOON_MS), "[12:05 PM]");
    assert_eq!(text(NOON_MS - 12 * 3_600_000, NOON_MS, NOON_MS), "[12:00 AM]");
}

#[test]
fn earlier_days_use_calendar_wording() {
    let now = NOON_MS + 3 * DAY_MS;
    assert_eq!(text(now - DAY_MS, now, now), "[Yesterday at 12:00 PM]");
    assert_eq!(text(NOON_MS, now, now), "[Last Sunday at 12:00 PM]");
    assert_eq!(text(NOON_MS - 30 * DAY_MS, now, now), "[05/16/2025]");
}

#[test]
fn local_zone_shifts_the_clock() {
    let zone = LocalZone::fixed(3 * 3600);
    assert_eq!(
        super::reply_timestamp::reply_timestamp_text(NOON_MS, NOON_MS, NOON_MS, &zone),
        "[3:00 PM]"
    );
}
