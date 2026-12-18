use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

use phencord_themes::Color;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, hsl_to_color,
    parse_id_list,
};

use super::color_helpers::{
    DEFAULT_CLIENT_THEME_HEX, blend_colors, readable_on, rgb_to_hsl, safe_parse_hex_color,
    shift_surface, wants_dark_text,
};

// ---------------------------------------------------------------------------
// 1. BlurNSFW (`blurNsfw`)
// ---------------------------------------------------------------------------

const BLUR_NSFW_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "ignoredChannels",
    label: "Ignored Channels",
    description: "List of channel IDs to not hide attachments in, separated by a space or comma",
    kind: SettingKind::String {
        default: "",
        placeholder: "123456789012345678, ...",
    },
    requires_restart: false,
}];

// Phoenix draws no CSS blur and messages do not say whether their channel is NSFW. The plugin learns
// NSFW channels from READY / GUILD_CREATE / CHANNEL_CREATE and marks attachments there as spoilers, which
// Discord covers until clicked. CHANNEL_UPDATE is not forwarded, so a later NSFW switch is seen after a restart.
const BLUR_NSFW_SPEC: PluginSpec = PluginSpec {
    id: "blurNsfw",
    name: "BlurNSFW",
    description: "Hide attachments in NSFW channels behind a spoiler until clicked",
    authors: &["GibsonHF"],
    tags: &["Privacy", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME
        .union(HookCaps::INCOMING_MESSAGE)
        .union(HookCaps::GATEWAY),
    settings: BLUR_NSFW_SETTINGS,
};

static NSFW_CHANNELS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn json_id(v: Option<&serde_json::Value>) -> Option<String> {
    let v = v?;
    v.as_str().map(str::to_owned).or_else(|| v.as_u64().map(|n| n.to_string()))
}

/// Records the NSFW state of every channel in `channels`; threads follow their parent channel.
fn note_channels(set: &mut BTreeSet<String>, channels: Option<&serde_json::Value>) {
    for ch in channels.and_then(|c| c.as_array()).into_iter().flatten() {
        let Some(id) = json_id(ch.get("id")) else {
            continue;
        };
        let parent_nsfw = json_id(ch.get("parent_id")).is_some_and(|p| set.contains(&p))
            && ch.get("thread_metadata").is_some();
        if ch.get("nsfw").and_then(|v| v.as_bool()) == Some(true) || parent_nsfw {
            set.insert(id);
        } else if ch.get("nsfw").is_some() {
            set.remove(&id);
        }
    }
}

fn note_guild(set: &mut BTreeSet<String>, guild: &serde_json::Value) {
    note_channels(set, guild.get("channels"));
    let partial = guild.get("partial_updates");
    note_channels(set, partial.and_then(|p| p.get("channels")));
    note_channels(set, guild.get("threads"));
    for id in partial
        .and_then(|p| p.get("deleted_channel_ids"))
        .and_then(|d| d.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(id) = json_id(Some(id)) {
            set.remove(&id);
        }
    }
}

pub(super) struct BlurNsfwPlugin;

fn is_media_attachment(att: &serde_json::Map<String, serde_json::Value>) -> bool {
    if let Some(ct) = att.get("content_type").and_then(|v| v.as_str()) {
        if ct.starts_with("image/") || ct.starts_with("video/") {
            return true;
        }
    }
    if att.get("width").and_then(|v| v.as_u64()).is_some()
        || att.get("height").and_then(|v| v.as_u64()).is_some()
    {
        return true;
    }
    if let Some(name) = att.get("filename").and_then(|v| v.as_str()) {
        let lower = name.to_ascii_lowercase();
        const EXTS: &[&str] = &[
            ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp", ".mp4", ".webm", ".mov",
            ".mkv",
        ];
        if EXTS.iter().any(|ext| lower.ends_with(ext)) {
            return true;
        }
    }
    false
}

impl NativePlugin for BlurNsfwPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BLUR_NSFW_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        NSFW_CHANNELS.lock().unwrap_or_else(PoisonError::into_inner).clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_gateway_event(&self, event: &str, data: &serde_json::Value, _ctx: &PluginContext<'_>) {
        let mut set = NSFW_CHANNELS.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            "READY" => {
                set.clear();
                for guild in data.get("guilds").and_then(|g| g.as_array()).into_iter().flatten() {
                    note_guild(&mut set, guild);
                }
            }
            "GUILD_CREATE" => note_guild(&mut set, data),
            "CHANNEL_CREATE" => note_channels(&mut set, Some(&serde_json::json!([data]))),
            "CHANNEL_DELETE" => {
                if let Some(id) = json_id(data.get("id")) {
                    set.remove(&id);
                }
            }
            _ => {}
        }
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let Some(channel_id) = json_id(msg.get("channel_id")) else {
            return false;
        };
        let is_nsfw = NSFW_CHANNELS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&channel_id);
        // Own attachments keep their names: nothing a plugin added may reach an edit of them.
        if !is_nsfw
            || parse_id_list(ctx.str("ignoredChannels")).contains(&channel_id.as_str())
            || !is_foreign_author(msg)
        {
            return false;
        }
        let mut modified = false;
        if let Some(attachments) = msg.get_mut("attachments").and_then(|v| v.as_array_mut()) {
            for att in attachments {
                let Some(obj) = att.as_object_mut() else {
                    continue;
                };
                if !is_media_attachment(obj) {
                    continue;
                }
                if let Some(name) = obj.get("filename").and_then(|v| v.as_str()) {
                    if !name.starts_with("SPOILER_") {
                        obj.insert(
                            "filename".to_owned(),
                            serde_json::Value::String(format!("SPOILER_{name}")),
                        );
                        modified = true;
                    }
                }
            }
        }
        modified
    }
}

/// `true` only when the author is known and is none of the signed-in accounts (known from READY).
fn is_foreign_author(msg: &serde_json::Value) -> bool {
    json_id(msg.get("author").and_then(|a| a.get("id")))
        .and_then(|a| a.parse::<u64>().ok())
        .is_some_and(crate::plugins::api::is_foreign_user)
}

// ---------------------------------------------------------------------------
// 2. ClientTheme (`clientTheme`)
// ---------------------------------------------------------------------------

const CLIENT_THEME_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "color",
        label: "Color",
        description: "",
        kind: SettingKind::String {
            default: DEFAULT_CLIENT_THEME_HEX,
            placeholder: DEFAULT_CLIENT_THEME_HEX,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "resetColor",
        label: "Reset Color",
        description: "",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

const CLIENT_THEME_SPEC: PluginSpec = PluginSpec {
    id: "clientTheme",
    name: "ClientTheme",
    description: "Recreation of the old client theme experiment. Add a color to your Discord client theme",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: CLIENT_THEME_SETTINGS,
};

/// Generates a full harmonious Discord Phoenix `SemanticColors` palette derived from `hex`
/// (falls back to `"313338"` on malformed input).
pub fn build_client_theme_palette(hex: &str) -> BTreeMap<String, Color> {
    let base = safe_parse_hex_color(hex)
        .or_else(|| safe_parse_hex_color(DEFAULT_CLIENT_THEME_HEX))
        .unwrap_or(Color::rgba(0x31, 0x33, 0x38, 255))
        .with_alpha(255);

    let (h, s, l) = rgb_to_hsl(base);
    let is_light = wants_dark_text(base);
    let dir = if is_light { -1.0 } else { 1.0 };

    // Core canvas hierarchy derived via luminance offsets around the user's base color.
    let base_low = base;
    let base_lower = shift_surface(h, s, l, -3.5 * dir, 1.04);
    let base_lowest = shift_surface(h, s, l, -7.0 * dir, 1.08);
    let surface_high = shift_surface(h, s, l, 4.0 * dir, 1.02);
    let surface_higher = shift_surface(h, s, l, 6.5 * dir, 1.05);
    let surface_highest = shift_surface(h, s, l, 9.0 * dir, 1.08);
    let mod_subtle = shift_surface(h, s, l, 5.5 * dir, 1.08);
    let mod_normal = shift_surface(h, s, l, 9.5 * dir, 1.14);
    let mod_strong = shift_surface(h, s, l, 13.5 * dir, 1.20);

    // Brand accent harmonizing with the base hue while remaining vibrant and legible.
    let brand_sat = (s + 30.0).clamp(38.0, 84.0);
    let brand_light = if is_light { 44.0 } else { 56.0 };
    let brand = hsl_to_color(h, brand_sat, brand_light);

    let border_muted = shift_surface(h, s, l, 6.0 * dir, 0.85);
    let border_subtle = shift_surface(h, s, l, 8.0 * dir, 0.85);
    let border_normal = shift_surface(h, s, l, 13.0 * dir, 0.90);

    // Text and icons sit on the base, on raised surfaces and on selected rows: readable on all.
    let text_bgs = [base_low, base_lower, surface_higher, mod_normal];
    let text =
        |sat: f64, light: f64, ratio: f64| readable_on(&text_bgs, is_light, h, sat, light, ratio);
    let (text_strong, text_default, interactive, text_muted) = if is_light {
        (
            text((s * 0.30).min(20.0), 10.0, 7.0),
            text((s * 0.28).min(22.0), 20.0, 7.0),
            text((s * 0.26).min(23.0), 31.0, 4.5),
            text((s * 0.25).min(24.0), 42.0, 4.5),
        )
    } else {
        (
            text((s * 0.25).min(18.0), 96.0, 7.0),
            text((s * 0.25).min(20.0), 86.0, 7.0),
            text((s * 0.28).min(21.0), 75.0, 4.5),
            text((s * 0.30).min(22.0), 63.0, 4.5),
        )
    };
    let text_link = text(90.0, if is_light { 40.0 } else { 62.0 }, 4.5);

    let mut tokens = BTreeMap::new();
    // Primary Phoenix SemanticColors surface tokens
    tokens.insert("background-base-low".to_owned(), base_low);
    tokens.insert("background-base-lower".to_owned(), base_lower);
    tokens.insert("background-base-lowest".to_owned(), base_lowest);
    tokens.insert("background-surface-high".to_owned(), surface_high);
    tokens.insert("background-surface-higher".to_owned(), surface_higher);
    tokens.insert("background-surface-highest".to_owned(), surface_highest);
    tokens.insert("background-mod-subtle".to_owned(), mod_subtle);
    tokens.insert("background-mod-normal".to_owned(), mod_normal);
    tokens.insert("background-mod-strong".to_owned(), mod_strong);
    tokens.insert("background-brand".to_owned(), brand);

    // Discord Web / Phoenix legacy aliases for complete UI coverage
    tokens.insert("bg-base-primary".to_owned(), base_low);
    tokens.insert("bg-base-secondary".to_owned(), base_lower);
    tokens.insert("bg-base-tertiary".to_owned(), base_lowest);
    tokens.insert("background-primary".to_owned(), base_low);
    tokens.insert("background-secondary".to_owned(), base_lower);
    tokens.insert("background-tertiary".to_owned(), base_lowest);
    tokens.insert("background-floating".to_owned(), surface_highest);
    tokens.insert("background-accent".to_owned(), brand);
    tokens.insert("brand-500".to_owned(), brand);
    tokens.insert("channeltextarea-background".to_owned(), surface_high);
    tokens.insert("input-background".to_owned(), surface_high);
    tokens.insert("card-background-default".to_owned(), surface_high);
    tokens.insert("modal-background".to_owned(), surface_higher);
    tokens.insert("modal-footer-background".to_owned(), base_lower);
    tokens.insert("background-modifier-hover".to_owned(), mod_subtle);
    tokens.insert("background-modifier-selected".to_owned(), mod_normal);
    tokens.insert("border-subtle".to_owned(), border_subtle);
    tokens.insert("border-normal".to_owned(), border_normal);
    tokens.insert("text-strong".to_owned(), text_strong);
    tokens.insert("header-primary".to_owned(), text_strong);
    tokens.insert("text-default".to_owned(), text_default);
    tokens.insert("text-primary".to_owned(), text_default);
    tokens.insert("text-normal".to_owned(), text_default);
    tokens.insert("header-secondary".to_owned(), text_default);
    tokens.insert("text-muted".to_owned(), text_muted);
    tokens.insert("text-subtle".to_owned(), text_muted);
    tokens.insert("text-link".to_owned(), text_link);
    tokens.insert("input-text-default".to_owned(), text_default);

    // Icons, inputs and the channel list, which otherwise keep Discord's theme colours. The
    // interactive-text-default token stays Discord's: it also colours the icons of the message
    // box, whose background follows Discord's theme and no token.
    for (name, color) in [
        ("icon-strong", text_strong),
        ("icon-default", interactive),
        ("icon-muted", text_muted),
        ("icon-subtle", text_muted),
        ("interactive-text-hover", text_default),
        ("interactive-text-active", text_strong),
        ("interactive-icon-default", interactive),
        ("interactive-icon-hover", text_default),
        ("interactive-icon-active", text_strong),
        ("interactive-muted", blend_colors(text_muted, base_low, 0.5)),
        ("input-background-default", surface_high),
        ("input-border-default", border_subtle),
        ("input-placeholder-text-default", text_muted),
        ("channel-icon", text_muted),
        ("channels-default", text_muted),
        ("border-muted", border_muted),
        ("app-frame-background", base_lowest),
        ("app-frame-border", border_subtle),
    ] {
        tokens.insert(name.to_owned(), color);
    }
    tokens
}

pub(super) struct ClientThemePlugin;

impl ClientThemePlugin {
    fn effective_hex<'a>(ctx: &'a PluginContext<'a>) -> &'a str {
        if ctx.bool("resetColor") {
            DEFAULT_CLIENT_THEME_HEX
        } else {
            let raw = ctx.str("color").trim();
            if raw.is_empty() {
                DEFAULT_CLIENT_THEME_HEX
            } else {
                raw
            }
        }
    }
}

impl NativePlugin for ClientThemePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CLIENT_THEME_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let palette = build_client_theme_palette(Self::effective_hex(ctx));
        let base = palette
            .get("background-base-low")
            .copied()
            .unwrap_or(Color::rgba(0x31, 0x33, 0x38, 255));
        let (h, s, l) = rgb_to_hsl(base);

        let hex_of = |k: &str| -> String {
            palette
                .get(k)
                .copied()
                .unwrap_or(base)
                .to_hex()
        };

        Some(format!(
            ":root {{\n\
             \x20   --theme-h: {h:.1}deg;\n\
             \x20   --theme-s: {s:.1}%;\n\
             \x20   --theme-l: {l:.1}%;\n\
             \x20   --background-primary: {};\n\
             \x20   --background-secondary: {};\n\
             \x20   --background-tertiary: {};\n\
             \x20   --channeltextarea-background: {};\n\
             \x20   --background-floating: {};\n\
             \x20   --background-modifier-hover: {};\n\
             \x20   --background-modifier-selected: {};\n\
             \x20   --brand-experiment: {};\n\
             \x20   --header-primary: {};\n\
             \x20   --text-normal: {};\n\
             \x20   --text-muted: {};\n\
             }}\n",
            hex_of("background-base-low"),
            hex_of("background-base-lower"),
            hex_of("background-base-lowest"),
            hex_of("background-surface-high"),
            hex_of("background-surface-highest"),
            hex_of("background-mod-subtle"),
            hex_of("background-mod-normal"),
            hex_of("background-brand"),
            hex_of("text-strong"),
            hex_of("text-default"),
            hex_of("text-muted"),
        ))
    }

    fn semantic_overrides(&self, ctx: &PluginContext<'_>) -> BTreeMap<String, Color> {
        build_client_theme_palette(Self::effective_hex(ctx))
    }
}
