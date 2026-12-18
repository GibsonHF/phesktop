//! Edge-case and end-to-end `on_ui_text` tests for `IrcColors`: label-equality checks, compact
//! attachment replies, `@`-prefixed display names in quiet vs ping replies, one-shot relayout
//! triggers, and `MAX_AT_NAMES` bounding.

use phencord_common::PhencordConfig;

use super::irc_match::{hash_name, name_in, NameIn, DISPLAY_NAME_COMPONENT};
use super::irc_reply_state::{self, ReplyAtState, MAX_AT_NAMES};
use super::tests_irc::{
    body_el_divs, header_divs, irc_colors, match_name, msg_path, DivFrame, MSG_ROW_PREFIX,
};
use super::user_colors::irc_color_for_user;
use crate::plugins::api::{PluginContext, TextContext};
use crate::ui_tap::{refresh_tests, with_test_ui_text};

#[test]
fn irc_colors_rejects_mismatched_labels_and_non_member_display_name_paths() {
    let ch = Some(130000000000000002);
    let msg = Some(1582032613399330907);
    let plain_ctx = TextContext::default();

    // Cozy and compact header candidates: exact header_divs("Bob") with a different text fails.
    let cozy = msg_path(&[Some("el"), Some("el")]);
    assert_eq!(match_name("1:22 PM", &cozy, plain_ctx, &header_divs("Bob"), msg, ch), None);
    let compact = msg_path(&[Some("message-content-1582025063652130870"), Some("el"), Some("el")]);
    assert_eq!(match_name("1:22 PM", &compact, plain_ctx, &header_divs("Ally"), msg, ch), None);

    // Reply author candidate: exact is_reply_author + body_el_divs("@Ally") with different text fails.
    let direct_body_el = msg_path(&[Some("el")]);
    let reply_ctx = TextContext {
        is_reply_author: true,
        ..TextContext::default()
    };
    assert_eq!(
        match_name("Does anyone know?", &direct_body_el, reply_ctx, &body_el_divs("@Ally"), msg, ch),
        None
    );
    // Compact attachment-only reply author at ordinal 2 matches when label == text.
    let compact_reply_ctx = TextContext {
        div_ordinal: 2,
        text_ordinal: 1,
        is_reply_author: true,
        member_avatar_label_len: 0,
    };
    assert_eq!(
        match_name("Erin", &direct_body_el, compact_reply_ctx, &body_el_divs("Erin"), msg, ch),
        Some(NameIn::Reply(ch))
    );

    // Slash invoker candidate: div_ordinal == 2 + body_el_divs("Server Tag: LAB") with text "LAB" fails.
    let cmd_path = msg_path(&[Some("executed-command-line-1582032613399330898"), Some("el")]);
    let invoker_ctx = TextContext {
        div_ordinal: 2,
        ..TextContext::default()
    };
    assert_eq!(
        match_name("LAB", &cmd_path, invoker_ctx, &body_el_divs("Server Tag: LAB"), msg, ch),
        None
    );

    // Thread-card candidate: thread-card-bottom/el labelled "Ally" with text "3m ago" fails.
    let thread_author = msg_path(&[Some("el"), Some("thread-card-bottom"), Some("el")]);
    let thread_divs = [
        (Some("el"), Some("Ally")),
        (Some("thread-card-bottom"), None),
        (Some("el"), Some("Thread Lab thread 3 Messages ›")),
        (Some("el"), None),
    ];
    assert_eq!(match_name("3m ago", &thread_author, plain_ctx, &thread_divs, msg, ch), None);

    // Nitro DisplayName/name: even when a `member` Div exists in the stack, `member` must sit
    // within 4 segments above `DisplayName` in `id_path`.
    let display_name_divs = [
        (Some("name"), Some("Member 22")),
        (Some("mh.0.kmember-list-rows"), Some("Member 22")),
        (Some("member"), Some("member22 Member 22")),
    ];
    let member_ctx = TextContext {
        text_ordinal: 1,
        member_avatar_label_len: "member22".len(),
        ..TextContext::default()
    };
    let no_member_path = [Some("msg"), Some("el"), Some(DISPLAY_NAME_COMPONENT), Some("name")];
    assert_eq!(
        match_name("Member 22", &no_member_path, member_ctx, &display_name_divs, None, None),
        None
    );
    let too_far_member_path = [
        Some("member"),
        Some("a"),
        Some("b"),
        Some("c"),
        Some("d"),
        Some("e"),
        Some(DISPLAY_NAME_COMPONENT),
        Some("name"),
    ];
    assert_eq!(
        match_name("Member 22", &too_far_member_path, member_ctx, &display_name_divs, None, None),
        None
    );
    // Valid DisplayName/name path inside member list must still reject when `name`'s label != text
    // (catches M5: `"Member"` passes `member_label_matches_name` on `"member22 Member 22"`, so
    // only the `name` label equality check rejects it).
    let valid_display_name_path = [
        Some("el"),
        Some("{}/reveal"),
        Some("member"),
        Some("mh.0.kmember-list-rows"),
        Some(""),
        Some(DISPLAY_NAME_COMPONENT),
        Some("name"),
    ];
    assert_eq!(
        match_name("Member 2", &valid_display_name_path, member_ctx, &display_name_divs, None, None),
        None
    );
    assert_eq!(
        match_name("Member", &valid_display_name_path, member_ctx, &display_name_divs, None, None),
        None
    );
}

#[test]
fn reply_at_stripping_preserves_at_prefixed_display_names_and_enforces_cap() {
    let mut state = ReplyAtState::default();
    let cfg = PhencordConfig::default();
    let plugin = irc_colors();
    let pctx = PluginContext::new(plugin.spec(), &cfg);
    let ch = Some(130000000000000002);

    // Before "@home" is observed, leading "@" is stripped; once observed via READY/GUILD_CREATE,
    // quiet "@home" keeps "@" while ping "@@home" and "@Ally" still strip one "@".
    assert!(state.should_strip_reply_at("@home"));
    state.on_gateway_event(
        "READY",
        &serde_json::json!({
            "user": {"id": "1", "global_name": "@self", "username": "me"},
            "users": [{"id": "2", "username": "@dm_friend"}],
            "private_channels": [{"recipients": [{"id": "3", "global_name": "@recip"}]}],
            "guilds": [{"members": [{"nick": "@home", "user": {"id": "20", "username": "home"}}]}]
        }),
    );
    for known in ["@self", "@dm_friend", "@recip", "@home"] {
        assert!(!state.should_strip_reply_at(known), "{known} seeded from READY");
    }
    assert!(state.should_strip_reply_at("@@home"));
    assert!(state.should_strip_reply_at("@Ally"));
    assert!(!state.should_strip_reply_at("Ally"));

    assert_eq!(
        irc_color_for_user(hash_name(NameIn::Reply(ch), "@home", state.should_strip_reply_at("@home")), &pctx),
        irc_color_for_user(hash_name(NameIn::Chat(ch), "@home", false), &pctx),
        "quiet reply to @home must match @home's header colour"
    );
    assert_eq!(
        irc_color_for_user(hash_name(NameIn::Reply(ch), "@@home", state.should_strip_reply_at("@@home")), &pctx),
        irc_color_for_user(hash_name(NameIn::Chat(ch), "@home", false), &pctx),
        "ping reply @@home must also match @home's header colour"
    );

    // GUILD_CREATE seeds member nicks and user names; non-READY/GUILD_CREATE events are ignored.
    state.clear();
    assert!(state.should_strip_reply_at("@home"));
    state.on_gateway_event(
        "GUILD_CREATE",
        &serde_json::json!({"members": [{"nick": "@guildnick", "user": {"global_name": "@guilduser"}}]}),
    );
    assert!(!state.should_strip_reply_at("@guildnick"));
    assert!(!state.should_strip_reply_at("@guilduser"));

    // MAX_AT_NAMES cap is enforced (catches A11/G6).
    state.clear();
    for i in 0..MAX_AT_NAMES {
        assert!(state.record_at_name(&format!("@u{i}")));
    }
    assert!(!state.record_at_name("@overflow"), "must stop at MAX_AT_NAMES");
    assert!(state.should_strip_reply_at("@overflow"), "overflow name not stored");
}

#[test]
fn irc_colors_on_ui_text_remembers_at_names_refreshes_once_and_never_learns_from_replies() {
    let _gw = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _tap = refresh_tests::setup(Some(true), Some(true));
    refresh_tests::set_main_window(0x1000);

    let plugin = irc_colors();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    plugin.on_disable(&ctx);

    let chat_path: Vec<(Option<&str>, Option<u64>)> = vec![
        (Some("chat-rows"), Some(130000000000000002)),
        (Some("msg"), Some(1581978801024270378)),
        (Some("{}/reveal"), None),
        (Some("el"), None),
        (Some("el"), None),
        (Some("el"), None),
    ];
    let reply_path: Vec<(Option<&str>, Option<u64>)> = vec![
        (Some("chat-rows"), Some(130000000000000002)),
        (Some("msg"), Some(1581978801024270379)),
        (Some("{}/reveal"), None),
        (Some("el"), None),
        (Some("el"), None),
    ];
    let member_path: Vec<(Option<&str>, Option<u64>)> = vec![
        (Some("el"), None),
        (Some("{}/reveal"), None),
        (Some("member"), Some(20)),
    ];
    let reply_ctx = TextContext {
        is_reply_author: true,
        ..TextContext::default()
    };

    let run_chat = |name: &str| {
        with_test_ui_text(name, &chat_path, &header_divs(name), TextContext::default(), |t| {
            plugin.on_ui_text(t, &ctx);
        })
    };
    let run_reply = |name: &str| {
        with_test_ui_text(name, &reply_path, &body_el_divs(name), reply_ctx, |t| {
            plugin.on_ui_text(t, &ctx);
        })
    };
    let run_member = |name: &str, row_label: &str, avatar_len: usize| {
        let mctx = TextContext {
            text_ordinal: 1,
            member_avatar_label_len: avatar_len,
            ..TextContext::default()
        };
        with_test_ui_text(name, &member_path, &[(Some("member"), Some(row_label))], mctx, |t| {
            plugin.on_ui_text(t, &ctx);
        })
    };

    // 1. Reply author "@Ally" strips '@' to match "Ally"'s header, never inserts into at_names
    // (catches G10), and never triggers a refresh.
    let ally_header = run_chat("Ally");
    assert_eq!(refresh_tests::posts(), 0, "non-@ chat name triggers no refresh");
    let ally_reply_1 = run_reply("@Ally");
    assert_eq!(ally_reply_1, ally_header);
    assert_eq!(refresh_tests::posts(), 0, "reply bar triggers no refresh");
    let ally_reply_2 = run_reply("@Ally");
    assert_eq!(ally_reply_2, ally_header, "reply must never insert @Ally into at_names");

    // 2. First "@home" in Chat triggers exactly 1 refresh (catches G1/A8, G3/A6); second render
    // after delivering triggers 0 (catches G2 relayout storm).
    let home_header = run_chat("@home");
    let plain_home = run_chat("home");
    assert_ne!(home_header, plain_home);
    assert_eq!(refresh_tests::posts(), 1, "first @-name in Chat triggers one-shot refresh");
    refresh_tests::deliver();
    let _ = run_chat("@home");
    assert_eq!(refresh_tests::posts(), 1, "second render of @home must not re-request refresh");

    // 3. Quiet reply "@home" and ping reply "@@home" both get "@home"'s colour via
    // should_strip_reply_at (catches A5).
    assert_eq!(run_reply("@home"), home_header, "quiet reply @home must keep '@'");
    assert_eq!(run_reply("@@home"), home_header, "ping reply @@home must strip one '@'");

    // 4. First "@mem" in MemberList triggers 1 refresh and remembers it (catches G9/A7); second
    // render after delivering triggers 0 (catches G2).
    let _ = run_member("@mem", "mem_user @mem", "mem_user".len());
    assert_eq!(refresh_tests::posts(), 2, "first @-name in MemberList triggers one-shot refresh");
    refresh_tests::deliver();
    let _ = run_member("@mem", "mem_user @mem", "mem_user".len());
    assert_eq!(refresh_tests::posts(), 2, "second render of @mem must not re-request refresh");
    let mem_header = run_chat("@mem");
    assert_eq!(run_reply("@mem"), mem_header, "quiet reply @mem uses name learned from MemberList");

    // 5. Gateway READY and GUILD_CREATE seed at_names without needing a UI sighting; disable clears.
    plugin.on_disable(&ctx);
    plugin.on_gateway_event(
        "READY",
        &serde_json::json!({"users": [{"username": "@ready_user"}]}),
        &ctx,
    );
    plugin.on_gateway_event(
        "GUILD_CREATE",
        &serde_json::json!({"members": [{"nick": "@guild_user"}]}),
        &ctx,
    );
    assert!(!irc_reply_state::should_strip_reply_at("@ready_user"));
    assert!(!irc_reply_state::should_strip_reply_at("@guild_user"));
    // Overflow past MAX_AT_NAMES returns false without posting a refresh.
    for i in 0..MAX_AT_NAMES {
        let _ = irc_reply_state::remember_at_name(&format!("@cap{i}"));
    }
    let posts_before = refresh_tests::posts();
    let _ = run_chat("@over_cap");
    assert_eq!(refresh_tests::posts(), posts_before);
    assert!(irc_reply_state::should_strip_reply_at("@over_cap"));

    plugin.on_disable(&ctx);
    assert!(irc_reply_state::should_strip_reply_at("@ready_user"));
}

#[test]
fn irc_colors_skips_div_walks_for_non_candidates() {
    struct NoWalk(&'static str);
    impl Iterator for NoWalk {
        type Item = DivFrame<'static>;
        fn next(&mut self) -> Option<Self::Item> {
            panic!("must not walk Div stack for {}", self.0);
        }
    }
    let direct_body_el = msg_path(&[Some("el")]);
    let mention = msg_path(&[Some("message-content-1"), Some("chat-row-1"), Some("{}/text")]);
    let cmd_path = msg_path(&[Some("executed-command-line-1"), Some("el")]);
    let member_row = [Some("el"), Some("{}/reveal"), Some("member")];
    let member_status = [Some("el"), Some("{}/reveal"), Some("member"), Some("el")];
    let cases: [(&str, &[Option<&str>], TextContext); 7] = [
        ("Click me", &direct_body_el, TextContext::default()),
        ("Does anyone know how the lab works?", &direct_body_el, TextContext::default()),
        ("@LabNick", &mention, TextContext::default()),
        ("roll", &cmd_path, TextContext { div_ordinal: 3, ..TextContext::default() }),
        ("APP", &member_row, TextContext { text_ordinal: 2, ..TextContext::default() }),
        ("Sharing their screen", &member_status, TextContext::default()),
        ("Body text", MSG_ROW_PREFIX, TextContext::default()),
    ];
    for (text, path, ctx) in cases {
        let got = name_in(
            text,
            path.iter().copied(),
            ctx,
            NoWalk(text),
            || panic!("must not scan msg id for {text}"),
            || panic!("must not scan chat-rows for {text}"),
        );
        assert_eq!(got, None, "{text}");
    }
}
