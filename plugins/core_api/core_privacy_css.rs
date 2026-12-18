use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};

use phencord_common::PhencordConfig;
use serde::{Deserialize, Serialize};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
    filter_url_query_params, mutate_json_content, rewrite_urls_in_text,
};

use super::locks::{read_lock, write_lock};
use crate::plugin_bus::telemetry;

// ---------------------------------------------------------------------------
// 3. NoTrack (`_core/noTrack`) — Required Core
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct NoTrackSnapshot {
    pub active: bool,
    pub disable_analytics: bool,
    pub enable_sentry: bool,
    pub blocked_events: u64,
    pub stripped_fields: u64,
}

impl Default for NoTrackSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            disable_analytics: true,
            enable_sentry: false,
            blocked_events: 0,
            stripped_fields: 0,
        }
    }
}

static NO_TRACK_STATE: LazyLock<RwLock<NoTrackSnapshot>> =
    LazyLock::new(|| RwLock::new(NoTrackSnapshot::default()));

const NO_TRACK_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "disableAnalytics",
        label: "Disable Analytics",
        description: "Block Discord's analytics (science) and metrics uploads",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "enableSentry",
        label: "Enable Sentry",
        description: "Allow Sentry crash reporting (disabled by default)",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
];

const NO_TRACK_SPEC: PluginSpec = PluginSpec {
    id: "_core/noTrack",
    name: "NoTrack",
    description: "Disable Discord's tracking (analytics/'science'), metrics and Sentry crash reporting",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: false,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: NO_TRACK_SETTINGS,
};

/// The Phencord page's "Block Discord Analytics" switch is on while `NoTrack` blocks both the
/// uploads and the crash reports.
pub fn analytics_switch_on(cfg: &PhencordConfig) -> bool {
    cfg.plugin_setting_bool(NO_TRACK_SPEC.id, "disableAnalytics", true)
        && !cfg.plugin_setting_bool(NO_TRACK_SPEC.id, "enableSentry", false)
}

/// The page switch sets both `NoTrack` settings.
pub fn set_analytics_switch(cfg: &mut PhencordConfig, on: bool) {
    cfg.set_plugin_setting(NO_TRACK_SPEC.id, "disableAnalytics", on.into());
    cfg.set_plugin_setting(NO_TRACK_SPEC.id, "enableSentry", (!on).into());
}

const ANALYTICS_PAYLOAD_KEYS: &[&str] = &[
    "analytics_location",
    "analytics_source",
    "client_track_timestamp",
    "science_context",
    "telemetry",
];

const SENTRY_PAYLOAD_KEYS: &[&str] = &["sentry_trace", "baggage"];

const DISCORD_ANALYTICS_QUERY_PARAMS: &[&str] = &[
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_term",
    "utm_content",
    "discord_analytics",
    "client_track_timestamp",
];

fn is_discord_app_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or("");
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "discord.com" | "www.discord.com" | "ptb.discord.com" | "canary.discord.com" | "discordapp.com"
    )
}

fn sanitize_discord_tracking_url(url: &str) -> Option<String> {
    if !is_discord_app_url(url) {
        return None;
    }
    filter_url_query_params(url, |key| {
        let lower = key.to_ascii_lowercase();
        DISCORD_ANALYTICS_QUERY_PARAMS.contains(&lower.as_str())
    })
}

pub(super) struct NoTrackPlugin;

impl NoTrackPlugin {
    fn sync_state(ctx: &PluginContext<'_>) {
        let disable_analytics = ctx.bool("disableAnalytics");
        {
            let mut st = write_lock(&NO_TRACK_STATE);
            st.active = true;
            st.disable_analytics = disable_analytics;
            st.enable_sentry = ctx.bool("enableSentry");
        }
        telemetry::set_blocking(disable_analytics);
    }
}

impl NativePlugin for NoTrackPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_TRACK_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        Self::sync_state(ctx);
        // Discord reads its crash-report switch once while starting: `enableSentry` needs a restart.
        telemetry::apply_crash_reports_at_boot(!ctx.bool("enableSentry"));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        Self::sync_state(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        *write_lock(&NO_TRACK_STATE) = NoTrackSnapshot::default();
        telemetry::set_blocking(false);
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let disable_analytics = ctx.bool("disableAnalytics");
        let enable_sentry = ctx.bool("enableSentry");
        let mut modified = false;
        let mut stripped = 0u64;

        if let Some(obj) = msg.as_object_mut() {
            if disable_analytics {
                for &key in ANALYTICS_PAYLOAD_KEYS {
                    if obj.remove(key).is_some() {
                        modified = true;
                        stripped += 1;
                    }
                }
            }
            if !enable_sentry {
                for &key in SENTRY_PAYLOAD_KEYS {
                    if obj.remove(key).is_some() {
                        modified = true;
                        stripped += 1;
                    }
                }
            }
        }

        if disable_analytics
            && mutate_json_content(msg, |content| {
                rewrite_urls_in_text(content, sanitize_discord_tracking_url)
            })
        {
            modified = true;
            stripped += 1;
        }

        if stripped > 0 {
            let mut st = write_lock(&NO_TRACK_STATE);
            st.stripped_fields = st.stripped_fields.saturating_add(stripped);
        }

        modified
    }
}

#[allow(dead_code)]
pub fn no_track_snapshot() -> NoTrackSnapshot {
    *read_lock(&NO_TRACK_STATE)
}

/// Returns `true` when `NoTrack` is active and `url_or_path` targets a Discord analytics,
/// metrics, or (unless `enableSentry` is enabled) Sentry crash-reporting endpoint.
#[allow(dead_code)]
pub fn should_block_telemetry_endpoint(url_or_path: &str) -> bool {
    let lower = url_or_path.to_ascii_lowercase();
    let (active, disable_analytics, enable_sentry) = {
        let st = read_lock(&NO_TRACK_STATE);
        (st.active, st.disable_analytics, st.enable_sentry)
    };
    if !active {
        return false;
    }

    let is_sentry = lower.contains("sentry.io")
        || lower.contains("/error-reporting-proxy")
        || lower.contains("/sentry/");
    if is_sentry && !enable_sentry {
        let mut st = write_lock(&NO_TRACK_STATE);
        st.blocked_events = st.blocked_events.saturating_add(1);
        return true;
    }

    let is_analytics = lower.contains("/science")
        || lower.contains("/metrics")
        || lower.contains("/track")
        || lower.contains("analytics.discord");
    if is_analytics && disable_analytics {
        let mut st = write_lock(&NO_TRACK_STATE);
        st.blocked_events = st.blocked_events.saturating_add(1);
        return true;
    }

    false
}

/// Returns `true` when a `TRACK` event is dropped under current `NoTrack` settings: the whole
/// `/science` batch is dropped, so no event is exempt.
#[allow(dead_code)]
pub fn should_block_track_event(_event_name: &str) -> bool {
    let (active, disable_analytics) = {
        let st = read_lock(&NO_TRACK_STATE);
        (st.active, st.disable_analytics)
    };
    if !active || !disable_analytics {
        return false;
    }
    let mut st = write_lock(&NO_TRACK_STATE);
    st.blocked_events = st.blocked_events.saturating_add(1);
    true
}

// ---------------------------------------------------------------------------
// 4. FixDiscordCss (`_core/fixDiscordCss`) — Required Core
// ---------------------------------------------------------------------------

static FIX_DISCORD_CSS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Non-destructive CSS polish & performance fixes (avoids overriding semantic color tokens
/// so native Light/Dark/Ash/Onyx/Nitro themes remain untouched).
const FIX_DISCORD_CSS_RULES: &str = r#"/* Phencord FixDiscordCss — mitigates Discord's expensive :has(.gameOption_) layout lag & scroll jank */
:root {
    --phencord-fix-discord-css: 1;
}
[class*="gameOption_"],
[class*="membersWrap_"],
[class*="messagesWrapper_"] {
    contain: layout style;
}
[class*="scroller_"] {
    overflow-anchor: auto;
    will-change: auto;
}
[class*="layerContainer_"] [class*="backdrop_"] {
    contain: strict;
}
"#;

const FIX_DISCORD_CSS_SPEC: PluginSpec = PluginSpec {
    id: "_core/fixDiscordCss",
    name: "FixDiscordCss",
    description: "Fixes Discord's css lag",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: false,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

pub(super) struct FixDiscordCssPlugin;

impl NativePlugin for FixDiscordCssPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &FIX_DISCORD_CSS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        FIX_DISCORD_CSS_ACTIVE.store(true, Ordering::Release);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        FIX_DISCORD_CSS_ACTIVE.store(false, Ordering::Release);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(FIX_DISCORD_CSS_RULES.to_owned())
    }
}

#[allow(dead_code)]
pub fn is_fix_discord_css_active() -> bool {
    FIX_DISCORD_CSS_ACTIVE.load(Ordering::Acquire)
}
