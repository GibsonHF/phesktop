//! Unit tests for `message_pipeline` (InvisibleChat and the StegCloak codec, checked against vectors from the reference `stegcloak` package).

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{NativePlugin, PluginContext};

use super::invisible_chat::{decrypt, encrypt, InvisibleChatPlugin};
use super::stegcloak::{hide, reveal, ZERO_WIDTH};

fn stream(digits: &str) -> String {
    digits
        .bytes()
        .map(|d| ZERO_WIDTH[usize::from(d - b'0')])
        .collect()
}

struct Vector {
    secret: &'static str,
    password: &'static str,
    head: &'static str,
    digits: &'static str,
    tail: &'static str,
}

impl Vector {
    fn text(&self) -> String {
        format!("{}{}{}", self.head, stream(self.digits), self.tail)
    }
}

const VECTORS: [Vector; 4] = [
    Vector {
        secret: "hello world",
        password: "password",
        head: "this ",
        digits: "413425202032522223130025213102044212132220212012340032132053002031251304020541",
        tail: "is cover text",
    },
    Vector {
        secret: "meet me at 9 \u{1f600} caf\u{e9}",
        password: "hunter2",
        head: "nothing to ",
        digits: "01050503023101333433532530243020302252225123231433102513420123051301243013232030225140212330310310224230230232431022443",
        tail: "see here friend",
    },
    Vector {
        secret: "abcabcabcabcabcabcabcabcabcabcabcabcabcabcabcabcabcabc zzzzzzzzzzzzzzzzzzzz tail",
        password: "Password",
        head: "a ",
        digits: "5111341045313113121231431203423130151040313010503030130142525103104112323011041300203020020101312",
        tail: "b",
    },
    Vector {
        secret: "The quick brown fox jumps over the lazy dog. The quick brown fox jumps over the lazy dog. The quick brown fox jumps over the lazy dog.",
        password: "correct horse",
        head: "lorem ",
        digits: "01212131303105501230222314033323103032023313353202253323021335031243210320313334231214330202202130212535123240143244033131322410331033301034101312233302231034321232123022352053205352231321342320313342135303303014243143503",
        tail: "ipsum dolor",
    },
];

fn config(saved: &str) -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting(
        "invisibleChat",
        "savedPasswords",
        Value::String(saved.to_owned()),
    );
    cfg
}

#[test]
fn reveals_messages_hidden_by_the_reference_implementation() {
    for vector in &VECTORS {
        let revealed = reveal(&vector.text(), vector.password).expect(vector.secret);
        assert_eq!(revealed, format!("{}\u{200b}", vector.secret));
    }
}

#[test]
fn wrong_password_never_reveals_the_secret() {
    for vector in &VECTORS {
        let revealed = reveal(&vector.text(), "not the password");
        assert!(revealed.is_none_or(|text| !text.ends_with('\u{200b}')));
    }
}

#[test]
fn text_without_a_hidden_stream_reveals_nothing() {
    assert_eq!(reveal("just a plain message", "password"), None);
    assert_eq!(reveal("", "password"), None);
}

#[test]
fn hide_matches_the_reference_layout_and_round_trips() {
    let salt = [1, 2, 3, 4, 5, 6, 7, 8];
    let hidden = hide(
        "hello world\u{200b}",
        "password",
        "this is cover text",
        salt,
        1,
    )
    .unwrap();
    assert!(hidden.starts_with("this is "));
    assert!(hidden.ends_with("cover text"));
    assert_eq!(
        reveal(&hidden, "password").as_deref(),
        Some("hello world\u{200b}")
    );
    assert_eq!(hide("x", "password", "single", salt, 0), None);
}

#[test]
fn hide_output_decodes_with_the_reference_implementation() {
    let salt = [9, 8, 7, 6, 5, 4, 3, 2];
    let hidden = encrypt(
        "interop check \u{1f512} caf\u{e9}",
        "swordfish",
        "a b c d",
        salt,
        0,
    )
    .unwrap();
    let digits: String = hidden
        .chars()
        .filter_map(|c| ZERO_WIDTH.iter().position(|z| *z == c))
        .map(|i| char::from(b'0' + i as u8))
        .collect();
    assert_eq!(digits, REFERENCE_CHECKED_DIGITS);
}

const REFERENCE_CHECKED_DIGITS: &str =
    "014214240134124541443402221213145122212431020134010210334312320323201212432012552253220133220502212520323433201231023131";

#[test]
fn decrypt_requires_the_secret_mark_and_handles_symbol_covers() {
    let salt = [3; 8];
    let hidden = encrypt("covered", "password", "x y", salt, 0).unwrap();
    assert_eq!(decrypt(&hidden, "password").as_deref(), Some("covered"));
    assert_eq!(decrypt(&hidden, "other"), None);
    let bare = hidden.replace(['x', 'y'], "");
    assert_eq!(decrypt(&bare, "password").as_deref(), Some("covered"));
}

#[test]
fn outgoing_hide_command_sends_only_the_encrypted_text() {
    let plugin = InvisibleChatPlugin;
    let cfg = config("password");
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let mut covered = json!({ "content": "/hide meet at noon | nothing to see here" });
    assert!(plugin.on_outgoing_message(&mut covered, &ctx));
    let text = covered["content"].as_str().unwrap();
    assert!(text.ends_with("see here"));
    assert!(!text.contains("meet"));
    assert_eq!(decrypt(text, "password").as_deref(), Some("meet at noon"));

    let mut uncovered = json!({ "content": "/hide only a secret" });
    assert!(plugin.on_outgoing_message(&mut uncovered, &ctx));
    let text = uncovered["content"].as_str().unwrap();
    assert!(!text.contains("secret") && !text.contains('d'));
    assert_eq!(decrypt(text, "password").as_deref(), Some("only a secret"));

    let mut one_word_cover = json!({ "content": "/hide top secret | single" });
    assert!(plugin.on_outgoing_message(&mut one_word_cover, &ctx));
    assert!(!one_word_cover["content"]
        .as_str()
        .unwrap()
        .contains("secret"));

    let mut plain = json!({ "content": "hello there" });
    assert!(!plugin.on_outgoing_message(&mut plain, &ctx));
    let mut empty = json!({ "content": "/hide  | cover words" });
    assert!(!plugin.on_outgoing_message(&mut empty, &ctx));
}

#[test]
fn outgoing_password_comes_from_the_setting() {
    let plugin = InvisibleChatPlugin;
    let mut cfg = config("password");
    cfg.set_plugin_setting(
        "invisibleChat",
        "encryptPassword",
        Value::String("tulip".to_owned()),
    );
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut msg = json!({ "content": "/hide private | two words" });
    assert!(plugin.on_outgoing_message(&mut msg, &ctx));
    let text = msg["content"].as_str().unwrap();
    assert_eq!(decrypt(text, "password"), None);
    assert_eq!(decrypt(text, "tulip").as_deref(), Some("private"));
}

#[test]
fn incoming_hidden_messages_get_a_decrypted_embed_once() {
    let plugin = InvisibleChatPlugin;
    let cfg = config("nope, password");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let vector = &VECTORS[0];
    let content = vector.text();
    let mut msg = json!({ "id": "1", "content": content, "embeds": [] });
    assert!(plugin.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg["content"], content.as_str());
    assert_eq!(msg["embeds"][0]["title"], "Decrypted Message");
    assert_eq!(msg["embeds"][0]["description"], "hello world");
    assert!(!plugin.on_incoming_message(&mut msg, &ctx));
    assert_eq!(msg["embeds"].as_array().map(Vec::len), Some(1));
}

#[test]
fn incoming_messages_without_a_known_password_stay_untouched() {
    let plugin = InvisibleChatPlugin;
    let cfg = config("hunter2");
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut hidden = json!({ "id": "1", "content": VECTORS[0].text() });
    assert!(!plugin.on_incoming_message(&mut hidden, &ctx));
    assert!(hidden.get("embeds").is_none());
    let mut plain = json!({ "id": "2", "content": "just chatting" });
    assert!(!plugin.on_incoming_message(&mut plain, &ctx));
}

#[test]
fn hidden_marker_detection_follows_the_reference_pattern() {
    assert!(super::invisible_chat::has_hidden_marker(&VECTORS[2].text()));
    assert!(!super::invisible_chat::has_hidden_marker(
        "plain \u{200b} text"
    ));
    assert!(!super::invisible_chat::has_hidden_marker(""));
    assert!(super::invisible_chat::has_hidden_marker("a \u{200c}b"));
    assert!(super::invisible_chat::has_hidden_marker("a\u{200d} b"));
    assert!(!super::invisible_chat::has_hidden_marker(
        "a\u{2060}\u{200b}"
    ));
}
