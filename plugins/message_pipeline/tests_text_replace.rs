//! TextReplace rules as people type them: the one-line field, Unicode text, unsupported
//! regex syntax, links and Discord tags, and edits.

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext};

use super::{CompiledRegex, TextReplacePlugin};

fn send(string_rules: &str, regex_rules: &str, content: &str) -> String {
    let plugin = TextReplacePlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("textReplace", "stringRules", json!(string_rules));
    cfg.set_plugin_setting("textReplace", "regexRules", json!(regex_rules));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut msg = json!({ "content": content });
    plugin.on_outgoing_message(&mut msg, &ctx);
    msg["content"].as_str().unwrap_or_default().to_owned()
}

fn regex(spec: &str, input: &str) -> Option<String> {
    CompiledRegex::parse_spec(spec).map(|re| re.replace_in(input, "X", &[]))
}

#[test]
fn line_rules_ignore_spaces_around_the_arrow_and_skip_glued_lines() {
    assert_eq!(send("omw => on my way", "", "omw home"), "on my way home");
    assert_eq!(send("", "/(\\d+)c/g => $1°C ", "it is 20c"), "it is 20°C");
    // Two lines pasted into the one-line field arrive glued; nothing may be sent from them.
    assert_eq!(send("спс=>спасибомб=>может быть", "", "мб и спс"), "мб и спс");
}

#[test]
fn ignore_case_covers_non_latin_letters() {
    assert_eq!(send("", "/привет/gi=>hi", "ПРИВЕТ всем"), "hi всем");
    assert_eq!(regex("/[а-я]+/gi", "ЁЖ ПРИВЕТ ok").as_deref(), Some("ЁX X ok"));
    assert_eq!(regex("/σ/gi", "ΣΑΣ ς").as_deref(), Some("XΑX X"));
    assert_eq!(regex("/привет/g", "ПРИВЕТ").as_deref(), Some("ПРИВЕТ"));
}

#[test]
fn unsupported_regex_syntax_rejects_the_rule_instead_of_matching_letters() {
    for spec in ["/(a)\\1/g", "/\\p{L}/gu", "/a\\z/g", "/\\k<n>/g", "/[\\B]/g", "/\\x4/g"] {
        assert!(CompiledRegex::parse_spec(spec).is_none(), "{spec} must be rejected");
    }
    assert_eq!(send("", "/(a)\\1/g=>X", "aa a1"), "aa a1");
    assert_eq!(regex("/\\x41\\u0042\\u{43}/g", "ABC abc").as_deref(), Some("X abc"));
    assert_eq!(regex("/[\\b]/g", "a\u{8}b").as_deref(), Some("aXb"));
    assert_eq!(regex("/\\.\\?/g", "a.? b").as_deref(), Some("aX b"));
}

#[test]
fn regex_rules_split_flags_like_vencord() {
    assert_eq!(regex("foo/gi", "FOO foo").as_deref(), Some("X X"));
    assert_eq!(regex("/a/", "aaa").as_deref(), Some("Xaa"));
    assert_eq!(regex("/a", "aaa").as_deref(), Some("XXX"));
    assert_eq!(regex("/a/gy", "aaba").as_deref(), Some("XXba"));
    assert_eq!(regex("/a/y", "baa").as_deref(), Some("baa"));
    assert_eq!(regex("/a/x", "a/x a").as_deref(), Some("X a"));
    assert!(CompiledRegex::parse_spec("/a/uv").is_none());
}

#[test]
fn word_rules_leave_links_and_discord_tags_as_typed() {
    let text = "cat https://example.com/cat/1 <:cat:150000000000000001> <@1> [cat](<https://cat.example>) cat";
    let want = "dog https://example.com/cat/1 <:cat:150000000000000001> <@1> [dog](<https://cat.example>) dog";
    assert_eq!(send("cat=>dog", "", text), want);
    assert_eq!(send("", "/\\bcat\\b/g=>dog", text), want);
    let quote = r#"[{"find":"/^/g","replace":"> "}]"#;
    assert_eq!(send("", quote, "see https://example.com"), "> see https://example.com");
    // Rules that name link or tag characters are meant for links and tags.
    assert_eq!(
        send("x.com=>fixupx.com", "", "https://x.com/a/status/1"),
        "https://fixupx.com/a/status/1"
    );
    assert_eq!(send("", "/<@1>/g=>@someone", "hi <@1>"), "hi @someone");
}

#[test]
fn rules_run_on_send_only_and_only_real_settings_remain() {
    let plugin = TextReplacePlugin::new();
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("textReplace", "stringRules", Value::String("u=>you".to_owned()));
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut edited = "you".to_owned();
    assert!(!plugin.on_edit_message(&mut edited, &ctx));
    assert_eq!(edited, "you");
    assert_eq!(plugin.spec().capabilities.0 & HookCaps::EDIT_MESSAGE.0, 0);
    let keys: Vec<_> = plugin.spec().settings.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["stringRules", "regexRules"]);
}

#[test]
fn spaced_json_rules_match_whole_words_at_both_ends_like_vencord() {
    let rules = r#"[{"find":" u ","replace":" you "},{"find":"lol ","replace":""}]"#;
    assert_eq!(send(rules, "", "u ok, u?"), "you ok, u?");
    assert_eq!(send(rules, "", "see u"), "see you");
    assert_eq!(send(rules, "", "lol that is funny"), "that is funny");
    assert_eq!(send(rules, "", "  menu  "), "  menu  ");
}
