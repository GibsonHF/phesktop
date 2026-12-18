//! XSOverlay settings schema, types, markup formatter, and payload builder.

use serde::{Deserialize, Serialize};

use crate::plugins::api::{
    parse_hex_color, HookCaps, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::truncate_chars;

const MAX_XSOVERLAY_PAYLOAD_BYTES: usize = 4096;
const MAX_XSOVERLAY_TITLE_CHARS: usize = 128;
const MAX_XSOVERLAY_CONTENT_CHARS: usize = 1024;

// ---------------------------------------------------------------------------
// 19. XSOverlay
// ---------------------------------------------------------------------------

static XSOVERLAY_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "webSocketPort",
        label: "Web Socket Port",
        description: "Websocket port",
        kind: SettingKind::Number {
            default: 42070.0,
            min: 1024.0,
            max: 65535.0,
            step: 1.0,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "preferUDP",
        label: "Prefer UDP",
        description: "Enable if you use an older build of XSOverlay unable to connect through websockets. This setting is ignored on web.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "botNotifications",
        label: "Bot Notifications",
        description: "Allow bot notifications",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "serverNotifications",
        label: "Server Notifications",
        description: "Allow server notifications",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "dmNotifications",
        label: "DM Notifications",
        description: "Allow Direct Message notifications",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "groupDmNotifications",
        label: "Group DM Notifications",
        description: "Allow Group DM notifications",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    // Vencord's `callNotifications` is not offered: incoming calls are not sent to XSOverlay.
    SettingDef {
        key: "pingColor",
        label: "Ping Color",
        description: "User mention color",
        kind: SettingKind::String {
            default: "#7289da",
            placeholder: "#7289da",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "channelPingColor",
        label: "Channel Ping Color",
        description: "Channel mention color",
        kind: SettingKind::String {
            default: "#8a2be2",
            placeholder: "#8a2be2",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "soundPath",
        label: "Sound Path",
        description: "Notification sound (default/warning/error)",
        kind: SettingKind::String {
            default: "default",
            placeholder: "default",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "timeout",
        label: "Timeout",
        description: "Notification duration (secs)",
        kind: SettingKind::Number {
            default: 3.0,
            min: 0.5,
            max: 60.0,
            step: 0.5,
            unit: "s",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "lengthBasedTimeout",
        label: "Length Based Timeout",
        description: "Extend duration with message length",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "opacity",
        label: "Opacity",
        description: "Notif opacity",
        kind: SettingKind::Number {
            default: 1.0,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "volume",
        label: "Volume",
        description: "Volume",
        kind: SettingKind::Number {
            default: 0.2,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "",
        },
        requires_restart: false,
    },
];

pub static XSOVERLAY_SPEC: PluginSpec = PluginSpec {
    id: "xsOverlay",
    name: "XSOverlay",
    description: "Forwards discord notifications to XSOverlay, for easy viewing in VR",
    authors: &["GibsonHF"],
    tags: &["Notifications"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::NOTIFICATIONS.0),
    settings: XSOVERLAY_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XsOverlayEventKind {
    ServerMessage,
    DirectMessage,
    GroupDm,
    Call,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XsOverlayInput {
    pub kind: XsOverlayEventKind,
    pub title: String,
    pub content: String,
    pub is_bot: bool,
    pub icon_base64: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XsOverlayEndpoint {
    Udp { host: &'static str, port: u16 },
    WebSocket { url: String },
}

/// Official XSOverlay VR notification JSON wire payload (UDP port 42069 / WebSocket API).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XsOverlayPayload {
    pub message_type: u8,
    pub index: u32,
    pub timeout: f32,
    pub height: f32,
    pub opacity: f32,
    pub volume: f32,
    pub audio_path: String,
    pub title: String,
    pub content: String,
    pub use_base64_icon: bool,
    pub icon: String,
    pub source_app: String,
}

fn normalized_hex(raw: &str, fallback: &str) -> String {
    if let Some(c) = parse_hex_color(raw) {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else {
        fallback.to_owned()
    }
}

/// Escapes `<` and `>` into HTML/TextMeshPro entities so untrusted user text cannot inject
/// rich-text tags (such as `<size=999>`, `<sprite=...>`, or `</color>`) into XSOverlay.
fn escape_tmp_markup(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn format_xsoverlay_mentions(content: &str, ping_hex: &str, channel_hex: &str) -> String {
    let escaped = escape_tmp_markup(content);
    let mut out = String::with_capacity(escaped.len() + 32);
    let bytes = escaped.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if escaped[i..].starts_with("&lt;") {
            let after_lt = i + 4;
            if after_lt < bytes.len() && (bytes[after_lt] == b'@' || bytes[after_lt] == b'#') {
                let is_channel = bytes[after_lt] == b'#';
                let mut j = after_lt + 1;
                if !is_channel && j < bytes.len() && (bytes[j] == b'!' || bytes[j] == b'&') {
                    j += 1;
                }
                let digits_start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > digits_start && escaped[j..].starts_with("&gt;") {
                    let end = j + 4;
                    let token = &escaped[i..end];
                    let color = if is_channel { channel_hex } else { ping_hex };
                    out.push_str("<color=");
                    out.push_str(color);
                    out.push('>');
                    out.push_str(token);
                    out.push_str("</color>");
                    i = end;
                    continue;
                }
            }
        }

        if escaped[i..].starts_with("@everyone") {
            out.push_str("<color=");
            out.push_str(ping_hex);
            out.push_str(">@everyone</color>");
            i += "@everyone".len();
            continue;
        }
        if escaped[i..].starts_with("@here") {
            out.push_str("<color=");
            out.push_str(ping_hex);
            out.push_str(">@here</color>");
            i += "@here".len();
            continue;
        }

        if let Some(ch) = escaped[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn calculate_xsoverlay_height(char_count: usize) -> f32 {
    if char_count <= 100 {
        110.0
    } else if char_count <= 200 {
        150.0
    } else if char_count <= 300 {
        200.0
    } else {
        250.0
    }
}

/// Builds an XSOverlay VR notification payload and transport endpoint honoring all 14 settings.
/// Returns `None` if the event is filtered out by notification category or bot filters.
pub fn build_xsoverlay_notification(
    input: &XsOverlayInput,
    ctx: &PluginContext<'_>,
) -> Option<(XsOverlayEndpoint, XsOverlayPayload)> {
    if input.is_bot && !ctx.bool("botNotifications") {
        return None;
    }
    let category_allowed = match input.kind {
        XsOverlayEventKind::ServerMessage => ctx.bool("serverNotifications"),
        XsOverlayEventKind::DirectMessage => ctx.bool("dmNotifications"),
        XsOverlayEventKind::GroupDm => ctx.bool("groupDmNotifications"),
        XsOverlayEventKind::Call => ctx.bool("callNotifications"),
    };
    if !category_allowed {
        return None;
    }

    let ping_hex = normalized_hex(ctx.str("pingColor"), "#7289da");
    let chan_hex = normalized_hex(ctx.str("channelPingColor"), "#8a2be2");
    let capped_title = escape_tmp_markup(&truncate_chars(
        input.title.trim(),
        MAX_XSOVERLAY_TITLE_CHARS,
    ));
    let mut raw_content = truncate_chars(&input.content, MAX_XSOVERLAY_CONTENT_CHARS);
    let formatted_content = format_xsoverlay_mentions(&raw_content, &ping_hex, &chan_hex);

    let base_timeout = ctx.f64("timeout").clamp(0.5, 60.0);
    let char_count = raw_content.chars().count();
    let timeout = if ctx.bool("lengthBasedTimeout") {
        (base_timeout + ((char_count as f64) * 0.05).min(10.0)) as f32
    } else {
        base_timeout as f32
    };

    let sound = ctx.str("soundPath").trim();
    let audio_path = if sound.is_empty() {
        "default".to_owned()
    } else {
        truncate_chars(sound, 128)
    };

    let (use_base64_icon, icon) = match input
        .icon_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(b64) if b64.len() <= MAX_XSOVERLAY_PAYLOAD_BYTES / 2 => (true, b64.to_owned()),
        _ => (false, "default".to_owned()),
    };

    let mut payload = XsOverlayPayload {
        message_type: 1,
        index: 0,
        timeout,
        height: calculate_xsoverlay_height(char_count),
        opacity: ctx.f64("opacity").clamp(0.0, 1.0) as f32,
        volume: ctx.f64("volume").clamp(0.0, 1.0) as f32,
        audio_path,
        title: capped_title,
        content: formatted_content,
        use_base64_icon,
        icon,
        source_app: "Phencord".to_owned(),
    };

    // Guarantee wire JSON payload never exceeds `MAX_XSOVERLAY_PAYLOAD_BYTES` (4 KiB).
    if serde_json::to_string(&payload)
        .map(|s| s.len())
        .unwrap_or(usize::MAX)
        > MAX_XSOVERLAY_PAYLOAD_BYTES
    {
        payload.use_base64_icon = false;
        payload.icon = "default".to_owned();
    }
    while serde_json::to_string(&payload)
        .map(|s| s.len())
        .unwrap_or(usize::MAX)
        > MAX_XSOVERLAY_PAYLOAD_BYTES
    {
        let next_chars = raw_content.chars().count() / 2;
        if next_chars == 0 {
            payload.content.clear();
            break;
        }
        raw_content = truncate_chars(&raw_content, next_chars);
        payload.content = format_xsoverlay_mentions(&raw_content, &ping_hex, &chan_hex);
    }

    let endpoint = if ctx.bool("preferUDP") {
        XsOverlayEndpoint::Udp {
            host: "127.0.0.1",
            port: 42069,
        }
    } else {
        let port = ctx.f64("webSocketPort").clamp(1024.0, 65535.0).round() as u16;
        XsOverlayEndpoint::WebSocket {
            url: format!("ws://127.0.0.1:{port}/?client=Phencord"),
        }
    };

    Some((endpoint, payload))
}

/// Serializes an [`XsOverlayPayload`] to UTF-8 JSON bytes ready for UDP/WebSocket delivery,
/// rejecting payloads exceeding 4 KiB.
pub fn encode_xsoverlay_udp_json(payload: &XsOverlayPayload) -> Option<String> {
    let encoded = serde_json::to_string(payload).ok()?;
    if encoded.len() > MAX_XSOVERLAY_PAYLOAD_BYTES {
        return None;
    }
    Some(encoded)
}
