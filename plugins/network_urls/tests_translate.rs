use serde_json::json;

use super::http::HttpReply;
use super::translate::message_content;
use super::translate_service::{
    google_request, language_name, parse_deepl, parse_google, parse_kagi, Translation,
};

fn reply(body: serde_json::Value) -> HttpReply {
    HttpReply {
        status: 200,
        body: body.to_string().into_bytes(),
    }
}

#[test]
fn google_request_encodes_languages_and_text() {
    let request = google_request("olá mundo", "pt", "en");
    assert!(request.url.starts_with("https://translate-pa.googleapis.com/v1/translate?"));
    assert!(request.url.contains("query.sourceLanguage=pt&query.targetLanguage=en"));
    assert!(request.url.ends_with("query.text=ol%C3%A1%20mundo"));
}

#[test]
fn service_replies_become_translations_with_language_names() {
    let google = parse_google(&reply(json!({ "sourceLanguage": "pt", "translation": "hello" })));
    assert_eq!(
        google,
        Some(Translation {
            source_language: "Portuguese".to_owned(),
            text: "hello".to_owned(),
        })
    );
    let deepl = parse_deepl(&reply(json!({
        "translations": [{ "detected_source_language": "PT", "text": "hi" }]
    })));
    assert_eq!(deepl.map(|t| (t.source_language, t.text)), Some(("Portuguese".to_owned(), "hi".to_owned())));
    let kagi = parse_kagi(&reply(json!({
        "translation": "yo",
        "detected_language": { "label": "Spanish" }
    })));
    assert_eq!(kagi.map(|t| t.source_language), Some("Spanish".to_owned()));
    assert_eq!(parse_google(&reply(json!({ "error": 1 }))), None);
}

#[test]
fn unknown_language_codes_stay_as_they_are() {
    assert_eq!(language_name("auto"), "Detect language");
    assert_eq!(language_name("xx-yy"), "xx-yy");
}

#[test]
fn message_content_falls_back_to_snapshots_and_automod_embeds() {
    assert_eq!(message_content(&json!({ "content": "hi" })).as_deref(), Some("hi"));
    let forwarded = json!({ "content": "", "message_snapshots": [{ "message": { "content": "fwd" } }] });
    assert_eq!(message_content(&forwarded).as_deref(), Some("fwd"));
    let automod = json!({ "embeds": [{ "type": "auto_moderation_message", "description": "blocked" }] });
    assert_eq!(message_content(&automod).as_deref(), Some("blocked"));
    assert_eq!(message_content(&json!({ "content": "" })), None);
}
