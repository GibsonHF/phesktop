//! `Builder` select dropdowns, native `Mana::Select`, text inputs, and multi-line textareas.

use crate::native_input::{self, InputField};

use super::actions::{rc_for_action, Action};
use super::builder::Builder;
use super::callbacks::SELECT_FN_VTBL;
use super::raw_div::{intern, RawDiv, RawSelect, RawSelectOption, SharedString};
use super::style::{
    gpui_frac, gpui_px, CURSOR_IBEAM, CURSOR_POINTER, FOCUS_RING_BLUE, OVERFLOW_HIDDEN,
    SELECT_HIGHLIGHT_BG,
};

impl Builder {
    /// Discord Phoenix's ACTUAL NATIVE `Mana::Select` dropdown widget (identical to Language / Voice
    /// dropdowns in Discord Settings: floating popover over content below, blue focus ring, animated
    /// chevron rotation, scrollbar, hover highlights, keyboard navigation, and checkmark).
    pub(super) fn native_select(
        &self,
        id: &str,
        placeholder: &str,
        selected_value: &str,
        options: &[(String, String)],
        action: Action,
    ) -> Option<RawDiv> {
        let (
            Some(select_new),
            Some(div_child_select),
            Some(sel_off),
            Some(ph_off),
            Some(chg_off),
        ) = (
            self.sym.select_new,
            self.sym.div_child_select,
            self.sym.select_selected_off,
            self.sym.select_placeholder_off,
            self.sym.select_on_change_off,
        )
        else {
            return None;
        };

        let slice_options_fn = if !self.sym.select_options_takes_vec {
            self.sym.select_options
        } else {
            None
        };
        let direct_vec = self.sym.select_options_vec_off.zip(self.sym.discord_alloc);
        if slice_options_fn.is_none() && direct_vec.is_none() {
            return None;
        }

        let id_s = intern(id);
        let mut sel = RawSelect::zeroed();
        // SAFETY: `select_new` initializes `sel` via sret; `RawSelect` (`0x500` B) fits both
        // `2.0.101081` (`0x4B0` B) and `2.0.101686` (`0x4B8` B).
        unsafe { select_new(&raw mut sel, id_s.as_ptr(), id_s.len()) };

        let raw_opts: Vec<RawSelectOption> = options
            .iter()
            .map(|(val, lbl)| RawSelectOption::new(val, lbl))
            .collect();
        let mut sel_with_opts = if let Some(select_options) = slice_options_fn {
            let start = raw_opts.as_ptr();
            // SAFETY: `raw_opts` stays alive across `select_options`.
            let end = unsafe { start.add(raw_opts.len()) };
            let mut out = RawSelect::zeroed();
            // SAFETY: `select_options` clones `raw_opts` into `out` via sret (`2.0.101081` slice ABI).
            unsafe { select_options(&raw mut out, &raw mut sel, start, end) };
            out
        } else {
            let (vec_off, alloc_fn) = direct_vec?;
            if !raw_opts.is_empty() {
                let len = raw_opts.len();
                let bytes = len.checked_mul(std::mem::size_of::<RawSelectOption>())?;
                let align = std::mem::align_of::<RawSelectOption>();
                // SAFETY: `alloc_fn` is Discord's `__rust_alloc`; `RawSelectOption` holds only
                // inline/static `SharedString` values and transfers ownership cleanly to `Select`.
                let ptr = unsafe { alloc_fn(bytes, align) };
                if ptr.is_null() {
                    return None;
                }
                // SAFETY: `ptr` is freshly allocated with `bytes` writable bytes, align 8.
                unsafe {
                    std::ptr::copy_nonoverlapping(raw_opts.as_ptr().cast::<u8>(), ptr, bytes);
                }
                sel.put(vec_off, len);
                sel.put(vec_off + 8, ptr as usize);
                sel.put(vec_off + 16, len);
            }
            sel
        };

        if !selected_value.is_empty() {
            sel_with_opts.put(sel_off, SharedString::from_interned(selected_value));
        }
        if !placeholder.is_empty() {
            sel_with_opts.put(ph_off, SharedString::from_interned(placeholder));
        }
        let rc_ptr = rc_for_action(action);
        sel_with_opts.put(chg_off, rc_ptr);
        sel_with_opts.put(chg_off + 8, &raw const SELECT_FN_VTBL);

        let mut wrap = self.v_stack(0.0);
        let mut out = RawDiv::zeroed();
        unsafe { div_child_select(&raw mut out, &raw mut wrap, &raw mut sel_with_opts) };
        Some(out)
    }

    /// Fallback Select dropdown used only if native `Mana::Select` symbols were unavailable.
    pub(super) fn select_dropdown(
        &self,
        id: &str,
        select_id: u8,
        open: bool,
        current_label: &str,
        options: Vec<(String, bool, Action)>,
    ) -> RawDiv {
        let ic = self.sym.icons.as_ref();
        let mut wrap = self.v_stack(6.0);

        // Full-width Select trigger box
        let mut trigger = self.h_row(8.0, true, false);
        trigger = self.style_div(trigger, |s| {
            s.size(gpui_frac(1.0), gpui_px(40.0));
            s.padding(0.0, 10.0, 0.0, 14.0);
            s.corner_radii(8.0, 8.0, 8.0, 8.0);
            let bw = if open { 1.5 } else { 1.0 };
            s.border_widths(bw, bw, bw, bw);
            s.bg(self.pal.input_bg);
            s.border_color(if open {
                FOCUS_RING_BLUE
            } else {
                self.pal.card_border
            });
            s.cursor(CURSOR_POINTER);
        });
        trigger = self.push_div(
            trigger,
            self.text_line(current_label, 14.0, None, self.pal.text_primary),
        );
        trigger = self.push_button(
            trigger,
            self.icon_glyph(
                &format!("{id}-chev"),
                ic.map(|i| if open { i.chevron_up } else { i.chevron_down }),
                if open { "⌃" } else { "⌄" },
            ),
        );
        trigger = self.on_mouse_down_action(trigger, Action::ToggleSelect(select_id));
        wrap = self.push_div(wrap, trigger);

        if open {
            let list_h = ((options.len() as f32) * 38.0 + 10.0).min(216.0);
            let mut menu_shell = self.v_stack(0.0);
            menu_shell = self.style_div(menu_shell, |s| {
                s.size(gpui_frac(1.0), gpui_px(list_h));
                s.flex_shrink(0.0);
                s.corner_radii(8.0, 8.0, 8.0, 8.0);
                s.border_widths(1.0, 1.0, 1.0, 1.0);
                s.bg(self.pal.modal_bg);
                s.border_color(self.pal.modal_border);
                s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
            });

            let mut list = self.scroll_v_stack(&format!("{id}-list"), 2.0, 4.0, 4.0);
            for (idx, (label, selected, act)) in options.into_iter().enumerate() {
                let mut row = self.h_row(8.0, true, false);
                row = self.style_div(row, |s| {
                    s.size(gpui_frac(1.0), gpui_px(36.0));
                    s.flex_shrink(0.0);
                    s.padding(0.0, 10.0, 0.0, 12.0);
                    s.corner_radii(6.0, 6.0, 6.0, 6.0);
                    if selected {
                        s.bg(self.pal.card_bg_subtle);
                    }
                    s.cursor(CURSOR_POINTER);
                });
                row = self.push_div(
                    row,
                    self.text_line(
                        &label,
                        14.0,
                        selected.then_some(600.0),
                        if selected {
                            self.pal.text_strong
                        } else {
                            self.pal.text_primary
                        },
                    ),
                );
                if selected {
                    row = self.push_button(
                        row,
                        self.icon_glyph(&format!("{id}-chk-{idx}"), ic.map(|i| i.check), "✓"),
                    );
                }
                row = self.on_mouse_down_action(row, act);
                list = self.push_div(list, row);
            }
            menu_shell = self.push_stateful_div(menu_shell, list);
            wrap = self.push_div(wrap, menu_shell);
        }

        wrap
    }

    /// Native in-Discord full-width text input box (click to focus, type & Cmd/Ctrl+V paste live).
    pub(super) fn text_input(
        &self,
        field: InputField,
        saved_value: &str,
        placeholder: &str,
    ) -> RawDiv {
        let focused = native_input::is_focused(field);
        let select_all = native_input::is_select_all(field);
        let value = native_input::display_value(field, saved_value);

        let mut box_div = self.h_row(4.0, false, false);
        box_div = self.style_div(box_div, |s| {
            s.size(gpui_frac(1.0), gpui_px(40.0));
            s.padding(0.0, 12.0, 0.0, 12.0);
            s.corner_radii(8.0, 8.0, 8.0, 8.0);
            let bw = if focused { 1.5 } else { 1.0 };
            s.border_widths(bw, bw, bw, bw);
            s.bg(self.pal.input_bg);
            s.border_color(if focused {
                FOCUS_RING_BLUE
            } else {
                self.pal.card_border
            });
            s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
            s.cursor(CURSOR_IBEAM);
        });

        let text_el = if focused {
            if select_all && !value.is_empty() {
                let mut hl = self.style_div(self.raw_div(), |s| {
                    s.padding(2.0, 4.0, 2.0, 4.0);
                    s.corner_radii(4.0, 4.0, 4.0, 4.0);
                    s.bg(SELECT_HIGHLIGHT_BG);
                });
                hl = self.push_div(hl, self.text_line(&value, 14.0, None, self.pal.text_strong));
                hl
            } else {
                self.text_line(&format!("{value}|"), 14.0, None, self.pal.text_strong)
            }
        } else if value.is_empty() {
            self.text_line(placeholder, 14.0, None, self.pal.text_muted)
        } else {
            self.text_line(&value, 14.0, None, self.pal.text_primary)
        };

        box_div = self.push_div(box_div, text_el);
        self.on_mouse_down_action(box_div, Action::FocusInput(field))
    }

    /// Native in-Discord full-width text input bound to a specific `(plugin_id, setting_key)`.
    pub(super) fn text_input_plugin_setting(
        &self,
        plugin_id: &str,
        setting_key: &str,
        saved_value: &str,
        placeholder: &str,
    ) -> RawDiv {
        let focused = native_input::is_plugin_setting_focused(plugin_id, setting_key);
        let select_all = focused && native_input::is_select_all(InputField::PluginSettingText);
        let value = native_input::display_plugin_setting(plugin_id, setting_key, saved_value);

        let mut box_div = self.h_row(4.0, false, false);
        box_div = self.style_div(box_div, |s| {
            s.size(gpui_frac(1.0), gpui_px(40.0));
            s.padding(0.0, 12.0, 0.0, 12.0);
            s.corner_radii(8.0, 8.0, 8.0, 8.0);
            let bw = if focused { 1.5 } else { 1.0 };
            s.border_widths(bw, bw, bw, bw);
            s.bg(self.pal.input_bg);
            s.border_color(if focused {
                FOCUS_RING_BLUE
            } else {
                self.pal.card_border
            });
            s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
            s.cursor(CURSOR_IBEAM);
        });

        let text_el = if focused {
            if select_all && !value.is_empty() {
                let mut hl = self.style_div(self.raw_div(), |s| {
                    s.padding(2.0, 4.0, 2.0, 4.0);
                    s.corner_radii(4.0, 4.0, 4.0, 4.0);
                    s.bg(SELECT_HIGHLIGHT_BG);
                });
                hl = self.push_div(hl, self.text_line(&value, 14.0, None, self.pal.text_strong));
                hl
            } else {
                self.text_line(&format!("{value}|"), 14.0, None, self.pal.text_strong)
            }
        } else if value.is_empty() {
            self.text_line(placeholder, 14.0, None, self.pal.text_muted)
        } else {
            self.text_line(&value, 14.0, None, self.pal.text_primary)
        };

        box_div = self.push_div(box_div, text_el);
        self.on_mouse_down_action(
            box_div,
            Action::FocusPluginSettingText(plugin_id.to_owned(), setting_key.to_owned()),
        )
    }

    /// Native in-Discord full-width multi-line textarea (matches Vencord Online Themes `<textarea>` 1-to-1).
    pub(super) fn text_area(
        &self,
        field: InputField,
        saved_value: &str,
        placeholder: &str,
        min_h: f32,
    ) -> RawDiv {
        let focused = native_input::is_focused(field);
        let value = native_input::display_value(field, saved_value);

        let mut box_div = self.v_stack(4.0);
        box_div = self.style_div(box_div, |s| {
            s.width(gpui_frac(1.0));
            s.min_height(gpui_px(min_h));
            s.padding(12.0, 14.0, 12.0, 14.0);
            s.corner_radii(8.0, 8.0, 8.0, 8.0);
            let bw = if focused { 1.5 } else { 1.0 };
            s.border_widths(bw, bw, bw, bw);
            s.bg(self.pal.input_bg);
            s.border_color(if focused {
                FOCUS_RING_BLUE
            } else {
                self.pal.card_border
            });
            s.cursor(CURSOR_IBEAM);
        });

        if value.is_empty() && !focused {
            box_div = self.push_div(
                box_div,
                self.text_line(placeholder, 14.0, None, self.pal.text_muted),
            );
        } else {
            let lines: Vec<&str> = value.split('\n').collect();
            let last_idx = lines.len().saturating_sub(1);
            for (idx, line) in lines.into_iter().enumerate() {
                let text = if focused && idx == last_idx {
                    format!("{line}|")
                } else if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.to_owned()
                };
                let color = if focused {
                    self.pal.text_strong
                } else {
                    self.pal.text_primary
                };
                box_div = self.push_div(box_div, self.text_line(&text, 13.5, None, color));
            }
        }
        self.on_mouse_down_action(box_div, Action::FocusInput(field))
    }
}
