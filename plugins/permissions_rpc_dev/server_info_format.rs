use serde_json::Value;

pub(super) fn display_name(user: &Value) -> String {
    ["global_name", "username"]
        .iter()
        .filter_map(|key| user.get(*key)?.as_str())
        .find(|name| !name.is_empty())
        .unwrap_or("Unknown")
        .to_owned()
}

pub(super) fn avatar_url(id: u64, hash: Option<&str>) -> String {
    match hash {
        Some(hash) => format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=64"),
        None => format!(
            "https://cdn.discordapp.com/embed/avatars/{}.png",
            (id >> 22) % 6
        ),
    }
}

pub(super) fn icon_url(guild: &Value, id: u64, key: &str, size: u32) -> Option<String> {
    let hash = guild.get(key)?.as_str()?;
    let folder = if key == "banner" { "banners" } else { "icons" };
    Some(format!(
        "https://cdn.discordapp.com/{folder}/{id}/{hash}.png?size={size}"
    ))
}

pub(super) fn format_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let rest = unix_secs.rem_euclid(86_400);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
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
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3_600,
        rest % 3_600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::format_utc;

    #[test]
    fn formats_unix_seconds_as_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(1_709_210_096), "2024-02-29 12:34 UTC");
    }
}
