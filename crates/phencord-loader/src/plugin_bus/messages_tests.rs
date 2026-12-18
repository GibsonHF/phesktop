use std::cell::Cell;
use std::ffi::c_void;

use serde_json::{json, Value};

use super::{capture_source_ptr, parse_rewritten_message, run_keeping_own_text};

thread_local! {
    static PARSED: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// Stands in for Discord's parser: remembers which buffer it was handed (the capture borrows from it).
unsafe extern "C" fn fake_parser(
    sret: *mut c_void,
    ptr: *const u8,
    len: usize,
    _key: usize,
    _key_len: usize,
    _capture: usize,
) -> *mut c_void {
    PARSED.with(|p| p.set((ptr as usize, len)));
    sret
}

fn parse(buf: &[u8], capture_key: usize) -> usize {
    // SAFETY: `fake_parser` only records the pointer it is given.
    unsafe {
        parse_rewritten_message(fake_parser, std::ptr::null_mut(), buf.to_vec(), capture_key, 8, 0);
    }
    PARSED.with(|p| p.get().0)
}

#[test]
fn capturing_parse_keeps_the_rewritten_json_after_return() {
    let parsed = parse(br#"{"id":"1","mentions":[{"id":"2"}]}"#, 0x1000);
    assert_eq!(capture_source_ptr(), Some(parsed));
}

#[test]
fn parse_without_capture_key_does_not_replace_the_kept_json() {
    let captured = parse(br#"{"id":"1","mentions":[]}"#, 0x1000);
    let nested = parse(br#"{"id":"3"}"#, 0);
    assert_ne!(captured, nested);
    assert_eq!(capture_source_ptr(), Some(captured));
}

#[test]
fn next_capturing_parse_releases_the_previous_json() {
    let first = parse(br#"{"id":"1","mentions":[]}"#, 0x1000);
    let second = parse(br#"{"id":"2","mentions":[]}"#, 0x1000);
    assert_ne!(first, second);
    assert_eq!(capture_source_ptr(), Some(second));
}

fn decorate(msg: &mut Value) -> bool {
    msg["content"] = json!("added by a plugin");
    msg["embeds"] = json!([{ "title": "kept" }]);
    if let Some(r) = msg.get_mut("referenced_message").filter(|r| r.is_object()) {
        r["content"] = json!("reply changed");
    }
    true
}

#[test]
fn plugin_text_on_own_message_is_undone_but_other_changes_stay() {
    let mut msg = json!({ "id": "1", "author": { "id": "42" }, "content": "mine" });
    assert!(run_keeping_own_text(&mut msg, &[42], decorate));
    assert_eq!(msg["content"], "mine");
    assert_eq!(msg["embeds"][0]["title"], "kept");
}

#[test]
fn plugin_text_on_foreign_message_stays() {
    let mut msg = json!({ "id": "1", "author": { "id": "7" }, "content": "theirs" });
    assert!(run_keeping_own_text(&mut msg, &[42], decorate));
    assert_eq!(msg["content"], "added by a plugin");
}

#[test]
fn unknown_own_id_or_author_keeps_the_original_text() {
    let mut msg = json!({ "id": "1", "author": { "id": "7" }, "content": "x" });
    run_keeping_own_text(&mut msg, &[], decorate);
    assert_eq!(msg["content"], "x");
    let mut no_author = json!({ "id": "1", "content": "y" });
    run_keeping_own_text(&mut no_author, &[42], decorate);
    assert_eq!(no_author["content"], "y");
    let mut no_content = json!({ "id": "1", "author": { "id": "42" } });
    run_keeping_own_text(&mut no_content, &[42], decorate);
    assert!(no_content.get("content").is_none());
}

#[test]
fn messages_of_every_signed_in_account_keep_their_text() {
    // Two accounts are signed in: either may edit what it wrote, whichever connection parsed it.
    let mut second = json!({ "id": "1", "author": { "id": "43" }, "content": "second account" });
    run_keeping_own_text(&mut second, &[42, 43], decorate);
    assert_eq!(second["content"], "second account");
    let mut other = json!({ "id": "2", "author": { "id": "7" }, "content": "theirs" });
    run_keeping_own_text(&mut other, &[42, 43], decorate);
    assert_eq!(other["content"], "added by a plugin");
}

#[test]
fn own_reply_target_text_is_undone_foreign_one_stays() {
    let mut msg = json!({
        "id": "1", "author": { "id": "7" }, "content": "a",
        "referenced_message": { "id": "0", "author": { "id": "42" }, "content": "my old text" }
    });
    run_keeping_own_text(&mut msg, &[42], decorate);
    assert_eq!(msg["referenced_message"]["content"], "my old text");
    msg["referenced_message"]["author"]["id"] = json!("8");
    run_keeping_own_text(&mut msg, &[42], decorate);
    assert_eq!(msg["referenced_message"]["content"], "reply changed");
}

#[test]
fn untouched_message_reports_no_change() {
    let mut msg = json!({ "id": "1", "author": { "id": "42" }, "content": "mine" });
    assert!(!run_keeping_own_text(&mut msg, &[42], |_| false));
}
