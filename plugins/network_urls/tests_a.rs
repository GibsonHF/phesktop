//! Unit tests for `network_urls` (part A: metadata, ClearURLs, FixImagesQuality, YouTube, search, OpenInApp, Spotify).

use std::collections::HashSet;

use phencord_common::PhencordConfig;

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext};

use super::{map_url_to_native_app_uri, plugins};

pub(super) fn find_plugin<'a>(
    list: &'a [Box<dyn NativePlugin>],
    id: &str,
) -> &'a dyn NativePlugin {
    list.iter()
        .find(|p| p.spec().id == id)
        .map(|p| p.as_ref())
        .unwrap_or_else(|| panic!("plugin `{id}` missing from network_urls batch"))
}

#[test]
fn batch_contains_18_unique_plugins_disabled_by_default() {
    let list = plugins();
    assert_eq!(list.len(), 18);
    let mut ids = HashSet::new();
    for p in &list {
        let spec = p.spec();
        assert!(ids.insert(spec.id), "duplicate plugin id: {}", spec.id);
        assert!(
            !spec.default_enabled,
            "plugin `{}` must have default_enabled == false",
            spec.id
        );
        assert!(!spec.name.is_empty());
        assert!(!spec.description.is_empty());
    }
}

#[test]
fn clear_urls_strips_trackers_and_respects_code_blocks() {
    let list = plugins();
    let p = find_plugin(&list, "clearURLs");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(p.spec(), &cfg);

    // Outgoing: global + Twitter + YouTube + Amazon + inline/fenced code preservation
    let mut out = serde_json::json!({
        "content": concat!(
            "Check https://x.com/user/status/123?s=20&t=abc&utm_source=share ",
            "and https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=xyz&feature=youtu.be&t=42 ",
            "and https://www.amazon.com/dp/B08N5WRWNW/ref=sr_1_1?qid=999&fbclid=123 ",
            "`https://example.com/?utm_source=keep_code`"
        )
    });
    assert!(p.on_outgoing_message(&mut out, &ctx));
    let content = out["content"].as_str().unwrap();
    assert!(content.contains("https://x.com/user/status/123 "));
    assert!(content.contains("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42 "));
    assert!(content.contains("https://www.amazon.com/dp/B08N5WRWNW "));
    assert!(content.contains("`https://example.com/?utm_source=keep_code`"));

    // Edit message
    let mut edited =
        "Visit https://example.org/post?id=7&gclid=abc&mc_cid=99&yclid=1&msclkid=2".to_owned();
    assert!(p.on_edit_message(&mut edited, &ctx));
    assert_eq!(edited, "Visit https://example.org/post?id=7");

    // Incoming messages are shown as their authors sent them.
    let mut incoming = serde_json::json!({
        "content": "Link: https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=track123",
        "embeds": [{ "url": "https://example.com/item?id=5&utm_campaign=spring&igsh=abc" }]
    });
    let before = incoming.clone();
    assert!(!p.on_incoming_message(&mut incoming, &ctx));
    assert_eq!(incoming, before);
}

#[test]
fn clear_urls_keeps_parameters_that_carry_meaning() {
    let list = plugins();
    let p = find_plugin(&list, "clearURLs");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(p.spec(), &cfg);
    let cases = [
        // Spotify's pt is a collaborative playlist invite; si is tracking on Spotify and YouTube.
        (
            "https://open.spotify.com/playlist/37i9dQ?si=AAAA&pt=invite",
            "https://open.spotify.com/playlist/37i9dQ?pt=invite",
        ),
        ("https://youtu.be/dQw4w9WgXcQ?si=AAAA&t=42", "https://youtu.be/dQw4w9WgXcQ?t=42"),
        // Elsewhere si can be part of a signed address, Amazon's psc and smid pick the offer.
        (
            "https://acme.blob.core.windows.net/c/a.pdf?sv=2022&si=policy&sig=abc",
            "https://acme.blob.core.windows.net/c/a.pdf?sv=2022&si=policy&sig=abc",
        ),
        (
            "https://www.amazon.com/dp/B0X?psc=1&smid=A1B2&tag=aff-20",
            "https://www.amazon.com/dp/B0X?psc=1&smid=A1B2",
        ),
        ("https://www.ozon.ru/product/x-1/?asb=A&asb2=B&avtc=1&avte=2&avts=3", "https://www.ozon.ru/product/x-1/"),
        ("https://market.yandex.ru/product/1?clid=55&sku=2", "https://market.yandex.ru/product/1?sku=2"),
        ("https://www.twitch.tv/lab?tt_content=x&tt_medium=y", "https://www.twitch.tv/lab"),
        ("https://www.tiktok.com/@lab/video/1?web_id=9&lang=en", "https://www.tiktok.com/@lab/video/1?lang=en"),
        ("https://www.google.com/search?q=lab&gs_lp=x&sca_upv=1", "https://www.google.com/search?q=lab"),
    ];
    for (sent, want) in cases {
        let mut msg = serde_json::json!({ "content": format!("see {sent} ok") });
        p.on_outgoing_message(&mut msg, &ctx);
        assert_eq!(msg["content"], format!("see {want} ok"), "{sent}");
    }
}

#[test]
fn fix_images_quality_honors_original_images_in_chat() {
    let list = plugins();
    let p = find_plugin(&list, "fixImagesQuality");

    // Only the address Discord loads the picture from changes; the file link people open
    // or copy, the embed link and the message text stay as sent.
    let cfg_default = PhencordConfig::default();
    let ctx_default = PluginContext::new(p.spec(), &cfg_default);
    let file = "https://cdn.discordapp.com/attachments/1/2/pic.png?ex=aa&is=bb&hm=cc";
    let text = "see https://media.discordapp.net/attachments/1/2/pic.png?ex=aa&is=bb&hm=cc&width=300&height=200";
    let mut msg = serde_json::json!({
        "content": text,
        "attachments": [{
            "content_type": "image/png",
            "url": file,
            "proxy_url": "https://media.discordapp.net/attachments/1/2/pic.png?ex=aa&is=bb&hm=cc&width=400&height=300"
        }],
        "embeds": [{
            "url": "https://example.com/post",
            "image": {
                "url": "https://example.com/hero.jpg",
                "proxy_url": "https://media.discordapp.net/attachments/1/2/hero.jpg?width=640&height=360"
            }
        }]
    });
    assert!(p.on_incoming_message(&mut msg, &ctx_default));
    assert_eq!(msg["content"], text);
    assert_eq!(msg["attachments"][0]["url"], file);
    assert_eq!(msg["embeds"][0]["url"], "https://example.com/post");
    assert_eq!(msg["embeds"][0]["image"]["url"], "https://example.com/hero.jpg");
    assert_eq!(
        msg["attachments"][0]["proxy_url"].as_str().unwrap(),
        "https://media.discordapp.net/attachments/1/2/pic.png?ex=aa&is=bb&hm=cc&format=webp&quality=lossless"
    );
    assert_eq!(
        msg["embeds"][0]["image"]["proxy_url"].as_str().unwrap(),
        "https://media.discordapp.net/attachments/1/2/hero.jpg?format=webp&quality=lossless"
    );
    // Idempotent on second pass
    assert!(!p.on_incoming_message(&mut msg, &ctx_default));

    // Default mode loads the original of still images up to 2000x1200 pixels, which is
    // Vencord's full resolution; bigger pictures and GIFs keep Discord's preview.
    let preview = |name: &str| {
        format!("https://media.discordapp.net/attachments/1/2/{name}?ex=aa&is=bb&hm=cc&width=400&height=300")
    };
    let mut sized = serde_json::json!({
        "attachments": [
            { "content_type": "image/jpeg", "width": 1600, "height": 900, "proxy_url": preview("a.jpg") },
            { "content_type": "image/jpeg", "width": 4000, "height": 3000, "proxy_url": preview("b.jpg") },
            { "content_type": "image/gif", "width": 400, "height": 300, "proxy_url": preview("c.gif") }
        ],
        "embeds": [{ "image": { "width": 2000, "height": 1200, "proxy_url": preview("d.png") } }]
    });
    assert!(p.on_incoming_message(&mut sized, &ctx_default));
    let cdn = |name: &str| format!("https://cdn.discordapp.com/attachments/1/2/{name}?ex=aa&is=bb&hm=cc");
    let kept = |rest: &str| format!("https://media.discordapp.net/attachments/1/2/{rest}");
    assert_eq!(sized["attachments"][0]["proxy_url"], cdn("a.jpg"));
    assert_eq!(
        sized["attachments"][1]["proxy_url"],
        kept("b.jpg?ex=aa&is=bb&hm=cc&format=webp&quality=lossless")
    );
    assert_eq!(
        sized["attachments"][2]["proxy_url"],
        kept("c.gif?ex=aa&is=bb&hm=cc&quality=lossless")
    );
    assert_eq!(sized["embeds"][0]["image"]["proxy_url"], cdn("d.png"));

    // originalImagesInChat = true: loads the original file from cdn, text still untouched
    let mut cfg_orig = PhencordConfig::default();
    cfg_orig.set_plugin_setting("fixImagesQuality", "originalImagesInChat", serde_json::json!(true));
    let ctx_orig = PluginContext::new(p.spec(), &cfg_orig);
    let mut msg2 = serde_json::json!({
        "content": text,
        "attachments": [{
            "content_type": "image/png",
            "proxy_url": "https://media.discordapp.net/attachments/1/2/pic.png?ex=aa&is=bb&hm=cc&format=webp&width=300&height=200"
        }]
    });
    assert!(p.on_incoming_message(&mut msg2, &ctx_orig));
    assert_eq!(msg2["content"], text);
    assert_eq!(
        msg2["attachments"][0]["proxy_url"].as_str().unwrap(),
        "https://cdn.discordapp.com/attachments/1/2/pic.png?ex=aa&is=bb&hm=cc"
    );
}

#[test]
fn better_youtube_embeds_leaves_links_and_embeds_as_sent() {
    let list = plugins();
    let p = find_plugin(&list, "betterYoutubeEmbeds.desktop");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(p.spec(), &cfg);
    let mut incoming = serde_json::json!({
        "content": "Watch https://youtu.be/dQw4w9WgXcQ?si=track&t=1m30s&pp=ygU",
        "embeds": [{
            "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=track&t=90",
            "video": { "url": "https://www.youtube.com/embed/dQw4w9WgXcQ?si=track&start=90" }
        }]
    });
    let before = incoming.clone();
    assert!(!p.on_incoming_message(&mut incoming, &ctx));
    assert_eq!(incoming, before);
    assert_eq!(p.spec().capabilities.0, 0, "no hooks until the player can be reached");
}

#[test]
fn replace_google_search_rewrites_links_when_opened_and_leaves_messages_alone() {
    let list = plugins();
    let p = find_plugin(&list, "replaceGoogleSearch");
    let link = "https://www.google.com/search?q=rust+lang&hl=en";

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "replaceGoogleSearch",
        "replacementEngine",
        serde_json::json!("DuckDuckGo"),
    );
    let ctx = PluginContext::new(p.spec(), &cfg);
    assert_eq!(p.spec().capabilities, HookCaps::OPEN_URL);
    p.on_enable(&ctx);
    assert_eq!(
        super::rewrite_external_url_if_active(link).as_deref(),
        Some("https://duckduckgo.com/?q=rust%20lang")
    );
    assert_eq!(
        super::rewrite_external_url_if_active("https://example.com/search?q=rust"),
        None
    );

    // The message keeps the link the author wrote.
    let mut msg = serde_json::json!({ "content": format!("Look up {link}") });
    assert!(!p.on_outgoing_message(&mut msg, &ctx));
    assert!(!p.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg["content"].as_str().unwrap(), format!("Look up {link}"));

    // Custom search engine
    let mut cfg_custom = PhencordConfig::default();
    cfg_custom.set_plugin_setting(
        "replaceGoogleSearch",
        "replacementEngine",
        serde_json::json!("custom"),
    );
    cfg_custom.set_plugin_setting(
        "replaceGoogleSearch",
        "customEngineURL",
        serde_json::json!("https://searx.example/search?q={query}&lang=en"),
    );
    p.on_settings_changed(&PluginContext::new(p.spec(), &cfg_custom));
    assert_eq!(
        super::rewrite_external_url_if_active("https://google.com/search?q=phencord").as_deref(),
        Some("https://searx.example/search?q=phencord&lang=en")
    );

    p.on_disable(&ctx);
    assert_eq!(super::rewrite_external_url_if_active(link), None);
}

#[test]
fn open_in_app_maps_enabled_apps_and_respects_toggles() {
    let list = plugins();
    let p = find_plugin(&list, "openInApp");

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("openInApp", "steam", serde_json::json!(false));
    let ctx = PluginContext::new(p.spec(), &cfg);

    // Incoming messages and embed URLs must NEVER be rewritten to non-HTTP schemes.
    let original_content = concat!(
        "https://open.spotify.com/intl-en/track/4cOdK2wGLETKBW3PvgPWqT?si=abc ",
        "https://store.steampowered.com/app/620/Portal_2/ ",
        "https://store.epicgames.com/en-US/p/fortnite ",
        "https://tidal.com/browse/album/12345 ",
        "https://music.apple.com/us/album/test/999"
    );
    let original_embed_url =
        "https://open.spotify.com/intl-en/track/4cOdK2wGLETKBW3PvgPWqT?si=abc";
    let mut msg = serde_json::json!({
        "content": original_content,
        "embeds": [{ "url": original_embed_url }]
    });
    assert!(!p.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg["content"].as_str(), Some(original_content));
    assert_eq!(msg["embeds"][0]["url"].as_str(), Some(original_embed_url));

    // Direct link-open helper maps enabled apps and respects disabled toggles.
    assert_eq!(
        map_url_to_native_app_uri(
            "https://open.spotify.com/intl-en/track/4cOdK2wGLETKBW3PvgPWqT?si=abc",
            &ctx
        )
        .as_deref(),
        Some("spotify:track:4cOdK2wGLETKBW3PvgPWqT")
    );
    assert_eq!(
        map_url_to_native_app_uri("https://store.steampowered.com/app/620/Portal_2/", &ctx),
        None
    );
    assert_eq!(
        map_url_to_native_app_uri("https://store.epicgames.com/en-US/p/fortnite", &ctx)
            .as_deref(),
        Some("com.epicgames.launcher://store/p/fortnite")
    );
    assert_eq!(
        map_url_to_native_app_uri("https://tidal.com/browse/album/12345", &ctx).as_deref(),
        Some("tidal://album/12345")
    );
    assert_eq!(
        map_url_to_native_app_uri("https://music.apple.com/us/album/test/999", &ctx).as_deref(),
        Some("itmss://music.apple.com/us/album/test/999")
    );
    assert_eq!(
        map_url_to_native_app_uri("HTTPS://music.apple.com/us/album/test/999", &ctx).as_deref(),
        Some("itmss://music.apple.com/us/album/test/999")
    );

    let cfg_all = PhencordConfig::default();
    let ctx_all = PluginContext::new(p.spec(), &cfg_all);
    assert_eq!(
        map_url_to_native_app_uri("https://store.steampowered.com/app/620/Portal_2/", &ctx_all)
            .as_deref(),
        Some("steam://openurl/https://store.steampowered.com/app/620/Portal_2/")
    );
}

#[test]
fn fix_spotify_embeds_leaves_links_and_embeds_as_sent() {
    let list = plugins();
    let p = find_plugin(&list, "fixSpotifyEmbeds.desktop");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("fixSpotifyEmbeds.desktop", "volume", serde_json::json!(15.0));
    let ctx = PluginContext::new(p.spec(), &cfg);
    let mut msg = serde_json::json!({
        "content": "Listen: https://open.spotify.com/intl-de/track/4cOdK2wGLETKBW3PvgPWqT?si=abc&t=90",
        "embeds": [{
            "url": "https://open.spotify.com/intl-de/track/4cOdK2wGLETKBW3PvgPWqT?si=abc",
            "video": { "url": "https://open.spotify.com/embed/track/4cOdK2wGLETKBW3PvgPWqT" }
        }]
    });
    let before = msg.clone();
    assert!(!p.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg, before);
    assert_eq!(p.spec().capabilities.0, 0, "no hooks until the embed player can be reached");
    assert!(p.dynamic_css(&ctx).is_none());
}
