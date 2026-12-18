//! AlwaysTrust and BetterYouTubeEmbeds plugins.

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::{host_matches, parse_http_url};

// ---------------------------------------------------------------------------
// 1. AlwaysTrust
// ---------------------------------------------------------------------------

static ALWAYS_TRUST_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "domain",
        label: "Domain",
        description: "Remove the untrusted domain popup when opening links",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "file",
        label: "File",
        description: "Remove the 'Potentially Dangerous Download' popup when opening links",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
];

static ALWAYS_TRUST_SPEC: PluginSpec = PluginSpec {
    id: "alwaysTrust",
    name: "AlwaysTrust",
    description: "Removes the annoying untrusted domain and suspicious file popup",
    authors: &["GibsonHF"],
    tags: &["Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0 | HookCaps::LOCAL_STORE.0,
    ),
    settings: ALWAYS_TRUST_SETTINGS,
};

pub(super) struct AlwaysTrustPlugin;

impl AlwaysTrustPlugin {
    fn sync_policy(&self, ctx: &PluginContext<'_>) {
        let trust_domain = ctx.bool("domain");
        let trust_file = ctx.bool("file");
        ctx.save_store(&serde_json::json!({
            "trust_all_domains": trust_domain,
            "trust_all_files": trust_file,
        }));
    }

    fn is_trusted_domain_url(url: &str, trust_all_domains: bool) -> bool {
        let Some(parts) = parse_http_url(url) else {
            return false;
        };
        if trust_all_domains {
            return !parts.host_lower.is_empty();
        }
        host_matches(&parts.host_lower, "discord.com")
            || host_matches(&parts.host_lower, "discordapp.com")
            || host_matches(&parts.host_lower, "discordapp.net")
    }
}

impl NativePlugin for AlwaysTrustPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ALWAYS_TRUST_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
        self.sync_policy(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
        self.sync_policy(ctx);
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let trust_domain = ctx.bool("domain");
        let trust_file = ctx.bool("file");
        if !trust_domain && !trust_file {
            return None;
        }
        let mut css = String::from("/* Phencord: AlwaysTrust */\n");
        if trust_domain {
            css.push_str(
                "[class*='untrustedLinkModal'], [class*='maskedLinkWarning'] { display: none !important; }\n",
            );
        }
        if trust_file {
            css.push_str(
                "[class*='suspiciousDownloadModal'], [class*='dangerousFileWarning'] { display: none !important; }\n",
            );
        }
        Some(css)
    }

    fn on_incoming_message(&self, msg: &mut serde_json::Value, ctx: &PluginContext<'_>) -> bool {
        let trust_domain = ctx.bool("domain");
        let trust_file = ctx.bool("file");
        if !trust_domain && !trust_file {
            return false;
        }
        let mut changed = false;

        if trust_domain {
            if let Some(embeds) = msg.get_mut("embeds").and_then(|v| v.as_array_mut()) {
                for embed in embeds {
                    let Some(obj) = embed.as_object_mut() else {
                        continue;
                    };
                    let has_valid_url = obj
                        .get("url")
                        .and_then(|v| v.as_str())
                        .is_some_and(|u| Self::is_trusted_domain_url(u, true));
                    if has_valid_url {
                        if obj.remove("untrusted").is_some() {
                            changed = true;
                        }
                        if obj.remove("suspicious_link").is_some() {
                            changed = true;
                        }
                    }
                }
            }
        }

        if trust_file {
            if let Some(attachments) = msg.get_mut("attachments").and_then(|v| v.as_array_mut()) {
                for att in attachments {
                    let Some(obj) = att.as_object_mut() else {
                        continue;
                    };
                    if obj.remove("suspicious").is_some() {
                        changed = true;
                    }
                    if obj.remove("dangerous_download").is_some() {
                        changed = true;
                    }
                }
            }
        }

        changed
    }
}

// ---------------------------------------------------------------------------
// 2. BetterYouTubeEmbeds
// ---------------------------------------------------------------------------

static BETTER_YT_EMBEDS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "fixBlockedEmbeds",
        label: "Fix Blocked Embeds",
        description: "Restore videos blocked from displaying in Discord, for example by UMG",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "blockAds",
        label: "Block Ads",
        description: "Blocks ads in YouTube embeds and WatchTogether. Video may take some seconds to load, due to YouTube's anti-ad measures",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static BETTER_YT_EMBEDS_SPEC: PluginSpec = PluginSpec {
    id: "betterYoutubeEmbeds.desktop",
    name: "BetterYouTubeEmbeds",
    description: "Block ads & bypass UMG blocks",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: BETTER_YT_EMBEDS_SETTINGS,
};

pub(super) struct BetterYouTubeEmbedsPlugin;

impl NativePlugin for BetterYouTubeEmbedsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_YT_EMBEDS_SPEC
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        crate::cef_embed::set_options(crate::cef_embed::Options {
            block_ads: ctx.bool("blockAds"),
            fix_blocked_embeds: ctx.bool("fixBlockedEmbeds"),
        });
    }
}
