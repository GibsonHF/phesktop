use std::sync::{Arc, PoisonError};

use phencord_common::PhencordConfig;

use super::api_message_hooks::{MAX_TRACKED_MESSAGES, MESSAGE_UPDATER_STATE};
use super::api_notices_badges::CONTEXT_MENU_STATE;
use super::locks::{MAX_NOTICES_QUEUE, read_lock};
use super::tests_core::{TEST_LOCK, find_plugin};
use super::*;
use crate::plugins::api::PluginContext;

#[test]
fn api_registries_stay_strictly_lazy_and_clean_up_on_disable() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let list = plugins();
    let cfg = PhencordConfig::default();

    // AccessGate lifecycle
    let gate = find_plugin(&list, "_core/accessGate");
    let g_ctx = PluginContext::new(gate.spec(), &cfg);
    gate.on_enable(&g_ctx);
    assert!(is_access_gate_active());
    gate.on_disable(&g_ctx);
    assert!(!is_access_gate_active());

    // ConcatenatedComponentExtractor lifecycle
    let ext = find_plugin(&list, "_core/concatenatedComponentExtractor");
    let ext_ctx = PluginContext::new(ext.spec(), &cfg);
    ext.on_disable(&ext_ctx);
    assert!(list_extracted_components().is_empty());
    ext.on_enable(&ext_ctx);
    assert!(get_extracted_component("ColorPicker").is_some());
    assert!(register_extracted_component("CustomWidget", "ui.custom"));
    assert!(get_extracted_component("CustomWidget").is_some());
    ext.on_disable(&ext_ctx);
    assert!(list_extracted_components().is_empty());

    // BadgeAPI lifecycle
    let badges = find_plugin(&list, "_api/badges");
    let b_ctx = PluginContext::new(badges.spec(), &cfg);
    badges.on_disable(&b_ctx);
    assert!(!register_badge(UserBadge {
        id: "b1".to_owned(),
        plugin_id: "test".to_owned(),
        description: "Donor".to_owned(),
        icon_url: None,
        link: None,
        position: BadgePosition::Start,
        target_user_id: Some("42".to_owned()),
    }));
    badges.on_enable(&b_ctx);
    assert!(register_badge(UserBadge {
        id: "b1".to_owned(),
        plugin_id: "test".to_owned(),
        description: "Donor".to_owned(),
        icon_url: None,
        link: None,
        position: BadgePosition::Start,
        target_user_id: Some("42".to_owned()),
    }));
    assert_eq!(badges_for_user("42").len(), 1);
    assert!(badges_for_user("99").is_empty());
    badges.on_disable(&b_ctx);
    assert!(badges_for_user("42").is_empty());

    // ContextMenuAPI lifecycle
    let cm = find_plugin(&list, "_api/contextMenu");
    let cm_ctx = PluginContext::new(cm.spec(), &cfg);
    cm.on_enable(&cm_ctx);
    assert!(add_context_menu_patch(ContextMenuItem {
        id: "copy-id".to_owned(),
        plugin_id: "test".to_owned(),
        nav_id: "user-context".to_owned(),
        label: "Copy ID".to_owned(),
        danger: false,
        priority: 10,
    }));
    assert_eq!(context_menu_items("user-context").len(), 1);
    cm.on_disable(&cm_ctx);
    assert!(context_menu_items("user-context").is_empty());

    // ChatInputButtonAPI lifecycle
    let cb = find_plugin(&list, "_api/chatButtons");
    let cb_ctx = PluginContext::new(cb.spec(), &cfg);
    cb.on_disable(&cb_ctx);
    assert!(!register_chat_input_button(ChatInputButton {
        id: "silent".to_owned(),
        plugin_id: "silentMessageToggle".to_owned(),
        tooltip: "Silent".to_owned(),
        icon_name: "bell-off".to_owned(),
        order: 1,
    }));
    cb.on_enable(&cb_ctx);
    assert!(register_chat_input_button(ChatInputButton {
        id: "silent".to_owned(),
        plugin_id: "silentMessageToggle".to_owned(),
        tooltip: "Silent".to_owned(),
        icon_name: "bell-off".to_owned(),
        order: 1,
    }));
    assert_eq!(chat_input_buttons().len(), 1);
    cb.on_disable(&cb_ctx);
    assert!(chat_input_buttons().is_empty());

    // CommandsAPI lifecycle & outgoing dispatch
    let commands = find_plugin(&list, "_api/commands");
    let cmd_ctx = PluginContext::new(commands.spec(), &cfg);
    commands.on_disable(&cmd_ctx);
    assert!(!register_command(
        CommandSpec {
            name: "ping".to_owned(),
            plugin_id: "test".to_owned(),
            description: "pong".to_owned(),
            options: Vec::new(),
        },
        Arc::new(|_| Some("pong".to_owned())),
    ));
    commands.on_enable(&cmd_ctx);
    assert!(register_command(
        CommandSpec {
            name: "shrug".to_owned(),
            plugin_id: "test".to_owned(),
            description: "append shrug".to_owned(),
            options: Vec::new(),
        },
        Arc::new(|args| Some(format!("{args} ¯\\_(ツ)_/¯").trim().to_owned())),
    ));
    let mut msg = serde_json::json!({ "content": "/shrug hello" });
    assert!(commands.on_outgoing_message(&mut msg, &cmd_ctx));
    assert_eq!(msg["content"].as_str(), Some("hello ¯\\_(ツ)_/¯"));
    commands.on_disable(&cmd_ctx);
    assert!(list_commands().is_empty());

    // NoticesAPI lifecycle
    let notices = find_plugin(&list, "_api/notices");
    let n_ctx = PluginContext::new(notices.spec(), &cfg);
    notices.on_enable(&n_ctx);
    let nid = push_notice("test", NoticeType::Info, "Hello", Some("OK"), true)
        .expect("notice should enqueue while enabled");
    assert_eq!(pending_notice_count(), 1);
    assert_eq!(current_notice().map(|n| n.id), Some(nid));
    assert!(dismiss_notice(nid));
    notices.on_disable(&n_ctx);
    assert!(push_notice("test", NoticeType::Info, "Ignored", None, false).is_none());

    // DynamicImageModalAPI lifecycle & aspect-ratio resolution
    let dim = find_plugin(&list, "_api/dynamicImageModalApi");
    let dim_ctx = PluginContext::new(dim.spec(), &cfg);
    dim.on_enable(&dim_ctx);
    let modal = DynamicImageModalSpec {
        url: "https://example.com/a.png".to_owned(),
        proxy_url: None,
        width: Some(400),
        height: None,
        alt: None,
    };
    assert!(open_dynamic_image_modal(modal.clone()));
    assert!(last_dynamic_image_modal().is_some());
    let dims = resolve_dynamic_image_dimensions(&modal, 1600, 800).expect("dims");
    assert_eq!(dims, ResolvedImageDimensions { width: 400, height: 200 });
    dim.on_disable(&dim_ctx);
    assert!(last_dynamic_image_modal().is_none());

    // MemberListDecoratorsAPI, MessageAccessoriesAPI, MessageDecorationsAPI
    let mld = find_plugin(&list, "_api/memberListDecorators");
    let mld_ctx = PluginContext::new(mld.spec(), &cfg);
    mld.on_enable(&mld_ctx);
    assert!(register_member_list_decorator(MemberListDecorator {
        id: "platform".to_owned(),
        plugin_id: "platformIndicators".to_owned(),
        label: "Desktop".to_owned(),
        priority: 1,
        show_in_guilds: true,
        show_in_dms: false,
    }));
    assert_eq!(member_list_decorators(false).len(), 1);
    assert!(member_list_decorators(true).is_empty());
    mld.on_disable(&mld_ctx);
    assert!(member_list_decorators(false).is_empty());

    let acc = find_plugin(&list, "_api/messageAccessories");
    let acc_ctx = PluginContext::new(acc.spec(), &cfg);
    acc.on_enable(&acc_ctx);
    assert!(register_message_accessory(MessageAccessory {
        id: "translate".to_owned(),
        plugin_id: "translate".to_owned(),
        position: 0,
        label: "Translation".to_owned(),
    }));
    assert_eq!(message_accessories().len(), 1);
    acc.on_disable(&acc_ctx);
    assert!(message_accessories().is_empty());

    let dec = find_plugin(&list, "_api/messageDecorations");
    let dec_ctx = PluginContext::new(dec.spec(), &cfg);
    dec.on_enable(&dec_ctx);
    assert!(register_message_decoration(MessageDecoration {
        id: "pronouns".to_owned(),
        plugin_id: "pronoundb".to_owned(),
        label: "they/them".to_owned(),
        priority: 0,
    }));
    assert_eq!(message_decorations().len(), 1);
    dec.on_disable(&dec_ctx);
    assert!(message_decorations().is_empty());

    // MessageEventsAPI lifecycle
    let events = find_plugin(&list, "_api/messageEvents");
    let e_ctx = PluginContext::new(events.spec(), &cfg);
    events.on_enable(&e_ctx);
    assert!(add_message_pre_edit_listener(
        "upper",
        Arc::new(|s| {
            *s = s.to_uppercase();
            true
        }),
    ));
    let mut edit = "hello".to_owned();
    assert!(events.on_edit_message(&mut edit, &e_ctx));
    assert_eq!(edit, "HELLO");
    events.on_disable(&e_ctx);
    let mut edit2 = "hello".to_owned();
    assert!(!events.on_edit_message(&mut edit2, &e_ctx));

    // MessagePopoverAPI, MessageUpdaterAPI, ServerListAPI, UserSettingsAPI
    let pop = find_plugin(&list, "_api/messagePopover");
    let pop_ctx = PluginContext::new(pop.spec(), &cfg);
    pop.on_enable(&pop_ctx);
    assert!(register_message_popover_button(MessagePopoverButton {
        id: "raw".to_owned(),
        plugin_id: "viewRaw".to_owned(),
        label: "View Raw".to_owned(),
        icon_name: "code".to_owned(),
        priority: 5,
    }));
    assert_eq!(message_popover_buttons().len(), 1);
    pop.on_disable(&pop_ctx);
    assert!(message_popover_buttons().is_empty());

    let upd = find_plugin(&list, "_api/messageUpdater");
    let upd_ctx = PluginContext::new(upd.spec(), &cfg);
    upd.on_enable(&upd_ctx);
    assert_eq!(request_message_update("c1", "m1"), Some(1));
    assert_eq!(message_update_revision("c1", "m1"), 1);
    assert_eq!(take_pending_message_updates(), vec![("c1".to_owned(), "m1".to_owned())]);
    upd.on_disable(&upd_ctx);
    assert_eq!(message_update_revision("c1", "m1"), 0);

    let sl = find_plugin(&list, "_api/serverList");
    let sl_ctx = PluginContext::new(sl.spec(), &cfg);
    sl.on_enable(&sl_ctx);
    assert!(add_server_list_element(ServerListElement {
        id: "unread".to_owned(),
        plugin_id: "serverListIndicators".to_owned(),
        position: ServerListRenderPosition::Above,
        label: "3 online".to_owned(),
        priority: 0,
    }));
    assert_eq!(server_list_elements(ServerListRenderPosition::Above).len(), 1);
    sl.on_disable(&sl_ctx);
    assert!(server_list_elements(ServerListRenderPosition::Above).is_empty());

    let us = find_plugin(&list, "_api/userSettings");
    let us_ctx = PluginContext::new(us.spec(), &cfg);
    us.on_enable(&us_ctx);
    assert!(set_user_setting("textAndImages", "inlineEmbedMedia", serde_json::json!(true)));
    assert_eq!(
        get_user_setting("textAndImages", "inlineEmbedMedia"),
        Some(serde_json::json!(true))
    );
    assert_eq!(list_user_settings_in_group("textAndImages").len(), 1);
    us.on_disable(&us_ctx);
    assert!(get_user_setting("textAndImages", "inlineEmbedMedia").is_none());

    // SupportHelper: the report comes from the copy button, a typed command stays a plain message.
    let support = find_plugin(&list, "_core/supportHelper");
    let s_ctx = PluginContext::new(support.spec(), &cfg);
    support.on_enable(&s_ctx);
    assert!(support_diagnostics_snapshot().active);
    assert!(support_debug_report(&cfg).contains("Phencord Debug Info"));
    let mut dbg_msg = serde_json::json!({ "content": "/vencord-debug" });
    assert!(!support.on_outgoing_message(&mut dbg_msg, &s_ctx));
    assert_eq!(dbg_msg["content"], "/vencord-debug");
    support.on_disable(&s_ctx);
    assert!(!support_diagnostics_snapshot().active);
}

#[test]
fn message_updater_bounds_tracked_messages_and_evicts_oldest() {
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let list = plugins();
    let cfg = PhencordConfig::default();
    let upd = find_plugin(&list, "_api/messageUpdater");
    let upd_ctx = PluginContext::new(upd.spec(), &cfg);

    upd.on_disable(&upd_ctx);
    upd.on_enable(&upd_ctx);

    let extra = 16usize;
    for i in 0..(MAX_TRACKED_MESSAGES + extra) {
        let mid = format!("msg_{i}");
        assert_eq!(request_message_update("chan_1", &mid), Some(1));
    }

    {
        let st = read_lock(&MESSAGE_UPDATER_STATE);
        assert_eq!(st.revisions.len(), MAX_TRACKED_MESSAGES);
        assert_eq!(st.order.len(), MAX_TRACKED_MESSAGES);
        assert_eq!(st.pending.len(), MAX_TRACKED_MESSAGES);
    }

    // Oldest entries were evicted; newest entries remain tracked.
    for i in 0..extra {
        assert_eq!(message_update_revision("chan_1", &format!("msg_{i}")), 0);
    }
    assert_eq!(
        message_update_revision("chan_1", &format!("msg_{}", MAX_TRACKED_MESSAGES + extra - 1)),
        1
    );

    let pending = take_pending_message_updates();
    assert_eq!(pending.len(), MAX_TRACKED_MESSAGES);

    upd.on_disable(&upd_ctx);
    {
        let st = read_lock(&MESSAGE_UPDATER_STATE);
        assert!(st.revisions.is_empty());
        assert!(st.order.is_empty());
        assert!(st.pending.is_empty());
    }
}

#[test]
fn api_caps_dimension_clamping_key_pruning_and_path_redaction() {
    // Required `_api/*` plugins are also initialized by `init_at_boot` under `THEME_TEST_LOCK`.
    let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let list = plugins();
    let cfg = PhencordConfig::default();

    // Dimension overflow clamps safely to u32::MAX instead of wrapping.
    let huge = DynamicImageModalSpec {
        url: "https://example.com/huge.png".to_owned(),
        proxy_url: None,
        width: Some(u32::MAX),
        height: None,
        alt: None,
    };
    let dims = resolve_dynamic_image_dimensions(&huge, 1, 100).expect("clamped dims");
    assert_eq!(dims.height, u32::MAX);

    // Notices queue is capped at MAX_NOTICES_QUEUE (64).
    let notices = find_plugin(&list, "_api/notices");
    let n_ctx = PluginContext::new(notices.spec(), &cfg);
    notices.on_enable(&n_ctx);
    for i in 0..100 {
        assert!(push_notice("test", NoticeType::Info, &format!("msg-{i}"), None, false).is_some());
    }
    assert_eq!(pending_notice_count(), MAX_NOTICES_QUEUE);
    notices.on_disable(&n_ctx);

    // ContextMenuAPI prunes empty nav_id buckets on remove.
    let cm = find_plugin(&list, "_api/contextMenu");
    let cm_ctx = PluginContext::new(cm.spec(), &cfg);
    cm.on_enable(&cm_ctx);
    assert!(add_context_menu_patch(ContextMenuItem {
        id: "item-1".to_owned(),
        plugin_id: "test".to_owned(),
        nav_id: "ephemeral-nav".to_owned(),
        label: "Click".to_owned(),
        danger: false,
        priority: 0,
    }));
    assert!(remove_context_menu_patch("ephemeral-nav", "item-1"));
    assert!(!read_lock(&CONTEXT_MENU_STATE).items.contains_key("ephemeral-nav"));
    cm.on_disable(&cm_ctx);

    // SupportHelper redacts local user home paths on Unix and Windows.
    assert_eq!(
        redact_local_paths("Loaded /Users/alice/phencord/theme.css and /home/bob/.config"),
        "Loaded <home>/phencord/theme.css and <home>/.config"
    );
    assert_eq!(
        redact_local_paths(r"Path C:\Users\eve\AppData\Roaming\phencord"),
        r"Path <home>\AppData\Roaming\phencord"
    );
    // Non-ASCII folder names right after the drive and inside the home path.
    assert_eq!(
        redact_local_paths(r"D:\Документы\тема.css and C:\Users\Иван\AppData"),
        r"D:\Документы\тема.css and <home>\AppData"
    );
    assert_eq!(redact_local_paths(r"C:\Us€"), r"C:\Us€");
}
