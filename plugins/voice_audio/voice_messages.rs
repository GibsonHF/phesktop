use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::{Value, json};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::shared::{
    BoundedVoiceCache, IS_VOICE_MESSAGE, MAX_VOICE_CACHE_ENTRIES, MAX_VOICE_MESSAGE_DURATION_SECS,
    MAX_WAVEFORM_BASE64_LEN, MAX_WAVEFORM_SAMPLES,
};
use super::voice_download::{is_voice_audio_attachment, is_voice_message_json};

// ===========================================================================
// 12. VoiceMessages (`voiceMessages`)
// ===========================================================================

const VOICE_MESSAGES_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "noiseSuppression",
        label: "Noise Suppression",
        description: "Noise Suppression",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "echoCancellation",
        label: "Echo Cancellation",
        description: "Echo Cancellation",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

const VOICE_MESSAGES_SPEC: PluginSpec = PluginSpec {
    id: "voiceMessages",
    name: "VoiceMessages",
    description: "Allows you to send voice messages like on mobile. To do so, right click the upload button and click Send Voice Message",
    authors: &["GibsonHF"],
    tags: &["Voice"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: VOICE_MESSAGES_SETTINGS,
};

/// Audio capture options derived from `VoiceMessages` settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceCaptureOptions {
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub sample_rate_hz: u32,
    pub channels: u8,
}

impl Default for VoiceCaptureOptions {
    fn default() -> Self {
        Self {
            noise_suppression: true,
            echo_cancellation: true,
            sample_rate_hz: 48_000,
            channels: 1,
        }
    }
}

impl VoiceCaptureOptions {
    pub fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        Self {
            noise_suppression: ctx.bool("noiseSuppression"),
            echo_cancellation: ctx.bool("echoCancellation"),
            sample_rate_hz: 48_000,
            channels: 1,
        }
    }
}

/// Decoded waveform & duration metadata extracted from a Discord voice message.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceMessageMeta {
    pub message_id: Option<String>,
    pub duration_secs: f64,
    pub waveform_base64: String,
    pub waveform_samples: Vec<u8>,
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes audio amplitude samples (`0..=255`) into Discord's base64 voice message `waveform`
/// format, downsampling cleanly to at most 256 samples if longer.
pub fn encode_waveform(samples: &[u8]) -> String {
    if samples.is_empty() {
        return String::new();
    }
    let compact: Vec<u8> = if samples.len() <= MAX_WAVEFORM_SAMPLES {
        samples.to_vec()
    } else {
        let mut buckets = Vec::with_capacity(MAX_WAVEFORM_SAMPLES);
        for i in 0..MAX_WAVEFORM_SAMPLES {
            let start = i * samples.len() / MAX_WAVEFORM_SAMPLES;
            let end = ((i + 1) * samples.len() / MAX_WAVEFORM_SAMPLES).max(start + 1);
            let slice = &samples[start..end.min(samples.len())];
            let sum: u64 = slice.iter().map(|&b| u64::from(b)).sum();
            let avg = (sum / (slice.len() as u64).max(1)).min(255) as u8;
            buckets.push(avg);
        }
        buckets
    };

    let mut out = String::with_capacity(compact.len().div_ceil(3) * 4);
    for chunk in compact.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(B64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes a Discord base64 voice message `waveform` string back into `0..=255` byte samples.
pub fn decode_waveform(encoded: &str) -> Option<Vec<u8>> {
    if encoded.len() > MAX_WAVEFORM_BASE64_LEN {
        return None;
    }
    let cleaned: Vec<u8> = encoded
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Some(Vec::new());
    }
    if cleaned.len() % 4 == 1 {
        return None;
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4).saturating_mul(3));
    let mut i = 0usize;
    while i < cleaned.len() {
        let rem = cleaned.len() - i;
        let c0 = cleaned[i];
        let c1 = cleaned[i + 1];
        let v0 = b64_val(c0)?;
        let v1 = b64_val(c1)?;

        if rem == 2 {
            out.push((v0 << 2) | (v1 >> 4));
            break;
        }
        let c2 = cleaned[i + 2];
        if rem == 3 {
            if c2 == b'=' {
                out.push((v0 << 2) | (v1 >> 4));
            } else {
                let v2 = b64_val(c2)?;
                out.push((v0 << 2) | (v1 >> 4));
                out.push((v1 << 4) | (v2 >> 2));
            }
            break;
        }
        let c3 = cleaned[i + 3];
        if c2 == b'=' {
            if c3 != b'=' || i + 4 != cleaned.len() {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
        } else if c3 == b'=' {
            if i + 4 != cleaned.len() {
                return None;
            }
            let v2 = b64_val(c2)?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        } else {
            let v2 = b64_val(c2)?;
            let v3 = b64_val(c3)?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
            out.push((v2 << 6) | v3);
        }
        i += 4;
    }
    Some(out)
}

/// Constructs a Discord-compliant outgoing voice message JSON payload (`flags = 1 << 13`).
#[allow(dead_code)]
pub fn build_voice_message_payload(
    filename: &str,
    duration_secs: f64,
    waveform_samples: &[u8],
) -> Value {
    let clamped_duration = if duration_secs.is_finite() {
        duration_secs.clamp(0.0, MAX_VOICE_MESSAGE_DURATION_SECS)
    } else {
        0.0
    };
    let safe_samples = if waveform_samples.is_empty() {
        &[0u8][..]
    } else {
        waveform_samples
    };
    let name = if filename.trim().is_empty() {
        "voice-message.ogg"
    } else {
        filename.trim()
    };
    json!({
        "content": "",
        "flags": IS_VOICE_MESSAGE,
        "attachments": [
            {
                "id": "0",
                "filename": name,
                "content_type": "audio/ogg",
                "duration_secs": clamped_duration,
                "waveform": encode_waveform(safe_samples),
            }
        ]
    })
}

/// Extracts validated voice message waveform & duration metadata from an incoming Discord `Message`.
pub fn extract_voice_message_meta(msg: &Value) -> Option<VoiceMessageMeta> {
    if !is_voice_message_json(msg) {
        return None;
    }
    let attachments = msg.get("attachments")?.as_array()?;
    let att = attachments
        .iter()
        .find(|a| is_voice_audio_attachment(a))?;
    let waveform_base64 = att
        .get("waveform")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    let waveform_samples = decode_waveform(&waveform_base64)?;
    let duration_secs = att
        .get("duration_secs")
        .and_then(|v| v.as_f64())
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(0.0);
    let message_id = msg.get("id").and_then(|v| v.as_str()).map(ToOwned::to_owned);

    Some(VoiceMessageMeta {
        message_id,
        duration_secs,
        waveform_base64,
        waveform_samples,
    })
}

static VOICE_CAPTURE_STATE: LazyLock<RwLock<VoiceCaptureOptions>> =
    LazyLock::new(|| RwLock::new(VoiceCaptureOptions::default()));

static VOICE_MESSAGE_META_CACHE: LazyLock<RwLock<BoundedVoiceCache<VoiceMessageMeta>>> =
    LazyLock::new(|| RwLock::new(BoundedVoiceCache::new(MAX_VOICE_CACHE_ENTRIES)));

/// Returns the active audio capture options for `VoiceMessages`.
#[allow(dead_code)]
pub fn voice_capture_options() -> VoiceCaptureOptions {
    *VOICE_CAPTURE_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Looks up cached incoming `VoiceMessageMeta` recorded for `message_id`.
#[allow(dead_code)]
pub fn cached_voice_message_meta(message_id: &str) -> Option<VoiceMessageMeta> {
    VOICE_MESSAGE_META_CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(message_id)
        .cloned()
}

pub(super) struct VoiceMessagesPlugin;

impl NativePlugin for VoiceMessagesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VOICE_MESSAGES_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let opts = VoiceCaptureOptions::from_ctx(ctx);
        *VOICE_CAPTURE_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = opts;
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let opts = VoiceCaptureOptions::from_ctx(ctx);
        *VOICE_CAPTURE_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = opts;
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *VOICE_CAPTURE_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner) = VoiceCaptureOptions::default();
        VOICE_MESSAGE_META_CACHE
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let opts = VoiceCaptureOptions::from_ctx(ctx);
        Some(format!(
            ":root {{\n\
               --phencord-vmsg-noise-suppression: {ns};\n\
               --phencord-vmsg-echo-cancellation: {ec};\n\
             }}\n\
             .vc-vmsg-preview {{\n\
               display: flex;\n\
               align-items: center;\n\
               gap: 8px;\n\
             }}\n",
            ns = u8::from(opts.noise_suppression),
            ec = u8::from(opts.echo_cancellation),
        ))
    }

    // Discord records voice messages itself and marks them (flag 8192, duration, waveform).
    // Marking other uploads, such as a file called voice-message.ogg, would send a broken
    // zero-second voice message, so outgoing messages are left exactly as Discord built them.

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(meta) = extract_voice_message_meta(msg) else {
            return false;
        };
        if let Some(ref id) = meta.message_id {
            let mut cache = VOICE_MESSAGE_META_CACHE
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            cache.insert(id.clone(), meta);
        }
        false
    }
}
