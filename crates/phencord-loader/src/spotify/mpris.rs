#![cfg_attr(test, allow(dead_code))]

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

use super::SpotifyCommand;
use crate::plugins::permissions_rpc_dev::SpotifyTrackState;

const SPOTIFY_BUS_NAME: &str = "org.mpris.MediaPlayer2.spotify";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const BUS_NAME: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

static SESSION: Mutex<Option<Connection>> = Mutex::new(None);

fn session() -> zbus::Result<Connection> {
    let mut guard = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(conn) = guard.as_ref() {
        return Ok(conn.clone());
    }
    let conn = Connection::session()?;
    *guard = Some(conn.clone());
    Ok(conn)
}

fn forget_session() {
    *SESSION.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn is_spotify_running(conn: &Connection) -> zbus::Result<bool> {
    conn.call_method(
        Some(BUS_NAME),
        BUS_PATH,
        Some(BUS_NAME),
        "NameHasOwner",
        &(SPOTIFY_BUS_NAME,),
    )?
    .body()
    .deserialize()
}

fn read_properties(conn: &Connection) -> zbus::Result<HashMap<String, OwnedValue>> {
    conn.call_method(
        Some(SPOTIFY_BUS_NAME),
        PLAYER_PATH,
        Some(PROPERTIES_INTERFACE),
        "GetAll",
        &(PLAYER_INTERFACE,),
    )?
    .body()
    .deserialize()
}

fn read_position(conn: &Connection) -> Option<OwnedValue> {
    let reply = conn
        .call_method(
            Some(SPOTIFY_BUS_NAME),
            PLAYER_PATH,
            Some(PROPERTIES_INTERFACE),
            "Get",
            &(PLAYER_INTERFACE, "Position"),
        )
        .ok()?;
    reply.body().deserialize().ok()
}

fn poll_with(conn: &Connection) -> zbus::Result<Option<SpotifyTrackState>> {
    if !is_spotify_running(conn)? {
        return Ok(None);
    }
    let props = read_properties(conn)?;
    let status = props
        .get("PlaybackStatus")
        .and_then(text)
        .unwrap_or_default();
    let position = props
        .get("Position")
        .and_then(microseconds)
        .or_else(|| read_position(conn).as_ref().and_then(microseconds))
        .unwrap_or(0);
    let metadata = props
        .get("Metadata")
        .and_then(|value| value.try_clone().ok())
        .and_then(|value| HashMap::<String, OwnedValue>::try_from(value).ok())
        .unwrap_or_default();
    Ok(track_state(status, position, &metadata))
}

pub(super) fn poll() -> Option<SpotifyTrackState> {
    let conn = session().ok()?;
    match poll_with(&conn) {
        Ok(state) => state,
        Err(err) => {
            log::debug!("spotify: MPRIS query failed: {err}");
            forget_session();
            None
        }
    }
}

pub(super) fn send(cmd: SpotifyCommand) {
    let Ok(conn) = session() else {
        return;
    };
    match is_spotify_running(&conn) {
        Ok(true) => {}
        Ok(false) => return,
        Err(_) => {
            forget_session();
            return;
        }
    }
    let method = match cmd {
        SpotifyCommand::Previous => "Previous",
        SpotifyCommand::PlayPause => "PlayPause",
        SpotifyCommand::Next => "Next",
    };
    if let Err(err) = conn.call_method(
        Some(SPOTIFY_BUS_NAME),
        PLAYER_PATH,
        Some(PLAYER_INTERFACE),
        method,
        &(),
    ) {
        log::debug!("spotify: MPRIS {method} failed: {err}");
    }
}

fn inner<'a>(value: &'a Value<'a>) -> &'a Value<'a> {
    match value {
        Value::Value(boxed) => inner(boxed),
        other => other,
    }
}

fn text(value: &OwnedValue) -> Option<&str> {
    match inner(value) {
        Value::Str(s) => Some(s.as_str()),
        Value::ObjectPath(path) => Some(path.as_str()),
        _ => None,
    }
}

fn microseconds(value: &OwnedValue) -> Option<i64> {
    match inner(value) {
        Value::I64(v) => Some(*v),
        Value::U64(v) => i64::try_from(*v).ok(),
        Value::I32(v) => Some(i64::from(*v)),
        Value::U32(v) => Some(i64::from(*v)),
        _ => None,
    }
}

fn artists(value: &OwnedValue) -> String {
    match inner(value) {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match inner(item) {
                Value::Str(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::Str(s) => s.as_str().to_owned(),
        _ => String::new(),
    }
}

fn track_state(
    status: &str,
    position_us: i64,
    metadata: &HashMap<String, OwnedValue>,
) -> Option<SpotifyTrackState> {
    if status.eq_ignore_ascii_case("stopped") || status.is_empty() {
        return None;
    }
    let track_id = metadata
        .get("mpris:trackid")
        .and_then(text)
        .and_then(|id| id.rsplit(['/', ':']).next())
        .unwrap_or_default()
        .to_owned();
    Some(SpotifyTrackState {
        track_id,
        album_id: String::new(),
        artist_id: String::new(),
        title: metadata
            .get("xesam:title")
            .and_then(text)
            .unwrap_or_default()
            .to_owned(),
        artist: metadata
            .get("xesam:artist")
            .map(artists)
            .unwrap_or_default(),
        position_ms: u64::try_from(position_us / 1000).unwrap_or(0),
        duration_ms: metadata
            .get("mpris:length")
            .and_then(microseconds)
            .and_then(|us| u64::try_from(us / 1000).ok())
            .unwrap_or(0),
        is_playing: status.eq_ignore_ascii_case("playing"),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::{ObjectPath, OwnedValue, Value};

    use super::track_state;

    fn owned(value: Value<'_>) -> OwnedValue {
        OwnedValue::try_from(value).expect("owned value")
    }

    fn sample_metadata() -> HashMap<String, OwnedValue> {
        HashMap::from([
            (
                "mpris:trackid".to_owned(),
                owned(Value::from(
                    ObjectPath::try_from("/com/spotify/track/4uLU6hMCjMI75M1A2tKUQC").unwrap(),
                )),
            ),
            (
                "mpris:length".to_owned(),
                owned(Value::from(213_000_000u64)),
            ),
            ("xesam:title".to_owned(), owned(Value::from("Resonance"))),
            (
                "xesam:artist".to_owned(),
                owned(Value::from(vec!["HOME", "Other"])),
            ),
        ])
    }

    #[test]
    fn playing_track_is_mapped_from_metadata() {
        let state = track_state("Playing", 61_500_000, &sample_metadata()).expect("state");
        assert_eq!(state.track_id, "4uLU6hMCjMI75M1A2tKUQC");
        assert_eq!(state.title, "Resonance");
        assert_eq!(state.artist, "HOME, Other");
        assert_eq!(state.position_ms, 61_500);
        assert_eq!(state.duration_ms, 213_000);
        assert!(state.is_playing);
    }

    #[test]
    fn paused_track_keeps_its_metadata() {
        let state = track_state("Paused", 0, &sample_metadata()).expect("state");
        assert!(!state.is_playing);
        assert_eq!(state.title, "Resonance");
    }

    #[test]
    fn stopped_or_unknown_status_has_no_track() {
        assert_eq!(track_state("Stopped", 0, &sample_metadata()), None);
        assert_eq!(track_state("", 0, &HashMap::new()), None);
    }

    #[test]
    fn missing_fields_fall_back_to_empty_values() {
        let state = track_state("Playing", -5, &HashMap::new()).expect("state");
        assert!(state.track_id.is_empty() && state.title.is_empty() && state.artist.is_empty());
        assert_eq!((state.position_ms, state.duration_ms), (0, 0));
    }
}
