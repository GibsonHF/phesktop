//! MusicRichPresence settings schema and plugin specification.

use crate::plugins::api::{HookCaps, PluginSpec, SelectChoice, SettingDef, SettingKind};

// ============================================================================
// 15. MusicRichPresence
// ============================================================================

const MUSIC_BACKEND_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Last.FM",
        value: "lastfm",
    },
    SelectChoice {
        label: "ListenBrainz",
        value: "listenbrainz",
    },
    SelectChoice {
        label: "ListenBrainz Compatible (self-hosted)",
        value: "listenbrainz-compatible",
    },
];

const MUSIC_STATUS_DISPLAY_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Don't show (shows generic listening message)",
        value: "off",
    },
    SelectChoice {
        label: "Show artist name",
        value: "artist",
    },
    SelectChoice {
        label: "Show track name",
        value: "track",
    },
];

const MUSIC_NAME_FORMAT_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Use custom status name",
        value: "status-name",
    },
    SelectChoice {
        label: "Use music service name (falls back to custom status text)",
        value: "service-name",
    },
    SelectChoice {
        label: "Use format 'artist - song'",
        value: "artist-first",
    },
    SelectChoice {
        label: "Use format 'song - artist'",
        value: "song-first",
    },
    SelectChoice {
        label: "Use artist name only",
        value: "artist",
    },
    SelectChoice {
        label: "Use song name only",
        value: "song",
    },
    SelectChoice {
        label: "Use album name (falls back to custom status text if song has no album)",
        value: "album",
    },
];

const MUSIC_MISSING_ART_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Use large scrobbler logo",
        value: "logo",
    },
    SelectChoice {
        label: "Use generic placeholder",
        value: "placeholder",
    },
];

const MUSIC_RICH_PRESENCE_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "scrobblerBackend",
        label: "Scrobbler Backend",
        description: "The scrobbler backend to use.",
        kind: SettingKind::Select {
            default: "lastfm",
            options: MUSIC_BACKEND_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "instanceBaseURL",
        label: "Instance Base URL",
        description: "The base url of your ListenBrainz instance.",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://listenbrainz.org",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "instanceAPIBaseUrl",
        label: "Instance API Base Url",
        description: "The base url of your ListenBrainz API.",
        kind: SettingKind::String {
            default: "",
            placeholder: "https://api.listenbrainz.org",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "apiKey",
        label: "API Key",
        description: "Last.fm API key. A Last.fm Pro account is required",
        kind: SettingKind::String {
            default: "",
            placeholder: "Last.fm API key",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "username",
        label: "Username",
        description: "Username",
        kind: SettingKind::String {
            default: "",
            placeholder: "Scrobbler username",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "shareUsername",
        label: "Share Username",
        description: "Show link to scrobbler profile",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "clickableLinks",
        label: "Clickable Links",
        description: "Make track, artist and album names clickable links",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "hideWithSpotify",
        label: "Hide With Spotify",
        description: "Hide presence if Spotify is running",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "hideWithActivity",
        label: "Hide With Activity",
        description: "Hide presence if you have any other presence",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "statusName",
        label: "Status Name",
        description: "Custom status text. You can use the following variables: {artist} | {album} | {title}",
        kind: SettingKind::String {
            default: "some music",
            placeholder: "some music",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "statusDisplayType",
        label: "Status Display Type",
        description: "Show the track / artist name in the member list",
        kind: SettingKind::Select {
            default: "artist",
            options: MUSIC_STATUS_DISPLAY_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "nameFormat",
        label: "Name Format",
        description: "Show name of song and artist in status name",
        kind: SettingKind::Select {
            default: "status-name",
            options: MUSIC_NAME_FORMAT_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "useListeningStatus",
        label: "Use Listening Status",
        description: "Show \"Listening to\" status instead of \"Playing\"",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "missingArt",
        label: "Missing Art",
        description: "When album or album art is missing",
        kind: SettingKind::Select {
            default: "logo",
            options: MUSIC_MISSING_ART_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "showLogo",
        label: "Show Scrobbler Logo",
        description: "Show the scrobbler service logo by the album cover",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showAlbumCover",
        label: "Show Album Cover",
        description: "Show album cover. Disabling this will display a placeholder. Useful if your music has inappropriate art",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

pub(super) const MUSIC_RICH_PRESENCE_SPEC: PluginSpec = PluginSpec {
    id: "musicRichPresence",
    name: "MusicRichPresence",
    description: "Rich Presence for Last.FM/Listenbrainz",
    authors: &["GibsonHF"],
    tags: &["Activity", "Media"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    // `PRESENCE` tells it whether Discord shows Spotify or another activity (Hide With ...).
    capabilities: HookCaps::RPC_IPC
        .union(HookCaps::PRESENCE)
        .union(HookCaps::LOCAL_STORE),
    settings: MUSIC_RICH_PRESENCE_SETTINGS,
};
