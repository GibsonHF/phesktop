//! Synchronous action dispatch routing for Phencord Settings controls.

use std::ffi::c_void;
use std::fs;
use std::sync::PoisonError;

use phencord_common::config::{BackdropFit, CloudConfig, FakeNitroConfig};
use phencord_common::PhencordPaths;
use phencord_updater::UpdateChannel;

use crate::native_input::{self, InputField};

use super::actions::Action;
use super::cache::{cached_config, mutate_config_and_reload};
use super::dispatch_async;
use super::os_dialogs::{native_open_image_dialog, open_path_or_url, relaunch_discord};
use super::state::{
    clear_notice, close_modal, open_modal, set_notice, OpenSelect, PluginModal, ThemesSubTab,
    OPEN_SELECT, THEMES_SUBTAB,
};

pub(super) fn dispatch_action(action: Action, window: *mut c_void, app: *mut c_void) {
    let Ok(paths) = PhencordPaths::resolve() else {
        return;
    };
    if !matches!(
        action,
        Action::FocusInput(_) | Action::FocusPluginSettingText(_, _)
    ) {
        native_input::blur();
    }
    match action {
        Action::SetThemesSubTab(idx) => {
            let next = if idx == 1 {
                ThemesSubTab::Online
            } else {
                ThemesSubTab::Local
            };
            *THEMES_SUBTAB
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = next;
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::OpenFakeNitroSettings => {
            open_modal(PluginModal::FakeNitro);
        }
        Action::OpenPluginInfo(plugin_id) => {
            open_modal(PluginModal::PluginInfo(plugin_id));
        }
        Action::OpenThemeInfo(fname) => {
            open_modal(PluginModal::ThemeInfo(fname));
        }
        Action::ClosePluginModal => {
            close_modal();
        }
        Action::ToggleFavoritePlugin(plugin_id) => {
            mutate_config_and_reload(|cfg| {
                if let Some(pos) = cfg.favorite_plugins.iter().position(|id| id == &plugin_id) {
                    cfg.favorite_plugins.remove(pos);
                } else {
                    cfg.favorite_plugins.push(plugin_id.clone());
                }
            });
        }
        Action::PluginWebsite => {
            open_path_or_url("https://github.com/GibsonHF/phesktop");
        }
        Action::PluginSource => {
            open_path_or_url("https://github.com/GibsonHF/phesktop/tree/main/plugins");
        }
        Action::OpenExternalUrl(url) => {
            open_path_or_url(url);
        }
        Action::DismissNotice => {
            clear_notice();
        }
        Action::ToggleSelect(which) => {
            let target = match which {
                1 => OpenSelect::EmojiSize,
                2 => OpenSelect::StickerSize,
                3 => OpenSelect::WallpaperBlur,
                4 => OpenSelect::WallpaperDim,
                5 => OpenSelect::WallpaperOpacity,
                6 => OpenSelect::WallpaperFit,
                7 => OpenSelect::UpdateChannel,
                _ => OpenSelect::None,
            };
            let mut cur = OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *cur = if *cur == target {
                OpenSelect::None
            } else {
                target
            };
        }
        Action::FocusInput(field) => {
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
            let cfg = cached_config(&paths);
            let joined_themes;
            let initial = match field {
                InputField::PluginSearch => "",
                InputField::FakeNitroHyperlinkText => cfg.fake_nitro.hyperlink_text.as_str(),
                InputField::CloudBackendUrl => cfg.cloud.backend_url.as_str(),
                InputField::OnlineThemeUrl => {
                    joined_themes = cfg.online_themes.join("\n");
                    joined_themes.as_str()
                }
                InputField::PluginSettingText => "",
            };
            native_input::focus(field, initial);
        }
        Action::FocusPluginSettingText(plugin_id, key) => {
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
            let cfg = cached_config(&paths);
            let initial = if let Some(spec) = crate::plugins::find_spec(&plugin_id) {
                if let Some(def) = spec.settings.iter().find(|s| s.key == key) {
                    match def.kind {
                        crate::plugins::api::SettingKind::Number { default, .. } => {
                            let v = cfg.plugin_setting_f64(&plugin_id, &key, default);
                            if (v.fract()).abs() < 1e-6 {
                                format!("{}", v.round() as i64)
                            } else {
                                format!("{v}")
                            }
                        }
                        crate::plugins::api::SettingKind::String { default, .. } => {
                            cfg.plugin_setting_str(&plugin_id, &key, default).to_owned()
                        }
                        _ => cfg.plugin_setting_str(&plugin_id, &key, "").to_owned(),
                    }
                } else {
                    cfg.plugin_setting_str(&plugin_id, &key, "").to_owned()
                }
            } else {
                cfg.plugin_setting_str(&plugin_id, &key, "").to_owned()
            };
            native_input::focus_plugin_setting(&plugin_id, &key, &initial);
        }
        Action::ResetPluginSettings(plugin_id) => {
            mutate_config_and_reload(|cfg| cfg.reset_plugin_settings(&plugin_id));
            native_input::blur();
        }
        Action::SetFakeNitroEmojiSize(sz) => {
            mutate_config_and_reload(|cfg| cfg.fake_nitro.emoji_size = sz);
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::SetFakeNitroStickerSize(sz) => {
            mutate_config_and_reload(|cfg| cfg.fake_nitro.sticker_size = sz);
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::ResetFakeNitroDefaults => {
            let def = FakeNitroConfig::default();
            let def_link = def.hyperlink_text.clone();
            mutate_config_and_reload(|cfg| cfg.fake_nitro = def);
            native_input::clear_field_if_focused(InputField::FakeNitroHyperlinkText, &def_link);
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::ChooseWallpaperImage => {
            let p = paths.clone();
            std::thread::spawn(move || {
                let Some(src) = native_open_image_dialog() else {
                    return;
                };
                if let Err(e) = phencord_backdrop::picture::load_picture(&src) {
                    set_notice(format!("Unsupported or unreadable image: {e}"));
                    native_input::schedule_ui_refresh();
                    return;
                }
                let _ = fs::create_dir_all(&p.backgrounds_dir);
                let fname = src
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "wallpaper.png".to_owned());
                let dst = p.backgrounds_dir.join(&fname);
                let stored = if src == dst || fs::copy(&src, &dst).is_ok() {
                    format!("backgrounds/{fname}")
                } else {
                    src.to_string_lossy().into_owned()
                };
                mutate_config_and_reload(|cfg| {
                    cfg.backdrop.image = Some(stored);
                    cfg.backdrop.enabled = true;
                });
                set_notice(format!("Background wallpaper set to {fname}."));
                native_input::schedule_ui_refresh();
            });
        }
        Action::ClearWallpaperImage => {
            mutate_config_and_reload(|cfg| {
                cfg.backdrop.image = None;
                cfg.backdrop.enabled = false;
            });
        }
        Action::SetWallpaperBlur(px) => {
            mutate_config_and_reload(|cfg| cfg.backdrop.blur = f32::from(px));
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::SetWallpaperDim(pct) => {
            mutate_config_and_reload(|cfg| cfg.backdrop.dim = f32::from(pct) / 100.0);
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::SetWallpaperOpacity(pct) => {
            mutate_config_and_reload(|cfg| cfg.backdrop.surface_opacity = f32::from(pct) / 100.0);
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::SetWallpaperFit(idx) => {
            let fit = match idx {
                1 => BackdropFit::Contain,
                2 => BackdropFit::Stretch,
                _ => BackdropFit::Cover,
            };
            mutate_config_and_reload(|cfg| cfg.backdrop.fit = fit);
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
        }
        Action::SetUpdateChannel(idx) => {
            let ch = match idx {
                1 => UpdateChannel::Nightly,
                _ => UpdateChannel::Beta,
            };
            mutate_config_and_reload(|cfg| {
                cfg.updates.channel = ch.as_str().to_owned();
                cfg.updates.dismissed_version = None;
            });
            *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
            dispatch_async::spawn_update_check(&paths);
        }
        Action::EditQuickCss => {
            let quickcss = paths.root.join("quickcss.css");
            if !quickcss.exists() {
                let _ = fs::write(
                    &quickcss,
                    "/* Phencord QuickCSS — changes hot-reload automatically */\n:root {\n  /* --brand-500: #7c5cff; */\n}\n",
                );
            }
            open_path_or_url(&quickcss.to_string_lossy());
            set_notice("Opened quickcss.css in your default editor.");
        }
        Action::OpenSettingsDir => {
            open_path_or_url(&paths.root.to_string_lossy());
        }
        Action::OpenPluginsDir => {
            open_path_or_url(&paths.plugins_dir.to_string_lossy());
        }
        Action::OpenThemesDir => {
            open_path_or_url(&paths.themes_dir.to_string_lossy());
        }
        Action::OpenBackgroundsDir => {
            open_path_or_url(&paths.backgrounds_dir.to_string_lossy());
        }
        Action::OpenLogFile => {
            open_path_or_url(&paths.log_file.to_string_lossy());
        }
        Action::RelaunchDiscord => {
            relaunch_discord();
        }
        Action::ReloadAll => {
            crate::apply_all_user_config(&paths);
            set_notice("Reloaded config, themes, wallpaper, and plugins.");
        }
        Action::SpotifyPrev => {
            crate::spotify::send_command(crate::spotify::SpotifyCommand::Previous);
        }
        Action::SpotifyPlayPause => {
            crate::spotify::send_command(crate::spotify::SpotifyCommand::PlayPause);
        }
        Action::SpotifyNext => {
            crate::spotify::send_command(crate::spotify::SpotifyCommand::Next);
        }
        Action::ToggleGameActivity => {
            let st = crate::plugins::permissions_rpc_dev::toggle_game_activity();
            set_notice(if st.show_current_game {
                "Game activity sharing enabled."
            } else {
                "Game activity hidden from outbound presence."
            });
        }
        Action::ToggleSpotifyActivity => {
            let st = crate::plugins::permissions_rpc_dev::toggle_spotify_activity();
            set_notice(if st.show_spotify_activity {
                "Spotify activity sharing enabled."
            } else {
                "Spotify activity hidden from outbound presence."
            });
        }
        Action::SelectServerInfo(guild_id) => {
            crate::plugins::permissions_rpc_dev::select_server_info_guild(&guild_id);
        }
        Action::RefreshServerInfo => {
            crate::plugins::permissions_rpc_dev::refresh_server_info_from_store();
        }
        Action::OpenServerInfoUrl(url) => {
            if !crate::actions::open_url(&url) && crate::actions::validate_open_url(&url) {
                open_path_or_url(&url);
            }
        }
        Action::TestNotification => {
            phencord_backdrop::toast::show_update_toast(
                "Phencord Notification Test",
                "Bottom-right update notifications are active and working!",
            );
            set_notice("Displayed test toast notification in bottom-right corner.");
        }
        Action::CopyDebugInfo => {
            let report = crate::plugins::core_api::support_debug_report(&cached_config(&paths));
            set_notice(if native_input::copy_text(&report) {
                "Copied Phencord debug info to the clipboard."
            } else {
                "Copying is not available on this platform."
            });
        }
        Action::CheckUpdates => dispatch_async::spawn_update_check(&paths),
        Action::InstallUpdate => dispatch_async::spawn_install_update(&paths),
        Action::SyncOnlineThemes => dispatch_async::spawn_sync_online_themes(&paths),
        Action::CloudReauthorise => dispatch_async::cloud_reauthorise(&paths),
        Action::CloudUpload => dispatch_async::spawn_cloud_upload(&paths),
        Action::CloudDownload => dispatch_async::spawn_cloud_download(&paths),
        Action::CloudReset => {
            mutate_config_and_reload(|cfg| cfg.cloud = CloudConfig::default());
            set_notice("Cleared local Cloud integration configuration.");
        }
        Action::ExportSettings => dispatch_async::spawn_export_settings(&paths),
        Action::ImportSettings => dispatch_async::spawn_import_settings(&paths),
        _ => {}
    }
    crate::settings::notify_app(app);
    crate::settings::refresh_window(window);
}
