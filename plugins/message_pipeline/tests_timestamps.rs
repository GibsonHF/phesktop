//! Unit tests for `sendTimestamps`.

use phencord_common::local_time::LocalZone;
use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use super::super::helpers::days_from_civil;
use super::*;

const DAY: i64 = 86_400;

/// 2026-05-01 10:00 UTC, which is 13:00 in Moscow (UTC+3).
fn now() -> i64 {
    days_from_civil(2026, 5, 1) * DAY + 10 * 3600
}

/// UTC instant of `h:m` Moscow time on 2026-05-01 (+ `days`).
fn msk(days: i64, h: i64, m: i64) -> i64 {
    (days_from_civil(2026, 5, 1) + days) * DAY + (h - 3) * 3600 + m * 60
}

fn rewrite(text: &str) -> Option<String> {
    rewrite_timestamps_at(text, now(), Some(&LocalZone::fixed(3 * 3600)))
}

#[test]
fn backticked_times_become_local_timestamps() {
    assert_eq!(
        rewrite("Meet at `14:30`, ok?").as_deref(),
        Some(format!("Meet at <t:{}:t>, ok?", msk(0, 14, 30)).as_str())
    );
    // It is 13:00 in Moscow: a time that has already passed today means tomorrow, like Vencord.
    let cases = [
        ("`13:00`", msk(0, 13, 0)),
        ("`12:59`", msk(1, 12, 59)),
        ("`9:05`", msk(1, 9, 5)),
        ("`0:00`", msk(1, 0, 0)),
        ("`23:59`", msk(0, 23, 59)),
        ("`24:00`", msk(1, 0, 0)),
        ("`12:00 AM`", msk(1, 0, 0)),
        ("`12:30pm`", msk(1, 12, 30)),
        ("`1:30pm`", msk(0, 13, 30)),
        ("`0:13PM`", msk(1, 12, 13)),
        ("`3:51 am`", msk(1, 3, 51)),
        ("`11:15 Pm`", msk(0, 23, 15)),
    ];
    for (input, unix) in cases {
        assert_eq!(rewrite(input), Some(format!("<t:{unix}:t>")), "{input}");
    }
}

#[test]
fn plain_times_scores_dates_and_offsets_stay_as_typed() {
    for text in [
        "Meet at 12:30",
        "The score was 2:1 and 3:21",
        "John 3:16, video 1:15:30",
        "Deadline 2026-05-01 14:30",
        "-5m +2h -10d +1d3h",
        "||12:30|| **12:30** (12:30)",
        "https://x.test:8080/a <t:123:f>",
    ] {
        assert_eq!(rewrite(text), None, "{text:?}");
    }
    for code in [
        "```12:30```",
        "``12:30``",
        "`12:60`",
        "`25:00`",
        "`24:30`",
        "`13:00 PM`",
        "`12:30 xm`",
        "`1230`",
        "`12:3`",
        "`123:00`",
        "`12:30  PM`",
        "` 12:30`",
    ] {
        assert_eq!(rewrite(code), None, "{code:?}");
    }
}

#[test]
fn local_date_and_missing_zone() {
    // 23:30 UTC on April 30 is already May 1 in Moscow.
    let late = days_from_civil(2026, 4, 30) * DAY + 23 * 3600 + 30 * 60;
    let zone = LocalZone::fixed(3 * 3600);
    assert_eq!(
        rewrite_timestamps_at("`8:00`", late, Some(&zone)),
        Some(format!("<t:{}:t>", msk(0, 8, 0)))
    );
    // A daylight saving zone uses the offset of that day.
    let berlin = LocalZone::from_posix_tz("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
    let summer = days_from_civil(2026, 7, 1) * DAY + 8 * 3600;
    assert_eq!(
        rewrite_timestamps_at("`12:00`", summer, Some(&berlin)),
        Some(format!(
            "<t:{}:t>",
            days_from_civil(2026, 7, 1) * DAY + 10 * 3600
        ))
    );
    // A passed time moves to the next day with that day's offset: summer time ends on
    // 2026-10-25, so 09:00 there is 08:00 UTC, asked at 20:00 summer time the day before.
    let evening = days_from_civil(2026, 10, 24) * DAY + 18 * 3600;
    assert_eq!(
        rewrite_timestamps_at("`9:00`", evening, Some(&berlin)),
        Some(format!(
            "<t:{}:t>",
            days_from_civil(2026, 10, 25) * DAY + 8 * 3600
        ))
    );
    // Without a known zone local times are not guessed.
    assert_eq!(rewrite_timestamps_at("`12:30`", now(), None), None);
    assert_eq!(rewrite_timestamps_at("/ts 12:30", now(), None), None);
    assert_eq!(
        rewrite_timestamps_at("/ts +2h", now(), None),
        Some(format!("<t:{}:R>", now() + 7200))
    );
}

#[test]
fn slash_ts_command_uses_local_time_unless_z_is_given() {
    assert_eq!(
        rewrite("/ts 14:30").as_deref(),
        Some(format!("<t:{}:t>", msk(0, 14, 30)).as_str())
    );
    assert_eq!(
        rewrite("/ts 2026-05-02 14:30").as_deref(),
        Some(format!("<t:{}:f>", msk(1, 14, 30)).as_str())
    );
    assert_eq!(
        rewrite("/ts 2026-05-02 14:30Z:R").as_deref(),
        Some(
            format!(
                "<t:{}:R>",
                days_from_civil(2026, 5, 2) * DAY + 14 * 3600 + 1800
            )
            .as_str()
        )
    );
    assert_eq!(
        rewrite("see /ts +2h:t and /ts now").as_deref(),
        Some(format!("see <t:{}:t> and <t:{}:f>", now() + 7200, now()).as_str())
    );
    assert_eq!(
        rewrite("/ts 1700000000:R").as_deref(),
        Some("<t:1700000000:R>")
    );
}

#[test]
fn plugin_hooks_respect_the_setting() {
    // The zone is process state that lifecycle tests also enable and disable.
    let _env = crate::plugins::tests_lifecycle::TestEnvGuard::acquire();
    let plugin = SendTimestampsPlugin;
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "sendTimestamps",
        "replaceMessageContents",
        Value::Bool(false),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_enable(&ctx);
    let mut msg = json!({ "content": "See you at `14:30`" });
    assert!(!plugin.on_outgoing_message(&mut msg, &ctx));
    assert_eq!(msg["content"], "See you at `14:30`");

    cfg.set_plugin_setting(
        "sendTimestamps",
        "replaceMessageContents",
        Value::Bool(true),
    );
    let ctx_on = PluginContext::new(plugin.spec(), &cfg);
    if current_zone().is_none() {
        return; // This machine has no readable zone; covered by local_date_and_missing_zone.
    }
    assert!(plugin.on_outgoing_message(&mut msg, &ctx_on));
    let out = msg["content"].as_str().unwrap();
    assert!(
        out.starts_with("See you at <t:") && out.ends_with(":t>"),
        "{out}"
    );
    let mut plain = String::from("score 2:1 at 12:30");
    assert!(!plugin.on_edit_message(&mut plain, &ctx_on));
    let mut edit = String::from("`9:00`");
    assert!(plugin.on_edit_message(&mut edit, &ctx_on));
    plugin.on_disable(&ctx_on);
    assert!(current_zone().is_none());
}
