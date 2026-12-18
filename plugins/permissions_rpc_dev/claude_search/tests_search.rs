use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::plugins::api::actions::{Method, RestError};

use super::router::Throttle;
use super::tests_support::{call, dm_channel, fast_app, get, guild_channel, message, MockDiscord};

fn hit(mut message: Value) -> Value {
    message["hit"] = json!(true);
    message
}

#[test]
fn guild_search_keeps_only_hits_and_formats_messages() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    let mut found = hit(message("500", "11", "sam", "found it"));
    found["author"]["global_name"] = json!("Sam");
    found["message_reference"] = json!({ "message_id": "400" });
    found["attachments"] = json!([{ "url": "https://cdn.example/a.png" }]);
    discord.reply(
        Method::Get,
        "/guilds/100/messages/search?content=found%20it&author_id=7&channel_id=11&has=image&min_id=1&max_id=9&offset=25&sort_by=timestamp&sort_order=asc",
        200,
        json!({
            "total_results": 42,
            "messages": [[message("499", "11", "sam", "context"), found], [hit(message("501", "999", "sam", "elsewhere"))]]
        }),
    );

    let reply = call(
        &app,
        &discord,
        &get("/search?guild=100&content=found%20it&author=7&channel=11&has=image&min_id=1&max_id=9&offset=25&sort_by=timestamp&sort_order=asc"),
    );

    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["totalResults"], 42);
    assert_eq!(
        reply.body["messages"],
        json!([
            {
                "id": "500",
                "channelId": "11",
                "channelName": "general",
                "authorName": "Sam",
                "content": "found it",
                "timestamp": "2026-01-01T00:00:00.000000+00:00",
                "replyTo": "400",
                "attachments": ["https://cdn.example/a.png"],
                "link": "https://discord.com/channels/100/11/500"
            },
            {
                "id": "501",
                "channelId": "999",
                "authorName": "sam",
                "content": "elsewhere",
                "timestamp": "2026-01-01T00:00:00.000000+00:00",
                "attachments": [],
                "link": "https://discord.com/channels/100/999/501"
            }
        ])
    );
}

#[test]
fn dm_search_uses_the_channel_endpoint_and_the_me_scope() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(dm_channel(30, &[(7, "Sam")]));
    discord.reply(
        Method::Get,
        "/channels/30/messages/search?content=hi&author_id=7",
        200,
        json!({ "total_results": 1, "messages": [[hit(message("600", "30", "sam", "hi"))]] }),
    );

    let reply = call(
        &app,
        &discord,
        &get("/search?channel=30&content=hi&author=sam"),
    );

    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["messages"][0]["channelName"], "");
    assert_eq!(
        reply.body["messages"][0]["link"],
        "https://discord.com/channels/@me/30/600"
    );
}

#[test]
fn author_names_resolve_through_guild_member_search() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.reply(
        Method::Get,
        "/guilds/100/members/search?query=Sam&limit=10",
        200,
        json!([
            { "user": { "id": "8", "username": "samuel", "global_name": null } },
            { "user": { "id": "7", "username": "sam", "global_name": "Sammy" } }
        ]),
    );
    discord.reply(
        Method::Get,
        "/guilds/100/messages/search?author_id=7",
        200,
        json!({ "total_results": 0, "messages": [] }),
    );

    let reply = call(&app, &discord, &get("/search?guild=100&author=Sam"));
    assert_eq!(reply.body, json!({ "totalResults": 0, "messages": [] }));

    discord.reply(
        Method::Get,
        "/guilds/100/members/search?query=Ghost&limit=10",
        200,
        json!([]),
    );
    let reply = call(&app, &discord, &get("/search?guild=100&author=Ghost"));
    assert_eq!(reply.status, 500);
    assert_eq!(
        reply.body,
        json!({ "error": "Could not find a user named \"Ghost\", pass a user id instead" })
    );
}

#[test]
fn search_requires_numeric_ids() {
    let app = fast_app();
    let discord = MockDiscord::new();

    let reply = call(&app, &discord, &get("/search?guild=abc"));
    assert_eq!(
        reply.body,
        json!({ "error": "Invalid guild, expected a numeric id" })
    );

    let reply = call(&app, &discord, &get("/search?channel=555"));
    assert_eq!(
        reply.body,
        json!({ "error": "Invalid guild, expected a numeric id" })
    );
}

#[test]
fn search_retries_while_discord_indexes_then_gives_up() {
    let app = fast_app();
    let discord = MockDiscord::new();
    let path = "/guilds/100/messages/search?content=x";
    discord.reply(Method::Get, path, 202, json!({ "retry_after": 5.0 }));
    discord.reply(Method::Get, path, 202, json!({ "retry_after": 0.5 }));
    discord.reply(
        Method::Get,
        path,
        200,
        json!({ "total_results": 0, "messages": [] }),
    );

    let reply = call(&app, &discord, &get("/search?guild=100&content=x"));

    assert_eq!(reply.status, 200);
    assert_eq!(
        discord.sleep_log(),
        vec![Duration::from_secs(5), Duration::from_secs(2)]
    );

    let stuck = MockDiscord::new();
    for _ in 0..3 {
        stuck.reply(Method::Get, path, 202, json!({ "retry_after": 1 }));
    }
    let reply = call(&fast_app(), &stuck, &get("/search?guild=100&content=x"));
    assert_eq!(reply.status, 500);
    assert_eq!(
        reply.body,
        json!({ "error": "Discord is still indexing this server, try again shortly" })
    );
    assert_eq!(stuck.rest_calls().len(), 3);
}

#[test]
fn discord_failures_surface_status_and_message() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.fail(
        Method::Get,
        "/guilds/100/messages/search?content=x",
        RestError::Api {
            code: 50001,
            message: "Missing Access".to_owned(),
            status: 403,
        },
    );

    let reply = call(&app, &discord, &get("/search?guild=100&content=x"));

    assert_eq!(
        (reply.status, reply.body),
        (
            500,
            json!({ "error": "Discord returned 403: Missing Access" })
        )
    );
}

#[test]
fn messages_default_clamp_and_validate_the_limit() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.reply(
        Method::Get,
        "/channels/11/messages?limit=50&before=900&after=100",
        200,
        json!([message("500", "11", "sam", "hello")]),
    );
    discord.reply(
        Method::Get,
        "/channels/11/messages?limit=100",
        200,
        json!([]),
    );

    let reply = call(
        &app,
        &discord,
        &get("/messages?channel=11&before=900&after=100"),
    );
    assert_eq!(
        reply.body,
        json!([{
            "id": "500",
            "channelId": "11",
            "channelName": "general",
            "authorName": "sam",
            "content": "hello",
            "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "attachments": [],
            "link": "https://discord.com/channels/100/11/500"
        }])
    );

    assert_eq!(
        call(&app, &discord, &get("/messages?channel=11&limit=500")).body,
        json!([])
    );

    for bad in ["0", "-3", "abc", "1.5", ""] {
        let reply = call(
            &app,
            &discord,
            &get(&format!("/messages?channel=11&limit={bad}")),
        );
        assert_eq!(
            reply.body,
            json!({ "error": "Invalid limit, expected a positive integer" }),
            "limit={bad:?}"
        );
    }

    let reply = call(&app, &discord, &get("/messages?channel=11&before=x"));
    assert_eq!(
        reply.body,
        json!({ "error": "Invalid before, expected a numeric id" })
    );
}

#[test]
fn messages_fall_back_to_the_channel_endpoint_for_unknown_channels() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.reply(
        Method::Get,
        "/channels/77",
        200,
        json!({ "id": "77", "name": "thread", "guild_id": "100" }),
    );
    discord.reply(
        Method::Get,
        "/channels/77/messages?limit=50",
        200,
        json!([message("1", "77", "sam", "x")]),
    );

    let reply = call(&app, &discord, &get("/messages?channel=77"));

    assert_eq!(reply.body[0]["channelName"], "thread");
    assert_eq!(
        reply.body[0]["link"],
        "https://discord.com/channels/100/77/1"
    );
}

#[test]
fn pins_unwrap_items_and_add_pinned_at() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.reply(
        Method::Get,
        "/channels/11/messages/pins",
        200,
        json!({
            "items": [{ "pinned_at": "2026-02-02T00:00:00+00:00", "message": message("500", "11", "sam", "keep") }],
            "has_more": false
        }),
    );

    let reply = call(&app, &discord, &get("/pins?channel=11"));

    assert_eq!(reply.body[0]["id"], "500");
    assert_eq!(reply.body[0]["pinnedAt"], "2026-02-02T00:00:00+00:00");
    assert_eq!(reply.body[0]["channelName"], "general");
}

#[test]
fn threads_combine_active_threads_for_the_parent_with_archived_pages() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.reply(
        Method::Get,
        "/guilds/100/threads/active",
        200,
        json!({ "threads": [
            { "id": "21", "name": "ideas", "parent_id": "11", "message_count": 4, "last_message_id": "1000000000000000000", "thread_metadata": { "archived": false } },
            { "id": "22", "name": "other", "parent_id": "12", "message_count": 1, "thread_metadata": { "archived": false } }
        ] }),
    );
    discord.reply(
        Method::Get,
        "/channels/11/threads/search?archived=true&sort_by=last_message_time&sort_order=desc&limit=25&offset=25",
        200,
        json!({ "threads": [
            { "id": "31", "name": "old", "parent_id": "11", "message_count": 9, "thread_metadata": { "archived": true } }
        ], "has_more": true }),
    );

    let reply = call(&app, &discord, &get("/threads?channel=11&offset=25"));

    assert_eq!(
        reply.body,
        json!({
            "active": [{
                "id": "21", "name": "ideas", "parentId": "11", "messageCount": 4,
                "lastActivity": "2022-07-22T11:22:59.101Z", "archived": false
            }],
            "archived": [{
                "id": "31", "name": "old", "parentId": "11", "messageCount": 9, "archived": true
            }],
            "hasMoreArchived": true
        })
    );
}

#[test]
fn rest_endpoints_wait_two_seconds_between_requests() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.reply(
        Method::Get,
        "/channels/11/messages/pins",
        200,
        json!({ "items": [] }),
    );
    discord.reply(
        Method::Get,
        "/channels/11/messages/pins",
        200,
        json!({ "items": [] }),
    );
    discord.reply(
        Method::Get,
        "/channels/11/messages/pins",
        200,
        json!({ "items": [] }),
    );

    call(&app, &discord, &get("/pins?channel=11"));
    assert!(discord.sleep_log().is_empty());

    call(&app, &discord, &get("/pins?channel=11"));
    assert_eq!(discord.sleep_log(), vec![Duration::from_secs(2)]);

    discord.advance(Duration::from_secs(3));
    call(&app, &discord, &get("/pins?channel=11"));
    assert_eq!(discord.sleep_log().len(), 1);

    call(&app, &discord, &get("/guilds"));
    assert_eq!(discord.sleep_log().len(), 1);
}

#[test]
fn throttle_wait_counts_from_the_previous_start() {
    let throttle = Throttle::new(Duration::from_secs(2));
    let start = Instant::now();

    assert_eq!(throttle.wait_needed(None, start), Duration::ZERO);
    assert_eq!(
        throttle.wait_needed(Some(start), start + Duration::from_millis(500)),
        Duration::from_millis(1500)
    );
    assert_eq!(
        throttle.wait_needed(Some(start), start + Duration::from_secs(2)),
        Duration::ZERO
    );
    assert_eq!(
        throttle.wait_needed(Some(start), start + Duration::from_secs(9)),
        Duration::ZERO
    );
}
