//! ShikiCodeblocks plugin.

use crate::plugins::api::{
    mutate_json_content, HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice,
    SettingDef, SettingKind,
};

use super::shiki_themes::SHIKI_THEME_OPTIONS;

static SHIKI_HIGHLIGHTER_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Never",
        value: "NEVER",
    },
    SelectChoice {
        label: "Prefer Shiki instead of Discord's highlighter",
        value: "SECONDARY",
    },
    SelectChoice {
        label: "Prefer Discord's highlighter instead of Shiki",
        value: "PRIMARY",
    },
    SelectChoice {
        label: "Always",
        value: "ALWAYS",
    },
];

static SHIKI_DEVICON_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Disabled",
        value: "DISABLED",
    },
    SelectChoice {
        label: "Colorless",
        value: "GREYSCALE",
    },
    SelectChoice {
        label: "Colored",
        value: "COLOR",
    },
];

static SHIKI_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "theme",
        label: "Theme",
        description: "Default themes",
        kind: SettingKind::Select {
            default: "https://cdn.jsdelivr.net/gh/shikijs/textmate-grammars-themes@bc5436518111d87ea58eb56d97b3f9bec30e6b83/packages/tm-themes/themes/dark-plus.json",
            options: SHIKI_THEME_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "customTheme",
        label: "Custom Theme",
        description: "A link to a custom vscode theme",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://.../theme.json",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "tryDiscordHighlighter",
        label: "Try Discord's highlighter",
        description: "Use the more lightweight default Discord highlighter and theme.",
        kind: SettingKind::Select {
            default: "SECONDARY",
            options: SHIKI_HIGHLIGHTER_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "useDevIcon",
        label: "Use Dev Icon",
        description: "How to show language icons on codeblocks",
        kind: SettingKind::Select {
            default: "GREYSCALE",
            options: SHIKI_DEVICON_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "bgOpacity",
        label: "Bg Opacity",
        description: "Background opacity",
        kind: SettingKind::Number {
            default: 100.0,
            min: 0.0,
            max: 100.0,
            step: 5.0,
            unit: "%",
        },
        requires_restart: false,
    },
];

static SHIKI_CODEBLOCKS_SPEC: PluginSpec = PluginSpec {
    id: "shikiCodeblocks.desktop",
    name: "ShikiCodeblocks",
    description: "Brings vscode-style codeblocks into Discord, powered by Shiki",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Chat", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::INCOMING_MESSAGE.0),
    settings: SHIKI_SETTINGS,
};

pub(super) struct ShikiCodeblocksPlugin;

impl ShikiCodeblocksPlugin {
    fn palette_for_theme_url(url: &str) -> ((u8, u8, u8), &'static str, &'static str) {
        let lower = url.to_ascii_lowercase();
        if lower.contains("catppuccin-mocha") {
            ((30, 30, 46), "#cdd6f4", "#89b4fa")
        } else if lower.contains("catppuccin-latte") {
            ((239, 241, 245), "#4c4f69", "#1e66f5")
        } else if lower.contains("catppuccin-frappe") {
            ((48, 52, 70), "#c6d0f5", "#8caaee")
        } else if lower.contains("catppuccin-macchiato") {
            ((36, 39, 58), "#cad3f5", "#8aadf4")
        } else if lower.contains("dracula") {
            ((40, 42, 54), "#f8f8f2", "#bd93f9")
        } else if lower.contains("nord") {
            ((46, 52, 64), "#d8dee9", "#88c0d0")
        } else if lower.contains("tokyo-night") {
            ((26, 27, 38), "#c0caf5", "#7aa2f7")
        } else if lower.contains("one-dark-pro") {
            ((40, 44, 52), "#abb2bf", "#61afef")
        } else if lower.contains("monokai") {
            ((39, 40, 34), "#f8f8f2", "#a6e22e")
        } else if lower.contains("gruvbox-dark") {
            ((40, 40, 40), "#ebdbb2", "#fabd2f")
        } else if lower.contains("solarized-dark") {
            ((0, 43, 54), "#839496", "#268bd2")
        } else if lower.contains("github-dark") {
            ((13, 17, 23), "#c9d1d9", "#58a6ff")
        } else if lower.contains("rose-pine") && !lower.contains("dawn") {
            ((25, 23, 36), "#e0def4", "#c4a7e7")
        } else if lower.contains("synthwave") {
            ((38, 35, 53), "#ffffff", "#ff7edb")
        } else if lower.contains("light") || lower.contains("dawn") || lower.contains("lotus") {
            ((250, 250, 250), "#24292e", "#0366d6")
        } else {
            ((30, 30, 30), "#d4d4d4", "#569cd6")
        }
    }

    fn normalize_codeblock_lang(lang: &str) -> Option<&'static str> {
        match lang.to_ascii_lowercase().as_str() {
            "rs" => Some("rust"),
            "ts" => Some("typescript"),
            "js" => Some("javascript"),
            "py" => Some("python"),
            "rb" => Some("ruby"),
            "sh" => Some("bash"),
            "yml" => Some("yaml"),
            "c++" => Some("cpp"),
            "cs" => Some("csharp"),
            "kt" => Some("kotlin"),
            _ => None,
        }
    }

    fn normalize_fenced_languages(text: &str) -> Option<String> {
        if !text.contains("```") {
            return None;
        }
        let mut changed = false;
        let mut in_fence = false;
        let mut out = String::with_capacity(text.len() + 8);
        for (idx, line) in text.split('\n').enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            if let Some(after_ticks) = line.strip_prefix("```") {
                if !in_fence {
                    in_fence = true;
                    let lang = after_ticks.trim();
                    if let Some(canonical) = Self::normalize_codeblock_lang(lang) {
                        out.push_str("```");
                        out.push_str(canonical);
                        changed = true;
                        continue;
                    }
                } else {
                    in_fence = false;
                }
            }
            out.push_str(line);
        }
        if changed { Some(out) } else { None }
    }
}

impl NativePlugin for ShikiCodeblocksPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SHIKI_CODEBLOCKS_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let custom = ctx.str("customTheme").trim();
        let active_theme = if !custom.is_empty() {
            custom
        } else {
            ctx.str("theme")
        };
        let ((r, g, b), fg, accent) = Self::palette_for_theme_url(active_theme);
        let alpha = (ctx.f64("bgOpacity").clamp(0.0, 100.0)) / 100.0;
        let devicon_css = match ctx.str("useDevIcon") {
            "DISABLED" => ".shiki-devicon { display: none !important; }\n",
            "COLOR" => ".shiki-devicon { filter: none; }\n",
            _ => ".shiki-devicon { filter: grayscale(100%); }\n",
        };
        let mode = match ctx.str("tryDiscordHighlighter") {
            "NEVER" => "NEVER",
            "PRIMARY" => "PRIMARY",
            "ALWAYS" => "ALWAYS",
            _ => "SECONDARY",
        };
        Some(format!(
            "/* Phencord: ShikiCodeblocks (mode={mode}) */\n\
             :root {{\n\
               --shiki-bg: rgba({r}, {g}, {b}, {alpha:.2});\n\
               --shiki-fg: {fg};\n\
               --shiki-accent: {accent};\n\
             }}\n\
             .shiki-root, pre > code.hljs {{\n\
               background-color: var(--shiki-bg) !important;\n\
               color: var(--shiki-fg) !important;\n\
               border-radius: 6px;\n\
               border: 1px solid rgba(255, 255, 255, 0.08);\n\
             }}\n\
             {devicon_css}"
        ))
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        if ctx.str("tryDiscordHighlighter") == "ALWAYS" {
            return false;
        }
        mutate_json_content(msg, Self::normalize_fenced_languages)
    }
}
