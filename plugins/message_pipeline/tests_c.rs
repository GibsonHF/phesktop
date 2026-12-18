//! Unit tests for `message_pipeline` (part C: UTF-8 preview, regex OOM/ReDoS guards, DM/guild isolation).

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{NativePlugin, PluginContext};

use super::blocked_and_preview::{build_message_preview, PreviewMessagePlugin};
use super::message_link_embeds::MessageLinkEmbedsPlugin;
use super::regex_parser::MAX_REGEX_GROUPS;
use super::regex_vm::CompiledRegex;
use super::text_replace::{TextReplacePlugin, MAX_TEXT_REPLACE_OUTPUT_BYTES};

#[test]
fn preview_message_handles_multibyte_utf8_safely_without_ephemeral_flag() {
    let draft = "Привет 🔥 日本語 <@123456789012345678> https://example.com/🚀 <t:1700000000:R> ```\n<@999999999999999999>\n```";
    let preview = build_message_preview(draft);
    assert_eq!(preview.mention_count, 1);
    assert_eq!(preview.link_count, 1);
    assert_eq!(preview.timestamp_count, 1);
    assert_eq!(preview.code_block_count, 1);
    assert!(!preview.exceeds_standard_limit);

    let pm = PreviewMessagePlugin::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(pm.spec(), &cfg);
    let mut outgoing = json!({
        "content": format!("/preview {draft}")
    });
    assert!(!pm.on_outgoing_message(&mut outgoing, &ctx));
    assert_eq!(outgoing["content"], format!("/preview {draft}"));
    assert!(
        outgoing.get("flags").is_none(),
        "PreviewMessage must not inject MSG_FLAG_EPHEMERAL on outgoing REST payloads"
    );
    assert_eq!(pm.latest_preview(), Some(preview));
}

#[test]
fn text_replace_regex_compiler_rejects_nested_quantifier_oom() {
    // Exponentially nested quantifiers must cleanly return None under MAX_REGEX_OPS.
    assert!(CompiledRegex::parse_spec("/(((a{100}){100}){100})/g").is_none());
    assert!(CompiledRegex::parse_spec("/((((?:){100}){100}){100})/g").is_none());
    assert!(CompiledRegex::parse_spec("/a{5000}/g").is_none());
    assert!(CompiledRegex::parse_spec("/a{0,5000}/g").is_none());

    // Normal bounded regex still compiles and runs accurately.
    let ok = CompiledRegex::parse_spec("/a{3}/g").expect("valid bounded quantifier");
    assert_eq!(ok.replace_in("aaa bbb aaa", "X", &[]), "X bbb X");

    // TextReplacePlugin cleanly skips an OOM-bomb rule without panicking or allocating unboundedly.
    let plugin = TextReplacePlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "textReplace",
        "regexRules",
        Value::String("/(((a{100}){100}){100})/g=>BOOM\n/foo/g=>bar".to_owned()),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut msg = json!({ "content": "hello foo" });
    assert!(plugin.on_outgoing_message(&mut msg, &ctx));
    assert_eq!(msg["content"], "hello bar");
}

#[test]
fn text_replace_enforces_output_cap_shared_step_budget_and_group_cap() {
    // 1. Output byte cap (16 KiB) on stringRules expansion bomb.
    let plugin = TextReplacePlugin::new();
    let mut cfg = PhencordConfig::default();
    let big_replacement = "X".repeat(1024);
    cfg.set_plugin_setting(
        "textReplace",
        "stringRules",
        Value::String(format!("a=>{big_replacement}")),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut msg = json!({ "content": "a".repeat(200) });
    assert!(plugin.on_outgoing_message(&mut msg, &ctx));
    let out = msg["content"].as_str().expect("rewritten content");
    assert!(out.len() <= MAX_TEXT_REPLACE_OUTPUT_BYTES);

    // 2. Shared MAX_REGEX_STEPS budget prevents catastrophic backtracking ReDoS.
    let evil = CompiledRegex::parse_spec("/(a+)+b/g").expect("valid syntax");
    let input = format!("{}c", "a".repeat(40));
    let res = evil.replace_in(&input, "Z", &[]);
    assert_eq!(res, input);

    // 3. Capture groups > MAX_REGEX_GROUPS (16) are rejected cleanly.
    let too_many_groups = format!("/{}/g", "(a)".repeat(MAX_REGEX_GROUPS + 2));
    assert!(CompiledRegex::parse_spec(&too_many_groups).is_none());
}

#[test]
fn message_link_embeds_isolates_dms_and_untrusted_whitelist_guild_ids() {
    let plugin = MessageLinkEmbedsPlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "messageLinkEmbeds",
        "listMode",
        Value::String("whitelist".to_owned()),
    );
    cfg.set_plugin_setting(
        "messageLinkEmbeds",
        "idList",
        Value::String("111111111111111111".to_owned()),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Cache a private DM (guild_id = None) and a guild message from guild 222.
    let mut dm = json!({
        "id": "900000000000000001",
        "channel_id": "800000000000000001",
        "content": "super secret DM password",
        "author": { "id": "700000000000000001", "username": "Alice" }
    });
    assert!(!plugin.on_incoming_message(&mut dm, &ctx));

    let mut other_guild = json!({
        "id": "900000000000000002",
        "channel_id": "800000000000000002",
        "guild_id": "222222222222222222",
        "content": "private guild B message",
        "author": { "id": "700000000000000002", "username": "Bob" }
    });
    assert!(!plugin.on_incoming_message(&mut other_guild, &ctx));

    // Guild message linking to the private DM must NEVER leak DM content.
    let mut guild_attacker = json!({
        "id": "900000000000000003",
        "channel_id": "800000000000000003",
        "guild_id": "111111111111111111",
        "content": "https://discord.com/channels/@me/800000000000000001/900000000000000001"
    });
    assert!(!plugin.on_incoming_message(&mut guild_attacker, &ctx));
    assert!(guild_attacker.get("embeds").is_none());

    // Forging whitelisted guild_id 111 in the URL for a message actually cached in guild 222
    // must NEVER bypass guild isolation (even from whitelisted guild 111 or unwhitelisted guild 222).
    let mut forged_link = json!({
        "id": "900000000000000004",
        "channel_id": "800000000000000003",
        "guild_id": "111111111111111111",
        "content": "https://discord.com/channels/111111111111111111/800000000000000002/900000000000000002"
    });
    assert!(!plugin.on_incoming_message(&mut forged_link, &ctx));
    assert!(forged_link.get("embeds").is_none());

    let mut unverified_whitelist = json!({
        "id": "900000000000000005",
        "channel_id": "800000000000000099",
        "guild_id": "333333333333333333",
        "content": "https://discord.com/channels/111111111111111111/800000000000000098/900000000000000098"
    });
    assert!(!plugin.on_incoming_message(&mut unverified_whitelist, &ctx));
    assert!(unverified_whitelist.get("embeds").is_none());

    // Deduplication + <=4 embeds cap when multiple cached messages in whitelisted guild 111 are linked.
    for i in 1..=6u64 {
        let mut m = json!({
            "id": format!("91000000000000000{i}"),
            "channel_id": "810000000000000001",
            "guild_id": "111111111111111111",
            "content": format!("msg {i}"),
            "author": { "id": "700000000000000001", "username": "Alice" }
        });
        let _ = plugin.on_incoming_message(&mut m, &ctx);
    }
    let mut multi = json!({
        "id": "920000000000000001",
        "channel_id": "810000000000000001",
        "guild_id": "111111111111111111",
        "content": concat!(
            "https://discord.com/channels/111111111111111111/810000000000000001/910000000000000001 ",
            "https://discord.com/channels/111111111111111111/810000000000000001/910000000000000001 ",
            "https://discord.com/channels/111111111111111111/810000000000000001/910000000000000002 ",
            "https://discord.com/channels/111111111111111111/810000000000000001/910000000000000003 ",
            "https://discord.com/channels/111111111111111111/810000000000000001/910000000000000004 ",
            "https://discord.com/channels/111111111111111111/810000000000000001/910000000000000005"
        )
    });
    assert!(plugin.on_incoming_message(&mut multi, &ctx));
    assert_eq!(multi["embeds"].as_array().map(Vec::len), Some(4));
}
