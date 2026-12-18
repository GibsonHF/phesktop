use phencord_common::PhencordConfig;
use serde_json::json;

use crate::plugins::api::{NativePlugin, PluginContext, Ui};
use crate::plugins::people::{anchors, directory};
use crate::ui_tap::{with_test_ui_node, TestNodeSpec};

use super::show_hidden_channels::{hidden_voice_channels, modal_body, HiddenVoiceChannel};
use super::show_hidden_things::ShowHiddenThingsPlugin;

const GUILD: u64 = 220_000_000_000_000_001;
const OTHER_GUILD: u64 = 220_000_000_000_000_002;
const MUTED_USER: u64 = 210_000_000_000_000_001;
const FREE_USER: u64 = 210_000_000_000_000_002;
const EXPIRED_USER: u64 = 210_000_000_000_000_003;
const LISTED: u64 = 230_000_000_000_000_001;
const HIDDEN: u64 = 230_000_000_000_000_002;

fn lock() -> std::sync::MutexGuard<'static, ()> {
    crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn member(user: u64, name: &str, until: Option<&str>) -> serde_json::Value {
    json!({
        "member": {
            "user": { "id": user.to_string(), "username": name },
            "communication_disabled_until": until,
        }
    })
}

fn seed_member_list() {
    directory::ingest(
        "GUILD_MEMBER_LIST_UPDATE",
        &json!({
            "guild_id": GUILD.to_string(),
            "ops": [{
                "op": "SYNC",
                "items": [
                    member(MUTED_USER, "muted", Some("2099-01-01T00:00:00+00:00")),
                    member(FREE_USER, "free", None),
                    member(EXPIRED_USER, "expired", Some("2001-01-01T00:00:00+00:00")),
                ]
            }]
        }),
    );
}

fn member_row(user: u64) -> TestNodeSpec<'static> {
    TestNodeSpec {
        target: anchors::MEMBER_ROW,
        id_name: Some("member"),
        id_number: Some(user),
        label: None,
        background_rgb: None,
        own_path: &[],
        around_path: &[],
        child_count: 1,
    }
}

fn run_member_row(user: u64, cfg: &PhencordConfig) -> Vec<(usize, Ui)> {
    let plugin = ShowHiddenThingsPlugin;
    let ctx = PluginContext::new(plugin.spec(), cfg);
    with_test_ui_node(&member_row(user), |node| plugin.on_ui(node, &ctx)).pushed_ui
}

#[test]
fn timed_out_members_get_a_timeout_icon_in_the_member_list() {
    let _guard = lock();
    seed_member_list();
    let cfg = PhencordConfig::default();
    let pushed = run_member_row(MUTED_USER, &cfg);
    assert_eq!(pushed.len(), 1);
    let Ui::IconTip { icon, tooltip, .. } = &pushed[0].1 else {
        panic!("expected a timeout icon, got {:?}", pushed[0].1);
    };
    assert_eq!(*icon, "UserClock");
    assert!(tooltip.starts_with("muted's timeout ends in "));
}

#[test]
fn members_without_an_active_timeout_get_no_icon() {
    let _guard = lock();
    seed_member_list();
    let cfg = PhencordConfig::default();
    assert!(run_member_row(FREE_USER, &cfg).is_empty());
    assert!(run_member_row(EXPIRED_USER, &cfg).is_empty());
}

#[test]
fn timeout_icons_follow_the_show_timeouts_setting() {
    let _guard = lock();
    seed_member_list();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("showHiddenThings", "showTimeouts", json!(false));
    assert!(run_member_row(MUTED_USER, &cfg).is_empty());
}

#[test]
fn voice_channels_group_connected_users_per_guild() {
    let _guard = lock();
    for (user, guild, channel) in [
        (MUTED_USER, GUILD, HIDDEN),
        (FREE_USER, GUILD, HIDDEN),
        (EXPIRED_USER, GUILD, LISTED),
    ] {
        directory::ingest(
            "VOICE_STATE_UPDATE",
            &json!({
                "user_id": user.to_string(),
                "guild_id": guild.to_string(),
                "channel_id": channel.to_string(),
            }),
        );
    }
    directory::ingest(
        "VOICE_STATE_UPDATE",
        &json!({
            "user_id": "210000000000000099",
            "guild_id": OTHER_GUILD.to_string(),
            "channel_id": "230000000000000099",
        }),
    );
    let channels = directory::voice_channels(GUILD);
    assert_eq!(
        channels,
        vec![(LISTED, vec![EXPIRED_USER]), (HIDDEN, vec![MUTED_USER, FREE_USER])]
    );
    for user in [MUTED_USER, FREE_USER, EXPIRED_USER, 210_000_000_000_000_099] {
        directory::ingest(
            "VOICE_STATE_UPDATE",
            &json!({ "user_id": user.to_string(), "channel_id": null }),
        );
    }
    assert!(directory::voice_channels(GUILD).is_empty());
}

#[test]
fn only_channels_missing_from_the_channel_list_are_hidden() {
    let occupied = vec![
        (LISTED, vec![EXPIRED_USER]),
        (HIDDEN, vec![MUTED_USER, FREE_USER]),
        (HIDDEN + 1, Vec::new()),
    ];
    let hidden = hidden_voice_channels(&[LISTED], occupied);
    assert_eq!(
        hidden,
        vec![HiddenVoiceChannel {
            channel_id: HIDDEN,
            user_ids: vec![MUTED_USER, FREE_USER],
        }]
    );
}

#[test]
fn modal_body_lists_each_hidden_channel_with_its_users() {
    let _guard = lock();
    let hidden = [HiddenVoiceChannel {
        channel_id: HIDDEN,
        user_ids: vec![MUTED_USER, FREE_USER],
    }];
    let Ui::Column { children, .. } = modal_body(GUILD, &hidden) else {
        panic!("expected a column");
    };
    assert_eq!(children.len(), 2);
    let Ui::Column { children: block, .. } = &children[0] else {
        panic!("expected a channel block");
    };
    assert_eq!(block.len(), 3);

    let empty = modal_body(GUILD, &[]);
    assert!(matches!(empty, Ui::Text { .. }));
}
