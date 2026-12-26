//! Native Phencord implementations of Vencord's `chat_input` plugin batch (22 plugins).
//!
//! Covers chat composer enhancements, custom slash commands/tags, attachment filename
//! anonymisation, reply mention suppression, masked URL unmasking, emoji/sticker helpers,
//! quick reactions, super reaction tweaks, and keyboard/input hygiene.

mod anonymise_files;
mod anonymise_state;
mod attachments;
mod commands;
mod composer_and_links;
mod copy_file_contents;
mod copy_sticker_links;
mod emojis;
mod expression_manager;
mod helpers;
mod input_and_mentions;
mod petpet;
mod petpet_render;
mod social_commands;
mod stickers_and_reactions;
mod super_reactions;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_anonymise_toggle;
#[cfg(test)]
mod tests_attachments_live;
#[cfg(test)]
mod tests_composer;

use crate::plugins::api::NativePlugin;

use self::anonymise_files::AnonymiseFileNames;
use self::attachments::{AddAttachments, BetterUploadButton};
use self::commands::CustomCommands;
use self::composer_and_links::{CharacterCounter, GifPaste, NoMaskedUrlPaste};
use self::copy_file_contents::CopyFileContents;
use self::copy_sticker_links::CopyStickerLinks;
use self::emojis::{CopyEmojiMarkdown, FavoriteEmojiFirst, NoServerEmojis};
use self::expression_manager::ExpressionManager;
use self::input_and_mentions::{NoF1, NoMiddleClickPaste, NoReplyMention};
use self::petpet::Petpet;
use self::social_commands::{FriendInvites, QuickMention};
use self::stickers_and_reactions::{GreetStickerPicker, MoreQuickReactions, StickerPaste};
use self::super_reactions::SuperReactionTweaks;

pub use self::anonymise_files::{
    anonymise_upload_filename, is_anonymise_file_names_active, note_upload_spawn,
    set_upload_toggle_ready,
};
#[allow(unused_imports)]
pub use self::composer_and_links::{
    CharCountDiag, handle_gif_picker_url, is_gif_paste_active, is_no_masked_url_paste_active,
};
#[cfg(test)]
pub use self::composer_and_links::{evaluate_char_count, last_observed_char_count};
#[allow(unused_imports)]
pub use self::emojis::{format_emoji_markdown, should_show_autocomplete_emoji};
pub use self::input_and_mentions::{is_no_f1_active, is_no_middle_click_paste_active};
#[allow(unused_imports)]
pub use self::stickers_and_reactions::{
    format_sticker_marker, handle_sticker_picker_id, is_sticker_paste_active,
    quick_reaction_count_override,
};
#[allow(unused_imports)]
pub use self::super_reactions::{
    SuperReactionConfig, effective_burst_playing_count, super_reaction_config,
};

pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(AddAttachments),
        Box::new(AnonymiseFileNames),
        Box::new(BetterUploadButton),
        Box::new(CharacterCounter),
        Box::new(CopyEmojiMarkdown),
        Box::new(CopyFileContents::new()),
        Box::new(CopyStickerLinks),
        Box::new(CustomCommands),
        Box::new(ExpressionManager),
        Box::new(FavoriteEmojiFirst),
        Box::new(FriendInvites),
        Box::new(GifPaste),
        Box::new(GreetStickerPicker),
        Box::new(MoreQuickReactions),
        Box::new(NoF1),
        Box::new(NoMaskedUrlPaste),
        Box::new(NoMiddleClickPaste),
        Box::new(NoReplyMention),
        Box::new(NoServerEmojis),
        Box::new(Petpet),
        Box::new(QuickMention),
        Box::new(StickerPaste),
        Box::new(SuperReactionTweaks),
    ]
}

#[cfg(test)]
pub(crate) mod anonymise_test_support {
    pub(crate) use super::anonymise_files::{
        reset_anonymise_state_for_tests, toggle_button, AnonymiseFileNames,
    };
}
