use super::*;

/// Drops `si` like ClearURLs does, keeps everything else.
fn drop_si(text: &str) -> Option<String> {
    rewrite_urls_in_text(text, |url| filter_url_query_params(url, |k| k == "si"))
}

#[test]
fn rewrite_urls_keeps_markdown_closers_and_quotes() {
    let cases = [
        ("||https://youtu.be/dQw4w9WgXcQ?si=AAAA||", "||https://youtu.be/dQw4w9WgXcQ||"),
        ("**https://youtu.be/x?si=A**", "**https://youtu.be/x**"),
        ("*https://youtu.be/x?si=A*", "*https://youtu.be/x*"),
        ("_https://youtu.be/x?si=A_", "_https://youtu.be/x_"),
        (
            "__https://youtu.be/x?si=A__ and ~~https://x.com/a?si=2~~",
            "__https://youtu.be/x__ and ~~https://x.com/a~~",
        ),
        ("***https://youtu.be/x?si=A***", "***https://youtu.be/x***"),
        ("**||https://youtu.be/x?si=A||**", "**||https://youtu.be/x||**"),
        ("«https://youtu.be/x?si=A»", "«https://youtu.be/x»"),
        ("“https://youtu.be/x?si=A”", "“https://youtu.be/x”"),
        ("„https://youtu.be/x?si=A“", "„https://youtu.be/x“"),
        ("‘https://youtu.be/x?si=A’", "‘https://youtu.be/x’"),
        ("\"https://youtu.be/x?si=A\"", "\"https://youtu.be/x\""),
        ("'https://youtu.be/x?si=A'", "'https://youtu.be/x'"),
        ("[clip](https://youtu.be/x?si=A)", "[clip](https://youtu.be/x)"),
        ("see https://youtu.be/x?si=A: nice", "see https://youtu.be/x: nice"),
        ("see https://youtu.be/x?si=A.", "see https://youtu.be/x."),
    ];
    for (input, want) in cases {
        assert_eq!(drop_si(input).as_deref(), Some(want), "input {input:?}");
    }
}

#[test]
fn rewrite_urls_closes_spans_opened_earlier_in_the_message() {
    assert_eq!(
        drop_si("||spoiler: https://youtu.be/x?si=A|| rest").as_deref(),
        Some("||spoiler: https://youtu.be/x|| rest")
    );
    assert_eq!(
        drop_si("||run `npm i` then https://youtu.be/x?si=A||").as_deref(),
        Some("||run `npm i` then https://youtu.be/x||")
    );
    assert_eq!(
        drop_si("||https://a.com/?si=1||https://b.com/?si=2").as_deref(),
        Some("||https://a.com/||https://b.com/")
    );
    assert_eq!(
        drop_si("**bold https://youtu.be/x?si=A**text").as_deref(),
        Some("**bold https://youtu.be/x**text")
    );
}

#[test]
fn rewrite_urls_keeps_delimiters_that_belong_to_the_url() {
    // No span is open, so underscores, tildes and stars stay part of the URL.
    assert_eq!(
        drop_si("https://github.com/a/b/blob/main/__init__.py?si=A").as_deref(),
        Some("https://github.com/a/b/blob/main/__init__.py")
    );
    assert_eq!(
        drop_si("https://example.com/~user/a_b*?si=A").as_deref(),
        Some("https://example.com/~user/a_b*")
    );
    // A word-internal `_` before the URL opens no italics: the trailing `_` is in the value.
    assert_eq!(
        drop_si("my_var https://youtu.be/x?si=Ab_").as_deref(),
        Some("my_var https://youtu.be/x")
    );
    // Balanced spans before the URL are closed.
    assert_eq!(
        drop_si("||a|| **b** https://youtu.be/x?q=1**&si=2").as_deref(),
        Some("||a|| **b** https://youtu.be/x?q=1**")
    );
}

#[test]
fn rewrite_urls_leaves_code_and_unchanged_text_alone() {
    assert_eq!(drop_si("`https://youtu.be/x?si=A`"), None);
    assert_eq!(drop_si("||https://youtu.be/x||"), None);
    assert_eq!(drop_si("no links here || ** __"), None);
}

#[test]
fn transform_segments_hands_out_code_spans_with_their_tick_count() {
    let mut spans = Vec::new();
    let out = transform_segments(
        "a `b` c ``d`e`` f",
        |plain| plain.to_uppercase(),
        |span, ticks| {
            spans.push((span.to_owned(), ticks));
            span.to_owned()
        },
    );
    assert_eq!(out, "A `b` C ``d`e`` F");
    assert_eq!(spans, vec![("`b`".to_owned(), 1), ("``d`e``".to_owned(), 2)]);
}
