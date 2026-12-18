//! Native Discord Phoenix runtime support status classification for built-in plugins.
//!
//! Tracks which visible Vencord-ported plugins do not yet have a native GPUI hook or target
//! Electron/React/paywall features unavailable on Discord Phoenix so the Plugins UI marks them
//! clearly instead of silently showing empty toggles.

use std::sync::Arc;

use super::availability::{
    cached_modal_notice, cached_partial_notice, cached_support, TargetPlatform, UnavailabilityKind,
};
use super::registry::canonical_plugin_id;

/// Runtime support tier for a built-in Phencord plugin on Discord Phoenix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginSupport {
    /// Works natively on Discord Phoenix (binary/bus/OS/UI/ManaTheme hook).
    Native,
    /// No native Discord Phoenix GPUI hook yet (CSS/config placeholder only).
    NotYetWorking,
    /// Depends on browser/Electron/React internals absent from Phoenix, or is intentionally unsupported.
    UnsupportedOnPhoenix,
    /// Discord Phoenix already has the feature itself, the plugin adds nothing.
    BuiltIntoDiscord,
    /// Works on other platforms/builds, but this platform or Discord scan lacks what it needs.
    UnavailableOnPlatform {
        platform: TargetPlatform,
        kind: UnavailabilityKind,
        missing: Arc<str>,
    },
}

impl PluginSupport {
    /// Returns `true` when the plugin has an active native implementation on this platform/build.
    pub fn is_working(&self) -> bool {
        matches!(self, Self::Native)
    }

    /// Returns `true` when this platform or running Discord build lacks what the plugin needs.
    #[cfg(test)]
    pub fn is_unavailable_on_platform(&self) -> bool {
        matches!(self, Self::UnavailableOnPlatform { .. })
    }

    /// Short badge text rendered on plugin cards for non-working plugins.
    pub fn card_badge(&self) -> Option<&'static str> {
        match self {
            Self::Native => None,
            Self::NotYetWorking => Some("Not working yet"),
            Self::UnsupportedOnPhoenix => Some("Unsupported on Phoenix"),
            Self::BuiltIntoDiscord => Some("Built into Discord"),
            Self::UnavailableOnPlatform { platform, kind, .. } => {
                Some(platform.unavailable_badge(*kind))
            }
        }
    }

    /// Human-readable reason string for logs and subsystem health status when unavailable.
    pub fn unavailable_reason(&self) -> Option<&str> {
        match self {
            Self::UnavailableOnPlatform { missing, .. } => Some(missing.as_ref()),
            _ => None,
        }
    }

    /// Detailed warning card `(title, body)` rendered inside the plugin info/settings modal.
    pub fn modal_notice(&self) -> Option<(Arc<str>, Arc<str>)> {
        match self {
            Self::Native => None,
            Self::NotYetWorking => Some((
                Arc::from("Not working yet"),
                Arc::from("This plugin does not have a native Discord Phoenix GPUI hook yet, so enabling it will not change the Discord interface."),
            )),
            Self::UnsupportedOnPhoenix => Some((
                Arc::from("Unsupported on Discord Phoenix"),
                Arc::from("This plugin depends on browser, Electron, or React internals that do not exist in Discord Phoenix, or is intentionally unsupported here, so enabling it has no effect."),
            )),
            Self::BuiltIntoDiscord => Some((
                Arc::from("Built into Discord"),
                Arc::from("Discord Phoenix already has this feature, so enabling the plugin changes nothing. Its description says where to find it."),
            )),
            Self::UnavailableOnPlatform {
                platform,
                kind,
                missing,
            } => {
                let title = Arc::from(platform.unavailable_badge(*kind));
                let body = match kind {
                    UnavailabilityKind::Scan => Arc::from(format!(
                        "This Discord build lacks {missing}, so Phencord attaches no hooks for this plugin."
                    )),
                    UnavailabilityKind::Os => Arc::from(format!(
                        "Phencord does not have {missing} on {} yet, so this plugin attaches no hooks here.",
                        platform.os.label()
                    )),
                    UnavailabilityKind::Arch => Arc::from(format!(
                        "This plugin depends on {missing}, which is not supported on {} yet, so its hooks will not be attached.",
                        platform.arch_label()
                    )),
                };
                Some((title, body))
            }
        }
    }
}

/// Plugins that depend on browser/Electron/React internals or are intentionally unsupported here.
pub const UNSUPPORTED_ON_PHOENIX_IDS: &[&str] = &[
    "consoleJanitor",
    "consoleShortcuts",
    "crashHandler",
    "f8break",
    "fixCodeblockGap",
    "noDevtoolsWarning",
    "permissionFreeWill",
    "reactErrorDecoder",
    "spotifyCrack",
    "themeAttributes",
];

/// UI plugins that currently only emit CSS/config without a native Discord Phoenix GPUI hook.
pub const NOT_YET_WORKING_IDS: &[&str] = &[
    "_api/badges",
    "_api/contextMenu",
    "_api/notices",
    "_core/concatenatedComponentExtractor",
    "_core/fixDiscordCss",
    "accountPanelServerProfile",
    "addAttachments",
    "alwaysAnimate",
    "alwaysTrust",
    "betterGifPicker",
    "betterUploadButton",
    "colorSighted",
    "copyEmojiMarkdown",
    "decor",
    "directFileDownload.desktop",
    "editUsers",
    "favEmojiFirst",
    "fixSpotifyEmbeds.desktop",
    "friendInvites",
    "gifProviderSwitcher",
    "greetStickerPicker",
    "imageLink",
    "imageZoom",
    "implicitRelationships",
    "mentionAvatars",
    "messageClickActions",
    "mutedServersActivityBadge",
    "mutualGroupDMs",
    "noBlockedMessages",
    "noOnboardingDelay",
    "noProfileThemes",
    "noServerEmojis",
    "oneko",
    "overrideForumDefaults",
    "pauseInvitesForever",
    "pictureInPicture",
    "previewMessage",
    "quickReply",
    "revealAllSpoilers",
    "reverseImageSearch",
    "reviewDB",
    "roleColorEverywhere",
    "shikiCodeblocks.desktop",
    "showConnections",
    "userMessagesPronouns",
    "usrbg",
    "validUser",
    "vencordToolbox",
    "viewIcons",
    "voiceMessages",
];

/// Plugins whose feature Discord Phoenix already has on its own.
pub const BUILT_INTO_DISCORD_IDS: &[&str] = &["copyUserURLs", "pinDms", "summaries", "voiceDownload"];

/// Static Phoenix support classification (before platform and scan checks).
pub fn static_plugin_support(plugin_id: &str) -> PluginSupport {
    let cid = canonical_plugin_id(plugin_id);
    if UNSUPPORTED_ON_PHOENIX_IDS.contains(&cid) {
        return PluginSupport::UnsupportedOnPhoenix;
    }
    if NOT_YET_WORKING_IDS.contains(&cid) {
        return PluginSupport::NotYetWorking;
    }
    if BUILT_INTO_DISCORD_IDS.contains(&cid) {
        return PluginSupport::BuiltIntoDiscord;
    }
    PluginSupport::Native
}

/// Returns the cached Discord Phoenix runtime support status for `plugin_id` without allocating.
pub fn plugin_support(plugin_id: &str) -> PluginSupport {
    cached_support(plugin_id).unwrap_or_else(|| static_plugin_support(plugin_id))
}

/// Returns the cached modal notice `(title, body)` for a `Native` plugin running with partial
/// hook or architecture support on this platform/build, or `None` when fully supported.
pub fn plugin_partial_notice(plugin_id: &str) -> Option<(Arc<str>, Arc<str>)> {
    cached_partial_notice(plugin_id)
}

/// Returns the cached warning card `(title, body)` rendered by both the generic plugin modal
/// and the FakeNitro modal (status notice when non-Native, else partial-availability notice).
pub fn plugin_modal_notice(plugin_id: &str) -> Option<(Arc<str>, Arc<str>)> {
    cached_modal_notice(plugin_id).or_else(|| static_plugin_support(plugin_id).modal_notice())
}
