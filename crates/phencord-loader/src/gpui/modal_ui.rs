use std::sync::PoisonError;

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::state::UI_MODAL;
use super::style::{
    gpui_frac, gpui_px, ALIGN_CENTER, FG_ICON_MUTED, OVERFLOW_HIDDEN, POSITION_RELATIVE,
};

pub(super) fn build_ui_modal_card(b: &Builder) -> Option<RawDiv> {
    let modal = UI_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    let body = b.ui_div(&modal.body, modal.plugin)?;

    let mut card = b.flex_col(b.flex(b.raw_div()));
    card = b.style_div(card, |s| {
        s.position(POSITION_RELATIVE);
        s.width(gpui_px(560.0));
        s.max_size(gpui_frac(0.90), gpui_frac(0.80));
        s.border_widths(1.0, 1.0, 1.0, 1.0);
        s.corner_radii(12.0, 12.0, 12.0, 12.0);
        s.bg(b.pal.modal_bg);
        s.border_color(b.pal.modal_border);
        s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
    });
    card = b.occlude(card);

    let mut header = b.h_row(12.0, true, false);
    header = b.style_div(header, |s| {
        s.flex_shrink(0.0);
        s.align_items(ALIGN_CENTER);
        s.padding(20.0, 22.0, 14.0, 22.0);
        s.border_widths(0.0, 0.0, 1.0, 0.0);
        s.border_color(b.pal.divider);
    });
    header = b.push_div(
        header,
        b.text_line(&modal.title, 20.0, Some(700.0), b.pal.text_strong),
    );
    header = b.push_button(
        header,
        b.icon_button_styled(
            "pc-ui-modal-close",
            b.sym.icons.as_ref().map(|i| i.close_large),
            "✕",
            "Close",
            32.0,
            None,
            Some(FG_ICON_MUTED),
            Action::ClosePluginModal,
        ),
    );
    card = b.push_div(card, header);

    let mut scroll = b.scroll_v_stack("pc-ui-modal-scroll", 10.0, 16.0, 22.0);
    scroll = b.push_div(scroll, body);
    Some(b.push_div(card, scroll))
}
