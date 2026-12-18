use serde_json::Value;

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::gif_and_media_helpers::{
    is_gif_attachment, is_gif_embed, percent_decode, url_filename_segment,
};

// ---------------------------------------------------------------------------
// 4. BetterGifAltText
// ---------------------------------------------------------------------------

pub const BETTER_GIF_ALT_TEXT_SPEC: PluginSpec = PluginSpec {
    id: "betterGifAltText",
    name: "BetterGifAltText",
    description: "Change GIF alt text from simply being 'GIF' to containing the gif tags / filename",
    authors: &["GibsonHF"],
    tags: &["Media", "Accessibility", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::INCOMING_MESSAGE,
    settings: &[],
};

pub struct BetterGifAltTextPlugin;

fn is_generic_gif_description(desc: Option<&str>) -> bool {
    match desc {
        None => true,
        Some(s) => {
            let trimmed = s.trim();
            trimmed.is_empty() || trimmed.eq_ignore_ascii_case("gif")
        }
    }
}

fn looks_like_opaque_id_token(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    // Giphy / Tenor style mixed alphanumeric slug IDs (e.g. `JIX9t2j0ZTN9S`).
    let has_digit = token.bytes().any(|b| b.is_ascii_digit());
    let has_upper = token.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = token.bytes().any(|b| b.is_ascii_lowercase());
    token.len() >= 8
        && has_digit
        && (has_upper || has_lower)
        && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Converts a GIF filename or URL slug into human-readable alt text (`"GIF - <words>"`).
pub fn derive_gif_alt_text(raw: &str) -> Option<String> {
    let segment = url_filename_segment(raw)?;
    let decoded = percent_decode(segment);
    let mut base = decoded.trim();

    for ext in [".gifv", ".gif", ".mp4", ".webm", ".webp", ".png", ".jpg", ".jpeg"] {
        if let Some(prefix_len) = base.len().checked_sub(ext.len()) {
            if prefix_len > 0
                && base.is_char_boundary(prefix_len)
                && base[prefix_len..].eq_ignore_ascii_case(ext)
            {
                base = &base[..prefix_len];
                break;
            }
        }
    }

    let mut tokens: Vec<&str> = base
        .split(['-', '_', '+', '.', '/', ' ', '\t'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();

    // Strip trailing numeric/opaque provider IDs (e.g. Tenor `-gif-22954713`) while keeping real words.
    while tokens.len() > 1 {
        let Some(&last) = tokens.last() else {
            break;
        };
        if looks_like_opaque_id_token(last) || last.eq_ignore_ascii_case("gif") {
            tokens.pop();
        } else {
            break;
        }
    }

    if tokens.is_empty() {
        return None;
    }

    let joined = tokens.join(" ");
    let lower = joined.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "gif" | "tenor" | "giphy" | "media" | "image" | "untitled"
    ) || looks_like_opaque_id_token(&joined)
    {
        return None;
    }

    Some(format!("GIF - {joined}"))
}

impl NativePlugin for BetterGifAltTextPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_GIF_ALT_TEXT_SPEC
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let mut modified = false;

        if let Some(attachments) = msg.get_mut("attachments").and_then(Value::as_array_mut) {
            for att in attachments {
                let Some(att_obj) = att.as_object_mut() else {
                    continue;
                };
                if !is_gif_attachment(att_obj) {
                    continue;
                }
                let existing = att_obj.get("description").and_then(Value::as_str);
                if !is_generic_gif_description(existing) {
                    continue;
                }
                let alt = att_obj
                    .get("filename")
                    .and_then(Value::as_str)
                    .and_then(derive_gif_alt_text)
                    .or_else(|| {
                        att_obj
                            .get("url")
                            .and_then(Value::as_str)
                            .and_then(derive_gif_alt_text)
                    })
                    .or_else(|| {
                        att_obj
                            .get("proxy_url")
                            .and_then(Value::as_str)
                            .and_then(derive_gif_alt_text)
                    });
                if let Some(alt_text) = alt {
                    att_obj.insert("description".to_owned(), Value::String(alt_text));
                    modified = true;
                }
            }
        }

        if let Some(embeds) = msg.get_mut("embeds").and_then(Value::as_array_mut) {
            for embed in embeds {
                let Some(embed_obj) = embed.as_object_mut() else {
                    continue;
                };
                // A rich (bot) embed draws its own description; Discord never draws the description of
                // a gifv/image/video embed (0xb295060). The ALT button reads the media's description.
                let rich = embed_obj.get("type").and_then(Value::as_str) == Some("rich");
                if rich || !is_gif_embed(embed_obj) {
                    continue;
                }
                let candidate_urls = [
                    embed_obj.get("url").and_then(Value::as_str),
                    embed_obj
                        .get("image")
                        .and_then(|v| v.get("url"))
                        .and_then(Value::as_str),
                    embed_obj
                        .get("thumbnail")
                        .and_then(|v| v.get("url"))
                        .and_then(Value::as_str),
                    embed_obj
                        .get("video")
                        .and_then(|v| v.get("url"))
                        .and_then(Value::as_str),
                ];
                let alt = candidate_urls.into_iter().flatten().find_map(derive_gif_alt_text);
                let Some(alt_text) = alt else {
                    continue;
                };
                for key in ["video", "thumbnail", "image"] {
                    let Some(media) = embed_obj.get_mut(key).and_then(Value::as_object_mut) else {
                        continue;
                    };
                    if is_generic_gif_description(media.get("description").and_then(Value::as_str)) {
                        media.insert("description".to_owned(), Value::String(alt_text.clone()));
                        modified = true;
                    }
                }
            }
        }

        modified
    }
}

// ---------------------------------------------------------------------------
// 5. BetterGifPicker
// ---------------------------------------------------------------------------

pub const BETTER_GIF_PICKER_SPEC: PluginSpec = PluginSpec {
    id: "betterGifPicker",
    name: "BetterGifPicker",
    description: "Makes the gif picker open the favourite category by default",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

pub struct BetterGifPickerPlugin;

impl NativePlugin for BetterGifPickerPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_GIF_PICKER_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: BetterGifPicker */\n\
             :root {\n\
               --phencord-gif-picker-default-tab: favorites;\n\
             }\n\
             [class*=\"gifPicker_\"] [class*=\"categoryFade_\"][data-category=\"favorites\"],\n\
             [class*=\"gifPicker_\"] [class*=\"favoriteCategory_\"] {\n\
               order: -1 !important;\n\
             }\n"
            .to_owned(),
        )
    }
}
