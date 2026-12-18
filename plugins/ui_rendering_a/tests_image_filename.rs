use serde_json::json;

use super::image_filename::{image_tooltip, media_links};

#[test]
fn pictures_show_their_file_name_unless_the_full_url_is_wanted() {
    let url = "https://cdn.discordapp.com/attachments/1/2/vacation%20photo.png?ex=1&hm=2";
    assert_eq!(image_tooltip(url, false).as_deref(), Some("vacation%20photo.png"));
    assert_eq!(image_tooltip(url, true).as_deref(), Some(url));
}

#[test]
fn gif_hosts_always_show_the_full_url() {
    let url = "https://media.tenor.com/abc/party-parrot";
    assert_eq!(image_tooltip(url, false).as_deref(), Some(url));
    assert_eq!(image_tooltip("https://imgur.com/a1b2c3", false).as_deref(), Some("https://imgur.com/a1b2c3"));
}

#[test]
fn links_that_are_not_images_get_no_tooltip() {
    assert_eq!(image_tooltip("https://example.com/report.pdf", false), None);
    assert_eq!(image_tooltip("https://notimgur.com/x", false), None);
}

#[test]
fn attachments_and_embed_images_are_collected_in_order() {
    let msg = json!({
        "attachments": [{ "url": "https://cdn.discordapp.com/a.png" }],
        "embeds": [
            { "type": "image", "url": "https://example.com/b.jpg" },
            { "type": "rich", "image": { "url": "https://example.com/c.webp" } },
            { "type": "link" },
        ],
    });
    assert_eq!(
        media_links(&msg),
        vec![
            "https://cdn.discordapp.com/a.png",
            "https://example.com/b.jpg",
            "https://example.com/c.webp",
        ]
    );
}
