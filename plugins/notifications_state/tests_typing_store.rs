use crate::actions::tests_store::{MockStore, StoreActionsTestGuard};
use crate::plugins::api::actions::{StoreChannel, StoreGuild};

use super::typing_state;
use super::GLOBAL_TEST_LOCK;

const GUILD: u64 = 310_000_000_000_000_001;
const CHANNEL: u64 = 320_000_000_000_000_001;

#[test]
fn channel_rows_resolve_through_names_read_from_the_store() {
    let _guard = GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    typing_state::reset_all_for_tests();

    let mut mock = MockStore::default();
    mock.guilds.insert(
        GUILD,
        StoreGuild {
            id: GUILD,
            channel_ids: vec![CHANNEL],
            ..Default::default()
        },
    );
    mock.channels.insert(
        CHANNEL,
        StoreChannel {
            id: CHANNEL,
            guild_id: Some(GUILD),
            name: Some("General".to_owned()),
            ..Default::default()
        },
    );
    g.set_mock_store(mock);

    assert_eq!(typing_state::learn_channel_el(GUILD, "general", 7), None);
    typing_state::request_guild_channels(GUILD);
    g.drain();

    assert_eq!(typing_state::learn_channel_el(GUILD, "general", 7), Some(CHANNEL));
    assert_eq!(typing_state::resolve_el_channel(GUILD, 7, None), Some(CHANNEL));
}
