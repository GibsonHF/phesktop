//! Native `css_theming` plugin batch (10 Vencord plugins).
//!
//! All plugins in this module are disabled by default (`default_enabled: false`) and declare
//! [`HookCaps::DYNAMIC_THEME`], so enabling any plugin immediately applies live `ManaTheme`
//! `SemanticColors` token overrides and CSS rules via `ThemeEngine`, and disabling reverts cleanly.
//! `ircColors` is the exception: it recolours user names through the UI tap (`HookCaps::UI`).

mod blur_and_client;
mod code_and_folders;
mod color_helpers;
mod folder_colors;
mod irc_match;
mod irc_reply_state;
mod profile_and_status;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_irc;
#[cfg(test)]
mod tests_irc_edge;
#[cfg(test)]
mod tests_plain_folder_icon;
mod user_colors;

use crate::plugins::api::NativePlugin;

use self::blur_and_client::{BlurNsfwPlugin, ClientThemePlugin};
use self::code_and_folders::{FixCodeblockGapPlugin, PlainFolderIconPlugin, ThemeAttributesPlugin};
use self::profile_and_status::{ColorSightedPlugin, FakeProfileThemesPlugin, NoProfileThemesPlugin};
use self::user_colors::{IrcColorsPlugin, RoleColorEverywherePlugin};

#[allow(unused_imports)]
pub use self::blur_and_client::build_client_theme_palette;
#[allow(unused_imports)]
pub use self::color_helpers::{
    blend_colors, color_to_rgb_u32, rgb_to_hsl, rgb_u32_to_color, safe_parse_hex_color,
};
#[allow(unused_imports)]
pub use self::profile_and_status::{
    decode_3y3_text, decode_profile_theme, encode_3y3_text, encode_profile_theme,
    resolve_profile_theme, strip_3y3_tags,
};
#[allow(unused_imports)]
pub use self::user_colors::{blend_role_message_color, irc_color_for_user, should_apply_irc_color};

/// Returns all 10 native plugins in the `css_theming` Vencord batch.
pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(BlurNsfwPlugin),
        Box::new(ClientThemePlugin),
        Box::new(ColorSightedPlugin),
        Box::new(FakeProfileThemesPlugin),
        Box::new(FixCodeblockGapPlugin),
        Box::new(IrcColorsPlugin),
        Box::new(NoProfileThemesPlugin),
        Box::new(PlainFolderIconPlugin),
        Box::new(RoleColorEverywherePlugin),
        Box::new(ThemeAttributesPlugin),
    ]
}
