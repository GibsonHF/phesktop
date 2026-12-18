//! High-level macOS card composition (`RenderMode`, plain toast, and interactive update popup).

use super::layout::{PromptHit, PromptLayout, PromptRect};
use super::macos_draw::{
    draw_button, draw_card_shell, draw_close_button, draw_header_meta, draw_medallion,
    draw_progress_bar, to_cg,
};
use super::macos_objc::{
    draw_text_in_rect, text_attrs, CGRect, NS_FONT_WEIGHT_BOLD, NS_FONT_WEIGHT_MEDIUM,
    NS_FONT_WEIGHT_REGULAR, NS_LINE_BREAK_TRUNCATE_TAIL, NS_LINE_BREAK_WORD_WRAP,
    NS_TEXT_ALIGN_LEFT, NS_TEXT_ALIGN_RIGHT,
};
use super::style::{
    BTN_PRIMARY_BG, BTN_PRIMARY_BUSY, BTN_PRIMARY_DONE, BTN_PRIMARY_HOVER, BTN_SECONDARY_BG,
    BTN_SECONDARY_HOVER, BTN_SUCCESS_HOVER, TEXT_BODY, TEXT_BUSY, TEXT_ERROR, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, TEXT_SUCCESS, TEXT_WHITE,
};
use super::{PromptHeaderMeta, PromptProgress, PromptTone};

#[derive(Clone, Debug)]
pub(super) enum RenderMode {
    PlainToast {
        title: String,
        body: String,
    },
    InteractivePrompt {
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

unsafe fn draw_plain_toast(bounds: CGRect, title: &str, body: &str) {
    // SAFETY: Draws compact Discord Dark/Ash notification toast (`376 × 84`).
    unsafe {
        draw_card_shell(bounds);
        draw_medallion(
            PromptRect::new(14.0, 26.0, 32.0, 32.0),
            PromptTone::Update,
            false,
            true,
            0.0,
            0.0,
        );
        draw_close_button(
            PromptRect::new(bounds.size.width - 34.0, 10.0, 22.0, 22.0),
            false,
        );
        let title_attrs = text_attrs(
            13.0,
            NS_FONT_WEIGHT_BOLD,
            TEXT_PRIMARY,
            NS_TEXT_ALIGN_LEFT,
            NS_LINE_BREAK_TRUNCATE_TAIL,
        );
        draw_text_in_rect(
            title,
            CGRect::new(56.0, 14.0, (bounds.size.width - 96.0).max(40.0), 19.0),
            title_attrs,
        );
        let body_attrs = text_attrs(
            11.5,
            NS_FONT_WEIGHT_REGULAR,
            TEXT_BODY,
            NS_TEXT_ALIGN_LEFT,
            NS_LINE_BREAK_WORD_WRAP,
        );
        draw_text_in_rect(
            body,
            CGRect::new(56.0, 36.0, (bounds.size.width - 70.0).max(40.0), 38.0),
            body_attrs,
        );
    }
}

/// Renders either the interactive Discord-styled update popup or the matching notification toast.
///
/// # Safety
/// Must be called inside AppKit's `drawRect:` (or `cacheDisplayInRect:`) with a live context.
pub(super) unsafe fn draw_toast_card(bounds: CGRect, mode: &RenderMode) {
    // SAFETY: All AppKit drawing calls run on the main thread with an active graphics context.
    unsafe {
        match mode {
            RenderMode::PlainToast { title, body } => draw_plain_toast(bounds, title, body),
            RenderMode::InteractivePrompt {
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
                draw_card_shell(bounds);
                draw_medallion(
                    l.medallion,
                    *tone,
                    *is_error,
                    false,
                    *icon_bob_px,
                    *medallion_pulse,
                );

                let title_attrs = text_attrs(
                    13.5,
                    NS_FONT_WEIGHT_BOLD,
                    TEXT_PRIMARY,
                    NS_TEXT_ALIGN_LEFT,
                    NS_LINE_BREAK_TRUNCATE_TAIL,
                );
                let title_rect = if *show_close { l.title } else { l.title_no_close };
                draw_text_in_rect(title, to_cg(title_rect), title_attrs);
                draw_header_meta(l.pills_row, header_meta, *tone);
                if *show_close {
                    draw_close_button(l.close_btn, *hover == PromptHit::CloseButton);
                }

                if matches!(progress, PromptProgress::Hidden) {
                    let body_attrs = text_attrs(
                        12.0,
                        NS_FONT_WEIGHT_REGULAR,
                        if *is_error { TEXT_ERROR } else { TEXT_BODY },
                        NS_TEXT_ALIGN_LEFT,
                        NS_LINE_BREAK_WORD_WRAP,
                    );
                    draw_text_in_rect(body, to_cg(l.body), body_attrs);
                } else {
                    let meta = match progress {
                        PromptProgress::Determinate { meta, .. } => meta.as_deref(),
                        _ => None,
                    };
                    let meta_w = if meta.is_some() { 136.0 } else { 0.0 };
                    let status_attrs = text_attrs(
                        11.5,
                        NS_FONT_WEIGHT_MEDIUM,
                        if *is_complete {
                            TEXT_SUCCESS
                        } else {
                            TEXT_SECONDARY
                        },
                        NS_TEXT_ALIGN_LEFT,
                        NS_LINE_BREAK_TRUNCATE_TAIL,
                    );
                    draw_text_in_rect(
                        body,
                        CGRect::new(
                            l.status_row.x,
                            l.status_row.y,
                            (l.status_row.width - meta_w).max(80.0),
                            l.status_row.height,
                        ),
                        status_attrs,
                    );
                    if let Some(m) = meta {
                        let meta_attrs = text_attrs(
                            11.0,
                            NS_FONT_WEIGHT_MEDIUM,
                            TEXT_MUTED,
                            NS_TEXT_ALIGN_RIGHT,
                            NS_LINE_BREAK_TRUNCATE_TAIL,
                        );
                        draw_text_in_rect(
                            m,
                            CGRect::new(
                                l.status_row.x + l.status_row.width - meta_w,
                                l.status_row.y + 0.5,
                                meta_w,
                                l.status_row.height,
                            ),
                            meta_attrs,
                        );
                    }
                    draw_progress_bar(
                        l.progress_track,
                        progress,
                        *displayed_progress,
                        *shimmer_pos,
                    );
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
                let pri_rect = if *single_button {
                    l.full_primary_btn
                } else {
                    l.primary_btn
                };
                draw_button(pri_rect, primary_label, pri_bg, pri_fg);

                if !*single_button {
                    if let Some(sec_label) = secondary_label.as_deref() {
                        let sec_bg = if *hover == PromptHit::SecondaryButton {
                            BTN_SECONDARY_HOVER
                        } else {
                            BTN_SECONDARY_BG
                        };
                        draw_button(l.secondary_btn, sec_label, sec_bg, TEXT_PRIMARY);
                    }
                }
            }
        }
    }
}
