//! MusicRichPresence activity builder and plugin implementation.

use phencord_common::PhencordConfig;
use serde_json::{json, Map, Value};

use crate::plugins::api::{NativePlugin, PluginContext, PluginSpec};

use super::helpers::{is_valid_http_url, read_select_setting, sanitize_rpc_text};
use super::music_rich_presence_spec::MUSIC_RICH_PRESENCE_SPEC;

#[derive(Clone, Debug, Default)]
pub struct MusicTrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track_url: Option<String>,
    pub artist_url: Option<String>,
    pub album_art_url: Option<String>,
    pub service_name: Option<String>,
}

fn percent_encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Single-pass template expansion for `{artist}`, `{album}`, and `{title}` (never re-scans
/// substituted track metadata).
fn expand_music_status_template(template: &str, artist: &str, album: &str, title: &str) -> String {
    let mut out = String::with_capacity(template.len().min(256));
    let mut rest = template;
    while !rest.is_empty() && out.len() < 256 {
        if let Some(after) = rest.strip_prefix("{artist}") {
            out.push_str(artist);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{album}") {
            out.push_str(album);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{title}") {
            out.push_str(title);
            rest = after;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }
    sanitize_rpc_text(&out, 128)
}

/// Resolves the scrobbler profile URL and API base URL from `MusicRichPresence` settings.
pub fn resolve_music_backend_urls(ctx: &PluginContext<'_>) -> (String, String, &'static str) {
    let backend = ctx.str("scrobblerBackend");
    let username = ctx.str("username").trim();
    let encoded_user = percent_encode_path_segment(username);
    match backend {
        "listenbrainz" => {
            let profile = if encoded_user.is_empty() {
                String::new()
            } else {
                format!("https://listenbrainz.org/user/{encoded_user}")
            };
            (
                profile,
                "https://api.listenbrainz.org/1".to_owned(),
                "ListenBrainz",
            )
        }
        "listenbrainz-compatible" => {
            let base = ctx.str("instanceBaseURL").trim().trim_end_matches('/');
            let api_base = ctx.str("instanceAPIBaseUrl").trim().trim_end_matches('/');
            let effective_base = if is_valid_http_url(base) {
                base
            } else {
                "https://listenbrainz.org"
            };
            let effective_api = if is_valid_http_url(api_base) {
                api_base.to_owned()
            } else {
                format!("{effective_base}/1")
            };
            let profile = if encoded_user.is_empty() {
                String::new()
            } else {
                format!("{effective_base}/user/{encoded_user}")
            };
            (profile, effective_api, "ListenBrainz")
        }
        _ => {
            let profile = if encoded_user.is_empty() {
                String::new()
            } else {
                format!("https://www.last.fm/user/{encoded_user}")
            };
            (
                profile,
                "https://ws.audioscrobbler.com/2.0/".to_owned(),
                "Last.fm",
            )
        }
    }
}

/// A track text Discord's local RPC accepts (2 to 128 characters), or `None`.
fn rpc_line(text: &str) -> Option<String> {
    let text = sanitize_rpc_text(text, 128);
    (text.chars().count() >= 2).then_some(text)
}

/// The activity the RPC worker sends for `track`, built from the plugin's saved settings.
/// `spotify_running`: Discord shows its own Spotify activity; `other_activity_running`: any
/// other activity except Custom Status and Phencord's own.
pub fn music_activity(
    track: &MusicTrackInfo,
    spotify_running: bool,
    other_activity_running: bool,
    config: &PhencordConfig,
) -> Option<Value> {
    let ctx = PluginContext::new(&MUSIC_RICH_PRESENCE_SPEC, config);
    build_music_rich_presence(track, spotify_running, other_activity_running, &ctx)
}

/// Builds a Discord Rich Presence activity JSON payload for a currently scrobbling track,
/// honoring all 16 `MusicRichPresence` settings.
pub fn build_music_rich_presence(
    track: &MusicTrackInfo,
    spotify_running: bool,
    other_activity_running: bool,
    ctx: &PluginContext<'_>,
) -> Option<Value> {
    if spotify_running && ctx.bool("hideWithSpotify") {
        return None;
    }
    if other_activity_running && ctx.bool("hideWithActivity") {
        return None;
    }

    let title = track.title.trim();
    let artist = track.artist.trim();
    let album = track.album.trim();
    if title.is_empty() {
        return None;
    }

    let (profile_url, _api_endpoint, backend_label) = resolve_music_backend_urls(ctx);
    let backend_key = ctx.str("scrobblerBackend");
    let custom_status_raw = ctx.str("statusName");
    let custom_status = expand_music_status_template(custom_status_raw, artist, album, title);
    let custom_status = if custom_status.is_empty() {
        "some music".to_owned()
    } else {
        custom_status
    };

    let activity_name = match ctx.str("nameFormat") {
        "service-name" => track
            .service_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| custom_status.clone()),
        "artist-first" => {
            if artist.is_empty() {
                title.to_owned()
            } else {
                format!("{artist} - {title}")
            }
        }
        "song-first" => {
            if artist.is_empty() {
                title.to_owned()
            } else {
                format!("{title} - {artist}")
            }
        }
        "artist" => {
            if artist.is_empty() {
                custom_status.clone()
            } else {
                artist.to_owned()
            }
        }
        "song" => title.to_owned(),
        "album" => {
            if album.is_empty() {
                custom_status.clone()
            } else {
                album.to_owned()
            }
        }
        _ => custom_status.clone(),
    };

    let activity_type: u8 = if ctx.bool("useListeningStatus") { 2 } else { 0 };
    let status_display_type: u8 = match ctx.str("statusDisplayType") {
        "off" => 0,
        "track" => 2,
        _ => 1, // "artist"
    };

    // Asset names of the shared Last.fm application; it has no ListenBrainz logo.
    let mut assets = Map::new();
    let lastfm = backend_key == "lastfm";
    let missing_art = if lastfm && ctx.str("missingArt") != "placeholder" {
        "lastfm-large"
    } else {
        "placeholder"
    };
    let large_image = if ctx.bool("showAlbumCover") {
        track
            .album_art_url
            .as_deref()
            .filter(|u| is_valid_http_url(u) && u.chars().count() <= 300)
            .unwrap_or(missing_art)
    } else {
        "placeholder"
    };
    assets.insert("large_image".to_owned(), Value::String(large_image.to_owned()));
    if let Some(album) = rpc_line(album) {
        assets.insert("large_text".to_owned(), Value::String(album));
    }
    if ctx.bool("showLogo") && lastfm {
        assets.insert("small_image".to_owned(), Value::String("lastfm-small".to_owned()));
        assets.insert("small_text".to_owned(), Value::String(backend_label.to_owned()));
    }

    let clickable = ctx.bool("clickableLinks");
    let mut buttons: Vec<Value> = Vec::new();
    let mut button_urls: Vec<Value> = Vec::new();
    if ctx.bool("shareUsername") && is_valid_http_url(&profile_url) {
        buttons.push(Value::String(format!("View {backend_label} Profile")));
        button_urls.push(Value::String(profile_url));
    }
    if clickable {
        if let Some(t_url) = track.track_url.as_deref().filter(|u| is_valid_http_url(u)) {
            buttons.push(Value::String("View Track".to_owned()));
            button_urls.push(Value::String(t_url.to_owned()));
        }
    }

    let mut activity = Map::new();
    activity.insert(
        "application_id".to_owned(),
        Value::String("1108588077900898414".to_owned()),
    );
    let activity_name = sanitize_rpc_text(&activity_name, 128);
    if !activity_name.is_empty() {
        activity.insert("name".to_owned(), Value::String(activity_name));
    }
    activity.insert("type".to_owned(), Value::from(activity_type));
    activity.insert(
        "status_display_type".to_owned(),
        Value::from(status_display_type),
    );
    if let Some(title) = rpc_line(title) {
        activity.insert("details".to_owned(), Value::String(title));
    }
    if let Some(artist) = rpc_line(artist) {
        activity.insert("state".to_owned(), Value::String(artist));
    }
    if clickable {
        // Discord's local RPC accepts links of at most 256 characters on the two text lines.
        let link = |url: Option<&str>| {
            url.filter(|u| is_valid_http_url(u) && u.chars().count() <= 256)
                .map(|u| Value::String(u.to_owned()))
        };
        if let Some(u) = link(track.track_url.as_deref()) {
            activity.insert("details_url".to_owned(), u);
        }
        if let Some(u) = link(track.artist_url.as_deref()) {
            activity.insert("state_url".to_owned(), u);
        }
    }
    activity.insert("assets".to_owned(), Value::Object(assets));
    if !buttons.is_empty() {
        activity.insert("buttons".to_owned(), Value::Array(buttons));
        activity.insert(
            "metadata".to_owned(),
            json!({
                "button_urls": button_urls,
            }),
        );
    }

    Some(Value::Object(activity))
}

/// Builds the live [`crate::rpc_ipc::MusicRpcSnapshot`] passed to the local Discord RPC IPC worker
/// from `MusicRichPresence` plugin settings.
pub(super) fn build_music_rpc_snapshot(ctx: &PluginContext<'_>) -> crate::rpc_ipc::MusicRpcSnapshot {
    let backend = read_select_setting(ctx, "scrobblerBackend", "lastfm");
    let backend = if backend.trim().is_empty() {
        "lastfm".to_owned()
    } else {
        backend.trim().to_owned()
    };
    let username = ctx.str("username").trim().to_owned();
    let api_key = ctx.str("apiKey").trim().to_owned();
    let raw_ep = {
        let api = ctx.str("instanceAPIBaseUrl").trim();
        if !api.is_empty() {
            api
        } else {
            ctx.str("instanceBaseURL").trim()
        }
    };
    let trimmed_ep = raw_ep.trim_end_matches('/');
    let custom_endpoint = trimmed_ep
        .strip_suffix("/1")
        .unwrap_or(trimmed_ep)
        .to_owned();

    crate::rpc_ipc::MusicRpcSnapshot {
        active: !username.is_empty(),
        backend,
        username,
        api_key,
        custom_endpoint,
        app_id: "1108588077900898414".to_owned(),
        // Last.fm keeps returning the last scrobble after playback stops.
        hide_when_paused: true,
        settings: Some(std::sync::Arc::new(ctx.config.clone())),
    }
}

pub(super) struct MusicRichPresencePlugin;

impl NativePlugin for MusicRichPresencePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MUSIC_RICH_PRESENCE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let (_, api_endpoint, backend_label) = resolve_music_backend_urls(ctx);
        let snapshot = build_music_rpc_snapshot(ctx);
        if snapshot.backend == "listenbrainz-compatible"
            && crate::rpc_ipc::listenbrainz_api_base(&snapshot).is_none()
        {
            ctx.notify(
                "MusicRichPresence",
                "The instance URL must be a public https:// address, nothing is polled",
            );
        }
        crate::rpc_ipc::update_music_rpc(snapshot);
        ctx.save_store(&json!({
            "backend": backend_label,
            "apiEndpoint": api_endpoint,
            "useListeningStatus": ctx.bool("useListeningStatus"),
            "nameFormat": ctx.str("nameFormat"),
        }));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        crate::rpc_ipc::update_music_rpc(crate::rpc_ipc::MusicRpcSnapshot::default());
    }
}
