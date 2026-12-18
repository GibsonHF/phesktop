use serde_json::json;

use super::{anchors, directory, friends_since::format_since};
use crate::plugins::api::Ui;
use crate::ui_tap::{with_test_ui_node, TestNodeSpec};

const USER: u64 = 110_000_000_000_000_001;
const GUILD: u64 = 120_000_000_000_000_001;
const CHANNEL: u64 = 130_000_000_000_000_001;
const ROLE: u64 = 140_000_000_000_000_001;

fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn seed() {
    directory::ingest(
        "READY",
        &json!({
            "user": { "id": "99000000000000001", "username": "me" },
            "users": [{ "id": USER.to_string(), "username": "alice", "global_name": "Alice", "avatar": "abc" }],
            "relationships": [{ "id": USER.to_string(), "type": 1, "since": "2024-03-05T10:00:00.000000+00:00" }],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": { "name": "Lab", "owner_id": USER.to_string() },
                "roles": [{ "id": ROLE.to_string(), "position": 3, "color": 0xff0000 }],
                "channels": [{ "id": CHANNEL.to_string(), "name": "lobby" }]
            }],
            "merged_members": [[{
                "user_id": USER.to_string(),
                "nick": "Ali",
                "roles": [ROLE.to_string()],
                "communication_disabled_until": "2099-01-01T00:00:00+00:00"
            }]]
        }),
    );
}

#[test]
fn ready_fills_names_colors_owner_and_timeouts() {
    let _guard = lock();
    seed();
    assert_eq!(directory::display_name(Some(GUILD), USER), "Ali");
    assert_eq!(directory::display_name(None, USER), "Alice");
    assert_eq!(directory::role_color(GUILD, USER), Some(0xff0000));
    assert_eq!(directory::owner_of(GUILD), Some(USER));
    assert_eq!(directory::guild_of_channel(CHANNEL), Some(GUILD));
    assert!(directory::timeout_remaining(GUILD, USER, 1_700_000_000).is_some());
    assert!(directory::avatar_url(None, USER, 64)
        .ends_with("/avatars/110000000000000001/abc.png?size=64"));
}

#[test]
fn presence_voice_and_relationships_follow_events() {
    let _guard = lock();
    seed();
    directory::ingest(
        "PRESENCE_UPDATE",
        &json!({ "user": { "id": USER.to_string() }, "client_status": { "web": "idle", "desktop": "online", "mobile": "offline" } }),
    );
    let clients = directory::clients_of(USER);
    assert_eq!(clients.len(), 2);
    assert_eq!(clients[0].platform, "desktop");
    assert_eq!(clients[1].status, "idle");

    directory::ingest(
        "VOICE_STATE_UPDATE",
        &json!({ "user_id": USER.to_string(), "guild_id": GUILD.to_string(), "channel_id": CHANNEL.to_string(), "self_mute": true }),
    );
    let voice = directory::voice_of(USER).expect("voice state");
    assert!(voice.muted && !voice.deafened);
    assert_eq!(directory::voice_members(CHANNEL), vec![USER]);
    directory::ingest(
        "VOICE_STATE_UPDATE",
        &json!({ "user_id": USER.to_string(), "channel_id": null }),
    );
    assert!(directory::voice_of(USER).is_none());

    assert_eq!(directory::friendship(USER).map(|f| f.kind), Some(1));
    directory::ingest("RELATIONSHIP_REMOVE", &json!({ "id": USER.to_string() }));
    assert!(directory::friendship(USER).is_none());
}

#[test]
fn empty_ready_relationships_keep_known_friendships() {
    let _guard = lock();
    seed();
    directory::ingest("READY", &json!({ "relationships": [] }));
    assert_eq!(directory::friendship(USER).map(|f| f.kind), Some(1));
}

#[test]
fn usernames_resolve_to_known_users() {
    let _guard = lock();
    seed();
    assert_eq!(directory::user_by_username("alice"), Some(USER));
    assert_eq!(directory::user_by_username("nobody"), None);
}

#[test]
fn messages_remember_their_author_and_channel() {
    let _guard = lock();
    directory::note_message(&json!({
        "id": "150000000000000001",
        "channel_id": CHANNEL.to_string(),
        "author": { "id": USER.to_string(), "username": "alice" }
    }));
    let message = directory::message(150_000_000_000_000_001).expect("message");
    assert_eq!((message.author_id, message.channel_id), (USER, CHANNEL));
}

#[test]
fn id_names_yield_snowflakes_only() {
    assert_eq!(
        anchors::snowflakes("profile-mutual-friends-110000000000000001"),
        vec![USER]
    );
    assert!(anchors::snowflakes("profile-mutual-friends-7").is_empty());
}

#[test]
fn friends_since_formats_the_calendar_date() {
    assert_eq!(
        format_since("2024-03-05T10:00:00.000000+00:00").as_deref(),
        Some("Mar 5, 2024")
    );
    assert!(format_since("never").is_none());
}

fn header_spec(child_count: usize) -> TestNodeSpec<'static> {
    TestNodeSpec {
        target: anchors::MESSAGE_HEADER,
        id_name: None,
        id_number: None,
        label: None,
        background_rgb: None,
        own_path: &[],
        around_path: &[],
        child_count,
    }
}

#[test]
fn message_indicators_follow_the_author_name() {
    let icons = Ui::text("icons");
    let outcome = with_test_ui_node(&header_spec(2), |node| {
        assert!(anchors::place_indicator(node, anchors::Surface::Message, icons.clone()));
    });
    assert_eq!(outcome.child_count, 3);
    assert_eq!(outcome.pushed_ui, [(2, Ui::row(4.0, vec![icons]))]);
}

#[test]
fn indicators_are_appended_outside_message_headers() {
    let icons = Ui::text("icons");
    let outcome = with_test_ui_node(&header_spec(2), |node| {
        assert!(anchors::place_indicator(node, anchors::Surface::MemberList, icons.clone()));
    });
    assert_eq!(outcome.child_count, 3);
    assert_eq!(outcome.pushed_ui, [(2, icons.clone())]);

    let empty = with_test_ui_node(&header_spec(0), |node| {
        assert!(anchors::place_indicator(node, anchors::Surface::Message, icons.clone()));
    });
    assert_eq!(empty.pushed_ui, [(0, Ui::row(4.0, vec![icons]))]);
}
