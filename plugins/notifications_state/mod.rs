//! Native Phencord implementations of Vencord's `notifications_state` plugin batch (19 plugins).
//!
//! Covers notifications, Flux/store state tracking, typing indicators/suppression, and console
//! hygiene. Every plugin stays completely inert until enabled (`default_enabled: false`).

// `phencord-loader` is a `cdylib`; exported helper APIs for runtime hooks are exercised by tests.
#![cfg_attr(not(test), allow(dead_code))]

mod badges_and_guild;
mod better_sessions;
mod console_janitor;
mod crash_handler;
mod helpers;
mod keep_current_channel;
mod keep_current_channel_store;
mod one_ping_per_dm;
mod one_ping_per_dm_state;
mod pending_typing_ack;
mod read_all_state;
mod relationship_guilds;
mod relationship_notifier;
mod relationship_names;
mod relationship_notifier_diff;
mod relationship_ready;
mod relationships_and_channel;
mod silent_typing;
mod summaries;
mod typing_display;
mod typing_roles;
mod typing_state;
mod xsoverlay;
mod xsoverlay_payload;
mod xsoverlay_ws;

#[cfg(test)]
mod tests_a;
#[cfg(test)]
pub(crate) use tests_a::GLOBAL_TEST_LOCK;
#[cfg(test)]
mod tests_b;
#[cfg(test)]
mod tests_c;
#[cfg(test)]
mod tests_typing_gateway;
#[cfg(test)]
mod tests_typing_store;
#[cfg(test)]
mod tests_typing_ui;
#[cfg(test)]
mod tests_wave2_p1;
#[cfg(test)]
mod tests_actions_store;
#[cfg(test)]
mod tests_relationship_guilds;

use crate::plugins::api::NativePlugin;

#[allow(unused_imports)]
pub use badges_and_guild::{
    build_new_guild_settings_payload, effective_system_badge_count, new_guild_settings_active,
    no_devtools_warning_active, should_preserve_auth_token_on_devtools,
    should_show_guild_activity_badge, should_suppress_devtools_banner,
    should_suppress_system_badge, MUTED_SERVERS_ACTIVITY_BADGE_SPEC, NEW_GUILD_SETTINGS_SPEC,
    NO_DEVTOOLS_WARNING_SPEC, NO_SYSTEM_BADGE_SPEC,
};
#[allow(unused_imports)]
pub use better_sessions::{
    better_sessions_display_name, better_sessions_policy, better_sessions_poll_if_due,
    better_sessions_reconcile, better_sessions_set_name, parse_auth_sessions_response,
    BetterSessionsPolicy, SessionSnapshot, BETTER_SESSIONS_MIN_POLL_MINUTES,
    BETTER_SESSIONS_MIN_POLL_MS, BETTER_SESSIONS_SPEC,
};
#[allow(unused_imports)]
pub use console_janitor::{
    console_janitor_should_allow, console_janitor_suppressed_count, should_allow_console_log,
    ConsoleAllowedLevels, ConsoleJanitorPolicy, ConsoleLevel, CONSOLE_JANITOR_SPEC,
};
#[allow(unused_imports)]
pub use crash_handler::{
    crash_handler_handle_crash, crash_handler_last_incident, crash_handler_total_recovered,
    CrashIncident, CrashRecoveryAction, CRASH_HANDLER_SPEC,
};
#[allow(unused_imports)]
pub use one_ping_per_dm::{
    is_one_ping_per_dm_enabled, one_ping_mark_read, should_mute_message_ping, DmChannelKind,
    DmPingChannelState, OnePingTracker, ONE_PING_PER_DM_SPEC,
};
#[allow(unused_imports)]
pub use pending_typing_ack::{
    build_bulk_ack_payload, format_friend_request_label, is_typing_animation_disabled,
    no_pending_count_filter, sort_friend_requests, FriendRequestEntry, PendingCounts,
    NO_PENDING_COUNT_SPEC, NO_TYPING_ANIMATION_SPEC, READ_ALL_NOTIFICATIONS_BUTTON_SPEC,
    SORT_FRIEND_REQUESTS_SPEC,
};
#[allow(unused_imports)]
pub use relationship_notifier::{
    relationship_notifier_mark_manual_removal, relationship_notifier_sync_snapshot,
};
#[cfg(test)]
pub use relationship_notifier::{
    relationship_notifier_age_ready_for_tests, relationship_notifier_take_notices,
};
#[allow(unused_imports)]
pub use relationship_notifier_diff::{
    diff_relationship_snapshots, RelationshipRemovalEvent, RelationshipRemovalKind,
    RelationshipSnapshot, RELATIONSHIP_NOTIFIER_SPEC,
};
#[allow(unused_imports)]
pub use relationships_and_channel::{
    implicit_relationships_filter_and_sort, implicit_relationships_snapshot,
    implicit_relationships_sort_by_affinity, keep_current_channel_record,
    keep_current_channel_restore, ImplicitRelationshipEntry, SavedChannelLocation,
    IMPLICIT_RELATIONSHIPS_SPEC, KEEP_CURRENT_CHANNEL_SPEC,
};
#[allow(unused_imports)]
pub use silent_typing::{
    should_suppress_typing, should_suppress_typing_with_ctx, silent_typing_policy,
    silent_typing_toggle, SilentTypingPolicy, SILENT_TYPING_SPEC,
};
#[allow(unused_imports)]
pub use typing_display::{
    active_typers_in_channel, filter_channel_typers, format_typing_user_style,
    format_typing_users, typing_indicator_mode, TypingIndicatorMode, TypingUserDisplay,
    TypingUserInfo, TYPING_INDICATOR_SPEC, TYPING_TWEAKS_SPEC,
};
#[allow(unused_imports)]
pub use typing_state::tracked_channel_view;
#[allow(unused_imports)]
pub use xsoverlay::xsoverlay_last_payload;
#[allow(unused_imports)]
pub use xsoverlay_payload::{
    build_xsoverlay_notification, encode_xsoverlay_udp_json, XsOverlayEndpoint, XsOverlayEventKind,
    XsOverlayInput, XsOverlayPayload, XSOVERLAY_SPEC,
};

pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(better_sessions::BetterSessionsPlugin),
        Box::new(console_janitor::ConsoleJanitorPlugin),
        Box::new(crash_handler::CrashHandlerPlugin),
        Box::new(summaries::SummariesPlugin),
        Box::new(relationships_and_channel::ImplicitRelationshipsPlugin),
        Box::new(relationships_and_channel::KeepCurrentChannelPlugin),
        Box::new(badges_and_guild::MutedServersActivityBadgePlugin),
        Box::new(badges_and_guild::NewGuildSettingsPlugin),
        Box::new(badges_and_guild::NoDevtoolsWarningPlugin),
        Box::new(pending_typing_ack::NoPendingCountPlugin),
        Box::new(badges_and_guild::NoSystemBadgePlugin),
        Box::new(pending_typing_ack::NoTypingAnimationPlugin),
        Box::new(one_ping_per_dm::OnePingPerDmPlugin),
        Box::new(pending_typing_ack::ReadAllNotificationsButtonPlugin),
        Box::new(relationship_notifier::RelationshipNotifierPlugin),
        Box::new(silent_typing::SilentTypingPlugin),
        Box::new(pending_typing_ack::SortFriendRequestsPlugin),
        Box::new(typing_display::TypingIndicatorPlugin),
        Box::new(typing_display::TypingTweaksPlugin),
        Box::new(xsoverlay::XsOverlayPlugin),
    ]
}
