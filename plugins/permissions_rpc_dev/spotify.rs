//! SpotifyControls, SpotifyCrack, and SpotifyShareCommands plugins.

use std::sync::{LazyLock, RwLock};

use serde_json::{json, Value};

use crate::plugins::api::{
    mutate_json_content, HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

// ============================================================================
// 24. SpotifyControls
// ============================================================================

const SPOTIFY_CONTROLS_SPEC: PluginSpec = PluginSpec {
    id: "spotifyControls",
    name: "SpotifyControls",
    description: "Shows the track playing in the Spotify app with Previous, Play / Pause and Next buttons in Settings > Phencord",
    authors: &["GibsonHF"],
    tags: &["Media", "Activity"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpotifyTrackState {
    pub track_id: String,
    pub album_id: String,
    pub artist_id: String,
    pub title: String,
    pub artist: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub is_playing: bool,
}

static SPOTIFY_TRACK_STATE: LazyLock<RwLock<Option<SpotifyTrackState>>> =
    LazyLock::new(|| RwLock::new(None));

/// Updates the local client-side Spotify mini-player track snapshot.
pub fn set_spotify_track_state(state: Option<SpotifyTrackState>) {
    if let Ok(mut guard) = SPOTIFY_TRACK_STATE.write() {
        *guard = state;
    }
}

/// Reads the current local client-side Spotify track snapshot.
pub fn get_spotify_track_state() -> Option<SpotifyTrackState> {
    SPOTIFY_TRACK_STATE.read().ok().and_then(|g| g.clone())
}

/// Formats a Spotify resource link as `spotify:{kind}:{id}` or `https://open.spotify.com/{kind}/{id}`.
pub fn format_spotify_link(kind: &str, id: &str, use_spotify_uris: bool) -> Option<String> {
    let valid_kind = match kind.trim().to_ascii_lowercase().as_str() {
        "track" => "track",
        "album" => "album",
        "artist" => "artist",
        "playlist" => "playlist",
        _ => return None,
    };
    // Spotify ids are 22 base62 characters; anything else would give a page that does not exist.
    let clean_id = id.trim();
    if clean_id.len() != 22 || !clean_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    if use_spotify_uris {
        Some(format!("spotify:{valid_kind}:{clean_id}"))
    } else {
        Some(format!("https://open.spotify.com/{valid_kind}/{clean_id}"))
    }
}

pub(super) struct SpotifyControlsPlugin;

impl NativePlugin for SpotifyControlsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SPOTIFY_CONTROLS_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        crate::spotify::refresh_async_if_stale();
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        set_spotify_track_state(None);
    }
}

// ============================================================================
// 25. SpotifyCrack (Client-Side Auto-Pause & Idle Presence Preferences)
// ============================================================================

const SPOTIFY_CRACK_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "noSpotifyAutoPause",
        label: "No Spotify Auto Pause",
        description: "Disable Spotify auto-pause",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "keepSpotifyActivityOnIdle",
        label: "Keep Spotify Activity On Idle",
        description: "Keep Spotify activity playing when idling",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
];

const SPOTIFY_CRACK_SPEC: PluginSpec = PluginSpec {
    id: "spotifyCrack",
    name: "SpotifyCrack",
    description: "Free listen along, no auto-pausing in voice chat, and allows activity to continue playing when idling",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility", "Activity"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::LOCAL_STORE,
    settings: SPOTIFY_CRACK_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpotifyAutoPausePreferences {
    pub no_spotify_auto_pause: bool,
    pub keep_spotify_activity_on_idle: bool,
}

/// Reads client-side Spotify voice auto-pause and idle activity preference state.
pub fn spotify_auto_pause_preferences(ctx: &PluginContext<'_>) -> SpotifyAutoPausePreferences {
    SpotifyAutoPausePreferences {
        no_spotify_auto_pause: ctx.bool("noSpotifyAutoPause"),
        keep_spotify_activity_on_idle: ctx.bool("keepSpotifyActivityOnIdle"),
    }
}

pub(super) struct SpotifyCrackPlugin;

impl NativePlugin for SpotifyCrackPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SPOTIFY_CRACK_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let prefs = spotify_auto_pause_preferences(ctx);
        ctx.save_store(&json!({
            "noSpotifyAutoPause": prefs.no_spotify_auto_pause,
            "keepSpotifyActivityOnIdle": prefs.keep_spotify_activity_on_idle,
        }));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }
}

// ============================================================================
// 26. SpotifyShareCommands
// ============================================================================

const SPOTIFY_SHARE_COMMANDS_SPEC: PluginSpec = PluginSpec {
    id: "spotifyShareCommands",
    name: "SpotifyShareCommands",
    description: "Turns /track, /album or /artist followed by a Spotify link, URI or ID into an open.spotify.com link. Without an argument it uses the track SpotifyControls last saw, which carries an ID only on macOS",
    authors: &["GibsonHF"],
    tags: &["Media", "Commands"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE,
    settings: &[],
};

fn extract_spotify_id(kind: &str, token: &str) -> Option<String> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    let uri_prefix = format!("spotify:{kind}:");
    if let Some(rest) = t.strip_prefix(&uri_prefix) {
        let id = rest.split(['?', '#', '/']).next().unwrap_or("");
        return format_spotify_link(kind, id, false);
    }
    if let Some(pos) = t.find("open.spotify.com/") {
        let path = &t[pos + "open.spotify.com/".len()..];
        // Localized links carry an `intl-xx/` segment before the kind.
        let path = match path.split_once('/') {
            Some((lang, rest)) if lang.starts_with("intl-") => rest,
            _ => path,
        };
        let after = path.strip_prefix(kind)?.strip_prefix('/')?;
        let id = after.split(['?', '#', '/']).next().unwrap_or("");
        return format_spotify_link(kind, id, false);
    }
    format_spotify_link(kind, t, false)
}

/// Expands `/track`, `/album`, or `/artist` outgoing chat helper commands into canonical
/// `https://open.spotify.com/{kind}/{id}` links using an explicit argument or current track state.
pub fn expand_spotify_share_command(
    content: &str,
    current_track: Option<&SpotifyTrackState>,
) -> Option<String> {
    let trimmed = content.trim();
    let (kind, rest) = trimmed
        .strip_prefix("/track")
        .map(|r| ("track", r))
        .or_else(|| trimmed.strip_prefix("/album").map(|r| ("album", r)))
        .or_else(|| trimmed.strip_prefix("/artist").map(|r| ("artist", r)))?;

    // Ensure command boundary (end of string or whitespace after `/track` etc.).
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }

    let arg = rest.trim();
    if arg.is_empty() {
        let state = current_track?;
        let id = match kind {
            "track" => state.track_id.as_str(),
            "album" => state.album_id.as_str(),
            "artist" => state.artist_id.as_str(),
            _ => return None,
        };
        format_spotify_link(kind, id, false)
    } else {
        let mut parts = arg.splitn(2, char::is_whitespace);
        let first = parts.next().unwrap_or("");
        let trailing = parts.next().map(str::trim).unwrap_or("");
        let url = extract_spotify_id(kind, first)?;
        if trailing.is_empty() {
            Some(url)
        } else {
            Some(format!("{url} {trailing}"))
        }
    }
}

pub(super) struct SpotifyShareCommandsPlugin;

impl NativePlugin for SpotifyShareCommandsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SPOTIFY_SHARE_COMMANDS_SPEC
    }

    fn on_outgoing_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let current = get_spotify_track_state();
        mutate_json_content(msg, |content| {
            expand_spotify_share_command(content, current.as_ref())
        })
    }
}
