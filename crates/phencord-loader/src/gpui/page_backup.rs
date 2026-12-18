//! Backup & Restore settings tab renderer.

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::style::{BtnSize, BtnVariant};

pub(super) fn render_backup_page(b: &Builder, mut root: RawDiv) -> RawDiv {
    // 1. Warm Copper-Amber Warning Card
    root = b.push_div(
        root,
        b.warning_card(
            Some("Warning"),
            "Importing a settings file will overwrite your current settings.",
        ),
    );

    // 2. Description
    root = b.push_div(
        root,
        b.body_text(
            "You can import and export your Phencord settings as a JSON file. This allows you to easily transfer your settings to another device, or recover your settings after reinstalling Phencord or Discord.",
        ),
    );

    // 3. Settings Export contains list (exact Vencord em-dash list + tight rhythm)
    let mut contains = b.v_stack(3.0);
    contains = b.push_div(contains, b.card_title("Settings Export contains:"));
    contains = b.push_div(contains, b.body_text("— Custom QuickCSS"));
    contains = b.push_div(contains, b.body_text("— Theme Links & Wallpaper Settings"));
    contains = b.push_div(contains, b.body_text("— Plugin Settings"));
    root = b.push_div(root, contains);

    // 4. Side-by-side Primary buttons: Import Settings | Export Settings
    let mut btns = b.h_row(12.0, false, true);
    btns = b.push_button(
        btns,
        b.button(
            "pc-bk-import",
            "Import Settings",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::ImportSettings,
        ),
    );
    btns = b.push_button(
        btns,
        b.button(
            "pc-bk-export",
            "Export Settings",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::ExportSettings,
        ),
    );
    root = b.push_div(root, btns);

    root
}
