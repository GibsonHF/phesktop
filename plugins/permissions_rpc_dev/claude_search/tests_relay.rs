use std::sync::Arc;

use serde_json::{json, Value};

use crate::plugins::api::actions::{Method, ToastKind};

use super::discord::Discord;
use super::relay_format::{
    format_relay_message, split_into_chunks, AuthorColors, MAX_CHUNK_LENGTH,
};
use super::router::App;
use super::tests_support::{
    call, dm_channel, fast_app, get, guild_channel, message, post_json, raw_request, MockDiscord,
};

fn relay_body(source: &str, destination: &str) -> Value {
    json!({ "source": source, "destination": destination })
}

fn prepared() -> (App, Arc<MockDiscord>) {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.add_channel(dm_channel(30, &[(7, "Sam")]));
    (app, discord)
}

fn start(app: &App, discord: &Arc<MockDiscord>) {
    discord.approve(true);
    let reply = call(app, discord, &post_json("/relay", &relay_body("11", "30")));
    assert_eq!(reply.body, json!({ "started": true }));
}

fn author(id: &str, name: &str) -> Value {
    json!({ "id": id, "username": name, "global_name": null })
}

#[test]
fn relay_lines_prefix_a_stable_color_per_author() {
    let mut colors = AuthorColors::default();
    let mut first = message("1", "11", "sam", "hello");
    first["author"] = author("7", "sam");
    let mut second = message("2", "11", "ann", "hi");
    second["author"] = author("8", "ann");
    second["author"]["global_name"] = json!("Ann");

    assert_eq!(
        format_relay_message(&first, &mut colors),
        "🔴 **sam:** hello"
    );
    assert_eq!(format_relay_message(&second, &mut colors), "🔵 **Ann:** hi");
    assert_eq!(
        format_relay_message(&first, &mut colors),
        "🔴 **sam:** hello"
    );
}

#[test]
fn relay_lines_append_attachment_urls_and_fall_back_to_a_placeholder() {
    let mut colors = AuthorColors::default();
    let mut with_files = message("1", "11", "sam", "look");
    with_files["attachments"] =
        json!([{ "url": "https://cdn.example/a.png" }, { "url": "https://cdn.example/b.png" }]);
    let mut only_file = message("2", "11", "sam", "");
    only_file["attachments"] = json!([{ "url": "https://cdn.example/c.png" }]);
    let empty = message("3", "11", "sam", "");

    assert_eq!(
        format_relay_message(&with_files, &mut colors),
        "🔴 **sam:** look https://cdn.example/a.png https://cdn.example/b.png"
    );
    assert_eq!(
        format_relay_message(&only_file, &mut colors),
        "🔴 **sam:** https://cdn.example/c.png"
    );
    assert_eq!(
        format_relay_message(&empty, &mut colors),
        "🔴 **sam:** [attachment]"
    );
}

#[test]
fn author_colors_wrap_after_nine_authors() {
    let mut colors = AuthorColors::default();
    let lines: Vec<String> = (0..10)
        .map(|index| {
            let mut next = message("1", "11", "u", "x");
            next["author"] = author(&index.to_string(), "u");
            format_relay_message(&next, &mut colors)
        })
        .collect();

    assert!(lines[0].starts_with("🔴"));
    assert!(lines[8].starts_with("⚫"));
    assert!(lines[9].starts_with("🔴"));
}

#[test]
fn chunks_join_lines_with_newlines_and_split_at_the_limit() {
    let short = vec!["one".to_owned(), "two".to_owned()];
    assert_eq!(split_into_chunks(&short), vec!["one\ntwo"]);
    assert!(split_into_chunks(&[]).is_empty());
    assert!(split_into_chunks(&[String::new()]).is_empty());

    let line = "x".repeat(1000);
    let chunks = split_into_chunks(&[line.clone(), line.clone(), line.clone()]);
    assert_eq!(chunks.len(), 3);
    assert!(chunks.iter().all(|chunk| chunk.len() == 1000));

    let exact = "y".repeat(MAX_CHUNK_LENGTH - 1 - 3);
    let chunks = split_into_chunks(&[exact.clone(), "abc".to_owned()]);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].chars().count(), MAX_CHUNK_LENGTH);
}

#[test]
fn chunks_cut_overlong_lines_without_losing_text() {
    let long = "z".repeat(MAX_CHUNK_LENGTH * 2 + 10);
    let chunks = split_into_chunks(std::slice::from_ref(&long));

    assert_eq!(
        chunks.iter().map(String::len).collect::<Vec<_>>(),
        vec![1900, 1900, 10]
    );
    assert_eq!(chunks.concat(), long);

    let emoji = "😀".repeat(1000);
    let chunks = split_into_chunks(&[emoji]);
    assert!(chunks
        .iter()
        .all(|chunk| chunk.encode_utf16().count() <= MAX_CHUNK_LENGTH));
    assert_eq!(chunks.concat().chars().count(), 1000);
}

#[test]
fn relay_body_and_ids_are_validated() {
    let (app, discord) = prepared();

    let reply = call(&app, &discord, &raw_request("POST", "/relay", &[], "{}"));
    assert_eq!(reply.status, 415);

    let shape =
        json!({ "error": "Body must be { source: string, destination: string, after?: string }" });
    for body in [
        json!({}),
        json!({ "source": "11" }),
        json!({ "source": "11", "destination": "30", "after": 4 }),
    ] {
        let reply = call(&app, &discord, &post_json("/relay", &body));
        assert_eq!((reply.status, reply.body), (400, shape.clone()), "{body}");
    }

    let cases = [
        (
            relay_body("x", "30"),
            "Invalid source, expected a numeric id",
        ),
        (
            relay_body("11", "y"),
            "Invalid destination, expected a numeric id",
        ),
        (
            json!({ "source": "11", "destination": "30", "after": "z" }),
            "Invalid after, expected a numeric id",
        ),
        (
            relay_body("11", "11"),
            "Source and destination must be different channels",
        ),
        (
            relay_body("11", "99"),
            "Unknown channel, the client has not loaded it",
        ),
        (
            relay_body("99", "30"),
            "Unknown channel, the client has not loaded it",
        ),
        (
            relay_body("30", "11"),
            "Relay destination must be a direct message or group DM",
        ),
    ];
    for (body, message) in cases {
        let reply = call(&app, &discord, &post_json("/relay", &body));
        assert_eq!(
            (reply.status, reply.body),
            (500, json!({ "error": message })),
            "{body}"
        );
    }
    assert!(discord.confirms.lock().unwrap().is_empty());
    assert_eq!(
        call(&app, &discord, &get("/relay")).body,
        json!({ "active": false })
    );
}

#[test]
fn relay_needs_approval_and_reports_cancellation() {
    let (app, discord) = prepared();
    discord.approve(false);

    let reply = call(
        &app,
        &discord,
        &post_json("/relay", &relay_body("11", "30")),
    );

    assert_eq!(
        reply.body,
        json!({ "started": false, "reason": "cancelled" })
    );
    let confirm = discord.confirms.lock().unwrap()[0].clone();
    assert!(confirm.contains("From: Lab #general"));
    assert!(confirm.contains("To: Direct message with Sam"));
    assert_eq!(
        call(&app, &discord, &get("/relay")).body,
        json!({ "active": false })
    );
}

#[test]
fn relay_starts_reports_status_and_stops() {
    let (app, discord) = prepared();
    start(&app, &discord);

    let status = call(&app, &discord, &get("/relay")).body;
    assert_eq!(status["active"], true);
    assert_eq!(status["source"], "11");
    assert_eq!(status["destination"], "30");
    assert_eq!(status["forwardedCount"], 0);
    assert!(status["startedAt"].as_str().unwrap().ends_with('Z'));
    assert!(status.get("lastForwardedAt").is_none());
    assert_eq!(discord.toasts.lock().unwrap()[0].1, ToastKind::Success);

    let reply = call(&app, &discord, &raw_request("DELETE", "/relay", &[], ""));
    assert_eq!(reply.body, json!({ "stopped": true }));
    let reply = call(&app, &discord, &raw_request("DELETE", "/relay", &[], ""));
    assert_eq!(reply.body, json!({ "stopped": false }));
    assert_eq!(
        call(&app, &discord, &get("/relay")).body,
        json!({ "active": false })
    );
}

#[test]
fn relay_refuses_a_second_start_while_one_awaits_approval() {
    let (app, discord) = prepared();
    app.relay_pending
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let reply = call(
        &app,
        &discord,
        &post_json("/relay", &relay_body("11", "30")),
    );

    assert_eq!(
        (reply.status, reply.body),
        (
            409,
            json!({ "error": "Another relay is waiting for approval" })
        )
    );
}

#[test]
fn relay_queues_only_messages_from_the_source_channel() {
    let (app, discord) = prepared();
    start(&app, &discord);

    app.relay.queue(&message("1", "11", "sam", "from source"));
    app.relay.queue(&message("2", "12", "sam", "other channel"));
    app.relay
        .queue(&message("3", "30", "sam", "from destination"));
    let generation = app.relay.current_generation().unwrap();
    discord.reply(
        Method::Post,
        "/channels/30/messages",
        200,
        json!({ "id": "900" }),
    );
    app.relay.flush(generation, discord.as_ref());

    let calls = discord.rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].body,
        Some(json!({ "content": "🔴 **sam:** from source" }))
    );
    app.relay.stop();
}

#[test]
fn relay_flush_batches_lines_into_one_message_and_counts_it() {
    let (app, discord) = prepared();
    start(&app, &discord);
    for (id, text) in [("1", "first"), ("2", "second")] {
        app.relay.queue(&message(id, "11", "sam", text));
    }
    discord.reply(
        Method::Post,
        "/channels/30/messages",
        200,
        json!({ "id": "900" }),
    );
    let generation = app.relay.current_generation().unwrap();

    app.relay.flush(generation, discord.as_ref());
    app.relay.flush(generation, discord.as_ref());

    let calls = discord.rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].body,
        Some(json!({ "content": "🔴 **sam:** first\n🔴 **sam:** second" }))
    );
    let status = app.relay.status();
    assert_eq!(status["forwardedCount"], 1);
    assert!(status["lastForwardedAt"].is_string());
    app.relay.stop();
}

#[test]
fn relay_flush_spaces_multiple_messages_apart() {
    let (app, discord) = prepared();
    start(&app, &discord);
    for id in 1..=3 {
        app.relay
            .queue(&message(&id.to_string(), "11", "sam", &"w".repeat(1500)));
    }
    for id in ["900", "901", "902"] {
        discord.reply(
            Method::Post,
            "/channels/30/messages",
            200,
            json!({ "id": id }),
        );
    }
    let generation = app.relay.current_generation().unwrap();

    app.relay.flush(generation, discord.as_ref());

    assert_eq!(discord.rest_calls().len(), 3);
    assert_eq!(
        discord.sleep_log(),
        vec![std::time::Duration::from_millis(5); 2]
    );
    assert_eq!(app.relay.status()["forwardedCount"], 3);
    app.relay.stop();
}

#[test]
fn relay_requeues_unsent_chunks_and_stops_after_three_failed_flushes() {
    let (app, discord) = prepared();
    start(&app, &discord);
    app.relay.queue(&message("1", "11", "sam", "keep me"));
    let generation = app.relay.current_generation().unwrap();

    for attempt in 1..=3 {
        app.relay.flush(generation, discord.as_ref());
        assert_eq!(discord.rest_calls().len(), attempt);
    }

    assert_eq!(app.relay.status(), json!({ "active": false }));
    let toasts = discord.toasts.lock().unwrap();
    assert_eq!(
        toasts.last().unwrap().0,
        "Relay stopped after 3 failed sends"
    );
    assert_eq!(toasts.last().unwrap().1, ToastKind::Error);
}

#[test]
fn relay_failure_streak_resets_after_a_successful_flush() {
    let (app, discord) = prepared();
    start(&app, &discord);
    let generation = app.relay.current_generation().unwrap();

    app.relay.queue(&message("1", "11", "sam", "a"));
    app.relay.flush(generation, discord.as_ref());
    app.relay.flush(generation, discord.as_ref());
    discord.reply(
        Method::Post,
        "/channels/30/messages",
        200,
        json!({ "id": "900" }),
    );
    app.relay.flush(generation, discord.as_ref());
    app.relay.queue(&message("2", "11", "sam", "b"));
    app.relay.flush(generation, discord.as_ref());
    app.relay.flush(generation, discord.as_ref());

    assert_eq!(app.relay.status()["active"], true);
    app.relay.stop();
}

#[test]
fn relay_backlog_is_queued_oldest_first() {
    let (app, discord) = prepared();
    discord.approve(true);
    discord.reply(
        Method::Get,
        "/channels/11/messages?after=50&limit=100",
        200,
        json!([
            message("53", "11", "sam", "newest"),
            message("52", "11", "sam", "oldest")
        ]),
    );
    let body = json!({ "source": "11", "destination": "30", "after": "50" });
    let reply = call(&app, &discord, &post_json("/relay", &body));
    assert_eq!(reply.body, json!({ "started": true }));
    discord.reply(
        Method::Post,
        "/channels/30/messages",
        200,
        json!({ "id": "900" }),
    );
    let generation = app.relay.current_generation().unwrap();

    app.relay.flush(generation, discord.as_ref());

    let sent = discord.rest_calls().pop().unwrap().body.unwrap();
    assert_eq!(sent["content"], "🔴 **sam:** oldest\n🔴 **sam:** newest");
    app.relay.stop();
}

#[test]
fn starting_a_new_relay_replaces_the_running_one() {
    let (app, discord) = prepared();
    discord.add_channel(dm_channel(31, &[(8, "Ann")]));
    start(&app, &discord);
    let first = app.relay.current_generation().unwrap();

    discord.approve(true);
    call(
        &app,
        &discord,
        &post_json("/relay", &relay_body("11", "31")),
    );

    assert_ne!(app.relay.current_generation().unwrap(), first);
    assert_eq!(
        call(&app, &discord, &get("/relay")).body["destination"],
        "31"
    );
    app.relay.flush(first, discord.as_ref() as &dyn Discord);
    assert!(discord.rest_calls().is_empty());
    app.relay.stop();
}
