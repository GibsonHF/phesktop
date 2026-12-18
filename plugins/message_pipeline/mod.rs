//! Native Rust `message_pipeline` plugins ported from Vencord (18 plugins).
//!
//! Covers outgoing message transforms, edit-message transforms, incoming Discord `Message`
//! deserialization transforms, bounded in-memory caches, persistent local stores, and live CSS.
//! Every plugin defaults to `default_enabled: false` so disabled plugins install zero native hooks.

mod blocked_and_preview;
mod helpers;
mod invisible_chat;
mod link_embeds_cache;
mod message_latency;
mod message_link_embeds;
mod message_logger;
mod message_logger_ghost;
mod message_logger_history;
mod message_logger_menu;
mod message_logger_state;
mod quick_reply;
mod regex_parser;
mod regex_vm;
mod send_timestamps;
mod silent_and_embeds;
mod spam_click_latency;
mod stegcloak;
mod text_replace;
mod unindent;
mod unsuppress_embeds;
mod valid_entities;
mod valid_reply;
mod who_reacted;
mod who_reacted_access;
mod who_reacted_cache;

#[cfg(test)]
mod tests_a;
#[cfg(test)]
mod tests_b;
#[cfg(test)]
mod tests_c;
#[cfg(test)]
mod tests_d;
#[cfg(test)]
mod tests_latency;
#[cfg(test)]
mod tests_valid_reply;
#[cfg(test)]
mod tests_invisible_chat;
#[cfg(test)]
mod tests_message_actions;
#[cfg(test)]
mod tests_message_actions_extra;
#[cfg(test)]
mod tests_message_logger;
#[cfg(test)]
mod tests_message_logger_menu;

use crate::plugins::api::NativePlugin;

#[allow(unused_imports)]
pub use blocked_and_preview::{
    build_direct_jump_url, build_message_preview, is_no_unblock_to_jump_active, MessagePreview,
};
#[allow(unused_imports)]
pub use quick_reply::QuickReplyTarget;
#[allow(unused_imports)]
pub use send_timestamps::rewrite_timestamps_at;
#[allow(unused_imports)]
pub use unindent::unindent_codeblocks;
#[allow(unused_imports)]
pub use spam_click_latency::{
    resolve_message_click_action, ClickEventContext, MessageClickAction,
};

/// Returns all 18 native `message_pipeline` plugins.
pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(invisible_chat::InvisibleChatPlugin),
        Box::new(spam_click_latency::ILoveSpamPlugin),
        Box::new(spam_click_latency::MessageClickActionsPlugin),
        Box::new(message_latency::MessageLatencyPlugin),
        Box::new(message_link_embeds::MessageLinkEmbedsPlugin::new()),
        Box::new(message_logger::MessageLoggerPlugin::new()),
        Box::new(blocked_and_preview::NoBlockedMessagesPlugin::new()),
        Box::new(blocked_and_preview::NoUnblockToJumpPlugin),
        Box::new(blocked_and_preview::PreviewMessagePlugin::new()),
        Box::new(quick_reply::QuickReplyPlugin::new()),
        Box::new(send_timestamps::SendTimestampsPlugin),
        Box::new(silent_and_embeds::SilentMessageTogglePlugin::new()),
        Box::new(text_replace::TextReplacePlugin::new()),
        Box::new(unindent::UnindentPlugin),
        Box::new(unsuppress_embeds::UnsuppressEmbedsPlugin),
        Box::new(valid_reply::ValidReplyPlugin::new()),
        Box::new(valid_entities::ValidUserPlugin::new()),
        Box::new(who_reacted::WhoReactedPlugin::new()),
    ]
}
