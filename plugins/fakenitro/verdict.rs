//! Safe decisions behind the native detours: what Discord is told, and which emojis need a link.
//!
//! The feature bytes Discord builds (`UserCapabilities`, the emoji check context) are filled
//! through the spoofing `has_premium_feature` detour, so the account's real Nitro bits come only
//! from that detour's trampoline results (`REAL_CAN_*`).

use std::sync::atomic::Ordering;

use super::state::{
    CLIENT_THEMES, EMOJI_BYPASS, EMOJI_CTX_SIZE, INTENTION_CHAT, MASTER_ENABLED,
    REAL_CAN_ANIMATED_EMOJIS, REAL_CAN_CUSTOM_STICKERS, REAL_CAN_EXTERNAL_EMOJIS,
    REAL_MAX_MESSAGE_LEN, STICKER_BYPASS, STICKER_CTX_SIZE, STREAM_BYPASS,
};

/// `emoji_disabled_reason` answers.
pub(super) const REASON_DISALLOW_EXTERNAL: u8 = 0;
pub(super) const REASON_PREMIUM_LOCKED: u8 = 2;
pub(super) const REASON_NONE: u8 = 0xff;

/// Size of Discord's `UserCapabilities`.
pub(super) const USER_CAPS_SIZE: usize = 0x58;

/// The account's real feature bits, from the `has_premium_feature` trampoline results.
pub(super) fn real_emoji_features() -> (bool, bool) {
    (
        REAL_CAN_EXTERNAL_EMOJIS.load(Ordering::Relaxed),
        REAL_CAN_ANIMATED_EMOJIS.load(Ordering::Relaxed),
    )
}

/// Puts real feature bits (`+0x1A` emojis everywhere, `+0x1B` animated emojis) into a copy of an
/// emoji check context.
pub(super) fn use_real_emoji_features(
    ctx: &mut [u8; EMOJI_CTX_SIZE],
    (external, animated): (bool, bool),
) {
    ctx[0x1a] = u8::from(external);
    ctx[0x1b] = u8::from(animated);
}

/// `FakeNitro` master switch plus "Enable Emoji Bypass".
pub(super) fn emoji_bypass_on() -> bool {
    MASTER_ENABLED.load(Ordering::Relaxed) && EMOJI_BYPASS.load(Ordering::Relaxed)
}

/// What an emoji check answers, given Discord's answer for the real account.
///
/// Returns `(Some(needs_link), answer)` for an available chat emoji, which the outgoing rewrite
/// tracks, and `(None, real_reason)` for reactions, statuses and every other use that cannot carry
/// a link instead of the emoji.
pub(super) fn emoji_check_answer(
    intention: u8,
    trackable: bool,
    real_reason: u8,
    bypass: bool,
) -> (Option<bool>, u8) {
    if intention != INTENTION_CHAT || !trackable {
        return (None, real_reason);
    }
    let needs_link = matches!(
        real_reason,
        REASON_DISALLOW_EXTERNAL | REASON_PREMIUM_LOCKED
    );
    let answer = if bypass && needs_link {
        REASON_NONE
    } else {
        real_reason
    };
    (Some(needs_link), answer)
}

/// Which spoofs are switched on.
#[derive(Clone, Copy, Debug)]
pub(super) struct SpoofFlags {
    pub(super) master: bool,
    pub(super) client_themes: bool,
    pub(super) emoji: bool,
    pub(super) sticker: bool,
    pub(super) stream: bool,
}

impl SpoofFlags {
    pub(super) fn current() -> Self {
        Self {
            master: MASTER_ENABLED.load(Ordering::Relaxed),
            client_themes: CLIENT_THEMES.load(Ordering::Relaxed),
            emoji: EMOJI_BYPASS.load(Ordering::Relaxed),
            sticker: STICKER_BYPASS.load(Ordering::Relaxed),
            stream: STREAM_BYPASS.load(Ordering::Relaxed),
        }
    }
}

/// Spoofs a freshly built `UserCapabilities` and records the real message length limit (`+0x38`,
/// never spoofed). Super Reactions (`+0x4E`) stay real: the server refuses them without Nitro.
pub(super) fn spoof_user_caps(caps: &mut [u8], flags: SpoofFlags, stream_t1_off: usize) {
    if caps.len() < USER_CAPS_SIZE {
        return;
    }
    let max_len = u32::from_le_bytes([caps[0x38], caps[0x39], caps[0x3a], caps[0x3b]]);
    if max_len != 0 {
        REAL_MAX_MESSAGE_LEN.store(max_len, Ordering::Relaxed);
    }
    if !flags.master {
        return;
    }
    if flags.client_themes {
        caps[0x40] = 1; // has_any_nitro (App Icons + Client Themes)
        caps[0x4a] = 1; // feature_24 (Custom Themes)
        caps[0x4b] = 1; // feature_8
        caps[0x4c] = 1; // feature_10 (Client Themes)
    }
    if flags.emoji {
        caps[0x42] = 1; // feature_0 (Animated Emojis)
        caps[0x43] = 1; // feature_1 (External Emojis)
    }
    if flags.sticker {
        caps[0x44] = 1; // feature_2 (Custom Stickers Everywhere)
        caps[0x45] = 1; // feature_3 (Sticker Packs)
    }
    if flags.stream && stream_t1_off + 1 < caps.len() {
        caps[stream_t1_off] = 1; // stream_t1 (1080p / 60fps)
        caps[stream_t1_off + 1] = 1; // stream_t2 (1440p / Source)
    }
}

/// Offset of the sticker id in Discord's sticker struct.
pub(super) const STICKER_ID_OFFSET: usize = 0x110;

/// Sticker check answers: `0` sendable, `1` needs Nitro (another server's sticker).
pub(super) const STICKER_SENDABLE: u8 = 0;
pub(super) const STICKER_PREMIUM_LOCKED: u8 = 1;

/// Sticker `format_type` values (1 PNG, 2 APNG, 3 Lottie, 4 GIF).
pub(super) const STICKER_FORMAT_LOTTIE: u8 = 3;
pub(super) const STICKER_FORMAT_GIF: u8 = 4;

/// The account's real "custom stickers everywhere" bit, from the `has_premium_feature` trampoline.
pub(super) fn real_sticker_feature() -> bool {
    REAL_CAN_CUSTOM_STICKERS.load(Ordering::Relaxed)
}

/// Puts the real "custom stickers everywhere" bit (`+0x30`) into a copy of a sticker check context.
pub(super) fn use_real_sticker_feature(ctx: &mut [u8; STICKER_CTX_SIZE], real: bool) {
    ctx[0x30] = u8::from(real);
}

/// `FakeNitro` master switch plus "Enable Sticker Bypass".
pub(super) fn sticker_bypass_on() -> bool {
    MASTER_ENABLED.load(Ordering::Relaxed) && STICKER_BYPASS.load(Ordering::Relaxed)
}

/// What a sticker check answers, given Discord's answer for the real account.
///
/// Returns `(needs_link, answer)`. Only stickers that merely need Nitro become links; Lottie
/// stickers have no image link, so they stay locked like everything else Discord refuses.
pub(super) fn sticker_check_answer(real_reason: u8, format: u8, bypass: bool) -> (bool, u8) {
    let needs_link = real_reason == STICKER_PREMIUM_LOCKED && format != STICKER_FORMAT_LOTTIE;
    let answer = if bypass && needs_link {
        STICKER_SENDABLE
    } else {
        real_reason
    };
    (needs_link, answer)
}

/// Image link of a sticker: GIF stickers are served as `.gif`, PNG and APNG as `.png`.
pub(super) fn sticker_link_url(id: &str, format: u8, size: u32) -> String {
    let ext = if format == STICKER_FORMAT_GIF {
        "gif"
    } else {
        "png"
    };
    format!("https://media.discordapp.net/stickers/{id}.{ext}?size={size}&lossless=true")
}
