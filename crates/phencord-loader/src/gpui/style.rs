//! GPUI HSLA constants, layout enum constants, and safe `StyleMut` wrapper around unaligned
//! `StyleRefinement` field writes.

use std::marker::PhantomData;

use phencord_sigscan::StyleOffsets;

use crate::plugins::api::{UiColor, UiLength, UiStyle};
use crate::theme_hook::Hsla;

#[derive(Clone, Copy)]
#[repr(u8)]
pub(super) enum BtnVariant {
    Primary = 0,
    Secondary = 1,
    CriticalPrimary = 2,
    Active = 4,
    IconOnly = 8,
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub(super) enum BtnSize {
    #[allow(dead_code)]
    Xs = 0,
    Sm = 1,
    Md = 2,
}

// ---------------------------------------------------------------------------
// GPUI HSLA Palette (live Discord ManaTheme + accent constants)
// ---------------------------------------------------------------------------

pub(super) const AMBER_BTN_BG: Hsla = [0.108, 0.88, 0.69, 1.0];
pub(super) const AMBER_BTN_TEXT: Hsla = [0.0, 0.0, 0.08, 1.0];
pub(super) const FOCUS_RING_BLUE: Hsla = [0.653, 0.86, 0.65, 1.0];
pub(super) const SELECT_HIGHLIGHT_BG: Hsla = [0.653, 0.86, 0.58, 0.28];

pub(super) const NOTICE_BG: Hsla = [0.653, 0.86, 0.58, 0.12];
pub(super) const NOTICE_BORDER: Hsla = [0.653, 0.86, 0.65, 0.45];
pub(super) const TAB_ACTIVE_LINE: Hsla = [0.653, 0.86, 0.65, 1.0];

pub(super) const ALIGN_CENTER: u8 = 4;
pub(super) const JUSTIFY_END: u8 = 3;
pub(super) const JUSTIFY_CENTER: u8 = 4;
pub(super) const JUSTIFY_SPACE_BETWEEN: u8 = 6;
pub(super) const ICON_SIZE_CUSTOM_TAG: u32 = 6;
pub(super) const CARD_ICON_PX: f32 = 27.0;
pub(super) const FLEX_WRAP: u8 = 1;
pub(super) const POSITION_RELATIVE: u8 = 0;
pub(super) const POSITION_ABSOLUTE: u8 = 1;
pub(super) const OVERFLOW_HIDDEN: u8 = 2;
pub(super) const OVERFLOW_SCROLL: u8 = 3;
pub(super) const CURSOR_IBEAM: u8 = 1;
pub(super) const CURSOR_POINTER: u8 = 5;

// Packed 0xRRGGBBAA `(rest, hover)` foreground color pairs for native `Mana::IconButton`.
// Verified in `Button::render`: `+0x38` sets rest/hover/active fg, `+0x40` overrides hover fg.
pub(super) const FG_FAV_INACTIVE: (u32, u32) = (0xDCDDDEFF, 0xFEE75CFF);
pub(super) const FG_FAV_ACTIVE: (u32, u32) = (0xF0B232FF, 0xFEE75CFF);
pub(super) const FG_MODAL_PILL: (u32, u32) = (0xE3E5E8FF, 0xFFFFFFFF);
pub(super) const FG_ICON_MUTED: (u32, u32) = (0x949BA4FF, 0xFFFFFFFF);
pub(super) const BG_PILL_NEUTRAL: [u32; 3] = [0x09090BFF, 0x1E1F24FF, 0x2B2D34FF];
pub(super) const BG_PILL_FAV: [u32; 3] = [0x09090BFF, 0x242014FF, 0x332B16FF];
pub(super) const BG_QUICK_ACTION: [u32; 3] = [0x1A1B1EFF, 0x24262BFF, 0x2D2F36FF];

#[inline]
pub(super) const fn gpui_px(px: f32) -> u64 {
    (px.to_bits() as u64) << 32
}

#[inline]
pub(super) const fn gpui_frac(frac: f32) -> u64 {
    ((frac.to_bits() as u64) << 32) | 2
}

/// Scoped safe writer over a live GPUI `StyleRefinement` buffer.
/// All unaligned raw-offset writes stay encapsulated inside this module.
pub(super) struct StyleMut<'a> {
    base: *mut u8,
    st: StyleOffsets,
    _marker: PhantomData<&'a mut u8>,
}

impl<'a> StyleMut<'a> {
    /// # Safety
    /// `base` must point to a valid, uniquely borrowed `StyleRefinement` matching `st` for `'a`.
    #[inline]
    pub(super) unsafe fn new(base: *mut u8, st: StyleOffsets) -> Self {
        Self {
            base,
            st,
            _marker: PhantomData,
        }
    }

    #[inline]
    fn write_opt_f32(&mut self, off: usize, val: f32) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st` offsets.
        unsafe {
            self.base.add(off).cast::<u32>().write_unaligned(1);
            self.base.add(off + 4).cast::<f32>().write_unaligned(val);
        }
    }

    #[inline]
    fn write_opt_hsla(&mut self, off: usize, hsla: Hsla) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st` offsets.
        unsafe {
            self.base.add(off).cast::<u32>().write_unaligned(1);
            self.base.add(off + 4).cast::<Hsla>().write_unaligned(hsla);
        }
    }

    #[inline]
    fn write_edges_px(&mut self, off: usize, top: f32, right: f32, bottom: f32, left: f32) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st` offsets.
        unsafe {
            let p = self.base.add(off).cast::<u64>();
            p.add(0).write_unaligned(gpui_px(top));
            p.add(1).write_unaligned(gpui_px(right));
            p.add(2).write_unaligned(gpui_px(bottom));
            p.add(3).write_unaligned(gpui_px(left));
        }
    }

    #[inline]
    fn write_size_pair(&mut self, off: usize, w: u64, h: u64) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st` offsets.
        unsafe {
            let p = self.base.add(off).cast::<u64>();
            p.add(0).write_unaligned(w);
            p.add(1).write_unaligned(h);
        }
    }

    #[inline]
    pub(super) fn gap(&mut self, x_px: f32, y_px: f32) {
        self.write_size_pair(self.st.gap, gpui_px(x_px), gpui_px(y_px));
    }

    #[inline]
    pub(super) fn margin(&mut self, top: f32, right: f32, bottom: f32, left: f32) {
        self.write_edges_px(self.st.margin, top, right, bottom, left);
    }

    #[inline]
    pub(super) fn padding(&mut self, top: f32, right: f32, bottom: f32, left: f32) {
        self.write_edges_px(self.st.padding, top, right, bottom, left);
    }

    #[inline]
    pub(super) fn border_widths(&mut self, top: f32, right: f32, bottom: f32, left: f32) {
        self.write_edges_px(self.st.border_widths, top, right, bottom, left);
    }

    #[inline]
    pub(super) fn corner_radii(&mut self, tl: f32, tr: f32, br: f32, bl: f32) {
        self.write_edges_px(self.st.corner_radii, tl, tr, br, bl);
    }

    #[inline]
    pub(super) fn inset(&mut self, top: f32, right: f32, bottom: f32, left: f32) {
        self.write_edges_px(self.st.inset, top, right, bottom, left);
    }

    #[inline]
    pub(super) fn width(&mut self, len: u64) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.size`.
        unsafe {
            self.base.add(self.st.size).cast::<u64>().write_unaligned(len);
        }
    }

    #[inline]
    pub(super) fn height(&mut self, len: u64) {
        unsafe {
            self.base
                .add(self.st.size + 8)
                .cast::<u64>()
                .write_unaligned(len);
        }
    }

    #[inline]
    pub(super) fn size(&mut self, w: u64, h: u64) {
        self.write_size_pair(self.st.size, w, h);
    }

    #[inline]
    pub(super) fn max_size(&mut self, w: u64, h: u64) {
        self.write_size_pair(self.st.max_size, w, h);
    }

    #[inline]
    pub(super) fn min_width(&mut self, len: u64) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.min_size`.
        unsafe {
            self.base
                .add(self.st.min_size)
                .cast::<u64>()
                .write_unaligned(len);
        }
    }

    #[inline]
    pub(super) fn min_height(&mut self, len: u64) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.min_size + 8`.
        unsafe {
            self.base
                .add(self.st.min_size + 8)
                .cast::<u64>()
                .write_unaligned(len);
        }
    }

    #[inline]
    pub(super) fn bg(&mut self, hsla: Hsla) {
        // SAFETY: `Option<Fill>` (`0x48` bytes): `[+0] = 0 (Solid)`, `[+4] = 0 (Some)`, `[+8..+24] = Hsla`.
        unsafe {
            let dst = self.base.add(self.st.background);
            std::ptr::write_bytes(dst, 0, 0x48);
            dst.add(8).cast::<Hsla>().write_unaligned(hsla);
        }
    }

    #[inline]
    pub(super) fn border_color(&mut self, hsla: Hsla) {
        self.write_opt_hsla(self.st.border_color, hsla);
    }

    #[inline]
    pub(super) fn text_color(&mut self, hsla: Hsla) {
        self.write_opt_hsla(self.st.text_color, hsla);
    }

    #[inline]
    pub(super) fn opacity(&mut self, val: f32) {
        self.write_opt_f32(self.st.opacity, val);
    }

    #[inline]
    pub(super) fn flex_grow(&mut self, val: f32) {
        self.write_opt_f32(self.st.flex_grow, val);
    }

    #[inline]
    pub(super) fn flex_shrink(&mut self, val: f32) {
        self.write_opt_f32(self.st.flex_shrink, val);
    }

    #[inline]
    pub(super) fn font_weight(&mut self, val: f32) {
        self.write_opt_f32(self.st.font_weight, val);
    }

    #[inline]
    pub(super) fn font_size(&mut self, px: f32) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.font_size`.
        unsafe {
            self.base
                .add(self.st.font_size)
                .cast::<u64>()
                .write_unaligned(gpui_px(px));
        }
    }

    #[inline]
    pub(super) fn line_height(&mut self, px: f32) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.line_height`.
        unsafe {
            self.base
                .add(self.st.line_height)
                .cast::<u64>()
                .write_unaligned(gpui_px(px));
        }
    }

    #[inline]
    pub(super) fn position(&mut self, pos: u8) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.position`.
        unsafe {
            *self.base.add(self.st.position) = pos;
        }
    }

    #[inline]
    pub(super) fn overflow(&mut self, x: u8, y: u8) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.overflow`.
        unsafe {
            *self.base.add(self.st.overflow) = x;
            *self.base.add(self.st.overflow + 1) = y;
        }
    }

    #[inline]
    pub(super) fn align_items(&mut self, align: u8) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.align_items`.
        unsafe {
            *self.base.add(self.st.align_items) = align;
        }
    }

    #[inline]
    pub(super) fn justify_content(&mut self, justify: u8) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.justify_content`.
        unsafe {
            *self.base.add(self.st.justify_content) = justify;
        }
    }

    #[inline]
    pub(super) fn flex_wrap(&mut self, wrap: u8) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.flex_wrap`.
        unsafe {
            *self.base.add(self.st.flex_wrap) = wrap;
        }
    }

    #[inline]
    pub(super) fn cursor(&mut self, cursor: u8) {
        // SAFETY: `self.base` is a valid `StyleRefinement` matching `self.st.mouse_cursor`.
        unsafe {
            *self.base.add(self.st.mouse_cursor) = cursor;
        }
    }
}

fn ui_length(length: UiLength) -> u64 {
    match length {
        UiLength::Px(px) => gpui_px(px),
        UiLength::Fraction(frac) => gpui_frac(frac),
    }
}

impl StyleMut<'_> {
    pub(super) fn apply(&mut self, ui: &UiStyle, color: impl Fn(UiColor) -> Hsla) {
        if let Some([top, right, bottom, left]) = ui.padding {
            self.padding(top, right, bottom, left);
        }
        if let Some([top, right, bottom, left]) = ui.margin {
            self.margin(top, right, bottom, left);
        }
        if let Some(px) = ui.gap {
            self.gap(px, px);
        }
        if let Some(len) = ui.width {
            self.width(ui_length(len));
        }
        if let Some(len) = ui.height {
            self.height(ui_length(len));
        }
        if let Some(len) = ui.min_width {
            self.min_width(ui_length(len));
        }
        if let Some(len) = ui.min_height {
            self.min_height(ui_length(len));
        }
        if let Some(c) = ui.background {
            self.bg(color(c));
        }
        if let Some(c) = ui.text_color {
            self.text_color(color(c));
        }
        if let Some(c) = ui.border_color {
            self.border_color(color(c));
        }
        if let Some(px) = ui.border_width {
            self.border_widths(px, px, px, px);
        }
        if let Some(px) = ui.corner_radius {
            self.corner_radii(px, px, px, px);
        }
        if let Some(value) = ui.opacity {
            self.opacity(value);
        }
        if let Some(px) = ui.font_size {
            self.font_size(px);
        }
        if let Some(weight) = ui.font_weight {
            self.font_weight(weight);
        }
        if let Some(grow) = ui.flex_grow {
            self.flex_grow(grow);
        }
        if let Some(shrink) = ui.flex_shrink {
            self.flex_shrink(shrink);
        }
        if let Some([top, right, bottom, left]) = ui.absolute_inset {
            self.position(POSITION_ABSOLUTE);
            self.inset(top, right, bottom, left);
        }
    }
}

pub(crate) unsafe fn write_ui_style(base: *mut u8, st: StyleOffsets, ui: &UiStyle) {
    let mut style = unsafe { StyleMut::new(base, st) };
    style.apply(ui, super::ui_color);
}
