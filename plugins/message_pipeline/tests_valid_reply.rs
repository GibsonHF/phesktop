use serde_json::json;

use super::valid_reply::{reply_preview, state_from_response, ReplyCache, ReplyState};

#[test]
fn preview_names_the_author_and_flattens_the_content() {
    let message = json!({
        "id": "10",
        "author": { "username": "dana", "global_name": "Dana" },
        "content": "line one\n  line two",
    });
    assert_eq!(reply_preview(&message), "Dana: line one line two");
}

#[test]
fn preview_without_text_points_at_the_attachment() {
    let message = json!({ "id": "10", "author": { "username": "dana" }, "content": "" });
    assert_eq!(reply_preview(&message), "dana: Click to see attachment");
}

#[test]
fn around_lookup_decides_between_loaded_and_deleted() {
    let found = json!([{ "id": "10", "author": { "username": "dana" }, "content": "hi" }]);
    assert_eq!(
        state_from_response(&found, "10"),
        Some(ReplyState::Loaded("dana: hi".to_owned()))
    );
    assert_eq!(state_from_response(&found, "9"), Some(ReplyState::Deleted));
    assert_eq!(state_from_response(&json!([]), "10"), None);
}

#[test]
fn finished_lookups_stay_recorded_so_failures_are_not_retried() {
    let mut cache = ReplyCache::default();
    cache.in_flight.insert("10".to_owned());
    cache.states.insert("10".to_owned(), ReplyState::Fetching);
    cache.finish("10".to_owned(), ReplyState::Failed);
    assert!(cache.in_flight.is_empty());
    assert_eq!(cache.states.get("10"), Some(&ReplyState::Failed));
}
