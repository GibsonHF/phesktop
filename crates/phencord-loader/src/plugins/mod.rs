//! Unified Native Plugin Registry & Strictly Lazy Lifecycle Manager.
//!
//! Every built-in native plugin lives in the top-level `plugins/` directory:
//! - `plugins/api.rs` — shared `NativePlugin` trait, `PluginSpec`, `SettingDef`, `HookCaps`, helpers
//! - `plugins/fakenitro/mod.rs` — native FakeNitro (emoji/sticker/GoLive/client themes)
//! - `plugins/core_api/mod.rs` — required core plugins & lazy `_api/*` dependency modules
//! - `plugins/message_pipeline/mod.rs` — message logging, filtering, formatting & embeds
//! - `plugins/chat_input/mod.rs` — chat composer, commands, attachments, reactions & shortcuts
//! - `plugins/network_urls/mod.rs` — URL sanitizers, embed fixers, translation & external tools
//! - `plugins/css_theming/mod.rs` — live CSS & `ManaTheme` `SemanticColors` customization plugins
//! - `plugins/ui_rendering_a/mod.rs` — UI/UX enhancements (A–M)
//! - `plugins/ui_rendering_b/mod.rs` — UI/UX enhancements (M–V)
//! - `plugins/voice_audio/mod.rs` — voice channels, call UX, audio & stream helpers
//! - `plugins/notifications_state/mod.rs` — notifications, state tracking, typing & telemetry hygiene
//! - `plugins/permissions_rpc_dev/mod.rs` — roles/permissions, rich presence, devtools & menus
//! - `plugins/people/mod.rs` — shared people directory, member/message/profile decorations
//!
//! **Lazy loading guarantee:** disabled plugins NEVER invoke `on_enable()`, NEVER attach native
//! hooks, NEVER register CSS/theme tokens, and NEVER execute on message/UI hot paths.

#[forbid(unsafe_code)]
#[path = "../../../../plugins/api.rs"]
pub mod api;

#[path = "../../../../plugins/fakenitro/mod.rs"]
pub mod fakenitro;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/core_api/mod.rs"]
pub mod core_api;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/message_pipeline/mod.rs"]
pub mod message_pipeline;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/chat_input/mod.rs"]
pub mod chat_input;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/network_urls/mod.rs"]
pub mod network_urls;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/css_theming/mod.rs"]
pub mod css_theming;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/ui_rendering_a/mod.rs"]
pub mod ui_rendering_a;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/ui_rendering_b/mod.rs"]
pub mod ui_rendering_b;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/voice_audio/mod.rs"]
pub mod voice_audio;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/notifications_state/mod.rs"]
pub mod notifications_state;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/permissions_rpc_dev/mod.rs"]
pub mod permissions_rpc_dev;

#[forbid(unsafe_code)]
#[path = "../../../../plugins/people/mod.rs"]
pub mod people;

#[forbid(unsafe_code)]
mod availability;
#[forbid(unsafe_code)]
mod dispatch;
mod gateway_schema;
#[forbid(unsafe_code)]
mod lifecycle;
#[forbid(unsafe_code)]
mod registry;
#[forbid(unsafe_code)]
mod support;
#[forbid(unsafe_code)]
mod ui_dispatch;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_accounts;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_availability;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_availability_boot;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_availability_menus;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_availability_partial;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_availability_rules;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_inventory;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_lifecycle;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_pipeline;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_support_marks;

pub use availability::set_runtime_scan;
#[cfg(test)]
pub(crate) use availability::{set_platform_for_tests, TargetPlatform};
#[allow(unused_imports)]
pub use dispatch::{
    dispatch_edit_message, dispatch_gateway_event, dispatch_gateway_event_from, gateway_event_kept,
    dispatch_incoming_message, dispatch_outgoing_message, note_ready_account, signed_in_accounts,
};
#[cfg(test)]
pub use lifecycle::{init_at_boot, reset_for_tests};
#[allow(unused_imports)]
pub use lifecycle::{active_count, is_active, BootSummary};
pub use lifecycle::{
    active_caps, apply_config, fakenitro_should_install, has_active_cap,
    init_at_boot_with_fakenitro,
    needs_restart,
};
#[allow(unused_imports)]
pub use registry::all_native_specs;
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_imports))]
pub use registry::{is_no_f1_active, is_no_middle_click_paste_active};
pub use registry::{
    all_specs_including_fakenitro, canonical_plugin_id, find_spec, is_enabled, FAKENITRO_SPEC,
};
#[cfg(test)]
pub use support::plugin_partial_notice;
pub use support::{plugin_modal_notice, plugin_support, PluginSupport};
pub use ui_dispatch::{
    call_on_ui, call_on_ui_action, call_on_ui_text, is_ui_plugin_active, ui_plugin_index,
    ui_plugins, UiPlugin,
};
