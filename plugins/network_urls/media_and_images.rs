//! DirectFileDownload, FixImagesQuality, ImageLink, and oneko plugins.

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::{
    is_discord_cdn_host, is_image_path, mutate_json_string_field, parse_http_url, rebuild_url,
    UrlParts,
};

// ---------------------------------------------------------------------------
// 6. DirectFileDownload
// ---------------------------------------------------------------------------

static DIRECT_FILE_DOWNLOAD_SPEC: PluginSpec = PluginSpec {
    id: "directFileDownload.desktop",
    name: "DirectFileDownload",
    description: "Directly download files from Discord instead of opening them in the browser",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

// A direct download needs a detour on Discord's "open attachment" action that saves through
// Discord's own download path. Rewriting `url`/`proxy_url` cannot do that: clicks still open the
// browser, while previews load as full-size originals and video posters break. So the plugin
// attaches nothing until that action is hooked.
pub(super) struct DirectFileDownloadPlugin;

impl NativePlugin for DirectFileDownloadPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &DIRECT_FILE_DOWNLOAD_SPEC
    }
}

// ---------------------------------------------------------------------------
// 7. FixImagesQuality
// ---------------------------------------------------------------------------

static FIX_IMAGES_QUALITY_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "originalImagesInChat",
    label: "Original Images In Chat",
    description: "Also load the original image in Chat. Original files are bigger, so chats use more traffic and memory",
    kind: SettingKind::Bool { default: false },
    requires_restart: false,
}];

static FIX_IMAGES_QUALITY_SPEC: PluginSpec = PluginSpec {
    id: "fixImagesQuality",
    name: "FixImagesQuality",
    description: "Improves quality of images by loading them at their original resolution",
    authors: &["GibsonHF"],
    tags: &["Media", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::INCOMING_MESSAGE,
    settings: FIX_IMAGES_QUALITY_SETTINGS,
};

pub(super) struct FixImagesQualityPlugin;

/// Vencord shows chat images at full resolution up to this many pixels by default. Discord
/// rebuilds its sized preview addresses for the size on screen, so full resolution here means
/// the original file.
const FULL_RESOLUTION_PIXELS: u64 = 2000 * 1200;

/// Whether the preview of this attachment or embed image loads the original file: always with
/// "Original Images In Chat", otherwise for still images up to [`FULL_RESOLUTION_PIXELS`]
/// (like Vencord's default, GIFs keep Discord's own preview there).
fn loads_original(
    item: &serde_json::Map<String, serde_json::Value>,
    original_in_chat: bool,
) -> bool {
    if original_in_chat {
        return true;
    }
    let size = |key: &str| item.get(key).and_then(serde_json::Value::as_u64).unwrap_or(0);
    let pixels = size("width").saturating_mul(size("height"));
    let is_gif = item
        .get("content_type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|ct| ct.eq_ignore_ascii_case("image/gif"))
        || ["url", "proxy_url"].iter().any(|key| {
            item.get(*key)
                .and_then(serde_json::Value::as_str)
                .and_then(parse_http_url)
                .is_some_and(|p| p.path.to_ascii_lowercase().ends_with(".gif"))
        });
    pixels > 0 && pixels <= FULL_RESOLUTION_PIXELS && !is_gif
}

impl FixImagesQualityPlugin {
    fn is_discord_image_url(parts: &UrlParts<'_>) -> bool {
        if !is_discord_cdn_host(&parts.host_lower) {
            return false;
        }
        is_image_path(parts.path)
            || parts.path.starts_with("/avatars/")
            || parts.path.starts_with("/icons/")
            || parts.path.starts_with("/banners/")
            || parts.path.starts_with("/emojis/")
            || parts.path.starts_with("/stickers/")
            || parts.path.starts_with("/external/")
    }

    fn rewrite_image_url(url: &str, original_in_chat: bool) -> Option<String> {
        let parts = parse_http_url(url)?;
        if !Self::is_discord_image_url(&parts) {
            return None;
        }

        let is_gif = parts.path.to_ascii_lowercase().ends_with(".gif");
        let is_external = parts.path.starts_with("/external/");

        let mut authority = parts.authority;
        if original_in_chat && !is_external && parts.host_lower == "media.discordapp.net" {
            authority = "cdn.discordapp.com";
        } else if original_in_chat && !is_external && parts.host_lower == "media.discord.com" {
            authority = "cdn.discord.com";
        }

        let mut kept: Vec<String> = Vec::new();
        let mut has_quality = false;
        let mut has_format = false;

        if let Some(q) = parts.query {
            for pair in q.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let key = pair.split('=').next().unwrap_or("");
                let key_lower = key.to_ascii_lowercase();
                if matches!(key_lower.as_str(), "width" | "height" | "size") {
                    continue;
                }
                if original_in_chat && matches!(key_lower.as_str(), "format" | "quality") {
                    continue;
                }
                if !original_in_chat && key_lower == "quality" {
                    kept.push("quality=lossless".to_owned());
                    has_quality = true;
                    continue;
                }
                if !original_in_chat && key_lower == "format" {
                    if is_gif {
                        kept.push(pair.to_owned());
                    } else {
                        kept.push("format=webp".to_owned());
                    }
                    has_format = true;
                    continue;
                }
                kept.push(pair.to_owned());
            }
        }

        if !original_in_chat {
            if !has_format && !is_gif && parts.host_lower.starts_with("media.") {
                kept.push("format=webp".to_owned());
            }
            if !has_quality {
                kept.push("quality=lossless".to_owned());
            }
        }

        let new_query = if kept.is_empty() {
            None
        } else {
            Some(kept.join("&"))
        };
        let rebuilt = rebuild_url(
            "https",
            authority,
            parts.path,
            new_query.as_deref(),
            parts.fragment,
        );
        if rebuilt != url {
            Some(rebuilt)
        } else {
            None
        }
    }
}

impl NativePlugin for FixImagesQualityPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FIX_IMAGES_QUALITY_SPEC
    }

    // Only `proxy_url` is touched: it is what the client loads for the preview. The message text,
    // `url` of attachments and embeds and `embed.url` are what people open, copy and see, so they
    // stay as sent.
    fn on_incoming_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let original_in_chat = ctx.bool("originalImagesInChat");
        let mut changed = false;

        if let Some(attachments) = msg.get_mut("attachments").and_then(|v| v.as_array_mut()) {
            for att in attachments {
                let Some(obj) = att.as_object_mut() else {
                    continue;
                };
                let is_img_type = obj
                    .get("content_type")
                    .and_then(|v| v.as_str())
                    .is_some_and(|ct| ct.starts_with("image/"));
                let url_looks_img = obj
                    .get("url")
                    .and_then(|v| v.as_str())
                    .and_then(parse_http_url)
                    .is_some_and(|p| is_image_path(p.path));
                if !is_img_type && !url_looks_img {
                    continue;
                }
                let original = loads_original(obj, original_in_chat);
                if mutate_json_string_field(obj, "proxy_url", |u| {
                    Self::rewrite_image_url(u, original)
                }) {
                    changed = true;
                }
            }
        }

        if let Some(embeds) = msg.get_mut("embeds").and_then(|v| v.as_array_mut()) {
            for embed in embeds {
                let Some(obj) = embed.as_object_mut() else {
                    continue;
                };
                for sub_key in ["image", "thumbnail"] {
                    if let Some(sub) = obj.get_mut(sub_key).and_then(|v| v.as_object_mut()) {
                        let original = loads_original(sub, original_in_chat);
                        if mutate_json_string_field(sub, "proxy_url", |u| {
                            Self::rewrite_image_url(u, original)
                        }) {
                            changed = true;
                        }
                    }
                }
            }
        }

        changed
    }
}

// ---------------------------------------------------------------------------
// 10. ImageLink
// ---------------------------------------------------------------------------

static IMAGE_LINK_SPEC: PluginSpec = PluginSpec {
    id: "imageLink",
    name: "ImageLink",
    description: "Never hide image links in messages, even if it's the only content",
    authors: &["GibsonHF"],
    tags: &["Media", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

// Discord hides the link when the text is exactly one link with one image or gifv embed. Keeping
// it visible needs a detour on that check; appending an invisible character to the text changed
// what people copy and edit (and got saved into Discord's message cache), so the plugin attaches
// nothing until the check itself is hooked.
pub(super) struct ImageLinkPlugin;

impl NativePlugin for ImageLinkPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &IMAGE_LINK_SPEC
    }
}

// ---------------------------------------------------------------------------
// 11. oneko
// ---------------------------------------------------------------------------

static ONEKO_SPEC: PluginSpec = PluginSpec {
    id: "oneko",
    name: "oneko",
    description: "cat follow mouse (real)",
    authors: &["GibsonHF"],
    tags: &["Fun", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

pub(super) struct OnekoPlugin;

impl NativePlugin for OnekoPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ONEKO_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: oneko */\n\
             #oneko {\n\
               width: 32px;\n\
               height: 32px;\n\
               position: fixed;\n\
               pointer-events: none;\n\
               image-rendering: pixelated;\n\
               z-index: 2147483647;\n\
               background-image: url(\"https://raw.githubusercontent.com/adryd325/oneko.js/main/oneko.gif\");\n\
             }\n"
            .to_owned(),
        )
    }
}
