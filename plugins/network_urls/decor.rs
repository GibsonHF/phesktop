//! Decor plugin.

use std::sync::{Mutex, PoisonError};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::{is_snowflake, is_valid_id_token, parse_http_url, BoundedUserMap};

// ---------------------------------------------------------------------------
// 5. Decor
// ---------------------------------------------------------------------------

static DECOR_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "changeDecoration",
        label: "Change Decoration",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "Decor preset hash or asset URL",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "agreedToGuidelines",
        label: "Agreed To Guidelines",
        description: "Agreed to guidelines",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

static DECOR_SPEC: PluginSpec = PluginSpec {
    id: "decor",
    name: "Decor",
    description: "Create and use your own custom avatar decorations, or pick your favorite from the presets.",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0 | HookCaps::LOCAL_STORE.0,
    ),
    settings: DECOR_SETTINGS,
};

pub(super) struct DecorPlugin {
    user_decorations: Mutex<BoundedUserMap>,
    observed_decorations: Mutex<BoundedUserMap>,
}

impl DecorPlugin {
    pub(super) fn new() -> Self {
        Self {
            user_decorations: Mutex::new(BoundedUserMap::default()),
            observed_decorations: Mutex::new(BoundedUserMap::default()),
        }
    }

    fn resolve_decoration_url(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.chars().any(|c| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(c, '"' | '\'' | '(' | ')' | '\\' | ';' | '{' | '}')
            })
        {
            return None;
        }
        if let Some(parts) = parse_http_url(trimmed) {
            if parts.scheme.eq_ignore_ascii_case("https") {
                return Some(trimmed.to_owned());
            }
            return None;
        }
        if is_valid_id_token(trimmed) {
            return Some(format!("https://cdn.decor.fieryflames.dev/{trimmed}.png"));
        }
        None
    }

    #[allow(dead_code)]
    pub(super) fn decoration_url_for_user(&self, user_id: &str) -> Option<String> {
        {
            let observed = self
                .observed_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(url) = observed.get(user_id) {
                return Some(url.to_owned());
            }
        }
        let mapped = self
            .user_decorations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        mapped.get(user_id).and_then(Self::resolve_decoration_url)
    }

    #[cfg(test)]
    pub(super) fn hydrate_users(&self, store: &serde_json::Value) {
        let mut cache = self
            .user_decorations
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        cache.hydrate_from_store(store);
    }
}

impl NativePlugin for DecorPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &DECOR_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let store = ctx.load_store();
        {
            let mut cache = self
                .user_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.hydrate_from_store(&store);
        }
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut cache = self
                .user_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.clear();
        }
        {
            let mut observed = self
                .observed_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            observed.clear();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let dec = ctx.str("changeDecoration");
        let agreed = ctx.bool("agreedToGuidelines");
        let asset_url = Self::resolve_decoration_url(dec);
        let user_rules: Vec<(String, String)> = {
            let cache = self
                .user_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache
                .order
                .iter()
                .filter(|uid| is_snowflake(uid))
                .filter_map(|uid| {
                    let raw = cache.get(uid)?;
                    let url = Self::resolve_decoration_url(raw)?;
                    Some((uid.clone(), url))
                })
                .collect()
        };
        if asset_url.is_none() && !agreed && user_rules.is_empty() {
            return None;
        }
        let mut css = String::from(
            "/* Phencord: Decor */\n.vc-decor-avatar-decoration { pointer-events: none; position: absolute; inset: 0; }\n",
        );
        if let Some(url) = asset_url {
            css.push_str(&format!(
                ":root {{ --vc-decor-active-asset: url(\"{url}\"); }}\n"
            ));
        }
        for (uid, url) in user_rules {
            css.push_str(&format!(
                "[data-user-id=\"{uid}\"] .vc-decor-avatar-decoration {{ background-image: url(\"{url}\"); }}\n"
            ));
        }
        Some(css)
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        let Some(author) = msg.get("author").and_then(|v| v.as_object()) else {
            return false;
        };
        if author.get("avatar_decoration_data").is_some_and(|v| !v.is_null()) {
            return false;
        }
        let Some(user_id) = author.get("id").and_then(|v| v.as_str()) else {
            return false;
        };
        let resolved = {
            let cache = self
                .user_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.get(user_id).and_then(Self::resolve_decoration_url)
        };
        if let Some(url) = resolved {
            let mut observed = self
                .observed_decorations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            observed.insert(user_id.to_owned(), url);
        }
        // Never mutate Discord's `author.avatar_decoration_data` wire JSON (non-numeric
        // `sku_id` values cause serde Snowflake deserialization failures).
        false
    }
}
