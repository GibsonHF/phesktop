//! Low-level Win32 GDI primitives (`RoundRect`, `Ellipse`, lines, ClearType text, and medallion)
//! for the Discord Dark/Ash update popup and toast.

use std::ffi::c_void;
use std::ptr;

use crate::windows::win32::{scale_px, DeleteObject, Rect, SelectObject};

use super::layout::{PromptHit, PromptRect};
use super::style::{
    Color, MEDALLION_BLURPLE_BG, MEDALLION_BLURPLE_FG, MEDALLION_BLURPLE_RING, MEDALLION_GREEN_BG,
    MEDALLION_GREEN_FG, MEDALLION_GREEN_RING, MEDALLION_RED_BG, MEDALLION_RED_FG,
    MEDALLION_RED_RING, MEDALLION_WARN_BG, MEDALLION_WARN_FG, MEDALLION_WARN_RING, TEXT_WHITE,
};
use super::{PromptHeaderMeta, PromptProgress, PromptTone};

pub(super) const TRANSPARENT_BK: i32 = 1;
pub(super) const DT_LEFT: u32 = 0x0000;
pub(super) const DT_CENTER: u32 = 0x0001;
pub(super) const DT_RIGHT: u32 = 0x0002;
pub(super) const DT_VCENTER: u32 = 0x0004;
pub(super) const DT_WORDBREAK: u32 = 0x0010;
pub(super) const DT_SINGLELINE: u32 = 0x0020;
const DT_CALCRECT: u32 = 0x0400;
pub(super) const DT_NOPREFIX: u32 = 0x0800;
pub(super) const DT_END_ELLIPSIS: u32 = 0x8000;

pub(super) const FW_NORMAL: i32 = 400;
pub(super) const FW_MEDIUM: i32 = 500;
pub(super) const FW_SEMIBOLD: i32 = 600;
pub(super) const FW_BOLD: i32 = 700;
const DEFAULT_CHARSET: u32 = 1;
const OUT_DEFAULT_PRECIS: u32 = 0;
const CLIP_DEFAULT_PRECIS: u32 = 0;
const CLEARTYPE_QUALITY: u32 = 5;
const DEFAULT_PITCH: u32 = 0;
const PS_SOLID: i32 = 0;
const PS_NULL: i32 = 5;

// SAFETY: Standard Windows SDK `user32.dll` symbol declarations matching Win32 ABI.
#[link(name = "user32")]
unsafe extern "system" {
    fn DrawTextW(hdc: *mut c_void, text: *const u16, len: i32, rect: *mut Rect, fmt: u32) -> i32;
    fn FillRect(hdc: *mut c_void, rect: *const Rect, brush: *mut c_void) -> i32;
}

// SAFETY: Standard Windows SDK `gdi32.dll` symbol declarations matching Win32 ABI.
#[link(name = "gdi32")]
unsafe extern "system" {
    pub(super) fn CreateCompatibleBitmap(hdc: *mut c_void, cx: i32, cy: i32) -> *mut c_void;
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn CreatePen(style: i32, width: i32, color: u32) -> *mut c_void;
    fn RoundRect(
        hdc: *mut c_void,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        w: i32,
        h: i32,
    ) -> i32;
    fn Ellipse(hdc: *mut c_void, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn MoveToEx(hdc: *mut c_void, x: i32, y: i32, prev: *mut c_void) -> i32;
    fn LineTo(hdc: *mut c_void, x: i32, y: i32) -> i32;
    pub(super) fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_prec: u32,
        clip_prec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> *mut c_void;
}

#[derive(Clone, Debug)]
pub(super) enum WinRenderMode {
    Plain {
        title: String,
        body: String,
    },
    Prompt {
        tone: PromptTone,
        title: String,
        header_meta: PromptHeaderMeta,
        body: String,
        primary_label: String,
        secondary_label: Option<String>,
        single_button: bool,
        show_close: bool,
        progress: PromptProgress,
        is_busy: bool,
        is_error: bool,
        is_complete: bool,
        hover: PromptHit,
        displayed_progress: f64,
        shimmer_pos: f64,
        icon_bob_px: f64,
        medallion_pulse: f64,
    },
}

pub(super) fn s(v: f64, dpi: u32) -> i32 {
    scale_px(v.round() as i32, dpi)
}

pub(super) fn to_rect(r: PromptRect, dpi: u32) -> Rect {
    Rect {
        left: s(r.x, dpi),
        top: s(r.y, dpi),
        right: s(r.x + r.width, dpi),
        bottom: s(r.y + r.height, dpi),
    }
}

pub(super) unsafe fn fill_rect(hdc: *mut c_void, rc: Rect, fill: Color) {
    // SAFETY: Caller passes a valid paint DC; created brush is checked and deleted cleanly.
    unsafe {
        let brush = CreateSolidBrush(fill.colorref_over_card());
        if !brush.is_null() {
            let _ = FillRect(hdc, &rc, brush);
            DeleteObject(brush);
        }
    }
}

pub(super) unsafe fn draw_round_box(
    hdc: *mut c_void,
    rc: Rect,
    radius_px: i32,
    fill: Color,
    border: Option<(Color, i32)>,
) {
    // SAFETY: Caller passes a valid paint DC; every created GDI object is deselected before deletion.
    unsafe {
        let brush = CreateSolidBrush(fill.colorref_over_card());
        let pen = match border {
            Some((col, w)) => CreatePen(PS_SOLID, w.max(1), col.colorref_over_card()),
            None => CreatePen(PS_NULL, 0, 0),
        };
        let old_b = if !brush.is_null() {
            SelectObject(hdc, brush)
        } else {
            ptr::null_mut()
        };
        let old_p = if !pen.is_null() {
            SelectObject(hdc, pen)
        } else {
            ptr::null_mut()
        };
        let d = (radius_px * 2).max(2);
        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, d, d);
        if !old_b.is_null() {
            SelectObject(hdc, old_b);
        }
        if !old_p.is_null() {
            SelectObject(hdc, old_p);
        }
        if !brush.is_null() {
            DeleteObject(brush);
        }
        if !pen.is_null() {
            DeleteObject(pen);
        }
    }
}

pub(super) unsafe fn draw_line(
    hdc: *mut c_void,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    width: i32,
    col: Color,
) {
    // SAFETY: Valid paint DC; pen deselected and deleted before returning.
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), col.colorref_over_card());
        let old_p = if !pen.is_null() {
            SelectObject(hdc, pen)
        } else {
            ptr::null_mut()
        };
        let _ = MoveToEx(hdc, x1, y1, ptr::null_mut());
        let _ = LineTo(hdc, x2, y2);
        if !old_p.is_null() {
            SelectObject(hdc, old_p);
        }
        if !pen.is_null() {
            DeleteObject(pen);
        }
    }
}

pub(super) struct TextStyle {
    pub(super) px: i32,
    pub(super) weight: i32,
    pub(super) color: Color,
    pub(super) fmt: u32,
}

pub(super) unsafe fn draw_text(
    hdc: *mut c_void,
    text: &str,
    face: &[u16],
    rc: &mut Rect,
    st: TextStyle,
) {
    if text.is_empty() {
        return;
    }
    let text_w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let len = i32::try_from(text_w.len().saturating_sub(1)).unwrap_or(i32::MAX);
    // SAFETY: Valid DC, NUL-terminated UTF-16 buffers, font deselected and deleted cleanly.
    unsafe {
        let font = CreateFontW(
            -st.px.max(9),
            0,
            0,
            0,
            st.weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH,
            face.as_ptr(),
        );
        let old_f = if !font.is_null() {
            SelectObject(hdc, font)
        } else {
            ptr::null_mut()
        };
        SetTextColor(hdc, st.color.colorref_over_card());
        let _ = DrawTextW(hdc, text_w.as_ptr(), len, rc, st.fmt);
        if !old_f.is_null() {
            SelectObject(hdc, old_f);
        }
        if !font.is_null() {
            DeleteObject(font);
        }
    }
}

pub(super) unsafe fn measure_text_width(
    hdc: *mut c_void,
    text: &str,
    face: &[u16],
    px: i32,
    weight: i32,
) -> i32 {
    let mut rc = Rect::default();
    // SAFETY: `DT_CALCRECT` measures without painting.
    unsafe {
        draw_text(
            hdc,
            text,
            face,
            &mut rc,
            TextStyle {
                px,
                weight,
                color: TEXT_WHITE,
                fmt: DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT,
            },
        );
    }
    rc.width()
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw_medallion(
    hdc: *mut c_void,
    r: PromptRect,
    dpi: u32,
    tone: PromptTone,
    is_error: bool,
    is_info: bool,
    bob_px: f64,
    pulse: f64,
) {
    let p = pulse.clamp(0.0, 1.0);
    let (bg, ring, fg) = if is_error {
        (MEDALLION_RED_BG, MEDALLION_RED_RING, MEDALLION_RED_FG)
    } else if is_info {
        (MEDALLION_BLURPLE_BG, MEDALLION_BLURPLE_RING, MEDALLION_BLURPLE_FG)
    } else {
        match tone {
            PromptTone::Success => (MEDALLION_GREEN_BG, MEDALLION_GREEN_RING, MEDALLION_GREEN_FG),
            PromptTone::Warning => (MEDALLION_WARN_BG, MEDALLION_WARN_RING, MEDALLION_WARN_FG),
            PromptTone::Update => (
                Color::rgba(
                    MEDALLION_BLURPLE_BG.r,
                    MEDALLION_BLURPLE_BG.g,
                    MEDALLION_BLURPLE_BG.b,
                    MEDALLION_BLURPLE_BG.a + 0.12 * p,
                ),
                Color::rgba(
                    MEDALLION_BLURPLE_RING.r,
                    MEDALLION_BLURPLE_RING.g,
                    MEDALLION_BLURPLE_RING.b,
                    MEDALLION_BLURPLE_RING.a + 0.24 * p,
                ),
                MEDALLION_BLURPLE_FG,
            ),
        }
    };
    let rc = to_rect(r, dpi);
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let sw = scale_px(2, dpi).max(1);
    // SAFETY: Draws circular medallion + vector glyph inside valid paint DC; guards null handles.
    unsafe {
        let brush = CreateSolidBrush(bg.colorref_over_card());
        let pen = CreatePen(PS_SOLID, scale_px(1, dpi).max(1), ring.colorref_over_card());
        let old_b = if !brush.is_null() {
            SelectObject(hdc, brush)
        } else {
            ptr::null_mut()
        };
        let old_p = if !pen.is_null() {
            SelectObject(hdc, pen)
        } else {
            ptr::null_mut()
        };
        let _ = Ellipse(hdc, rc.left, rc.top, rc.right, rc.bottom);
        if !old_b.is_null() {
            SelectObject(hdc, old_b);
        }
        if !old_p.is_null() {
            SelectObject(hdc, old_p);
        }
        if !brush.is_null() {
            DeleteObject(brush);
        }
        if !pen.is_null() {
            DeleteObject(pen);
        }

        if is_error {
            draw_line(hdc, cx, cy - s(5.0, dpi), cx, cy + s(1.5, dpi), sw, fg);
            draw_line(hdc, cx, cy + s(4.5, dpi), cx, cy + s(5.5, dpi), sw, fg);
        } else if is_info {
            draw_line(hdc, cx, cy - s(5.5, dpi), cx, cy - s(4.5, dpi), sw, fg);
            draw_line(hdc, cx, cy - s(1.5, dpi), cx, cy + s(5.5, dpi), sw, fg);
        } else {
            match tone {
                PromptTone::Success => {
                    draw_line(hdc, cx - s(5.0, dpi), cy, cx - s(1.5, dpi), cy + s(4.0, dpi), sw, fg);
                    draw_line(hdc, cx - s(1.5, dpi), cy + s(4.0, dpi), cx + s(5.5, dpi), cy - s(4.0, dpi), sw, fg);
                }
                PromptTone::Warning => {
                    let top = (cx, cy - s(7.0, dpi));
                    let br = (cx + s(7.2, dpi), cy + s(5.8, dpi));
                    let bl = (cx - s(7.2, dpi), cy + s(5.8, dpi));
                    draw_line(hdc, top.0, top.1, br.0, br.1, sw, fg);
                    draw_line(hdc, br.0, br.1, bl.0, bl.1, sw, fg);
                    draw_line(hdc, bl.0, bl.1, top.0, top.1, sw, fg);
                    draw_line(hdc, cx, cy - s(2.6, dpi), cx, cy + s(0.8, dpi), sw, fg);
                    draw_line(hdc, cx, cy + s(2.5, dpi), cx, cy + s(3.4, dpi), sw, fg);
                }
                PromptTone::Update => {
                    let ay = s(bob_px, dpi);
                    draw_line(hdc, cx, cy - s(6.0, dpi) + ay, cx, cy + s(2.0, dpi) + ay, sw, fg);
                    draw_line(hdc, cx - s(4.0, dpi), cy - s(1.5, dpi) + ay, cx, cy + s(2.5, dpi) + ay, sw, fg);
                    draw_line(hdc, cx + s(4.0, dpi), cy - s(1.5, dpi) + ay, cx, cy + s(2.5, dpi) + ay, sw, fg);
                    draw_line(hdc, cx - s(5.5, dpi), cy + s(5.5, dpi), cx + s(5.5, dpi), cy + s(5.5, dpi), sw, fg);
                }
            }
        }
    }
}
