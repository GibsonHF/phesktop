//! FakeNitro plugin settings modal (floating popup card and inline fallback).

use std::sync::PoisonError;

use phencord_common::PhencordConfig;

use crate::native_input::InputField;

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::RawDiv;
use super::state::{OpenSelect, OPEN_SELECT};
use super::style::{gpui_frac, gpui_px, BtnSize, BtnVariant, OVERFLOW_HIDDEN, POSITION_RELATIVE};

fn append_fakenitro_settings_body(b: &Builder, mut body: RawDiv, cfg: &PhencordConfig) -> RawDiv {
    let open_sel = *OPEN_SELECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let fn_cfg = &cfg.fake_nitro;
    body = b.push_plugin_modal_notice(body, crate::plugins::FAKENITRO_SPEC.id);

    // Authors section (1-to-1 Vencord PluginModal: no divider line between Authors and Settings).
    body = b.push_div(body, b.authors_section("pc-fn"));

    // Full Vencord Settings section (all 11 official Vencord options + Client Themes).
    body = b.push_div(body, b.section_heading("Settings"));

    // 1. Enable Emoji Bypass
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-emoji",
            "Enable Emoji Bypass",
            "Allows sending fake emojis (also bypasses missing permission to use custom emojis)",
            fn_cfg.enable_emoji_bypass,
            Action::ToggleFakeNitroEmoji,
        ),
    );

    // 2. Emoji Size native Discord Mana::Select dropdown (all 11 Vencord mediaSizes: 16..=1024)
    {
        let mut sec = b.v_stack(6.0);
        sec = b.push_div(sec, b.card_title("Emoji Size"));
        sec = b.push_div(sec, b.muted_text("Size of the emojis when sending"));
        let native_opts: Vec<(String, String)> = crate::fakenitro::MEDIA_SIZES
            .iter()
            .map(|&sz| (sz.to_string(), format!("{sz}px")))
            .collect();
        let sel_el = b
            .native_select(
                "pc-fn-sel-esz",
                "Select emoji size",
                &fn_cfg.emoji_size.to_string(),
                &native_opts,
                Action::SelectFakeNitroEmojiSize,
            )
            .unwrap_or_else(|| {
                let opts = crate::fakenitro::MEDIA_SIZES
                    .iter()
                    .map(|&sz| {
                        (
                            format!("{sz}px"),
                            fn_cfg.emoji_size == sz,
                            Action::SetFakeNitroEmojiSize(sz),
                        )
                    })
                    .collect();
                b.select_dropdown(
                    "pc-fn-sel-esz",
                    1,
                    open_sel == OpenSelect::EmojiSize,
                    &format!("{}px", fn_cfg.emoji_size),
                    opts,
                )
            });
        sec = b.push_div(sec, sel_el);
        body = b.push_div(body, sec);
    }

    // 3. Transform Emojis
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-tr-emoji",
            "Transform Emojis",
            "Whether to transform fake emojis into real ones",
            fn_cfg.transform_emojis,
            Action::ToggleFakeNitroTransformEmojis,
        ),
    );

    // 4. Enable Sticker Bypass
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-sticker",
            "Enable Sticker Bypass",
            "Allows sending fake stickers (also bypasses missing permission to use stickers)",
            fn_cfg.enable_sticker_bypass,
            Action::ToggleFakeNitroSticker,
        ),
    );

    // 5. Sticker Size native Discord Mana::Select dropdown (all 11 Vencord mediaSizes: 16..=1024)
    {
        let mut sec = b.v_stack(6.0);
        sec = b.push_div(sec, b.card_title("Sticker Size"));
        sec = b.push_div(sec, b.muted_text("Size of the stickers when sending"));
        let native_opts: Vec<(String, String)> = crate::fakenitro::MEDIA_SIZES
            .iter()
            .map(|&sz| (sz.to_string(), format!("{sz}px")))
            .collect();
        let sel_el = b
            .native_select(
                "pc-fn-sel-ssz",
                "Select sticker size",
                &fn_cfg.sticker_size.to_string(),
                &native_opts,
                Action::SelectFakeNitroStickerSize,
            )
            .unwrap_or_else(|| {
                let opts = crate::fakenitro::MEDIA_SIZES
                    .iter()
                    .map(|&sz| {
                        (
                            format!("{sz}px"),
                            fn_cfg.sticker_size == sz,
                            Action::SetFakeNitroStickerSize(sz),
                        )
                    })
                    .collect();
                b.select_dropdown(
                    "pc-fn-sel-ssz",
                    2,
                    open_sel == OpenSelect::StickerSize,
                    &format!("{}px", fn_cfg.sticker_size),
                    opts,
                )
            });
        sec = b.push_div(sec, sel_el);
        body = b.push_div(body, sec);
    }

    // 6. Transform Stickers
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-tr-sticker",
            "Transform Stickers",
            "Whether to transform fake stickers into real ones",
            fn_cfg.transform_stickers,
            Action::ToggleFakeNitroTransformStickers,
        ),
    );

    // 7. Transform Compound Sentence
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-compound",
            "Transform Compound Sentence",
            "Whether to transform fake stickers and emojis in compound sentences (sentences with more content than just the fake emoji or sticker link)",
            fn_cfg.transform_compound_sentence,
            Action::ToggleFakeNitroCompound,
        ),
    );

    // 8. Enable Stream Quality Bypass
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-stream",
            "Enable Stream Quality Bypass",
            "Allow streaming in nitro quality",
            fn_cfg.enable_stream_quality_bypass,
            Action::ToggleFakeNitroStream,
        ),
    );

    // 9. Use Hyper Links
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-hyper",
            "Use Hyper Links",
            "Whether to use hyperlinks when sending fake emojis and stickers",
            fn_cfg.use_hyperlinks,
            Action::ToggleFakeNitroHyperlinks,
        ),
    );

    // 10. Hyper Link Text — 100% native in-Discord text input (click to type/paste directly!)
    {
        let mut sec = b.v_stack(6.0);
        sec = b.push_div(sec, b.card_title("Hyper Link Text"));
        sec = b.push_div(
            sec,
            b.muted_text(
                "What text the hyperlink should use. {{NAME}} will be replaced with the emoji/sticker name.",
            ),
        );
        sec = b.push_div(
            sec,
            b.text_input(
                InputField::FakeNitroHyperlinkText,
                &fn_cfg.hyperlink_text,
                "{{NAME}}",
            ),
        );
        body = b.push_div(body, sec);
    }

    // 11. Disable Embed Permission Check
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-embed-chk",
            "Disable Embed Permission Check",
            "Whether to disable the embed permission check when sending fake emojis and stickers",
            fn_cfg.disable_embed_permission_check,
            Action::ToggleFakeNitroDisableEmbedCheck,
        ),
    );

    // 12. Enable Client Themes & App Icons
    body = b.push_div(
        body,
        b.switch_row(
            "pc-fn-themes",
            "Enable Client Themes & App Icons",
            "Unlock Nitro Client Themes, Custom Themes, and Custom App Icons locally",
            fn_cfg.enable_client_themes,
            Action::ToggleFakeNitroThemes,
        ),
    );

    // Subtle Reset button at the end of the scrollable settings list (no bulky sticky footer bar,
    // matching Vencord's PluginModal 1-to-1).
    body = b.push_div(body, b.divider());
    let mut reset_row = b.h_row(10.0, true, false);
    reset_row = b.push_button(
        reset_row,
        b.button(
            "pc-fn-reset",
            "Reset to Defaults",
            BtnVariant::CriticalPrimary,
            BtnSize::Sm,
            Action::ResetFakeNitroDefaults,
        ),
    );
    body = b.push_div(body, reset_row);

    body
}

pub(super) fn build_fakenitro_popup_card(b: &Builder, cfg: &PhencordConfig) -> RawDiv {
    // 1-to-1 Vencord PluginModal dimensions & layout: 680px wide, 86% viewport height, clean sticky
    // header with subtle bottom divider, full-height scrollable settings body (no sticky footer bar).
    let mut modal = b.flex_col(b.flex(b.raw_div()));
    modal = b.style_div(modal, |s| {
        s.position(POSITION_RELATIVE);
        s.size(gpui_px(680.0), gpui_frac(0.86));
        s.max_size(gpui_frac(0.92), gpui_px(840.0));
        s.border_widths(1.0, 1.0, 1.0, 1.0);
        s.corner_radii(12.0, 12.0, 12.0, 12.0);
        s.bg(b.pal.modal_bg);
        s.border_color(b.pal.modal_border);
        s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
    });
    modal = b.occlude(modal);

    // Sticky Header (matches Vencord PluginModal.css 1-to-1)
    let mut header = b.v_stack(8.0);
    header = b.style_div(header, |s| {
        s.flex_shrink(0.0);
        s.padding(20.0, 24.0, 16.0, 24.0);
        s.border_widths(0.0, 0.0, 1.0, 0.0);
        s.border_color(b.pal.divider);
    });
    let is_fav = cfg.favorite_plugins.iter().any(|id| id == "fakenitro");
    let mut hdr = b.h_row(12.0, true, false);
    hdr = b.push_div(
        hdr,
        b.text_line("FakeNitro", 20.0, Some(700.0), b.pal.text_strong),
    );
    hdr = b.push_div(hdr, b.modal_header_actions("fakenitro", is_fav));
    header = b.push_div(header, hdr);
    header = b.push_div(
        header,
        b.body_text(
            "Allows you to send fake emojis/stickers, use nitro themes, and stream in nitro quality",
        ),
    );
    let mut tags = b.h_row_auto(6.0, true);
    tags = b.style_div(tags, |s| {
        s.margin(4.0, 0.0, 0.0, 0.0);
    });
    for tag in ["Emotes", "Appearance", "Customisation", "Chat"] {
        tags = b.push_div(tags, b.tag_pill(tag));
    }
    header = b.push_div(header, tags);
    modal = b.push_div(modal, header);

    // Scrollable settings body filling the rest of the modal (matching Vencord 1-to-1).
    let mut body = b.scroll_v_stack("pc-fn-modal-scroll", 14.0, 18.0, 24.0);
    body = append_fakenitro_settings_body(b, body, cfg);
    modal = b.push_stateful_div(modal, body);
    modal
}

pub(super) fn render_fakenitro_modal_inline(
    b: &Builder,
    mut root: RawDiv,
    cfg: &PhencordConfig,
) -> RawDiv {
    let is_fav = cfg.favorite_plugins.iter().any(|id| id == "fakenitro");
    let mut modal = b.modal_card(14.0);
    let mut hdr = b.h_row(12.0, true, false);
    hdr = b.push_div(
        hdr,
        b.text_line("FakeNitro", 20.0, Some(700.0), b.pal.text_strong),
    );
    hdr = b.push_div(hdr, b.modal_header_actions("fakenitro", is_fav));
    modal = b.push_div(modal, hdr);
    modal = b.push_div(
        modal,
        b.muted_text(
            "Allows you to send fake emojis/stickers, use nitro themes, and stream in nitro quality",
        ),
    );
    let mut tags = b.h_row_auto(8.0, true);
    for tag in ["Emotes", "Appearance", "Customisation", "Chat"] {
        tags = b.push_div(tags, b.tag_pill(tag));
    }
    modal = b.push_div(modal, tags);
    modal = b.push_div(modal, b.divider());
    modal = append_fakenitro_settings_body(b, modal, cfg);
    modal = b.push_div(modal, b.divider());

    let mut footer = b.h_row(10.0, true, true);
    footer = b.push_button(
        footer,
        b.button(
            "pc-fn-reset-inline",
            "Reset to Defaults",
            BtnVariant::CriticalPrimary,
            BtnSize::Md,
            Action::ResetFakeNitroDefaults,
        ),
    );
    footer = b.push_button(
        footer,
        b.button(
            "pc-fn-close-btn",
            "Close",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::ClosePluginModal,
        ),
    );
    modal = b.push_div(modal, footer);
    root = b.push_div(root, modal);
    root
}
