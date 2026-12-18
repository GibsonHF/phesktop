use serde_json::json;

use super::{
    clickable_tile, first_channel, icon_url, sidebar_ui, tile_ui, SidebarState, Tile, MAX_TILES,
    OPEN_GUILD_ACTION,
};
use crate::plugins::api::actions::StoreChannel;
use crate::plugins::api::{Ui, UiAction};

fn ready() -> serde_json::Value {
    json!({"guilds": [
        {"id": "10", "name": "Alpha", "icon": "abc_123"},
        {"id": "11", "properties": {"name": "Beta", "icon": null}},
        {"id": "12", "name": "Gamma", "icon": "../bad"}
    ]})
}

#[test]
fn ready_collects_names_and_valid_icons_only() {
    let mut state = SidebarState::default();
    state.apply_gateway("READY", &ready());
    state.add_member(1, 10);
    state.add_member(1, 11);
    state.add_member(1, 12);
    let tiles = state.tiles();
    assert_eq!(tiles[0].icon.as_deref(), Some("abc_123"));
    assert_eq!(tiles[1].name, "Beta");
    assert_eq!(tiles[1].icon, None);
    assert_eq!(tiles[2].icon, None);
}

#[test]
fn collapse_removes_the_folder_and_expand_keeps_members() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    state.add_member(1, 10);
    state.expand(1);
    assert_eq!(state.tiles().len(), 1);
    state.collapse(1);
    assert!(state.tiles().is_empty());
}

#[test]
fn guild_delete_respects_unavailable() {
    let mut state = SidebarState::default();
    state.apply_gateway("READY", &ready());
    state.apply_gateway("GUILD_DELETE", &json!({"id": "10", "unavailable": true}));
    assert!(state.guilds.contains_key(&10));
    state.apply_gateway("GUILD_DELETE", &json!({"id": "10"}));
    assert!(!state.guilds.contains_key(&10));
}

#[test]
fn guild_update_keeps_name_when_missing() {
    let mut state = SidebarState::default();
    state.apply_gateway("READY", &ready());
    state.apply_gateway("GUILD_UPDATE", &json!({"id": "10", "icon": "new"}));
    assert_eq!(state.guilds[&10].name, "Alpha");
    assert_eq!(state.guilds[&10].icon.as_deref(), Some("new"));
}

#[test]
fn refresh_only_when_anchored_and_stale() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    assert!(!state.take_refresh_slot());
    state.anchored = true;
    assert!(state.take_refresh_slot());
    assert!(!state.take_refresh_slot());
    state.rendered = state.tiles();
    assert!(!state.is_stale());
}

#[test]
fn tiles_are_capped() {
    let mut state = SidebarState::default();
    for guild in 0..(MAX_TILES as u64 + 10) {
        state.add_member(1, guild + 1);
    }
    assert_eq!(state.tiles().len(), MAX_TILES);
}

#[test]
fn sidebar_builds_avatar_or_initial() {
    let tiles = [
        Tile { guild_id: 5, name: "x".into(), icon: Some("h".into()) },
        Tile { guild_id: 6, name: "beta".into(), icon: None },
    ];
    let Ui::Styled { child, style } = sidebar_ui(&tiles, 72.0, 0x1e1f22) else {
        panic!("sidebar is a styled column");
    };
    assert_eq!(style.absolute_inset, Some([0.0, 0.0, 0.0, 72.0]));
    assert!(style.occlude);
    let Ui::ScrollColumn { children, .. } = *child else {
        panic!("sidebar holds a scrolling column");
    };
    assert_eq!(children[0], clickable_tile(&tiles[0]));
    let Ui::Styled { child, style } = &children[0] else {
        panic!("tiles keep their size");
    };
    assert_eq!(style.flex_shrink, Some(0.0));
    let Ui::Clickable { action, child } = &**child else {
        panic!("tile is clickable");
    };
    assert_eq!(*action, UiAction::new(OPEN_GUILD_ACTION, 5));
    assert_eq!(**child, Ui::avatar(icon_url(5, "h"), 48.0));
    let Ui::Styled { child, .. } = tile_ui(&tiles[1]) else {
        panic!("fallback tile is styled");
    };
    assert!(matches!(&*child, Ui::Text { text, .. } if text == "B"));
}

fn channel(id: u64, kind: u8, position: u32, parent_id: Option<u64>) -> StoreChannel {
    StoreChannel {
        id,
        kind,
        position,
        parent_id,
        ..StoreChannel::default()
    }
}

#[test]
fn first_channel_prefers_uncategorized_then_category_order() {
    let channels = [
        channel(1, 4, 1, None),
        channel(2, 4, 0, None),
        channel(10, 0, 0, Some(1)),
        channel(11, 0, 5, Some(2)),
        channel(12, 2, 0, None),
    ];
    assert_eq!(first_channel(&channels), Some(11));
    let with_loose = [channels.as_slice(), &[channel(13, 0, 9, None)]].concat();
    assert_eq!(first_channel(&with_loose), Some(13));
}

#[test]
fn first_channel_skips_non_text_kinds() {
    assert_eq!(first_channel(&[channel(1, 2, 0, None), channel(2, 4, 0, None)]), None);
    assert_eq!(first_channel(&[channel(3, 5, 0, None)]), Some(3));
    assert_eq!(first_channel(&[]), None);
}

#[test]
fn nothing_is_hidden_until_an_insert_succeeded() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    assert!(!state.hides(1));
    assert!(state.record_insert(true));
    assert!(state.hides(1));
    assert!(!state.hides(2));
}

#[test]
fn failed_or_empty_insert_unhides_everything() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    state.record_insert(true);
    assert!(state.record_insert(false));
    assert!(!state.hides(1));
    assert!(!state.record_insert(false));

    let mut empty = SidebarState::default();
    empty.expand(1);
    empty.record_insert(true);
    assert!(!empty.hides(1));
}

#[test]
fn folders_cut_by_the_tile_cap_stay_visible_inline() {
    let mut state = SidebarState::default();
    for guild in 0..MAX_TILES as u64 {
        state.add_member(1, guild + 1);
    }
    state.add_member(2, 500);
    state.record_insert(true);
    assert!(state.hides(1));
    assert!(!state.hides(2));
}

#[test]
fn membership_is_sticky_while_hidden_and_collapse_restores() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    state.add_member(1, 11);
    state.record_insert(true);
    state.expand(1);
    assert_eq!(state.tiles().len(), 2);
    assert!(state.hides(1));
    assert!(!state.record_insert(true));
    state.collapse(1);
    assert!(!state.hides(1));
    assert!(state.tiles().is_empty());
}

#[test]
fn disabling_the_setting_stops_hiding() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    state.record_insert(true);
    state.stop_hiding();
    assert!(!state.hides(1));
    assert_eq!(state.tiles().len(), 1);
}

#[test]
fn store_info_fills_tiles_and_drops_bad_hashes() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    state.add_member(1, 11);
    state.set_guild(10, "Alpha".into(), Some("abc".into()));
    state.set_guild(11, "Beta".into(), Some("../x".into()));
    let tiles = state.tiles();
    assert_eq!(tiles[0].icon.as_deref(), Some("abc"));
    assert_eq!(tiles[1].name, "Beta");
    assert_eq!(tiles[1].icon, None);
}

#[test]
fn unknown_guilds_are_asked_once_per_cooldown() {
    let mut state = SidebarState::default();
    state.add_member(1, 10);
    state.add_member(1, 11);
    state.set_guild(11, "Beta".into(), None);
    let tiles = state.tiles();
    assert_eq!(state.unknown_guilds(&tiles), [10]);
    assert!(state.unknown_guilds(&tiles).is_empty());
}

#[test]
fn nameless_tile_is_a_plain_circle() {
    let tile = Tile { guild_id: 7, name: String::new(), icon: None };
    let Ui::Styled { child, .. } = tile_ui(&tile) else {
        panic!("fallback tile is styled");
    };
    assert!(matches!(*child, Ui::Column { ref children, .. } if children.is_empty()));
}
