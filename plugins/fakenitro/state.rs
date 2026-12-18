use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use phencord_common::config::FakeNitroConfig;

/// Official Vencord `mediaSizes` options for Emoji Size and Sticker Size.
pub const MEDIA_SIZES: &[u32] = &[16, 32, 48, 56, 64, 96, 128, 160, 256, 512, 1024];

pub(super) const PERM_EMBED_LINKS: u64 = 1 << 14;

/// `EmojiIntention::CHAT` in Discord Phoenix (`0` is `REACTION`).
pub(super) const INTENTION_CHAT: u8 = 3;

/// Size of the emoji check context built by `emoji_ctx_builder` (last field at `+0x1C`, 8-byte aligned).
pub(super) const EMOJI_CTX_SIZE: usize = 0x20;

/// Message length limit of an account without Nitro.
pub(super) const DEFAULT_MAX_MESSAGE_LEN: u32 = 2000;

/// Size of the sticker check context (last field at `+0x31`, 8-byte aligned).
pub(super) const STICKER_CTX_SIZE: usize = 0x38;

// ---------------------------------------------------------------------------
// Live Hot-Reloadable Configuration State
// ---------------------------------------------------------------------------

pub(super) static BOOT_HOOKED: AtomicBool = AtomicBool::new(false);
pub(super) static MASTER_ENABLED: AtomicBool = AtomicBool::new(true);
pub(super) static EMOJI_BYPASS: AtomicBool = AtomicBool::new(true);
pub(super) static TRANSFORM_EMOJIS: AtomicBool = AtomicBool::new(true);
pub(super) static STICKER_BYPASS: AtomicBool = AtomicBool::new(true);
pub(super) static TRANSFORM_STICKERS: AtomicBool = AtomicBool::new(true);
pub(super) static TRANSFORM_COMPOUND: AtomicBool = AtomicBool::new(false);
pub(super) static STREAM_BYPASS: AtomicBool = AtomicBool::new(true);
pub(super) static CLIENT_THEMES: AtomicBool = AtomicBool::new(true);
pub(super) static USE_HYPERLINKS: AtomicBool = AtomicBool::new(true);
pub(super) static DISABLE_EMBED_CHECK: AtomicBool = AtomicBool::new(false);
pub(super) static EMOJI_SIZE: AtomicU32 = AtomicU32::new(48);
pub(super) static STICKER_SIZE: AtomicU32 = AtomicU32::new(160);
pub(super) static HYPERLINK_TEXT: LazyLock<Mutex<String>> =
    LazyLock::new(|| Mutex::new("{{NAME}}".to_owned()));

// Real (unspoofed) Nitro capabilities observed from Discord before applying FakeNitro overrides.
pub(super) static REAL_CAN_ANIMATED_EMOJIS: AtomicBool = AtomicBool::new(false);
pub(super) static REAL_CAN_EXTERNAL_EMOJIS: AtomicBool = AtomicBool::new(false);
pub(super) static REAL_CAN_CUSTOM_STICKERS: AtomicBool = AtomicBool::new(false);
// Real message length limit (`UserCapabilities + 0x38`, never spoofed).
pub(super) static REAL_MAX_MESSAGE_LEN: AtomicU32 = AtomicU32::new(DEFAULT_MAX_MESSAGE_LEN);

// Observed `EMBED_LINKS` permission for the current guild chat channel (DMs default to true).
pub(super) static CURRENT_CHAT_HAS_EMBED_PERM: AtomicBool = AtomicBool::new(true);

// Trampoline function pointers for hooked Discord routines.
pub(super) static ORIG_HAS_PREMIUM_FEATURE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_BUILD_USER_CAPS: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_CAN_STREAM_CORE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_CUSTOM_THEMES_NITRO: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_EMOJI_DISABLED_REASON: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_STICKER_PACK_DISABLED: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_EMOJI_CTX_BUILDER: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_CHANNEL_PERMS: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_GOLIVE_PROMO_GUARD: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_STICKER_SEND_REASON: AtomicUsize = AtomicUsize::new(0);
pub(super) static STREAM_T1_OFF: AtomicUsize = AtomicUsize::new(0x4f);

// ---------------------------------------------------------------------------
// Per-Channel & Per-Emoji Usability Tracker
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ChatEmojiCtx {
    pub(super) is_guild_channel: bool,
}

pub(super) struct EmojiTracker {
    pub(super) last_ctx: ChatEmojiCtx,
    /// Emoji ids whose last chat check said the real account may not send them.
    pub(super) bypassed: HashSet<u64>,
}

pub(super) const MAX_TRACKED_EMOJIS: usize = 16_384;

/// Discord's answer for a sticker the real account tried to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StickerVerdict {
    pub(super) needs_link: bool,
    /// `format_type`: 1 PNG, 2 APNG, 3 Lottie, 4 GIF.
    pub(super) format: u8,
}

pub(super) const MAX_TRACKED_STICKERS: usize = 4_096;

/// Last sticker check answer per sticker id (the send validation asks right before the send).
pub(super) static STICKER_TRACKER: LazyLock<Mutex<HashMap<u64, StickerVerdict>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) static EMOJI_TRACKER: LazyLock<Mutex<EmojiTracker>> = LazyLock::new(|| {
    Mutex::new(EmojiTracker {
        last_ctx: ChatEmojiCtx::default(),
        bypassed: HashSet::new(),
    })
});

// Thread-local guard so channel permission checks only observe chat emoji context builds.
thread_local! {
    pub(super) static IN_CHAT_EMOJI_CTX: Cell<bool> = const { Cell::new(false) };
}

pub(super) struct ThreadFlagGuard {
    cell: &'static std::thread::LocalKey<Cell<bool>>,
    prev: bool,
}

impl ThreadFlagGuard {
    pub(super) fn enter(cell: &'static std::thread::LocalKey<Cell<bool>>) -> Self {
        let prev = cell.with(|c| {
            let old = c.get();
            c.set(true);
            old
        });
        Self { cell, prev }
    }
}

impl Drop for ThreadFlagGuard {
    fn drop(&mut self) {
        self.cell.with(|c| c.set(self.prev));
    }
}

/// Returns `true` if `FakeNitro`'s native inline hooks were attached during Discord startup.
pub fn was_hooked_at_boot() -> bool {
    BOOT_HOOKED.load(Ordering::Acquire)
}

#[cfg(test)]
pub fn set_hooked_at_boot_for_tests(hooked: bool) {
    BOOT_HOOKED.store(hooked, Ordering::Release);
}

/// Applies updated `FakeNitroConfig` settings live (hot-reloadable without restart).
pub fn apply_config(cfg: &FakeNitroConfig) {
    MASTER_ENABLED.store(cfg.enabled, Ordering::Release);
    EMOJI_BYPASS.store(cfg.enable_emoji_bypass, Ordering::Release);
    TRANSFORM_EMOJIS.store(cfg.transform_emojis, Ordering::Release);
    STICKER_BYPASS.store(cfg.enable_sticker_bypass, Ordering::Release);
    TRANSFORM_STICKERS.store(cfg.transform_stickers, Ordering::Release);
    TRANSFORM_COMPOUND.store(cfg.transform_compound_sentence, Ordering::Release);
    STREAM_BYPASS.store(cfg.enable_stream_quality_bypass, Ordering::Release);
    CLIENT_THEMES.store(cfg.enable_client_themes, Ordering::Release);
    USE_HYPERLINKS.store(cfg.use_hyperlinks, Ordering::Release);
    DISABLE_EMBED_CHECK.store(cfg.disable_embed_permission_check, Ordering::Release);
    EMOJI_SIZE.store(cfg.emoji_size.clamp(16, 1024), Ordering::Release);
    STICKER_SIZE.store(cfg.sticker_size.clamp(16, 1024), Ordering::Release);
    let text = if cfg.hyperlink_text.trim().is_empty() {
        "{{NAME}}".to_owned()
    } else {
        cfg.hyperlink_text.clone()
    };
    *HYPERLINK_TEXT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = text;
}
