use phencord_common::local_time::LocalZone;
use serde_json::json;

use super::*;

const A: u64 = 1_408_626_069_942_042_634;

fn rows(ids: &[Option<u64>]) -> Vec<Option<u64>> {
    ids.to_vec()
}

fn logged(id: u64, channel: &str, content: &str) -> LoggedMessage {
    LoggedMessage {
        id: id.to_string(),
        channel_id: channel.to_owned(),
        guild_id: None,
        author_id: "7".to_owned(),
        author_name: "Alice".to_owned(),
        author_bot: false,
        latest_content: content.to_owned(),
        edits: Vec::new(),
        attachments: vec![json!({ "id": "1", "filename": "cat.png" })],
    }
}

#[test]
fn ghost_goes_before_the_first_newer_row() {
    let visible = rows(&[Some(A), Some(A + 10), Some(A + 20)]);
    assert_eq!(insertion_plan(&visible, &[A + 5]), [(1, A + 5)]);
}

#[test]
fn ghost_newer_than_every_row_is_appended() {
    let visible = rows(&[Some(A), Some(A + 10)]);
    assert_eq!(insertion_plan(&visible, &[A + 50]), [(2, A + 50)]);
}

#[test]
fn ghost_older_than_every_row_is_left_out() {
    let visible = rows(&[Some(A), Some(A + 10)]);
    assert!(insertion_plan(&visible, &[A - 5]).is_empty());
}

#[test]
fn ghost_of_a_row_that_is_still_listed_is_left_out() {
    let visible = rows(&[Some(A), Some(A + 10), Some(A + 20)]);
    assert!(insertion_plan(&visible, &[A + 10]).is_empty());
}

#[test]
fn dividers_do_not_count_as_neighbours() {
    assert!(insertion_plan(&rows(&[None, None]), &[A]).is_empty());
    let visible = rows(&[None, Some(A + 10)]);
    assert!(insertion_plan(&visible, &[A]).is_empty());
    let visible = rows(&[Some(A), None, Some(A + 10)]);
    assert_eq!(insertion_plan(&visible, &[A + 5]), [(2, A + 5)]);
}

#[test]
fn several_ghosts_are_planned_from_the_end_and_keep_their_order() {
    let visible = rows(&[Some(A), Some(A + 100)]);
    let plan = insertion_plan(&visible, &[A + 10, A + 20, A + 200]);
    assert_eq!(plan, [(2, A + 200), (1, A + 20), (1, A + 10)]);
    let mut children: Vec<u64> = vec![A, A + 100];
    for (index, id) in plan {
        children.insert(index, id);
    }
    assert_eq!(children, [A, A + 10, A + 20, A + 100, A + 200]);
}

#[test]
fn row_ids_are_read_from_chat_row_element_ids() {
    assert_eq!(
        row_message_id("chat-row-110000000000000090.0.1.0.0.0.0.r0"),
        Some(110_000_000_000_000_090)
    );
    assert_eq!(row_message_id("chat-row-12.0"), None);
    assert_eq!(row_message_id("chat-item"), None);
}

#[test]
fn a_pass_is_only_used_for_the_next_one() {
    let mut layout = GhostLayout::default();
    layout.begin_pass();
    layout.enter_item();
    layout.see_message(A);
    layout.see_message(A + 1);
    layout.enter_item();
    assert!(layout.rows().is_empty());
    layout.begin_pass();
    assert_eq!(layout.rows(), [Some(A), None]);
    assert!(layout.matches_children(2));
    assert!(!layout.matches_children(3));
}

#[test]
fn first_refresh_is_asked_once_until_rows_are_seen() {
    let mut layout = GhostLayout::default();
    assert!(!layout.wants_first_refresh(0));
    assert!(layout.wants_first_refresh(4));
    assert!(!layout.wants_first_refresh(4));
    layout.enter_item();
    layout.begin_pass();
    assert!(!layout.wants_first_refresh(4));
    layout.begin_pass();
    assert!(layout.wants_first_refresh(4));
}

#[test]
fn channel_comes_from_a_visible_logged_message() {
    let mut state = MessageLoggerState::with_capacity(8);
    state.upsert(logged(A + 10, "5", "hi"));
    state.upsert(logged(A + 20, "6", "other"));
    let visible = rows(&[None, Some(A + 99), Some(A + 10)]);
    assert_eq!(visible_channel(&state, &visible).as_deref(), Some("5"));
    assert_eq!(visible_channel(&state, &rows(&[Some(A + 99)])), None);
}

#[test]
fn channel_falls_back_to_remembered_rows() {
    let mut state = MessageLoggerState::with_capacity(8);
    let earlier = rows(&[Some(A), Some(A + 10), None, Some(A + 20)]);
    assert_eq!(visible_channel(&state, &earlier), None);
    state.ghosts.remember_channel(&earlier, "5");
    let later = rows(&[None, Some(A + 20), Some(A + 30)]);
    assert_eq!(visible_channel(&state, &later).as_deref(), Some("5"));
    assert_eq!(visible_channel(&state, &rows(&[Some(A + 99)])), None);
}

#[test]
fn remembered_rows_are_bounded() {
    let mut layout = GhostLayout::default();
    let ids: Vec<Option<u64>> = (0..ROW_CHANNEL_CAPACITY as u64 + 50)
        .map(|offset| Some(A + offset))
        .collect();
    layout.remember_channel(&ids, "5");
    assert_eq!(layout.row_channels.len(), ROW_CHANNEL_CAPACITY);
}

#[test]
fn deleted_ids_are_limited_to_the_channel_and_sorted() {
    let mut state = MessageLoggerState::with_capacity(8);
    for (id, channel) in [(A + 30, "5"), (A + 10, "5"), (A + 20, "6")] {
        state.upsert(logged(id, channel, "x"));
        state.move_to_deleted(&id.to_string());
    }
    assert_eq!(deleted_in_channel(&state, "5"), [A + 10, A + 30]);
}

#[test]
fn timestamps_follow_the_snowflake_in_the_local_zone() {
    let id = (1_700_000_000_000u64 - 1_420_070_400_000) << 22;
    assert_eq!(
        timestamp_text(&id.to_string(), &LocalZone::fixed(0)).as_deref(),
        Some("11/14/2023 10:13 PM")
    );
    assert_eq!(
        timestamp_text(&id.to_string(), &LocalZone::fixed(3600)).as_deref(),
        Some("11/14/2023 11:13 PM")
    );
    assert_eq!(timestamp_text("nope", &LocalZone::fixed(0)), None);
}

#[test]
fn ghost_row_shows_author_time_content_and_attachments() {
    let entry = logged(A, "5", "hello");
    let Some(Ui::Styled { child, style }) = ghost_row(&entry, true, false) else {
        panic!("expected a styled column");
    };
    let Ui::Column { children, .. } = *child else {
        panic!("expected a column");
    };
    assert_eq!(children.len(), 3);
    assert_eq!(style, UiStyle::new().padding(4.0, 16.0, 4.0, GHOST_AVATAR_GUTTER));
    let Ui::Row { children: header, .. } = &children[0] else {
        panic!("expected a header row");
    };
    assert!(matches!(&header[0], Ui::Text { text, color: Some(UiColor::Error), .. } if text == "Alice"));
    assert!(matches!(&header[2], Ui::Text { text, .. } if text == "(deleted)"));
    assert!(matches!(&children[1], Ui::Text { text, color: Some(UiColor::Error), .. } if text == "hello"));
    assert!(matches!(&children[2], Ui::Text { text, .. } if text == "[attachment] cat.png"));
}

#[test]
fn overlay_ghost_uses_a_background_and_default_text_colour() {
    let entry = logged(A, "5", "hello");
    let Some(Ui::Styled { child, style }) = ghost_row(&entry, false, true) else {
        panic!("expected a styled column");
    };
    assert_eq!(
        style,
        UiStyle::new()
            .padding(4.0, 16.0, 4.0, GHOST_AVATAR_GUTTER)
            .background(UiColor::Rgb(DELETED_OVERLAY_BACKGROUND))
    );
    let Ui::Column { children, .. } = *child else {
        panic!("expected a column");
    };
    assert_eq!(children.len(), 2);
    assert!(matches!(&children[1], Ui::Text { color: None, .. }));
}
