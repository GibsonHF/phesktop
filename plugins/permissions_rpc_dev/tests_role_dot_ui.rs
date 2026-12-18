//! End-to-end UI tap tests for `BetterRoleDot` (click listener attachment, hex clipboard copy,
//! profile popout gating, and `bothStyles` username colouring).

use phencord_common::PhencordConfig;
use serde_json::json;

use crate::actions::tests::{EnvGuard, ACTIONS_TEST_LOCK};
use crate::plugins::api::{
    take_test_clipboard, HookCaps, NativePlugin, PluginContext, TextContext, UiAction, UiTarget,
};
use crate::theme_hook::rgba_u32_to_hsla;
use crate::ui_tap::{with_test_ui_node, with_test_ui_text, TestNodeSpec, TestPathEntry};

use super::better_role_dot::{
    BetterRoleDotPlugin, HOSTED_ROLES_MSG_ID, PROFILE_ROLES_WITHIN,
};

fn approx_color(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 0.01)
}

#[test]
fn better_role_dot_attaches_click_listener_and_copies_hex_color() {
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = BetterRoleDotPlugin;
    assert!(plugin.spec().capabilities.contains(HookCaps::UI));
    assert!(!plugin.spec().requires_restart);
    for setting in plugin.spec().settings {
        assert!(
            !setting.requires_restart,
            "setting {} hot-reloads live and must not require restart",
            setting.key
        );
    }

    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let outcome = with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::IdPrefix("role-dot-"),
            id_name: Some("role-dot-130000000000000001"),
            id_number: None,
            label: None,
            background_rgb: Some(0x2ecc71),
            own_path: &[],
            around_path: &[TestPathEntry::NamedInt("msg", 130000000000000001)],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(outcome.click_listeners, 1);

    // Transparent / missing background must NOT attach a click listener.
    let no_bg = with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::IdPrefix("role-dot-"),
            id_name: Some("role-dot-130000000000000002"),
            id_number: None,
            label: None,
            background_rgb: None,
            own_path: &[],
            around_path: &[],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(no_bg.click_listeners, 0);

    // Firing the click action copies the exact lowercase `#rrggbb` hex colour.
    let _ = take_test_clipboard();
    plugin.on_ui_action(UiAction::new(1, 0x2ecc71), &ctx);
    assert_eq!(take_test_clipboard().as_deref(), Some("#2ecc71"));

    // Invalid action key or zero colour must not overwrite clipboard.
    plugin.on_ui_action(UiAction::new(99, 0x2ecc71), &ctx);
    assert_eq!(take_test_clipboard(), None);
    plugin.on_ui_action(UiAction::new(1, 0), &ctx);
    assert_eq!(take_test_clipboard(), None);
}

#[test]
fn better_role_dot_gates_profile_popout_and_supports_both_styles() {
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = BetterRoleDotPlugin;
    let mut cfg = PhencordConfig::default();
    let ctx_default = PluginContext::new(plugin.spec(), &cfg);

    // Profile popout role pill is skipped when `copyRoleColorInProfilePopout` is false.
    let popout_off = with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::IdPrefix("pb-role-"),
            id_name: Some("pb-role-1-2-3"),
            id_number: None,
            label: None,
            background_rgb: Some(0x3498db),
            own_path: &[],
            around_path: &[TestPathEntry::Name("pb-roles-list")],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_default),
    );
    assert_eq!(popout_off.click_listeners, 0);

    // Enabling `copyRoleColorInProfilePopout` attaches the click listener in profile popouts.
    cfg.set_plugin_setting("betterRoleDot", "copyRoleColorInProfilePopout", json!(true));
    cfg.set_plugin_setting("betterRoleDot", "bothStyles", json!(true));
    let ctx_on = PluginContext::new(plugin.spec(), &cfg);

    let popout_on = with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::IdPrefix("pb-role-"),
            id_name: Some("pb-role-1-2-3"),
            id_number: None,
            label: None,
            background_rgb: Some(0x3498db),
            own_path: &[],
            around_path: &[TestPathEntry::Name("pb-roles-list")],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    assert_eq!(popout_on.click_listeners, 1);

    // `bothStyles`: recording a role dot inside `msg#42` colours the matching `name` run.
    with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::IdPrefix("role-dot-"),
            id_name: Some("role-dot-42"),
            id_number: None,
            label: None,
            background_rgb: Some(0xe74c3c),
            own_path: &[],
            around_path: &[TestPathEntry::NamedInt("msg", 42)],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    let name_color = with_test_ui_text(
        "Dave",
        &[(Some("msg"), Some(42)), (Some("name"), Some(7))],
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx_on),
    );
    assert!(approx_color(name_color, rgba_u32_to_hsla(0xe74c_3cff)));

    // Message body text (not under `name`) stays untouched.
    let body_color = with_test_ui_text(
        "Hello world",
        &[(Some("msg"), Some(42)), (Some("message-content-42"), None)],
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx_on),
    );
    assert_eq!(body_color, [0.0; 4]);

    // Disabling clears cached message role-dot colours.
    plugin.on_disable(&ctx_on);
    let cleared = with_test_ui_text(
        "Dave",
        &[(Some("msg"), Some(42)), (Some("name"), Some(7))],
        &[],
        TextContext::default(),
        |t| plugin.on_ui_text(t, &ctx_on),
    );
    assert_eq!(cleared, [0.0; 4]);
}

#[test]
fn better_role_dot_attaches_click_listener_on_hosted_role_dot_wrapper() {
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    const INNER: UiTarget = UiTarget::Id("leyline::hosted::role_dot::RoleDot");
    let plugin = BetterRoleDotPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    // Inner hosted circle records its RGB colour against the enclosing `el#<hash>` wrapper.
    let inner = with_test_ui_node(
        &TestNodeSpec {
            target: INNER,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x2ecc71),
            own_path: &[],
            around_path: &[
                TestPathEntry::NamedInt("msg", 77),
                TestPathEntry::NamedInt("el", 9632017673654971199),
            ],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(inner.click_listeners, 0);
    assert_eq!(inner.mouse_down_listeners, 0);

    // Enclosing `ParentOf` `Stateful<Div>` wrapper receives a real `on_click` listener.
    let wrapper = with_test_ui_node(
        &TestNodeSpec {
            target: UiTarget::ParentOf(&INNER),
            id_name: Some("el"),
            id_number: Some(9632017673654971199),
            label: None,
            background_rgb: None,
            own_path: &[],
            around_path: &[TestPathEntry::NamedInt("msg", 77)],
            child_count: 1,
        },
        |node| plugin.on_ui(node, &ctx),
    );
    assert_eq!(wrapper.click_listeners, 1);
    assert_eq!(wrapper.mouse_down_listeners, 0);
}

#[test]
fn better_role_dot_uses_actions_copy_text_when_actions_ready() {
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let env = EnvGuard::full();

    let plugin = BetterRoleDotPlugin;
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let _ = take_test_clipboard();
    plugin.on_ui_action(UiAction::new(1, 0x2ecc71), &ctx);
    env.drain();
    assert_eq!(
        env.take_calls(),
        vec![("copy_text".to_owned(), "#2ecc71".to_owned())]
    );
    assert_eq!(
        take_test_clipboard(),
        None,
        "must not fall through to OS clipboard when actions::copy_text succeeded"
    );
}

#[test]
fn better_role_dot_matches_profile_popout_roles_msg_pill_dot_only() {
    let _actions_guard = ACTIONS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = BetterRoleDotPlugin;
    let popout_dot_path = [
        TestPathEntry::Name("profile-body"),
        TestPathEntry::Name(HOSTED_ROLES_MSG_ID),
        TestPathEntry::NamedInt("el", 5_961_109_052_761_576_391),
        TestPathEntry::NamedInt("el", 42_000_000_000_000_001),
    ];

    // Disabled by default (`copyRoleColorInProfilePopout = false`): attaches nothing and ignores click action.
    let cfg_off = PhencordConfig::default();
    let ctx_off = PluginContext::new(plugin.spec(), &cfg_off);
    let off = with_test_ui_node(
        &TestNodeSpec {
            target: PROFILE_ROLES_WITHIN,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x2ecc71),
            own_path: &[],
            around_path: &popout_dot_path,
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_off),
    );
    assert_eq!(off.mouse_down_listeners, 0);
    assert_eq!(off.click_listeners, 0);
    let _ = take_test_clipboard();
    plugin.on_ui_action(UiAction::new(2, 0x2ecc71), &ctx_off);
    assert_eq!(take_test_clipboard(), None);

    // Enabled: anonymous 12x12 dot inside `profile-body > Hosted<RolesMsg> > el > el#<pill>` attaches mouse_down.
    let mut cfg_on = PhencordConfig::default();
    cfg_on.set_plugin_setting("betterRoleDot", "copyRoleColorInProfilePopout", json!(true));
    let ctx_on = PluginContext::new(plugin.spec(), &cfg_on);
    let dot = with_test_ui_node(
        &TestNodeSpec {
            target: PROFILE_ROLES_WITHIN,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x2ecc71),
            own_path: &[],
            around_path: &popout_dot_path,
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    assert_eq!(dot.mouse_down_listeners, 1);
    assert_eq!(dot.click_listeners, 0);

    // Firing the popout action copies `#2ecc71` when enabled, and stops copying once turned off again.
    let _ = take_test_clipboard();
    plugin.on_ui_action(UiAction::new(2, 0x2ecc71), &ctx_on);
    assert_eq!(take_test_clipboard().as_deref(), Some("#2ecc71"));
    plugin.on_ui_action(UiAction::new(2, 0x2ecc71), &ctx_off);
    assert_eq!(take_test_clipboard(), None);

    // Guardrail 1: named pill container `el#<pill>` itself (even with a surface background) is ignored.
    let pill = with_test_ui_node(
        &TestNodeSpec {
            target: PROFILE_ROLES_WITHIN,
            id_name: Some("el"),
            id_number: Some(42_000_000_000_000_001),
            label: None,
            background_rgb: Some(0x232428),
            own_path: &popout_dot_path,
            around_path: &popout_dot_path[..3],
            child_count: 2,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    assert_eq!(pill.mouse_down_listeners, 0);
    assert_eq!(pill.click_listeners, 0);

    // Guardrail 2: anonymous multi-child container or labelled button inside `RolesMsg` is ignored.
    let card = with_test_ui_node(
        &TestNodeSpec {
            target: PROFILE_ROLES_WITHIN,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x232428),
            own_path: &[],
            around_path: &popout_dot_path,
            child_count: 2,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    assert_eq!(card.mouse_down_listeners, 0);

    let button = with_test_ui_node(
        &TestNodeSpec {
            target: PROFILE_ROLES_WITHIN,
            id_name: None,
            id_number: None,
            label: Some("View All Roles"),
            background_rgb: Some(0x5865f2),
            own_path: &[],
            around_path: &popout_dot_path,
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    assert_eq!(button.mouse_down_listeners, 0);

    // Guardrail 3: unrelated colored element in `profile-body` outside `Hosted<RolesMsg>` is ignored.
    let unrelated = with_test_ui_node(
        &TestNodeSpec {
            target: PROFILE_ROLES_WITHIN,
            id_name: None,
            id_number: None,
            label: None,
            background_rgb: Some(0x5865f2),
            own_path: &[],
            around_path: &[
                TestPathEntry::Name("profile-body"),
                TestPathEntry::NamedInt("el", 99),
            ],
            child_count: 0,
        },
        |node| plugin.on_ui(node, &ctx_on),
    );
    assert_eq!(unrelated.mouse_down_listeners, 0);
}
