//! Core GPUI `Builder` struct and low-level `RawDiv` container, flex, scroll, and mouse primitives.

use std::ffi::c_void;

use crate::theme_hook::LivePalette;

use super::actions::{box_ptr_for_action, Action};
use super::callbacks::{ACTION_MD_VTBL, BACKDROP_MD_VTBL, RESTART_MD_VTBL};
use super::raw_div::{intern, RawAnyElement, RawButton, RawDiv, RawImg, RcFnVtbl, SharedString};
use super::style::{
    gpui_frac, gpui_px, StyleMut, ALIGN_CENTER, FLEX_WRAP, JUSTIFY_SPACE_BETWEEN, OVERFLOW_HIDDEN,
    OVERFLOW_SCROLL,
};
use super::symbols::GpuiSymbols;

pub(super) struct Builder {
    pub(super) sym: &'static GpuiSymbols,
    pub(super) pal: LivePalette,
}

impl Builder {
    pub(super) fn new(sym: &'static GpuiSymbols) -> Self {
        Self {
            sym,
            pal: crate::theme_hook::live_palette(),
        }
    }

    pub(super) fn raw_div(&self) -> RawDiv {
        let mut d = RawDiv::zeroed();
        unsafe { (self.sym.div_new)(&raw mut d, self.sym.caller_loc) };
        d
    }

    pub(super) fn flex(&self, mut d: RawDiv) -> RawDiv {
        let mut out = RawDiv::zeroed();
        unsafe { (self.sym.div_flex)(&raw mut out, &raw mut d) };
        out
    }

    pub(super) fn flex_col(&self, mut d: RawDiv) -> RawDiv {
        let mut out = RawDiv::zeroed();
        unsafe { (self.sym.div_flex_col)(&raw mut out, &raw mut d) };
        out
    }

    pub(super) fn style_div(&self, mut d: RawDiv, f: impl FnOnce(&mut StyleMut<'_>)) -> RawDiv {
        if let (Some(style_mut), Some(st)) = (self.sym.div_style_mut, self.sym.style) {
            let ptr = unsafe { style_mut(&raw mut d) };
            if !ptr.is_null() {
                // SAFETY: `div_style_mut` returned a valid unique `&mut StyleRefinement` inside `d`.
                let mut style = unsafe { StyleMut::new(ptr, st) };
                f(&mut style);
            }
        }
        d
    }

    pub(super) fn push_div(&self, mut parent: RawDiv, mut child: RawDiv) -> RawDiv {
        let mut out = RawDiv::zeroed();
        unsafe { (self.sym.div_child_div)(&raw mut out, &raw mut parent, &raw mut child) };
        out
    }

    pub(super) fn push_any(&self, mut parent: RawDiv, mut elem: RawAnyElement) -> RawDiv {
        if let Some(push) = self.sym.div_push_any {
            unsafe { push(parent.as_mut_ptr().add(0x40).cast(), &raw mut elem) };
        }
        parent
    }

    pub(super) fn with_id(&self, mut d: RawDiv, id: &str) -> RawDiv {
        if let Some(div_id) = self.sym.div_id {
            let s = intern(id);
            let mut out = RawDiv::zeroed();
            unsafe { div_id(&raw mut out, &raw mut d, s.as_ptr(), s.len()) };
            return out;
        }
        d
    }

    pub(super) fn occlude(&self, mut d: RawDiv) -> RawDiv {
        if let (Some(inter_fn), Some(off)) =
            (self.sym.div_interactivity, self.sym.interactivity_occlude_off)
        {
            let inter = unsafe { inter_fn(&raw mut d) };
            if !inter.is_null() {
                unsafe { *inter.add(off) = 1 };
            }
        }
        d
    }

    fn on_mouse_down_data(
        &self,
        mut d: RawDiv,
        data: *const c_void,
        vtbl: &'static RcFnVtbl,
    ) -> RawDiv {
        if let (Some(inter_fn), Some(vec_off), Some(grow_fn)) = (
            self.sym.div_interactivity,
            self.sym.mouse_down_vec_off,
            self.sym.raw_vec_grow,
        ) {
            let inter = unsafe { inter_fn(&raw mut d) };
            if !inter.is_null() {
                unsafe {
                    let vec_ptr = inter.add(vec_off);
                    let cap = vec_ptr.cast::<usize>().read_unaligned();
                    let len = vec_ptr.add(0x10).cast::<usize>().read_unaligned();
                    if len == cap {
                        grow_fn(vec_ptr.cast());
                    }
                    let buf = vec_ptr
                        .add(0x08)
                        .cast::<*mut [*const c_void; 2]>()
                        .read_unaligned();
                    if !buf.is_null() {
                        buf.add(len)
                            .write([data, (vtbl as *const RcFnVtbl).cast()]);
                        vec_ptr.add(0x10).cast::<usize>().write_unaligned(len + 1);
                    }
                }
            }
        }
        d
    }

    fn on_mouse_down_vtable(&self, d: RawDiv, vtbl: &'static RcFnVtbl) -> RawDiv {
        self.on_mouse_down_data(d, std::ptr::dangling::<c_void>(), vtbl)
    }

    pub(super) fn on_mouse_down_action(&self, d: RawDiv, action: Action) -> RawDiv {
        let ptr = box_ptr_for_action(action);
        self.on_mouse_down_data(d, ptr.cast(), &ACTION_MD_VTBL)
    }

    pub(super) fn on_mouse_down_close(&self, d: RawDiv) -> RawDiv {
        self.on_mouse_down_vtable(d, &BACKDROP_MD_VTBL)
    }

    pub(super) fn on_mouse_down_restart(&self, d: RawDiv) -> RawDiv {
        self.on_mouse_down_vtable(d, &RESTART_MD_VTBL)
    }

    /// Renders a native GPUI `Img` from an `https://` URL directly into `parent`.
    pub(super) fn push_img_url(
        &self,
        mut parent: RawDiv,
        id: &str,
        url: &str,
        size_px: f32,
        radius_px: f32,
    ) -> Option<RawDiv> {
        let (Some(from_url), Some(into_elem), Some(child_img), Some(st)) = (
            self.sym.img_from_url,
            self.sym.img_into_element,
            self.sym.div_child_img,
            self.sym.style,
        ) else {
            return None;
        };
        let url_s = intern(url);
        let id_s = intern(id);
        let handle = unsafe { from_url(url_s.as_ptr(), url_s.len()) };
        if handle.is_null() {
            return None;
        }
        let mut raw_img = RawImg::zeroed();
        unsafe {
            into_elem(&raw mut raw_img, handle, id_s.as_ptr(), id_s.len());
            // `StyleRefinement` is embedded inline at offset 0 of `gpui::Img`.
            let mut style = StyleMut::new(raw_img.as_mut_ptr(), st);
            style.size(gpui_px(size_px), gpui_px(size_px));
            style.corner_radii(radius_px, radius_px, radius_px, radius_px);
            style.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
        }
        let mut out = RawDiv::zeroed();
        unsafe { child_img(&raw mut out, &raw mut parent, &raw mut raw_img) };
        Some(out)
    }

    pub(super) fn push_stateful_div(&self, parent: RawDiv, mut child: RawDiv) -> RawDiv {
        if let (Some(st_any), Some(_)) = (self.sym.stateful_into_any, self.sym.div_push_any) {
            let mut any = std::mem::MaybeUninit::<RawAnyElement>::zeroed();
            unsafe { st_any(any.as_mut_ptr(), &raw mut child) };
            return self.push_any(parent, unsafe { any.assume_init() });
        }
        self.push_div(parent, child)
    }

    pub(super) fn scroll_v_stack(&self, id: &str, gap_px: f32, pad_v: f32, pad_h: f32) -> RawDiv {
        let d = self.flex_col(self.flex(self.raw_div()));
        let d = self.with_id(d, id);
        self.style_div(d, |s| {
            s.gap(gap_px, gap_px);
            s.width(gpui_frac(1.0));
            s.flex_grow(1.0);
            s.flex_shrink(1.0);
            s.min_height(gpui_px(0.0));
            s.padding(pad_v, pad_h, pad_v, pad_h);
            s.overflow(OVERFLOW_HIDDEN, OVERFLOW_SCROLL);
        })
    }

    pub(super) fn push_button(&self, mut parent: RawDiv, mut btn: RawButton) -> RawDiv {
        if let Some(child_btn) = self.sym.div_child_button {
            let mut out = RawDiv::zeroed();
            unsafe { child_btn(&raw mut out, &raw mut parent, &raw mut btn) };
            return out;
        }
        // Fallback via ActionRow if div_child_button is missing.
        let empty = SharedString::from_static("");
        let mut row = RawDiv::zeroed();
        unsafe {
            (self.sym.action_row)(&raw mut row, &raw const empty, &raw const empty, &raw mut btn)
        };
        self.push_div(parent, row)
    }

    pub(super) fn push_str(&self, mut parent: RawDiv, text: &str) -> RawDiv {
        if let Some(child_str) = self.sym.div_child_str {
            let ss = SharedString::from_interned(text);
            let mut out = RawDiv::zeroed();
            unsafe { child_str(&raw mut out, &raw mut parent, &raw const ss) };
            return out;
        }
        self.push_div(parent, self.text_block(text, ""))
    }

    pub(super) fn v_stack(&self, gap_px: f32) -> RawDiv {
        let d = self.flex_col(self.flex(self.raw_div()));
        self.style_div(d, |s| {
            s.gap(gap_px, gap_px);
            s.width(gpui_frac(1.0));
        })
    }

    pub(super) fn h_row_auto(&self, gap_px: f32, wrap: bool) -> RawDiv {
        let d = self.flex(self.raw_div());
        self.style_div(d, |s| {
            s.gap(gap_px, gap_px);
            s.align_items(ALIGN_CENTER);
            if wrap {
                s.flex_wrap(FLEX_WRAP);
            }
        })
    }

    pub(super) fn h_row(&self, gap_px: f32, space_between: bool, wrap: bool) -> RawDiv {
        let d = self.flex(self.raw_div());
        self.style_div(d, |s| {
            s.gap(gap_px, gap_px);
            s.width(gpui_frac(1.0));
            s.align_items(ALIGN_CENTER);
            if space_between {
                s.justify_content(JUSTIFY_SPACE_BETWEEN);
            }
            if wrap {
                s.flex_wrap(FLEX_WRAP);
            }
        })
    }

    pub(super) fn text_block(&self, title: &str, subtitle: &str) -> RawDiv {
        let t = SharedString::from_interned(title);
        let s = SharedString::from_interned(subtitle);
        let mut out = RawDiv::zeroed();
        unsafe { (self.sym.text_block)(&raw mut out, &raw const t, &raw const s) };
        out
    }

    pub(super) fn write_any(&self, mut div: RawDiv, sret: *mut RawAnyElement) {
        unsafe {
            (self.sym.div_into_any)(sret, &raw mut div);
        }
    }

    pub(super) fn div_into_any(&self, div: RawDiv) -> RawAnyElement {
        let mut out = std::mem::MaybeUninit::<RawAnyElement>::zeroed();
        self.write_any(div, out.as_mut_ptr());
        // SAFETY: `write_any` initializes `out` via `div_into_any`.
        unsafe { out.assume_init() }
    }
}
