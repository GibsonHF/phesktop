use super::*;
use crate::plugins::api::{UiColor, UiLength, UiTarget};
use crate::ui_tap::node_fixture::{
    with_test_ui_node, TestNodeSpec, STYLE_OPACITY_OFF, STYLE_PADDING_OFF, STYLE_SIZE_OFF,
};

fn id(name: &str, number: Option<u64>) -> Option<ElementId<'_>> {
    Some(ElementId { name, number })
}

fn spec(child_count: usize) -> TestNodeSpec<'static> {
    TestNodeSpec {
        target: UiTarget::Id("tb-pins"),
        id_name: Some("tb-pins"),
        id_number: None,
        label: None,
        background_rgb: None,
        own_path: &[],
        around_path: &[],
        child_count,
    }
}

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_ne_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn px(value: f32) -> u64 {
    u64::from(value.to_bits()) << 32
}

#[test]
fn id_targets_match_the_name_of_numbered_ids() {
    assert!(matches(UiTarget::Id("msg"), id("msg", Some(5)), None, None));
    assert!(matches(
        UiTarget::Id("tb-pins"),
        id("tb-pins", None),
        None,
        None
    ));
    assert!(!matches(
        UiTarget::Id("tb"),
        id("tb-pins", None),
        None,
        None
    ));
    assert!(!matches(
        UiTarget::Id("msg"),
        None,
        Some("msg"),
        Some("msg")
    ));
}

#[test]
fn prefix_targets_match_ids_that_carry_data() {
    let target = UiTarget::IdPrefix("embed-article-");
    assert!(matches(target, id("embed-article-9-1", None), None, None));
    assert!(!matches(target, id("embed-image-9", None), None, None));
    assert!(!matches(target, None, Some("embed-article-9"), None));
}

#[test]
fn automation_and_label_targets_ignore_element_ids() {
    let automation = UiTarget::Automation("chat-composer");
    let label = UiTarget::Label("Message Actions");
    assert!(matches(automation, None, Some("chat-composer"), None));
    assert!(!matches(
        automation,
        id("chat-composer", None),
        None,
        Some("chat-composer")
    ));
    assert!(matches(label, None, None, Some("Message Actions")));
    assert!(!matches(
        label,
        id("Message Actions", None),
        Some("Message Actions"),
        None
    ));
}

#[test]
fn container_targets_never_match_an_element_itself() {
    static INNER: UiTarget = UiTarget::Id("tb-pins");
    assert!(!matches(
        UiTarget::ParentOf(&INNER),
        id("tb-pins", None),
        None,
        None
    ));
    assert!(!matches(
        UiTarget::Within(&INNER),
        id("tb-pins", None),
        None,
        None
    ));
}

#[test]
fn style_writes_only_the_values_that_are_set() {
    let style = UiStyle::new()
        .opacity(0.5)
        .padding(1.0, 2.0, 3.0, 4.0)
        .width(UiLength::Px(40.0));
    let outcome = with_test_ui_node(&spec(0), |node| assert!(node.style(&style)));
    let bytes = &outcome.style;
    assert_eq!(
        u32::from_ne_bytes(
            bytes[STYLE_OPACITY_OFF..STYLE_OPACITY_OFF + 4]
                .try_into()
                .unwrap()
        ),
        1
    );
    assert_eq!(
        f32::from_ne_bytes(
            bytes[STYLE_OPACITY_OFF + 4..STYLE_OPACITY_OFF + 8]
                .try_into()
                .unwrap()
        ),
        0.5
    );
    assert_eq!(word(bytes, STYLE_PADDING_OFF), px(1.0));
    assert_eq!(word(bytes, STYLE_PADDING_OFF + 8), px(2.0));
    assert_eq!(word(bytes, STYLE_PADDING_OFF + 16), px(3.0));
    assert_eq!(word(bytes, STYLE_PADDING_OFF + 24), px(4.0));
    assert_eq!(word(bytes, STYLE_SIZE_OFF), px(40.0));
    assert_eq!(word(bytes, STYLE_SIZE_OFF + 8), 0);
}

#[test]
fn min_width_and_flex_shrink_are_written() {
    let style = UiStyle::new()
        .min_width(UiLength::Px(136.0))
        .flex_shrink(0.0);
    let outcome = with_test_ui_node(&spec(0), |node| assert!(node.style(&style)));
    let bytes = &outcome.style;
    assert_eq!(word(bytes, 0xe8), px(136.0));
    assert_eq!(bytes[0x58..0x5c], 1u32.to_ne_bytes());
    assert_eq!(bytes[0x5c..0x60], 0f32.to_ne_bytes());
}

#[test]
fn a_solid_background_reads_back_as_the_colour_that_was_set() {
    with_test_ui_node(&spec(0), |node| {
        assert!(node.style(&UiStyle::new().background(UiColor::Rgb(0x2ecc71))));
        assert_eq!(node.background(), Some(0x2ecc71));
    });
}

#[test]
fn fractions_are_written_as_fractions() {
    let style = UiStyle::new().height(UiLength::Fraction(0.5));
    let outcome = with_test_ui_node(&spec(0), |node| assert!(node.style(&style)));
    assert_eq!(word(&outcome.style, STYLE_SIZE_OFF + 8), px(0.5) | 2);
}

#[test]
fn replace_swaps_a_child_in_place() {
    let outcome = with_test_ui_node(&spec(2), |node| {
        assert!(node.replace(0, &Ui::text("new")));
    });
    assert_eq!(outcome.child_count, 2);
    assert_eq!(outcome.pushed_ui, [(0, Ui::text("new"))]);
}

#[test]
fn replace_leaves_the_tree_alone_past_the_end() {
    let outcome = with_test_ui_node(&spec(1), |node| {
        assert!(!node.replace(1, &Ui::text("new")));
    });
    assert_eq!(outcome.child_count, 1);
    assert!(outcome.pushed_ui.is_empty());
}

#[test]
fn replace_keeps_the_old_child_when_the_new_one_cannot_be_built() {
    let outcome = crate::ui_tap::with_test_ui_node_failing_push(&spec(2), |node| {
        assert!(!node.replace(1, &Ui::text("new")));
    });
    assert_eq!(outcome.child_count, 2);
}

#[test]
fn wrap_child_keeps_the_number_of_children() {
    let wrapper = Ui::row(4.0, Vec::new());
    let outcome = with_test_ui_node(&spec(2), |node| {
        assert!(node.wrap_child(1, &wrapper));
    });
    assert_eq!(outcome.child_count, 2);
    assert_eq!(outcome.pushed_ui, [(1, wrapper)]);
}

#[test]
fn wrap_child_refuses_a_missing_child() {
    let outcome = with_test_ui_node(&spec(1), |node| {
        assert!(!node.wrap_child(3, &Ui::column(0.0, Vec::new())));
    });
    assert_eq!(outcome.child_count, 1);
    assert!(outcome.pushed_ui.is_empty());
}

#[test]
fn move_child_reports_whether_both_places_exist() {
    with_test_ui_node(&spec(3), |node| {
        assert!(node.move_child(0, 2));
        assert!(!node.move_child(0, 3));
        assert!(!node.move_child(5, 0));
    });
}
