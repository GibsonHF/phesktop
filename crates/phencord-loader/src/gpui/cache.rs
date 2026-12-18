//! In-memory UI config & theme metadata caches, debounced persistence, and native input syncing.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::Duration;

use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_themes::css::{parse_meta_header, ThemeMeta};

use crate::native_input::{self, InputField};

use super::state::set_notice;

#[derive(Clone, Debug)]
pub(super) struct CachedLocalTheme {
    pub(super) fname: String,
    pub(super) path: PathBuf,
    pub(super) meta: ThemeMeta,
}

pub(super) static CONFIG_LOCK: Mutex<()> = Mutex::new(());
static CACHED_CONFIG: LazyLock<RwLock<Option<Arc<PhencordConfig>>>> =
    LazyLock::new(|| RwLock::new(None));
static CACHED_LOCAL_THEMES: LazyLock<RwLock<Option<Arc<Vec<CachedLocalTheme>>>>> =
    LazyLock::new(|| RwLock::new(None));
pub(super) static CONFIG_DIRTY: AtomicBool = AtomicBool::new(false);
static PLUGIN_SETTINGS_DIRTY: AtomicBool = AtomicBool::new(false);
static SAVE_DEBOUNCE_GEN: AtomicU64 = AtomicU64::new(0);
static SAVE_FLUSHER_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Invalidates cached `PhencordConfig` and local `.theme.css` metadata snapshots so the
/// next GPUI render refreshes them once from disk (called by `apply_all_user_config`).
pub fn invalidate_ui_caches() {
    *CACHED_CONFIG
        .write()
        .unwrap_or_else(PoisonError::into_inner) = None;
    *CACHED_LOCAL_THEMES
        .write()
        .unwrap_or_else(PoisonError::into_inner) = None;
}

pub(super) fn update_cached_config(cfg: &PhencordConfig) {
    *CACHED_CONFIG
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(cfg.clone()));
}

pub(super) fn cached_config(paths: &PhencordPaths) -> Arc<PhencordConfig> {
    if let Some(cfg) = CACHED_CONFIG
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        return Arc::clone(cfg);
    }
    let loaded = Arc::new(PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default());
    *CACHED_CONFIG
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&loaded));
    loaded
}

pub(super) fn cached_local_themes(paths: &PhencordPaths) -> Arc<Vec<CachedLocalTheme>> {
    if let Some(list) = CACHED_LOCAL_THEMES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        return Arc::clone(list);
    }
    let mut entries_list = Vec::new();
    if let Ok(entries) = fs::read_dir(&paths.themes_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let fname = entry.file_name().to_string_lossy().into_owned();
                if fname.ends_with(".theme.css") {
                    let raw = fs::read_to_string(&path).unwrap_or_default();
                    let meta = parse_meta_header(&raw);
                    entries_list.push(CachedLocalTheme { fname, path, meta });
                }
            }
        }
    }
    entries_list.sort_by(|a, b| a.fname.cmp(&b.fname));
    let arc = Arc::new(entries_list);
    *CACHED_LOCAL_THEMES
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&arc));
    arc
}

/// Flushes any pending debounced text-input edits to `config.json` immediately and
/// applies deferred plugin setting updates once per debounce/blur instead of every keystroke.
#[cfg_attr(test, allow(dead_code))]
pub fn flush_pending_config_save() {
    if !CONFIG_DIRTY.load(Ordering::Acquire) && !PLUGIN_SETTINGS_DIRTY.load(Ordering::Acquire) {
        return;
    }
    let Ok(paths) = PhencordPaths::resolve() else {
        return;
    };
    let (apply_plugins, latest_cfg) = {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let save_needed = CONFIG_DIRTY.swap(false, Ordering::AcqRel);
        let snapshot = CACHED_CONFIG
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if save_needed {
            if let Some(ref cfg) = snapshot {
                let prev_write = crate::mark_self_config_write(cfg);
                if let Err(e) = cfg.save(&paths.config_file) {
                    crate::restore_self_config_write(prev_write);
                    log::error!("settings ui: failed to flush debounced config: {e}");
                    CONFIG_DIRTY.store(true, Ordering::Release);
                    return;
                }
            }
        }
        let apply_plugins = PLUGIN_SETTINGS_DIRTY.swap(false, Ordering::AcqRel);
        (apply_plugins, snapshot)
    };
    if apply_plugins {
        if let Some(cfg) = latest_cfg {
            crate::plugins::apply_config(&cfg);
            crate::bootstrap::notify_effective_backdrop_to_theme_hook();
        }
    }
}

fn schedule_debounced_config_flush() {
    SAVE_DEBOUNCE_GEN.fetch_add(1, Ordering::AcqRel);
    if SAVE_FLUSHER_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("phencord-cfg-flush".to_owned())
        .spawn(|| {
            loop {
                let seen = SAVE_DEBOUNCE_GEN.load(Ordering::Acquire);
                std::thread::sleep(Duration::from_millis(350));
                if SAVE_DEBOUNCE_GEN.load(Ordering::Acquire) == seen {
                    flush_pending_config_save();
                    SAVE_FLUSHER_ACTIVE.store(false, Ordering::Release);
                    // Re-check in case a keystroke raced right before clearing `SAVE_FLUSHER_ACTIVE`.
                    if SAVE_DEBOUNCE_GEN.load(Ordering::Acquire) != seen
                        && !SAVE_FLUSHER_ACTIVE.swap(true, Ordering::AcqRel)
                    {
                        continue;
                    }
                    break;
                }
            }
        });
}

fn mutate_config_lightweight(
    immediate: bool,
    mutate: impl FnOnce(&mut PhencordConfig),
) -> Option<PhencordConfig> {
    let paths = PhencordPaths::resolve().ok()?;
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cfg = if let Some(cached) = CACHED_CONFIG
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        (**cached).clone()
    } else {
        PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default()
    };
    mutate(&mut cfg);
    update_cached_config(&cfg);
    if immediate {
        CONFIG_DIRTY.store(false, Ordering::Release);
        let prev_write = crate::mark_self_config_write(&cfg);
        if let Err(e) = cfg.save(&paths.config_file) {
            crate::restore_self_config_write(prev_write);
            log::error!("settings ui: failed to save config: {e}");
            set_notice(format!("Failed to save config: {e}"));
        }
    } else {
        CONFIG_DIRTY.store(true, Ordering::Release);
        schedule_debounced_config_flush();
    }
    Some(cfg)
}

pub(super) fn mutate_config_and_reload(mutate: impl FnOnce(&mut PhencordConfig)) {
    let Ok(paths) = PhencordPaths::resolve() else {
        return;
    };
    let saved = {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let was_dirty = CONFIG_DIRTY.swap(false, Ordering::AcqRel);
        PLUGIN_SETTINGS_DIRTY.store(false, Ordering::Release);
        let mut cfg = if was_dirty {
            CACHED_CONFIG
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(|c| (**c).clone())
                .unwrap_or_else(|| {
                    PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default()
                })
        } else {
            PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default()
        };
        mutate(&mut cfg);
        let prev_write = crate::mark_self_config_write(&cfg);
        if let Err(e) = cfg.save(&paths.config_file) {
            crate::restore_self_config_write(prev_write);
            log::error!("settings ui: failed to save config: {e}");
            set_notice(format!("Failed to save config: {e}"));
            return;
        }
        update_cached_config(&cfg);
        true
    };
    if saved {
        crate::apply_all_user_config(&paths);
    }
}

/// Persists live edits from `native_input` cleanly in memory with debounced disk writes,
/// avoiding heavy `PluginRuntime`/`backdrop`/theme-file reloads on every single keystroke.
#[cfg_attr(test, allow(dead_code))]
pub fn on_native_input_changed(field: InputField, value: &str, submitted: bool) {
    match field {
        InputField::PluginSearch => {
            // Query is kept strictly in `native_input` RAM (zero disk writes, zero reloads).
        }
        InputField::FakeNitroHyperlinkText => {
            if let Some(cfg) = mutate_config_lightweight(submitted, |cfg| {
                cfg.fake_nitro.hyperlink_text = value.to_owned();
            }) {
                crate::fakenitro::apply_config(&cfg.fake_nitro);
            }
        }
        InputField::CloudBackendUrl => {
            let _ = mutate_config_lightweight(submitted, |cfg| {
                cfg.cloud.backend_url = value.trim().to_owned();
            });
        }
        InputField::OnlineThemeUrl => {
            let lines: Vec<String> = value
                .lines()
                .map(|l| l.trim().to_owned())
                .filter(|l| !l.is_empty())
                .collect();
            let _ = mutate_config_lightweight(submitted, |cfg| cfg.online_themes = lines);
        }
        InputField::PluginSettingText => {
            if let Some((plugin_id, key)) = native_input::active_plugin_setting() {
                let json_val = if let Some(spec) = crate::plugins::find_spec(&plugin_id) {
                    if let Some(def) = spec.settings.iter().find(|s| s.key == key) {
                        match def.kind {
                            crate::plugins::api::SettingKind::Number { min, max, .. } => {
                                if let Ok(num) = value.trim().parse::<f64>() {
                                    if num.is_finite() {
                                        serde_json::json!(num.clamp(min, max))
                                    } else {
                                        return;
                                    }
                                } else {
                                    return;
                                }
                            }
                            _ => serde_json::Value::String(value.to_owned()),
                        }
                    } else {
                        serde_json::Value::String(value.to_owned())
                    }
                } else {
                    serde_json::Value::String(value.to_owned())
                };
                if let Some(cfg) = mutate_config_lightweight(submitted, |cfg| {
                    cfg.set_plugin_setting(&plugin_id, &key, json_val);
                    PLUGIN_SETTINGS_DIRTY.store(!submitted, Ordering::Release);
                }) {
                    if submitted {
                        crate::plugins::apply_config(&cfg);
                        crate::bootstrap::notify_effective_backdrop_to_theme_hook();
                    }
                }
            }
        }
    }
}
