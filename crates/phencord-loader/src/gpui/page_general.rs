//! Phencord General settings tab (Quick Actions, Settings, Notifications, and optional plugin widgets).

use phencord_common::PhencordConfig;

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::style::{BtnSize, BtnVariant};

pub(super) fn render_general_page(b: &Builder, mut root: RawDiv, cfg: &PhencordConfig) -> RawDiv {
    let ic = b.sym.icons.as_ref();
    // 1. Quick Actions (exact Vencord QuickAction.css: flat borderless buttons inside bordered card, NO Donate banner)
    let mut qa_sec = b.v_stack(8.0);
    qa_sec = b.push_div(qa_sec, b.section_heading("Quick Actions"));
    let mut qa_card = b.card(8.0, 8.0, 8.0, b.pal.card_bg, b.pal.card_border);

    let mut qa_row1 = b.h_row(8.0, false, false);
    qa_row1 = b.push_div(
        qa_row1,
        b.quick_action_slot(
            "pc-qa-log",
            "Notification Log",
            ic.map(|i| i.log_doc),
            Action::OpenLogFile,
            0.333,
        ),
    );
    qa_row1 = b.push_div(
        qa_row1,
        b.quick_action_slot(
            "pc-qa-qcss",
            "Edit QuickCSS",
            ic.map(|i| i.pencil_sparkle),
            Action::EditQuickCss,
            0.333,
        ),
    );
    qa_row1 = b.push_div(
        qa_row1,
        b.quick_action_slot(
            "pc-qa-relaunch",
            "Relaunch Discord",
            ic.map(|i| i.retry),
            Action::RelaunchDiscord,
            0.333,
        ),
    );

    let mut qa_row2 = b.h_row(8.0, false, false);
    qa_row2 = b.push_div(
        qa_row2,
        b.quick_action_slot(
            "pc-qa-folder",
            "Open Settings Folder",
            ic.map(|i| i.folder),
            Action::OpenSettingsDir,
            0.333,
        ),
    );
    qa_row2 = b.push_div(
        qa_row2,
        b.quick_action_slot(
            "pc-qa-themes",
            "Open Themes Folder",
            ic.map(|i| i.folder),
            Action::OpenThemesDir,
            0.333,
        ),
    );
    qa_row2 = b.push_div(
        qa_row2,
        b.quick_action_slot(
            "pc-qa-reload",
            "Reload Assets",
            ic.map(|i| i.retry),
            Action::ReloadAll,
            0.333,
        ),
    );

    qa_card = b.push_div(qa_card, qa_row1);
    qa_card = b.push_div(qa_card, qa_row2);
    qa_sec = b.push_div(qa_sec, qa_card);
    root = b.push_div(root, qa_sec);

    root = b.push_div(root, b.divider());

    // 2. Settings (matches VencordTab 1-to-1)
    let mut settings_hdr = b.v_stack(4.0);
    settings_hdr = b.push_div(settings_hdr, b.section_heading("Settings"));
    settings_hdr = b.push_div(
        settings_hdr,
        b.body_text("Hint: You can manage plugins, themes, and custom wallpaper settings across the tabs on the left."),
    );
    root = b.push_div(root, settings_hdr);

    let analytics_blocked = crate::plugins::core_api::analytics_switch_on(cfg);
    root = b.push_div(
        root,
        b.switch_row(
            "pc-sw-customcss",
            "Enable Custom CSS",
            "Apply your configured QuickCSS",
            cfg.custom_css_enabled,
            Action::ToggleCustomCss,
        ),
    );
    root = b.push_div(
        root,
        b.switch_row(
            "pc-sw-analytics",
            "Block Discord Analytics",
            "Block Discord's analytics, metrics and crash reports (crash reports: requires restart)",
            analytics_blocked,
            Action::ToggleBlockAnalytics,
        ),
    );
    root = b.push_div(
        root,
        b.switch_row(
            "pc-sw-backdrop",
            "Enable Wallpaper Backdrop",
            "Render a custom GPU wallpaper behind Discord Phoenix with zero idle CPU usage",
            cfg.backdrop.enabled,
            Action::ToggleBackdrop,
        ),
    );
    root = b.push_div(
        root,
        b.switch_row(
            "pc-sw-safemode",
            "Safe Mode (Next Launch)",
            "Load only the access gate on the next startup without themes or plugins, then turn off again",
            cfg.safe_mode,
            Action::ToggleSafeMode,
        ),
    );

    root = b.push_div(root, b.divider());

    // 3. Notifications
    let mut notif_sec = b.v_stack(8.0);
    notif_sec = b.push_div(notif_sec, b.section_heading("Notifications"));
    notif_sec = b.push_div(
        notif_sec,
        b.muted_text("Settings for Notifications sent by Phencord. This does NOT include Discord notifications (messages, etc)"),
    );
    let mut notif_btns = b.h_row(10.0, false, true);
    notif_btns = b.push_button(
        notif_btns,
        b.button(
            "pc-notif-test",
            "Test Notification",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::TestNotification,
        ),
    );
    notif_btns = b.push_button(
        notif_btns,
        b.button(
            "pc-notif-log",
            "View Notification Log",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::OpenLogFile,
        ),
    );
    notif_sec = b.push_div(notif_sec, notif_btns);
    root = b.push_div(root, notif_sec);

    // Support: debug info for a support request, copied instead of being posted to a chat.
    root = b.push_div(root, b.divider());
    let mut support_sec = b.v_stack(8.0);
    support_sec = b.push_div(support_sec, b.section_heading("Support"));
    support_sec = b.push_div(
        support_sec,
        b.muted_text("Copies your platform, Safe Mode state, theme, enabled plugin count and hook status, with your user folder removed, to paste into a support request."),
    );
    let mut support_btns = b.h_row(10.0, false, true);
    support_btns = b.push_button(
        support_btns,
        b.button(
            "pc-support-copy",
            "Copy Debug Info",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::CopyDebugInfo,
        ),
    );
    support_sec = b.push_div(support_sec, support_btns);
    root = b.push_div(root, support_sec);

    // 4. Optional Phencord load timings card (shown only when `startupTimings` is enabled)
    if crate::plugins::is_active("startupTimings") {
        let marks = crate::plugins::permissions_rpc_dev::startup_timings_snapshot();
        root = b.push_div(root, b.divider());
        let mut st_sec = b.v_stack(8.0);
        st_sec = b.push_div(st_sec, b.section_heading("Phencord Load Timings"));
        st_sec = b.push_div(
            st_sec,
            b.muted_text(
                "Time since Discord loaded Phencord. Discord's own start-up is not included.",
            ),
        );
        let mut st_card = b.dark_card(6.0);
        for mark in marks.iter().take(16) {
            let line = format!(
                "{} — {:.2} ms (+{:.2} ms)",
                mark.label,
                mark.since_boot_us as f64 / 1000.0,
                mark.delta_us as f64 / 1000.0,
            );
            st_card = b.push_div(st_card, b.body_text(&line));
        }
        st_sec = b.push_div(st_sec, st_card);
        root = b.push_div(root, st_sec);
    }

    // 5. Optional live Member telemetry card (shown only when `memberCount` is active)
    if crate::plugins::is_active("memberCount") {
        let show_voice = cfg
            .plugin_settings
            .get("memberCount")
            .and_then(|m| m.get("voiceActivity"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let rows: Vec<String> =
            crate::plugins::ui_rendering_a::live_member_counts_snapshot(show_voice)
                .into_iter()
                .take(8)
                .map(|(gname, summary)| format!("{gname}: {summary}"))
                .collect();
        if !rows.is_empty() {
            root = b.push_div(root, b.divider());
            let mut stats_sec = b.v_stack(8.0);
            stats_sec = b.push_div(stats_sec, b.section_heading("Live Server Telemetry"));
            let mut stats_card = b.dark_card(6.0);
            for line in &rows {
                stats_card = b.push_div(stats_card, b.body_text(line));
            }
            stats_sec = b.push_div(stats_sec, stats_card);
            root = b.push_div(root, stats_sec);
        }
    }

    // 6. Optional native Spotify Controls player (shown only when `spotifyControls` is active)
    if crate::plugins::is_active("spotifyControls") {
        crate::spotify::refresh_async_if_stale();
        root = b.push_div(root, b.divider());
        let mut sp_sec = b.v_stack(8.0);
        sp_sec = b.push_div(sp_sec, b.section_heading("Spotify Controls"));
        let mut sp_card = b.dark_card(8.0);
        let status_line = match crate::plugins::permissions_rpc_dev::get_spotify_track_state() {
            Some(st) if !st.title.is_empty() => {
                let glyph = if st.is_playing { "Playing" } else { "Paused" };
                format!("{glyph}: {} — {}", st.title, st.artist)
            }
            _ => "Spotify not running or no active track.".to_owned(),
        };
        sp_card = b.push_div(sp_card, b.body_text(&status_line));
        let mut sp_btns = b.h_row(8.0, false, true);
        sp_btns = b.push_button(
            sp_btns,
            b.button(
                "pc-sp-prev",
                "Previous",
                BtnVariant::Secondary,
                BtnSize::Sm,
                Action::SpotifyPrev,
            ),
        );
        sp_btns = b.push_button(
            sp_btns,
            b.button(
                "pc-sp-pp",
                "Play / Pause",
                BtnVariant::Primary,
                BtnSize::Sm,
                Action::SpotifyPlayPause,
            ),
        );
        sp_btns = b.push_button(
            sp_btns,
            b.button(
                "pc-sp-next",
                "Next",
                BtnVariant::Secondary,
                BtnSize::Sm,
                Action::SpotifyNext,
            ),
        );
        sp_card = b.push_div(sp_card, sp_btns);
        sp_sec = b.push_div(sp_sec, sp_card);
        root = b.push_div(root, sp_sec);
    }

    // 7. Optional Game Activity quick toggles
    if crate::plugins::is_active("gameActivityToggle") {
        root = b.push_div(root, b.divider());
        let mut tb_sec = b.v_stack(8.0);
        tb_sec = b.push_div(tb_sec, b.section_heading("Phencord Toolbox"));
        let mut tb_card = b.dark_card(8.0);
        let gat = crate::plugins::permissions_rpc_dev::game_activity_state();
        let mut row = b.h_row(8.0, false, true);
        row = b.push_button(
            row,
            b.button(
                "pc-gat-game",
                if gat.show_current_game {
                    "Game Activity: ON"
                } else {
                    "Game Activity: HIDDEN"
                },
                if gat.show_current_game {
                    BtnVariant::Primary
                } else {
                    BtnVariant::Secondary
                },
                BtnSize::Sm,
                Action::ToggleGameActivity,
            ),
        );
        row = b.push_button(
            row,
            b.button(
                "pc-gat-spotify",
                if gat.show_spotify_activity {
                    "Spotify Activity: ON"
                } else {
                    "Spotify Activity: HIDDEN"
                },
                if gat.show_spotify_activity {
                    BtnVariant::Primary
                } else {
                    BtnVariant::Secondary
                },
                BtnSize::Sm,
                Action::ToggleSpotifyActivity,
            ),
        );
        tb_card = b.push_div(tb_card, row);
        tb_sec = b.push_div(tb_sec, tb_card);
        root = b.push_div(root, tb_sec);
    }

    // 8. Optional Server Info picker card
    if crate::plugins::is_active("serverInfo") {
        root = super::card_server_info::render_server_info_section(b, root);
    }

    root
}
