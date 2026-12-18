//! Shared people directory and member, message and profile decorations.

pub mod anchors;
pub mod decor;
pub mod directory;
mod friends_since;
mod ingest;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_store;

use crate::plugins::api::NativePlugin;

pub use friends_since::FriendsSincePlugin;

const CONSUMERS: &[&str] = &[
    "typingIndicator",
    "typingTweaks",
    "platformIndicators",
    "userVoiceShow",
    "showTimeoutDuration",
    "memberCount",
    "forceOwnerCrown",
    "friendsSince",
    "showHiddenThings",
    "showHiddenChannels",
];

pub fn wants_events() -> bool {
    CONSUMERS.iter().any(|id| crate::plugins::is_active(id))
}

pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![Box::new(FriendsSincePlugin)]
}
