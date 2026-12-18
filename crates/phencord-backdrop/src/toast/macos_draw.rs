//! CoreGraphics / AppKit vector primitives for the Discord Dark/Ash update card
//! (card shell, circular medallion, version pills, close icon, and smooth gradient progress bar).

use super::layout::PromptRect;
use super::macos_objc::{
    cls, draw_text_in_rect, measure_text_size, msg_send, ns_color, sel, text_attrs, CGPoint,
    CGRect, Id, NS_FONT_WEIGHT_MEDIUM, NS_FONT_WEIGHT_SEMIBOLD, NS_LINE_BREAK_TRUNCATE_TAIL,
    NS_TEXT_ALIGN_CENTER,
};
use super::style::{
    Color, BUTTON_RADIUS, CARD_BG, CARD_BORDER, CARD_RADIUS, CLOSE_FG, CLOSE_HOVER_BG,
    CLOSE_HOVER_FG, CLOSE_RADIUS, MEDALLION_BLURPLE_BG, MEDALLION_BLURPLE_FG,
    MEDALLION_BLURPLE_RING, MEDALLION_GREEN_BG, MEDALLION_GREEN_FG, MEDALLION_GREEN_RING,
    MEDALLION_RED_BG, MEDALLION_RED_FG, MEDALLION_RED_RING, MEDALLION_WARN_BG, MEDALLION_WARN_FG,
    MEDALLION_WARN_RING, PILL_NEW_BG, PILL_NEW_BORDER, PILL_OLD_BG, PILL_OLD_BORDER, PILL_RADIUS,
    PILL_SUCCESS_BG, PILL_SUCCESS_BORDER, PILL_SUCCESS_FG, PILL_WARN_BG, PILL_WARN_BORDER,
    PILL_WARN_FG, PROGRESS_HEIGHT, TEXT_BODY, TEXT_MUTED, TEXT_WHITE, TRACK_BG,
    TRACK_FILL_BLURPLE, TRACK_FILL_GREEN, TRACK_FILL_SHIMMER,
};
use super::{PromptHeaderMeta, PromptProgress, PromptTone};

pub(super) fn to_cg(r: PromptRect) -> CGRect {
    CGRect::new(r.x, r.y, r.width, r.height)
}

pub(super) unsafe fn fill_rounded_rect(rect: CGRect, radius: f64, fill: Color) {
    // SAFETY: Caller runs inside an active AppKit `drawRect:` graphics context.
    unsafe {
        let path: Id = msg_send!(
            cls(c"NSBezierPath"),
            sel(c"bezierPathWithRoundedRect:xRadius:yRadius:");
            (rect, CGRect), (radius, f64), (radius, f64)
            => Id
        );
        let col = ns_color(fill);
        msg_send!(col, sel(c"setFill") => ());
        msg_send!(path, sel(c"fill") => ());
    }
}

pub(super) unsafe fn stroke_rounded_rect(rect: CGRect, radius: f64, width: f64, stroke: Color) {
    // SAFETY: Caller runs inside an active AppKit `drawRect:` graphics context.
    unsafe {
        let path: Id = msg_send!(
            cls(c"NSBezierPath"),
            sel(c"bezierPathWithRoundedRect:xRadius:yRadius:");
            (rect, CGRect), (radius, f64), (radius, f64)
            => Id
        );
        msg_send!(path, sel(c"setLineWidth:"); (width, f64) => ());
        let col = ns_color(stroke);
        msg_send!(col, sel(c"setStroke") => ());
        msg_send!(path, sel(c"stroke") => ());
    }
}

unsafe fn fill_rounded_gradient(rect: CGRect, radius: f64, start: Color, end: Color) {
    // SAFETY: Draws a smooth horizontal `NSGradient` inside an `NSBezierPath` rounded pill.
    unsafe {
        let path: Id = msg_send!(
            cls(c"NSBezierPath"),
            sel(c"bezierPathWithRoundedRect:xRadius:yRadius:");
            (rect, CGRect), (radius, f64), (radius, f64)
            => Id
        );
        let grad_alloc: Id = msg_send!(cls(c"NSGradient"), sel(c"alloc") => Id);
        let grad: Id = msg_send!(
            grad_alloc,
            sel(c"initWithStartingColor:endingColor:");
            (ns_color(start), Id), (ns_color(end), Id)
            => Id
        );
        if !grad.is_null() {
            msg_send!(grad, sel(c"drawInBezierPath:angle:"); (path, Id), (0.0f64, f64) => ());
            msg_send!(grad, sel(c"release") => ());
        } else {
            fill_rounded_rect(rect, radius, start);
        }
    }
}

pub(super) unsafe fn draw_card_shell(bounds: CGRect) {
    let inset = CGRect::new(
        bounds.origin.x + 0.5,
        bounds.origin.y + 0.5,
        (bounds.size.width - 1.0).max(2.0),
        (bounds.size.height - 1.0).max(2.0),
    );
    // SAFETY: Draws rounded `#242429` Discord Dark/Ash card with crisp `1px` `#393a41` border.
    unsafe {
        fill_rounded_rect(inset, CARD_RADIUS, CARD_BG);
        stroke_rounded_rect(inset, CARD_RADIUS, 1.0, CARD_BORDER);
    }
}

unsafe fn draw_stroke_polyline(pts: &[CGPoint], line_width: f64, color: Color) {
    if pts.len() < 2 {
        return;
    }
    // SAFETY: Builds autoreleased `NSBezierPath` with rounded caps/joins in current context.
    unsafe {
        let path: Id = msg_send!(cls(c"NSBezierPath"), sel(c"bezierPath") => Id);
        msg_send!(path, sel(c"setLineWidth:"); (line_width, f64) => ());
        msg_send!(path, sel(c"setLineCapStyle:"); (1usize, usize) => ());
        msg_send!(path, sel(c"setLineJoinStyle:"); (1usize, usize) => ());
        msg_send!(path, sel(c"moveToPoint:"); (pts[0], CGPoint) => ());
        for &pt in &pts[1..] {
            msg_send!(path, sel(c"lineToPoint:"); (pt, CGPoint) => ());
        }
        let col = ns_color(color);
        msg_send!(col, sel(c"setStroke") => ());
        msg_send!(path, sel(c"stroke") => ());
    }
}

pub(super) unsafe fn draw_medallion(
    rect: PromptRect,
    tone: PromptTone,
    is_error: bool,
    is_info: bool,
    icon_bob_px: f64,
    pulse: f64,
) {
    let (mut bg, ring, fg) = if is_error {
        (MEDALLION_RED_BG, MEDALLION_RED_RING, MEDALLION_RED_FG)
    } else if is_info {
        (MEDALLION_BLURPLE_BG, MEDALLION_BLURPLE_RING, MEDALLION_BLURPLE_FG)
    } else {
        match tone {
            PromptTone::Success => (MEDALLION_GREEN_BG, MEDALLION_GREEN_RING, MEDALLION_GREEN_FG),
            PromptTone::Warning => (MEDALLION_WARN_BG, MEDALLION_WARN_RING, MEDALLION_WARN_FG),
            PromptTone::Update => (
                MEDALLION_BLURPLE_BG,
                MEDALLION_BLURPLE_RING,
                MEDALLION_BLURPLE_FG,
            ),
        }
    };
    if !is_error && !is_info && tone == PromptTone::Update {
        bg.a = (bg.a + pulse * 0.08).clamp(0.14, 0.30);
    }
    let r = rect.width * 0.5;
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;

    // SAFETY: Draws circular medallion background, subtle ring, and crisp vector icon.
    unsafe {
        fill_rounded_rect(to_cg(rect), r, bg);
        stroke_rounded_rect(
            CGRect::new(rect.x + 0.5, rect.y + 0.5, rect.width - 1.0, rect.height - 1.0),
            r - 0.5,
            1.0,
            ring,
        );
        if is_error {
            draw_stroke_polyline(
                &[
                    CGPoint { x: cx, y: cy - 5.5 },
                    CGPoint { x: cx, y: cy + 1.5 },
                ],
                2.1,
                fg,
            );
            fill_rounded_rect(CGRect::new(cx - 1.2, cy + 4.3, 2.4, 2.4), 1.2, fg);
        } else if is_info {
            fill_rounded_rect(CGRect::new(cx - 1.2, cy - 6.0, 2.4, 2.4), 1.2, fg);
            draw_stroke_polyline(
                &[
                    CGPoint { x: cx, y: cy - 1.4 },
                    CGPoint { x: cx, y: cy + 5.6 },
                ],
                2.1,
                fg,
            );
        } else {
            match tone {
                PromptTone::Success => {
                    draw_stroke_polyline(
                        &[
                            CGPoint { x: cx - 5.5, y: cy + 0.2 },
                            CGPoint { x: cx - 1.6, y: cy + 4.2 },
                            CGPoint { x: cx + 5.8, y: cy - 4.0 },
                        ],
                        2.1,
                        fg,
                    );
                }
                PromptTone::Warning => {
                    draw_stroke_polyline(
                        &[
                            CGPoint { x: cx, y: cy - 7.0 },
                            CGPoint { x: cx + 7.2, y: cy + 5.8 },
                            CGPoint { x: cx - 7.2, y: cy + 5.8 },
                            CGPoint { x: cx, y: cy - 7.0 },
                        ],
                        1.65,
                        fg,
                    );
                    draw_stroke_polyline(
                        &[
                            CGPoint { x: cx, y: cy - 2.6 },
                            CGPoint { x: cx, y: cy + 0.8 },
                        ],
                        1.7,
                        fg,
                    );
                    fill_rounded_rect(CGRect::new(cx - 0.95, cy + 2.3, 1.9, 1.9), 0.95, fg);
                }
                PromptTone::Update => {
                    let ay = icon_bob_px;
                    draw_stroke_polyline(
                        &[
                            CGPoint { x: cx, y: cy - 6.0 + ay },
                            CGPoint { x: cx, y: cy + 2.2 + ay },
                        ],
                        1.9,
                        fg,
                    );
                    draw_stroke_polyline(
                        &[
                            CGPoint { x: cx - 4.0, y: cy - 1.4 + ay },
                            CGPoint { x: cx, y: cy + 2.7 + ay },
                            CGPoint { x: cx + 4.0, y: cy - 1.4 + ay },
                        ],
                        1.9,
                        fg,
                    );
                    draw_stroke_polyline(
                        &[
                            CGPoint { x: cx - 5.5, y: cy + 5.8 },
                            CGPoint { x: cx + 5.5, y: cy + 5.8 },
                        ],
                        1.8,
                        fg,
                    );
                }
            }
        }
    }
}

pub(super) unsafe fn draw_header_meta(
    row: PromptRect,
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

    // SAFETY: Measures and draws header pill pair cleanly clamped within `row`.
    unsafe {
        let mut x = row.x;
        let max_x = row.x + row.width;
        let old_attrs = text_attrs(
            10.5,
            NS_FONT_WEIGHT_MEDIUM,
            TEXT_BODY,
            NS_TEXT_ALIGN_CENTER,
            NS_LINE_BREAK_TRUNCATE_TAIL,
        );
        let arrow_attrs = text_attrs(
            11.0,
            NS_FONT_WEIGHT_MEDIUM,
            TEXT_MUTED,
            NS_TEXT_ALIGN_CENTER,
            NS_LINE_BREAK_TRUNCATE_TAIL,
        );
        let new_attrs = text_attrs(
            10.5,
            NS_FONT_WEIGHT_SEMIBOLD,
            accent_fg,
            NS_TEXT_ALIGN_CENTER,
            NS_LINE_BREAK_TRUNCATE_TAIL,
        );

        if !left_text.is_empty() {
            let old_sz = measure_text_size(left_text, old_attrs);
            let max_left = if show_arrow { 108.0 } else { 156.0 };
            let pill_w = (old_sz.width.ceil() + 12.0).min(max_left);
            fill_rounded_rect(CGRect::new(x, row.y, pill_w, row.height), PILL_RADIUS, PILL_OLD_BG);
            stroke_rounded_rect(
                CGRect::new(x + 0.5, row.y + 0.5, pill_w - 1.0, row.height - 1.0),
                PILL_RADIUS - 0.5,
                1.0,
                PILL_OLD_BORDER,
            );
            draw_text_in_rect(
                left_text,
                CGRect::new(x + 4.0, row.y + 2.0, pill_w - 8.0, row.height - 2.0),
                old_attrs,
            );
            x += pill_w;
            if !right_text.is_empty() {
                if show_arrow && x + 20.0 < max_x {
                    x += 4.0;
                    draw_text_in_rect(
                        "→",
                        CGRect::new(x, row.y + 1.5, 14.0, row.height - 2.0),
                        arrow_attrs,
                    );
                    x += 18.0;
                } else {
                    x += 6.0;
                }
            }
        }

        if !right_text.is_empty() && x + 28.0 <= max_x {
            let new_sz = measure_text_size(right_text, new_attrs);
            let avail = (max_x - x).max(28.0);
            let pill_w = (new_sz.width.ceil() + 14.0).min(avail);
            fill_rounded_rect(CGRect::new(x, row.y, pill_w, row.height), PILL_RADIUS, accent_bg);
            stroke_rounded_rect(
                CGRect::new(x + 0.5, row.y + 0.5, pill_w - 1.0, row.height - 1.0),
                PILL_RADIUS - 0.5,
                1.0,
                accent_border,
            );
            draw_text_in_rect(
                right_text,
                CGRect::new(x + 5.0, row.y + 2.0, pill_w - 10.0, row.height - 2.0),
                new_attrs,
            );
        }
    }
}

pub(super) unsafe fn draw_close_button(rect: PromptRect, hovered: bool) {
    // SAFETY: Draws subtle rounded hover pill and crisp vector `×` cross.
    unsafe {
        if hovered {
            fill_rounded_rect(to_cg(rect), CLOSE_RADIUS, CLOSE_HOVER_BG);
        }
        let cx = rect.x + rect.width * 0.5;
        let cy = rect.y + rect.height * 0.5;
        let d = 4.2;
        let fg = if hovered { CLOSE_HOVER_FG } else { CLOSE_FG };
        draw_stroke_polyline(
            &[
                CGPoint { x: cx - d, y: cy - d },
                CGPoint { x: cx + d, y: cy + d },
            ],
            1.6,
            fg,
        );
        draw_stroke_polyline(
            &[
                CGPoint { x: cx + d, y: cy - d },
                CGPoint { x: cx - d, y: cy + d },
            ],
            1.6,
            fg,
        );
    }
}

pub(super) unsafe fn draw_progress_bar(
    track: PromptRect,
    progress: &PromptProgress,
    displayed_progress: f64,
    shimmer_pos: f64,
) {
    let r = PROGRESS_HEIGHT * 0.5;
    let cg_track = to_cg(track);
    // SAFETY: Draws clipped pill progress track and smooth Blurple/Green/shimmer bar fill.
    unsafe {
        fill_rounded_rect(cg_track, r, TRACK_BG);

        let ctx: Id = msg_send!(cls(c"NSGraphicsContext"), sel(c"currentContext") => Id);
        if !ctx.is_null() {
            msg_send!(ctx, sel(c"saveGraphicsState") => ());
        }
        let clip_path: Id = msg_send!(
            cls(c"NSBezierPath"),
            sel(c"bezierPathWithRoundedRect:xRadius:yRadius:");
            (cg_track, CGRect), (r, f64), (r, f64)
            => Id
        );
        msg_send!(clip_path, sel(c"addClip") => ());

        match progress {
            PromptProgress::Hidden => {}
            PromptProgress::Complete => {
                fill_rounded_rect(cg_track, r, TRACK_FILL_GREEN);
            }
            PromptProgress::Determinate { .. } => {
                let frac = displayed_progress.clamp(0.0, 1.0);
                let fill_w = (track.width * frac).max(if frac > 0.0 { 6.0 } else { 0.0 });
                if fill_w > 0.0 {
                    fill_rounded_gradient(
                        CGRect::new(track.x, track.y, fill_w, track.height),
                        r,
                        TRACK_FILL_BLURPLE,
                        TRACK_FILL_SHIMMER,
                    );
                }
            }
            PromptProgress::Indeterminate => {
                let bar_w = 112.0;
                let travel = track.width + bar_w;
                let bar_x = track.x - bar_w + travel * shimmer_pos;
                let mut edge = TRACK_FILL_BLURPLE;
                edge.a = 0.0;
                let half = bar_w * 0.5;
                fill_rounded_gradient(
                    CGRect::new(bar_x, track.y, half, track.height),
                    0.0,
                    edge,
                    TRACK_FILL_SHIMMER,
                );
                fill_rounded_gradient(
                    CGRect::new(bar_x + half, track.y, half, track.height),
                    0.0,
                    TRACK_FILL_SHIMMER,
                    edge,
                );
            }
        }

        if !ctx.is_null() {
            msg_send!(ctx, sel(c"restoreGraphicsState") => ());
        }
    }
}

pub(super) unsafe fn draw_button(rect: PromptRect, label: &str, bg: Color, fg: Color) {
    // SAFETY: Draws rounded Discord button with vertically centered semibold text.
    unsafe {
        fill_rounded_rect(to_cg(rect), BUTTON_RADIUS, bg);
        let attrs = text_attrs(
            12.5,
            NS_FONT_WEIGHT_SEMIBOLD,
            fg,
            NS_TEXT_ALIGN_CENTER,
            NS_LINE_BREAK_TRUNCATE_TAIL,
        );
        let sz = measure_text_size(label, attrs);
        let ty = rect.y + ((rect.height - sz.height) * 0.5).max(0.0) - 0.5;
        draw_text_in_rect(
            label,
            CGRect::new(rect.x + 8.0, ty, (rect.width - 16.0).max(8.0), sz.height + 2.0),
            attrs,
        );
    }
}
