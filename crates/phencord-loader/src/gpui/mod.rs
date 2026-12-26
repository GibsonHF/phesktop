//! Native GPUI / Mana widget bindings and Vencord-style Phencord Settings pages
//! rendered directly inside Discord Phoenix's own User Settings window.

#[forbid(unsafe_code)]
mod actions;
mod builder;
mod builder_buttons;
#[forbid(unsafe_code)]
mod builder_cards;
mod builder_inputs;
#[forbid(unsafe_code)]
mod cache;
#[forbid(unsafe_code)]
mod card_server_info;
mod callbacks;
#[forbid(unsafe_code)]
mod dispatch;
#[forbid(unsafe_code)]
mod dispatch_async;
#[forbid(unsafe_code)]
mod modal;
#[forbid(unsafe_code)]
mod modal_fakenitro;
#[forbid(unsafe_code)]
mod modal_plugin;
#[forbid(unsafe_code)]
mod modal_ui;
#[forbid(unsafe_code)]
mod net_backup;
#[cfg_attr(not(target_os = "windows"), forbid(unsafe_code))]
mod os_dialogs;
#[forbid(unsafe_code)]
mod page_backup;
#[forbid(unsafe_code)]
mod page_cloud;
#[forbid(unsafe_code)]
mod page_general;
#[forbid(unsafe_code)]
mod page_plugins;
#[forbid(unsafe_code)]
mod page_themes;
#[forbid(unsafe_code)]
mod page_updater;
mod raw_div;
#[forbid(unsafe_code)]
mod state;
mod style;
mod symbols;
#[cfg(test)]
mod tests;
mod ui_kit;
mod ui_tooltip;

use phencord_common::PhencordPaths;

#[allow(unused_imports)]
pub use cache::{flush_pending_config_save, invalidate_ui_caches, on_native_input_changed};
pub use modal::build_modal_overlay_element;
#[allow(unused_imports)]
pub(crate) use net_backup::{hardened_http_agent_with_timeout, validate_public_https_url};
#[allow(unused_imports)]
pub use raw_div::{
    intern, noop_drop, RawAnyElement, RawButton, RawDiv, RawImg, RawSelect, RawSwitch, RcFnVtbl,
    RcInner, Scratch, SharedString,
};
pub(crate) use raw_div::shared_string_to_str;
#[allow(unused_imports)]
pub use state::{
    clear_notice, close_modal, close_modal_immediate, has_active_modal, has_open_modal,
    has_ui_modal, open_ui_modal, select_tab, selected_tab, Tab,
};
pub(crate) use state::set_updater_notice;
pub use symbols::{init, supports_floating_modal};
pub(crate) use style::write_ui_style;
#[cfg(test)]
pub(crate) use page_plugins::{plugin_matches_search, required_cards};
pub(crate) use ui_kit::{
    build_ui, build_ui_around, icon_id, push_child, ui_color, UI_ICON_ID_PREFIX,
};

use builder::Builder;
use cache::cached_config;
use page_backup::render_backup_page;
use page_cloud::render_cloud_page;
use page_general::render_general_page;
use page_plugins::render_plugins_page;
use page_themes::render_themes_page;
use page_updater::render_updater_page;
use state::active_notice_for;
use symbols::SYMBOLS;

/// Renders the currently selected Phencord settings tab natively into Discord's `sret: *mut RawAnyElement`.
pub fn render_phencord_page(sret: *mut RawAnyElement) -> bool {
    let Some(sym) = SYMBOLS.get() else {
        return false;
    };
    let b = Builder::new(sym);
    let Ok(paths) = PhencordPaths::resolve() else {
        return false;
    };
    let cfg = cached_config(&paths);

    let mut root = b.flex_col(b.flex(b.raw_div()));
    root = b.style_div(root, |s| {
        s.gap(14.0, 14.0);
        // Expand symmetrically inside Phoenix's centered 627pt settings column to match
        // Vencord's ~697pt content width (two 340pt plugin cards + 16pt gap).
        s.margin(0.0, -35.0, 0.0, -35.0);
        // Breathing room at bottom of scrollable settings pane.
        s.padding(0.0, 0.0, 44.0, 0.0);
    });

    let tab = selected_tab();
    if let Some(note) = active_notice_for(tab) {
        root = b.push_div(root, b.notice_card(&note));
    }

    root = match tab {
        Tab::General => render_general_page(&b, root, &cfg),
        Tab::Plugins => render_plugins_page(&b, root, &cfg),
        Tab::Themes => render_themes_page(&b, root, &paths, &cfg),
        Tab::Updater => render_updater_page(&b, root, &cfg),
        Tab::Cloud => render_cloud_page(&b, root, &cfg),
        Tab::Backup => render_backup_page(&b, root),
    };

    b.write_any(root, sret);
    true
}
