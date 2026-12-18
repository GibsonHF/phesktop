use super::*;

static SYMS_STACK: TapSyms = TapSyms {
    window_id_stack_off: Some(0x40),
    ..SYMS
};

fn window_with_stack(names: &[&str]) -> Vec<u8> {
    let mut win = vec![0u8; 0x600];
    let sv = win.as_mut_ptr().wrapping_add(0x40);
    for (i, name) in names.iter().enumerate() {
        write_name_id(sv.wrapping_add(i * 0x28), name);
    }
    // SAFETY: `win` is 0x600 bytes; `+0x40 + 0x500` is the inline cap field.
    unsafe { sv.add(0x500).cast::<usize>().write_unaligned(names.len()) };
    win
}

fn enter_in(win: &mut [u8], div: &mut [u8; 0x100]) -> PopGuard {
    let closure = [div.as_mut_ptr() as usize, 0, 0];
    // SAFETY: test buffers live across the call and `win` holds a fake id stack at `+0x40`.
    let pushed = unsafe { before_div_with(win.as_mut_ptr().cast(), closure.as_ptr(), &SYMS_STACK) };
    assert!(pushed);
    PopGuard
}

fn publish_parent_of(container: &'static [UiTarget]) {
    let plugins = vec![UiPlugin {
        index: 1,
        id: "parent-of-test",
        targets: container,
        text_scopes: &[],
    }];
    *TABLE.write().unwrap_or_else(PoisonError::into_inner) =
        Some(Arc::new(Table::new(plugins, Arc::default())));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    STACK.with_borrow_mut(Vec::clear);
    LOCAL.with_borrow_mut(|l| l.learned = Default::default());
}

fn top_key() -> u64 {
    STACK.with_borrow(|s| s.last().map(|f| f.key)).expect("frame")
}

/// Live bug: `home` sits under an unnamed view root laid out in a pass of its own. Every other
/// unnamed pass root (top bar, DM rows, friends rows) used to share its key and got the plugin.
#[test]
fn parent_of_anonymous_pass_root_is_not_shared_with_other_pass_roots() {
    const HOME: UiTarget = UiTarget::Id("home");
    static RAIL: [UiTarget; 1] = [UiTarget::ParentOf(&HOME)];
    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    publish_parent_of(&RAIL);

    let mut rail_win = window_with_stack(&["workspace", "rail-list"]);
    let mut dm_win = window_with_stack(&["workspace", "dm-list"]);
    let mut top_win = window_with_stack(&["workspace", "title-bar"]);

    let mut rail_root = make_div(None, None, 1);
    let rail_key = {
        let _root = enter_in(&mut rail_win, &mut rail_root);
        let rail_key = top_key();
        let mut home = make_div(Some("home"), None, 0);
        drop(enter_in(&mut rail_win, &mut home));
        rail_key
    };
    assert!(LOCAL.with_borrow(|l| l.learned.get(rail_key).is_some()));

    for win in [&mut dm_win, &mut top_win] {
        let mut other_root = make_div(None, None, 1);
        let _root = enter_in(win, &mut other_root);
        let other_key = top_key();
        assert_ne!(other_key, rail_key);
        assert!(LOCAL.with_borrow(|l| l.learned.get(other_key).is_none()));
        let mut row = make_div(None, None, 0);
        let _row = enter_in(win, &mut row);
        let row_key = top_key();
        assert!(LOCAL.with_borrow(|l| l.learned.get(row_key).is_none()));
    }
}

/// Repeated layout passes of the same rail root keep one key and learn it once.
#[test]
fn parent_of_anonymous_pass_root_is_stable_across_layout_passes() {
    const HOME: UiTarget = UiTarget::Id("home");
    static RAIL: [UiTarget; 1] = [UiTarget::ParentOf(&HOME)];
    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    publish_parent_of(&RAIL);

    let mut keys = Vec::new();
    for _ in 0..3 {
        let mut win = window_with_stack(&["workspace", "rail-list"]);
        let mut root = make_div(None, None, 1);
        let _root = enter_in(&mut win, &mut root);
        keys.push(top_key());
        let mut home = make_div(Some("home"), None, 0);
        drop(enter_in(&mut win, &mut home));
    }
    assert!(keys.windows(2).all(|w| w[0] == w[1]));
    let learned = LOCAL.with_borrow(|l| l.learned.get(keys[0]).map(<[_]>::len));
    assert_eq!(learned, Some(1));
}

/// A generic id (`el`) around the anchor in one place must not make every `el` a container.
#[test]
fn parent_of_generic_named_parent_is_scoped_to_its_surroundings() {
    const NAME: UiTarget = UiTarget::Id("name");
    static CONTAINER: [UiTarget; 1] = [UiTarget::ParentOf(&NAME)];
    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    publish_parent_of(&CONTAINER);

    let mut chat = make_div(Some("chat"), None, 1);
    let chat_el_key = {
        let _chat = enter(&mut chat);
        let mut el = make_div(Some("el"), None, 1);
        let _el = enter(&mut el);
        let key = top_key();
        let mut name = make_div(Some("name"), None, 0);
        drop(enter(&mut name));
        key
    };
    assert!(LOCAL.with_borrow(|l| l.learned.get(chat_el_key).is_some()));

    let mut rail = make_div(Some("rail"), None, 1);
    let _rail = enter(&mut rail);
    let mut el = make_div(Some("el"), None, 0);
    let _el = enter(&mut el);
    let rail_el_key = top_key();
    assert_ne!(rail_el_key, chat_el_key);
    assert!(LOCAL.with_borrow(|l| l.learned.get(rail_el_key).is_none()));
}

#[test]
fn chat_bar_buttons_land_in_the_row_that_holds_apps() {
    static BAR: [UiTarget; 1] = [crate::plugins::api::CHAT_BAR_BUTTONS];
    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    publish_parent_of(&BAR);

    let mut scroller = make_div(Some("composer-scroller"), None, 2);
    let _scroller = enter(&mut scroller);
    let mut field_row = make_div(None, None, 1);
    drop(enter(&mut field_row));
    let mut icon_row = make_div(None, None, 2);
    let icon_row_key = {
        let _row = enter(&mut icon_row);
        let key = top_key();
        let mut apps = make_div(Some("apps"), None, 0);
        drop(enter(&mut apps));
        key
    };
    let scroller_key = id_key("composer-scroller", None);
    LOCAL.with_borrow(|l| {
        assert!(l.learned.get(icon_row_key).is_some());
        assert!(l.learned.get(scroller_key).is_none());
        assert!(l.learned.get(path_key(scroller_key, 1)).is_none());
    });
}
