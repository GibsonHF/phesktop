//! GameActivityToggle and IgnoreActivities against the real activity names and ids, and the
//! CustomRPC parts Discord's local RPC would reject.

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::PluginContext;

use super::tests_a::find_plugin;
use super::*;

#[test]
fn game_activity_toggle_hides_spotify_by_its_real_name() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let list = plugins();
    let gat = find_plugin(&list, "gameActivityToggle");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(gat.spec(), &cfg);
    gat.on_enable(&ctx);
    let shown = should_filter_outbound_activity(2, "Spotify", None);
    let hidden = toggle_spotify_activity();
    let seen = [
        should_filter_outbound_activity(2, "Spotify", None),
        should_filter_outbound_activity(2, "Apple Music", Some(5)),
        should_filter_outbound_activity(0, "Minecraft", Some(5)),
    ];
    // Restore the shared state before asserting, so a failure here cannot fail other tests.
    toggle_spotify_activity();
    gat.on_disable(&ctx);
    assert!(!shown);
    assert!(!hidden.show_spotify_activity);
    assert_eq!(seen, [true, false, false]);
}

#[test]
fn game_activity_toggle_state_survives_a_restart() {
    let hidden = game_activity_state_from_store(&json!({
        "showCurrentGame": false,
        "showSpotifyActivity": true,
    }));
    assert!(!hidden.show_current_game);
    assert!(hidden.show_spotify_activity);
    let fresh = game_activity_state_from_store(&serde_json::Value::Null);
    assert!(fresh.show_current_game && fresh.show_spotify_activity);
}

#[test]
fn ignore_activities_ignored_list_hides_by_id_or_name() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let list = plugins();
    let ia = find_plugin(&list, "ignoreActivities");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "ignoreActivities",
        "ignoredActivities",
        json!("[\"1108588077900898414\", \"Elden Ring\"]"),
    );
    let ctx = PluginContext::new(ia.spec(), &cfg);
    ia.on_enable(&ctx);
    let seen = [
        should_filter_outbound_activity(0, "Lab Game", Some(1_108_588_077_900_898_414)),
        should_filter_outbound_activity(0, "Elden Ring", None),
        should_filter_outbound_activity(0, "Lab Game", Some(42)),
        should_filter_outbound_activity(4, "Elden Ring", None),
    ];
    ia.on_disable(&ctx);
    assert_eq!(seen, [true, true, false, false]);
}

fn custom_rpc_with(settings: &[(&str, serde_json::Value)]) -> (Option<serde_json::Value>, Vec<String>) {
    let list = plugins();
    let plugin = find_plugin(&list, "customRPC");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("customRPC", "enablePresence", json!(true));
    cfg.set_plugin_setting("customRPC", "appID", json!("1108588077900898414"));
    for (key, value) in settings {
        cfg.set_plugin_setting("customRPC", key, value.clone());
    }
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut notes = Vec::new();
    let built = super::custom_rpc::build_custom_rpc(&ctx, 0, 0, &mut notes).expect("valid");
    (built, notes)
}

#[test]
fn custom_rpc_drops_only_a_button_with_a_bad_url() {
    let (built, notes) = custom_rpc_with(&[
        ("appName", json!("My Status")),
        ("details", json!("Hello there")),
        ("buttonOneText", json!("Site")),
        ("buttonOneURL", json!("http://example.com")),
        ("buttonTwoText", json!("Docs")),
        ("buttonTwoURL", json!("https://example.com/docs")),
    ]);
    let activity = built.expect("activity");
    assert_eq!(activity["details"], "Hello there");
    assert_eq!(activity["buttons"], json!(["Docs"]));
    assert_eq!(activity["metadata"]["button_urls"], json!(["https://example.com/docs"]));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("Site"), "{notes:?}");
}

#[test]
fn custom_rpc_leaves_out_texts_discord_rejects() {
    let long_image = format!("https://example.com/{}", "a".repeat(300));
    let (built, notes) = custom_rpc_with(&[
        ("details", json!("A")),
        ("state", json!("ok")),
        ("imageBig", json!(long_image)),
        ("imageBigTooltip", json!("Big picture")),
        ("imageSmall", json!("badge")),
        ("imageSmallTooltip", json!("x")),
    ]);
    let activity = built.expect("activity");
    // No name: Discord shows the application's own name.
    assert!(activity.get("name").is_none());
    assert!(activity.get("details").is_none());
    assert_eq!(activity["state"], "ok");
    assert!(activity["assets"].get("large_image").is_none());
    assert!(activity["assets"].get("large_text").is_none());
    assert_eq!(activity["assets"]["small_image"], "badge");
    assert!(activity["assets"].get("small_text").is_none());
    assert_eq!(notes.len(), 3, "{notes:?}");
}

#[test]
fn custom_rpc_streaming_is_sent_as_playing() {
    let (built, notes) = custom_rpc_with(&[("type", json!("1")), ("details", json!("Live"))]);
    let activity = built.expect("activity");
    assert_eq!(activity["type"], 0);
    assert!(activity.get("url").is_none());
    assert_eq!(notes.len(), 1, "{notes:?}");
    let (watching, notes) = custom_rpc_with(&[("type", json!("3"))]);
    assert_eq!(watching.expect("activity")["type"], 3);
    assert!(notes.is_empty(), "{notes:?}");
}

fn music_snapshot(settings: &[(&str, serde_json::Value)]) -> crate::rpc_ipc::MusicRpcSnapshot {
    let list = plugins();
    let plugin = find_plugin(&list, "musicRichPresence");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("musicRichPresence", "username", json!("listener"));
    for (key, value) in settings {
        cfg.set_plugin_setting("musicRichPresence", key, value.clone());
    }
    super::music_rich_presence::build_music_rpc_snapshot(&PluginContext::new(plugin.spec(), &cfg))
}

#[test]
fn music_lastfm_shows_only_the_track_playing_now() {
    let reply = |now: bool| {
        json!({ "recenttracks": { "track": [{
            "name": "Resonance",
            "artist": { "#text": "HOME" },
            "album": { "#text": "Odyssey" },
            "url": "https://www.last.fm/music/HOME/_/Resonance",
            "image": [
                { "size": "small", "#text": "https://lastfm.freetls.fastly.net/i/u/34s/a.png" },
                { "size": "extralarge", "#text": "https://lastfm.freetls.fastly.net/i/u/300x300/a.png" }
            ],
            "@attr": if now { json!({ "nowplaying": "true" }) } else { json!({}) }
        }]}})
    };
    let (track, now) = crate::rpc_ipc::parse_lastfm_track(&reply(true)).expect("track");
    assert!(now);
    assert_eq!((track.title.as_str(), track.artist.as_str()), ("Resonance", "HOME"));
    assert_eq!(
        track.album_art_url.as_deref(),
        Some("https://lastfm.freetls.fastly.net/i/u/300x300/a.png")
    );
    let snap = music_snapshot(&[("scrobblerBackend", json!("lastfm")), ("apiKey", json!("k"))]);
    let shown = crate::rpc_ipc::music_activity_for(&snap, &track, true).expect("activity");
    assert_eq!(shown["details"], "Resonance");
    assert_eq!(shown["assets"]["large_image"], "https://lastfm.freetls.fastly.net/i/u/300x300/a.png");
    let (track, now) = crate::rpc_ipc::parse_lastfm_track(&reply(false)).expect("track");
    assert!(!now);
    assert!(crate::rpc_ipc::music_activity_for(&snap, &track, now).is_none());

    // Tracks without cover art carry Last.fm's placeholder image in every size.
    let mut placeholder = reply(true);
    placeholder["recenttracks"]["track"][0]["image"] = json!([
        { "size": "small", "#text": "https://lastfm.freetls.fastly.net/i/u/34s/2a96cbd8b46e442fc41c2b86b821562f.png" },
        { "size": "extralarge", "#text": "https://lastfm.freetls.fastly.net/i/u/300x300/2a96cbd8b46e442fc41c2b86b821562f.png" }
    ]);
    let (track, _) = crate::rpc_ipc::parse_lastfm_track(&placeholder).expect("track");
    assert_eq!(track.album_art_url, None);
}

#[test]
fn music_settings_shape_the_activity() {
    let snap = music_snapshot(&[
        ("scrobblerBackend", json!("listenbrainz")),
        ("statusName", json!("{artist} - {title}")),
        ("statusDisplayType", json!("track")),
        ("shareUsername", json!(true)),
    ]);
    let track = crate::plugins::permissions_rpc_dev::MusicTrackInfo {
        title: "X".to_owned(),
        artist: "HOME".to_owned(),
        album: "O".to_owned(),
        ..Default::default()
    };
    let activity = crate::rpc_ipc::music_activity_for(&snap, &track, true).expect("activity");
    assert_eq!(activity["name"], "HOME - X");
    assert_eq!(activity["status_display_type"], 2);
    // One-character title and album would make Discord reject the whole activity.
    assert!(activity.get("details").is_none());
    assert!(activity["assets"].get("large_text").is_none());
    assert_eq!(activity["state"], "HOME");
    assert_eq!(activity["buttons"], json!(["View ListenBrainz Profile"]));
    let ipc = crate::rpc_ipc::to_ipc_activity_payload(&activity);
    assert_eq!(ipc["status_display_type"], 2);
    assert_eq!(ipc["buttons"][0]["url"], "https://listenbrainz.org/user/listener");
}

#[test]
fn music_self_hosted_listenbrainz_never_falls_back_to_the_public_server() {
    let bad = music_snapshot(&[
        ("scrobblerBackend", json!("listenbrainz-compatible")),
        ("instanceBaseURL", json!("http://192.168.1.5:8100")),
    ]);
    assert_eq!(crate::rpc_ipc::listenbrainz_api_base(&bad), None);
    let good = music_snapshot(&[
        ("scrobblerBackend", json!("listenbrainz-compatible")),
        ("instanceAPIBaseUrl", json!("https://lb.example.org/1/")),
    ]);
    assert_eq!(
        crate::rpc_ipc::listenbrainz_api_base(&good).as_deref(),
        Some("https://lb.example.org")
    );
    let public = music_snapshot(&[("scrobblerBackend", json!("listenbrainz"))]);
    assert_eq!(
        crate::rpc_ipc::listenbrainz_api_base(&public).as_deref(),
        Some("https://api.listenbrainz.org")
    );
    let reply = json!({ "payload": { "listens": [{ "track_metadata": {
        "track_name": "Resonance", "artist_name": "HOME", "release_name": "Odyssey",
        "mbid_mapping": { "recording_mbid": "r-1", "caa_release_mbid": "c-1" },
        "additional_info": { "release_mbid": "rel-1" }
    }}]}});
    let track = crate::rpc_ipc::parse_listenbrainz_track(&reply).expect("track");
    assert_eq!(track.track_url.as_deref(), Some("https://musicbrainz.org/recording/r-1"));
    assert_eq!(
        track.album_art_url.as_deref(),
        Some("https://coverartarchive.org/release/c-1/front-250")
    );
    assert!(crate::rpc_ipc::parse_listenbrainz_track(&json!({ "payload": { "listens": [] } })).is_none());
}

#[test]
fn spotify_share_commands_build_only_real_links() {
    let expand = |text: &str| super::spotify::expand_spotify_share_command(text, None);
    assert_eq!(expand("/artist Metallica"), None);
    assert_eq!(expand("/track hello"), None);
    assert_eq!(expand("/track"), None);
    assert_eq!(
        expand("/track https://open.spotify.com/intl-ru/track/4cOdK2wGLETKBW3PvgPWqT?si=1").as_deref(),
        Some("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT")
    );
    assert_eq!(
        expand("/album spotify:album:6dVIqQ8qmQ5GBnJ9shOYGE listen").as_deref(),
        Some("https://open.spotify.com/album/6dVIqQ8qmQ5GBnJ9shOYGE listen")
    );
    assert_eq!(expand("/track https://open.spotify.com/album/6dVIqQ8qmQ5GBnJ9shOYGE"), None);
}
