//! `Builder` typography, cards, grids, banners, authors section, and plugin card components.

use crate::plugins::PluginSupport;
use crate::theme_hook::Hsla;

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::style::{
    gpui_frac, gpui_px, BtnSize, BtnVariant, ALIGN_CENTER, AMBER_BTN_BG, AMBER_BTN_TEXT,
    CARD_ICON_PX, CURSOR_POINTER, FG_ICON_MUTED, JUSTIFY_CENTER, NOTICE_BG, NOTICE_BORDER,
};

impl Builder {
    pub(super) fn text_line(
        &self,
        text: &str,
        px: f32,
        weight: Option<f32>,
        color: Hsla,
    ) -> RawDiv {
        let d = self.style_div(self.raw_div(), |s| {
            s.font_size(px);
            s.line_height((px * 1.4).round());
            if let Some(w) = weight {
                s.font_weight(w);
            }
            s.text_color(color);
        });
        self.push_str(d, text)
    }

    pub(super) fn major_heading(&self, title: &str) -> RawDiv {
        self.text_line(title, 19.0, Some(700.0), self.pal.text_strong)
    }

    pub(super) fn section_heading(&self, title: &str) -> RawDiv {
        self.text_line(title, 15.5, Some(600.0), self.pal.text_strong)
    }

    pub(super) fn card_title(&self, title: &str) -> RawDiv {
        self.text_line(title, 15.0, Some(600.0), self.pal.text_strong)
    }

    pub(super) fn body_text(&self, text: &str) -> RawDiv {
        self.text_line(text, 13.5, None, self.pal.text_primary)
    }

    pub(super) fn muted_text(&self, text: &str) -> RawDiv {
        self.text_line(text, 13.0, None, self.pal.text_muted)
    }

    pub(super) fn link_text(&self, text: &str) -> RawDiv {
        self.text_line(text, 13.5, Some(500.0), self.pal.text_link)
    }

    pub(super) fn divider(&self) -> RawDiv {
        self.style_div(self.raw_div(), |s| {
            s.width(gpui_frac(1.0));
            s.border_widths(0.0, 0.0, 1.0, 0.0);
            s.border_color(self.pal.divider);
            s.margin(4.0, 0.0, 4.0, 0.0);
        })
    }

    pub(super) fn card(
        &self,
        gap_px: f32,
        pad_v: f32,
        pad_h: f32,
        bg: Hsla,
        border: Hsla,
    ) -> RawDiv {
        let d = self.v_stack(gap_px);
        self.style_div(d, |s| {
            s.padding(pad_v, pad_h, pad_v, pad_h);
            s.border_widths(1.0, 1.0, 1.0, 1.0);
            s.corner_radii(8.0, 8.0, 8.0, 8.0);
            s.bg(bg);
            s.border_color(border);
        })
    }

    pub(super) fn dark_card(&self, gap_px: f32) -> RawDiv {
        self.card(gap_px, 14.0, 16.0, self.pal.card_bg, self.pal.card_border)
    }

    pub(super) fn modal_card(&self, gap_px: f32) -> RawDiv {
        let d = self.v_stack(gap_px);
        self.style_div(d, |s| {
            s.padding(20.0, 22.0, 20.0, 22.0);
            s.border_widths(1.0, 1.0, 1.0, 1.0);
            s.corner_radii(12.0, 12.0, 12.0, 12.0);
            s.bg(self.pal.modal_bg);
            s.border_color(self.pal.modal_border);
        })
    }

    pub(super) fn tag_pill(&self, label: &str) -> RawDiv {
        let d = self.style_div(self.raw_div(), |s| {
            s.padding(5.0, 12.0, 5.0, 12.0);
            s.border_widths(1.0, 1.0, 1.0, 1.0);
            s.corner_radii(999.0, 999.0, 999.0, 999.0);
            s.border_color(self.pal.modal_border);
            s.font_size(13.0);
            s.line_height(18.0);
            s.text_color(self.pal.text_primary);
        });
        self.push_str(d, label)
    }

    pub(super) fn warning_card(&self, title: Option<&str>, body: &str) -> RawDiv {
        let mut c = self.card(6.0, 14.0, 16.0, self.pal.warn_bg, self.pal.warn_border);
        if let Some(t) = title {
            c = self.push_div(c, self.card_title(t));
        }
        self.push_div(c, self.body_text(body))
    }

    pub(super) fn notice_card(&self, note: &str) -> RawDiv {
        let mut c = self.card(0.0, 10.0, 14.0, NOTICE_BG, NOTICE_BORDER);
        let mut row = self.h_row(10.0, true, false);
        row = self.push_div(
            row,
            self.text_line(note, 13.0, Some(500.0), self.pal.text_primary),
        );
        row = self.push_button(
            row,
            self.icon_button_styled(
                "pc-notice-close",
                self.sym.icons.as_ref().map(|ic| ic.close),
                "✕",
                "Dismiss",
                24.0,
                None,
                Some(FG_ICON_MUTED),
                Action::DismissNotice,
            ),
        );
        c = self.push_div(c, row);
        c
    }

    pub(super) fn make_flex_col_slot(
        &self,
        card: RawDiv,
        fraction: f32,
        opacity: Option<f32>,
    ) -> RawDiv {
        self.style_div(card, |s| {
            s.flex_grow(1.0);
            s.flex_shrink(1.0);
            s.width(gpui_frac(fraction));
            s.min_width(gpui_px(0.0));
            if let Some(op) = opacity {
                s.opacity(op);
            }
        })
    }

    pub(super) fn empty_slot(&self, fraction: f32) -> RawDiv {
        self.make_flex_col_slot(self.raw_div(), fraction, None)
    }

    /// Arranges cards into an evenly-aligned 2-column grid (matching Vencord `.vc-plugins-grid` `gap: 16px`).
    pub(super) fn two_col_grid(&self, items: Vec<RawDiv>, opacity: Option<f32>) -> RawDiv {
        let mut grid = self.v_stack(16.0);
        let mut iter = items.into_iter();
        while let Some(left) = iter.next() {
            let mut row = self.flex(self.raw_div());
            row = self.style_div(row, |s| {
                s.gap(16.0, 16.0);
                s.width(gpui_frac(1.0));
            });
            row = self.push_div(row, self.make_flex_col_slot(left, 0.5, opacity));
            if let Some(right) = iter.next() {
                row = self.push_div(row, self.make_flex_col_slot(right, 0.5, opacity));
            } else {
                row = self.push_div(row, self.empty_slot(0.5));
            }
            grid = self.push_div(grid, row);
        }
        grid
    }

    /// Vencord-style `Authors` section: crisp overlapping avatar stack + real plugin authors.
    pub(super) fn authors_section_for(&self, id_prefix: &str, authors: &[&str]) -> RawDiv {
        let mut sec = self.v_stack(8.0);
        sec = self.push_div(sec, self.section_heading("Authors"));

        let list: &[&str] = if authors.is_empty() {
            &["GibsonHF"]
        } else {
            authors
        };
        let avatar_colors: [Hsla; 6] = [
            [0.653, 0.82, 0.62, 1.0],
            [0.410, 0.62, 0.44, 1.0],
            [0.095, 0.82, 0.56, 1.0],
            [0.880, 0.68, 0.58, 1.0],
            [0.545, 0.72, 0.50, 1.0],
            [0.980, 0.72, 0.58, 1.0],
        ];

        let mut row = self.h_row_auto(8.0, true);
        let mut stack = self.h_row_auto(4.0, false);
        for (i, name) in list.iter().take(6).enumerate() {
            let initial = name
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_else(|| "P".to_owned());
            let mut ring = self.flex(self.raw_div());
            ring = self.style_div(ring, |s| {
                s.size(gpui_px(26.0), gpui_px(26.0));
                s.corner_radii(999.0, 999.0, 999.0, 999.0);
                s.bg(avatar_colors[i % avatar_colors.len()]);
                s.align_items(ALIGN_CENTER);
                s.justify_content(JUSTIFY_CENTER);
            });
            ring = self.push_div(
                ring,
                self.text_line(&initial, 12.0, Some(700.0), [0.0, 0.0, 1.0, 1.0]),
            );
            stack = self.push_div(stack, ring);
        }
        let _ = id_prefix;
        row = self.push_div(row, stack);
        row = self.push_div(
            row,
            self.text_line(&list.join(", "), 13.5, Some(500.0), self.pal.text_primary),
        );
        sec = self.push_div(sec, row);
        sec
    }

    pub(super) fn authors_section(&self, id_prefix: &str) -> RawDiv {
        self.authors_section_for(id_prefix, &["GibsonHF"])
    }

    /// Vencord-style amber `Restart required!` banner card with full-width yellow `Restart` button.
    pub(super) fn restart_required_banner(&self) -> RawDiv {
        let mut card = self.card(10.0, 16.0, 18.0, self.pal.warn_bg, self.pal.warn_border);
        let mut text_col = self.v_stack(4.0);
        text_col = self.push_div(
            text_col,
            self.text_line("Restart required!", 15.5, Some(700.0), self.pal.text_strong),
        );
        text_col = self.push_div(
            text_col,
            self.text_line(
                "Restart now to apply new plugins and their settings",
                13.5,
                None,
                self.pal.text_primary,
            ),
        );
        card = self.push_div(card, text_col);

        if self.sym.div_interactivity.is_some()
            && self.sym.mouse_down_vec_off.is_some()
            && self.sym.raw_vec_grow.is_some()
            && self.sym.hitbox_is_hovered.is_some()
        {
            let mut bar = self.flex(self.raw_div());
            bar = self.style_div(bar, |s| {
                s.size(gpui_frac(1.0), gpui_px(38.0));
                s.corner_radii(8.0, 8.0, 8.0, 8.0);
                s.bg(AMBER_BTN_BG);
                s.align_items(ALIGN_CENTER);
                s.justify_content(JUSTIFY_CENTER);
                s.cursor(CURSOR_POINTER);
            });
            bar = self.push_div(
                bar,
                self.text_line("Restart", 14.5, Some(600.0), AMBER_BTN_TEXT),
            );
            bar = self.on_mouse_down_restart(bar);
            card = self.push_div(card, bar);
        } else {
            card = self.push_button(
                card,
                self.button(
                    "pc-pl-restart",
                    "Restart",
                    BtnVariant::Primary,
                    BtnSize::Md,
                    Action::RelaunchDiscord,
                ),
            );
        }
        card
    }

    pub(super) fn support_badge_pill(&self, support: &PluginSupport) -> Option<RawDiv> {
        let label = support.card_badge()?;
        let (bg, border, fg) = match support {
            PluginSupport::Native => return None,
            PluginSupport::NotYetWorking | PluginSupport::BuiltIntoDiscord => {
                (self.pal.warn_bg, self.pal.warn_border, AMBER_BTN_BG)
            }
            PluginSupport::UnsupportedOnPhoenix | PluginSupport::UnavailableOnPlatform { .. } => (
                [0.992, 0.55, 0.48, 0.14],
                [0.992, 0.55, 0.52, 0.45],
                self.pal.text_error,
            ),
        };
        let pill = self.style_div(self.raw_div(), |s| {
            s.padding(2.0, 8.0, 2.0, 8.0);
            s.border_widths(1.0, 1.0, 1.0, 1.0);
            s.corner_radii(999.0, 999.0, 999.0, 999.0);
            s.bg(bg);
            s.border_color(border);
            s.font_size(11.5);
            s.line_height(16.0);
            s.font_weight(600.0);
            s.text_color(fg);
        });
        let pill = self.push_str(pill, label);
        let row = self.push_div(self.h_row_auto(0.0, false), pill);
        Some(row)
    }

    pub(super) fn push_plugin_modal_notice(&self, body: RawDiv, plugin_id: &str) -> RawDiv {
        if let Some((title, desc)) = crate::plugins::plugin_modal_notice(plugin_id) {
            self.push_div(body, self.warning_card(Some(&title), &desc))
        } else {
            body
        }
    }

    /// Compact 1-to-1 Vencord plugin card:
    /// Top row: `[Bold Title (left)]` + `[24px Icon-only Gear/Info + optional 14.5px gap + Bare Switch (right)]`
    /// Bottom row: `[Full-width crisp 2-line description]` + optional Phoenix support badge
    #[allow(clippy::too_many_arguments)]
    pub(super) fn vencord_plugin_card(
        &self,
        id: &str,
        title: &str,
        description: &str,
        switch: Option<(bool, Action)>,
        has_settings: bool,
        open_action: Action,
        support: &PluginSupport,
        error: Option<&str>,
    ) -> RawDiv {
        let mut card = self.card(8.0, 14.0, 12.0, self.pal.card_bg, self.pal.card_border);

        let mut top = self.h_row(8.0, true, false);
        let title_div = self.style_div(
            self.text_line(title, 15.0, Some(700.0), self.pal.text_strong),
            |s| {
                s.flex_grow(1.0);
                s.flex_shrink(1.0);
                s.min_width(gpui_px(0.0));
            },
        );
        top = self.push_div(top, title_div);

        let mut right = self.style_div(self.h_row_auto(14.5, false), |s| {
            s.flex_shrink(0.0);
        });
        let icon_id = self.sym.icons.as_ref().map(|ic| {
            if has_settings {
                ic.settings
            } else {
                ic.info
            }
        });
        let ico_btn = self.with_custom_icon_size(
            self.icon_button_styled(
                &format!("pc-ico-{id}"),
                icon_id,
                if has_settings { "⚙" } else { "ⓘ" },
                if has_settings {
                    "Plugin settings"
                } else {
                    "Plugin info"
                },
                24.0,
                None,
                Some(FG_ICON_MUTED),
                open_action,
            ),
            CARD_ICON_PX,
        );
        right = self.push_button(right, ico_btn);
        if let Some((checked, toggle_action)) = switch {
            right = self.push_div(
                right,
                self.bare_switch(&format!("pc-sw-{id}"), checked, toggle_action),
            );
        }
        top = self.push_div(top, right);
        card = self.push_div(card, top);

        let desc_div = self.style_div(self.raw_div(), |s| {
            s.font_size(13.5);
            s.line_height(18.0);
            s.text_color(self.pal.text_primary);
            s.min_height(gpui_px(36.0));
        });
        card = self.push_div(card, self.push_str(desc_div, description));
        if let Some(badge) = self.support_badge_pill(support) {
            card = self.push_div(card, badge);
        }
        if let Some(err) = error {
            card = self.push_div(
                card,
                self.text_line(&format!("Error: {err}"), 12.0, None, self.pal.text_error),
            );
        }
        card
    }
}
