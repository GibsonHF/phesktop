//! FixSpotifyEmbeds and GifProviderSwitcher plugins.

use crate::plugins::api::{
    mutate_json_content, rewrite_urls_in_text, HookCaps, NativePlugin, PluginContext, PluginSpec,
    SelectChoice, SettingDef, SettingKind,
};

use super::helpers::{
    get_query_param, host_matches, mutate_embed_urls,
    parse_http_url, percent_decode, percent_encode,
};

// ---------------------------------------------------------------------------
// 8. FixSpotifyEmbeds
// ---------------------------------------------------------------------------

static FIX_SPOTIFY_EMBEDS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "volume",
    label: "Volume",
    description: "The volume % to set for spotify embeds. Anything above 10% is veeeery loud",
    kind: SettingKind::Number {
        default: 10.0,
        min: 0.0,
        max: 100.0,
        step: 5.0,
        unit: "%",
    },
    requires_restart: false,
}];

static FIX_SPOTIFY_EMBEDS_SPEC: PluginSpec = PluginSpec {
    id: "fixSpotifyEmbeds.desktop",
    name: "FixSpotifyEmbeds",
    description: "Fixes spotify embeds being incredibly loud by letting you customise the volume",
    authors: &["GibsonHF"],
    tags: &["Media", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: FIX_SPOTIFY_EMBEDS_SETTINGS,
};

pub(super) struct FixSpotifyEmbedsPlugin;

// The Spotify player is a web page Discord builds from the link itself; its volume can only be
// set inside that page or through the audio session of the web view process. Rewriting links
// changes nothing there and breaks invites (`pt`) and podcast times (`t`), so the plugin
// attaches nothing until the player can be reached.
impl NativePlugin for FixSpotifyEmbedsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FIX_SPOTIFY_EMBEDS_SPEC
    }
}

// ---------------------------------------------------------------------------
// 9. GifProviderSwitcher
// ---------------------------------------------------------------------------

static GIF_PROVIDER_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Tenor",
        value: "tenor",
    },
    SelectChoice {
        label: "Giphy",
        value: "giphy",
    },
    SelectChoice {
        label: "Klipy",
        value: "klipy",
    },
];

static GIF_PROVIDER_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "provider",
    label: "Provider",
    description: "The provider to use. You can also change this directly in the GIF picker",
    kind: SettingKind::Select {
        default: "tenor",
        options: GIF_PROVIDER_CHOICES,
    },
    requires_restart: false,
}];

static GIF_PROVIDER_SWITCHER_SPEC: PluginSpec = PluginSpec {
    id: "gifProviderSwitcher",
    name: "GifProviderSwitcher",
    description: "Allows you to use Tenor or Giphy GIF search instead of Klipy",
    authors: &["GibsonHF"],
    tags: &["Media", "Chat", "Emotes"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0 | HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0,
    ),
    settings: GIF_PROVIDER_SETTINGS,
};

pub(super) struct GifProviderSwitcherPlugin;

impl GifProviderSwitcherPlugin {
    fn search_url(provider: &str, query: &str) -> String {
        let trimmed = query.trim();
        let slug: String = trimmed
            .split_whitespace()
            .map(percent_encode)
            .collect::<Vec<_>>()
            .join("-");
        match provider {
            "giphy" => format!("https://giphy.com/search/{slug}"),
            "klipy" => format!("https://klipy.com/search?q={}", percent_encode(trimmed)),
            _ => format!("https://tenor.com/search/{slug}-gifs"),
        }
    }

    fn rewrite_search_url(url: &str, provider: &str) -> Option<String> {
        let parts = parse_http_url(url)?;
        let query_text = if host_matches(&parts.host_lower, "klipy.com")
            && parts.path.starts_with("/search")
        {
            parts
                .query
                .and_then(|q| get_query_param(q, "q"))
                .filter(|q| !q.is_empty())
                .map(|q| percent_decode(q, true))
        } else if host_matches(&parts.host_lower, "tenor.com")
            && parts.path.starts_with("/search/")
        {
            let seg = parts
                .path
                .trim_start_matches("/search/")
                .trim_end_matches('/')
                .trim_end_matches("-gifs");
            if seg.is_empty() {
                None
            } else {
                Some(percent_decode(seg, false).replace('-', " "))
            }
        } else if host_matches(&parts.host_lower, "giphy.com")
            && parts.path.starts_with("/search/")
        {
            let seg = parts.path.trim_start_matches("/search/").trim_end_matches('/');
            if seg.is_empty() {
                None
            } else {
                Some(percent_decode(seg, false).replace('-', " "))
            }
        } else {
            None
        }?;

        let target = Self::search_url(provider, &query_text);
        if target != url {
            Some(target)
        } else {
            None
        }
    }
}

impl NativePlugin for GifProviderSwitcherPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &GIF_PROVIDER_SWITCHER_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let provider = match ctx.str("provider") {
            "giphy" => "giphy",
            "klipy" => "klipy",
            _ => "tenor",
        };
        Some(format!(
            "/* Phencord: GifProviderSwitcher (provider={provider}) */\n:root {{ --phencord-gif-provider: \"{provider}\"; }}\n.vc-gif-provider-switcher {{ display: inline-flex; gap: 4px; align-items: center; }}\n"
        ))
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let provider = ctx.str("provider");
        mutate_json_content(msg, |text| {
            if let Some(rest) = text.trim().strip_prefix("/gif ") {
                let q = rest.trim();
                if !q.is_empty() {
                    return Some(Self::search_url(provider, q));
                }
            }
            rewrite_urls_in_text(text, |url| Self::rewrite_search_url(url, provider))
        })
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let provider = ctx.str("provider");
        let c1 = mutate_json_content(msg, |text| {
            rewrite_urls_in_text(text, |url| Self::rewrite_search_url(url, provider))
        });
        let c2 = mutate_embed_urls(msg, |url| Self::rewrite_search_url(url, provider));
        c1 || c2
    }
}
