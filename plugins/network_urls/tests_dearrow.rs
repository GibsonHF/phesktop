use serde_json::json;

use super::dearrow::{parse_branding, thumbnail_url, youtube_embed_id, Branding};

#[test]
fn only_youtube_embeds_with_an_embed_player_url_count() {
    let embed = json!({
        "provider": { "name": "YouTube" },
        "video": { "url": "https://www.youtube.com/embed/dQw4w9WgXcQ?autoplay=1" },
    });
    assert_eq!(youtube_embed_id(&embed).as_deref(), Some("dQw4w9WgXcQ"));
    let other = json!({ "provider": { "name": "Vimeo" }, "video": { "url": "https://www.youtube.com/embed/dQw4w9WgXcQ" } });
    assert_eq!(youtube_embed_id(&other), None);
    assert_eq!(youtube_embed_id(&json!({ "provider": { "name": "YouTube" } })), None);
}

#[test]
fn branding_takes_voted_titles_and_non_original_thumbnails() {
    let body = json!({
        "titles": [{ "title": ">Real title", "votes": 3 }],
        "thumbnails": [{ "timestamp": 12.5, "votes": 1, "original": false }],
    });
    assert_eq!(
        parse_branding(&body),
        Some(Branding {
            title: Some("Real title".to_owned()),
            thumbnail_time: Some(12.5),
        })
    );
}

#[test]
fn downvoted_or_original_branding_is_ignored() {
    let body = json!({
        "titles": [{ "title": "x", "votes": -2 }],
        "thumbnails": [{ "timestamp": 1.0, "votes": 4, "original": true }],
    });
    assert_eq!(parse_branding(&body), None);
}

#[test]
fn thumbnail_urls_carry_the_chosen_frame() {
    assert_eq!(
        thumbnail_url("dQw4w9WgXcQ", 12.5),
        "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=dQw4w9WgXcQ&time=12.5"
    );
}
