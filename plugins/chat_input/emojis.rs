use serde_json::Value;

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
    mutate_json_content,
};

use super::helpers::parse_custom_emoji_token;

/// Formats a custom (`<:name:id>` / `<a:name:id>`) or default emoji honoring `copyUnicode`.
pub fn format_emoji_markdown(
    name: &str,
    id: Option<&str>,
    animated: bool,
    unicode: Option<&str>,
    copy_unicode: bool,
) -> String {
    let clean_name = name.trim().trim_matches(':');
    if let Some(emoji_id) = id.map(str::trim).filter(|s| !s.is_empty()) {
        if animated {
            format!("<a:{clean_name}:{emoji_id}>")
        } else {
            format!("<:{clean_name}:{emoji_id}>")
        }
    } else if copy_unicode {
        if let Some(u) = unicode.map(str::trim).filter(|s| !s.is_empty()) {
            u.to_owned()
        } else {
            format!(":{clean_name}:")
        }
    } else {
        format!(":{clean_name}:")
    }
}

const DEFAULT_EMOJI_TABLE: &[(&str, &str)] = &[
    ("alien", "👽"),
    ("fire", "🔥"),
    ("thumbsup", "👍"),
    ("heart", "❤️"),
    ("joy", "😂"),
    ("tada", "🎉"),
    ("sparkles", "✨"),
    ("wave", "👋"),
    ("skull", "💀"),
    ("eyes", "👀"),
    ("100", "💯"),
    ("sob", "😭"),
];

fn lookup_default_emoji(token: &str) -> Option<(&'static str, &'static str)> {
    let trimmed = token.trim();
    let stripped = trimmed.trim_matches(':');
    for &(name, uni) in DEFAULT_EMOJI_TABLE {
        if trimmed == uni || stripped.eq_ignore_ascii_case(name) {
            return Some((name, uni));
        }
    }
    None
}

fn expand_copy_emoji_command(content: &str, copy_unicode: bool) -> Option<String> {
    let trimmed = content.trim();
    let arg = trimmed
        .strip_prefix("/copyemoji ")
        .or_else(|| trimmed.strip_prefix("/emojimd "))?
        .trim();
    if arg.is_empty() {
        return None;
    }
    if let Some((animated, name, id)) = parse_custom_emoji_token(arg) {
        let md = format_emoji_markdown(&name, Some(&id), animated, None, copy_unicode);
        return Some(format!("`{md}`"));
    }
    if let Some((name, uni)) = lookup_default_emoji(arg) {
        return Some(format_emoji_markdown(
            name,
            None,
            false,
            Some(uni),
            copy_unicode,
        ));
    }
    // Raw unicode emoji fallback (non-ASCII token).
    if !arg.is_ascii() {
        let md = format_emoji_markdown("emoji", None, false, Some(arg), copy_unicode);
        return Some(md);
    }
    None
}

/// Evaluates whether an emoji should appear in autocomplete under `noServerEmojis.shownEmojis`.
pub fn should_show_autocomplete_emoji(is_custom: bool, same_server: bool, mode: &str) -> bool {
    if !is_custom {
        return true;
    }
    match mode {
        "onlyUnicode" => false,
        "currentServer" => same_server,
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// 5. CopyEmojiMarkdown
// ---------------------------------------------------------------------------

pub(super) struct CopyEmojiMarkdown;

static COPY_EMOJI_MARKDOWN_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "copyUnicode",
    label: "Copy Unicode",
    description: "Copy the raw unicode character instead of :name: for default emojis (👽)",
    kind: SettingKind::Bool { default: true },
    requires_restart: false,
}];

static COPY_EMOJI_MARKDOWN_SPEC: PluginSpec = PluginSpec {
    id: "copyEmojiMarkdown",
    name: "CopyEmojiMarkdown",
    description: "Allows you to copy emojis as formatted string (<:blobcatcozy:1026533070955872337>)",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::OUTGOING_MESSAGE.0 | HookCaps::EDIT_MESSAGE.0),
    settings: COPY_EMOJI_MARKDOWN_SETTINGS,
};

impl NativePlugin for CopyEmojiMarkdown {
    fn spec(&self) -> &'static PluginSpec {
        &COPY_EMOJI_MARKDOWN_SPEC
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let copy_unicode = ctx.bool("copyUnicode");
        mutate_json_content(msg, |c| expand_copy_emoji_command(c, copy_unicode))
    }

    fn on_edit_message(&self, content: &mut String, ctx: &PluginContext<'_>) -> bool {
        let copy_unicode = ctx.bool("copyUnicode");
        if let Some(updated) = expand_copy_emoji_command(content, copy_unicode) {
            if updated != *content {
                *content = updated;
                return true;
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// 9. FavoriteEmojiFirst
// ---------------------------------------------------------------------------

pub(super) struct FavoriteEmojiFirst;

static FAV_EMOJI_FIRST_SPEC: PluginSpec = PluginSpec {
    id: "favEmojiFirst",
    name: "FavoriteEmojiFirst",
    description: "Puts your favorite emoji first in the emoji autocomplete.",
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

impl NativePlugin for FavoriteEmojiFirst {
    fn spec(&self) -> &'static PluginSpec {
        &FAV_EMOJI_FIRST_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --vc-fav-emoji-first: 1; }\n\
             [class*=\"autocomplete\"] [data-favorite-emoji=\"true\"] { order: -1; }\n"
                .to_owned(),
        )
    }
}

// ---------------------------------------------------------------------------
// 18. NoServerEmojis
// ---------------------------------------------------------------------------

pub(super) struct NoServerEmojis;

static SHOWN_EMOJIS_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Only unicode emojis",
        value: "onlyUnicode",
    },
    SelectChoice {
        label: "Unicode emojis and server emojis from current server",
        value: "currentServer",
    },
    SelectChoice {
        label: "Unicode emojis and all server emojis (Discord default)",
        value: "all",
    },
];

static NO_SERVER_EMOJIS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "shownEmojis",
    label: "Shown Emojis",
    description: "The types of emojis to show in the autocomplete menu.",
    kind: SettingKind::Select {
        default: "onlyUnicode",
        options: SHOWN_EMOJIS_OPTIONS,
    },
    requires_restart: false,
}];

static NO_SERVER_EMOJIS_SPEC: PluginSpec = PluginSpec {
    id: "noServerEmojis",
    name: "NoServerEmojis",
    description: "Do not show server emojis in the autocomplete menu.",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Servers"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: NO_SERVER_EMOJIS_SETTINGS,
};

impl NativePlugin for NoServerEmojis {
    fn spec(&self) -> &'static PluginSpec {
        &NO_SERVER_EMOJIS_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let mode = ctx.str("shownEmojis");
        let allow_same = should_show_autocomplete_emoji(true, true, mode);
        let allow_external = should_show_autocomplete_emoji(true, false, mode);
        if !allow_same && !allow_external {
            Some(
                ":root { --vc-no-server-emojis: onlyUnicode; }\n\
                 [class*=\"autocomplete\"] [class*=\"autocompleteRow\"]:has(img[src*=\"cdn.discordapp.com/emojis\"]) { display: none !important; }\n"
                    .to_owned(),
            )
        } else if allow_same && !allow_external {
            Some(
                ":root { --vc-no-server-emojis: currentServer; }\n\
                 [class*=\"autocomplete\"] [class*=\"autocompleteRow\"][data-external-emoji=\"true\"] { display: none !important; }\n"
                    .to_owned(),
            )
        } else {
            None
        }
    }
}
