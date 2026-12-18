use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::shared::{BoundedVoiceCache, IS_VOICE_MESSAGE, MAX_VOICE_CACHE_ENTRIES};

// ===========================================================================
// 11. VoiceDownload (`voiceDownload`)
// ===========================================================================

const VOICE_DOWNLOAD_SPEC: PluginSpec = PluginSpec {
    id: "voiceDownload",
    name: "VoiceDownload",
    description: "Discord already has this: right-click a voice message and choose Save File.",
    authors: &["GibsonHF"],
    tags: &["Voice", "Media"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

/// Downloadable OGG/Opus voice message attachment extracted from an incoming Discord `Message`.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceDownloadEntry {
    pub url: String,
    pub filename: String,
    pub content_type: Option<String>,
    pub duration_secs: Option<f64>,
}

pub(super) fn is_voice_audio_attachment(att: &Value) -> bool {
    if let Some(ct) = att.get("content_type").and_then(|v| v.as_str()) {
        let lower = ct.to_ascii_lowercase();
        if lower.starts_with("audio/ogg")
            || lower.starts_with("audio/opus")
            || lower.contains("ogg")
            || lower.contains("opus")
        {
            return true;
        }
    }
    if let Some(name) = att.get("filename").and_then(|v| v.as_str()) {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".ogg") || lower.ends_with(".opus") || lower.ends_with(".oga") {
            return true;
        }
    }
    if let Some(url) = att
        .get("url")
        .or_else(|| att.get("proxy_url"))
        .and_then(|v| v.as_str())
    {
        let path = url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if path.ends_with(".ogg") || path.ends_with(".opus") || path.ends_with(".oga") {
            return true;
        }
    }
    att.get("waveform").and_then(Value::as_str).is_some()
        || att.get("duration_secs").and_then(Value::as_f64).is_some()
}

/// Returns `true` when `msg` carries Discord's `IS_VOICE_MESSAGE` (`1 << 13`) flag.
pub fn is_voice_message_json(msg: &Value) -> bool {
    let flags = msg.get("flags").and_then(|v| v.as_u64()).unwrap_or(0);
    (flags & IS_VOICE_MESSAGE) != 0
}

/// Extracts downloadable OGG/Opus audio URLs from a Discord voice message (`flags & (1 << 13)`).
pub fn extract_voice_download_entries(msg: &Value) -> Vec<VoiceDownloadEntry> {
    if !is_voice_message_json(msg) {
        return Vec::new();
    }
    let Some(attachments) = msg.get("attachments").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for att in attachments {
        if !is_voice_audio_attachment(att) {
            continue;
        }
        let raw_url = att
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                att.get("proxy_url")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
            });
        let Some(url) = raw_url.map(str::trim) else {
            continue;
        };
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            continue;
        }
        let filename = att
            .get("filename")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("voice-message.ogg")
            .to_owned();
        let content_type = att
            .get("content_type")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        let duration_secs = att
            .get("duration_secs")
            .and_then(|v| v.as_f64())
            .filter(|d| d.is_finite() && *d >= 0.0);

        out.push(VoiceDownloadEntry {
            url: url.to_owned(),
            filename,
            content_type,
            duration_secs,
        });
    }
    out
}

/// Convenience wrapper returning just the downloadable audio URLs for a voice message.
#[allow(dead_code)]
pub fn extract_voice_download_urls(msg: &Value) -> Vec<String> {
    extract_voice_download_entries(msg)
        .into_iter()
        .map(|entry| entry.url)
        .collect()
}

static VOICE_DOWNLOAD_CACHE: LazyLock<RwLock<BoundedVoiceCache<Vec<VoiceDownloadEntry>>>> =
    LazyLock::new(|| RwLock::new(BoundedVoiceCache::new(MAX_VOICE_CACHE_ENTRIES)));

/// Looks up cached downloadable voice attachment entries recorded for an incoming `message_id`.
#[allow(dead_code)]
pub fn cached_voice_downloads(message_id: &str) -> Vec<VoiceDownloadEntry> {
    VOICE_DOWNLOAD_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(message_id)
        .cloned()
        .unwrap_or_default()
}

pub(super) struct VoiceDownloadPlugin;

impl NativePlugin for VoiceDownloadPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VOICE_DOWNLOAD_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            VOICE_DOWNLOAD_CACHE
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ".vc-voice-download-btn {\n\
               display: inline-flex;\n\
               align-items: center;\n\
               margin-left: 8px;\n\
               cursor: pointer;\n\
             }\n"
                .to_owned(),
        )
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let entries = extract_voice_download_entries(msg);
        if entries.is_empty() {
            return false;
        }
        if let Some(id) = msg.get("id").and_then(|v| v.as_str()) {
            let mut cache = VOICE_DOWNLOAD_CACHE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            cache.insert(id.to_owned(), entries);
        }
        // Keep incoming Discord Message JSON schema untouched to avoid serde incompatibilities.
        false
    }
}
