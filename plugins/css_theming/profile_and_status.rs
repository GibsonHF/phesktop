use std::collections::BTreeMap;

use phencord_themes::Color;

use crate::plugin_bus::profile_theme;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

use super::color_helpers::{UNICODE_TAG_END, UNICODE_TAG_START, rgb_u32_to_color};

// ---------------------------------------------------------------------------
// 3. ColorSighted (`colorSighted`)
// ---------------------------------------------------------------------------

const COLOR_SIGHTED_SPEC: PluginSpec = PluginSpec {
    id: "colorSighted",
    name: "ColorSighted",
    description: "Removes the colorblind-friendly icons from statuses, just like 2015-2017 Discord",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Accessibility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct ColorSightedPlugin;

impl NativePlugin for ColorSightedPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &COLOR_SIGHTED_SPEC
    }

    // The status shapes are painted by Discord's presence dot code, which reads fixed colours and
    // no theme token, so this plugin needs a hook there. Until then it changes nothing:
    // recolouring the status tokens only touched the voice panel, toasts and form errors.
}

// ---------------------------------------------------------------------------
// 4. FakeProfileThemes (`fakeProfileThemes`)
// ---------------------------------------------------------------------------

const NITRO_FIRST_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Nitro colors",
        value: "true",
    },
    SelectChoice {
        label: "Fake colors",
        value: "false",
    },
];

const FAKE_PROFILE_THEMES_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "nitroFirst",
    label: "Nitro First",
    description: "Default color source if both are present",
    kind: SettingKind::Select {
        default: "true",
        options: NITRO_FIRST_OPTIONS,
    },
    requires_restart: false,
}];

const FAKE_PROFILE_THEMES_SPEC: PluginSpec = PluginSpec {
    id: "fakeProfileThemes",
    name: "FakeProfileThemes",
    description: "Allows profile theming by hiding the colors in your bio thanks to invisible 3y3 encoding",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: FAKE_PROFILE_THEMES_SETTINGS,
};

/// Encodes ASCII text into invisible Unicode Tags (`U+E0000..=U+E007F`) using Vencord's 3y3 scheme.
#[allow(dead_code)]
pub fn encode_3y3_text(ascii: &str) -> String {
    let mut out = String::with_capacity(ascii.len() * 4);
    for b in ascii.bytes() {
        if b <= 0x7f {
            if let Some(ch) = char::from_u32(UNICODE_TAG_START + u32::from(b)) {
                out.push(ch);
            }
        }
    }
    out
}

/// Decodes invisible Unicode Tag characters (`U+E0000..=U+E007F`) back to ASCII text.
pub fn decode_3y3_text(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        let cp = ch as u32;
        if (UNICODE_TAG_START..=UNICODE_TAG_END).contains(&cp) {
            out.push(char::from((cp - UNICODE_TAG_START) as u8));
        }
    }
    out
}

/// Strips invisible 3y3 Unicode Tag characters (`U+E0000..=U+E007F`) from a bio string.
#[allow(dead_code)]
pub fn strip_3y3_tags(input: &str) -> String {
    input
        .chars()
        .filter(|&ch| {
            let cp = ch as u32;
            !(UNICODE_TAG_START..=UNICODE_TAG_END).contains(&cp)
        })
        .collect()
}

/// Encodes a `(primary, accent)` profile theme pair into a space followed by invisible Vencord 3y3 `[#rrggbb,#rrggbb]` tags.
#[allow(dead_code)]
pub fn encode_profile_theme(primary: Color, accent: Color) -> String {
    let payload = format!(
        "[#{:02x}{:02x}{:02x},#{:02x}{:02x}{:02x}]",
        primary.r, primary.g, primary.b, accent.r, accent.g, accent.b
    );
    format!(" {}", encode_3y3_text(&payload))
}

fn parse_theme_hex(part: &str) -> Option<Color> {
    let digits = part.trim().strip_prefix('#')?;
    if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(rgb_u32_to_color)
}

/// Decodes a Vencord 3y3 `[#RRGGBB,#RRGGBB]` profile theme pair hidden inside `bio`.
pub fn decode_profile_theme(bio: &str) -> Option<(Color, Color)> {
    let decoded = decode_3y3_text(bio);
    let mut rest = decoded.as_str();
    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            break;
        };
        if let Some((left, right)) = after_open[..close].split_once(',') {
            if let (Some(primary), Some(accent)) = (parse_theme_hex(left), parse_theme_hex(right)) {
                return Some((primary, accent));
            }
        }
        rest = &after_open[close + 1..];
    }
    None
}

/// Resolves the active profile theme pair from Nitro colors and bio 3y3 tags, honoring `nitro_first`.
pub fn resolve_profile_theme(
    nitro_colors: Option<(Color, Color)>,
    bio: &str,
    nitro_first: bool,
) -> Option<(Color, Color)> {
    let fake_colors = decode_profile_theme(bio);
    if nitro_first {
        nitro_colors.or(fake_colors)
    } else {
        fake_colors.or(nitro_colors)
    }
}

fn fake_profile_nitro_first(ctx: &PluginContext<'_>) -> bool {
    if let Some(raw_val) = ctx
        .config
        .plugin_settings
        .get(FAKE_PROFILE_THEMES_SPEC.id)
        .and_then(|m| m.get("nitroFirst"))
    {
        if let Some(b) = raw_val.as_bool() {
            return b;
        }
    }
    !ctx.str("nitroFirst").eq_ignore_ascii_case("false")
}

pub(super) struct FakeProfileThemesPlugin;

impl NativePlugin for FakeProfileThemesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FAKE_PROFILE_THEMES_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        profile_theme::set_nitro_first(fake_profile_nitro_first(ctx));
        profile_theme::set_wanted(true);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        profile_theme::set_nitro_first(fake_profile_nitro_first(ctx));
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        profile_theme::set_wanted(false);
    }
}

// ---------------------------------------------------------------------------
// 7. NoProfileThemes (`noProfileThemes`)
// ---------------------------------------------------------------------------

const NO_PROFILE_THEMES_SPEC: PluginSpec = PluginSpec {
    id: "noProfileThemes",
    name: "NoProfileThemes",
    description: "Completely removes Nitro profile themes from everyone but yourself",
    authors: &["GibsonHF"],
    tags: &["Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME.union(HookCaps::INCOMING_MESSAGE),
    settings: &[],
};

pub(super) struct NoProfileThemesPlugin;

impl NativePlugin for NoProfileThemesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_PROFILE_THEMES_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root {\n\
             \x20   --profile-gradient-primary-color: #232428;\n\
             \x20   --profile-gradient-secondary-color: #232428;\n\
             \x20   --profile-gradient-overlay-color: transparent;\n\
             \x20   --profile-body-background-color: #111214;\n\
             \x20   --profile-gradient-button-color: #4e5058;\n\
             \x20   --profile-avatar-border-color: #232428;\n\
             }\n\
             [class*=\"userProfileOuterThemed\"]:not([data-is-self=\"true\"]),\n\
             [class*=\"userPopoutOuter\"]:not([data-is-self=\"true\"]),\n\
             [class*=\"userProfileModalOuter\"]:not([data-is-self=\"true\"]) {\n\
             \x20   --profile-gradient-primary-color: var(--background-floating) !important;\n\
             \x20   --profile-gradient-secondary-color: var(--background-floating) !important;\n\
             \x20   --profile-gradient-overlay-color: transparent !important;\n\
             \x20   --profile-body-background-color: var(--background-secondary) !important;\n\
             \x20   --profile-gradient-button-color: var(--button-secondary-background) !important;\n\
             \x20   background: var(--background-floating) !important;\n\
             }\n"
            .to_owned(),
        )
    }

    fn semantic_overrides(&self, _ctx: &PluginContext<'_>) -> BTreeMap<String, Color> {
        let mut tokens = BTreeMap::new();
        tokens.insert(
            "profile-gradient-primary-color".to_owned(),
            Color::rgba(0x23, 0x24, 0x28, 255),
        );
        tokens.insert(
            "profile-gradient-secondary-color".to_owned(),
            Color::rgba(0x23, 0x24, 0x28, 255),
        );
        tokens.insert(
            "profile-gradient-overlay-color".to_owned(),
            Color::rgba(0x00, 0x00, 0x00, 0),
        );
        tokens.insert(
            "profile-body-background-color".to_owned(),
            Color::rgba(0x11, 0x12, 0x14, 255),
        );
        tokens.insert(
            "profile-body-background-hover".to_owned(),
            Color::rgba(0x2b, 0x2d, 0x31, 255),
        );
        tokens.insert(
            "profile-gradient-button-color".to_owned(),
            Color::rgba(0x4e, 0x50, 0x58, 255),
        );
        tokens.insert(
            "profile-avatar-border-color".to_owned(),
            Color::rgba(0x23, 0x24, 0x28, 255),
        );
        tokens
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        let is_self = msg
            .get("author")
            .and_then(|a| a.get("is_self"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_self {
            return false;
        }
        let Some(author) = msg.get_mut("author").and_then(|v| v.as_object_mut()) else {
            return false;
        };
        author.remove("theme_colors").is_some()
    }
}
