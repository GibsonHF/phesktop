use serde_json::{Map, Value};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

// ---------------------------------------------------------------------------
// 1. AccountPanelServerProfile
// ---------------------------------------------------------------------------

const ACCOUNT_PANEL_SERVER_PROFILE_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "prioritizeServerProfile",
    label: "Prioritize Server Profile",
    description: "Prioritize Server Profile when left clicking your account panel",
    kind: SettingKind::Bool { default: false },
    requires_restart: false,
}];

pub const ACCOUNT_PANEL_SERVER_PROFILE_SPEC: PluginSpec = PluginSpec {
    id: "accountPanelServerProfile",
    name: "AccountPanelServerProfile",
    description: "Right click your account panel in the bottom left to view your profile in the current server",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Servers"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: ACCOUNT_PANEL_SERVER_PROFILE_SETTINGS,
};

pub struct AccountPanelServerProfilePlugin;

impl NativePlugin for AccountPanelServerProfilePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ACCOUNT_PANEL_SERVER_PROFILE_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let prioritize = ctx.bool("prioritizeServerProfile");
        let prio_flag = u8::from(prioritize);
        let hint_outline = if prioritize {
            "1px solid var(--brand-500, #5865f2)"
        } else {
            "none"
        };
        Some(format!(
            "/* Phencord: AccountPanelServerProfile */\n\
             :root {{\n\
               --phencord-account-panel-server-profile: 1;\n\
               --phencord-account-panel-prioritize-server-profile: {prio_flag};\n\
             }}\n\
             [class*=\"panels_\"] [class*=\"avatarWrapper_\"] {{\n\
               cursor: pointer;\n\
               outline: {hint_outline};\n\
               outline-offset: 2px;\n\
             }}\n"
        ))
    }
}

// ---------------------------------------------------------------------------
// 2. AlwaysAnimate
// ---------------------------------------------------------------------------

pub const ALWAYS_ANIMATE_SPEC: PluginSpec = PluginSpec {
    id: "alwaysAnimate",
    name: "AlwaysAnimate",
    description: "Animates anything that can be animated",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Fun"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::INCOMING_MESSAGE.0),
    settings: &[],
};

pub struct AlwaysAnimatePlugin;

/// Upgrades a static Discord CDN URL for animated avatar/icon/banner/emoji assets (`a_*`) to `.gif`.
///
/// Only rewrites `/avatars/`, `/icons/`, `/banners/`, and `/emojis/` paths, and never modifies
/// `/attachments/` or signed URLs containing an `hm=` query parameter.
pub fn upgrade_animated_cdn_url(url: &str) -> Option<String> {
    let host_prefix = if url.starts_with("https://cdn.discordapp.com/") {
        "https://cdn.discordapp.com"
    } else if url.starts_with("https://media.discordapp.net/") {
        "https://media.discordapp.net"
    } else {
        return None;
    };
    let rest = &url[host_prefix.len()..];
    let (path, suffix) = match rest.find(['?', '#']) {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, ""),
    };
    if path.contains("/attachments/")
        || path.contains("/ephemeral-attachments/")
        || path.contains("..")
    {
        return None;
    }
    if let Some(query_with_frag) = suffix.strip_prefix('?') {
        let query = query_with_frag.split('#').next().unwrap_or("");
        if query.split('&').any(|pair| {
            pair.split('=')
                .next()
                .is_some_and(|k| k.eq_ignore_ascii_case("hm"))
        }) {
            return None;
        }
    }
    let is_allowed_asset = path.starts_with("/avatars/")
        || path.starts_with("/icons/")
        || path.starts_with("/banners/")
        || path.starts_with("/emojis/");
    if !is_allowed_asset {
        return None;
    }
    let last_slash = path.rfind('/')?;
    let filename = &path[last_slash + 1..];
    if !filename.starts_with("a_") {
        return None;
    }
    let stem = filename
        .strip_suffix(".webp")
        .or_else(|| filename.strip_suffix(".png"))
        .or_else(|| filename.strip_suffix(".WEBP"))
        .or_else(|| filename.strip_suffix(".PNG"))?;
    let mut rebuilt = String::with_capacity(url.len() + 4);
    rebuilt.push_str(host_prefix);
    rebuilt.push_str(&path[..=last_slash]);
    rebuilt.push_str(stem);
    rebuilt.push_str(".gif");
    rebuilt.push_str(suffix);
    Some(rebuilt)
}

fn upgrade_url_field(obj: &mut Map<String, Value>, key: &str) -> bool {
    let Some(cur) = obj.get(key).and_then(Value::as_str) else {
        return false;
    };
    let Some(upgraded) = upgrade_animated_cdn_url(cur) else {
        return false;
    };
    obj.insert(key.to_owned(), Value::String(upgraded));
    true
}

impl NativePlugin for AlwaysAnimatePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ALWAYS_ANIMATE_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: AlwaysAnimate */\n\
             :root {\n\
               --phencord-always-animate: 1;\n\
             }\n\
             [class*=\"avatar_\"],\n\
             [class*=\"guildIcon_\"],\n\
             [class*=\"banner_\"],\n\
             [class*=\"emoji\"],\n\
             [class*=\"stickerAsset_\"] {\n\
               animation-play-state: running !important;\n\
             }\n"
            .to_owned(),
        )
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let mut modified = false;

        if let Some(embeds) = msg.get_mut("embeds").and_then(Value::as_array_mut) {
            for embed in embeds {
                let Some(embed_obj) = embed.as_object_mut() else {
                    continue;
                };
                for sub in ["image", "thumbnail"] {
                    if let Some(sub_obj) = embed_obj.get_mut(sub).and_then(Value::as_object_mut) {
                        if upgrade_url_field(sub_obj, "url") {
                            modified = true;
                        }
                        if upgrade_url_field(sub_obj, "proxy_url") {
                            modified = true;
                        }
                    }
                }
                for sub in ["author", "footer"] {
                    if let Some(sub_obj) = embed_obj.get_mut(sub).and_then(Value::as_object_mut) {
                        if upgrade_url_field(sub_obj, "icon_url") {
                            modified = true;
                        }
                        if upgrade_url_field(sub_obj, "proxy_icon_url") {
                            modified = true;
                        }
                    }
                }
            }
        }

        modified
    }
}
