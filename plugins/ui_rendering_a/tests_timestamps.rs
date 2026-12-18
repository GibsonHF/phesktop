use super::timestamps::{relative_tags, relative_text, unrounded_replacement};

const NOW_MS: i64 = 1_750_000_000_000;
const YEAR_MS: f64 = 365.25 * 86_400_000.0;

fn round(value: f64) -> f64 {
    (value + 0.5).floor()
}

#[test]
fn seven_point_six_years_floors_to_seven() {
    let target = NOW_MS - (7.6 * YEAR_MS) as i64;
    assert_eq!(relative_text(target, NOW_MS, round), "8 years ago");
    assert_eq!(relative_text(target, NOW_MS, f64::floor), "7 years ago");
}

#[test]
fn small_spans_use_moment_wording() {
    assert_eq!(relative_text(NOW_MS - 10_000, NOW_MS, f64::floor), "a few seconds ago");
    assert_eq!(relative_text(NOW_MS + 90_000, NOW_MS, f64::floor), "in a minute");
    assert_eq!(relative_text(NOW_MS - 3 * 3_600_000, NOW_MS, f64::floor), "3 hours ago");
    assert_eq!(relative_text(NOW_MS - 40 * 86_400_000, NOW_MS, f64::floor), "a month ago");
}

#[test]
fn only_rounded_up_texts_are_replaced() {
    let tag = (NOW_MS - 150 * 60_000) / 1000;
    assert_eq!(
        unrounded_replacement("3 hours ago", &[tag], NOW_MS).as_deref(),
        Some("2 hours ago")
    );
    assert_eq!(unrounded_replacement("2 hours ago", &[tag], NOW_MS), None);
    assert_eq!(unrounded_replacement("5 days ago", &[tag], NOW_MS), None);
}

#[test]
fn only_relative_tags_are_collected() {
    assert_eq!(
        relative_tags("a <t:100:R> b <t:200:F> c <t:300:R>"),
        vec![100, 300]
    );
}
