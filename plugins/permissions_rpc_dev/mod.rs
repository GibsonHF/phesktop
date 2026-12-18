//! Native Phencord implementations of the `permissions_rpc_dev` Vencord plugin batch (29 plugins):
//! role/permission inspection & UI helpers, Rich Presence / activity management, Spotify client UX,
//! and developer diagnostics.
//!
//! Strictly client-side UX, formatting, CSS customization, permission bitfield decoding, local
//! presence/activity payload builders, and developer diagnostics. Disabled plugins incur zero
//! runtime hook overhead.

#![cfg_attr(not(test), allow(dead_code))]

mod better_role_dot;
mod claude_search;
mod context_menus;
mod custom_rpc;
mod custom_rpc_spec;
mod devtools_and_urls;
mod game_activity_toggle;
mod helpers;
mod ignore_activities;
mod invites_and_hidden;
mod music_rich_presence;
mod music_rich_presence_spec;
mod permissions_modal;
mod permissions_viewer;
mod presence_status;
mod roles_and_context;
mod server_and_diagnostics;
mod server_info_format;
mod server_info_modal;
mod server_info_store;
mod show_hidden_channels;
mod show_hidden_things;
mod show_timeout_duration;
mod spotify;
mod view_raw;
mod view_raw_menu;

#[cfg(test)]
mod tests_a;
#[cfg(test)]
mod tests_b;
#[cfg(test)]
mod tests_presence;
#[cfg(test)]
mod tests_show_hidden;
#[cfg(test)]
mod tests_role_dot_ui;
#[cfg(test)]
mod tests_wave2_p1;
#[cfg(test)]
mod tests_actions_store;
#[cfg(test)]
mod tests_menus;

use crate::plugins::api::NativePlugin;

#[allow(unused_imports)]
pub use custom_rpc::build_custom_rpc_activity;
#[allow(unused_imports)]
pub use devtools_and_urls::{
    clear_local_experiment_buckets, f8_break_trigger_count, format_console_shortcut_list,
    format_user_url, format_user_url_from_json, get_local_experiment_bucket,
    resolve_console_shortcut, set_local_experiment_bucket, should_trigger_f8_break,
    ConsoleShortcut, CONSOLE_SHORTCUT_CATALOG,
};
#[allow(unused_imports)]
pub use game_activity_toggle::{
    game_activity_state, game_activity_state_from_store, toggle_game_activity,
    toggle_spotify_activity, GameActivityState,
};
#[allow(unused_imports)]
pub use helpers::{
    format_role_color_hex, is_valid_http_url, validate_snowflake,
};
#[allow(unused_imports)]
pub use ignore_activities::{
    filter_activities, should_filter_outbound_activity, should_ignore_activity,
};
#[allow(unused_imports)]
pub use invites_and_hidden::{
    build_pause_invites_payload, permission_editor_ui_policy, PermissionEditorUiPolicy,
};
#[allow(unused_imports)]
pub use show_hidden_channels::should_show_hidden_channel;
#[allow(unused_imports)]
pub use music_rich_presence::{
    build_music_rich_presence, music_activity, resolve_music_backend_urls, MusicTrackInfo,
};
#[allow(unused_imports)]
pub use permissions_viewer::{
    decode_permissions, parse_permissions_bitfield, permissions_sort_order_from_ctx,
    resolve_role_permissions, GrantedPermission, PermissionFlag, PermissionsSortOrder,
    RolePermissionInput, DISCORD_PERMISSIONS,
};
#[allow(unused_imports)]
pub use presence_status::{
    active_custom_idle_policy, auto_dnd_on_presence_game, auto_dnd_status_override,
    custom_idle_policy, normalize_online_status, resolve_auto_dnd_transition, AutoDndState,
    IdlePolicy,
};
#[allow(unused_imports)]
pub use better_role_dot::role_dot_copy_color;
#[allow(unused_imports)]
pub use roles_and_context::{
    build_role_context_actions, build_role_icon_url, full_search_context_actions,
    should_show_owner_crown, RoleContextActions,
};
#[allow(unused_imports)]
pub use server_and_diagnostics::{
    decode_minified_react_error, extract_server_info, format_startup_timings_report,
    live_server_info_snapshot, record_startup_timing, startup_timings_snapshot, ServerInfoSummary,
    StartupTimingMark,
};
#[allow(unused_imports)]
pub use server_info_store::{
    refresh_server_info_from_store, refresh_server_info_if_stale, select_server_info_guild,
    server_info_picker_snapshot, summary_from_store_guild, ServerInfoExtra,
};
#[allow(unused_imports)]
pub use show_timeout_duration::{
    compute_timeout_from_message, format_timeout_duration,
    parse_iso8601_epoch_secs, remaining_timeout_secs, TimeoutDurationInfo,
};
#[allow(unused_imports)]
pub use spotify::{
    expand_spotify_share_command, format_spotify_link, get_spotify_track_state,
    set_spotify_track_state, spotify_auto_pause_preferences, SpotifyAutoPausePreferences,
    SpotifyTrackState,
};
#[allow(unused_imports)]
pub use view_raw::{
    cached_raw_message, format_raw_json, inspect_raw_object, sort_json_keys, strip_sensitive_json,
    RawInspectKind,
};

pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(roles_and_context::AlwaysExpandRolesPlugin),
        Box::new(presence_status::AutoDndWhilePlayingPlugin),
        Box::new(roles_and_context::BetterRoleContextPlugin),
        Box::new(better_role_dot::BetterRoleDotPlugin),
        Box::new(claude_search::ClaudeSearchPlugin),
        Box::new(devtools_and_urls::ConsoleShortcutsPlugin),
        Box::new(devtools_and_urls::CopyUserUrlsPlugin),
        Box::new(presence_status::CustomIdlePlugin),
        Box::new(custom_rpc::CustomRpcPlugin),
        Box::new(devtools_and_urls::ExperimentsPlugin),
        Box::new(devtools_and_urls::F8BreakPlugin),
        Box::new(roles_and_context::ForceOwnerCrownPlugin),
        Box::new(roles_and_context::FullSearchContextPlugin),
        Box::new(game_activity_toggle::GameActivityTogglePlugin),
        Box::new(ignore_activities::IgnoreActivitiesPlugin),
        Box::new(music_rich_presence::MusicRichPresencePlugin),
        Box::new(invites_and_hidden::PauseInvitesForeverPlugin),
        Box::new(invites_and_hidden::PermissionFreeWillPlugin),
        Box::new(permissions_viewer::PermissionsViewerPlugin),
        Box::new(server_and_diagnostics::ReactErrorDecoderPlugin),
        Box::new(server_and_diagnostics::ServerInfoPlugin),
        Box::new(show_hidden_channels::ShowHiddenChannelsPlugin),
        Box::new(show_hidden_things::ShowHiddenThingsPlugin),
        Box::new(show_timeout_duration::ShowTimeoutDurationPlugin),
        Box::new(spotify::SpotifyControlsPlugin),
        Box::new(spotify::SpotifyCrackPlugin),
        Box::new(spotify::SpotifyShareCommandsPlugin),
        Box::new(server_and_diagnostics::StartupTimingsPlugin),
        Box::new(view_raw::ViewRawPlugin),
    ]
}
