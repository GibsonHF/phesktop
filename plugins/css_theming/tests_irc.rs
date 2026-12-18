use phencord_common::PhencordConfig;

use super::irc_match::{
    hash_name, member_label_matches_name, name_in, NameIn, DISPLAY_NAME_COMPONENT,
};
use super::plugins;
use super::user_colors::{irc_color_for_user, is_dm, MAX_DM_CHANNELS};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, TextContext, UiTarget};

pub(super) fn irc_colors() -> Box<dyn NativePlugin> {
    plugins()
        .into_iter()
        .find(|p| p.spec().id == "ircColors")
        .expect("ircColors is in the css_theming batch")
}

#[test]
fn irc_colors_hooks_the_ui_tap_and_the_gateway() {
    let plugin = irc_colors();
    let caps = plugin.spec().capabilities;
    assert!(caps.contains(HookCaps::UI) && caps.contains(HookCaps::GATEWAY));
    assert_eq!(
        plugin.ui_text_scopes(),
        &[UiTarget::Id("msg"), UiTarget::Id("member")]
    );
}

#[test]
fn irc_colors_settings_apply_without_a_restart() {
    // `on_ui_text` reads every setting for each name it colours, and a changed setting lays the
    // window out again, so the settings window must not ask for a restart.
    let plugin = irc_colors();
    for setting in plugin.spec().settings {
        assert!(!setting.requires_restart, "{}", setting.key);
    }
}

/// Real `GlobalElementId` path prefix of a message row inside `#general` (`tree-general-bottom.json`).
pub(super) const MSG_ROW_PREFIX: &[Option<&str>] = &[
    Some("chat-rows"),
    Some("chat-item"),
    None, // view:3v310
    Some("msg"),
    Some("chat-visit-{}"),
    Some("discord_desktop_message_row::chat::row_body::Lowered"),
    Some("{}/reveal"),
    Some("el"), // el#BODY
];

pub(super) fn msg_path(tail: &[Option<&'static str>]) -> Vec<Option<&'static str>> {
    MSG_ROW_PREFIX.iter().chain(tail).copied().collect()
}

pub(super) type DivFrame<'a> = (Option<&'a str>, Option<&'a str>);

/// Real cozy/compact header author `Div` stack (nearest-first): two unnamed `Div`s inside
/// labelled `el#NAME`, then unnamed wrapper(s), then unlabelled `el#BODY`.
pub(super) fn header_divs(name: &str) -> [DivFrame<'_>; 5] {
    [
        (None, None),
        (None, None),
        (Some("el"), Some(name)),
        (None, None),
        (Some("el"), None),
    ]
}

/// Direct text inside a labelled `el` immediately under unlabelled `el#BODY`.
pub(super) fn body_el_divs(label: &str) -> [DivFrame<'_>; 2] {
    [(Some("el"), Some(label)), (Some("el"), None)]
}

pub(super) fn match_name<'a>(
    text: &str,
    path: &[Option<&'a str>],
    ctx: TextContext,
    divs: &[DivFrame<'a>],
    message: Option<u64>,
    channel: Option<u64>,
) -> Option<NameIn> {
    name_in(
        text,
        path.iter().copied(),
        ctx,
        divs.iter().copied(),
        || message,
        || channel,
    )
}

#[test]
fn irc_colors_matches_cozy_and_compact_header_author_names() {
    let ch = Some(130000000000000002);
    let dm = Some(170000000000000001);
    let ctx = TextContext::default();

    // Cozy header: .../{}/reveal/el/el/el
    let cozy = msg_path(&[Some("el"), Some("el")]);
    assert_eq!(
        match_name("Bob", &cozy, ctx, &header_divs("Bob"), Some(1581899766378266673), ch),
        Some(NameIn::Chat(ch))
    );
    assert_eq!(
        match_name("helperbot", &cozy, ctx, &header_divs("helperbot"), Some(1581929965367066700), ch),
        Some(NameIn::Chat(ch))
    );
    assert_eq!(
        match_name("Alice", &cozy, ctx, &header_divs("Alice"), Some(1582019821317390405), dm),
        Some(NameIn::Chat(dm))
    );

    // Compact header (`c01-compact-general.txt`, `c02-compact-up.txt`):
    // .../{}/reveal/el/message-content-<id>/el/el with two unnamed Divs under el#NAME.
    let compact = msg_path(&[Some("message-content-1582025063652130870"), Some("el"), Some("el")]);
    let compact_divs = [(None, None), (None, None), (Some("el"), Some("Ally")), (None, None), (None, None), (Some("el"), None)];
    assert_eq!(match_name("Ally", &compact, ctx, &compact_divs, Some(1582025063652130870), ch), Some(NameIn::Chat(ch)));
    assert_eq!(match_name("LabNick", &compact, ctx, &header_divs("LabNick"), Some(1582007699233570868), ch), Some(NameIn::Chat(ch)));
    // Compact timestamp at the same path has an unlabelled el -> rejected.
    assert_eq!(match_name("1:22 PM", &compact, ctx, &[(Some("el"), None), (None, None), (Some("el"), None)], Some(1582025063652130870), ch), None);
    // Compact mentions (`c01-compact-general.txt` lines 39-43) must never match.
    let compact_mention = msg_path(&[Some("message-content-1581987314916130859"), Some("chat-row-1581987314916130859.1.0.0.r1"), Some("{}/text")]);
    assert_eq!(match_name("@LabNick", &compact_mention, ctx, &[], Some(1581987314916130859), ch), None);
    let compact_word = msg_path(&[Some("message-content-1581987314916130859"), Some("chat-row-1581987314916130859.1.0.0.r1"), Some("{}/text"), Some("{}/word/{}/{}")]);
    assert_eq!(match_name("@LabNick", &compact_word, ctx, &[], Some(1581987314916130859), ch), None);
}

#[test]
fn irc_colors_rejects_forum_op_badge_and_poll_answers() {
    let ch = Some(130000000000000002);
    let forum_ch = Some(1582032613399330902);
    let msg = Some(1582032613399330907);
    let ctx = TextContext::default();
    let cozy = msg_path(&[Some("el"), Some("el")]);
    let compact = msg_path(&[Some("message-content-1582038583504535637"), Some("el"), Some("el")]);

    // Forum OP badge (`f04-forum-post-open.txt`, `tree-forum-op.json`, `tree-compact-forum.json`):
    // sits at .../{}/reveal/el/el/el (cozy) or .../message-content-.../el/el (compact) with 0
    // unnamed Divs below the leaf `el`.
    assert_eq!(match_name("OP", &cozy, ctx, &body_el_divs("OP"), msg, forum_ch), None);
    assert_eq!(
        match_name(
            "OP",
            &compact,
            ctx,
            &[(Some("el"), Some("OP")), (None, None), (Some("el"), None)],
            msg,
            forum_ch,
        ),
        None
    );
    // Forum post author Dave right next to OP still matches in both cozy and compact.
    assert_eq!(
        match_name("Dave", &cozy, ctx, &header_divs("Dave"), msg, forum_ch),
        Some(NameIn::Chat(forum_ch))
    );
    assert_eq!(
        match_name("Dave", &compact, ctx, &header_divs("Dave"), msg, forum_ch),
        Some(NameIn::Chat(forum_ch))
    );

    // Poll answers (`v2-01.txt` lines 19-20, `h01-hover.txt` lines 10-11, `tree-general-bottom2.json`):
    // sit at .../{}/reveal/el/el/el with 1 unnamed Div below leaf `el` and parent `el` labelled
    // `"Poll options"`.
    for answer in ["Apple", "Pear"] {
        let poll_divs = [
            (None, None),
            (Some("el"), Some(answer)),
            (None, None),
            (Some("el"), Some("Poll options")),
            (Some("el"), None),
        ];
        assert_eq!(match_name(answer, &cozy, ctx, &poll_divs, msg, ch), None);
        // Even if a poll option gained a second inner wrapper Div, the labelled `"Poll options"`
        // ancestor still distinguishes it from unlabelled `el#BODY`.
        let poll_two_wrappers = [
            (None, None),
            (None, None),
            (Some("el"), Some(answer)),
            (None, None),
            (Some("el"), Some("Poll options")),
            (Some("el"), None),
        ];
        assert_eq!(match_name(answer, &cozy, ctx, &poll_two_wrappers, msg, ch), None);
    }
    // Poll answer FirstRovingDraw path (`v2-01.txt` lines 12-13) also rejected.
    let roving = msg_path(&[
        Some("el"),
        Some("leyline::gpui_backend::FirstRovingDraw<leyline::gpui_backend::lower_box::{{closure}}::{{closure}}>"),
        Some("el"),
    ]);
    assert_eq!(match_name("Apple", &roving, ctx, &header_divs("Apple"), msg, ch), None);
}

#[test]
fn irc_colors_matches_reply_authors_thread_cards_and_slash_invokers_only() {
    let ch = Some(130000000000000002);
    let msg_id = 1581978801024270378;
    let msg = Some(msg_id);
    let direct_body_el = msg_path(&[Some("el")]);
    let reply_ctx = TextContext {
        is_reply_author: true,
        ..TextContext::default()
    };

    // Ping and silent reply authors (`g01-general.txt` line 36, `r02-replies-bottom.txt` lines 2,5,8).
    let expected_reply = Some(NameIn::Reply(ch));
    assert_eq!(
        match_name("@Ally", &direct_body_el, reply_ctx, &body_el_divs("@Ally"), msg, ch),
        expected_reply
    );
    assert_eq!(
        match_name("Ally", &direct_body_el, reply_ctx, &body_el_divs("Ally"), msg, ch),
        expected_reply
    );
    // Stripping one leading '@' when Discord added it gives ping and non-ping replies the exact
    // header colour, while leaving literal '@' names intact on quiet replies.
    let cfg = PhencordConfig::default();
    let plugin = irc_colors();
    let pctx = PluginContext::new(plugin.spec(), &cfg);
    let reply_place = NameIn::Reply(ch);
    assert_eq!(hash_name(reply_place, "@Ally", true), "Ally");
    assert_eq!(hash_name(reply_place, "Ally", false), "Ally");
    assert_eq!(hash_name(reply_place, "@@home", true), "@home");
    assert_eq!(hash_name(reply_place, "@home", false), "@home");
    assert_eq!(hash_name(NameIn::Chat(ch), "@home", true), "@home");
    assert_eq!(
        irc_color_for_user(hash_name(reply_place, "@Ally", true), &pctx),
        irc_color_for_user(hash_name(NameIn::Chat(ch), "Ally", false), &pctx)
    );

    // Reply excerpts, buttons, poll footer links, and select menus must never match.
    let plain_ctx = TextContext::default();
    for text in [
        "Does anyone know how the lab works?",
        "Click to see attachment",
        "Click me",
        "Docs",
        "Grouped btn",
        "EmptyBtn1",
        "2 votes",
        "Show results",
    ] {
        assert_eq!(
            match_name(text, &direct_body_el, plain_ctx, &body_el_divs(text), msg, ch),
            None
        );
    }
    // Excerpt wrapped in an unnamed Div fails even if is_reply_author were ever mis-set.
    assert_eq!(
        match_name(
            "Does anyone know how the lab works?",
            &direct_body_el,
            reply_ctx,
            &[(None, None), (Some("el"), Some("Does anyone know how the lab works?")), (Some("el"), None)],
            msg,
            ch,
        ),
        None
    );
    let select_path = msg_path(&[None, Some("el")]);
    assert_eq!(match_name("Pick one", &select_path, reply_ctx, &body_el_divs("Pick one"), msg, ch), None);

    // Thread-card last-message author (`t02-thread-open.txt` line 1, `tree-edge-cozy-bottom.json`).
    let thread_author = msg_path(&[Some("el"), Some("thread-card-bottom"), Some("el")]);
    let thread_divs = [
        (Some("el"), Some("Ally")),
        (Some("thread-card-bottom"), None),
        (Some("el"), Some("Thread Lab thread 3 Messages ›")),
        (Some("el"), None),
    ];
    assert_eq!(
        match_name("Ally", &thread_author, plain_ctx, &thread_divs, msg, ch),
        Some(NameIn::Chat(ch))
    );
    let thread_bottom = msg_path(&[Some("el"), Some("thread-card-bottom")]);
    assert_eq!(match_name("Ally again in the thread", &thread_bottom, plain_ctx, &[], msg, ch), None);
    assert_eq!(match_name("3m ago", &thread_bottom, plain_ctx, &[], msg, ch), None);
    assert_eq!(match_name("APP", &thread_bottom, plain_ctx, &[], msg, ch), None);

    // Slash-command invoker (`w01-webhook-system.txt` lines 32-34, `tree-edge3.json`):
    // invoker is ordinal 2, command name "roll" is ordinal 3 (or 4 with a server tag).
    let cmd_path = msg_path(&[Some("executed-command-line-1582032613399330898"), Some("el")]);
    let invoker_ctx = TextContext { div_ordinal: 2, ..TextContext::default() };
    let cmd_name_ctx = TextContext { div_ordinal: 3, ..TextContext::default() };
    assert_eq!(
        match_name("Ally", &cmd_path, invoker_ctx, &body_el_divs("Ally"), msg, ch),
        Some(NameIn::Chat(ch))
    );
    assert_eq!(
        match_name("roll", &cmd_path, cmd_name_ctx, &body_el_divs("roll"), msg, ch),
        None
    );
    assert_eq!(
        match_name("LAB", &cmd_path, cmd_name_ctx, &[(Some("el"), Some("Server Tag: LAB")), (Some("el"), None)], msg, ch),
        None
    );
}

#[test]
fn irc_colors_rejects_embeds_v2_components_server_tags_and_non_messages() {
    let ch = Some(130000000000000002);
    let msg = Some(1581894733213466672);
    let ctx = TextContext::default();
    let embed = msg_path(&[Some("embed-article-1581894733213466672-0"), Some("el"), Some("el")]);
    assert_eq!(match_name("Bot embed", &embed, ctx, &header_divs("Bot embed"), msg, ch), None);
    // Real V2 link button at .../{}/reveal/el/el/el/el (`tree-edge2.json`, label == text).
    let v2_link = msg_path(&[Some("el"), Some("el"), Some("el")]);
    let v2_link_divs = [
        (Some("el"), Some("Link")),
        (Some("el"), None),
        (Some("el"), None),
        (Some("el"), None),
    ];
    assert_eq!(match_name("Link", &v2_link, ctx, &v2_link_divs, msg, ch), None);
    let v2_section = msg_path(&[Some("el"), Some("el"), Some("component-section-flow"), Some("el")]);
    assert_eq!(match_name("Section button", &v2_section, ctx, &body_el_divs("Section button"), msg, ch), None);
    let header_shape = msg_path(&[Some("el"), Some("el")]);
    assert_eq!(match_name("LAB", &header_shape, ctx, &body_el_divs("Server Tag: LAB"), msg, ch), None);
    assert_eq!(match_name("Bob", &header_shape, ctx, &header_divs("Bob"), None, None), None);
    assert_eq!(match_name(" ", &header_shape, ctx, &header_divs(" "), msg, ch), None);
    assert_eq!(match_name("Bob", &[], ctx, &header_divs("Bob"), msg, ch), None);
}

#[test]
fn irc_colors_matches_member_list_whole_name_excludes_bot_tag_and_supports_display_name() {
    let member_row = [Some("el"), Some("{}/reveal"), Some("member")];
    let first_text = |av_len: usize| TextContext {
        text_ordinal: 1,
        member_avatar_label_len: av_len,
        ..TextContext::default()
    };
    let second_text = |av_len: usize| TextContext {
        text_ordinal: 2,
        member_avatar_label_len: av_len,
        ..TextContext::default()
    };

    // Bot named "APPbot": name matches, bot tag "APP" is rejected both by text_ordinal AND by
    // whole-segment matching (even without avatar_label_len or if text_ordinal were 1).
    let appbot_row = "helperbot, Online APPbot App";
    let appbot_divs = [(Some("member"), Some(appbot_row))];
    assert_eq!(
        match_name("APPbot", &member_row, first_text("helperbot, Online".len()), &appbot_divs, None, None),
        Some(NameIn::MemberList)
    );
    assert_eq!(
        match_name("APP", &member_row, second_text("helperbot, Online".len()), &appbot_divs, None, None),
        None
    );
    assert_eq!(
        match_name("APP", &member_row, first_text("helperbot, Online".len()), &appbot_divs, None, None),
        None
    );
    assert!(!member_label_matches_name(appbot_row, "APP", 0));
    assert!(!member_label_matches_name(appbot_row, "bot", "helperbot, Online".len()));
    assert!(!member_label_matches_name(appbot_row, "App", "helperbot, Online".len()));
    assert!(!member_label_matches_name(appbot_row, "Online", "helperbot, Online".len()));
    assert!(!member_label_matches_name(appbot_row, "helperbot", "helperbot, Online".len()));

    // Bot literally named "APP": its name (1st text) is coloured, its bot tag (2nd text) is not.
    let literal_app_divs = [(Some("member"), Some("app_bot, Online APP App"))];
    assert_eq!(
        match_name("APP", &member_row, first_text("app_bot, Online".len()), &literal_app_divs, None, None),
        Some(NameIn::MemberList)
    );
    assert_eq!(
        match_name("APP", &member_row, second_text("app_bot, Online".len()), &literal_app_divs, None, None),
        None
    );

    // Offline multi-word name, voice status, localized row, and fallback without avatar length.
    let dave_row = "dave.owner, Do Not Disturb Dave Sharing their screen (Voice Two) Voice Two";
    assert_eq!(
        match_name("Dave", &member_row, first_text("dave.owner, Do Not Disturb".len()), &[(Some("member"), Some(dave_row))], None, None),
        Some(NameIn::MemberList)
    );
    assert!(!member_label_matches_name(dave_row, "Voice Two", "dave.owner, Do Not Disturb".len()));
    let carol_row = "carol_blocked Carol Blocked";
    assert_eq!(
        match_name("Carol Blocked", &member_row, first_text("carol_blocked".len()), &[(Some("member"), Some(carol_row))], None, None),
        Some(NameIn::MemberList)
    );
    assert!(!member_label_matches_name(carol_row, "Blocked", "carol_blocked".len()));
    assert!(member_label_matches_name("helperbot, В сети APPbot Приложение", "APPbot", "helperbot, В сети".len()));
    assert!(member_label_matches_name("carol_blocked Carol Blocked", "Carol Blocked", 0));

    // Status text under member/el is rejected.
    let member_status = [Some("el"), Some("{}/reveal"), Some("member"), Some("el")];
    assert_eq!(
        match_name("Sharing their screen", &member_status, first_text(26), &[(Some("el"), Some("Sharing their screen (Voice Two)")), (Some("member"), Some(dave_row))], None, None),
        None
    );

    // Nitro display-name style in member list (`y01-styles.txt` line 3, `tree-members.json`):
    // .../member/mh.0.kmember-list-rows.../int.../DisplayName/name
    let display_name_path = [
        Some("el"),
        Some("{}/reveal"),
        Some("member"),
        Some("mh.0.kmember-list-rows.k110000000000000022.kmb-110000000000000022.1.0.0"),
        Some(""),
        Some(DISPLAY_NAME_COMPONENT),
        Some("name"),
    ];
    let display_name_divs = [
        (Some("name"), Some("Member 22")),
        (Some("mh.0.kmember-list-rows.k110000000000000022.kmb-110000000000000022.1.0.0"), Some("Member 22")),
        (Some("member"), Some("member22 Member 22")),
    ];
    assert_eq!(
        match_name("Member 22", &display_name_path, first_text("member22".len()), &display_name_divs, None, None),
        Some(NameIn::MemberList)
    );
    // DisplayName outside member list must not match.
    let chat_display_name = [Some("msg"), Some("el"), Some(DISPLAY_NAME_COMPONENT), Some("name")];
    assert_eq!(
        match_name("Member 22", &chat_display_name, first_text(0), &[(Some("name"), Some("Member 22"))], Some(1), Some(2)),
        None
    );
}

#[test]
fn irc_colors_tracks_dm_channels_from_the_gateway() {
    let _g = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = irc_colors();
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let ready = serde_json::json!({"private_channels": [
        {"id": "170000000000000001", "type": 1},
        {"id": "170000000000000003", "type": 3},
        {"id": "130000000000000002", "type": 0}
    ]});
    plugin.on_gateway_event("READY", &ready, &ctx);
    assert!(is_dm(170_000_000_000_000_001) && is_dm(170_000_000_000_000_003));
    assert!(!is_dm(130_000_000_000_000_002));

    let created = serde_json::json!({"id": "170000000000000009", "type": 1});
    plugin.on_gateway_event("CHANNEL_CREATE", &created, &ctx);
    assert!(is_dm(170_000_000_000_000_009));
    plugin.on_gateway_event("CHANNEL_DELETE", &created, &ctx);
    assert!(!is_dm(170_000_000_000_000_009));

    plugin.on_gateway_event("READY", &serde_json::json!({"private_channels": []}), &ctx);
    assert!(!is_dm(170_000_000_000_000_001));

    // At most MAX_DM_CHANNELS are remembered, and disabling the plugin forgets them.
    let last = 1_000 + MAX_DM_CHANNELS as u64;
    let many: Vec<_> = (1_000..=last)
        .map(|id| serde_json::json!({"id": id.to_string(), "type": 1}))
        .collect();
    plugin.on_gateway_event("READY", &serde_json::json!({ "private_channels": many }), &ctx);
    assert!(is_dm(1_000) && is_dm(last - 1) && !is_dm(last));
    plugin.on_disable(&ctx);
    assert!(!is_dm(1_000));
}
