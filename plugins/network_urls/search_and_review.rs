//! ReplaceGoogleSearch, ReverseImageSearch, and ReviewDB plugins.

use std::sync::{LazyLock, Mutex, PoisonError};

use crate::plugins::api::{
    mutate_json_content, HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice,
    SettingDef, SettingKind,
};

use super::helpers::{
    get_query_param, is_snowflake, parse_http_url, percent_decode, percent_encode,
};
use super::host_matchers::is_google_host;

// ---------------------------------------------------------------------------
// 13. ReplaceGoogleSearch
// ---------------------------------------------------------------------------

static REPLACE_GOOGLE_ENGINE_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Off",
        value: "off",
    },
    SelectChoice {
        label: "Custom Engine",
        value: "custom",
    },
    SelectChoice {
        label: "Google",
        value: "Google",
    },
    SelectChoice {
        label: "DuckDuckGo",
        value: "DuckDuckGo",
    },
    SelectChoice {
        label: "Brave",
        value: "Brave",
    },
    SelectChoice {
        label: "Bing",
        value: "Bing",
    },
    SelectChoice {
        label: "Yahoo",
        value: "Yahoo",
    },
    SelectChoice {
        label: "Yandex",
        value: "Yandex",
    },
    SelectChoice {
        label: "GitHub",
        value: "GitHub",
    },
    SelectChoice {
        label: "Reddit",
        value: "Reddit",
    },
    SelectChoice {
        label: "Wikipedia",
        value: "Wikipedia",
    },
    SelectChoice {
        label: "Startpage",
        value: "Startpage",
    },
    SelectChoice {
        label: "Kagi",
        value: "Kagi",
    },
];

static REPLACE_GOOGLE_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "customEngineURL",
        label: "Custom Engine URL",
        description: "The URL of your Engine",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://example.com/search?q=",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "replacementEngine",
        label: "Replacement Engine",
        description:
            "Search engine that opens instead of Google when you open a Google search link",
        kind: SettingKind::Select {
            default: "off",
            options: REPLACE_GOOGLE_ENGINE_CHOICES,
        },
        requires_restart: false,
    },
];

static REPLACE_GOOGLE_SEARCH_SPEC: PluginSpec = PluginSpec {
    id: "replaceGoogleSearch",
    name: "ReplaceGoogleSearch",
    description: "Replaces the Google search with different Engine(s)",
    authors: &["GibsonHF"],
    tags: &["Utility", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OPEN_URL,
    settings: REPLACE_GOOGLE_SETTINGS,
};

pub(super) struct ReplaceGoogleSearchPlugin;

/// Engine chosen while the plugin is on, read when a link is opened. `None` while it is off.
static REPLACE_GOOGLE_ENGINE: LazyLock<Mutex<Option<(String, String)>>> =
    LazyLock::new(|| Mutex::new(None));

/// Rewrites a Google search link that is being opened to the chosen engine. Messages stay as sent.
pub fn rewrite_google_search_if_active(url: &str) -> Option<String> {
    let guard = REPLACE_GOOGLE_ENGINE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (engine, custom_url) = guard.as_ref()?;
    ReplaceGoogleSearchPlugin::rewrite_google_search_url(url, engine, custom_url)
}

impl ReplaceGoogleSearchPlugin {
    fn engine_template<'a>(engine: &str, custom_url: &'a str) -> Option<&'a str> {
        match engine {
            "off" | "" => None,
            "custom" => {
                let trimmed = custom_url.trim();
                let probe = trimmed.replace("{query}", "q").replace("%s", "q");
                if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
                    && parse_http_url(&probe).is_some()
                {
                    Some(trimmed)
                } else {
                    None
                }
            }
            "Google" => Some("https://www.google.com/search?q="),
            "DuckDuckGo" => Some("https://duckduckgo.com/?q="),
            "Brave" => Some("https://search.brave.com/search?q="),
            "Bing" => Some("https://www.bing.com/search?q="),
            "Yahoo" => Some("https://search.yahoo.com/search?p="),
            "Yandex" => Some("https://yandex.com/search/?text="),
            "GitHub" => Some("https://github.com/search?q="),
            "Reddit" => Some("https://www.reddit.com/search/?q="),
            "Wikipedia" => Some("https://en.wikipedia.org/w/index.php?search="),
            "Startpage" => Some("https://www.startpage.com/sp/search?query="),
            "Kagi" => Some("https://kagi.com/search?q="),
            _ => None,
        }
    }

    fn effective_engine<'a>(ctx: &'a PluginContext<'_>) -> &'a str {
        let primary = ctx.str("replacementEngine");
        if primary != "off" && !primary.is_empty() {
            return primary;
        }
        ctx.config
            .plugin_setting_str(REPLACE_GOOGLE_SEARCH_SPEC.id, "engine", "off")
    }

    fn rewrite_google_search_url(url: &str, engine: &str, custom_url: &str) -> Option<String> {
        let template = Self::engine_template(engine, custom_url)?;
        let parts = parse_http_url(url)?;
        if !is_google_host(&parts.host_lower) || parts.path != "/search" {
            return None;
        }
        let q = get_query_param(parts.query?, "q")?;
        if q.is_empty() {
            return None;
        }
        let encoded_q = percent_encode(&percent_decode(q, true));
        let rebuilt = if template.contains("{query}") {
            template.replace("{query}", &encoded_q)
        } else if template.contains("%s") {
            template.replace("%s", &encoded_q)
        } else {
            format!("{template}{encoded_q}")
        };
        if rebuilt != url {
            Some(rebuilt)
        } else {
            None
        }
    }
}

impl NativePlugin for ReplaceGoogleSearchPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &REPLACE_GOOGLE_SEARCH_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.on_settings_changed(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let engine = Self::effective_engine(ctx).to_owned();
        let custom_url = ctx.str("customEngineURL").to_owned();
        *REPLACE_GOOGLE_ENGINE
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((engine, custom_url));
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        *REPLACE_GOOGLE_ENGINE
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

// ---------------------------------------------------------------------------
// 14. ReverseImageSearch
// ---------------------------------------------------------------------------

static REVERSE_IMAGE_SEARCH_SPEC: PluginSpec = PluginSpec {
    id: "reverseImageSearch",
    name: "ReverseImageSearch",
    description: "Adds ImageSearch to image context menus",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE,
    settings: &[],
};

pub(super) struct ReverseImageSearchPlugin;

impl ReverseImageSearchPlugin {
    fn build_engine_url(engine: &str, image_url: &str) -> Option<String> {
        let _ = parse_http_url(image_url)?;
        let enc = percent_encode(image_url);
        let url = match engine.to_ascii_lowercase().as_str() {
            "google" | "lens" => format!("https://lens.google.com/uploadbyurl?url={enc}"),
            "yandex" => format!("https://yandex.com/images/search?rpt=imageview&url={enc}"),
            "saucenao" => format!("https://saucenao.com/search.php?url={enc}"),
            "iqdb" => format!("https://iqdb.org/?url={enc}"),
            "bing" => format!("https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:{enc}"),
            "tineye" => format!("https://www.tineye.com/search?url={enc}"),
            "imgops" => {
                let stripped = image_url
                    .strip_prefix("https://")
                    .or_else(|| image_url.strip_prefix("http://"))
                    .unwrap_or(image_url);
                format!("https://imgops.com/{stripped}")
            }
            _ => return None,
        };
        Some(url)
    }

    fn all_engine_urls(image_url: &str) -> Vec<(&'static str, String)> {
        const ENGINES: &[(&str, &str)] = &[
            ("Google Lens", "google"),
            ("Yandex", "yandex"),
            ("SauceNAO", "saucenao"),
            ("IQDB", "iqdb"),
            ("Bing", "bing"),
            ("TinEye", "tineye"),
            ("ImgOps", "imgops"),
        ];
        ENGINES
            .iter()
            .filter_map(|&(label, key)| {
                Self::build_engine_url(key, image_url).map(|u| (label, u))
            })
            .collect()
    }
}

impl NativePlugin for ReverseImageSearchPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &REVERSE_IMAGE_SEARCH_SPEC
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |text| {
            let trimmed = text.trim();
            let rest = trimmed
                .strip_prefix("/ris ")
                .or_else(|| trimmed.strip_prefix("/reverseimagesearch "))?;
            let mut tokens = rest.split_whitespace();
            let first = tokens.next()?;
            if let Some(second) = tokens.next() {
                if let Some(single) = Self::build_engine_url(first, second) {
                    return Some(single);
                }
            }
            let links = Self::all_engine_urls(first);
            if links.is_empty() {
                return None;
            }
            let formatted: Vec<String> = links
                .into_iter()
                .map(|(label, url)| format!("{label}: <{url}>"))
                .collect();
            Some(formatted.join("\n"))
        })
    }
}

// ---------------------------------------------------------------------------
// 15. ReviewDB
// ---------------------------------------------------------------------------

static REVIEW_DB_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "authorize",
        label: "Authorize",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "ReviewDB authorization token",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "notifyReviews",
        label: "Notify Reviews",
        description: "Notify about new reviews on startup",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showWarning",
        label: "Show Warning",
        description: "Display warning to be respectful at the top of the reviews list",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "hideTimestamps",
        label: "Hide Timestamps",
        description: "Hide timestamps on reviews",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "hideBlockedUsers",
        label: "Hide Blocked Users",
        description: "Hide reviews from blocked users",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "buttons",
        label: "Buttons",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "ReviewDB profile action",
        },
        requires_restart: false,
    },
];

static REVIEW_DB_SPEC: PluginSpec = PluginSpec {
    id: "reviewDB",
    name: "ReviewDB",
    description: "Review other users (Adds a new settings to profiles)",
    authors: &["GibsonHF"],
    tags: &["Friends", "Servers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0
            | HookCaps::DYNAMIC_THEME.0
            | HookCaps::LOCAL_STORE.0
            | HookCaps::NOTIFICATIONS.0,
    ),
    settings: REVIEW_DB_SETTINGS,
};

pub(super) struct ReviewDbPlugin;

impl ReviewDbPlugin {
    fn user_reviews_endpoint(user_id: &str) -> Option<String> {
        if !is_snowflake(user_id) {
            return None;
        }
        Some(format!(
            "https://manti.vendicated.dev/api/reviewdb/users/{user_id}/reviews"
        ))
    }

    fn sync_preferences(&self, ctx: &PluginContext<'_>) {
        let authorized = !ctx.str("authorize").trim().is_empty();
        ctx.save_store(&serde_json::json!({
            "authorized": authorized,
            "notifyReviews": ctx.bool("notifyReviews"),
            "showWarning": ctx.bool("showWarning"),
            "hideTimestamps": ctx.bool("hideTimestamps"),
            "hideBlockedUsers": ctx.bool("hideBlockedUsers"),
            "apiBase": "https://manti.vendicated.dev/api/reviewdb",
        }));
    }
}

impl NativePlugin for ReviewDbPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &REVIEW_DB_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
        self.sync_preferences(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
        self.sync_preferences(ctx);
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let mut css = String::from(
            "/* Phencord: ReviewDB */\n.vc-rdb-view { display: flex; flex-direction: column; gap: 8px; }\n",
        );
        if !ctx.bool("showWarning") {
            css.push_str(".vc-rdb-warning { display: none !important; }\n");
        }
        if ctx.bool("hideTimestamps") {
            css.push_str(".vc-rdb-review-timestamp { display: none !important; }\n");
        }
        if ctx.bool("hideBlockedUsers") {
            css.push_str(".vc-rdb-review-blocked { display: none !important; }\n");
        }
        Some(css)
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |text| {
            let id = text.trim().strip_prefix("/reviewdb ")?.trim();
            Self::user_reviews_endpoint(id)
        })
    }
}
