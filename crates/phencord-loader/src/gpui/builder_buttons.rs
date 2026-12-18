//! `Builder` button, icon-button, modal header pill, and switch primitives.

use super::actions::{rc_for_action, Action};
use super::builder::Builder;
use super::callbacks::{BUTTON_FN_VTBL, SWITCH_FN_VTBL};
use super::raw_div::{intern, RawButton, RawDiv, RawSwitch, SharedString};
use super::style::{
    gpui_px, BtnSize, BtnVariant, ALIGN_CENTER, BG_PILL_FAV, BG_PILL_NEUTRAL, BG_QUICK_ACTION,
    CURSOR_POINTER, FG_FAV_ACTIVE, FG_FAV_INACTIVE, FG_ICON_MUTED, FG_MODAL_PILL,
    ICON_SIZE_CUSTOM_TAG, JUSTIFY_CENTER, JUSTIFY_END, OVERFLOW_HIDDEN,
};

impl Builder {
    pub(super) fn button(
        &self,
        id: &str,
        label: &str,
        variant: BtnVariant,
        size: BtnSize,
        action: Action,
    ) -> RawButton {
        let id_s = intern(id);
        let label_ss = SharedString::from_interned(label);
        let mut btn = RawButton::zeroed();
        unsafe {
            (self.sym.button_new)(&raw mut btn, id_s.as_ptr(), id_s.len(), &raw const label_ss);
        }
        if let Some(v_off) = self.sym.button_variant_off {
            btn.put(v_off, variant as u8);
        }
        if let Some(s_off) = self.sym.button_scale_off {
            btn.put(s_off, size as u8);
        }
        let rc_ptr = rc_for_action(action);
        btn.put(self.sym.button_on_click_off, rc_ptr);
        btn.put(self.sym.button_on_click_off + 8, &raw const BUTTON_FN_VTBL);
        btn
    }

    /// Native `Mana::Button` with a left-aligned Discord icon beside the text label
    /// (matching Vencord's Quick Actions, Local Themes bar, and Cloud Upload/Download buttons).
    pub(super) fn button_with_icon(
        &self,
        id: &str,
        label: &str,
        icon: Option<u16>,
        variant: BtnVariant,
        size: BtnSize,
        action: Action,
    ) -> RawButton {
        let mut btn = self.button(id, label, variant, size, action);
        if let (Some(icon_off), Some(icon_id)) = (self.sym.button_icon_off, icon) {
            btn.put(icon_off, icon_id);
        }
        btn
    }

    /// Flat borderless Vencord `QuickAction` pill button inside `QuickActionCard`
    /// (`#1a1b1e` fill, zero per-button border, native icon left of label).
    pub(super) fn quick_action_slot(
        &self,
        id: &str,
        label: &str,
        icon: Option<u16>,
        action: Action,
        fraction: f32,
    ) -> RawDiv {
        let mut btn =
            self.button_with_icon(id, label, icon, BtnVariant::Secondary, BtnSize::Md, action);
        if let Some(off) = self.sym.button_bg_off {
            btn.put(off, 1u32);
            btn.put(off + 4, BG_QUICK_ACTION);
        }
        if let Some(off) = self.sym.button_border_off {
            btn.put(off, 1u32);
            btn.put(off + 4, [0u32; 3]);
        }
        if let Some(off) = self.sym.button_height_off {
            btn.put(off, 1u32);
            btn.put(off + 4, 38.0f32);
        }
        if let Some(off) = self.sym.button_pad_x_off {
            btn.put(off, 1u32);
            btn.put(off + 4, 14.0f32);
        }
        let wrap = self.make_flex_col_slot(self.v_stack(0.0), fraction, None);
        self.push_button(wrap, btn)
    }

    /// Native Discord `Mana::IconButton` (`icon_only = 1` + native animated hover tooltip via `label`
    /// + native `(rest, hover)` RGBA icon tint via `+0x38` / `+0x40` and optional 3-state bg).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn icon_button_styled(
        &self,
        id: &str,
        icon: Option<u16>,
        fallback: &str,
        tooltip: &str,
        box_px: f32,
        bg_rgba: Option<[u32; 3]>,
        fg_rgba: Option<(u32, u32)>,
        action: Action,
    ) -> RawButton {
        let size = if box_px >= 28.0 {
            BtnSize::Md
        } else {
            BtnSize::Sm
        };
        let mut btn = if let (Some(icon_off), Some(icon_id)) = (self.sym.button_icon_off, icon) {
            if let Some(io_off) = self.sym.button_icon_only_off {
                let mut b = self.button(id, tooltip, BtnVariant::IconOnly, size, action);
                b.put(icon_off, icon_id);
                b.put(io_off, 1u8);
                b
            } else {
                let mut b = self.button(id, "", BtnVariant::IconOnly, size, action);
                b.put(icon_off, icon_id);
                if let Some(lbl_off) = self.sym.button_label_off {
                    b.put(lbl_off, 0xffu8);
                }
                b
            }
        } else {
            self.button(id, fallback, BtnVariant::IconOnly, size, action)
        };
        if let Some(off) = self.sym.button_min_width_off {
            btn.put(off, 1u32);
            btn.put(off + 4, box_px);
        }
        if let Some(off) = self.sym.button_height_off {
            btn.put(off, 1u32);
            btn.put(off + 4, box_px);
        }
        if let Some(off) = self.sym.button_pad_x_off {
            btn.put(off, 1u32);
            btn.put(off + 4, 0.0f32);
        }
        if let Some(off) = self.sym.button_bg_off {
            btn.put(off, 1u32);
            btn.put(off + 4, bg_rgba.unwrap_or([0u32; 3]));
        }
        if let Some(off) = self.sym.button_border_off {
            btn.put(off, 1u32);
            btn.put(off + 4, [0u32; 3]);
        }
        if let Some((rest_fg, hover_fg)) = fg_rgba {
            if let Some(off) = self.sym.button_fg_off {
                btn.put(off, 1u32);
                btn.put(off + 4, rest_fg);
            }
            if let Some(off) = self.sym.button_hover_fg_off {
                btn.put(off, 1u32);
                btn.put(off + 4, hover_fg);
            }
        }
        btn
    }

    pub(super) fn with_custom_icon_size(&self, mut btn: RawButton, px: f32) -> RawButton {
        if let Some(off) = self.sym.button_icon_size_off {
            btn.put(off, ICON_SIZE_CUSTOM_TAG);
            btn.put(off + 4, px);
        }
        btn
    }

    /// Bare compact icon button (`⚙` / `ⓘ` / `✕`) with no 60px box and native tooltip.
    #[allow(dead_code)]
    pub(super) fn icon_button(
        &self,
        id: &str,
        icon: Option<u16>,
        fallback: &str,
        action: Action,
    ) -> RawButton {
        self.icon_button_styled(
            id,
            icon,
            fallback,
            "",
            24.0,
            None,
            Some(FG_ICON_MUTED),
            action,
        )
    }

    /// Bare non-interactive icon glyph (leaves `on_click` unset so clicks pass through to a parent row/trigger).
    pub(super) fn icon_glyph(&self, id: &str, icon: Option<u16>, fallback: &str) -> RawButton {
        let id_s = intern(id);
        let label_ss = SharedString::from_interned(if icon.is_some() { "" } else { fallback });
        let mut btn = RawButton::zeroed();
        unsafe {
            (self.sym.button_new)(&raw mut btn, id_s.as_ptr(), id_s.len(), &raw const label_ss);
        }
        if let Some(v_off) = self.sym.button_variant_off {
            btn.put(v_off, BtnVariant::IconOnly as u8);
        }
        if let Some(s_off) = self.sym.button_scale_off {
            btn.put(s_off, BtnSize::Sm as u8);
        }
        if let (Some(icon_off), Some(icon_id)) = (self.sym.button_icon_off, icon) {
            btn.put(icon_off, icon_id);
            if let Some(lbl_off) = self.sym.button_label_off {
                btn.put(lbl_off, 0xffu8);
            }
        }
        if let Some(off) = self.sym.button_min_width_off {
            btn.put(off, 1u32);
            btn.put(off + 4, 24.0f32);
        }
        if let Some(off) = self.sym.button_height_off {
            btn.put(off, 1u32);
            btn.put(off + 4, 24.0f32);
        }
        if let Some(off) = self.sym.button_pad_x_off {
            btn.put(off, 1u32);
            btn.put(off + 4, 0.0f32);
        }
        if let Some(off) = self.sym.button_bg_off {
            btn.put(off, 1u32);
            btn.put(off + 4, [0u32; 3]);
        }
        if let Some(off) = self.sym.button_border_off {
            btn.put(off, 1u32);
            btn.put(off + 4, [0u32; 3]);
        }
        btn
    }

    /// Circular Vencord-style modal header icon button (`★` Favorite, `🌐` Website, `</>` Source)
    /// matching Vencord's `PluginModalButtons.css` (`32×32`, dark circle, no border ring, gold star tint).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn circle_icon_pill(
        &self,
        id: &str,
        icon: Option<u16>,
        fallback: &str,
        tooltip: &str,
        highlighted: bool,
        fg_rgba: (u32, u32),
        action: Action,
    ) -> RawDiv {
        let mut wrap = self.flex(self.raw_div());
        wrap = self.style_div(wrap, |s| {
            s.size(gpui_px(34.0), gpui_px(34.0));
            s.corner_radii(999.0, 999.0, 999.0, 999.0);
            s.bg(self.pal.input_bg);
            s.align_items(ALIGN_CENTER);
            s.justify_content(JUSTIFY_CENTER);
            s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
            s.cursor(CURSOR_POINTER);
        });
        wrap = self.push_button(
            wrap,
            self.icon_button_styled(
                id,
                icon,
                fallback,
                tooltip,
                34.0,
                Some(if highlighted {
                    BG_PILL_FAV
                } else {
                    BG_PILL_NEUTRAL
                }),
                Some(fg_rgba),
                action,
            ),
        );
        wrap
    }

    /// Top-right Vencord plugin modal header icon cluster: `★` Favorite, `🌐` Website, `</>` Source, `✕` Close.
    pub(super) fn modal_header_actions(&self, plugin_id: &str, is_favorite: bool) -> RawDiv {
        let ic = self.sym.icons.as_ref();
        let mut outer = self.style_div(self.h_row_auto(12.0, false), |s| {
            s.flex_shrink(0.0);
        });
        let mut pills = self.h_row_auto(4.0, false);
        pills = self.push_div(
            pills,
            self.circle_icon_pill(
                &format!("pc-mh-fav-{plugin_id}"),
                ic.map(|i| if is_favorite { i.star } else { i.star_outline }),
                if is_favorite { "★" } else { "☆" },
                if is_favorite {
                    "Unfavorite plugin"
                } else {
                    "Favorite plugin - pins it to the top of the plugin list"
                },
                is_favorite,
                if is_favorite {
                    FG_FAV_ACTIVE
                } else {
                    FG_FAV_INACTIVE
                },
                Action::ToggleFavoritePlugin(plugin_id.to_owned()),
            ),
        );
        pills = self.push_div(
            pills,
            self.circle_icon_pill(
                &format!("pc-mh-web-{plugin_id}"),
                ic.map(|i| i.globe),
                "🌐",
                "Open plugin website",
                false,
                FG_MODAL_PILL,
                Action::PluginWebsite,
            ),
        );
        pills = self.push_div(
            pills,
            self.circle_icon_pill(
                &format!("pc-mh-src-{plugin_id}"),
                ic.map(|i| i.code),
                "</>",
                "View plugin source code",
                false,
                FG_MODAL_PILL,
                Action::PluginSource,
            ),
        );
        outer = self.push_div(outer, pills);
        outer = self.push_button(
            outer,
            self.icon_button_styled(
                &format!("pc-mh-close-{plugin_id}"),
                ic.map(|i| i.close_large),
                "✕",
                "Close",
                32.0,
                None,
                Some(FG_ICON_MUTED),
                Action::ClosePluginModal,
            ),
        );
        outer
    }

    pub(super) fn bare_switch(&self, id: &str, checked: bool, action: Action) -> RawDiv {
        let id_s = intern(id);
        let mut sw = RawSwitch::zeroed();
        unsafe {
            (self.sym.switch_new)(
                &raw mut sw,
                id_s.as_ptr(),
                id_s.len(),
                u8::from(checked),
            );
        }
        let rc_ptr = rc_for_action(action);
        sw.put(self.sym.switch_on_change_off, rc_ptr);
        sw.put(self.sym.switch_on_change_off + 8, &raw const SWITCH_FN_VTBL);

        let mut out = RawDiv::zeroed();
        unsafe { (self.sym.switch_into_div)(&raw mut out, &raw mut sw) };
        let out = self.flex(out);
        self.style_div(out, |s| {
            s.size(gpui_px(44.0), gpui_px(24.0));
            s.gap(0.0, 0.0);
            s.flex_shrink(0.0);
            s.align_items(ALIGN_CENTER);
            s.justify_content(JUSTIFY_END);
        })
    }

    #[allow(dead_code)]
    pub(super) fn button_slot(
        &self,
        id: &str,
        label: &str,
        variant: BtnVariant,
        size: BtnSize,
        action: Action,
        fraction: f32,
    ) -> RawDiv {
        let wrap = self.make_flex_col_slot(self.v_stack(0.0), fraction, None);
        self.push_button(wrap, self.button(id, label, variant, size, action))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn button_slot_icon(
        &self,
        id: &str,
        label: &str,
        icon: Option<u16>,
        variant: BtnVariant,
        size: BtnSize,
        action: Action,
        fraction: f32,
    ) -> RawDiv {
        let wrap = self.make_flex_col_slot(self.v_stack(0.0), fraction, None);
        self.push_button(
            wrap,
            self.button_with_icon(id, label, icon, variant, size, action),
        )
    }

    pub(super) fn switch_row(
        &self,
        id: &str,
        label: &str,
        description: &str,
        checked: bool,
        action: Action,
    ) -> RawDiv {
        let id_s = intern(id);
        let mut sw = RawSwitch::zeroed();
        unsafe {
            (self.sym.switch_new)(
                &raw mut sw,
                id_s.as_ptr(),
                id_s.len(),
                u8::from(checked),
            );
        }
        sw.put(
            self.sym.switch_label_off,
            SharedString::from_interned(label),
        );
        if !description.is_empty() {
            sw.put(
                self.sym.switch_desc_off,
                SharedString::from_interned(description),
            );
        }
        let rc_ptr = rc_for_action(action);
        sw.put(self.sym.switch_on_change_off, rc_ptr);
        sw.put(self.sym.switch_on_change_off + 8, &raw const SWITCH_FN_VTBL);

        let mut out = RawDiv::zeroed();
        unsafe { (self.sym.switch_into_div)(&raw mut out, &raw mut sw) };
        out
    }
}
