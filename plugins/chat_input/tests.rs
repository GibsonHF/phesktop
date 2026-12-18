use std::collections::{BTreeMap, HashSet};

use phencord_common::PhencordConfig;
use serde_json::json;

use super::commands::{MAX_CUSTOM_CMD_OUTPUT_BYTES, expand_custom_command};
use super::*;
use crate::plugins::api::{NativePlugin, PluginContext, SettingKind};

fn find_plugin(id: &str) -> Box<dyn NativePlugin> {
    plugins()
        .into_iter()
        .find(|p| p.spec().id == id)
        .unwrap_or_else(|| panic!("missing plugin {id}"))
}

#[test]
fn batch_count_unique_ids_and_metadata() {
    let list = plugins();
    assert_eq!(list.len(), 23);

    let mut seen = HashSet::new();
    for p in &list {
        let spec = p.spec();
        assert!(seen.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(
            !spec.default_enabled,
            "plugin {} must have default_enabled == false",
            spec.id
        );
        assert!(!spec.required, "plugin {} should not be required", spec.id);
        assert_eq!(
            spec.hidden,
            spec.id == "noMiddleClickPaste",
            "unexpected hidden flag on {}",
            spec.id
        );
    }
}

#[test]
fn no_reply_mention_keeps_text_mentions_and_uses_the_lists() {
    let plugin = find_plugin("noReplyMention");
    let all = json!(["users", "roles", "everyone"]);
    // The bodies Discord sends: ping ON has no `allowed_mentions`, ping OFF has this one.
    let off = json!({ "parse": ["users", "roles", "everyone"], "replied_user": false });
    let reply_on = |mid: &str| {
        json!({ "content": "hi <@77>", "message_reference":
            { "channel_id": "1", "guild_id": "9", "message_id": mid } })
    };

    // Incoming messages feed authors and member roles (guild messages carry `member`).
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut from_42 = json!({ "id": "8800000000000000002", "channel_id": "1", "guild_id": "9",
        "author": { "id": "42" }, "member": { "roles": ["500"] },
        "mentions": [{ "id": "77", "member": { "roles": ["600"] } }] });
    let mut from_88 = json!({ "id": "8800000000000000003", "channel_id": "1",
        "author": { "id": "88" } });
    assert!(!plugin.on_incoming_message(&mut from_42, &ctx));
    assert!(!plugin.on_incoming_message(&mut from_88, &ctx));

    let mut normal = json!({ "content": "hi" });
    assert!(!plugin.on_outgoing_message(&mut normal, &ctx));
    assert!(normal.get("allowed_mentions").is_none());

    // Default: the author is not pinged, mentions in the text still are (`parse` kept).
    let mut reply = reply_on("8800000000000000002");
    assert!(plugin.on_outgoing_message(&mut reply, &ctx));
    assert_eq!(reply["allowed_mentions"], off);
    assert_eq!(reply["allowed_mentions"]["parse"], all);
    let mut reply_off = reply_on("8800000000000000002");
    reply_off["allowed_mentions"] = off.clone();
    assert!(!plugin.on_outgoing_message(&mut reply_off, &ctx));
    assert_eq!(reply_off["allowed_mentions"], off);

    // "Only ping the listed": a listed author or author role keeps Discord's ping.
    for (key, list) in [("userList", "42, 1234"), ("roleList", "500")] {
        let mut cfg = PhencordConfig::default();
        cfg.set_plugin_setting("noReplyMention", key, json!(list));
        cfg.set_plugin_setting("noReplyMention", "shouldPingListed", json!("true"));
        let ctx = PluginContext::new(plugin.spec(), &cfg);
        let mut listed = reply_on("8800000000000000002");
        assert!(!plugin.on_outgoing_message(&mut listed, &ctx), "{key}");
        assert!(listed.get("allowed_mentions").is_none(), "{key}");
        let mut other = reply_on("8800000000000000003");
        assert!(plugin.on_outgoing_message(&mut other, &ctx), "{key}");
        assert_eq!(other["allowed_mentions"], off, "{key}");
    }
    // A role of someone mentioned in that message is not the author's role.
    let mut cfg_role = PhencordConfig::default();
    cfg_role.set_plugin_setting("noReplyMention", "roleList", json!("600"));
    let ctx_role = PluginContext::new(plugin.spec(), &cfg_role);
    let mut not_author_role = reply_on("8800000000000000002");
    assert!(plugin.on_outgoing_message(&mut not_author_role, &ctx_role));

    // "Do not ping the listed": the listed author is silenced, everybody else is pinged.
    let mut cfg_exempt = PhencordConfig::default();
    cfg_exempt.set_plugin_setting("noReplyMention", "userList", json!("42"));
    cfg_exempt.set_plugin_setting("noReplyMention", "shouldPingListed", json!("false"));
    let ctx_exempt = PluginContext::new(plugin.spec(), &cfg_exempt);
    let mut to_42 = reply_on("8800000000000000002");
    assert!(plugin.on_outgoing_message(&mut to_42, &ctx_exempt));
    assert_eq!(to_42["allowed_mentions"], off);
    for mid in ["8800000000000000003", "8800000000000000009"] {
        let mut to_other = reply_on(mid);
        assert!(!plugin.on_outgoing_message(&mut to_other, &ctx_exempt), "{mid}");
        assert!(to_other.get("allowed_mentions").is_none(), "{mid}");
    }

    // OFF in the reply bar never pings, not even someone the lists would ping, and the old
    // "Inverse Shift Reply" switch, which only a reply bar hook could honour, is gone.
    let mut off_listed = reply_on("8800000000000000003");
    off_listed["allowed_mentions"] = off.clone();
    assert!(!plugin.on_outgoing_message(&mut off_listed, &ctx_exempt));
    assert_eq!(off_listed["allowed_mentions"], off);
    let mut cfg_inv = PhencordConfig::default();
    cfg_inv.set_plugin_setting("noReplyMention", "inverseShiftReply", json!(true));
    let ctx_inv = PluginContext::new(plugin.spec(), &cfg_inv);
    let mut shift_reply = reply_on("8800000000000000002");
    shift_reply["allowed_mentions"] = off.clone();
    assert!(!plugin.on_outgoing_message(&mut shift_reply, &ctx_inv));
    assert_eq!(shift_reply["allowed_mentions"], off);
    assert!(plugin.spec().settings.iter().all(|s| s.key != "inverseShiftReply"));

    // Turning the plugin off forgets what it saw.
    plugin.on_disable(&ctx_exempt);
    let mut forgotten = reply_on("8800000000000000002");
    assert!(!plugin.on_outgoing_message(&mut forgotten, &ctx_exempt));
}

#[test]
fn friend_invites_never_posts_a_made_up_invite() {
    let plugin = find_plugin("friendInvites");
    assert_eq!(plugin.spec().capabilities.0, 0, "no hooks until invites can really be made");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    for typed in ["/create friend invite", "/create friend invite minecraft", "/revoke friend invites"] {
        let mut msg = json!({ "content": typed });
        assert!(!plugin.on_outgoing_message(&mut msg, &ctx), "{typed}");
        assert_eq!(msg["content"], typed);
    }
}

#[test]
fn anonymise_file_names_all_three_methods_and_toggle() {
    let plugin = find_plugin("anonymiseFileNames");

    // Method "0": Random Characters preserving extension & SPOILER_ prefix.
    let mut cfg0 = PhencordConfig::default();
    cfg0.set_plugin_setting("anonymiseFileNames", "method", json!("0"));
    cfg0.set_plugin_setting("anonymiseFileNames", "randomisedLength", json!(10));
    let ctx0 = PluginContext::new(plugin.spec(), &cfg0);
    let mut msg0 = json!({
        "attachments": [
            { "id": "0", "filename": "secret_screenshot.png" },
            { "id": "1", "filename": "SPOILER_private.jpg" }
        ]
    });
    assert!(plugin.on_outgoing_message(&mut msg0, &ctx0));
    let f0 = msg0["attachments"][0]["filename"].as_str().unwrap_or("");
    assert!(f0.ends_with(".png"), "got {f0}");
    let stem0 = f0.strip_suffix(".png").unwrap_or("");
    assert_eq!(stem0.len(), 10);
    assert!(stem0.bytes().all(|b| b"0123456789bdfhjkmnpqrstvwxz".contains(&b)));

    let f1 = msg0["attachments"][1]["filename"].as_str().unwrap_or("");
    assert!(f1.starts_with("SPOILER_") && f1.ends_with(".jpg"), "got {f1}");
    let stem1 = f1
        .strip_prefix("SPOILER_")
        .and_then(|s| s.strip_suffix(".jpg"))
        .unwrap_or("");
    assert_eq!(stem1.len(), 10);

    // Method "1": Consistent filename.
    let mut cfg1 = PhencordConfig::default();
    cfg1.set_plugin_setting("anonymiseFileNames", "method", json!("1"));
    cfg1.set_plugin_setting("anonymiseFileNames", "consistent", json!("upload"));
    let ctx1 = PluginContext::new(plugin.spec(), &cfg1);
    let mut msg1 = json!({
        "attachments": [
            { "id": "0", "filename": "my_document.pdf" },
            { "id": "1", "filename": "README" },
            { "id": "2", "filename": "backup.tar.gz" }
        ]
    });
    assert!(plugin.on_outgoing_message(&mut msg1, &ctx1));
    assert_eq!(msg1["attachments"][0]["filename"], json!("upload.pdf"));
    assert_eq!(msg1["attachments"][1]["filename"], json!("upload"));
    assert_eq!(msg1["attachments"][2]["filename"], json!("upload.tar.gz"));

    // Method "2": Timestamp.
    let mut cfg2 = PhencordConfig::default();
    cfg2.set_plugin_setting("anonymiseFileNames", "method", json!("2"));
    let ctx2 = PluginContext::new(plugin.spec(), &cfg2);
    let mut msg2 = json!({
        "attachments": [
            { "id": "0", "filename": "photo.webp" }
        ]
    });
    assert!(plugin.on_outgoing_message(&mut msg2, &ctx2));
    let f2 = msg2["attachments"][0]["filename"].as_str().unwrap_or("");
    assert!(f2.ends_with(".webp"), "got {f2}");
    let ts_stem = f2.strip_suffix(".webp").unwrap_or("");
    assert!(!ts_stem.is_empty() && ts_stem.bytes().all(|b| b.is_ascii_digit()));

    // Disabled via `anonymiseByDefault = false`.
    let mut cfg_off = PhencordConfig::default();
    cfg_off.set_plugin_setting("anonymiseFileNames", "anonymiseByDefault", json!(false));
    let ctx_off = PluginContext::new(plugin.spec(), &cfg_off);
    let mut msg_off = json!({
        "attachments": [{ "id": "0", "filename": "keep_me.txt" }]
    });
    assert!(!plugin.on_outgoing_message(&mut msg_off, &ctx_off));
    assert_eq!(msg_off["attachments"][0]["filename"], json!("keep_me.txt"));
}

#[test]
fn custom_commands_json_and_lines_expansion() {
    let plugin = find_plugin("customCommands");

    // JSON map format (both plain string and Vencord {name, message} object).
    let mut cfg_json = PhencordConfig::default();
    cfg_json.set_plugin_setting(
        "customCommands",
        "tagsList",
        json!("{\"hello\":\"Hello {args}!\",\"docs\":{\"name\":\"docs\",\"message\":\"https://phencord.dev\"}}"),
    );
    let ctx_json = PluginContext::new(plugin.spec(), &cfg_json);

    let mut msg1 = json!({ "content": "/hello Phencord" });
    assert!(plugin.on_outgoing_message(&mut msg1, &ctx_json));
    assert_eq!(msg1["content"], json!("Hello Phencord!"));

    let mut msg2 = json!({ "content": "!docs" });
    assert!(plugin.on_outgoing_message(&mut msg2, &ctx_json));
    assert_eq!(msg2["content"], json!("https://phencord.dev"));

    // `name=response` lines format.
    let mut cfg_lines = PhencordConfig::default();
    cfg_lines.set_plugin_setting(
        "customCommands",
        "tagsList",
        json!("gg=Good game everyone!\nrepo=https://github.com/example/repo?a=1"),
    );
    let ctx_lines = PluginContext::new(plugin.spec(), &cfg_lines);

    let mut msg3 = json!({ "content": "/gg" });
    assert!(plugin.on_outgoing_message(&mut msg3, &ctx_lines));
    assert_eq!(msg3["content"], json!("Good game everyone!"));

    let mut msg4 = json!({ "content": "/repo" });
    assert!(plugin.on_outgoing_message(&mut msg4, &ctx_lines));
    assert_eq!(msg4["content"], json!("https://github.com/example/repo?a=1"));

    // Unrelated text stays untouched.
    let mut plain = json!({ "content": "regular chat message" });
    assert!(!plugin.on_outgoing_message(&mut plain, &ctx_lines));
}

#[test]
fn no_masked_url_paste_uses_paste_hook_and_preserves_messages() {
    let plugin = find_plugin("noMaskedUrlPaste");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Send/edit payloads pass through untouched (paste masking is suppressed natively at paste time).
    let mut msg = json!({
        "content": "See [https://example.com/a](https://example.com/a) and [my docs](https://example.com)"
    });
    assert!(!plugin.on_outgoing_message(&mut msg, &ctx));
    let mut edited = "Link: [www.rust-lang.org](https://www.rust-lang.org)".to_owned();
    assert!(!plugin.on_edit_message(&mut edited, &ctx));
}

#[test]
fn character_counter_diagnostics_tiers_and_color_effects() {
    let over_text = "a".repeat(2050);
    let diag = evaluate_char_count(&over_text, true);
    assert_eq!(diag.count, 2050);
    assert_eq!(diag.remaining, -50);
    assert_eq!(diag.tier, "over_limit");
    assert_eq!(diag.color_hex, "#f04747");
    assert_eq!(evaluate_char_count(&"w".repeat(1600), true).color_hex, "#faa61a");
    assert_eq!(evaluate_char_count(&"b".repeat(1900), false).color_hex, "#949ba4");
}

#[test]
fn emoji_markdown_no_server_emojis_and_helpers() {
    // copyEmojiMarkdown
    assert_eq!(
        format_emoji_markdown("blobcatcozy", Some("1026533070955872337"), false, None, true),
        "<:blobcatcozy:1026533070955872337>"
    );
    assert_eq!(
        format_emoji_markdown("party", Some("1026533070955872337"), true, None, true),
        "<a:party:1026533070955872337>"
    );
    assert_eq!(
        format_emoji_markdown("alien", None, false, Some("👽"), true),
        "👽"
    );
    assert_eq!(
        format_emoji_markdown("alien", None, false, Some("👽"), false),
        ":alien:"
    );

    let emoji_plugin = find_plugin("copyEmojiMarkdown");
    let mut cfg_uni_off = PhencordConfig::default();
    cfg_uni_off.set_plugin_setting("copyEmojiMarkdown", "copyUnicode", json!(false));
    let ctx_uni_off = PluginContext::new(emoji_plugin.spec(), &cfg_uni_off);
    let mut m = json!({ "content": "/copyemoji 👽" });
    assert!(emoji_plugin.on_outgoing_message(&mut m, &ctx_uni_off));
    assert_eq!(m["content"], json!(":alien:"));

    // noServerEmojis
    assert!(!should_show_autocomplete_emoji(true, true, "onlyUnicode"));
    assert!(should_show_autocomplete_emoji(true, true, "currentServer"));
    assert!(!should_show_autocomplete_emoji(true, false, "currentServer"));
    assert!(should_show_autocomplete_emoji(true, false, "all"));

    let nse = find_plugin("noServerEmojis");
    let mut cfg_all = PhencordConfig::default();
    cfg_all.set_plugin_setting("noServerEmojis", "shownEmojis", json!("all"));
    assert!(nse
        .dynamic_css(&PluginContext::new(nse.spec(), &cfg_all))
        .is_none());

    // stickerPaste
    let sp = find_plugin("stickerPaste");
    let cfg_sp = PhencordConfig::default();
    let mut smsg = json!({ "content": "hi sticker:749054660769218631" });
    assert!(sp.on_outgoing_message(&mut smsg, &PluginContext::new(sp.spec(), &cfg_sp)));
    assert_eq!(smsg["content"], json!("hi"));
    assert_eq!(smsg["sticker_ids"], json!(["749054660769218631"]));
}

#[test]
fn custom_commands_accept_what_people_type_into_the_fields() {
    let plugin = find_plugin("customCommands");
    let tags_default = plugin.spec().settings.iter().find(|d| d.key == "tagsList").unwrap();
    assert!(matches!(tags_default.kind, SettingKind::String { default: "", .. }));
    let send = |tags: &str, quick: &str, text: &str| {
        let mut cfg = PhencordConfig::default();
        cfg.set_plugin_setting("customCommands", "tagsList", json!(tags));
        cfg.set_plugin_setting("customCommands", "tagComponent", json!(quick));
        let mut msg = json!({ "content": text });
        plugin.on_outgoing_message(&mut msg, &PluginContext::new(plugin.spec(), &cfg));
        msg["content"].as_str().unwrap().to_owned()
    };
    // Typed after the old `{}` default, Cyrillic names in any case.
    assert_eq!(send("{}привет=Здравствуйте", "", "/привет"), "Здравствуйте");
    assert_eq!(send("{} Привет=Здравствуйте", "", "/ПРИВЕТ"), "Здравствуйте");
    // `name: answer` as well as `name=answer`; the first separator wins.
    assert_eq!(send("", "hi: Hello there", "/hi"), "Hello there");
    assert_eq!(send("time: 12:30 sharp", "", "/time"), "12:30 sharp");
    assert_eq!(send("eq=a=b: c", "", "/eq"), "a=b: c");
    // A missing argument leaves nothing behind.
    assert_eq!(send("duel={0} vs {1}", "", "/duel Bob"), "Bob vs ");
    assert_eq!(send("", "", "/unknown"), "/unknown");
}

#[test]
fn custom_commands_single_pass_prevents_exponential_expansion_and_caps_output() {
    let mut defs = BTreeMap::new();
    // Template references `{0}`, `{args}`, and `{1}`; passing `{args} {1}` as input
    // must never re-expand substituted placeholders (kills O(2^k) expansion bombs).
    defs.insert("bomb".to_owned(), "{0} | {args} | {1}".to_owned());
    let single_pass = expand_custom_command("/bomb {args} {1}", &defs)
        .expect("single-pass expansion should succeed");
    assert_eq!(single_pass, "{args} | {args} {1} | {1}");

    // Large expansion is hard-capped at MAX_CUSTOM_CMD_OUTPUT_BYTES (4096 bytes) on UTF-8 boundary.
    let repeated_template = "{args} ".repeat(100);
    defs.insert("huge".to_owned(), repeated_template);
    let arg = "🦀".repeat(200);
    let capped = expand_custom_command(&format!("/huge {arg}"), &defs)
        .expect("capped expansion should succeed");
    assert!(capped.len() <= MAX_CUSTOM_CMD_OUTPUT_BYTES);
    assert!(!capped.is_empty());
}
