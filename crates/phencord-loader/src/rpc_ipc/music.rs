//! `MusicRichPresence` external API polling with SSRF URL validation and bounded HTTP reads.

#[cfg(not(test))]
use std::time::Duration;

use serde_json::Value;

use super::MusicRpcSnapshot;
use crate::plugins::permissions_rpc_dev::MusicTrackInfo;

#[cfg(not(test))]
const MAX_HTTP_RESPONSE_BYTES: usize = 256 * 1024;
/// Image Last.fm returns for tracks without cover art.
const LASTFM_PLACEHOLDER_IMAGE: &str = "2a96cbd8b46e442fc41c2b86b821562f";

/// Validates external HTTPS API URLs for `MusicRichPresence` (blocks non-HTTPS, loopback,
/// private, link-local, CGNAT, ULA, IPv4-mapped IPv6, `.localhost`/`.local`/`.internal`,
/// single-label internal hosts, userinfo, and obfuscated numeric IPv4 host literals).
pub fn is_safe_music_api_url(url: &str) -> bool {
    crate::gpui::validate_public_https_url(url.trim()).is_ok()
}

/// API base for the ListenBrainz backends, or `None` when a self-hosted instance URL is not a
/// public `https://` address (the user name is then never sent to another server).
pub fn listenbrainz_api_base(cfg: &MusicRpcSnapshot) -> Option<String> {
    if cfg.backend != "listenbrainz-compatible" {
        return Some("https://api.listenbrainz.org".to_owned());
    }
    is_safe_music_api_url(&cfg.custom_endpoint)
        .then(|| cfg.custom_endpoint.trim_end_matches('/').to_owned())
}

fn text_at<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    let mut cur = value;
    for key in path {
        let Some(next) = cur.get(key) else {
            return "";
        };
        cur = next;
    }
    cur.as_str().unwrap_or("").trim()
}

fn some_url(url: &str) -> Option<String> {
    (!url.is_empty()).then(|| url.to_owned())
}

/// Last track of a Last.fm `user.getrecenttracks` reply and whether it is playing now.
pub fn parse_lastfm_track(reply: &Value) -> Option<(MusicTrackInfo, bool)> {
    let tracks = reply.get("recenttracks")?.get("track")?;
    let track = tracks.as_array().map_or(Some(tracks), |all| all.first())?;
    let now_playing = text_at(track, &["@attr", "nowplaying"]) == "true";
    let art = track
        .get("image")
        .and_then(Value::as_array)
        .and_then(|images| images.iter().rev().map(|i| text_at(i, &["#text"])).find(|u| !u.is_empty()))
        .filter(|url| !url.contains(LASTFM_PLACEHOLDER_IMAGE))
        .unwrap_or("");
    let info = MusicTrackInfo {
        title: text_at(track, &["name"]).to_owned(),
        artist: text_at(track, &["artist", "#text"]).to_owned(),
        album: text_at(track, &["album", "#text"]).to_owned(),
        track_url: some_url(text_at(track, &["url"])),
        album_art_url: some_url(art),
        service_name: Some("Last.fm".to_owned()),
        ..MusicTrackInfo::default()
    };
    Some((info, now_playing))
}

/// Track of a ListenBrainz `playing-now` reply (empty while nothing plays).
pub fn parse_listenbrainz_track(reply: &Value) -> Option<MusicTrackInfo> {
    let listen = reply.get("payload")?.get("listens")?.as_array()?.first()?;
    let meta = listen.get("track_metadata")?;
    let mbid = |key: &str| {
        let mapped = text_at(meta, &["mbid_mapping", key]);
        if mapped.is_empty() {
            text_at(meta, &["additional_info", key])
        } else {
            mapped
        }
    };
    let recording = mbid("recording_mbid");
    let release = mbid("release_mbid");
    let cover = text_at(meta, &["mbid_mapping", "caa_release_mbid"]);
    let cover = if cover.is_empty() { release } else { cover };
    Some(MusicTrackInfo {
        title: text_at(meta, &["track_name"]).to_owned(),
        artist: text_at(meta, &["artist_name"]).to_owned(),
        album: text_at(meta, &["release_name"]).to_owned(),
        track_url: some_url(text_at(meta, &["additional_info", "origin_url"])).or_else(|| {
            (!recording.is_empty()).then(|| format!("https://musicbrainz.org/recording/{recording}"))
        }),
        album_art_url: (!cover.is_empty())
            .then(|| format!("https://coverartarchive.org/release/{cover}/front-250")),
        service_name: Some("ListenBrainz".to_owned()),
        ..MusicTrackInfo::default()
    })
}

/// The activity for a polled track, built from the plugin's own settings.
pub fn music_activity_for(
    cfg: &MusicRpcSnapshot,
    track: &MusicTrackInfo,
    now_playing: bool,
) -> Option<Value> {
    if cfg.hide_when_paused && !now_playing {
        return None;
    }
    let settings = cfg.settings.as_deref()?;
    let (spotify, other) = crate::plugin_bus::outgoing_activity_flags();
    crate::plugins::permissions_rpc_dev::music_activity(track, spotify, other, settings)
}

#[cfg(not(test))]
pub(super) fn poll_music_now_playing(cfg: &MusicRpcSnapshot) -> Option<Value> {
    let agent = crate::gpui::hardened_http_agent_with_timeout(Duration::from_secs(6));

    let (track, now_playing) = match cfg.backend.as_str() {
        "lastfm" => {
            if cfg.api_key.trim().is_empty() {
                return None;
            }
            let url = format!(
                "https://ws.audioscrobbler.com/2.0/?method=user.getrecenttracks&user={}&api_key={}&format=json&limit=1",
                percent_encode(&cfg.username),
                percent_encode(&cfg.api_key),
            );
            parse_lastfm_track(&fetch_json_bounded(&agent, &url)?)?
        }
        _ => {
            let base = listenbrainz_api_base(cfg)?;
            let url = format!(
                "{base}/1/user/{}/playing-now",
                percent_encode(&cfg.username)
            );
            (parse_listenbrainz_track(&fetch_json_bounded(&agent, &url)?)?, true)
        }
    };
    music_activity_for(cfg, &track, now_playing)
}

#[cfg(not(test))]
fn fetch_json_bounded(agent: &ureq::Agent, url: &str) -> Option<Value> {
    if !is_safe_music_api_url(url) {
        return None;
    }
    let resp = agent.get(url).set("User-Agent", "Phencord/1.0").call().ok()?;
    if resp.status() != 200 {
        return None;
    }
    let mut buf = Vec::new();
    use std::io::Read;
    resp.into_reader()
        .take(MAX_HTTP_RESPONSE_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    serde_json::from_slice(&buf).ok()
}

#[cfg(not(test))]
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
