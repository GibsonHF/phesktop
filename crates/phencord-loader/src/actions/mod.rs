//! Core Discord Phoenix actions layer: UI-thread job queue, App update wrapper, native toasts,
//! confirm dialogs, Discord clipboard, external URLs, guarded deep-link navigation, visible
//! composer access, one-view cached repaints, authenticated REST requests, read-guarded `State`
//! store snapshots, native client ops, and attachment download helpers.

mod abi;
mod addrs;
mod app;
mod clipboard;
mod composer;
mod files;
mod jobs;
mod nav;
mod notice;
mod notify;
mod ops;
mod rest;
mod rest_decode;
mod store;
mod store_addrs;
pub(crate) mod store_mem;
mod store_read;
mod workspace;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod tests_101686;
#[cfg(test)]
mod tests_ffi;
#[cfg(test)]
mod tests_ffi_heap;
#[cfg(test)]
mod tests_ffi_workspace;
#[cfg(test)]
pub(crate) mod tests_store;
#[cfg(test)]
mod tests_guilds_future;
#[cfg(test)]
mod tests_store_extra;
#[cfg(test)]
mod tests_store_ffi;
#[cfg(test)]
mod tests_store_mem;

use std::ffi::c_void;

use phencord_sigscan::ActionSigs;

pub(crate) use addrs::{
    has_composer_insert_sigs, has_composer_mention_sigs, has_composer_text_sigs,
    has_keep_current_channel_sigs, has_toast_sigs, has_view_raw_sigs, ACTIONS_ENABLED_ON_MACOS,
};
pub(crate) use clipboard::copy_text;
pub(crate) use composer::{
    composer_insert, composer_mention, composer_replace, composer_text, visible_channel,
};
pub(crate) use files::{fetch_attachment, save_to_downloads, validate_attachment_url};
#[cfg(target_os = "windows")]
pub(crate) use jobs::on_host_window_changed;
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(unused_imports)
)]
pub(crate) use jobs::on_ui_thread;
pub(crate) use jobs::{drop_plugin_jobs, with_plugin_scope};
pub(crate) use nav::{navigate, navigate_to_message, open_url, validate_open_url};
pub(crate) use notice::{confirm, toast};
pub(crate) use notify::notify_view;
pub(crate) use ops::{mark_channel_read, mark_guilds_read, restore_status_on_disable, set_status};
pub(crate) use rest::rest;
pub(crate) use store::{enter_hook_scope, read, StoreBackend};
pub(crate) use store_mem::read_bytes;
pub(crate) use workspace::{tracks_windows, window_is_live};
pub(crate) use store_addrs::{
    has_fetch_attachment_sigs, has_rest_sigs, has_set_status_sigs, has_store_sigs,
};

#[cfg(test)]
pub(crate) fn clear_store_addrs_for_tests() {
    store_addrs::set_store_addrs_for_tests(None);
}

#[cfg(test)]
pub(crate) fn rest_slot_count_for_tests() -> usize {
    rest::rest_slot_count_for_tests()
}

/// Initializes live action addresses from the verified `ScanReport` at loader bootstrap.
///
/// # Safety
/// `sigs` must come from a `ScanReport` of the current process image mapped at `base_live`.
pub(crate) unsafe fn init(base_live: usize, sigs: &ActionSigs) {
    // SAFETY: forwarded from bootstrap.
    unsafe {
        app::init(base_live, sigs);
        store::init(base_live, sigs);
    }
}

/// Records the live `&App` pointer from a theme accessor detour.
pub(crate) fn record_app_ptr(app_ptr: *const c_void, source: &str) {
    app::record_app_ptr(app_ptr, source);
}

/// Records the live `&App` pointer from a settings hook when the theme detours have not yet.
pub(crate) fn record_app_ptr_if_unknown(app_ptr: *const c_void, source: &str) {
    app::record_app_ptr_if_unknown(app_ptr, source);
}
