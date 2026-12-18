//! USRBG plugin.

use std::sync::{Mutex, PoisonError};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

use super::helpers::{is_snowflake, percent_encode, BoundedUserMap};

// ---------------------------------------------------------------------------
// 18. USRBG
// ---------------------------------------------------------------------------

static USRBG_NITRO_FIRST_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Nitro banner",
        value: "true",
    },
    SelectChoice {
        label: "USRBG banner",
        value: "false",
    },
];

static USRBG_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "nitroFirst",
        label: "Nitro First",
        description: "Banner to use if both Nitro and USRBG banners are present",
        kind: SettingKind::Select {
            default: "true",
            options: USRBG_NITRO_FIRST_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "voiceBackground",
        label: "Voice Background",
        description: "Use USRBG banners as voice chat backgrounds",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
];

static USRBG_SPEC: PluginSpec = PluginSpec {
    id: "usrbg",
    name: "USRBG",
    description: "Displays user banners from USRBG, allowing anyone to get a banner without Nitro",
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
    settings: USRBG_SETTINGS,
};

pub(super) struct UsrbgPlugin {
    user_etags: Mutex<BoundedUserMap>,
}

impl UsrbgPlugin {
    pub(super) fn new() -> Self {
        Self {
            user_etags: Mutex::new(BoundedUserMap::default()),
        }
    }

    fn prefer_nitro(ctx: &PluginContext<'_>) -> bool {
        match ctx.str("nitroFirst") {
            "false" | "0" => false,
            "true" | "1" => true,
            _ => ctx
                .config
                .plugin_setting_bool(USRBG_SPEC.id, "nitroFirst", true),
        }
    }

    fn banner_url(user_id: &str, etag: Option<&str>) -> Option<String> {
        if !is_snowflake(user_id) {
            return None;
        }
        match etag.map(str::trim).filter(|e| !e.is_empty()) {
            Some(tag) => Some(format!(
                "https://usrbg.is-hardly.online/usrbg/v2/{user_id}?{}",
                percent_encode(tag)
            )),
            None => Some(format!(
                "https://usrbg.is-hardly.online/usrbg/v2/{user_id}"
            )),
        }
    }

    #[cfg(test)]
    pub(super) fn hydrate_users(&self, store: &serde_json::Value) {
        let mut cache = self
            .user_etags
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        cache.hydrate_from_store(store);
    }
}

impl NativePlugin for UsrbgPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &USRBG_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let store = ctx.load_store();
        {
            let mut cache = self
                .user_etags
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.hydrate_from_store(&store);
        }
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut cache = self
                .user_etags
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.clear();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let nitro_first = Self::prefer_nitro(ctx);
        let voice_bg = ctx.bool("voiceBackground");
        let mut css = format!(
            "/* Phencord: USRBG (nitroFirst={nitro_first}) */\n\
             [class*='profileBanner'][data-usrbg] {{ background-size: cover; background-position: center; }}\n"
        );
        if voice_bg {
            css.push_str(
                "[class*='voiceCallTile'][data-usrbg] { background-size: cover; background-position: center; }\n",
            );
        }
        Some(css)
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let nitro_first = Self::prefer_nitro(ctx);
        let Some(author) = msg.get_mut("author").and_then(|v| v.as_object_mut()) else {
            return false;
        };
        let has_nitro_banner = author
            .get("banner")
            .and_then(|v| v.as_str())
            .is_some_and(|b| !b.is_empty());
        if nitro_first && has_nitro_banner {
            return false;
        }
        let Some(user_id) = author.get("id").and_then(|v| v.as_str()).map(str::to_owned) else {
            return false;
        };
        let etag = {
            let cache = self
                .user_etags
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache.get(&user_id).map(str::to_owned)
        };
        let Some(etag) = etag else {
            return false;
        };
        let Some(url) = Self::banner_url(&user_id, Some(&etag)) else {
            return false;
        };
        author.insert("usrbg_banner_url".to_owned(), serde_json::Value::String(url));
        true
    }
}
