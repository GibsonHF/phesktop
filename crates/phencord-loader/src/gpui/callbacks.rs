//! FFI vtables and C-ABI widget callbacks (`switch`, `button`, `select`, `mouse_down`).

use std::ffi::c_void;
use std::sync::PoisonError;

use phencord_common::config::BackdropFit;
use phencord_common::PhencordPaths;
use phencord_updater::UpdateChannel;

use crate::native_input;

use super::actions::{lookup_action, Action};
use super::cache::mutate_config_and_reload;
use super::dispatch::dispatch_action;
use super::dispatch_async::spawn_update_check;
use super::os_dialogs::relaunch_discord;
use super::raw_div::{shared_string_to_str, RcFnVtbl, SharedString};
use super::state::{
    close_modal, set_notice, PluginFilter, PLUGIN_FILTER, PLUGIN_TAG_FILTER,
};
use super::symbols::SYMBOLS;

pub(super) static SWITCH_FN_VTBL: RcFnVtbl = RcFnVtbl::for_u64(switch_callback as *const c_void);
pub(super) static BUTTON_FN_VTBL: RcFnVtbl = RcFnVtbl::for_u64(button_callback as *const c_void);
pub(super) static SELECT_FN_VTBL: RcFnVtbl = RcFnVtbl::for_u64(select_callback as *const c_void);
pub(super) static BACKDROP_MD_VTBL: RcFnVtbl =
    RcFnVtbl::sized(backdrop_mouse_down as *const c_void, 0, 1);
pub(super) static RESTART_MD_VTBL: RcFnVtbl =
    RcFnVtbl::sized(restart_mouse_down as *const c_void, 0, 1);
// `size = 0` is mandatory for `Vec<Box<dyn Fn(...)>>` listeners: Discord's `Box::drop` skips
// `__rust_dealloc` when `vtable.size == 0`, preventing a cross-allocator/double-free SIGABRT on
// our pinned `box_ptr_for_action` pointers at end-of-frame.
pub(super) static ACTION_MD_VTBL: RcFnVtbl =
    RcFnVtbl::sized(action_mouse_down as *const c_void, 0, 1);

unsafe extern "C" fn switch_callback(
    self_ptr: *const u64,
    checked: u8,
    window: *mut c_void,
    app: *mut c_void,
) {
    if self_ptr.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let id = unsafe { *self_ptr };
        let on = checked != 0;
        let Some(action) = lookup_action(id) else {
            return;
        };
        native_input::blur();
        match action {
            Action::ToggleCustomCss => {
                mutate_config_and_reload(|cfg| cfg.custom_css_enabled = on);
            }
            Action::ToggleBackdrop => {
                mutate_config_and_reload(|cfg| cfg.backdrop.enabled = on);
            }
            Action::ToggleBlockAnalytics => {
                mutate_config_and_reload(|cfg| {
                    crate::plugins::core_api::set_analytics_switch(cfg, on);
                });
            }
            Action::ToggleSafeMode => {
                mutate_config_and_reload(|cfg| cfg.safe_mode = on);
            }
            Action::ToggleAutoUpdate => {
                mutate_config_and_reload(|cfg| cfg.updates.auto_check = on);
            }
            Action::ToggleNotifyOnUpdate => {
                mutate_config_and_reload(|cfg| cfg.updates.notify_on_update = on);
            }
            Action::ToggleCloudEnabled => {
                mutate_config_and_reload(|cfg| cfg.cloud.enabled = on);
            }
            Action::ToggleCloudSync => {
                mutate_config_and_reload(|cfg| cfg.cloud.sync_enabled = on);
            }
            Action::ToggleFakeNitro => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.enabled = on);
            }
            Action::ToggleFakeNitroEmoji => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.enable_emoji_bypass = on);
            }
            Action::ToggleFakeNitroTransformEmojis => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.transform_emojis = on);
            }
            Action::ToggleFakeNitroSticker => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.enable_sticker_bypass = on);
            }
            Action::ToggleFakeNitroTransformStickers => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.transform_stickers = on);
            }
            Action::ToggleFakeNitroCompound => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.transform_compound_sentence = on);
            }
            Action::ToggleFakeNitroStream => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.enable_stream_quality_bypass = on);
            }
            Action::ToggleFakeNitroThemes => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.enable_client_themes = on);
            }
            Action::ToggleFakeNitroHyperlinks => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.use_hyperlinks = on);
            }
            Action::ToggleFakeNitroDisableEmbedCheck => {
                mutate_config_and_reload(|cfg| cfg.fake_nitro.disable_embed_permission_check = on);
            }
            Action::TogglePlugin(plugin_id) => {
                mutate_config_and_reload(|cfg| {
                    cfg.plugins.insert(plugin_id.clone(), on);
                });
            }
            Action::TogglePluginSettingBool(plugin_id, key) => {
                mutate_config_and_reload(|cfg| {
                    cfg.set_plugin_setting(&plugin_id, &key, serde_json::Value::Bool(on));
                });
            }
            Action::ToggleTheme(file) => {
                mutate_config_and_reload(|cfg| {
                    cfg.active_theme = if on { Some(file.clone()) } else { None };
                });
            }
            _ => {}
        }
    });
    crate::settings::notify_app(app);
    crate::settings::refresh_window(window);
}

unsafe extern "C" fn backdrop_mouse_down(
    _self_ptr: *const c_void,
    _event: *const c_void,
    phase: u8,
    hitbox: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    if phase == 0 || hitbox.is_null() || window.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let Some(sym) = SYMBOLS.get() else {
            return;
        };
        let Some(is_hovered) = sym.hitbox_is_hovered else {
            return;
        };
        if unsafe { is_hovered(hitbox, window) } == 0 {
            return;
        }
        close_modal();
        crate::settings::notify_app(app);
        crate::settings::refresh_window(window);
    });
}

unsafe extern "C" fn restart_mouse_down(
    _self_ptr: *const c_void,
    _event: *const c_void,
    phase: u8,
    hitbox: *const c_void,
    window: *mut c_void,
    _app: *mut c_void,
) {
    if phase == 0 || hitbox.is_null() || window.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let Some(sym) = SYMBOLS.get() else {
            return;
        };
        let Some(is_hovered) = sym.hitbox_is_hovered else {
            return;
        };
        if unsafe { is_hovered(hitbox, window) } == 0 {
            return;
        }
        relaunch_discord();
    });
}

unsafe extern "C" fn action_mouse_down(
    self_ptr: *const u64,
    _event: *const c_void,
    phase: u8,
    hitbox: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    if phase == 0 || self_ptr.is_null() || hitbox.is_null() || window.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let Some(sym) = SYMBOLS.get() else {
            return;
        };
        let Some(is_hovered) = sym.hitbox_is_hovered else {
            return;
        };
        if unsafe { is_hovered(hitbox, window) } == 0 {
            return;
        }
        let id = unsafe { *self_ptr };
        let Some(action) = lookup_action(id) else {
            return;
        };
        dispatch_action(action, window, app);
    });
}

unsafe extern "C" fn select_callback(
    self_ptr: *const u64,
    value: *const SharedString,
    window: *mut c_void,
    app: *mut c_void,
) {
    if self_ptr.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let id = unsafe { *self_ptr };
        let Some(action) = lookup_action(id) else {
            return;
        };
        let Some(val) = (unsafe { shared_string_to_str(value) }) else {
            return;
        };
        native_input::blur();
        match action {
            Action::SelectPluginFilter => {
                let next = match val {
                    "working" => PluginFilter::Working,
                    "not_working" => PluginFilter::NotWorking,
                    "enabled" => PluginFilter::Enabled,
                    "disabled" => PluginFilter::Disabled,
                    _ => PluginFilter::All,
                };
                *PLUGIN_FILTER
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = next;
            }
            Action::SelectPluginTag => {
                *PLUGIN_TAG_FILTER
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = val.to_owned();
            }
            Action::SelectPluginSetting(plugin_id, key) => {
                let json_val = if let Some(spec) = crate::plugins::find_spec(&plugin_id) {
                    if let Some(def) = spec.settings.iter().find(|s| s.key == key) {
                        match def.kind {
                            crate::plugins::api::SettingKind::Number { min, max, .. } => val
                                .parse::<f64>()
                                .ok()
                                .filter(|n| n.is_finite())
                                .map(|n| serde_json::json!(n.clamp(min, max)))
                                .unwrap_or_else(|| serde_json::Value::String(val.to_owned())),
                            _ => serde_json::Value::String(val.to_owned()),
                        }
                    } else {
                        serde_json::Value::String(val.to_owned())
                    }
                } else {
                    serde_json::Value::String(val.to_owned())
                };
                mutate_config_and_reload(|cfg| {
                    cfg.set_plugin_setting(&plugin_id, &key, json_val);
                });
            }
            Action::SelectCloudSyncDirection => {
                let dir = match val {
                    "push" | "pull" | "both" => val.to_owned(),
                    _ => "both".to_owned(),
                };
                mutate_config_and_reload(|cfg| cfg.cloud.sync_direction = dir);
            }
            Action::SelectFakeNitroEmojiSize => {
                if let Ok(sz) = val.parse::<u32>() {
                    mutate_config_and_reload(|cfg| cfg.fake_nitro.emoji_size = sz);
                }
            }
            Action::SelectFakeNitroStickerSize => {
                if let Ok(sz) = val.parse::<u32>() {
                    mutate_config_and_reload(|cfg| cfg.fake_nitro.sticker_size = sz);
                }
            }
            Action::SelectWallpaperBlur => {
                if let Ok(px) = val.parse::<u16>() {
                    mutate_config_and_reload(|cfg| cfg.backdrop.blur = f32::from(px));
                }
            }
            Action::SelectWallpaperDim => {
                if let Ok(pct) = val.parse::<u16>() {
                    mutate_config_and_reload(|cfg| cfg.backdrop.dim = f32::from(pct) / 100.0);
                }
            }
            Action::SelectWallpaperOpacity => {
                if let Ok(pct) = val.parse::<u16>() {
                    mutate_config_and_reload(|cfg| {
                        cfg.backdrop.surface_opacity = f32::from(pct) / 100.0
                    });
                }
            }
            Action::SelectWallpaperFit => {
                let fit = match val {
                    "contain" => BackdropFit::Contain,
                    "stretch" => BackdropFit::Stretch,
                    _ => BackdropFit::Cover,
                };
                mutate_config_and_reload(|cfg| cfg.backdrop.fit = fit);
            }
            Action::SelectUpdateChannel => {
                let ch = UpdateChannel::parse(val);
                mutate_config_and_reload(|cfg| {
                    cfg.updates.channel = ch.as_str().to_owned();
                    cfg.updates.dismissed_version = None;
                });
                if let Ok(paths) = PhencordPaths::resolve() {
                    spawn_update_check(&paths);
                } else {
                    set_notice(format!("Release channel switched to {}.", ch.label()));
                }
            }
            _ => {}
        }
    });
    crate::settings::notify_app(app);
    crate::settings::refresh_window(window);
}

unsafe extern "C" fn button_callback(
    self_ptr: *const u64,
    _event: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    if self_ptr.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let id = unsafe { *self_ptr };
        let Some(action) = lookup_action(id) else {
            return;
        };
        dispatch_action(action, window, app);
    });
}
