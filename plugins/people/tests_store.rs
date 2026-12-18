use crate::actions::tests_store::{MockStore, StoreActionsTestGuard};
use crate::plugins::api::actions::{
    StoreChannel, StoreGuild, StoreRelationship, StoreRole, StoreUser,
};

use super::directory;

const OWNER_GUILD: u64 = 210_000_000_000_000_001;
const ROLE_GUILD: u64 = 210_000_000_000_000_002;
const CHANNEL_GUILD: u64 = 210_000_000_000_000_003;
const OWNER: u64 = 220_000_000_000_000_001;
const FRIEND: u64 = 220_000_000_000_000_002;
const VOICE_CHANNEL: u64 = 230_000_000_000_000_001;
const ROLE: u64 = 240_000_000_000_000_001;

fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn store() -> MockStore {
    let mut mock = MockStore::default();
    mock.guilds.insert(
        OWNER_GUILD,
        StoreGuild {
            id: OWNER_GUILD,
            name: "Lab".to_owned(),
            owner_id: OWNER,
            ..Default::default()
        },
    );
    mock.guilds.insert(
        CHANNEL_GUILD,
        StoreGuild {
            id: CHANNEL_GUILD,
            name: "Voice".to_owned(),
            channel_ids: vec![VOICE_CHANNEL],
            ..Default::default()
        },
    );
    mock.channels.insert(
        VOICE_CHANNEL,
        StoreChannel {
            id: VOICE_CHANNEL,
            guild_id: Some(CHANNEL_GUILD),
            name: Some("General".to_owned()),
            ..Default::default()
        },
    );
    mock.roles.insert(
        ROLE_GUILD,
        vec![StoreRole {
            id: ROLE,
            position: 4,
            color: 0x00ff_0000,
            ..Default::default()
        }],
    );
    mock.users.insert(
        FRIEND,
        StoreUser {
            id: FRIEND,
            username: "kim".to_owned(),
            ..Default::default()
        },
    );
    mock.relationships.push(StoreRelationship {
        user_id: FRIEND,
        kind: 1,
        since: Some("2023-05-06T10:00:00.000000+00:00".to_owned()),
        ..Default::default()
    });
    mock
}

#[test]
fn owners_roles_channels_and_friendships_come_from_the_store_when_ready_has_none() {
    let _theme = lock();
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.set_mock_store(store());
    directory::reset_store_requests();

    assert_eq!(directory::owner_of(OWNER_GUILD), None);
    directory::ensure_owner(OWNER_GUILD);
    directory::ensure_roles(ROLE_GUILD);
    directory::ensure_channels(CHANNEL_GUILD);
    directory::ensure_relationships();
    g.drain();

    assert_eq!(directory::owner_of(OWNER_GUILD), Some(OWNER));
    assert_eq!(directory::channel_name(VOICE_CHANNEL).as_deref(), Some("General"));
    assert_eq!(directory::guild_of_channel(VOICE_CHANNEL), Some(CHANNEL_GUILD));
    let friendship = directory::friendship(FRIEND).expect("friendship");
    assert_eq!(friendship.kind, 1);
    assert_eq!(
        friendship.since.as_deref(),
        Some("2023-05-06T10:00:00.000000+00:00")
    );
}
