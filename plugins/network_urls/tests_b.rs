//! Unit tests for `network_urls` (part B: auxiliary plugins, Decor/USRBG caches, URL & host safety).

use std::sync::PoisonError;

use phencord_common::PhencordConfig;

use crate::plugins::api::{NativePlugin, PluginContext};

use super::decor::DecorPlugin;
use super::helpers::{parse_http_url, BoundedUserMap, USER_ASSET_CACHE_CAPACITY};
use super::host_matchers::{is_amazon_host, is_google_host};
use super::plugins;
use super::tests_a::find_plugin;
use super::usrbg::UsrbgPlugin;

#[test]
fn auxiliary_plugins_cover_shiki_and_links() {
    let list = plugins();
    let cfg = PhencordConfig::default();

    // ShikiCodeblocks normalizes shorthand language aliases and outputs CSS
    let shiki = find_plugin(&list, "shikiCodeblocks.desktop");
    let s_ctx = PluginContext::new(shiki.spec(), &cfg);
    let mut code_msg = serde_json::json!({ "content": "```rs\nfn main() {}\n```" });
    assert!(shiki.on_incoming_message(&mut code_msg, &s_ctx));
    assert_eq!(
        code_msg["content"].as_str().unwrap(),
        "```rust\nfn main() {}\n```"
    );
    assert!(shiki.dynamic_css(&s_ctx).unwrap().contains("--shiki-bg:"));

    // DirectFileDownload and ImageLink need native hooks that do not exist yet; until then
    // they attach none and leave messages exactly as sent.
    for id in ["directFileDownload.desktop", "imageLink"] {
        let plugin = find_plugin(&list, id);
        let ctx = PluginContext::new(plugin.spec(), &cfg);
        let mut msg = serde_json::json!({
            "content": "https://example.com/pic.png",
            "attachments": [{
                "url": "https://media.discordapp.net/attachments/1/2/archive.zip?ex=1&is=2&hm=3&width=100"
            }],
            "embeds": [{ "type": "image", "url": "https://example.com/pic.png" }]
        });
        let before = msg.clone();
        assert!(!plugin.on_incoming_message(&mut msg, &ctx));
        assert_eq!(msg, before);
        assert_eq!(plugin.spec().capabilities.0, 0, "{id} must attach no hooks");
    }

    // GifProviderSwitcher rewrites Klipy search links to Tenor (default)
    let gif = find_plugin(&list, "gifProviderSwitcher");
    let gif_ctx = PluginContext::new(gif.spec(), &cfg);
    let mut gif_msg = serde_json::json!({ "content": "https://klipy.com/search?q=happy+cat" });
    assert!(gif.on_outgoing_message(&mut gif_msg, &gif_ctx));
    assert_eq!(
        gif_msg["content"].as_str().unwrap(),
        "https://tenor.com/search/happy-cat-gifs"
    );

    // ReverseImageSearch expands /ris command
    let ris = find_plugin(&list, "reverseImageSearch");
    let ris_ctx = PluginContext::new(ris.spec(), &cfg);
    let mut ris_msg =
        serde_json::json!({ "content": "/ris saucenao https://example.com/art.png" });
    assert!(ris.on_outgoing_message(&mut ris_msg, &ris_ctx));
    assert_eq!(
        ris_msg["content"].as_str().unwrap(),
        "https://saucenao.com/search.php?url=https%3A%2F%2Fexample.com%2Fart.png"
    );

    // ReviewDB expands /reviewdb <snowflake> and builds CSS
    let rdb = find_plugin(&list, "reviewDB");
    let rdb_ctx = PluginContext::new(rdb.spec(), &cfg);
    let mut rdb_msg = serde_json::json!({ "content": "/reviewdb 123456789012345678" });
    assert!(rdb.on_outgoing_message(&mut rdb_msg, &rdb_ctx));
    assert_eq!(
        rdb_msg["content"].as_str().unwrap(),
        "https://manti.vendicated.dev/api/reviewdb/users/123456789012345678/reviews"
    );
    assert!(rdb.dynamic_css(&rdb_ctx).unwrap().contains(".vc-rdb-view"));

    // AlwaysTrust clears untrusted/suspicious flags & generates CSS
    let trust = find_plugin(&list, "alwaysTrust");
    let tr_ctx = PluginContext::new(trust.spec(), &cfg);
    let mut untrusted_msg = serde_json::json!({
        "embeds": [{ "url": "https://example.org", "untrusted": true }],
        "attachments": [{ "url": "https://cdn.discordapp.com/attachments/1/2/a.bin", "suspicious": true }]
    });
    assert!(trust.on_incoming_message(&mut untrusted_msg, &tr_ctx));
    assert!(untrusted_msg["embeds"][0].get("untrusted").is_none());
    assert!(untrusted_msg["attachments"][0].get("suspicious").is_none());

    // Decor, USRBG, and oneko dynamic CSS
    let mut cfg_decor = PhencordConfig::default();
    cfg_decor.set_plugin_setting("decor", "changeDecoration", serde_json::json!("cat_ears"));
    let decor = find_plugin(&list, "decor");
    let dec_ctx = PluginContext::new(decor.spec(), &cfg_decor);
    assert!(
        decor
            .dynamic_css(&dec_ctx)
            .unwrap()
            .contains("https://cdn.decor.fieryflames.dev/cat_ears.png")
    );

    let usrbg = find_plugin(&list, "usrbg");
    let usrbg_ctx = PluginContext::new(usrbg.spec(), &cfg);
    assert!(
        usrbg
            .dynamic_css(&usrbg_ctx)
            .unwrap()
            .contains("voiceCallTile")
    );

    let oneko = find_plugin(&list, "oneko");
    let oneko_ctx = PluginContext::new(oneko.spec(), &cfg);
    assert!(oneko.dynamic_css(&oneko_ctx).unwrap().contains("#oneko"));
}

#[test]
fn decor_and_usrbg_use_bounded_ram_cache_without_corrupting_wire_json() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cfg = PhencordConfig::default();

    // Decor: tracks user decoration in RAM + CSS without mutating Discord wire JSON
    let decor = DecorPlugin::new();
    let dec_ctx = PluginContext::new(decor.spec(), &cfg);
    decor.hydrate_users(&serde_json::json!({
        "users": {
            "123456789012345678": "cat_ears"
        }
    }));
    let mut msg = serde_json::json!({
        "id": "100000000000000001",
        "author": { "id": "123456789012345678", "username": "Alice", "avatar": null }
    });
    assert!(!decor.on_incoming_message(&mut msg, &dec_ctx));
    assert!(
        msg["author"].get("avatar_decoration_data").is_none(),
        "Decor must never inject non-numeric sku_id into avatar_decoration_data"
    );
    assert_eq!(
        decor.decoration_url_for_user("123456789012345678").as_deref(),
        Some("https://cdn.decor.fieryflames.dev/cat_ears.png")
    );
    let dec_css = decor.dynamic_css(&dec_ctx).expect("decor CSS expected");
    assert!(dec_css.contains("[data-user-id=\"123456789012345678\"]"));
    assert!(dec_css.contains("https://cdn.decor.fieryflames.dev/cat_ears.png"));

    decor.on_disable(&dec_ctx);
    assert!(decor.decoration_url_for_user("123456789012345678").is_none());
    assert!(decor.dynamic_css(&dec_ctx).is_none());

    // USRBG: resolves cached banner URL from RAM and clears cleanly on disable
    let usrbg = UsrbgPlugin::new();
    let usrbg_ctx = PluginContext::new(usrbg.spec(), &cfg);
    usrbg.hydrate_users(&serde_json::json!({
        "users": {
            "123456789012345678": "etag42"
        }
    }));
    let mut umsg = serde_json::json!({
        "id": "100000000000000002",
        "author": { "id": "123456789012345678", "username": "Alice", "avatar": null }
    });
    assert!(usrbg.on_incoming_message(&mut umsg, &usrbg_ctx));
    assert_eq!(
        umsg["author"]["usrbg_banner_url"].as_str(),
        Some("https://usrbg.is-hardly.online/usrbg/v2/123456789012345678?etag42")
    );

    usrbg.on_disable(&usrbg_ctx);
    let mut umsg2 = serde_json::json!({
        "id": "100000000000000003",
        "author": { "id": "123456789012345678", "username": "Alice", "avatar": null }
    });
    assert!(!usrbg.on_incoming_message(&mut umsg2, &usrbg_ctx));
    assert!(umsg2["author"].get("usrbg_banner_url").is_none());

    // BoundedUserMap evicts oldest entries beyond capacity
    let mut map = BoundedUserMap::default();
    for i in 0..(USER_ASSET_CACHE_CAPACITY + 8) {
        map.insert(format!("u_{i}"), format!("v_{i}"));
    }
    assert_eq!(map.entries.len(), USER_ASSET_CACHE_CAPACITY);
    assert!(map.get("u_0").is_none());
    assert_eq!(
        map.get(&format!("u_{}", USER_ASSET_CACHE_CAPACITY + 7)),
        Some(format!("v_{}", USER_ASSET_CACHE_CAPACITY + 7).as_str())
    );
}

#[test]
fn parse_http_url_rejects_backslash_authority_userinfo_and_unsafe_hosts() {
    assert!(parse_http_url("https://discord.com\\@evil.com/path").is_none());
    assert!(parse_http_url("https://evil.com\\path").is_none());
    assert!(parse_http_url("https://user:pass@example.com/path").is_none());
    assert!(parse_http_url("https://discord.com@evil.com/path").is_none());
    assert!(parse_http_url("https://example.com/\"quote\"").is_none());
    assert!(parse_http_url("https://example.com/bad\nline").is_none());
    assert!(parse_http_url("https://example.com/ok?a=1#frag").is_some());

    // Strict host allowlists prevent subdomain/lookalike bypasses.
    assert!(!is_amazon_host("console.aws.amazon.com"));
    assert!(!is_amazon_host("amazon.evil.com"));
    assert!(is_amazon_host("www.amazon.co.uk"));

    assert!(!is_google_host("google.evil.com"));
    assert!(is_google_host("www.google.co.jp"));
}
