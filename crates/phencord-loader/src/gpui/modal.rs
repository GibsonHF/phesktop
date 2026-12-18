//! Floating full-window dimmed modal overlay and local Theme Info modal card.

use std::sync::PoisonError;

use phencord_common::PhencordPaths;
use phencord_themes::css::ThemeMeta;

use super::actions::Action;
use super::builder::Builder;
use super::cache::{cached_config, cached_local_themes};
use super::modal_fakenitro::build_fakenitro_popup_card;
use super::modal_plugin::build_plugin_info_popup_card;
use super::modal_ui::build_ui_modal_card;
use super::raw_div::{RawAnyElement, RawDiv};
use super::state::{PluginModal, OPEN_PLUGIN_MODAL};
use super::style::{
    gpui_frac, gpui_px, BtnSize, BtnVariant, ALIGN_CENTER, FG_ICON_MUTED, JUSTIFY_CENTER,
    OVERFLOW_HIDDEN, POSITION_ABSOLUTE, POSITION_RELATIVE,
};
use super::symbols::{supports_floating_modal, SYMBOLS};

fn build_theme_info_popup_card(b: &Builder, paths: &PhencordPaths, fname: &str) -> RawDiv {
    let cached = cached_local_themes(paths);
    let (fpath, meta) = cached
        .iter()
        .find(|t| t.fname == fname)
        .map(|t| (t.path.clone(), t.meta.clone()))
        .unwrap_or_else(|| (paths.themes_dir.join(fname), ThemeMeta::default()));
    let title = if meta.name.is_empty() {
        fname.trim_end_matches(".theme.css").to_owned()
    } else {
        meta.name
    };
    let desc = meta
        .description
        .unwrap_or_else(|| format!("Local .theme.css theme ({fname})"));
    let author = meta.author.unwrap_or_else(|| "Local Theme".to_owned());
    let version = meta.version.unwrap_or_else(|| "1.0.0".to_owned());

    let mut modal = b.flex_col(b.flex(b.raw_div()));
    modal = b.style_div(modal, |s| {
        s.position(POSITION_RELATIVE);
        s.width(gpui_px(520.0));
        s.max_size(gpui_frac(0.90), gpui_frac(0.75));
        s.border_widths(1.0, 1.0, 1.0, 1.0);
        s.corner_radii(12.0, 12.0, 12.0, 12.0);
        s.bg(b.pal.modal_bg);
        s.border_color(b.pal.modal_border);
        s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
    });
    modal = b.occlude(modal);

    let mut header = b.v_stack(6.0);
    header = b.style_div(header, |s| {
        s.flex_shrink(0.0);
        s.padding(20.0, 22.0, 14.0, 22.0);
        s.border_widths(0.0, 0.0, 1.0, 0.0);
        s.border_color(b.pal.divider);
    });
    let mut hdr = b.h_row(12.0, true, false);
    hdr = b.push_div(hdr, b.text_line(&title, 20.0, Some(700.0), b.pal.text_strong));
    hdr = b.push_button(
        hdr,
        b.icon_button_styled(
            "pc-th-modal-close",
            b.sym.icons.as_ref().map(|i| i.close_large),
            "✕",
            "Close",
            32.0,
            None,
            Some(FG_ICON_MUTED),
            Action::ClosePluginModal,
        ),
    );
    header = b.push_div(header, hdr);
    header = b.push_div(header, b.body_text(&desc));
    modal = b.push_div(modal, header);

    let mut body = b.v_stack(10.0);
    body = b.style_div(body, |s| {
        s.padding(16.0, 22.0, 20.0, 22.0);
    });
    let author_ref = [author.as_str()];
    body = b.push_div(body, b.authors_section_for("pc-th-info", &author_ref));
    body = b.push_div(body, b.body_text(&format!("Version: v{version}")));
    body = b.push_div(body, b.muted_text(&format!("File: {}", fpath.display())));
    let mut btns = b.h_row(10.0, false, true);
    btns = b.push_button(
        btns,
        b.button_with_icon(
            "pc-th-info-dir",
            "Open Themes Folder",
            b.sym.icons.as_ref().map(|i| i.folder),
            BtnVariant::Secondary,
            BtnSize::Md,
            Action::OpenThemesDir,
        ),
    );
    body = b.push_div(body, btns);
    modal = b.push_div(modal, body);
    modal
}

/// Builds a standalone full-window dimmed floating Vencord-style modal overlay element
/// appended directly to Discord's root `nav-overlay` layer stack (centered over the entire window)
/// with smooth 60/120fps enter/exit fade + vertical slide animations.
pub fn build_modal_overlay_element() -> Option<RawAnyElement> {
    let sym = SYMBOLS.get()?;
    if !supports_floating_modal() {
        return None;
    }
    let modal_state = OPEN_PLUGIN_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()?;
    let progress = modal_state.progress();
    let closing = modal_state.is_closing();
    let modal_kind = modal_state.modal().clone();

    let paths = PhencordPaths::resolve().ok()?;
    let cfg = cached_config(&paths);
    let b = Builder::new(sym);

    // Full-window centered overlay layer (`position: absolute; inset: 0; width: 100%; height: 100%`).
    let mut overlay = b.flex(b.raw_div());
    overlay = b.style_div(overlay, |s| {
        s.position(POSITION_ABSOLUTE);
        s.inset(0.0, 0.0, 0.0, 0.0);
        s.size(gpui_frac(1.0), gpui_frac(1.0));
        s.align_items(ALIGN_CENTER);
        s.justify_content(JUSTIFY_CENTER);
    });

    // Sibling 1: Translucent dimmed backdrop covering the entire Discord window; clicking it closes the popup
    // and `occlude` (`HitboxBehavior::BlockMouse`) blocks clicks & scroll from leaking to Settings underneath.
    let mut scrim_bg = b.pal.scrim_bg;
    scrim_bg[3] = (scrim_bg[3] * progress).clamp(0.0, 0.90);
    let mut scrim = b.raw_div();
    scrim = b.style_div(scrim, |s| {
        s.position(POSITION_ABSOLUTE);
        s.inset(0.0, 0.0, 0.0, 0.0);
        s.size(gpui_frac(1.0), gpui_frac(1.0));
        s.bg(scrim_bg);
    });
    scrim = b.occlude(scrim);
    if !closing {
        scrim = b.on_mouse_down_close(scrim);
    }
    overlay = b.push_div(overlay, scrim);

    // Sibling 2: Floating modal card painted dead-center above the dimmed window with smooth slide + fade.
    let mut card = match modal_kind {
        PluginModal::FakeNitro => build_fakenitro_popup_card(&b, &cfg),
        PluginModal::PluginInfo(ref id) => build_plugin_info_popup_card(&b, &cfg, id),
        PluginModal::ThemeInfo(ref fname) => build_theme_info_popup_card(&b, &paths, fname),
        PluginModal::Ui => build_ui_modal_card(&b)?,
    };
    if progress < 0.999 {
        let slide_y = (1.0 - progress) * 20.0;
        let alpha = progress.clamp(0.01, 1.0);
        card = b.style_div(card, |s| {
            s.opacity(alpha);
            s.margin(slide_y, 0.0, 0.0, 0.0);
        });
    }
    overlay = b.push_div(overlay, card);

    Some(b.div_into_any(overlay))
}
