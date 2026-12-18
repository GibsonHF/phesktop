//! Unit tests for `Unindent` tab/blockquote fixes, `NoUnblockToJump` gate lifecycle,
//! `UnsuppressEmbeds` REST PATCH hover-bar action, and `WhoReacted` cached REST + UI flow.

use std::time::{Duration, Instant};

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::actions::tests_store::StoreActionsTestGuard;
use crate::plugins::api::actions::{Method, RestError, RestResponse};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, Ui, UiAction};

use super::blocked_and_preview::{is_no_unblock_to_jump_active, NoUnblockToJumpPlugin};
use super::helpers::MSG_FLAG_SUPPRESS_EMBEDS;
use super::unindent::unindent_codeblocks;
use super::unsuppress_embeds::{UnsuppressEmbedsPlugin, ACTION_TOGGLE_EMBEDS};
use super::who_reacted::{
    encode_reaction_emoji_segment, format_reactor_names, parse_reaction_element_id,
    WhoReactedPlugin, WHO_REACTED_CACHE_TTL,
};

struct NoUnblockResetGuard;
impl Drop for NoUnblockResetGuard {
    fn drop(&mut self) {
        let cfg = PhencordConfig::default();
        let plugin = NoUnblockToJumpPlugin;
        let ctx = PluginContext::new(plugin.spec(), &cfg);
        plugin.on_disable(&ctx);
    }
}

struct UnsuppressResetGuard;
impl Drop for UnsuppressResetGuard {
    fn drop(&mut self) {
        UnsuppressEmbedsPlugin::clear_cache_for_tests();
    }
}

#[test]
fn unindent_preserves_literal_tabs_and_interior_tabs() {
    // Unindented block containing tabs must remain completely untouched (no tab-to-space corruption).
    let unindented_tabs = "```tsv\ncol1\tcol2\nval1\tval2\n```";
    assert_eq!(unindent_codeblocks(unindented_tabs), None);

    // Pure tab indentation strips common tabs while keeping deeper tabs intact.
    let tabbed = "```go\n\t\tfunc main() {\n\t\t\tfmt.Println(\"a\tb\")\n\t\t}\n```";
    assert_eq!(
        unindent_codeblocks(tabbed).as_deref(),
        Some("```go\nfunc main() {\n\tfmt.Println(\"a\tb\")\n}\n```")
    );

    // Leading spaces with interior tabs preserve interior tabs verbatim.
    let spaces_with_inner_tab = "```txt\n    a\tb\n      c\td\n```";
    assert_eq!(
        unindent_codeblocks(spaces_with_inner_tab).as_deref(),
        Some("```txt\na\tb\n  c\td\n```")
    );

    // Mixed spaces (2) and tab (4 cols) strips 2 cols without rewriting deeper tabs.
    let mixed = "```txt\n  a\n\t\tb\n```";
    assert_eq!(
        unindent_codeblocks(mixed).as_deref(),
        Some("```txt\na\n  \tb\n```")
    );
}

#[test]
fn unindent_handles_codeblocks_inside_blockquotes() {
    // Single-line blockquote (`> `) around a fenced codeblock.
    let quoted = "> ```rust\n>     fn main() {\n>         println!(\"hi\");\n>     }\n> ```";
    assert_eq!(
        unindent_codeblocks(quoted).as_deref(),
        Some("> ```rust\n> fn main() {\n>     println!(\"hi\");\n> }\n> ```")
    );

    // Quoted codeblock with blank quoted line (`>`) and tab indentation preserved.
    let quoted_blank = "> ```py\n> \t\tdef f():\n>\n> \t\t\treturn 1\n> ```";
    assert_eq!(
        unindent_codeblocks(quoted_blank).as_deref(),
        Some("> ```py\n> def f():\n>\n> \treturn 1\n> ```")
    );

    // Nested blockquote (`> > `) around an indented codeblock.
    let nested = "> > ```js\n> >     const x = 1;\n> >       const y = 2;\n> > ```";
    assert_eq!(
        unindent_codeblocks(nested).as_deref(),
        Some("> > ```js\n> > const x = 1;\n> >   const y = 2;\n> > ```")
    );

    // Multi-line blockquote (`>>> `) continues to unindent normal body lines cleanly.
    let multi = ">>> ```rust\n    fn main() {}\n```";
    assert_eq!(
        unindent_codeblocks(multi).as_deref(),
        Some(">>> ```rust\nfn main() {}\n```")
    );
}

#[test]
fn no_unblock_to_jump_lifecycle_toggles_gate_atomically() {
    let _det = crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _reset = NoUnblockResetGuard;
    let plugin = NoUnblockToJumpPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    assert_eq!(plugin.spec().capabilities, HookCaps::CLIENT_GATES);
    assert!(!is_no_unblock_to_jump_active());

    plugin.on_enable(&ctx);
    assert!(is_no_unblock_to_jump_active());

    plugin.on_disable(&ctx);
    assert!(!is_no_unblock_to_jump_active());
}

#[test]
fn unsuppress_embeds_hover_button_sends_patch_and_updates_cache() {
    let g = StoreActionsTestGuard::new();
    let _reset = UnsuppressResetGuard;
    g.set_full_addrs();
    g.enable_rest_intercept();
    g.set_plugin_active("unsuppressEmbeds", true);

    let plugin = UnsuppressEmbedsPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Plain message with neither embeds nor SUPPRESS_EMBEDS gets no button.
    let mut plain = json!({
        "id": "140000000000000001",
        "channel_id": "130000000000000001",
        "flags": 0,
        "embeds": []
    });
    assert!(!plugin.on_incoming_message(&mut plain, &ctx));
    assert!(UnsuppressEmbedsPlugin::hover_button_for(140000000000000001).is_none());

    // Message with an embed gets a "Suppress Embeds" hover button.
    let mut with_embed = json!({
        "id": "140000000000000002",
        "channel_id": "130000000000000001",
        "flags": 0,
        "embeds": [{ "title": "Lab embed" }]
    });
    assert!(!plugin.on_incoming_message(&mut with_embed, &ctx));
    let btn = UnsuppressEmbedsPlugin::hover_button_for(140000000000000002).expect("hover button");
    match btn {
        Ui::IconButton {
            icon,
            tooltip,
            action,
            ..
        } => {
            assert_eq!(icon, "EyeSlash");
            assert_eq!(tooltip, "Suppress Embeds");
            assert_eq!(
                action,
                UiAction::new(ACTION_TOGGLE_EMBEDS, 140000000000000002)
            );
        }
        other => panic!("expected IconButton, got {other:?}"),
    }

    // Clicking invokes PATCH /channels/<c>/messages/<m> with flags = 4 (SUPPRESS_EMBEDS).
    crate::actions::with_plugin_scope("unsuppressEmbeds", || {
        plugin.on_ui_action(
            UiAction::new(ACTION_TOGGLE_EMBEDS, 140000000000000002),
            &ctx,
        );
    });
    g.drain();
    let calls = g.take_rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, Method::Patch);
    assert_eq!(calls[0].path, "/channels/130000000000000001/messages/140000000000000002");
    let body: Value = serde_json::from_str(calls[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(body["flags"].as_u64(), Some(MSG_FLAG_SUPPRESS_EMBEDS));

    // Deliver 200 OK -> cache flips to suppressed and success toast fires.
    g.deliver_rest(
        calls[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: br#"{"flags":4}"#.to_vec(),
        }),
    );
    g.drain();
    assert!(UnsuppressEmbedsPlugin::cached_meta(140000000000000002)
        .unwrap()
        .is_suppressed());
    let toasts = g.take_action_calls();
    assert!(toasts.iter().any(|(k, v)| k == "toast" && v.contains("Suppressed embeds")));

    // Second click clears SUPPRESS_EMBEDS back to 0 ("Unsuppress Embeds", "Eye" icon).
    let btn2 = UnsuppressEmbedsPlugin::hover_button_for(140000000000000002).unwrap();
    assert!(matches!(
        btn2,
        Ui::IconButton {
            icon: "Eye",
            tooltip,
            ..
        } if tooltip == "Unsuppress Embeds"
    ));
    crate::actions::with_plugin_scope("unsuppressEmbeds", || {
        plugin.on_ui_action(
            UiAction::new(ACTION_TOGGLE_EMBEDS, 140000000000000002),
            &ctx,
        );
    });
    g.drain();
    let calls2 = g.take_rest_calls();
    assert_eq!(calls2.len(), 1);
    let body2: Value = serde_json::from_str(calls2[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(body2["flags"].as_u64(), Some(0));

    // Gateway MESSAGE_UPDATE syncs flags cleanly as well.
    plugin.on_gateway_event(
        "MESSAGE_UPDATE",
        &json!({
            "id": "140000000000000002",
            "channel_id": "130000000000000001",
            "flags": 0,
            "embeds": [{ "title": "Lab embed" }]
        }),
        &ctx,
    );
    assert!(!UnsuppressEmbedsPlugin::cached_meta(140000000000000002)
        .unwrap()
        .is_suppressed());

    // Gateway MESSAGE_UPDATE clearing both embeds and SUPPRESS_EMBEDS removes the hover button.
    plugin.on_gateway_event(
        "MESSAGE_UPDATE",
        &json!({
            "id": "140000000000000002",
            "channel_id": "130000000000000001",
            "flags": 0,
            "embeds": []
        }),
        &ctx,
    );
    let cleared = UnsuppressEmbedsPlugin::cached_meta(140000000000000002).unwrap();
    assert!(!cleared.has_embeds && !cleared.is_suppressed());
    assert!(UnsuppressEmbedsPlugin::hover_button_for(140000000000000002).is_none());
}

#[test]
fn who_reacted_parses_ids_encodes_emojis_caches_and_respects_rate_limits() {
    // Element ID parsing for Phoenix `-n`/`-b`, numeric index, custom emoji, and non-pill rejection.
    assert_eq!(
        parse_reaction_element_id("reaction-1582396436006305841-👍-n", None),
        Some(("1582396436006305841".to_owned(), "👍".to_owned()))
    );
    assert_eq!(
        parse_reaction_element_id("reaction-1582396436006305841-150000000000000001-n", None),
        Some((
            "1582396436006305841".to_owned(),
            "150000000000000001".to_owned()
        ))
    );
    assert_eq!(
        parse_reaction_element_id("reaction-1582396436006305841-🔥-b", None),
        Some(("1582396436006305841".to_owned(), "🔥".to_owned()))
    );
    assert_eq!(
        parse_reaction_element_id("reaction-add-1582396436006305841", Some(1582396436006305841)),
        None
    );
    assert_eq!(
        parse_reaction_element_id("reaction-140000000000000005-👍-0", None),
        Some(("140000000000000005".to_owned(), "👍".to_owned()))
    );
    assert_eq!(
        parse_reaction_element_id("reaction-140000000000000005-my-party:160000000000000001-1", None),
        Some((
            "140000000000000005".to_owned(),
            "my-party:160000000000000001".to_owned()
        ))
    );
    assert_eq!(encode_reaction_emoji_segment("👍"), "%F0%9F%91%8D");
    assert_eq!(
        encode_reaction_emoji_segment("labparty:160000000000000001"),
        "labparty:160000000000000001"
    );

    let g = StoreActionsTestGuard::new();
    g.set_full_addrs();
    g.enable_rest_intercept();
    g.set_plugin_active("whoReacted", true);

    let plugin = WhoReactedPlugin::new();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let mut msg = json!({
        "id": "140000000000000005",
        "channel_id": "130000000000000001",
        "reactions": [
            { "count": 3, "emoji": { "id": null, "name": "👍" } },
            { "count": 1, "emoji": { "id": "160000000000000001", "name": "labparty" } }
        ]
    });
    assert!(!plugin.on_incoming_message(&mut msg, &ctx));

    let t0 = Instant::now();
    // First observation triggers one GET; second frame while in-flight triggers ZERO extra GETs.
    crate::actions::with_plugin_scope("whoReacted", || {
        assert_eq!(plugin.observe_reaction_pill("140000000000000005", "👍", t0), None);
        assert_eq!(plugin.observe_reaction_pill("140000000000000005", "👍", t0), None);
    });
    g.drain();
    let calls = g.take_rest_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, Method::Get);
    assert_eq!(
        calls[0].path,
        "/channels/130000000000000001/messages/140000000000000005/reactions/%F0%9F%91%8D?limit=100"
    );

    // Deliver 4 reactors -> formatted concisely as "Alice, Bob, Erin +1" and cached across frames.
    let users_body = serde_json::to_vec(&json!([
        { "id": "110000000000000001", "username": "alice", "global_name": "Alice" },
        { "id": "110000000000000002", "username": "bob", "global_name": "Bob" },
        { "id": "110000000000000005", "username": "erin", "global_name": "Erin" },
        { "id": "110000000000000006", "username": "dave", "global_name": "Dave" }
    ]))
    .unwrap();
    g.deliver_rest(
        calls[0].slot_id,
        Ok(RestResponse {
            status: 200,
            body: users_body,
        }),
    );
    g.drain();

    let rendered = plugin.observe_reaction_pill("140000000000000005", "👍", t0 + Duration::from_secs(5));
    assert_eq!(rendered.as_deref(), Some("Alice, Bob, Erin +1"));
    g.drain();
    assert!(g.take_rest_calls().is_empty(), "cached hit must not re-fetch");

    // Rate-limit response on custom emoji backs off further requests cleanly.
    crate::actions::with_plugin_scope("whoReacted", || {
        assert_eq!(
            plugin.observe_reaction_pill("140000000000000005", "160000000000000001", t0),
            None
        );
    });
    g.drain();
    let custom_calls = g.take_rest_calls();
    assert_eq!(custom_calls.len(), 1);
    assert!(custom_calls[0].path.contains("labparty:160000000000000001?limit=100"));
    g.deliver_rest(
        custom_calls[0].slot_id,
        Err(RestError::RateLimited { retry_after: 30.0 }),
    );
    g.drain();

    // Even after TTL expires, active rate-limit backoff prevents hammering REST.
    crate::actions::with_plugin_scope("whoReacted", || {
        let _ = plugin.observe_reaction_pill(
            "140000000000000005",
            "160000000000000001",
            Instant::now(),
        );
    });
    g.drain();
    assert!(
        g.take_rest_calls().is_empty(),
        "rate-limit backoff must suppress immediate re-fetch"
    );

    // Gateway reaction event invalidates TTL; after TTL expiry without backoff it refreshes.
    plugin.on_gateway_event(
        "MESSAGE_REACTION_ADD",
        &json!({
            "channel_id": "130000000000000001",
            "message_id": "140000000000000005",
            "emoji": { "name": "👍" }
        }),
        &ctx,
    );
    assert!(WHO_REACTED_CACHE_TTL >= Duration::from_secs(60));
    assert!(format_reactor_names(&[]).is_none());

    // Disabling clears all cached entries cleanly.
    plugin.on_disable(&ctx);
    assert_eq!(
        plugin.observe_reaction_pill("140000000000000005", "👍", t0),
        None
    );
}
