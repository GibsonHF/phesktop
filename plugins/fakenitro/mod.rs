//! Built-in native `FakeNitro` plugin for Discord Phoenix (ported from Vencord's FakeNitro).
//!
//! Features (matching all 11 official Vencord FakeNitro settings + Client Themes):
//! - **Enable Emoji Bypass / Emoji Size**: unlocks animated & external emojis in the Emoji Picker
//!   (including servers without `USE_EXTERNAL_EMOJIS`) and rewrites unusable `<a:name:id>` / `<:name:id>`
//!   into CDN URLs or masked hyperlinks on outgoing messages, scheduled messages, and edits.
//! - **Transform Emojis**: transforms incoming FakeNitro emoji CDN links back into real custom
//!   emojis (`<a:name:id>` / `<:name:id>`) and strips duplicate image embeds.
//! - **Enable Sticker Bypass / Sticker Size**: unlocks other servers' stickers and rewrites their
//!   `sticker_ids` into `media.discordapp.net/stickers/{id}.png` (`.gif`) links on outgoing messages.
//! - **Transform Stickers**: transforms incoming FakeNitro sticker CDN links back into native
//!   `sticker_items` and strips duplicate image embeds.
//! - **Transform Compound Sentence**: controls whether incoming fake emoji/sticker links inside
//!   multi-word sentences are transformed or left as links (default `false`, matching Vencord).
//! - **Enable Stream Quality Bypass**: unlocks 1080p / 1440p / Source / 60 FPS GoLive streaming
//!   without Nitro or server boosts.
//! - **Use Hyper Links / Hyper Link Text**: formats fake links as `[{{NAME}}](url)` or plain URLs.
//! - **Disable Embed Permission Check**: when disabled (default `false`), a toast warns after links
//!   were sent into a channel without `EMBED_LINKS` (`1 << 14`); the links are sent either way.
//! - **Enable Client Themes & App Icons**: unlocks Nitro Client Themes, Custom Themes, and Custom
//!   App Icons locally without spoofing server-enforced upload or character limits.
//!
//! All outgoing and incoming JSON/string rewrites are 100% allocator-safe: we pass borrowed `&[u8]`
//! slices into Discord's own `parse_json_value` / `json_str_to_value` / `from_str_Message` routines
//! so Discord always allocates and frees with its own accounting global allocator.

mod hooks;
#[forbid(unsafe_code)]
mod incoming;
#[forbid(unsafe_code)]
mod outgoing;
#[forbid(unsafe_code)]
mod state;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests;
#[cfg(test)]
#[forbid(unsafe_code)]
mod tests_send;
#[forbid(unsafe_code)]
mod verdict;

pub use hooks::install;
pub use incoming::rewrite_incoming_bytes;
pub use outgoing::{rewrite_edit_text, rewrite_outgoing_bytes};
#[cfg(test)]
pub use state::set_hooked_at_boot_for_tests;
pub use state::{MEDIA_SIZES, apply_config, was_hooked_at_boot};
