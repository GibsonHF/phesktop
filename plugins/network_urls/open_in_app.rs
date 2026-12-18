//! OpenInApp native URI mapper plugin.

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind};

use super::helpers::{is_valid_id_token, parse_http_url};

// ---------------------------------------------------------------------------
// 12. OpenInApp
// ---------------------------------------------------------------------------

static OPEN_IN_APP_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "spotify",
        label: "Spotify",
        description: "Open Spotify links in the Spotify app",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "steam",
        label: "Steam",
        description: "Open Steam links in the Steam app",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "epic",
        label: "Epic",
        description: "Open Epic Games links in the Epic Games Launcher",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "tidal",
        label: "Tidal",
        description: "Open Tidal links in the Tidal app",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "itunes",
        label: "iTunes",
        description: "Open Apple Music links in the iTunes app",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

static OPEN_IN_APP_SPEC: PluginSpec = PluginSpec {
    id: "openInApp",
    name: "OpenInApp",
    description: "Open links in their respective apps instead of your browser",
    authors: &["GibsonHF"],
    tags: &["Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OPEN_URL,
    settings: OPEN_IN_APP_SETTINGS,
};

pub(super) struct OpenInAppPlugin;

impl OpenInAppPlugin {
    fn map_to_native_uri(
        url: &str,
        spotify: bool,
        steam: bool,
        epic: bool,
        tidal: bool,
        itunes: bool,
    ) -> Option<String> {
        let parts = parse_http_url(url)?;
        let host = parts.host_lower.as_str();

        if spotify && matches!(host, "open.spotify.com" | "play.spotify.com") {
            let mut segs: Vec<&str> = parts
                .path
                .trim_start_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            if segs.first().is_some_and(|s| s.starts_with("intl-")) {
                segs.remove(0);
            }
            if segs.first().copied() == Some("embed") {
                segs.remove(0);
            }
            if segs.len() >= 2
                && matches!(
                    segs[0],
                    "track" | "album" | "playlist" | "artist" | "episode" | "show" | "user"
                )
                && is_valid_id_token(segs[1])
            {
                return Some(format!("spotify:{}:{}", segs[0], segs[1]));
            }
        }

        if steam
            && (host == "store.steampowered.com"
                || host == "steamcommunity.com"
                || host == "help.steampowered.com")
        {
            return Some(format!("steam://openurl/{url}"));
        }

        if epic && host == "store.epicgames.com" {
            let mut segs: Vec<&str> = parts
                .path
                .trim_start_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            // Skip locale segment such as `en-US`
            if segs.first().is_some_and(|s| {
                (s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
                    || (s.len() == 5
                        && s.as_bytes()[2] == b'-'
                        && s.as_bytes()[0..2].iter().all(u8::is_ascii_alphabetic)
                        && s.as_bytes()[3..5].iter().all(u8::is_ascii_alphabetic))
            }) {
                segs.remove(0);
            }
            if !segs.is_empty()
                && segs
                    .iter()
                    .all(|s| *s != "." && *s != ".." && is_valid_id_token(s))
            {
                return Some(format!(
                    "com.epicgames.launcher://store/{}",
                    segs.join("/")
                ));
            }
        }

        if tidal && (host == "tidal.com" || host == "listen.tidal.com") {
            let mut segs: Vec<&str> = parts
                .path
                .trim_start_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            if segs.first().copied() == Some("browse") {
                segs.remove(0);
            }
            if segs.len() >= 2
                && matches!(
                    segs[0],
                    "track" | "album" | "playlist" | "artist" | "video" | "mix"
                )
                && is_valid_id_token(segs[1])
            {
                return Some(format!("tidal://{}/{}", segs[0], segs[1]));
            }
        }

        if itunes
            && matches!(
                host,
                "music.apple.com" | "itunes.apple.com" | "geo.music.apple.com"
            )
        {
            let rest = url.get(parts.scheme.len() + 3..)?;
            return Some(format!("itmss://{rest}"));
        }

        None
    }
}

#[derive(Clone, Copy, Default)]
struct OpenInAppState {
    enabled: bool,
    spotify: bool,
    steam: bool,
    epic: bool,
    tidal: bool,
    itunes: bool,
}

static OPEN_IN_APP_STATE: std::sync::LazyLock<std::sync::Mutex<OpenInAppState>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(OpenInAppState::default()));

/// Rewrites an external HTTP(S) URL that is being opened: to its desktop app URI if `OpenInApp`
/// is enabled, or a Google search to the engine `ReplaceGoogleSearch` is set to.
/// Invoked by `open_in_app.rs` (`-[NSWorkspace openURL:]` / `ShellExecuteW`).
#[allow(dead_code)]
pub fn rewrite_external_url_if_active(url: &str) -> Option<String> {
    let st = *OPEN_IN_APP_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if st.enabled && (st.spotify || st.steam || st.epic || st.tidal || st.itunes) {
        if let Some(uri) = OpenInAppPlugin::map_to_native_uri(
            url, st.spotify, st.steam, st.epic, st.tidal, st.itunes,
        ) {
            return Some(uri);
        }
    }
    super::search_and_review::rewrite_google_search_if_active(url)
}

/// Maps a supported HTTP(S) link to its native desktop app URI scheme according to
/// the active `OpenInApp` plugin settings (used at link-open time without mutating messages).
#[allow(dead_code)]
pub fn map_url_to_native_app_uri(url: &str, ctx: &PluginContext<'_>) -> Option<String> {
    let spotify = ctx.bool("spotify");
    let steam = ctx.bool("steam");
    let epic = ctx.bool("epic");
    let tidal = ctx.bool("tidal");
    let itunes = ctx.bool("itunes");
    if !(spotify || steam || epic || tidal || itunes) {
        return None;
    }
    OpenInAppPlugin::map_to_native_uri(url, spotify, steam, epic, tidal, itunes)
}

impl OpenInAppPlugin {
    fn sync_state(ctx: &PluginContext<'_>) {
        let mut st = OPEN_IN_APP_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *st = OpenInAppState {
            enabled: true,
            spotify: ctx.bool("spotify"),
            steam: ctx.bool("steam"),
            epic: ctx.bool("epic"),
            tidal: ctx.bool("tidal"),
            itunes: ctx.bool("itunes"),
        };
    }
}

impl NativePlugin for OpenInAppPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &OPEN_IN_APP_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        Self::sync_state(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        Self::sync_state(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = OPEN_IN_APP_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *st = OpenInAppState::default();
    }

    fn on_incoming_message(&self, _msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        // Never rewrite incoming message content or embed URLs to non-HTTP schemes
        // (breaks Discord link embeds). Native app URIs are resolved on click via
        // `open_in_app.rs` -> `rewrite_external_url_if_active`.
        false
    }
}
