//! Plugins tab renderer: search/filter bar, native & user plugin 2-column grid, and Required Plugins.

use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use phencord_runtime::PluginRuntime;

use crate::native_input::{self, InputField};
use crate::plugins::{plugin_support, PluginSupport};

use super::actions::Action;
use super::builder::Builder;
use super::modal_fakenitro::render_fakenitro_modal_inline;
use super::modal_plugin::render_plugin_info_modal_inline;
use super::raw_div::RawDiv;
use super::state::{
    PluginFilter, PluginModal, OPEN_PLUGIN_MODAL, PLUGIN_FILTER, PLUGIN_TAG_FILTER,
};
use super::style::{BtnSize, BtnVariant};

fn plugins_restart_required(cfg: &PhencordConfig) -> bool {
    crate::plugins::needs_restart(cfg)
}

/// Zero-allocation ASCII case-insensitive substring match against an already-lowercased needle.
fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    haystack.as_bytes().windows(n.len()).any(|w| {
        w.iter()
            .zip(n)
            .all(|(h, &t)| h.to_ascii_lowercase() == t)
    })
}

/// Matches a pre-trimmed, lowercased search query against a plugin card's visible metadata and
/// badge text only, without allocating.
pub(crate) fn plugin_matches_search(
    spec: &crate::plugins::api::PluginSpec,
    support: &PluginSupport,
    query_lower: &str,
) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    contains_ascii_icase(spec.name, query_lower)
        || contains_ascii_icase(spec.id, query_lower)
        || contains_ascii_icase(spec.description, query_lower)
        || spec
            .authors
            .iter()
            .any(|a| contains_ascii_icase(a, query_lower))
        || spec
            .tags
            .iter()
            .any(|t| contains_ascii_icase(t, query_lower))
        || support
            .card_badge()
            .is_some_and(|badge| contains_ascii_icase(badge, query_lower))
}

/// Selects and sorts visible Required Plugins cards matching `query_lower`.
/// Returns `(spec, support, show_on_switch)` where non-Native required cards omit the ON switch.
pub(crate) fn required_cards(
    query_lower: &str,
) -> Vec<(&'static crate::plugins::api::PluginSpec, PluginSupport, bool)> {
    let mut req: Vec<_> = crate::plugins::all_specs_including_fakenitro()
        .into_iter()
        .filter(|s| s.required && !s.hidden)
        .map(|s| (s, plugin_support(s.id)))
        .filter(|(s, support)| plugin_matches_search(s, support, query_lower))
        .map(|(s, support)| {
            let show_on_switch = support.is_working();
            (s, support, show_on_switch)
        })
        .collect();
    req.sort_by(|(a, _, _), (b, _, _)| {
        a.name
            .bytes()
            .map(|c| c.to_ascii_lowercase())
            .cmp(b.name.bytes().map(|c| c.to_ascii_lowercase()))
    });
    req
}

pub(super) fn render_plugins_page(b: &Builder, mut root: RawDiv, cfg: &PhencordConfig) -> RawDiv {
    // When the outer User Settings overlay hook is active, modals float above the full dimmed
    // window in `overlay_detour`, so always render the full Plugins list behind them.
    // Only fall back to in-page rendering if the overlay hook was unavailable.
    if !crate::settings::has_overlay_hook() {
        let active_modal = OPEN_PLUGIN_MODAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|st| st.modal().clone());
        if let Some(modal) = active_modal {
            return match modal {
                PluginModal::FakeNitro => render_fakenitro_modal_inline(b, root, cfg),
                PluginModal::PluginInfo(id) => render_plugin_info_modal_inline(b, root, cfg, &id),
                PluginModal::ThemeInfo(_) | PluginModal::Ui => root,
            };
        }
    }

    // 0. Vencord-style amber Restart required! banner when native patch plugins changed since boot.
    if plugins_restart_required(cfg) {
        root = b.push_div(root, b.restart_required_banner());
    }

    // 1. Compact Plugin Management info row (matches Vencord top card: charcoal #111214, soft border, compact padding)
    let ic = b.sym.icons.as_ref();
    let mut info = b.card(4.0, 12.0, 14.0, b.pal.card_bg, b.pal.card_border);
    let mut info_top = b.h_row(8.0, true, false);
    let mut info_text = b.v_stack(3.0);
    info_text = b.push_div(info_text, b.card_title("Plugin Management"));
    info_text = b.push_div(
        info_text,
        b.body_text("Press the cog wheel or info icon to view settings and details for any plugin."),
    );
    info_top = b.push_div(info_top, info_text);
    let mut info_actions = b.style_div(b.h_row_auto(6.0, false), |s| {
        s.flex_shrink(0.0);
    });
    info_actions = b.push_button(
        info_actions,
        b.button_with_icon(
            "pc-pl-folder",
            "Folder",
            ic.map(|i| i.folder),
            BtnVariant::Secondary,
            BtnSize::Sm,
            Action::OpenPluginsDir,
        ),
    );
    info_actions = b.push_button(
        info_actions,
        b.button_with_icon(
            "pc-pl-reload",
            "Reload",
            ic.map(|i| i.retry),
            BtnVariant::Secondary,
            BtnSize::Sm,
            Action::ReloadAll,
        ),
    );
    info_top = b.push_div(info_top, info_actions);
    info = b.push_div(info, info_top);
    root = b.push_div(root, info);

    // 2. Filters section (1-to-1 Vencord layout: full-width Search input + 1fr 1fr Show All | Filter by Tags)
    let filter = *PLUGIN_FILTER
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let active_tag = PLUGIN_TAG_FILTER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let query = native_input::plugin_search_query()
        .trim()
        .to_ascii_lowercase();
    let matches_query =
        |name: &str, id: &str, desc: &str, authors: &[&str], tags: &[&str]| -> bool {
            query.is_empty()
                || contains_ascii_icase(name, &query)
                || contains_ascii_icase(id, &query)
                || contains_ascii_icase(desc, &query)
                || authors.iter().any(|a| contains_ascii_icase(a, &query))
                || tags.iter().any(|t| contains_ascii_icase(t, &query))
        };
    let matches_tag = |tags: &[&str]| -> bool {
        active_tag == "all" || tags.iter().any(|t| t.eq_ignore_ascii_case(&active_tag))
    };

    let mut filters_sec = b.v_stack(8.0);
    filters_sec = b.push_div(filters_sec, b.section_heading("Filters"));
    let mut filter_col = b.v_stack(10.0);
    filter_col = b.push_div(
        filter_col,
        b.text_input(InputField::PluginSearch, "", "Search for a plugin"),
    );

    let filter_val = match filter {
        PluginFilter::All => "all",
        PluginFilter::Working => "working",
        PluginFilter::NotWorking => "not_working",
        PluginFilter::Enabled => "enabled",
        PluginFilter::Disabled => "disabled",
    };
    let filter_opts = vec![
        ("all".to_owned(), "Show All".to_owned()),
        ("working".to_owned(), "Show Working".to_owned()),
        ("not_working".to_owned(), "Show Not Working".to_owned()),
        ("enabled".to_owned(), "Show Enabled".to_owned()),
        ("disabled".to_owned(), "Show Disabled".to_owned()),
    ];
    let mut tag_opts = Vec::with_capacity(crate::plugins::api::ALL_PLUGIN_TAGS.len() + 1);
    tag_opts.push(("all".to_owned(), "Filter by Tags".to_owned()));
    for &tag in crate::plugins::api::ALL_PLUGIN_TAGS {
        tag_opts.push((tag.to_owned(), tag.to_owned()));
    }
    let mut controls_row = b.h_row(12.0, false, false);
    let left_half = if let Some(sel) = b.native_select(
        "pc-pl-filter-sel",
        "Show All",
        filter_val,
        &filter_opts,
        Action::SelectPluginFilter,
    ) {
        b.make_flex_col_slot(sel, 0.5, None)
    } else {
        b.make_flex_col_slot(b.raw_div(), 0.5, None)
    };
    let right_half = if let Some(sel) = b.native_select(
        "pc-pl-tag-sel",
        "Filter by Tags",
        &active_tag,
        &tag_opts,
        Action::SelectPluginTag,
    ) {
        b.make_flex_col_slot(sel, 0.5, None)
    } else {
        b.make_flex_col_slot(b.raw_div(), 0.5, None)
    };
    controls_row = b.push_div(controls_row, left_half);
    controls_row = b.push_div(controls_row, right_half);
    filter_col = b.push_div(filter_col, controls_row);
    filters_sec = b.push_div(filters_sec, filter_col);
    root = b.push_div(root, filters_sec);

    // 3. Plugins 2-column grid (ALL registered native plugins + any user custom QuickJS plugins)
    let is_fav = |pid: &str| {
        let cid = crate::plugins::canonical_plugin_id(pid);
        cfg.favorite_plugins
            .iter()
            .any(|f| crate::plugins::canonical_plugin_id(f) == cid)
    };

    struct CardEntry {
        sort_key: String,
        fav: bool,
        card: RawDiv,
    }

    let mut entries: Vec<CardEntry> = Vec::new();
    let all_specs = crate::plugins::all_specs_including_fakenitro();

    for spec in &all_specs {
        if spec.required || spec.hidden {
            continue;
        }
        let enabled = crate::plugins::is_enabled(cfg, spec);
        let support = plugin_support(spec.id);
        let status_ok = match filter {
            PluginFilter::All => true,
            PluginFilter::Working => support.is_working(),
            PluginFilter::NotWorking => !support.is_working(),
            PluginFilter::Enabled => enabled,
            PluginFilter::Disabled => !enabled,
        };
        if !status_ok
            || !plugin_matches_search(spec, &support, &query)
            || !matches_tag(spec.tags)
        {
            continue;
        }
        let is_fakenitro = spec.id == crate::plugins::FAKENITRO_SPEC.id;
        let has_settings = is_fakenitro || !spec.settings.is_empty();
        let toggle_action = if is_fakenitro {
            Action::ToggleFakeNitro
        } else {
            Action::TogglePlugin(spec.id.to_owned())
        };
        let open_action = if is_fakenitro {
            Action::OpenFakeNitroSettings
        } else {
            Action::OpenPluginInfo(spec.id.to_owned())
        };
        let card = b.vencord_plugin_card(
            spec.id,
            spec.name,
            spec.description,
            Some((enabled, toggle_action)),
            has_settings,
            open_action,
            &support,
            None,
        );
        entries.push(CardEntry {
            sort_key: spec.name.to_ascii_lowercase(),
            fav: is_fav(spec.id),
            card,
        });
    }

    // Include any user-added custom QuickJS plugins that don't duplicate a built-in native plugin.
    let statuses = PluginRuntime::global().statuses();
    for pl in statuses {
        let cid = crate::plugins::canonical_plugin_id(&pl.id);
        if crate::plugins::find_spec(cid).is_some() {
            continue;
        }
        let enabled = cfg.plugins.get(&pl.id).copied().unwrap_or(pl.enabled);
        let status_ok = match filter {
            PluginFilter::All | PluginFilter::Working => true,
            PluginFilter::NotWorking => false,
            PluginFilter::Enabled => enabled,
            PluginFilter::Disabled => !enabled,
        };
        let title = if pl.name.is_empty() {
            pl.id.as_str()
        } else {
            pl.name.as_str()
        };
        let desc = pl
            .description
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Custom user plugin");
        let tags: &[&str] = &["Utility"];
        if !status_ok || !matches_query(title, &pl.id, desc, &[], tags) || !matches_tag(tags) {
            continue;
        }
        let card = b.vencord_plugin_card(
            &pl.id,
            title,
            desc,
            Some((enabled, Action::TogglePlugin(pl.id.clone()))),
            false,
            Action::OpenPluginInfo(pl.id.clone()),
            &PluginSupport::Native,
            pl.last_error.as_deref(),
        );
        entries.push(CardEntry {
            sort_key: title.to_ascii_lowercase(),
            fav: is_fav(&pl.id),
            card,
        });
    }

    // 1-to-1 Vencord sort order: Favorites pinned first, then alphabetical by display name.
    entries.sort_by(|a, b| b.fav.cmp(&a.fav).then_with(|| a.sort_key.cmp(&b.sort_key)));

    root = b.push_div(root, b.section_heading("Plugins"));
    if entries.is_empty() {
        let mut empty_card = b.dark_card(4.0);
        empty_card = b.push_div(
            empty_card,
            b.muted_text("No plugins match the current filter."),
        );
        root = b.push_div(root, empty_card);
    } else {
        let cards: Vec<RawDiv> = entries.into_iter().map(|e| e.card).collect();
        root = b.push_div(root, b.two_col_grid(cards, None));
    }

    root = b.push_div(root, b.divider());

    // 4. Required Plugins (always-on core modules from registry, sorted alphabetically, matching Vencord)
    root = b.push_div(root, b.section_heading("Required Plugins"));
    let req_specs = required_cards(&query);
    let mut req_cards = Vec::with_capacity(req_specs.len());
    for (spec, support, show_on_switch) in req_specs {
        req_cards.push(b.vencord_plugin_card(
            &format!("req-{}", spec.id),
            spec.name,
            spec.description,
            show_on_switch.then_some((true, Action::Noop)),
            !spec.settings.is_empty(),
            Action::OpenPluginInfo(spec.id.to_owned()),
            &support,
            None,
        ));
    }
    if req_cards.is_empty() {
        root = b.push_div(root, b.muted_text("No plugins meet the search criteria."));
    } else {
        root = b.push_div(root, b.two_col_grid(req_cards, Some(0.62)));
    }

    root
}
