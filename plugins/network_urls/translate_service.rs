use serde_json::{json, Value};

use super::helpers::percent_encode;
use super::http::{self, HttpReply, HttpRequest};
use super::translate_languages::GOOGLE_LANGUAGES;

const GOOGLE_URL: &str = "https://translate-pa.googleapis.com/v1/translate";
const GOOGLE_KEY: &str = "AIzaSyDLEeFI5OtFBwYBIoK_jj5m32rZK5CkCXA";
const DEEPL_FREE_URL: &str = "https://api-free.deepl.com/v2/translate";
const DEEPL_PRO_URL: &str = "https://api.deepl.com/v2/translate";
const KAGI_URL: &str = "https://translate.kagi.com/api/translate";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Translation {
    pub(super) source_language: String,
    pub(super) text: String,
}

#[derive(Clone, Debug)]
pub(super) struct Service {
    pub(super) kind: String,
    pub(super) deepl_key: String,
    pub(super) kagi_session: String,
}

pub(super) fn language_name(code: &str) -> String {
    GOOGLE_LANGUAGES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(code))
        .map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned())
}

fn deepl_to_google(language: &str) -> &str {
    match language {
        "" => "auto",
        "nb" => "no",
        "zh-hans" => "zh-CN",
        "zh-hant" => "zh-TW",
        "en-us" | "en-gb" => "en",
        "pt-br" | "pt-pt" => "pt",
        other => other,
    }
}

fn status_error(status: u16, text: &str, from: &str, to: &str) -> String {
    format!("Failed to translate \"{text}\" ({from} -> {to})\n{status}")
}

pub(super) fn google_request(text: &str, from: &str, to: &str) -> HttpRequest {
    HttpRequest::get(format!(
        "{GOOGLE_URL}?params.client=gtx&dataTypes=TRANSLATION&key={GOOGLE_KEY}\
         &query.sourceLanguage={}&query.targetLanguage={}&query.text={}",
        percent_encode(from),
        percent_encode(to),
        percent_encode(text),
    ))
}

pub(super) fn parse_google(reply: &HttpReply) -> Option<Translation> {
    let body: Value = serde_json::from_slice(&reply.body).ok()?;
    let source = body.get("sourceLanguage").and_then(Value::as_str)?;
    Some(Translation {
        source_language: language_name(source),
        text: body.get("translation").and_then(Value::as_str)?.to_owned(),
    })
}

pub(super) fn parse_deepl(reply: &HttpReply) -> Option<Translation> {
    let body: Value = serde_json::from_slice(&reply.body).ok()?;
    let first = body.pointer("/translations/0")?;
    let source = first.get("detected_source_language").and_then(Value::as_str)?;
    Some(Translation {
        source_language: language_name(&source.to_ascii_lowercase()),
        text: first.get("text").and_then(Value::as_str)?.to_owned(),
    })
}

pub(super) fn parse_kagi(reply: &HttpReply) -> Option<Translation> {
    let body: Value = serde_json::from_slice(&reply.body).ok()?;
    Some(Translation {
        source_language: body
            .pointer("/detected_language/label")
            .and_then(Value::as_str)?
            .to_owned(),
        text: body.get("translation").and_then(Value::as_str)?.to_owned(),
    })
}

fn google(text: &str, from: &str, to: &str) -> Result<Translation, String> {
    let reply = http::execute(&google_request(text, from, to))?;
    if reply.status != 200 {
        return Err(status_error(reply.status, text, from, to));
    }
    parse_google(&reply).ok_or_else(|| status_error(reply.status, text, from, to))
}

fn deepl(service: &Service, text: &str, from: &str, to: &str) -> Result<Translation, String> {
    if service.deepl_key.is_empty() {
        return google(text, deepl_to_google(from), deepl_to_google(to));
    }
    let mut body = json!({ "text": [text], "target_lang": to });
    let source = from.split('-').next().unwrap_or("");
    if !source.is_empty() && source != "auto" {
        body["source_lang"] = json!(source);
    }
    let url = if service.kind == "deepl-pro" {
        DEEPL_PRO_URL
    } else {
        DEEPL_FREE_URL
    };
    let reply = http::execute(&HttpRequest {
        url: url.to_owned(),
        headers: vec![("Authorization", format!("DeepL-Auth-Key {}", service.deepl_key))],
        json_body: Some(body),
    })
    .map_err(|err| format!("Failed to connect to DeepL API: {err}"))?;
    match reply.status {
        200 => parse_deepl(&reply).ok_or_else(|| status_error(200, text, from, to)),
        403 => Err("Invalid DeepL API key or version".to_owned()),
        456 => google(text, deepl_to_google(from), deepl_to_google(to)),
        status => Err(status_error(status, text, from, to)),
    }
}

fn kagi(service: &Service, text: &str, from: &str, to: &str) -> Result<Translation, String> {
    let reply = http::execute(&HttpRequest {
        url: KAGI_URL.to_owned(),
        headers: vec![("Cookie", format!("kagi_session={}", service.kagi_session))],
        json_body: Some(json!({ "text": text, "from": from, "to": to, "model": "standard" })),
    })?;
    match reply.status {
        200 => parse_kagi(&reply).ok_or_else(|| status_error(200, text, from, to)),
        401 => Err("Invalid or expired Kagi session token".to_owned()),
        status => Err(status_error(status, text, from, to)),
    }
}

pub(super) fn translate_blocking(
    service: &Service,
    text: &str,
    from: &str,
    to: &str,
) -> Result<Translation, String> {
    match service.kind.as_str() {
        "deepl" | "deepl-pro" => deepl(service, text, from, to),
        "kagi" => kagi(service, text, from, to),
        _ => google(text, from, to),
    }
}

pub(super) fn translate_async(
    service: Service,
    text: String,
    from: String,
    to: String,
    done: impl FnOnce(Result<Translation, String>) + Send + 'static,
) -> bool {
    std::thread::Builder::new()
        .name("phencord-translate".to_owned())
        .spawn(move || done(translate_blocking(&service, &text, &from, &to)))
        .is_ok()
}
