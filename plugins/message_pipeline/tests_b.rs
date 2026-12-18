//! Unit tests for `message_pipeline` (part B: latency, spam, blocked, jump, link embeds, valid reply/user, click, quick reply, preview, who reacted).

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{NativePlugin, PluginContext};

use super::blocked_and_preview::{
    build_direct_jump_url, NoBlockedMessagesPlugin, NoUnblockToJumpPlugin, PreviewMessagePlugin,
};
use super::helpers::{
    MSG_FLAG_EPHEMERAL, MSG_FLAG_SPAM_COLLAPSE, MSG_FLAG_SUPPRESS_EMBEDS, USER_FLAG_SPAMMER,
};
use super::message_link_embeds::MessageLinkEmbedsPlugin;
use super::quick_reply::QuickReplyPlugin;
use super::spam_click_latency::{
    resolve_message_click_action, ClickEventContext, ILoveSpamPlugin, MessageClickAction,
    MessageClickActionsPlugin,
};
use super::valid_entities::ValidUserPlugin;
use super::who_reacted::WhoReactedPlugin;

#[test]
fn ilove_spam_strips_spam_collapse_and_spammer_flags() {
    let plugin = ILoveSpamPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let mut msg = json!({
        "id": "123456789012345678",
        "flags": MSG_FLAG_SPAM_COLLAPSE | MSG_FLAG_SUPPRESS_EMBEDS,
        "spam": true,
        "author": { "id": "500", "username": "suspect", "public_flags": USER_FLAG_SPAMMER }
    });
    assert!(plugin.on_incoming_message(&mut msg, &ctx));
    // 1 << 10 is SHOULD_SHOW_LINK_NOT_DISCORD_WARNING in Phoenix, not a spam mark: kept.
    assert_eq!(
        msg["flags"].as_u64(),
        Some(MSG_FLAG_SPAM_COLLAPSE | MSG_FLAG_SUPPRESS_EMBEDS)
    );
    assert_eq!(msg["spam"], Value::Bool(false));
    assert_eq!(msg["author"]["public_flags"].as_u64(), Some(0));
}

#[test]
fn no_blocked_messages_and_no_unblock_to_jump_work_as_configured() {
    // NoBlockedMessages no longer blanks messages: Discord's own collapsed row stays until a row hook exists.
    let blocker = NoBlockedMessagesPlugin::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(blocker.spec(), &cfg);
    let mut blocked = json!({ "id": "1", "author": { "id": "666" }, "content": "x", "blocked": true });
    assert!(!blocker.on_incoming_message(&mut blocked, &ctx));
    assert_eq!(blocked["content"], "x");
    assert!(!blocker.spec().capabilities.contains(crate::plugins::api::HookCaps::INCOMING_MESSAGE));

    // NoUnblockToJump uses CLIENT_GATES lazy hook without mutating wire JSON, and validates jump URLs.
    let jump = NoUnblockToJumpPlugin;
    let jump_ctx = PluginContext::new(jump.spec(), &cfg);
    assert_eq!(
        jump.spec().capabilities,
        crate::plugins::api::HookCaps::CLIENT_GATES
    );
    let mut reply = json!({
        "id": "99",
        "message_reference": {
            "guild_id": "100000000000000010",
            "channel_id": "200000000000000020",
            "message_id": "300000000000000030"
        },
        "referenced_message": { "id": "300000000000000030", "blocked": true, "flags": MSG_FLAG_SPAM_COLLAPSE }
    });
    assert!(!jump.on_incoming_message(&mut reply, &jump_ctx));
    assert_eq!(reply["referenced_message"]["flags"].as_u64(), Some(MSG_FLAG_SPAM_COLLAPSE));
    assert_eq!(
        build_direct_jump_url(reply["message_reference"].as_object().unwrap()).as_deref(),
        Some("https://discord.com/channels/100000000000000010/200000000000000020/300000000000000030")
    );
    // Rejects non-snowflake injection in message_reference.
    let bad_ref = json!({ "guild_id": "../evil", "channel_id": "200000000000000020", "message_id": "300000000000000030" });
    assert!(build_direct_jump_url(bad_ref.as_object().unwrap()).is_none());
}

#[test]
fn message_link_embeds_valid_reply_valid_user_and_helpers() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // MessageLinkEmbeds
    let mle = MessageLinkEmbedsPlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "messageLinkEmbeds",
        "automodEmbeds",
        Value::String("always".to_owned()),
    );
    cfg.set_plugin_setting("messageLinkEmbeds", "messageBackgroundColor", Value::Bool(true));
    let mle_ctx = PluginContext::new(mle.spec(), &cfg);

    let mut target = json!({
        "id": "123456789012345678",
        "channel_id": "987654321098765432",
        "guild_id": "111111111111111111",
        "type": 0,
        "author": {
            "id": "420000000000000042",
            "username": "Bob",
            "discriminator": "0",
            "avatar": null
        },
        "content": "Pinned announcement",
        "timestamp": "2026-05-01T12:00:00.000Z",
        "tts": false,
        "mention_everyone": false,
        "pinned": true,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": []
    });
    mle.on_incoming_message(&mut target, &mle_ctx);

    let mut linker = json!({
        "id": "123456789012345679",
        "channel_id": "987654321098765432",
        "guild_id": "111111111111111111",
        "author": { "id": "43", "username": "Carol" },
        "content": "See https://discord.com/channels/111111111111111111/987654321098765432/123456789012345678"
    });
    assert!(mle.on_incoming_message(&mut linker, &mle_ctx));
    // Discord does not draw automod embeds in chat; the old setting value is ignored.
    assert_eq!(linker["embeds"][0]["type"], "rich");
    assert_eq!(linker["embeds"][0]["description"], "Pinned announcement");
    assert_eq!(linker["embeds"][0]["color"], 0x313338);

    // clearMessageCache clears ONCE on setting transition, not on every subsequent message.
    cfg.set_plugin_setting(
        "messageLinkEmbeds",
        "clearMessageCache",
        Value::String("clear-1".to_owned()),
    );
    let mle_ctx_clear = PluginContext::new(mle.spec(), &cfg);
    mle.on_settings_changed(&mle_ctx_clear);
    let mut target_b = json!({
        "id": "123456789012345681",
        "channel_id": "987654321098765432",
        "guild_id": "111111111111111111",
        "author": { "id": "42", "username": "Bob" },
        "content": "Still cached while token unchanged"
    });
    mle.on_incoming_message(&mut target_b, &mle_ctx_clear);
    let mut linker_b = json!({
        "id": "123456789012345682",
        "channel_id": "987654321098765432",
        "guild_id": "111111111111111111",
        "author": { "id": "43", "username": "Carol" },
        "content": "See https://discord.com/channels/111111111111111111/987654321098765432/123456789012345681"
    });
    assert!(mle.on_incoming_message(&mut linker_b, &mle_ctx_clear));
    assert_eq!(
        linker_b["embeds"][0]["description"],
        "Still cached while token unchanged"
    );
    mle.on_disable(&mle_ctx_clear);

    let vu = ValidUserPlugin::new();
    let vu_ctx = PluginContext::new(vu.spec(), &cfg);
    let mut orphan_reply = json!({
        "id": "123456789012345679",
        "channel_id": "987654321098765432",
        "content": "Agree! <@222222222222222222>",
        "mentions": [],
        "message_reference": { "channel_id": "987654321098765432", "message_id": "123456789012345678" }
    });
    let before = orphan_reply.clone();
    assert!(!vu.on_incoming_message(&mut orphan_reply, &vu_ctx));
    assert_eq!(orphan_reply, before);
    assert!(vu.spec().capabilities.is_empty());

    // MessageClickActions
    let mca = MessageClickActionsPlugin;
    let mca_ctx = PluginContext::new(mca.spec(), &cfg);
    assert_eq!(
        resolve_message_click_action(
            ClickEventContext {
                click_count: 1,
                backspace_held: true,
                can_delete: true,
                ..Default::default()
            },
            &mca_ctx
        ),
        MessageClickAction::Delete
    );
    assert_eq!(
        resolve_message_click_action(
            ClickEventContext {
                click_count: 2,
                is_own_message: true,
                can_edit: true,
                ..Default::default()
            },
            &mca_ctx
        ),
        MessageClickAction::Edit
    );

    // QuickReply
    let qr = QuickReplyPlugin::new();
    cfg.set_plugin_setting("quickReply", "shouldMention", Value::String("0".to_owned()));
    let qr_ctx = PluginContext::new(qr.spec(), &cfg);
    let mut inc1 = json!({ "id": "1", "channel_id": "50", "author": { "id": "7" }, "content": "a" });
    let mut inc2 = json!({ "id": "2", "channel_id": "50", "author": { "id": "8" }, "content": "b" });
    qr.on_incoming_message(&mut inc1, &qr_ctx);
    qr.on_incoming_message(&mut inc2, &qr_ctx);
    assert_eq!(qr.navigate("50", None, true, false).as_deref(), Some("2"));
    assert_eq!(qr.navigate("50", Some("2"), true, false).as_deref(), Some("1"));
    // Discord's own replies keep the ping chosen in the reply bar (ping on = no allowed_mentions).
    let off = json!({ "parse": ["users", "roles", "everyone"], "replied_user": false });
    for body in [
        json!({ "content": "yo", "message_reference": { "message_id": "2" } }),
        json!({ "content": "yo", "message_reference": { "message_id": "2" }, "allowed_mentions": off }),
    ] {
        let mut out = body.clone();
        assert!(!qr.on_outgoing_message(&mut out, &qr_ctx));
        assert_eq!(out, body);
    }
    // `/reply` builds its own reply, so Should Mention decides its ping.
    let mut cmd = json!({ "channel_id": "50", "content": "/reply yo" });
    assert!(qr.on_outgoing_message(&mut cmd, &qr_ctx));
    assert_eq!(cmd["content"], "yo");
    assert_eq!(cmd["message_reference"], json!({ "channel_id": "50", "message_id": "2" }));
    assert_eq!(cmd["allowed_mentions"], off);

    // PreviewMessage: stores preview locally without stripping `/preview` or broadcasting drafts.
    let pm = PreviewMessagePlugin::new();
    let pm_ctx = PluginContext::new(pm.spec(), &cfg);
    let mut preview_out = json!({
        "content": "/preview Hello <@123456789012345678> <t:1700000000:R>",
        "flags": 0
    });
    assert!(!pm.on_outgoing_message(&mut preview_out, &pm_ctx));
    assert_eq!(
        preview_out["content"],
        "/preview Hello <@123456789012345678> <t:1700000000:R>"
    );
    assert_eq!(preview_out["flags"].as_u64().unwrap_or(0) & MSG_FLAG_EPHEMERAL, 0);
    assert_eq!(pm.latest_preview().map(|p| p.mention_count), Some(1));
    assert_eq!(pm.latest_preview().map(|p| p.timestamp_count), Some(1));

    // WhoReacted: caches validated reactors in RAM without injecting unread synthetic JSON keys.
    let wr = WhoReactedPlugin::new();
    let wr_ctx = PluginContext::new(wr.spec(), &cfg);
    let mut reacted = json!({
        "id": "555",
        "reactions": [{
            "count": 1,
            "emoji": { "name": "🔥" },
            "users": [{ "id": "123456789012345678", "username": "Dana", "avatar": "abc123" }]
        }]
    });
    assert!(!wr.on_incoming_message(&mut reacted, &wr_ctx));
    assert!(reacted["reactions"][0].get("_phencord_who_reacted").is_none());
    {
        let cache = wr.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let cached = cache.get("555", "🔥").expect("reactors cached");
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].username, "Dana");
        assert!(cached[0].avatar_url.contains("cdn.discordapp.com/avatars/123456789012345678/abc123.webp"));
    }
    assert!(wr.dynamic_css(&wr_ctx).is_none());
    assert!(!wr.spec().capabilities.contains(crate::plugins::api::HookCaps::DYNAMIC_THEME));
    assert_eq!(wr.spec().settings.len(), 4);

    // Verify on_disable clears in-memory caches cleanly on remaining stateful plugins.
    qr.on_disable(&qr_ctx);
    assert!(qr.navigate("50", None, true, false).is_none());
    pm.on_disable(&pm_ctx);
    assert!(pm.latest_preview().is_none());
    wr.on_disable(&wr_ctx);
    assert!(wr.cache.lock().unwrap_or_else(PoisonError::into_inner).reactors.is_empty());

}
