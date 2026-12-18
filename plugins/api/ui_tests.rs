use super::*;

#[test]
fn style_builders_only_set_what_they_are_given() {
    let style = UiStyle::new()
        .padding(1.0, 2.0, 3.0, 4.0)
        .width(UiLength::Fraction(1.0))
        .background(UiColor::Rgb(0x112233));
    assert_eq!(style.padding, Some([1.0, 2.0, 3.0, 4.0]));
    assert_eq!(style.width, Some(UiLength::Fraction(1.0)));
    assert_eq!(style.background, Some(UiColor::Rgb(0x112233)));
    assert_eq!(style.margin, None);
    assert_eq!(style.opacity, None);
    assert_eq!(UiStyle::new(), UiStyle::default());
}

#[test]
fn border_sets_width_and_colour_together() {
    let style = UiStyle::new().border(2.0, UiColor::Muted);
    assert_eq!(style.border_width, Some(2.0));
    assert_eq!(style.border_color, Some(UiColor::Muted));
}

#[test]
fn absolute_sets_the_inset() {
    assert_eq!(
        UiStyle::new().absolute(0.0, 4.0, 0.0, 4.0).absolute_inset,
        Some([0.0, 4.0, 0.0, 4.0])
    );
}

#[test]
fn occlude_is_off_until_requested() {
    assert!(!UiStyle::new().occlude);
    assert!(UiStyle::new().occlude().occlude);
}

#[test]
fn avatars_are_round_images() {
    assert_eq!(
        Ui::avatar("https://cdn.example/a.png", 24.0),
        Ui::Image {
            url: "https://cdn.example/a.png".to_owned(),
            size: 24.0,
            radius: 12.0,
        }
    );
}

#[test]
fn plain_images_keep_a_small_radius() {
    assert!(matches!(
        Ui::image("https://cdn.example/a.png", 40.0),
        Ui::Image { radius, .. } if radius == 4.0
    ));
}

#[test]
fn styled_wraps_the_element_it_is_called_on() {
    let style = UiStyle::new().opacity(0.5);
    assert_eq!(
        Ui::text("pill").styled(style),
        Ui::Styled {
            style,
            child: Box::new(Ui::text("pill")),
        }
    );
}

#[test]
fn icon_tips_have_no_action() {
    assert_eq!(
        Ui::icon_tip("Clock", "Sent 12 ms ago"),
        Ui::IconTip {
            icon: "Clock",
            fallback: "?",
            tooltip: "Sent 12 ms ago".to_owned(),
            size: 20.0,
            color: None,
        }
    );
}

#[test]
fn scroll_columns_keep_their_children() {
    assert_eq!(
        Ui::scroll_column(8.0, vec![Ui::text("a")]),
        Ui::ScrollColumn {
            gap: 8.0,
            children: vec![Ui::text("a")],
        }
    );
}

#[test]
fn clickable_wraps_the_element_it_is_called_on() {
    let action = UiAction::new(3, 42);
    assert_eq!(
        Ui::text("tile").clickable(action),
        Ui::Clickable {
            action,
            child: Box::new(Ui::text("tile")),
        }
    );
}
