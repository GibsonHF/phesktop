use std::time::Duration;

use serde_json::{json, Value};

use crate::plugins::api::actions::Method;

use super::tests_support::{
    call, dm_channel, fast_app, get, guild_channel, message, post_json, raw_request, MockDiscord,
};

fn send(channel: &str, content: &str) -> Value {
    json!({ "channel": channel, "content": content })
}

#[test]
fn send_validates_content_type_json_and_body_shape() {
    let app = fast_app();
    let discord = MockDiscord::new();

    let reply = call(&app, &discord, &raw_request("POST", "/send", &[], "{}"));
    assert_eq!(
        (reply.status, reply.body),
        (
            415,
            json!({ "error": "Content-Type must be application/json" })
        )
    );

    let reply = call(
        &app,
        &discord,
        &raw_request(
            "POST",
            "/send",
            &[("Content-Type", "application/json; charset=utf-8")],
            "{nope",
        ),
    );
    assert_eq!(
        (reply.status, reply.body),
        (400, json!({ "error": "Body must be valid JSON" }))
    );

    let shape =
        json!({ "error": "Body must be { channel: string, content: string, replyTo?: string }" });
    for body in [
        json!({}),
        json!(null),
        json!({ "channel": 11, "content": "hi" }),
        json!({ "channel": "11", "content": 5 }),
        json!({ "channel": "11", "content": "hi", "replyTo": null }),
        json!({ "channel": "11", "content": "hi", "replyTo": 3 }),
    ] {
        let reply = call(&app, &discord, &post_json("/send", &body));
        assert_eq!((reply.status, reply.body), (400, shape.clone()), "{body}");
    }

    let oversized = "x".repeat(9000);
    let reply = call(&app, &discord, &post_json("/send", &send("11", &oversized)));
    assert_eq!(
        (reply.status, reply.body),
        (413, json!({ "error": "Request body is too large" }))
    );
    assert!(discord.confirms.lock().unwrap().is_empty());
}

#[test]
fn send_rejects_bad_content_and_unknown_channels_before_asking() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));

    let cases = [
        (send("abc", "hi"), "Invalid channel, expected a numeric id"),
        (send("11", "   "), "Message content is empty"),
        (
            send("11", &"a".repeat(2001)),
            "Message is longer than 2000 characters",
        ),
        (
            send("11", &"😀".repeat(1001)),
            "Message is longer than 2000 characters",
        ),
        (
            send("99", "hi"),
            "Unknown channel, the client has not loaded it",
        ),
        (
            json!({ "channel": "11", "content": "hi", "replyTo": "x" }),
            "Invalid replyTo, expected a numeric id",
        ),
    ];
    for (body, message) in cases {
        discord.advance(Duration::from_secs(6));
        let reply = call(&app, &discord, &post_json("/send", &body));
        assert_eq!(
            (reply.status, reply.body),
            (500, json!({ "error": message })),
            "{body}"
        );
    }
    assert!(discord.confirms.lock().unwrap().is_empty());
}

#[test]
fn send_posts_only_after_approval() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.approve(true);
    discord.reply(
        Method::Post,
        "/channels/11/messages",
        200,
        json!({ "id": "700" }),
    );

    let reply = call(
        &app,
        &discord,
        &post_json("/send", &send("11", &"a".repeat(2000))),
    );

    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body,
        json!({ "sent": true, "id": "700", "link": "https://discord.com/channels/100/11/700" })
    );
    let calls = discord.rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].body, Some(json!({ "content": "a".repeat(2000) })));
    let confirm = discord.confirms.lock().unwrap()[0].clone();
    assert!(confirm.contains("Lab #general"));
    assert!(confirm.contains(&"a".repeat(2000)));
}

#[test]
fn send_reports_cancelled_when_the_user_declines() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(dm_channel(30, &[(7, "Sam")]));
    discord.approve(false);

    let reply = call(&app, &discord, &post_json("/send", &send("30", "hi")));

    assert_eq!(reply.body, json!({ "sent": false, "reason": "cancelled" }));
    assert!(discord.rest_calls().is_empty());
    assert!(discord.confirms.lock().unwrap()[0].contains("Direct message with Sam"));
}

#[test]
fn send_reply_looks_up_the_target_and_sends_a_message_reference() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.approve(true);
    discord.reply(
        Method::Get,
        "/channels/11/messages?around=450&limit=1",
        200,
        json!([message("450", "11", "sam", "what do you think of this")]),
    );
    discord.reply(
        Method::Post,
        "/channels/11/messages",
        200,
        json!({ "id": "701" }),
    );

    let body = json!({ "channel": "11", "content": "looks good", "replyTo": "450" });
    let reply = call(&app, &discord, &post_json("/send", &body));

    assert_eq!(reply.body["sent"], true);
    let calls = discord.rest_calls();
    assert_eq!(
        calls[1].body,
        Some(json!({
            "content": "looks good",
            "message_reference": { "channel_id": "11", "message_id": "450", "guild_id": "100" }
        }))
    );
    let confirm = discord.confirms.lock().unwrap()[0].clone();
    assert!(confirm.contains("Replying to sam: what do you think of this"));
}

#[test]
fn send_reply_fails_when_the_target_message_is_missing() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.reply(
        Method::Get,
        "/channels/11/messages?around=450&limit=1",
        200,
        json!([message("451", "11", "sam", "close but no")]),
    );

    let body = json!({ "channel": "11", "content": "hi", "replyTo": "450" });
    let reply = call(&app, &discord, &post_json("/send", &body));

    assert_eq!(
        reply.body,
        json!({ "error": "Could not find the message to reply to" })
    );
    assert!(discord.confirms.lock().unwrap().is_empty());
}

#[test]
fn send_fails_when_discord_does_not_return_a_message_id() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.approve(true);
    discord.reply(Method::Post, "/channels/11/messages", 200, json!({}));

    let reply = call(&app, &discord, &post_json("/send", &send("11", "hi")));

    assert_eq!(
        (reply.status, reply.body),
        (
            500,
            json!({ "error": "Discord did not confirm the message was sent, check the channel" })
        )
    );
}

#[test]
fn send_is_limited_to_one_message_every_five_seconds_without_opening_a_dialog() {
    let app = fast_app();
    let discord = MockDiscord::new();
    discord.add_channel(guild_channel(11, 100, "general"));
    discord.approve(true);
    discord.approve(true);
    discord.reply(
        Method::Post,
        "/channels/11/messages",
        200,
        json!({ "id": "1" }),
    );
    discord.reply(
        Method::Post,
        "/channels/11/messages",
        200,
        json!({ "id": "2" }),
    );

    assert_eq!(
        call(&app, &discord, &post_json("/send", &send("11", "one"))).status,
        200
    );

    discord.advance(Duration::from_secs(4));
    let reply = call(&app, &discord, &post_json("/send", &send("11", "two")));
    assert_eq!(
        (reply.status, reply.body),
        (
            429,
            json!({ "error": "Sending is limited to one message every 5 seconds" })
        )
    );
    assert_eq!(discord.confirms.lock().unwrap().len(), 1);

    discord.advance(Duration::from_secs(1));
    let reply = call(&app, &discord, &post_json("/send", &send("11", "two")));
    assert_eq!(reply.body["id"], "2");
}

#[test]
fn send_refuses_a_second_message_while_one_awaits_approval() {
    let app = fast_app();
    let discord = MockDiscord::new();
    app.send_gate.lock().unwrap().mark_pending_for_tests();

    let reply = call(&app, &discord, &post_json("/send", &send("11", "hi")));

    assert_eq!(
        (reply.status, reply.body),
        (
            409,
            json!({ "error": "Another message is waiting for approval" })
        )
    );
}

#[test]
fn send_only_accepts_post() {
    let app = fast_app();
    let discord = MockDiscord::new();

    let reply = call(&app, &discord, &get("/send"));

    assert_eq!(reply.status, 405);
}
