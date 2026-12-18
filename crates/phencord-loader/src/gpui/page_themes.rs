//! Themes tab renderer (Local Themes, Background Wallpaper controls, and Online Themes).

use std::sync::PoisonError;

use phencord_common::config::BackdropFit;
use phencord_common::{PhencordConfig, PhencordPaths};

use crate::native_input::InputField;

use super::actions::Action;
use super::builder::Builder;
use super::cache::cached_local_themes;
use super::raw_div::RawDiv;
use super::state::{OpenSelect, ThemesSubTab, OPEN_SELECT, THEMES_SUBTAB};
use super::style::{
    gpui_px, BtnSize, BtnVariant, CARD_ICON_PX, CURSOR_POINTER, FG_ICON_MUTED, TAB_ACTIVE_LINE,
};

pub(super) fn render_themes_page(
    b: &Builder,
    mut root: RawDiv,
    paths: &PhencordPaths,
    cfg: &PhencordConfig,
) -> RawDiv {
    let subtab = *THEMES_SUBTAB
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    // 1. 1-to-1 Vencord borderless text sub-tabs (no full-width gray border, gap 36px, white active text + 2px blurple bar)
    let mut tab_bar_wrap = b.v_stack(0.0);
    let mut tab_row = b.h_row(36.0, false, false);
    for (idx, lbl, active) in [
        (0u8, "Local Themes", subtab == ThemesSubTab::Local),
        (1u8, "Online Themes", subtab == ThemesSubTab::Online),
    ] {
        let mut item = b.flex_col(b.flex(b.raw_div()));
        item = b.style_div(item, |s| {
            s.padding(2.0, 0.0, 10.0, 0.0);
            if active {
                s.border_widths(0.0, 0.0, 2.0, 0.0);
                s.border_color(TAB_ACTIVE_LINE);
            }
            s.cursor(CURSOR_POINTER);
        });
        item = b.push_div(
            item,
            b.text_line(
                lbl,
                15.0,
                Some(if active { 600.0 } else { 500.0 }),
                if active {
                    b.pal.text_strong
                } else {
                    b.pal.text_muted
                },
            ),
        );
        item = b.on_mouse_down_action(item, Action::SetThemesSubTab(idx));
        tab_row = b.push_div(tab_row, item);
    }
    tab_bar_wrap = b.push_div(tab_bar_wrap, tab_row);
    root = b.push_div(root, tab_bar_wrap);

    // Common Theme Performance amber warning card
    root = b.push_div(
        root,
        b.warning_card(
            Some("Theme Performance"),
            "Themes and custom CSS have the potential to cause visual issues or lag! If you experience issues, try disabling your themes and QuickCSS to see if they're the cause.",
        ),
    );

    match subtab {
        ThemesSubTab::Local => {
            // Find Themes card (white hyphens + clean blue links + crisp body text, 1-to-1 with Vencord)
            let mut find_card = b.dark_card(4.0);
            find_card = b.push_div(find_card, b.card_title("Find Themes:"));
            for (link_lbl, url) in [
                ("BetterDiscord theme list", "https://betterdiscord.app/themes"),
                ("GitHub", "https://github.com/topics/betterdiscord-theme"),
            ] {
                let mut lrow = b.h_row_auto(0.0, false);
                lrow = b.push_div(lrow, b.body_text("- "));
                let mut link = b.style_div(b.link_text(link_lbl), |s| {
                    s.cursor(CURSOR_POINTER);
                });
                link = b.on_mouse_down_action(link, Action::OpenExternalUrl(url));
                lrow = b.push_div(lrow, link);
                find_card = b.push_div(find_card, lrow);
            }
            find_card = b.push_div(
                find_card,
                b.body_text("To use themes, download a .theme.css file, drop it in your themes folder and click \"Load missing Themes\"."),
            );
            root = b.push_div(root, find_card);

            // External Resources card (present in Vencord Local Themes right between Find Themes and Local Themes)
            let mut ext_card = b.dark_card(4.0);
            ext_card = b.push_div(ext_card, b.card_title("External Resources"));
            ext_card = b.push_div(
                ext_card,
                b.body_text("For security reasons, external assets in local themes only load from trusted hosts or local files inside your Phencord folder."),
            );
            root = b.push_div(root, ext_card);

            // Local Themes quick action bar (exact Vencord `QuickAction.css`: flat borderless buttons, native icons)
            let ic = b.sym.icons.as_ref();
            let mut local_sec = b.v_stack(8.0);
            local_sec = b.push_div(local_sec, b.section_heading("Local Themes"));
            let mut bar = b.card(0.0, 8.0, 8.0, b.pal.card_bg, b.pal.card_border);
            let mut brow = b.h_row(8.0, false, false);
            brow = b.push_div(
                brow,
                b.quick_action_slot(
                    "pc-th-open",
                    "Open Themes Folder",
                    ic.map(|i| i.folder),
                    Action::OpenThemesDir,
                    0.333,
                ),
            );
            brow = b.push_div(
                brow,
                b.quick_action_slot(
                    "pc-th-load",
                    "Load missing Themes",
                    ic.map(|i| i.retry),
                    Action::ReloadAll,
                    0.333,
                ),
            );
            brow = b.push_div(
                brow,
                b.quick_action_slot(
                    "pc-th-qcss",
                    "Edit QuickCSS",
                    ic.map(|i| i.pencil_sparkle),
                    Action::EditQuickCss,
                    0.333,
                ),
            );
            bar = b.push_div(bar, brow);
            local_sec = b.push_div(local_sec, bar);
            root = b.push_div(root, local_sec);

            // Local .theme.css 2-column card grid (cached metadata — zero disk I/O per frame)
            let theme_files = cached_local_themes(paths);

            if theme_files.is_empty() {
                let mut empty = b.dark_card(4.0);
                empty = b.push_div(
                    empty,
                    b.body_text("No local .theme.css files found yet. Drop a theme file into the Themes folder."),
                );
                root = b.push_div(root, empty);
            } else {
                let mut cards = Vec::with_capacity(theme_files.len());
                for item in theme_files.iter() {
                    let fname = item.fname.as_str();
                    let active = cfg.active_theme.as_deref() == Some(fname);
                    let meta = &item.meta;
                    let display_name = if meta.name.is_empty() {
                        fname.trim_end_matches(".theme.css").to_owned()
                    } else {
                        meta.name.clone()
                    };
                    let desc = meta
                        .description
                        .clone()
                        .unwrap_or_else(|| format!("Local theme file ({fname})"));
                    let mut card = b.card(8.0, 14.0, 12.0, b.pal.card_bg, b.pal.card_border);
                    let mut top = b.h_row(8.0, true, false);
                    let title_div = b.style_div(
                        b.text_line(&display_name, 15.0, Some(700.0), b.pal.text_strong),
                        |s| {
                            s.flex_grow(1.0);
                            s.flex_shrink(1.0);
                            s.min_width(gpui_px(0.0));
                        },
                    );
                    top = b.push_div(top, title_div);
                    let mut right = b.style_div(b.h_row_auto(14.5, false), |s| {
                        s.flex_shrink(0.0);
                    });
                    right = b.push_button(
                        right,
                        b.with_custom_icon_size(
                            b.icon_button_styled(
                                &format!("pc-th-info-{fname}"),
                                ic.map(|i| i.info),
                                "ⓘ",
                                "Theme info",
                                24.0,
                                None,
                                Some(FG_ICON_MUTED),
                                Action::OpenThemeInfo(fname.to_owned()),
                            ),
                            CARD_ICON_PX,
                        ),
                    );
                    right = b.push_div(
                        right,
                        b.bare_switch(
                            &format!("pc-th-file-{fname}"),
                            active,
                            Action::ToggleTheme(fname.to_owned()),
                        ),
                    );
                    top = b.push_div(top, right);
                    card = b.push_div(card, top);
                    card = b.push_div(card, b.muted_text(&desc));
                    let byline = match (&meta.author, &meta.version) {
                        (Some(a), Some(v)) => format!("by {a}  |  v{v}"),
                        (Some(a), None) => format!("by {a}"),
                        (None, Some(v)) => format!("v{v}  |  {fname}"),
                        (None, None) => fname.to_owned(),
                    };
                    card = b.push_div(card, b.text_line(&byline, 11.5, None, b.pal.text_muted));
                    cards.push(card);
                }
                root = b.push_div(root, b.two_col_grid(cards, None));
            }

            // Background Wallpaper card (100% native file picker + Mana::Select dropdowns inside Discord!)
            let open_sel = *OPEN_SELECT
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut wp_sec = b.v_stack(8.0);
            wp_sec = b.push_div(wp_sec, b.section_heading("Background Wallpaper"));
            let mut wp_card = b.dark_card(12.0);
            let wp_file = cfg
                .backdrop
                .image
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("None selected");
            wp_card = b.push_div(
                wp_card,
                b.switch_row(
                    "pc-th-backdrop",
                    "Enable Background Wallpaper",
                    &format!("Image: {wp_file}"),
                    cfg.backdrop.enabled,
                    Action::ToggleBackdrop,
                ),
            );
            let mut wp_btns = b.h_row(10.0, false, true);
            wp_btns = b.push_button(
                wp_btns,
                b.button(
                    "pc-wp-choose",
                    "Choose Image...",
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    Action::ChooseWallpaperImage,
                ),
            );
            if cfg
                .backdrop
                .image
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            {
                wp_btns = b.push_button(
                    wp_btns,
                    b.button(
                        "pc-wp-clear",
                        "Clear",
                        BtnVariant::CriticalPrimary,
                        BtnSize::Sm,
                        Action::ClearWallpaperImage,
                    ),
                );
            }
            wp_btns = b.push_button(
                wp_btns,
                b.button(
                    "pc-wp-dir",
                    "Open Backgrounds Folder",
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    Action::OpenBackgroundsDir,
                ),
            );
            wp_card = b.push_div(wp_card, wp_btns);

            // Native 2x2 Discord Mana::Select controls: Blur, Dim, Surface Opacity, Fit Mode
            let blur_px = cfg.backdrop.blur.round() as u16;
            let dim_pct = (cfg.backdrop.dim * 100.0).round() as u16;
            let op_pct = (cfg.backdrop.surface_opacity * 100.0).round() as u16;
            let (fit_val, fit_lbl) = match cfg.backdrop.fit {
                BackdropFit::Cover => ("cover", "Cover"),
                BackdropFit::Contain => ("contain", "Contain"),
                BackdropFit::Stretch => ("stretch", "Stretch"),
            };

            let mut blur_box = b.v_stack(6.0);
            blur_box = b.push_div(blur_box, b.muted_text("Blur"));
            let blur_native_opts: Vec<(String, String)> = [0u16, 4, 8, 12, 18, 24]
                .into_iter()
                .map(|v| (v.to_string(), format!("{v}px")))
                .collect();
            let blur_sel = b
                .native_select(
                    "pc-wp-blur",
                    "Blur",
                    &blur_px.to_string(),
                    &blur_native_opts,
                    Action::SelectWallpaperBlur,
                )
                .unwrap_or_else(|| {
                    b.select_dropdown(
                        "pc-wp-blur",
                        3,
                        open_sel == OpenSelect::WallpaperBlur,
                        &format!("{blur_px}px"),
                        [0u16, 4, 8, 12, 18, 24]
                            .into_iter()
                            .map(|v| (format!("{v}px"), blur_px == v, Action::SetWallpaperBlur(v)))
                            .collect(),
                    )
                });
            blur_box = b.push_div(blur_box, blur_sel);

            let mut dim_box = b.v_stack(6.0);
            dim_box = b.push_div(dim_box, b.muted_text("Dim"));
            let dim_native_opts: Vec<(String, String)> = [0u16, 15, 25, 35, 50, 65, 80]
                .into_iter()
                .map(|v| (v.to_string(), format!("{v}%")))
                .collect();
            let dim_sel = b
                .native_select(
                    "pc-wp-dim",
                    "Dim",
                    &dim_pct.to_string(),
                    &dim_native_opts,
                    Action::SelectWallpaperDim,
                )
                .unwrap_or_else(|| {
                    b.select_dropdown(
                        "pc-wp-dim",
                        4,
                        open_sel == OpenSelect::WallpaperDim,
                        &format!("{dim_pct}%"),
                        [0u16, 15, 25, 35, 50, 65, 80]
                            .into_iter()
                            .map(|v| (format!("{v}%"), dim_pct == v, Action::SetWallpaperDim(v)))
                            .collect(),
                    )
                });
            dim_box = b.push_div(dim_box, dim_sel);

            let mut op_box = b.v_stack(6.0);
            op_box = b.push_div(op_box, b.muted_text("Surface Opacity"));
            let op_native_opts: Vec<(String, String)> = [45u16, 60, 72, 85, 92, 100]
                .into_iter()
                .map(|v| (v.to_string(), format!("{v}%")))
                .collect();
            let op_sel = b
                .native_select(
                    "pc-wp-op",
                    "Surface Opacity",
                    &op_pct.to_string(),
                    &op_native_opts,
                    Action::SelectWallpaperOpacity,
                )
                .unwrap_or_else(|| {
                    b.select_dropdown(
                        "pc-wp-op",
                        5,
                        open_sel == OpenSelect::WallpaperOpacity,
                        &format!("{op_pct}%"),
                        [45u16, 60, 72, 85, 92, 100]
                            .into_iter()
                            .map(|v| {
                                (
                                    format!("{v}%"),
                                    op_pct == v,
                                    Action::SetWallpaperOpacity(v),
                                )
                            })
                            .collect(),
                    )
                });
            op_box = b.push_div(op_box, op_sel);

            let mut fit_box = b.v_stack(6.0);
            fit_box = b.push_div(fit_box, b.muted_text("Fit Mode"));
            let fit_native_opts = vec![
                ("cover".to_owned(), "Cover".to_owned()),
                ("contain".to_owned(), "Contain".to_owned()),
                ("stretch".to_owned(), "Stretch".to_owned()),
            ];
            let fit_sel = b
                .native_select(
                    "pc-wp-fit",
                    "Fit Mode",
                    fit_val,
                    &fit_native_opts,
                    Action::SelectWallpaperFit,
                )
                .unwrap_or_else(|| {
                    b.select_dropdown(
                        "pc-wp-fit",
                        6,
                        open_sel == OpenSelect::WallpaperFit,
                        fit_lbl,
                        vec![
                            (
                                "Cover".to_owned(),
                                cfg.backdrop.fit == BackdropFit::Cover,
                                Action::SetWallpaperFit(0),
                            ),
                            (
                                "Contain".to_owned(),
                                cfg.backdrop.fit == BackdropFit::Contain,
                                Action::SetWallpaperFit(1),
                            ),
                            (
                                "Stretch".to_owned(),
                                cfg.backdrop.fit == BackdropFit::Stretch,
                                Action::SetWallpaperFit(2),
                            ),
                        ],
                    )
                });
            fit_box = b.push_div(fit_box, fit_sel);

            wp_card = b.push_div(
                wp_card,
                b.two_col_grid(vec![blur_box, dim_box, op_box, fit_box], None),
            );
            wp_sec = b.push_div(wp_sec, wp_card);
            root = b.push_div(root, wp_sec);
        }
        ThemesSubTab::Online => {
            root = b.push_div(
                root,
                b.warning_card(
                    None,
                    "This section is for advanced users. If you are having difficulties using it, use the Local Themes tab instead.",
                ),
            );
            let mut hint = b.dark_card(4.0);
            hint = b.push_div(hint, b.card_title("Paste links to css files here"));
            hint = b.push_div(hint, b.body_text("One link per line"));
            hint = b.push_div(
                hint,
                b.body_text("You can prefix lines with @light or @dark to toggle them based on your Discord theme"),
            );
            hint = b.push_div(
                hint,
                b.body_text("Make sure to use direct links to files (raw or github.io)!"),
            );
            root = b.push_div(root, hint);

            let mut on_sec = b.v_stack(8.0);
            on_sec = b.push_div(on_sec, b.section_heading("Online Themes"));

            // 1-to-1 Vencord full-width multi-line textarea (`Enter Theme Links...`, auto-saved line by line)
            let saved_joined = cfg.online_themes.join("\n");
            on_sec = b.push_div(
                on_sec,
                b.text_area(
                    InputField::OnlineThemeUrl,
                    &saved_joined,
                    "Enter Theme Links...",
                    240.0,
                ),
            );
            if !cfg.online_themes.is_empty() {
                let mut btns = b.h_row(10.0, false, true);
                btns = b.push_button(
                    btns,
                    b.button(
                        "pc-on-sync",
                        "Sync Online Themes",
                        BtnVariant::Primary,
                        BtnSize::Md,
                        Action::SyncOnlineThemes,
                    ),
                );
                on_sec = b.push_div(on_sec, btns);
            }
            root = b.push_div(root, on_sec);
        }
    }

    root
}
