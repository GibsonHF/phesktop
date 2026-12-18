//! Phencord General Settings card for `ServerInfo` with a live server picker backed by
//! Discord's `State` store (`actions::read`).

use crate::plugins::permissions_rpc_dev::{
    refresh_server_info_if_stale, server_info_picker_snapshot, ServerInfoExtra, ServerInfoSummary,
};

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::style::{BtnSize, BtnVariant};

fn format_utc_date(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm (UTC YYYY-MM-DD).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn render_selected_details(
    b: &Builder,
    mut card: RawDiv,
    s: &ServerInfoSummary,
    extra: Option<&ServerInfoExtra>,
) -> RawDiv {
    card = b.push_div(card, b.body_text(&format!("{} ({})", s.name, s.id)));

    let owner_line = match (extra.and_then(|e| e.owner_name.as_deref()), s.owner_id.as_deref()) {
        (Some(name), Some(id)) => format!("Owner: {name} ({id})"),
        (None, Some(id)) => format!("Owner ID: {id}"),
        _ => "Owner: Unknown".to_owned(),
    };
    card = b.push_div(card, b.muted_text(&owner_line));

    let counts = format!(
        "Members: {}  |  Channels: {}  |  Roles: {}  |  Boost Tier: {}",
        s.member_count, s.channel_count, s.role_count, s.boost_tier
    );
    card = b.push_div(card, b.body_text(&counts));

    let mut dates = Vec::new();
    if let Some(created) = s.created_at_ms {
        dates.push(format!("Created: {}", format_utc_date(created)));
    }
    if let Some(joined) = extra.and_then(|e| e.joined_at_ms) {
        dates.push(format!("Joined: {}", format_utc_date(joined)));
    }
    if let Some(locale) = extra.and_then(|e| e.preferred_locale.as_deref()) {
        dates.push(format!("Locale: {locale}"));
    }
    if !dates.is_empty() {
        card = b.push_div(card, b.muted_text(&dates.join("  |  ")));
    }

    if s.icon_url.is_some() || s.banner_url.is_some() {
        let mut links = b.h_row(8.0, false, true);
        if let Some(url) = &s.icon_url {
            links = b.push_button(
                links,
                b.button(
                    &format!("pc-si-icon-{}", s.id),
                    "Open Icon",
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    Action::OpenServerInfoUrl(url.clone()),
                ),
            );
        }
        if let Some(url) = &s.banner_url {
            links = b.push_button(
                links,
                b.button(
                    &format!("pc-si-banner-{}", s.id),
                    "Open Banner",
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    Action::OpenServerInfoUrl(url.clone()),
                ),
            );
        }
        card = b.push_div(card, links);
    }
    card
}

/// Renders the `Server Info` section with a clickable server picker over Discord's live store.
pub(super) fn render_server_info_section(b: &Builder, mut root: RawDiv) -> RawDiv {
    refresh_server_info_if_stale();
    let (guilds, selected_id, extras) = server_info_picker_snapshot();

    root = b.push_div(root, b.divider());
    let mut sec = b.v_stack(8.0);
    sec = b.push_div(sec, b.section_heading("Server Info"));

    let mut card = b.dark_card(8.0);
    if guilds.is_empty() {
        card = b.push_div(
            card,
            b.muted_text("No servers loaded from Discord's store yet. Click Refresh to query."),
        );
        let mut row = b.h_row(8.0, false, true);
        row = b.push_button(
            row,
            b.button(
                "pc-si-refresh",
                "Refresh",
                BtnVariant::Secondary,
                BtnSize::Sm,
                Action::RefreshServerInfo,
            ),
        );
        card = b.push_div(card, row);
        sec = b.push_div(sec, card);
        return b.push_div(root, sec);
    }

    let active_id = selected_id
        .as_deref()
        .filter(|id| guilds.iter().any(|g| g.id == *id))
        .unwrap_or(guilds[0].id.as_str());

    let mut picker = b.h_row(6.0, true, true);
    for g in guilds.iter().take(16) {
        let is_selected = g.id == active_id;
        picker = b.push_button(
            picker,
            b.button(
                &format!("pc-si-pick-{}", g.id),
                &g.name,
                if is_selected {
                    BtnVariant::Primary
                } else {
                    BtnVariant::Secondary
                },
                BtnSize::Sm,
                Action::SelectServerInfo(g.id.clone()),
            ),
        );
    }
    picker = b.push_button(
        picker,
        b.button(
            "pc-si-refresh",
            "Refresh",
            BtnVariant::Secondary,
            BtnSize::Sm,
            Action::RefreshServerInfo,
        ),
    );
    card = b.push_div(card, picker);

    if let Some(sel) = guilds.iter().find(|g| g.id == active_id) {
        card = render_selected_details(b, card, sel, extras.get(&sel.id));
    }

    sec = b.push_div(sec, card);
    b.push_div(root, sec)
}
