//! Background network and file-dialog action handlers (updater, online themes, cloud, backup).

use std::fs;

use phencord_common::PhencordPaths;
use phencord_updater::{
    github_updates_enabled, set_banner, UpdateChannel, UpdateKind, CURRENT_VERSION,
    LOCAL_BUILD_NOTICE,
};

use crate::{native_input, self_update};

use super::cache::cached_config;
use super::net_backup::{
    apply_settings_json, build_settings_bundle, hardened_http_agent, read_response_capped,
    sanitize_online_theme_filename, validate_public_https_url, MAX_HTTP_BODY_BYTES,
};
use super::os_dialogs::{native_open_json_dialog, native_save_json_dialog};
use super::state::set_notice;

pub(super) fn spawn_update_check(paths: &PhencordPaths) {
    let cfg = cached_config(paths);
    let upd_cfg = cfg.updates.clone();
    let channel = UpdateChannel::parse(&upd_cfg.channel);
    let paths_owned = paths.clone();
    set_notice(format!(
        "Checking GitHub {} releases and Discord Phoenix compatibility...",
        channel.label()
    ));
    std::thread::spawn(move || {
        let banner = self_update::run_full_update_check(&paths_owned, &upd_cfg);
        let msg = if banner.phoenix.status.should_notify() {
            banner
                .phoenix
                .settings_summary(banner.latest_version.as_deref())
        } else {
            banner
                .message
                .clone()
                .or_else(|| banner.last_error.clone())
                .unwrap_or_else(|| format!("Up to Date! (v{CURRENT_VERSION} · {})", channel.label()))
        };
        let show_prompt =
            banner.kind != UpdateKind::UpToDate || banner.phoenix.status.should_notify();
        let banner_for_prompt = banner.clone();
        self_update::clear_update_status();
        set_banner(banner);
        set_notice(msg);
        if show_prompt {
            self_update::present_banner_prompt(paths_owned, &banner_for_prompt, channel, true);
        }
        native_input::schedule_ui_refresh();
    });
}

pub(super) fn spawn_install_update(paths: &PhencordPaths) {
    if !github_updates_enabled(&cached_config(paths).updates.github_repo) {
        set_notice(LOCAL_BUILD_NOTICE);
        native_input::schedule_ui_refresh();
        return;
    }
    if !self_update::start_native_update(paths.clone()) {
        set_notice("An update is already in progress...");
        native_input::schedule_ui_refresh();
    }
}

pub(super) fn spawn_sync_online_themes(paths: &PhencordPaths) {
    let cfg = cached_config(paths);
    if cfg.online_themes.is_empty() {
        set_notice("Add at least one direct .theme.css URL above first.");
    } else {
        let urls = cfg.online_themes.clone();
        let p = paths.clone();
        set_notice(format!("Downloading {} online theme(s)...", urls.len()));
        std::thread::spawn(move || {
            let agent = hardened_http_agent();
            let mut ok_cnt = 0usize;
            for (idx, raw_url) in urls.iter().enumerate() {
                let url = raw_url
                    .trim()
                    .trim_start_matches("@dark")
                    .trim_start_matches("@light")
                    .trim();
                if validate_public_https_url(url).is_err() {
                    continue;
                }
                if let Ok(resp) = agent.get(url).call() {
                    if let Ok(body) = read_response_capped(resp, MAX_HTTP_BODY_BYTES) {
                        let fname = sanitize_online_theme_filename(url, idx);
                        if let Some(dst) = p.resolve_contained(&format!("themes/{fname}")) {
                            if fs::write(dst, body).is_ok() {
                                ok_cnt += 1;
                            }
                        }
                    }
                }
            }
            crate::apply_all_user_config(&p);
            set_notice(format!(
                "Synced {ok_cnt}/{} online theme(s) into Local Themes.",
                urls.len()
            ));
            native_input::schedule_ui_refresh();
        });
    }
}

pub(super) fn cloud_reauthorise(paths: &PhencordPaths) {
    let cfg = cached_config(paths);
    if !cfg.cloud.enabled {
        set_notice("Enable Cloud Integrations above before reauthorising.");
    } else if validate_public_https_url(cfg.cloud.backend_url.trim()).is_err() {
        set_notice("Enter a valid https:// Backend URL above first.");
    } else {
        set_notice("Reauthorised session with configured Cloud backend.");
    }
}

pub(super) fn spawn_cloud_upload(paths: &PhencordPaths) {
    let cfg = cached_config(paths);
    let url = cfg.cloud.backend_url.trim().to_owned();
    if validate_public_https_url(&url).is_err() {
        set_notice("Enter a valid https:// Backend URL in the field above first.");
    } else {
        let bundle = build_settings_bundle(paths);
        set_notice("Uploading settings to cloud backend...");
        std::thread::spawn(move || {
            let agent = hardened_http_agent();
            let json = serde_json::to_string_pretty(&bundle).unwrap_or_default();
            match agent
                .put(&url)
                .set("Content-Type", "application/json")
                .send_string(&json)
            {
                Ok(_) => set_notice("Settings uploaded to cloud backend."),
                Err(e) => set_notice(format!("Cloud upload failed: {e}")),
            }
            native_input::schedule_ui_refresh();
        });
    }
}

pub(super) fn spawn_cloud_download(paths: &PhencordPaths) {
    let cfg = cached_config(paths);
    let url = cfg.cloud.backend_url.trim().to_owned();
    if validate_public_https_url(&url).is_err() {
        set_notice("Enter a valid https:// Backend URL in the field above first.");
    } else {
        let p = paths.clone();
        set_notice("Downloading settings from cloud backend...");
        std::thread::spawn(move || {
            let agent = hardened_http_agent();
            match agent.get(&url).call() {
                Ok(resp) => match read_response_capped(resp, MAX_HTTP_BODY_BYTES) {
                    Ok(body) => match apply_settings_json(&p, &body) {
                        Ok(()) => set_notice("Settings downloaded and applied from cloud."),
                        Err(e) => set_notice(format!("Invalid cloud settings JSON: {e}")),
                    },
                    Err(e) => set_notice(format!("Failed to read cloud response: {e}")),
                },
                Err(e) => set_notice(format!("Cloud download failed: {e}")),
            }
            native_input::schedule_ui_refresh();
        });
    }
}

pub(super) fn spawn_export_settings(paths: &PhencordPaths) {
    let p = paths.clone();
    set_notice("Choose destination to export Phencord settings...");
    std::thread::spawn(move || {
        let bundle = build_settings_bundle(&p);
        let json = match serde_json::to_string_pretty(&bundle) {
            Ok(j) => j,
            Err(e) => {
                set_notice(format!("Export failed: {e}"));
                native_input::schedule_ui_refresh();
                return;
            }
        };
        if let Some(dst) = native_save_json_dialog("phencord-settings.json") {
            match fs::write(&dst, format!("{json}\n")) {
                Ok(()) => set_notice(format!("Settings exported to {}", dst.display())),
                Err(e) => set_notice(format!("Export write error: {e}")),
            }
        } else {
            set_notice("Settings export cancelled.");
        }
        native_input::schedule_ui_refresh();
    });
}

pub(super) fn spawn_import_settings(paths: &PhencordPaths) {
    let p = paths.clone();
    set_notice("Choose a Phencord settings JSON file to import...");
    std::thread::spawn(move || {
        let Some(src) = native_open_json_dialog() else {
            set_notice("Settings import cancelled.");
            native_input::schedule_ui_refresh();
            return;
        };
        match fs::read_to_string(&src)
            .map_err(|e| e.to_string())
            .and_then(|raw| apply_settings_json(&p, &raw))
        {
            Ok(()) => set_notice(format!("Imported settings from {}", src.display())),
            Err(e) => set_notice(format!("Import failed: {e}")),
        }
        native_input::schedule_ui_refresh();
    });
}
