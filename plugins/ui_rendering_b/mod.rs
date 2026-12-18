//! Native UI/UX rendering plugins (M–V) ported from Vencord into Phencord.
//!
//! Includes all 16 plugins from the `ui_rendering_b` batch:
//! `mutualGroupDMs`, `noMosaic`, `noOnboardingDelay`, `overrideForumDefaults`, `pinDms`,
//! `platformIndicators`, `replyTimestamp`, `revealAllSpoilers`, `serverListIndicators`,
//! `showAllMessageButtons`, `showConnections`, `showMeYourName`, `unlockedAvatarZoom`,
//! `userMessagesPronouns`, `vencordToolbox`, and `viewIcons`.

mod avatar_zoom;
mod buttons_and_connections;
mod helpers;
mod mosaic_onboarding_forum;
mod mutual_group_dms;
mod names_and_zoom;
mod pin_dms;
mod platform_and_reply;
mod pronouns;
mod reply_timestamp;
mod spoilers_and_server_list;
mod toolbox_and_icons;

#[cfg(test)]
mod tests_a;
#[cfg(test)]
mod tests_avatar_zoom;
#[cfg(test)]
mod tests_b;
#[cfg(test)]
mod tests_buttons;
#[cfg(test)]
mod tests_reply_timestamp;

#[cfg(test)]
static GLOBAL_CACHE_TEST_LOCK: std::sync::LazyLock<std::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(()));

use crate::plugins::api::NativePlugin;

#[allow(unused_imports)]
pub use avatar_zoom::{UNLOCKED_AVATAR_ZOOM_SPEC, UnlockedAvatarZoomPlugin, avatar_max_zoom};
#[allow(unused_imports)]
pub use buttons_and_connections::{
    SHOW_ALL_MESSAGE_BUTTONS_SPEC, SHOW_CONNECTIONS_SPEC, ShowAllButtonsConfig,
    ShowAllMessageButtonsPlugin, ShowConnectionsPlugin, show_all_buttons_config,
};
#[allow(unused_imports)]
pub use mosaic_onboarding_forum::{
    NO_MOSAIC_SPEC, NO_ONBOARDING_DELAY_SPEC, NoMosaicPlugin, NoOnboardingDelayPlugin,
    OVERRIDE_FORUM_DEFAULTS_SPEC, OverrideForumDefaultsPlugin, onboarding_delay_ms,
    resolve_forum_defaults,
};
#[allow(unused_imports)]
pub use mutual_group_dms::{
    MUTUAL_GROUP_DMS_SPEC, MutualGroupDmsPlugin, mutual_group_dms_for_user,
    record_group_dm_channel,
};
#[allow(unused_imports)]
pub use names_and_zoom::{
    SHOW_ME_YOUR_NAME_SPEC, ShowMeYourNamePlugin, SmynAuthor, SmynOptions, format_smyn_name,
    set_friend_nickname,
};
#[allow(unused_imports)]
pub use pin_dms::{PIN_DMS_SPEC, PinDmsPlugin};
#[allow(unused_imports)]
pub use platform_and_reply::{PLATFORM_INDICATORS_SPEC, PlatformIndicatorsPlugin};
#[allow(unused_imports)]
pub use reply_timestamp::{REPLY_TIMESTAMP_SPEC, ReplyTimestampPlugin};
#[allow(unused_imports)]
pub use pronouns::{
    USER_MESSAGES_PRONOUNS_SPEC, UserMessagesPronounsPlugin, cache_user_pronouns, format_pronouns,
    set_pronouns_self_user,
};
#[allow(unused_imports)]
pub use spoilers_and_server_list::{
    REVEAL_ALL_SPOILERS_SPEC, RevealAllSpoilersPlugin, SERVER_LIST_INDICATORS_SPEC,
    ServerListIndicatorsPlugin, format_server_list_indicators, mark_message_spoilers_revealed,
    reveal_message_spoilers, reveal_spoilers_in_text, strip_spoiler_filename_prefix,
};
#[allow(unused_imports)]
pub use toolbox_and_icons::{
    VENCORD_TOOLBOX_SPEC, VIEW_ICONS_SPEC, VencordToolboxPlugin, ViewIconsPlugin,
    build_view_icon_url, toolbox_quick_actions,
};

// ===========================================================================
// Batch Registration
// ===========================================================================

pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(MutualGroupDmsPlugin),
        Box::new(NoMosaicPlugin),
        Box::new(NoOnboardingDelayPlugin),
        Box::new(OverrideForumDefaultsPlugin),
        Box::new(PinDmsPlugin),
        Box::new(PlatformIndicatorsPlugin),
        Box::new(ReplyTimestampPlugin),
        Box::new(RevealAllSpoilersPlugin),
        Box::new(ServerListIndicatorsPlugin),
        Box::new(ShowAllMessageButtonsPlugin),
        Box::new(ShowConnectionsPlugin),
        Box::new(ShowMeYourNamePlugin),
        Box::new(UnlockedAvatarZoomPlugin),
        Box::new(UserMessagesPronounsPlugin),
        Box::new(VencordToolboxPlugin),
        Box::new(ViewIconsPlugin),
    ]
}
