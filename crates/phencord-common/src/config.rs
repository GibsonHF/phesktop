use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

static CONFIG_SAVE_LOCK: Mutex<()> = Mutex::new(());
static CONFIG_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackdropFit {
    #[default]
    Cover,
    Contain,
    Stretch,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackdropConfig {
    pub enabled: bool,
    /// Path relative to Phencord home (e.g. "backgrounds/wallpaper.jpg") or absolute path.
    pub image: Option<String>,
    /// Dim overlay alpha in 0.0..=1.0 (higher = darker tint over image for readability).
    pub dim: f32,
    /// UI surface opacity override in 0.0..=1.0 when backdrop is active.
    pub surface_opacity: f32,
    /// Blur radius in pixels (0 = sharp).
    pub blur: f32,
    pub fit: BackdropFit,
}

impl Default for BackdropConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            image: None,
            dim: 0.35,
            surface_opacity: 0.72,
            blur: 0.0,
            fit: BackdropFit::Cover,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelConfig {
    pub enabled: bool,
    pub port: u16,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 37912,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// Automatically check for Phencord updates and Phoenix compatibility in background.
    pub auto_check: bool,
    /// Show a bottom-right toast notification when an update is available.
    pub notify_on_update: bool,
    /// GitHub repository slug (`owner/repo`) used for Releases checks.
    pub github_repo: String,
    /// Release channel (`beta` or `nightly`).
    pub channel: String,
    /// Dismissed version tag so toast stays hidden until a newer release ships.
    pub dismissed_version: Option<String>,
    /// SHA-256 of the last Discord Phoenix binary Phencord booted on (detects Discord updates).
    pub last_phoenix_sha: Option<String>,
    /// Dismissed Discord Phoenix binary SHA-256 so post-update notices stay hidden until a patch ships.
    pub dismissed_phoenix_sha: Option<String>,
    /// Dismissed upstream Discord Phoenix version so pre-update notices stay hidden until the next Discord build.
    pub dismissed_phoenix_version: Option<String>,
}

impl UpdateConfig {
    /// Normalizes the configured release channel to `"beta"` or `"nightly"` (migrates legacy `"stable"` to `"beta"`).
    pub fn normalized_channel(&self) -> &'static str {
        match self.channel.trim().to_ascii_lowercase().as_str() {
            "nightly" | "canary" | "dev" => "nightly",
            _ => "beta",
        }
    }
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            auto_check: false,
            notify_on_update: true,
            github_repo: "GibsonHF/phesktop".to_owned(),
            channel: "beta".to_owned(),
            dismissed_version: None,
            last_phoenix_sha: None,
            dismissed_phoenix_sha: None,
            dismissed_phoenix_version: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudConfig {
    /// Enable self-hosted cloud integrations.
    pub enabled: bool,
    /// Optional self-hosted JSON settings sync endpoint (HTTP GET/PUT).
    pub backend_url: String,
    /// Automatically sync settings with the configured backend.
    pub sync_enabled: bool,
    /// Sync direction (`both`, `push`, `pull`).
    pub sync_direction: String,
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            backend_url: String::new(),
            sync_enabled: false,
            sync_direction: "both".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FakeNitroConfig {
    /// Master switch for the built-in FakeNitro plugin.
    pub enabled: bool,
    /// Allows sending fake emojis (also bypasses missing permission to use custom emojis).
    pub enable_emoji_bypass: bool,
    /// Size of the emojis when sending (16..=1024).
    pub emoji_size: u32,
    /// Whether to transform incoming fake emoji links back into real emojis.
    pub transform_emojis: bool,
    /// Allows sending fake stickers (also bypasses missing permission to use stickers).
    pub enable_sticker_bypass: bool,
    /// Size of the stickers when sending (16..=1024).
    pub sticker_size: u32,
    /// Whether to transform incoming fake sticker links back into real stickers.
    pub transform_stickers: bool,
    /// Whether to transform fake stickers and emojis inside compound sentences.
    pub transform_compound_sentence: bool,
    /// Allow streaming in nitro quality (1080p / 1440p / Source / 60 FPS).
    pub enable_stream_quality_bypass: bool,
    /// Whether to use hyperlinks when sending fake emojis and stickers.
    pub use_hyperlinks: bool,
    /// What text the hyperlink should use (`{{NAME}}` is replaced with emoji/sticker name).
    pub hyperlink_text: String,
    /// Whether to disable the EMBED_LINKS permission check when sending fake emojis/stickers.
    pub disable_embed_permission_check: bool,
    /// Unlock Nitro Client Themes, Custom Themes, and Custom App Icons locally.
    pub enable_client_themes: bool,
}

impl Default for FakeNitroConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            enable_emoji_bypass: true,
            emoji_size: 48,
            transform_emojis: true,
            enable_sticker_bypass: true,
            sticker_size: 160,
            transform_stickers: true,
            transform_compound_sentence: false,
            enable_stream_quality_bypass: true,
            use_hyperlinks: true,
            hyperlink_text: "{{NAME}}".to_owned(),
            disable_embed_permission_check: false,
            enable_client_themes: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhencordConfig {
    /// Apply custom QuickCSS (`quickcss.css`) on top of themes.
    pub custom_css_enabled: bool,
    /// Active theme filename inside `themes/` (e.g. "phencord-glass.theme.css").
    pub active_theme: Option<String>,
    /// Direct URLs to online `.theme.css` files.
    pub online_themes: Vec<String>,
    pub backdrop: BackdropConfig,
    /// Built-in native FakeNitro plugin configuration.
    pub fake_nitro: FakeNitroConfig,
    /// Plugin ID -> enabled state.
    pub plugins: BTreeMap<String, bool>,
    /// Per-plugin setting values (`plugin_id` -> `setting_key` -> JSON value).
    #[serde(default)]
    pub plugin_settings: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    /// Plugin IDs pinned to the top of the Plugins list (Vencord Favorite star).
    #[serde(default)]
    pub favorite_plugins: Vec<String>,
    pub panel: PanelConfig,
    pub updates: UpdateConfig,
    pub cloud: CloudConfig,
    pub safe_mode: bool,
    pub access_gate_bypass: bool,
    pub debug_ui_ids: bool,
}

impl Default for PhencordConfig {
    fn default() -> Self {
        let mut plugins = BTreeMap::new();
        plugins.insert("no-telemetry".to_owned(), true);
        plugins.insert("silent-typing".to_owned(), false);
        plugins.insert("message-logger".to_owned(), false);
        Self {
            custom_css_enabled: true,
            active_theme: None,
            online_themes: Vec::new(),
            backdrop: BackdropConfig::default(),
            fake_nitro: FakeNitroConfig::default(),
            plugins,
            plugin_settings: BTreeMap::new(),
            favorite_plugins: Vec::new(),
            panel: PanelConfig::default(),
            updates: UpdateConfig::default(),
            cloud: CloudConfig::default(),
            safe_mode: false,
            access_gate_bypass: false,
            debug_ui_ids: false,
        }
    }
}

impl PhencordConfig {
    /// Sanitizes non-finite float values to defaults and clamps numeric settings to safe ranges.
    pub fn sanitize(&mut self) {
        let def_backdrop = BackdropConfig::default();
        self.backdrop.dim = if self.backdrop.dim.is_finite() {
            self.backdrop.dim.clamp(0.0, 1.0)
        } else {
            def_backdrop.dim
        };
        self.backdrop.surface_opacity = if self.backdrop.surface_opacity.is_finite() {
            self.backdrop.surface_opacity.clamp(0.1, 1.0)
        } else {
            def_backdrop.surface_opacity
        };
        self.backdrop.blur = if self.backdrop.blur.is_finite() {
            self.backdrop.blur.clamp(0.0, 64.0)
        } else {
            def_backdrop.blur
        };
        self.fake_nitro.emoji_size = self.fake_nitro.emoji_size.clamp(16, 1024);
        self.fake_nitro.sticker_size = self.fake_nitro.sticker_size.clamp(16, 1024);
        self.updates.channel = self.updates.normalized_channel().to_owned();
        let repo = self.updates.github_repo.trim();
        if repo.is_empty() || repo.eq_ignore_ascii_case("phencord/phencord") {
            self.updates.github_repo = UpdateConfig::default().github_repo;
        } else if repo.len() != self.updates.github_repo.len() {
            self.updates.github_repo = repo.to_owned();
        }
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        let mut parsed: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse config {}", path.display()))?;
        parsed.sanitize();
        Ok(parsed)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let _guard = CONFIG_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let parent_dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(parent) = parent_dir {
            fs::create_dir_all(parent)?;
        }

        let mut payload = serde_json::to_string_pretty(self)?;
        payload.push('\n');

        let pid = std::process::id();
        let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!("config.{pid}.{seq}.tmp");
        let tmp = match parent_dir {
            Some(parent) => parent.join(&tmp_name),
            None => PathBuf::from(&tmp_name),
        };

        let write_res = (|| -> Result<()> {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = opts
                .open(&tmp)
                .with_context(|| format!("failed to create temp config {}", tmp.display()))?;
            file.write_all(payload.as_bytes())
                .with_context(|| format!("failed to write temp config {}", tmp.display()))?;
            file.sync_all()
                .with_context(|| format!("failed to sync temp config {}", tmp.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).with_context(
                    || format!("failed to set permissions on temp config {}", tmp.display()),
                )?;
            }
            Ok(())
        })();

        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }

        #[cfg(unix)]
        {
            if let Err(err) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(err)
                    .with_context(|| format!("failed to replace config {}", path.display()));
            }
        }

        #[cfg(windows)]
        {
            if path.exists() {
                let bak_name = format!("config.{pid}.{seq}.bak");
                let backup = match parent_dir {
                    Some(parent) => parent.join(&bak_name),
                    None => PathBuf::from(&bak_name),
                };
                if let Err(err) = fs::rename(path, &backup) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err).with_context(|| {
                        format!("failed to back up existing config {}", path.display())
                    });
                }
                if let Err(err) = fs::rename(&tmp, path) {
                    let _ = fs::rename(&backup, path);
                    let _ = fs::remove_file(&tmp);
                    return Err(err)
                        .with_context(|| format!("failed to replace config {}", path.display()));
                }
                let _ = fs::remove_file(&backup);
            } else if let Err(err) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(err)
                    .with_context(|| format!("failed to replace config {}", path.display()));
            }
        }

        Ok(())
    }

    pub fn plugin_setting_bool(&self, plugin_id: &str, key: &str, default: bool) -> bool {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    pub fn plugin_setting_str<'a>(
        &'a self,
        plugin_id: &str,
        key: &str,
        default: &'a str,
    ) -> &'a str {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or(default)
    }

    pub fn plugin_setting_f64(&self, plugin_id: &str, key: &str, default: f64) -> f64 {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_f64())
            .unwrap_or(default)
    }

    pub fn set_plugin_setting(&mut self, plugin_id: &str, key: &str, value: serde_json::Value) {
        self.plugin_settings
            .entry(plugin_id.to_owned())
            .or_default()
            .insert(key.to_owned(), value);
    }

    pub fn reset_plugin_settings(&mut self, plugin_id: &str) {
        self.plugin_settings.remove(plugin_id);
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
