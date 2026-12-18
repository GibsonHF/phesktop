use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use phencord_common::{PhencordConfig, PhencordPaths};
use serde_json::{Map, Value};

const NOT_PORTABLE: &[&str] = &[
    "YoutubeAdblock",
    "BetterYouTubeEmbeds",
    "DisableDeepLinks",
    "ConsoleJanitor",
    "PermissionFreeWill",
    "SpotifyCrack",
    "CrashHandler",
    "FixDiscordCss",
];

const DESKTOP_SHELL: &[&str] = &[
    "SupportHelper",
    "WebContextMenus",
    "WebKeybinds",
    "WebScreenShareFixes",
    "ConcatenatedComponentExtractor",
    "VesktopPatches",
    "Settings",
];

const DROPPED_BY_USER: &[&str] = &["SpotifyControls", "VcNarrator", "NoF1", "NoMiddleClickPaste"];

const RENAMED: &[(&str, &str)] = &[
    ("BlurNSFW", "blurNsfw"),
    ("DirectFileDownload", "directFileDownload.desktop"),
    ("F8Break", "f8break"),
    ("FavoriteEmojiFirst", "favEmojiFirst"),
    ("FixSpotifyEmbeds", "fixSpotifyEmbeds.desktop"),
    ("NoTrack", "_core/noTrack"),
    ("PinDMs", "pinDms"),
    ("SecretRingToneEnabler", "secretRingTone"),
    ("ShikiCodeblocks", "shikiCodeblocks.desktop"),
    ("USRBG", "usrbg"),
    ("VoiceChatDoubleClick", "vcDoubleClick"),
    ("XSOverlay", "xsOverlay"),
];

const SELECT_SETTINGS: &[(&str, &str)] = &[
    ("anonymiseFileNames", "method"),
    ("betterFolders", "showFolderIcon"),
    ("customRPC", "type"),
    ("customRPC", "timestampMode"),
    ("dearrow", "replaceElements"),
    ("ignoreActivities", "listMode"),
    ("newGuildSettings", "messages"),
    ("noReplyMention", "shouldPingListed"),
    ("overrideForumDefaults", "defaultLayout"),
    ("overrideForumDefaults", "defaultSortOrder"),
    ("permissionsViewer", "permissionsSortOrder"),
    ("quickReply", "shouldMention"),
    ("serverListIndicators", "mode"),
    ("showConnections", "iconSpacing"),
    ("showHiddenChannels", "channelFilter"),
    ("showHiddenChannels", "showMode"),
    ("typingIndicator", "indicatorMode"),
    ("usrbg", "nitroFirst"),
    ("viewIcons", "imgSize"),
];

const FAKE_NITRO_KEYS: &[(&str, &str)] = &[
    ("enableEmojiBypass", "enable_emoji_bypass"),
    ("emojiSize", "emoji_size"),
    ("transformEmojis", "transform_emojis"),
    ("enableStickerBypass", "enable_sticker_bypass"),
    ("stickerSize", "sticker_size"),
    ("transformStickers", "transform_stickers"),
    ("transformCompoundSentence", "transform_compound_sentence"),
    ("enableStreamQualityBypass", "enable_stream_quality_bypass"),
    ("useHyperLinks", "use_hyperlinks"),
    ("hyperLinkText", "hyperlink_text"),
    ("disableEmbedPermissionCheck", "disable_embed_permission_check"),
];

const LEGACY_PLUGIN_KEYS: &[(&str, &str)] = &[
    ("_core/noTrack", "no-telemetry"),
    ("messageLogger", "message-logger"),
    ("silentTyping", "silent-typing"),
];

#[derive(Debug, PartialEq)]
enum Target {
    Plugin(String),
    FakeNitro,
    Skip(&'static str),
}

fn classify(name: &str) -> Target {
    if name == "FakeNitro" {
        return Target::FakeNitro;
    }
    if name.ends_with("API") {
        return Target::Skip("Vencord internal API plugin, nothing to configure");
    }
    if DESKTOP_SHELL.contains(&name) {
        return Target::Skip("Vesktop/Vencord shell feature, not applicable to Phoenix");
    }
    if NOT_PORTABLE.contains(&name) {
        return Target::Skip("web-only behaviour with no Phoenix equivalent");
    }
    if name == "VoiceDownload" {
        return Target::Skip("built into Phoenix");
    }
    if DROPPED_BY_USER.contains(&name) {
        return Target::Skip("deliberately not ported");
    }
    if name.contains(' ') {
        return Target::Skip("no Phencord equivalent");
    }
    if let Some((_, id)) = RENAMED.iter().find(|(vencord, _)| *vencord == name) {
        return Target::Plugin((*id).to_owned());
    }
    let mut chars = name.chars();
    let first = chars.next().map(|c| c.to_ascii_lowercase()).unwrap_or_default();
    Target::Plugin(format!("{first}{}", chars.as_str()))
}

fn is_select_setting(plugin_id: &str, key: &str) -> bool {
    SELECT_SETTINGS
        .iter()
        .any(|(id, select_key)| *id == plugin_id && *select_key == key)
}

fn convert_setting(plugin_id: &str, key: &str, value: &Value) -> Value {
    if !is_select_setting(plugin_id, key) {
        return value.clone();
    }
    match value {
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 => Value::String(format!("{}", f as i64)),
            _ => Value::String(n.to_string()),
        },
        Value::Bool(b) => Value::String(b.to_string()),
        other => other.clone(),
    }
}

#[derive(Debug, PartialEq)]
pub struct ImportedPlugin {
    pub vencord_name: String,
    pub id: String,
    pub settings: BTreeMap<String, Value>,
}

#[derive(Debug, Default, PartialEq)]
pub struct ImportPlan {
    pub plugins: Vec<ImportedPlugin>,
    pub skipped: Vec<(String, &'static str)>,
    pub fake_nitro_settings: Map<String, Value>,
    pub fake_nitro_was_enabled: bool,
    pub custom_css_enabled: Option<bool>,
    pub online_themes: Vec<String>,
    pub quick_css: Option<String>,
    pub notes: Vec<String>,
}

pub fn build_plan(settings: &Value, quick_css: Option<&str>) -> ImportPlan {
    let mut plan = ImportPlan::default();
    let empty = Map::new();
    let plugins = settings
        .get("plugins")
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    for (name, entry) in plugins {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        if entry.get("enabled").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        match classify(name) {
            Target::Skip(reason) => plan.skipped.push((name.clone(), reason)),
            Target::FakeNitro => {
                plan.fake_nitro_was_enabled = true;
                for (vencord_key, fork_key) in FAKE_NITRO_KEYS {
                    if let Some(value) = entry.get(*vencord_key) {
                        plan.fake_nitro_settings
                            .insert((*fork_key).to_owned(), value.clone());
                    }
                }
            }
            Target::Plugin(id) => {
                let settings = entry
                    .iter()
                    .filter(|(key, _)| key.as_str() != "enabled")
                    .map(|(key, value)| (key.clone(), convert_setting(&id, key, value)))
                    .collect();
                plan.plugins.push(ImportedPlugin {
                    vencord_name: name.clone(),
                    id,
                    settings,
                });
            }
        }
    }

    plan.custom_css_enabled = settings.get("useQuickCss").and_then(Value::as_bool);
    plan.online_themes = settings
        .get("themeLinks")
        .and_then(Value::as_array)
        .map(|links| {
            links
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    plan.quick_css = quick_css
        .filter(|css| !css.trim().is_empty())
        .map(str::to_owned);

    let local_themes = settings
        .get("enabledThemes")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if local_themes > 0 {
        plan.notes.push(format!(
            "{local_themes} enabled local theme file(s) were not imported; copy them into the Phencord themes folder by hand"
        ));
    }
    plan
}

impl ImportPlan {
    pub fn apply(&self, config: &mut PhencordConfig) -> Result<()> {
        for plugin in &self.plugins {
            config.plugins.insert(plugin.id.clone(), true);
            for (canonical, legacy) in LEGACY_PLUGIN_KEYS {
                if *canonical == plugin.id {
                    config.plugins.remove(*legacy);
                }
            }
            for (key, value) in &plugin.settings {
                config.set_plugin_setting(&plugin.id, key, value.clone());
            }
        }

        if !self.fake_nitro_settings.is_empty() {
            let mut merged = serde_json::to_value(&config.fake_nitro)?;
            if let Some(fields) = merged.as_object_mut() {
                fields.extend(self.fake_nitro_settings.clone());
            }
            config.fake_nitro = serde_json::from_value(merged)
                .context("FakeNitro settings in the Vesktop file have unexpected types")?;
        }

        if let Some(enabled) = self.custom_css_enabled {
            config.custom_css_enabled = enabled;
        }
        for link in &self.online_themes {
            if !config.online_themes.contains(link) {
                config.online_themes.push(link.clone());
            }
        }

        enforce_legit_defaults(config);
        Ok(())
    }

    pub fn describe(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Plugins to enable ({}):", self.plugins.len());
        for plugin in &self.plugins {
            let _ = writeln!(out, "  {} -> {}", plugin.vencord_name, plugin.id);
            for (key, value) in &plugin.settings {
                let _ = writeln!(out, "      {key} = {value}");
            }
        }
        let _ = writeln!(out, "\nNot imported ({}):", self.skipped.len());
        for (name, reason) in &self.skipped {
            let _ = writeln!(out, "  {name}: {reason}");
        }
        if self.fake_nitro_was_enabled {
            let _ = writeln!(
                out,
                "\nFakeNitro was enabled in Vencord. It stays DISABLED here (the account has real Nitro); its options are copied so you can turn it on later:"
            );
            for (key, value) in &self.fake_nitro_settings {
                let _ = writeln!(out, "      fake_nitro.{key} = {value}");
            }
        }
        let _ = writeln!(out, "\nAppearance:");
        if let Some(enabled) = self.custom_css_enabled {
            let _ = writeln!(out, "  custom_css_enabled = {enabled}");
        }
        for link in &self.online_themes {
            let _ = writeln!(out, "  online theme: {link}");
        }
        match &self.quick_css {
            Some(css) => {
                let _ = writeln!(out, "  quickcss.css: {} bytes from quickCss.css", css.len());
            }
            None => {
                let _ = writeln!(out, "  quickcss.css: Vesktop quickCss.css is empty, nothing to import");
            }
        }
        for note in &self.notes {
            let _ = writeln!(out, "  note: {note}");
        }
        let _ = writeln!(
            out,
            "\nForced afterwards: access_gate_bypass = false, fake_nitro.enabled = false, updates.auto_check = false"
        );
        out
    }
}

fn enforce_legit_defaults(config: &mut PhencordConfig) {
    config.access_gate_bypass = false;
    config.fake_nitro.enabled = false;
    config.plugins.insert("fakeNitro".to_owned(), false);
    config.updates.auto_check = false;
}

pub fn default_vesktop_dir() -> Result<PathBuf> {
    if let Some(config) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(config).join("vesktop"));
    }
    let home = env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .context("HOME environment variable is not set")?;
    Ok(PathBuf::from(home).join(".config/vesktop"))
}

fn backup_path(path: &Path) -> PathBuf {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".bak-{seconds}"));
    path.with_file_name(name)
}

fn back_up_if_present(path: &Path) -> Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let backup = backup_path(path);
    fs::copy(path, &backup).with_context(|| {
        format!("failed to back up {} to {}", path.display(), backup.display())
    })?;
    Ok(Some(backup))
}

pub fn cmd_import_vesktop(
    from_arg: Option<PathBuf>,
    paths: &PhencordPaths,
    dry_run: bool,
) -> Result<()> {
    let vesktop_dir = match from_arg {
        Some(dir) => dir,
        None => default_vesktop_dir()?,
    };
    let settings_path = vesktop_dir.join("settings/settings.json");
    let raw = fs::read_to_string(&settings_path)
        .with_context(|| format!("failed to read {}", settings_path.display()))?;
    let settings: Value = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", settings_path.display()))?;
    let quick_css = fs::read_to_string(vesktop_dir.join("settings/quickCss.css")).ok();

    let plan = build_plan(&settings, quick_css.as_deref());
    let mut config = PhencordConfig::load_or_default(&paths.config_file)?;
    plan.apply(&mut config)?;

    println!("{}", plan.describe());
    if dry_run {
        println!("Dry run: {} was not touched.", paths.config_file.display());
        return Ok(());
    }

    paths.ensure_dirs()?;
    if let Some(backup) = back_up_if_present(&paths.config_file)? {
        println!("Backed up the existing config to {}", backup.display());
    }
    config.save(&paths.config_file)?;
    println!("Wrote {}", paths.config_file.display());

    if let Some(css) = &plan.quick_css {
        let quickcss_path = paths.root.join("quickcss.css");
        if let Some(backup) = back_up_if_present(&quickcss_path)? {
            println!("Backed up the existing quickcss.css to {}", backup.display());
        }
        fs::write(&quickcss_path, css)
            .with_context(|| format!("failed to write {}", quickcss_path.display()))?;
        println!("Wrote {}", quickcss_path.display());
    }
    Ok(())
}

#[cfg(test)]
#[path = "vesktop_import_tests.rs"]
mod tests;
