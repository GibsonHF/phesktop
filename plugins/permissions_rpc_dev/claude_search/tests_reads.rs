use std::time::Duration;

use serde_json::{json, Value};

use crate::plugins::api::actions::{Method, StoreChannel};

use super::discord::GuildEntry;
use super::format::with_query;
use super::tests_support::{call, fast_app, get, MockDiscord};

const CHARSET: &str = "abcdefghijklmnopqrstuvwxyz0123456789_.";

fn member_search_path(guild: &str, query: &str) -> String {
    with_query(
        &format!("/guilds/{guild}/members/search"),
        &[("query", Some(query)), ("limit", Some("100"))],
    )
}

fn member(id: u64, name: &str, bot: bool) -> Value {
    json!({
        "user": { "id": id.to_string(), "username": name, "global_name": null, "bot": bot },
        "nick": null
    })
}

#[test]
fn guilds_returns_id_and_name_pairs() {
    let app = fast_app();
    let discord = MockDiscord::new();
    *discord.guilds.lock().unwrap() = vec![
        GuildEntry {
            id: 100,
            name: "Lab".to_owned(),
        },
        GuildEntry {
            id: 200,
            name: "Garage".to_owned(),
        },
    ];

    let reply = call(&app, &discord, &get("/guilds"));

    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body,
        json!([{ "id": "100", "name": "Lab" }, { "id": "200", "name": "Garage" }])
    );
}

#[test]
fn channels_lists_id_name_and_type_and_tolerates_unknown_guilds() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.guild_channels.lock().unwrap().insert(
        100,
        vec![
            StoreChannel {
                id: 11,
                name: Some("general".to_owned()),
                kind: 0,
                ..Default::default()
            },
            StoreChannel {
                id: 12,
                name: Some("Voice".to_owned()),
                kind: 2,
                ..Default::default()
            },
        ],
    );

    let reply = call(&app, &discord, &get("/channels?guild=100"));
    assert_eq!(
        reply.body,
        json!([
            { "id": "11", "name": "general", "type": 0 },
            { "id": "12", "name": "Voice", "type": 2 }
        ])
    );

    assert_eq!(
        call(&app, &discord, &get("/channels?guild=999")).body,
        json!([])
    );
    assert_eq!(
        call(&app, &discord, &get("/channels?guild=abc")).body,
        json!([])
    );
}

#[test]
fn dms_are_sorted_by_last_message_and_named_after_recipients() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.reply(
        Method::Get,
        "/users/@me/channels",
        200,
        json!([
            {
                "id": "1", "type": 1, "last_message_id": "100",
                "recipients": [{ "id": "9", "username": "sam", "global_name": "Sam" }]
            },
            {
                "id": "2", "type": 3, "name": "", "last_message_id": "300",
                "recipients": [
                    { "id": "8", "username": "ann", "global_name": null },
                    { "id": "9", "username": "sam", "global_name": "Sam" }
                ]
            },
            { "id": "3", "type": 3, "name": "Crew", "last_message_id": null, "recipients": [] }
        ]),
    );

    let reply = call(&app, &discord, &get("/dms"));

    assert_eq!(
        reply.body,
        json!([
            { "id": "2", "type": 3, "name": "ann, Sam", "recipients": ["ann", "Sam"], "lastMessageId": "300" },
            { "id": "1", "type": 1, "name": "Sam", "recipients": ["Sam"], "lastMessageId": "100" },
            { "id": "3", "type": 3, "name": "Crew", "recipients": [], "lastMessageId": null }
        ])
    );
}

#[test]
fn members_walks_the_charset_and_expands_saturated_prefixes() {
    let app = fast_app();
    let discord = MockDiscord::new();
    *discord.guilds.lock().unwrap() = vec![GuildEntry {
        id: 5,
        name: "Lab".to_owned(),
    }];

    let mut saturated: Vec<Value> = (1..=99)
        .map(|id| member(id, &format!("u{id}"), false))
        .collect();
    saturated.push(member(500, "robot", true));
    for ch in CHARSET.chars() {
        let query = ch.to_string();
        let body = if ch == 'a' {
            json!(saturated)
        } else {
            json!([member(1, "u1", false)])
        };
        discord.reply(Method::Get, &member_search_path("5", &query), 200, body);
        discord.reply(
            Method::Get,
            &member_search_path("5", &format!("a{ch}")),
            200,
            json!([member(1000, "deep", false)]),
        );
    }

    let reply = call(&app, &discord, &get("/members?guild=5"));

    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["guild"], "5");
    assert_eq!(reply.body["guildName"], "Lab");
    assert_eq!(reply.body["queries"], 2 * CHARSET.len());
    assert_eq!(reply.body["count"], 100);
    let members = reply.body["members"].as_array().unwrap();
    assert_eq!(
        members[0],
        json!({ "id": "1", "username": "u1", "globalName": null, "nick": null })
    );
    assert_eq!(members.last().unwrap()["id"], "1000");
    assert!(members.iter().all(|m| m["id"] != "500"));
    assert_eq!(
        discord.sleep_log(),
        vec![Duration::from_secs(1); 2 * CHARSET.len() - 1]
    );
}

#[test]
fn members_rejects_invalid_guilds_and_concurrent_fetches() {
    let app = fast_app();
    let discord = MockDiscord::new();

    let reply = call(&app, &discord, &get("/members?guild=abc"));
    assert_eq!(reply.status, 500);
    assert_eq!(
        reply.body,
        json!({ "error": "Invalid guild, expected a numeric id" })
    );

    app.members_running
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let reply = call(&app, &discord, &get("/members?guild=5"));
    assert_eq!(
        reply.body,
        json!({ "error": "A member fetch is already running, try again when it finishes" })
    );
    assert!(discord.rest_calls().is_empty());
}

#[test]
fn members_stops_with_the_discord_error_when_a_query_fails() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.fail(
        Method::Get,
        &member_search_path("5", "a"),
        crate::plugins::api::actions::RestError::Api {
            code: 50013,
            message: "Missing Permissions".to_owned(),
            status: 403,
        },
    );

    let reply = call(&app, &discord, &get("/members?guild=5"));

    assert_eq!(
        reply.body,
        json!({ "error": "Discord returned 403: Missing Permissions" })
    );
    assert!(!app
        .members_running
        .load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn members_stop_at_the_query_cap_and_say_so() {
    let app = fast_app();
    let discord = MockDiscord::new();
    let saturated: Vec<Value> = (1..=100)
        .map(|id| member(id, &format!("u{id}"), false))
        .collect();
    for first in CHARSET.chars() {
        discord.reply(
            Method::Get,
            &member_search_path("5", &first.to_string()),
            200,
            json!(saturated),
        );
        for second in CHARSET.chars() {
            discord.reply(
                Method::Get,
                &member_search_path("5", &format!("{first}{second}")),
                200,
                json!(saturated),
            );
        }
    }

    let reply = call(&app, &discord, &get("/members?guild=5"));

    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["queries"], super::reads::MAX_MEMBER_QUERIES);
    assert_eq!(reply.body["truncated"], true);
    assert_eq!(discord.rest_calls().len(), super::reads::MAX_MEMBER_QUERIES);
}
