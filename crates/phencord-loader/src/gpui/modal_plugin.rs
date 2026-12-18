//! Universal native plugin settings modal and custom QuickJS plugin info modal.

use phencord_common::PhencordConfig;
use phencord_runtime::PluginRuntime;

use super::actions::Action;
use super::builder::Builder;
use super::modal_fakenitro::build_fakenitro_popup_card;
use super::raw_div::RawDiv;
use super::style::{gpui_frac, gpui_px, BtnSize, BtnVariant, OVERFLOW_HIDDEN, POSITION_RELATIVE};

/// Universal 1-to-1 Vencord `PluginModal` for any registered native plugin.
fn build_native_plugin_popup_card(
    b: &Builder,
    cfg: &PhencordConfig,
    spec: &'static crate::plugins::api::PluginSpec,
) -> RawDiv {
    use crate::plugins::api::SettingKind;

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

    // Sticky Header (1-to-1 with FakeNitro / Vencord PluginModal)
    let mut header = b.v_stack(8.0);
    header = b.style_div(header, |s| {
        s.flex_shrink(0.0);
        s.padding(20.0, 24.0, 16.0, 24.0);
        s.border_widths(0.0, 0.0, 1.0, 0.0);
        s.border_color(b.pal.divider);
    });
    let is_fav = cfg.favorite_plugins.iter().any(|id| id == spec.id);
    let mut hdr = b.h_row(12.0, true, false);
    hdr = b.push_div(
        hdr,
        b.text_line(spec.name, 20.0, Some(700.0), b.pal.text_strong),
    );
    hdr = b.push_div(hdr, b.modal_header_actions(spec.id, is_fav));
    header = b.push_div(header, hdr);
    header = b.push_div(header, b.body_text(spec.description));
    if !spec.tags.is_empty() {
        let mut tags = b.h_row_auto(6.0, true);
        tags = b.style_div(tags, |s| {
            s.margin(4.0, 0.0, 0.0, 0.0);
        });
        for &tag in spec.tags {
            tags = b.push_div(tags, b.tag_pill(tag));
        }
        header = b.push_div(header, tags);
    }
    modal = b.push_div(modal, header);

    // Scrollable body: Support/partial warning + Authors + Native Settings + Reset
    let mut body = b.scroll_v_stack(&format!("pc-np-scroll-{}", spec.id), 14.0, 18.0, 24.0);
    let support = crate::plugins::plugin_support(spec.id);
    body = b.push_plugin_modal_notice(body, spec.id);
    body = b.push_div(
        body,
        b.authors_section_for(&format!("pc-np-{}", spec.id), spec.authors),
    );

    if spec.requires_restart && support.is_working() {
        body = b.push_div(
            body,
            b.muted_text("Toggling this plugin requires restarting Discord to apply."),
        );
    }

    if spec.settings.is_empty() {
        body = b.push_div(body, b.section_heading("Settings"));
        body = b.push_div(
            body,
            b.muted_text("There are no settings for this plugin."),
        );
    } else {
        body = b.push_div(body, b.section_heading("Settings"));
        for s in spec.settings {
            let ctl_id = format!("pc-ps-{}-{}", spec.id, s.key);
            let desc_owned;
            let desc_str = if s.requires_restart {
                if s.description.is_empty() {
                    "Requires restarting Discord to apply."
                } else {
                    desc_owned = format!("{} (Requires restart)", s.description);
                    desc_owned.as_str()
                }
            } else {
                s.description
            };
            match s.kind {
                SettingKind::Bool { default } => {
                    let cur = cfg.plugin_setting_bool(spec.id, s.key, default);
                    body = b.push_div(
                        body,
                        b.switch_row(
                            &ctl_id,
                            s.label,
                            desc_str,
                            cur,
                            Action::TogglePluginSettingBool(spec.id.to_owned(), s.key.to_owned()),
                        ),
                    );
                }
                SettingKind::Select { default, options } => {
                    let cur_owned: String = match cfg
                        .plugin_settings
                        .get(spec.id)
                        .and_then(|m| m.get(s.key))
                    {
                        Some(serde_json::Value::String(v)) => v.clone(),
                        Some(serde_json::Value::Number(n)) => n.to_string(),
                        Some(serde_json::Value::Bool(v)) => v.to_string(),
                        _ => default.to_owned(),
                    };
                    let mut sec = b.v_stack(6.0);
                    sec = b.push_div(sec, b.card_title(s.label));
                    if !desc_str.is_empty() {
                        sec = b.push_div(sec, b.muted_text(desc_str));
                    }
                    let native_opts: Vec<(String, String)> = options
                        .iter()
                        .map(|o| (o.value.to_owned(), o.label.to_owned()))
                        .collect();
                    if let Some(sel) = b.native_select(
                        &ctl_id,
                        s.label,
                        &cur_owned,
                        &native_opts,
                        Action::SelectPluginSetting(spec.id.to_owned(), s.key.to_owned()),
                    ) {
                        sec = b.push_div(sec, sel);
                    }
                    body = b.push_div(body, sec);
                }
                SettingKind::String {
                    default,
                    placeholder,
                } => {
                    let cur = cfg.plugin_setting_str(spec.id, s.key, default);
                    let mut sec = b.v_stack(6.0);
                    sec = b.push_div(sec, b.card_title(s.label));
                    if !desc_str.is_empty() {
                        sec = b.push_div(sec, b.muted_text(desc_str));
                    }
                    let ph = if placeholder.is_empty() {
                        s.label
                    } else {
                        placeholder
                    };
                    sec = b.push_div(sec, b.text_input_plugin_setting(spec.id, s.key, cur, ph));
                    body = b.push_div(body, sec);
                }
                SettingKind::Number {
                    default,
                    min,
                    max,
                    step,
                    unit,
                } => {
                    let cur = cfg
                        .plugin_setting_f64(spec.id, s.key, default)
                        .clamp(min, max);
                    let mut sec = b.v_stack(6.0);
                    sec = b.push_div(sec, b.card_title(s.label));
                    if !desc_str.is_empty() {
                        sec = b.push_div(sec, b.muted_text(desc_str));
                    }
                    let step_count = if step.is_finite()
                        && step > 0.0
                        && max.is_finite()
                        && min.is_finite()
                        && max >= min
                    {
                        let raw_steps = (max - min) / step;
                        if raw_steps.is_finite() && (0.0..=1_000_000.0).contains(&raw_steps) {
                            (raw_steps.round() as usize).saturating_add(1)
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    if step > 0.0 && (2..=21).contains(&step_count) {
                        let fmt_num = |v: f64| -> String {
                            if v.fract().abs() < 1e-6 {
                                format!("{}", v.round() as i64)
                            } else {
                                format!("{v:.2}")
                                    .trim_end_matches('0')
                                    .trim_end_matches('.')
                                    .to_owned()
                            }
                        };
                        let cur_val = fmt_num(cur);
                        let opts: Vec<(String, String)> = (0..step_count)
                            .map(|i| {
                                let v = (min + step * i as f64).min(max);
                                let raw = fmt_num(v);
                                let lbl = if unit.is_empty() {
                                    raw.clone()
                                } else {
                                    format!("{raw}{unit}")
                                };
                                (raw, lbl)
                            })
                            .collect();
                        if let Some(sel) = b.native_select(
                            &ctl_id,
                            s.label,
                            &cur_val,
                            &opts,
                            Action::SelectPluginSetting(spec.id.to_owned(), s.key.to_owned()),
                        ) {
                            sec = b.push_div(sec, sel);
                        }
                    } else {
                        let cur_str = if cur.fract().abs() < 1e-6 {
                            format!("{}", cur.round() as i64)
                        } else {
                            format!("{cur}")
                        };
                        let ph = if unit.is_empty() {
                            format!("{min}..{max}")
                        } else {
                            format!("{min}..{max} {unit}")
                        };
                        sec = b.push_div(
                            sec,
                            b.text_input_plugin_setting(spec.id, s.key, &cur_str, &ph),
                        );
                    }
                    body = b.push_div(body, sec);
                }
            }
        }

        body = b.push_div(body, b.divider());
        let mut reset_row = b.h_row(10.0, true, false);
        reset_row = b.push_button(
            reset_row,
            b.button(
                &format!("pc-np-reset-{}", spec.id),
                "Reset to Defaults",
                BtnVariant::CriticalPrimary,
                BtnSize::Sm,
                Action::ResetPluginSettings(spec.id.to_owned()),
            ),
        );
        body = b.push_div(body, reset_row);
    }

    modal = b.push_stateful_div(modal, body);
    modal
}

pub(super) fn build_plugin_info_popup_card(
    b: &Builder,
    cfg: &PhencordConfig,
    plugin_id: &str,
) -> RawDiv {
    if let Some(spec) = crate::plugins::find_spec(plugin_id) {
        if spec.id == crate::plugins::FAKENITRO_SPEC.id {
            return build_fakenitro_popup_card(b, cfg);
        }
        return build_native_plugin_popup_card(b, cfg, spec);
    }
    let statuses = PluginRuntime::global().statuses();
    let pl = statuses.into_iter().find(|p| p.id == plugin_id);
    let enabled = cfg
        .plugins
        .get(plugin_id)
        .copied()
        .unwrap_or_else(|| pl.as_ref().is_some_and(|p| p.enabled));
    let title = pl
        .as_ref()
        .map(|p| {
            if p.name.is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            }
        })
        .unwrap_or_else(|| plugin_id.to_owned());
    let desc = pl
        .as_ref()
        .and_then(|p| p.description.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Custom QuickJS plugin ({plugin_id})"));

    let mut modal = b.flex_col(b.flex(b.raw_div()));
    modal = b.style_div(modal, |s| {
        s.position(POSITION_RELATIVE);
        s.width(gpui_px(520.0));
        s.max_size(gpui_frac(0.90), gpui_frac(0.78));
        s.border_widths(1.0, 1.0, 1.0, 1.0);
        s.corner_radii(12.0, 12.0, 12.0, 12.0);
        s.bg(b.pal.modal_bg);
        s.border_color(b.pal.modal_border);
        s.overflow(OVERFLOW_HIDDEN, OVERFLOW_HIDDEN);
    });
    modal = b.occlude(modal);

    // Header
    let mut header = b.v_stack(8.0);
    header = b.style_div(header, |s| {
        s.flex_shrink(0.0);
        s.padding(20.0, 22.0, 16.0, 22.0);
        s.border_widths(0.0, 0.0, 1.0, 0.0);
        s.border_color(b.pal.divider);
    });
    let is_fav = cfg.favorite_plugins.iter().any(|id| id == plugin_id);
    let mut hdr = b.h_row(12.0, true, false);
    hdr = b.push_div(
        hdr,
        b.text_line(&title, 20.0, Some(700.0), b.pal.text_strong),
    );
    hdr = b.push_div(hdr, b.modal_header_actions(plugin_id, is_fav));
    header = b.push_div(header, hdr);
    header = b.push_div(header, b.muted_text(&desc));
    modal = b.push_div(modal, header);

    // Body
    let mut body = b.v_stack(12.0);
    body = b.style_div(body, |s| {
        s.padding(16.0, 22.0, 16.0, 22.0);
    });
    body = b.push_div(body, b.authors_section(&format!("pc-pi-{plugin_id}")));
    body = b.push_div(body, b.divider());
    body = b.push_div(
        body,
        b.switch_row(
            &format!("pc-pi-sw-{plugin_id}"),
            &format!("Enable {title}"),
            "Changes save and hot-reload automatically",
            enabled,
            Action::TogglePlugin(plugin_id.to_owned()),
        ),
    );
    if let Some(ref p) = pl {
        if let Some(ref ver) = p.version {
            if !ver.is_empty() {
                body = b.push_div(body, b.body_text(&format!("Version: v{ver}")));
            }
        }
        if let Some(ref err) = p.last_error {
            body = b.push_div(
                body,
                b.text_line(&format!("Last Error: {err}"), 13.0, None, b.pal.text_error),
            );
        }
    }
    modal = b.push_div(modal, body);

    // Footer
    let mut footer_wrap = b.v_stack(0.0);
    footer_wrap = b.style_div(footer_wrap, |s| {
        s.flex_shrink(0.0);
        s.padding(14.0, 22.0, 18.0, 22.0);
        s.border_widths(1.0, 0.0, 0.0, 0.0);
        s.bg(b.pal.modal_footer_bg);
        s.border_color(b.pal.divider);
    });
    let mut footer = b.h_row(10.0, true, true);
    footer = b.push_button(
        footer,
        b.button(
            "pc-pi-folder",
            "Open Plugins Folder",
            BtnVariant::Secondary,
            BtnSize::Md,
            Action::OpenPluginsDir,
        ),
    );
    footer = b.push_button(
        footer,
        b.button(
            "pc-pi-back",
            "Close",
            BtnVariant::Primary,
            BtnSize::Md,
            Action::ClosePluginModal,
        ),
    );
    footer_wrap = b.push_div(footer_wrap, footer);
    modal = b.push_div(modal, footer_wrap);
    modal
}

pub(super) fn render_plugin_info_modal_inline(
    b: &Builder,
    mut root: RawDiv,
    cfg: &PhencordConfig,
    plugin_id: &str,
) -> RawDiv {
    let modal = build_plugin_info_popup_card(b, cfg, plugin_id);
    root = b.push_div(root, modal);
    root
}
