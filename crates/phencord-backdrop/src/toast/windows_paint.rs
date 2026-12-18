//! Double-buffered Win32 GDI card composer for the Discord Dark/Ash update popup and toast.

use std::ffi::c_void;
use std::sync::atomic::Ordering;

use crate::windows::win32::{
    scale_px, window_dpi, BitBlt, CreateCompatibleDC, DeleteDC, DeleteObject, GetClientRect, Rect,
    SelectObject, SRCCOPY,
};

use super::layout::{PromptHit, PromptLayout, PromptRect};
use super::style::{
    BTN_PRIMARY_BG, BTN_PRIMARY_BUSY, BTN_PRIMARY_DONE, BTN_PRIMARY_HOVER, BTN_SECONDARY_BG,
    BTN_SECONDARY_HOVER, BTN_SUCCESS_HOVER, BUTTON_RADIUS, CARD_BG, CARD_BORDER, CARD_RADIUS,
    CLOSE_FG, CLOSE_HOVER_BG, CLOSE_HOVER_FG, CLOSE_RADIUS, PILL_NEW_BG, PILL_NEW_BORDER,
    PILL_OLD_BG, PILL_OLD_BORDER, PILL_RADIUS, PILL_SUCCESS_BG, PILL_SUCCESS_BORDER,
    PILL_SUCCESS_FG, PILL_WARN_BG, PILL_WARN_BORDER, PILL_WARN_FG, PROGRESS_HEIGHT, TEXT_BODY,
    TEXT_BUSY, TEXT_ERROR, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_SUCCESS, TEXT_WHITE,
    TRACK_BG, TRACK_FILL_BLURPLE, TRACK_FILL_GREEN, TRACK_FILL_SHIMMER,
};
use super::windows::DWM_ROUNDED;
use super::windows_gdi::{
    draw_line, draw_medallion, draw_round_box, draw_text, fill_rect, measure_text_width, s,
    to_rect, CreateCompatibleBitmap, SetBkMode, TextStyle, WinRenderMode, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    FW_BOLD, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, TRANSPARENT_BK,
};
use super::{PromptHeaderMeta, PromptProgress, PromptTone};

unsafe fn draw_header_meta(
    hdc: *mut c_void,
    face: &[u16],
    row: PromptRect,
    dpi: u32,
    meta: &PromptHeaderMeta,
    tone: PromptTone,
) {
    let (left_text, right_text, show_arrow) = match meta {
        PromptHeaderMeta::VersionTransition { current, target } => {
            (current.as_str(), target.as_str(), true)
        }
        PromptHeaderMeta::StatusBadges { subject, status } => {
            (subject.as_str(), status.as_str(), false)
        }
    };
    let (accent_bg, accent_border, accent_fg) = match tone {
        PromptTone::Success => (PILL_SUCCESS_BG, PILL_SUCCESS_BORDER, PILL_SUCCESS_FG),
        PromptTone::Warning => (PILL_WARN_BG, PILL_WARN_BORDER, PILL_WARN_FG),
        PromptTone::Update => (PILL_NEW_BG, PILL_NEW_BORDER, TEXT_WHITE),
    };
    let px = s(12.0, dpi);
    let mut x = s(row.x, dpi);
    let y0 = s(row.y, dpi);
    let y1 = s(row.y + row.height, dpi);
    let max_x = s(row.x + row.width, dpi);
    let rad = s(PILL_RADIUS, dpi);

    // SAFETY: Measures and draws header pill pair inside valid paint DC.
    unsafe {
        if !left_text.is_empty() {
            let tw = measure_text_width(hdc, left_text, face, px, FW_MEDIUM);
            let max_left = if show_arrow { s(108.0, dpi) } else { s(156.0, dpi) };
            let pw = (tw + s(12.0, dpi)).min(max_left);
            let mut rc = Rect { left: x, top: y0, right: x + pw, bottom: y1 };
            draw_round_box(hdc, rc, rad, PILL_OLD_BG, Some((PILL_OLD_BORDER, 1)));
            draw_text(hdc, left_text, face, &mut rc, TextStyle {
                px,
                weight: FW_MEDIUM,
                color: TEXT_BODY,
                fmt: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            });
            x += pw;
            if !right_text.is_empty() {
                if show_arrow && x + s(20.0, dpi) < max_x {
                    x += s(4.0, dpi);
                    let mut arrow_rc = Rect { left: x, top: y0, right: x + s(14.0, dpi), bottom: y1 };
                    draw_text(hdc, "→", face, &mut arrow_rc, TextStyle {
                        px,
                        weight: FW_MEDIUM,
                        color: TEXT_MUTED,
                        fmt: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    });
                    x += s(18.0, dpi);
                } else {
                    x += s(6.0, dpi);
                }
            }
        }
        if !right_text.is_empty() && x + s(28.0, dpi) <= max_x {
            let tw = measure_text_width(hdc, right_text, face, px, FW_SEMIBOLD);
            let pw = (tw + s(14.0, dpi)).min((max_x - x).max(s(28.0, dpi)));
            let mut rc = Rect { left: x, top: y0, right: x + pw, bottom: y1 };
            draw_round_box(hdc, rc, rad, accent_bg, Some((accent_border, 1)));
            draw_text(hdc, right_text, face, &mut rc, TextStyle {
                px,
                weight: FW_SEMIBOLD,
                color: accent_fg,
                fmt: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            });
        }
    }
}

unsafe fn draw_progress_bar(
    hdc: *mut c_void,
    track: PromptRect,
    dpi: u32,
    progress: &PromptProgress,
    displayed_progress: f64,
    shimmer_pos: f64,
) {
    let rc = to_rect(track, dpi);
    let r = s(PROGRESS_HEIGHT * 0.5, dpi).max(2);
    // SAFETY: Paints pill track and progress fill inside valid paint DC.
    unsafe {
        draw_round_box(hdc, rc, r, TRACK_BG, None);
        let tw = rc.width();
        match progress {
            PromptProgress::Hidden => {}
            PromptProgress::Complete => draw_round_box(hdc, rc, r, TRACK_FILL_GREEN, None),
            PromptProgress::Determinate { .. } => {
                let fw = ((f64::from(tw) * displayed_progress.clamp(0.0, 1.0)).round() as i32)
                    .clamp(0, tw);
                if fw > 0 {
                    let fill_rc = Rect {
                        left: rc.left,
                        top: rc.top,
                        right: rc.left + fw.max(r * 2),
                        bottom: rc.bottom,
                    };
                    draw_round_box(hdc, fill_rc, r, TRACK_FILL_BLURPLE, None);
                }
            }
            PromptProgress::Indeterminate => {
                let bw = s(96.0, dpi).min(tw);
                let travel = (tw - bw).max(0);
                let left = rc.left + ((f64::from(travel) * shimmer_pos).round() as i32);
                let bar_rc = Rect {
                    left,
                    top: rc.top,
                    right: (left + bw).min(rc.right),
                    bottom: rc.bottom,
                };
                draw_round_box(hdc, bar_rc, r, TRACK_FILL_SHIMMER, None);
            }
        }
    }
}

unsafe fn paint_into_dc(hdc: *mut c_void, rc: Rect, dpi: u32, mode: &WinRenderMode) {
    let face: Vec<u16> = "Segoe UI".encode_utf16().chain(Some(0)).collect();
    // SAFETY: All GDI drawing runs on an owned offscreen compatible DC.
    unsafe {
        SetBkMode(hdc, TRANSPARENT_BK);
        fill_rect(hdc, rc, CARD_BG);
        if !DWM_ROUNDED.load(Ordering::Acquire) {
            draw_round_box(hdc, rc, s(CARD_RADIUS, dpi), CARD_BG, Some((CARD_BORDER, scale_px(1, dpi))));
        }
        match mode {
            WinRenderMode::Plain { title, body } => {
                draw_medallion(
                    hdc,
                    PromptRect::new(14.0, 26.0, 32.0, 32.0),
                    dpi,
                    PromptTone::Update,
                    false,
                    true,
                    0.0,
                    0.0,
                );
                let mut t_rc = Rect {
                    left: s(56.0, dpi),
                    top: s(14.0, dpi),
                    right: rc.right - s(14.0, dpi),
                    bottom: s(34.0, dpi),
                };
                draw_text(hdc, title, &face, &mut t_rc, TextStyle {
                    px: s(15.0, dpi),
                    weight: FW_BOLD,
                    color: TEXT_PRIMARY,
                    fmt: DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                });
                let mut b_rc = Rect {
                    left: s(56.0, dpi),
                    top: s(36.0, dpi),
                    right: rc.right - s(14.0, dpi),
                    bottom: rc.bottom - s(10.0, dpi),
                };
                draw_text(hdc, body, &face, &mut b_rc, TextStyle {
                    px: s(13.0, dpi),
                    weight: FW_NORMAL,
                    color: TEXT_BODY,
                    fmt: DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS,
                });
            }
            WinRenderMode::Prompt {
                tone,
                title,
                header_meta,
                body,
                primary_label,
                secondary_label,
                single_button,
                show_close,
                progress,
                is_busy,
                is_error,
                is_complete,
                hover,
                displayed_progress,
                shimmer_pos,
                icon_bob_px,
                medallion_pulse,
            } => {
                let l = PromptLayout::STANDARD;
                draw_medallion(
                    hdc,
                    l.medallion,
                    dpi,
                    *tone,
                    *is_error,
                    false,
                    *icon_bob_px,
                    *medallion_pulse,
                );
                let mut title_rc = to_rect(if *show_close { l.title } else { l.title_no_close }, dpi);
                draw_text(hdc, title, &face, &mut title_rc, TextStyle {
                    px: s(15.0, dpi),
                    weight: FW_BOLD,
                    color: TEXT_PRIMARY,
                    fmt: DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                });
                draw_header_meta(hdc, &face, l.pills_row, dpi, header_meta, *tone);

                if *show_close {
                    let close_rc = to_rect(l.close_btn, dpi);
                    let close_hov = *hover == PromptHit::CloseButton;
                    if close_hov {
                        draw_round_box(hdc, close_rc, s(CLOSE_RADIUS, dpi), CLOSE_HOVER_BG, None);
                    }
                    let cx = (close_rc.left + close_rc.right) / 2;
                    let cy = (close_rc.top + close_rc.bottom) / 2;
                    let d = s(4.0, dpi);
                    let c_fg = if close_hov { CLOSE_HOVER_FG } else { CLOSE_FG };
                    draw_line(hdc, cx - d, cy - d, cx + d, cy + d, scale_px(2, dpi), c_fg);
                    draw_line(hdc, cx + d, cy - d, cx - d, cy + d, scale_px(2, dpi), c_fg);
                }

                if matches!(progress, PromptProgress::Hidden) {
                    let mut body_rc = to_rect(l.body, dpi);
                    draw_text(hdc, body, &face, &mut body_rc, TextStyle {
                        px: s(13.0, dpi),
                        weight: FW_NORMAL,
                        color: if *is_error { TEXT_ERROR } else { TEXT_BODY },
                        fmt: DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS,
                    });
                } else {
                    let meta = match progress {
                        PromptProgress::Determinate { meta, .. } => meta.as_deref(),
                        _ => None,
                    };
                    let meta_px = if meta.is_some() { s(136.0, dpi) } else { 0 };
                    let mut st_rc = to_rect(l.status_row, dpi);
                    st_rc.right -= meta_px;
                    draw_text(hdc, body, &face, &mut st_rc, TextStyle {
                        px: s(13.0, dpi),
                        weight: FW_MEDIUM,
                        color: if *is_complete { TEXT_SUCCESS } else { TEXT_SECONDARY },
                        fmt: DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                    });
                    if let Some(m) = meta {
                        let mut m_rc = to_rect(l.status_row, dpi);
                        m_rc.left = m_rc.right - meta_px;
                        draw_text(hdc, m, &face, &mut m_rc, TextStyle {
                            px: s(12.0, dpi),
                            weight: FW_MEDIUM,
                            color: TEXT_MUTED,
                            fmt: DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                        });
                    }
                    draw_progress_bar(hdc, l.progress_track, dpi, progress, *displayed_progress, *shimmer_pos);
                }

                let (pri_bg, pri_fg) = if *is_complete {
                    (BTN_PRIMARY_DONE, TEXT_WHITE)
                } else if *is_busy {
                    (BTN_PRIMARY_BUSY, TEXT_BUSY)
                } else if *tone == PromptTone::Success {
                    let bg = if *hover == PromptHit::PrimaryButton {
                        BTN_SUCCESS_HOVER
                    } else {
                        BTN_PRIMARY_DONE
                    };
                    (bg, TEXT_WHITE)
                } else if *hover == PromptHit::PrimaryButton {
                    (BTN_PRIMARY_HOVER, TEXT_WHITE)
                } else {
                    (BTN_PRIMARY_BG, TEXT_WHITE)
                };
                let mut p_rc = to_rect(
                    if *single_button {
                        l.full_primary_btn
                    } else {
                        l.primary_btn
                    },
                    dpi,
                );
                draw_round_box(hdc, p_rc, s(BUTTON_RADIUS, dpi), pri_bg, None);
                draw_text(hdc, primary_label, &face, &mut p_rc, TextStyle {
                    px: s(13.5, dpi),
                    weight: FW_SEMIBOLD,
                    color: pri_fg,
                    fmt: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                });

                if !*single_button {
                    if let Some(sec_label) = secondary_label.as_deref() {
                        let sec_bg = if *hover == PromptHit::SecondaryButton {
                            BTN_SECONDARY_HOVER
                        } else {
                            BTN_SECONDARY_BG
                        };
                        let mut s_rc = to_rect(l.secondary_btn, dpi);
                        draw_round_box(hdc, s_rc, s(BUTTON_RADIUS, dpi), sec_bg, None);
                        draw_text(hdc, sec_label, &face, &mut s_rc, TextStyle {
                            px: s(13.5, dpi),
                            weight: FW_SEMIBOLD,
                            color: TEXT_PRIMARY,
                            fmt: DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
                        });
                    }
                }
            }
        }
    }
}

/// Paints the toast card into `hdc` using a flicker-free compatible backbuffer.
///
/// # Safety
/// Must be called during `WM_PAINT` with a valid `hwnd` and paint `hdc`.
pub(super) unsafe fn paint_toast_buffered(
    hwnd: *mut c_void,
    hdc: *mut c_void,
    mode: &WinRenderMode,
) {
    let mut rc = Rect::default();
    // SAFETY: Queries client rect and DPI, paints offscreen backbuffer, blits once to `hdc`.
    unsafe {
        if GetClientRect(hwnd, &mut rc) == 0 || rc.width() <= 0 || rc.height() <= 0 {
            return;
        }
        let dpi = window_dpi(hwnd);
        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.is_null() {
            paint_into_dc(hdc, rc, dpi, mode);
            return;
        }
        let bmp = CreateCompatibleBitmap(hdc, rc.width(), rc.height());
        if bmp.is_null() {
            DeleteDC(mem_dc);
            paint_into_dc(hdc, rc, dpi, mode);
            return;
        }
        let old_bmp = SelectObject(mem_dc, bmp);
        paint_into_dc(mem_dc, rc, dpi, mode);
        let _ = BitBlt(hdc, 0, 0, rc.width(), rc.height(), mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
    }
}
