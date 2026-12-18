use std::cell::Cell;
use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use phencord_hook::InlineHook;
use phencord_sigscan::FakeNitroSigs;

use super::state::{
    BOOT_HOOKED, CLIENT_THEMES, CURRENT_CHAT_HAS_EMBED_PERM, ChatEmojiCtx, EMOJI_BYPASS,
    EMOJI_CTX_SIZE, EMOJI_TRACKER, IN_CHAT_EMOJI_CTX, INTENTION_CHAT, MASTER_ENABLED,
    MAX_TRACKED_EMOJIS, ORIG_BUILD_USER_CAPS, ORIG_CAN_STREAM_CORE, ORIG_CHANNEL_PERMS,
    ORIG_CUSTOM_THEMES_NITRO, ORIG_EMOJI_CTX_BUILDER, ORIG_EMOJI_DISABLED_REASON,
    ORIG_GOLIVE_PROMO_GUARD, ORIG_HAS_PREMIUM_FEATURE, ORIG_STICKER_PACK_DISABLED,
    MAX_TRACKED_STICKERS, ORIG_STICKER_SEND_REASON, PERM_EMBED_LINKS, REAL_CAN_ANIMATED_EMOJIS,
    REAL_CAN_CUSTOM_STICKERS, REAL_CAN_EXTERNAL_EMOJIS, STICKER_BYPASS, STICKER_CTX_SIZE,
    STICKER_TRACKER, STREAM_BYPASS, STREAM_T1_OFF, StickerVerdict, ThreadFlagGuard,
};
use super::verdict::{
    STICKER_ID_OFFSET, STICKER_PREMIUM_LOCKED, SpoofFlags, USER_CAPS_SIZE, emoji_bypass_on,
    emoji_check_answer, real_emoji_features, real_sticker_feature, spoof_user_caps,
    sticker_bypass_on, sticker_check_answer, use_real_emoji_features, use_real_sticker_feature,
};

/// Installs native inline detours for `FakeNitro`.
///
/// # Safety
/// Must be called synchronously during loader bootstrap before Discord spawns UI/network threads.
pub unsafe fn install(base_live: usize, sigs: &FakeNitroSigs) -> Result<String, String> {
    let mut installed = Vec::new();
    let mut failed = Vec::new();

    macro_rules! hook_plain {
        ($field:expr, $name:literal, $detour:ident, $slot:ident) => {
            if let Some(rva) = $field {
                let addr = base_live.wrapping_add(rva as usize);
                // SAFETY: `addr` is a signature-scanned Discord function entry and `install` runs once at bootstrap.
                match unsafe { InlineHook::attach_into(addr, $detour as *const () as usize, &$slot) } {
                    Ok(h) => {
                        let _ = h.leak();
                        installed.push($name);
                    }
                    Err(e) => {
                        log::warn!("fakenitro: failed to hook {} at {rva:#x}: {e}", $name);
                        failed.push($name);
                    }
                }
            }
        };
    }

    macro_rules! hook_sret {
        ($field:expr, $name:literal, $detour:ident, $slot:ident) => {
            if let Some(rva) = $field {
                let addr = base_live.wrapping_add(rva as usize);
                // SAFETY: `addr` is a signature-scanned sret Discord function entry and `install` runs once at bootstrap.
                match unsafe {
                    InlineHook::attach_sret_into(addr, $detour as *const () as usize, &$slot)
                } {
                    Ok(h) => {
                        let _ = h.leak();
                        installed.push($name);
                    }
                    Err(e) => {
                        log::warn!("fakenitro: failed to sret-hook {} at {rva:#x}: {e}", $name);
                        failed.push($name);
                    }
                }
            }
        };
    }

    STREAM_T1_OFF.store(sigs.stream_t1_off.unwrap_or(0x4f), Ordering::Release);

    hook_plain!(
        sigs.has_premium_feature_rva,
        "premium_feature",
        detour_has_premium_feature,
        ORIG_HAS_PREMIUM_FEATURE
    );
    hook_sret!(
        sigs.build_user_caps_rva,
        "user_caps",
        detour_build_user_caps,
        ORIG_BUILD_USER_CAPS
    );
    hook_plain!(
        sigs.can_stream_core_rva,
        "stream_quality",
        detour_can_stream_core,
        ORIG_CAN_STREAM_CORE
    );
    hook_plain!(
        sigs.custom_themes_nitro_rva,
        "custom_themes",
        detour_custom_themes_nitro,
        ORIG_CUSTOM_THEMES_NITRO
    );
    hook_plain!(
        sigs.emoji_disabled_reason_rva,
        "emoji_picker",
        detour_emoji_disabled_reason,
        ORIG_EMOJI_DISABLED_REASON
    );
    hook_plain!(
        sigs.sticker_pack_disabled_rva,
        "sticker_picker",
        detour_sticker_pack_disabled,
        ORIG_STICKER_PACK_DISABLED
    );
    hook_plain!(
        sigs.golive_promo_guard_rva,
        "golive_promo",
        detour_golive_promo_guard,
        ORIG_GOLIVE_PROMO_GUARD
    );
    hook_plain!(
        sigs.sticker_send_reason_rva,
        "sticker_check",
        detour_sticker_send_reason,
        ORIG_STICKER_SEND_REASON
    );

    // `EMBED_LINKS` channel permission observer (`Disable Embed Permission Check`).
    if sigs.emoji_ctx_builder_rva.is_some() && sigs.channel_perms_rva.is_some() {
        hook_plain!(
            sigs.channel_perms_rva,
            "channel_perms",
            detour_channel_perms,
            ORIG_CHANNEL_PERMS
        );
        if ORIG_CHANNEL_PERMS.load(Ordering::Acquire) != 0 {
            hook_sret!(
                sigs.emoji_ctx_builder_rva,
                "emoji_ctx",
                detour_emoji_ctx_builder,
                ORIG_EMOJI_CTX_BUILDER
            );
        }
    }

    if installed.is_empty() {
        return Err("no FakeNitro hooks could be installed".to_owned());
    }

    // Shared message JSON pipeline hooks are owned lazily by `plugin_bus` so FakeNitro composes
    // cleanly with every other native message plugin without double-hook collisions.
    crate::plugin_bus::ensure_caps(
        crate::plugins::api::HookCaps::OUTGOING_MESSAGE
            .union(crate::plugins::api::HookCaps::EDIT_MESSAGE)
            .union(crate::plugins::api::HookCaps::INCOMING_MESSAGE),
    );

    BOOT_HOOKED.store(true, Ordering::Release);
    let summary = if failed.is_empty() {
        format!(
            "{} nitro hooks + shared message bus active ({})",
            installed.len(),
            installed.join(", ")
        )
    } else {
        format!(
            "{} active, {} failed ({})",
            installed.len(),
            failed.len(),
            failed.join(", ")
        )
    };
    log::info!("fakenitro: {summary}");
    Ok(summary)
}

// ---------------------------------------------------------------------------
// Native Detours
// ---------------------------------------------------------------------------

unsafe extern "C" fn detour_has_premium_feature(store: *const u8, feature_id: u8) -> u8 {
    let tramp = ORIG_HAS_PREMIUM_FEATURE.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `has_premium_feature` ABI.
    let orig: unsafe extern "C" fn(*const u8, u8) -> u8 = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original `store` and `feature_id` arguments to the relocated trampoline.
    let real = unsafe { orig(store, feature_id) };

    let _ = panic::catch_unwind(AssertUnwindSafe(|| match feature_id {
        0 => REAL_CAN_ANIMATED_EMOJIS.store(real != 0, Ordering::Relaxed),
        1 => REAL_CAN_EXTERNAL_EMOJIS.store(real != 0, Ordering::Relaxed),
        2 => REAL_CAN_CUSTOM_STICKERS.store(real != 0, Ordering::Relaxed),
        _ => {}
    }));

    if !MASTER_ENABLED.load(Ordering::Relaxed) {
        return real;
    }

    // Only spoof client-side or FakeNitro-backed features; never spoof server-enforced
    // limits such as max_guilds (19) or 4000-char messages (20).
    match feature_id {
        0 | 1 if EMOJI_BYPASS.load(Ordering::Relaxed) => 1,
        2 | 3 if STICKER_BYPASS.load(Ordering::Relaxed) => 1,
        13 | 14 if STREAM_BYPASS.load(Ordering::Relaxed) => 1,
        8 | 10 | 24 if CLIENT_THEMES.load(Ordering::Relaxed) => 1,
        _ => real,
    }
}

unsafe extern "C" fn detour_build_user_caps(sret: *mut u8, store: *const u8) -> *mut u8 {
    let tramp = ORIG_BUILD_USER_CAPS.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_sret_into` with matching `build_user_caps` ABI.
    let orig: unsafe extern "C" fn(*mut u8, *const u8) -> *mut u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original sret buffer and `store` pointer to the relocated trampoline.
    unsafe { orig(sret, store) };

    if sret.is_null() {
        return sret;
    }

    // SAFETY: Non-null `sret` points to Discord's initialized 0x58-byte `UserCapabilities` buffer,
    // exclusively ours until this detour returns.
    let caps = unsafe { std::slice::from_raw_parts_mut(sret, USER_CAPS_SIZE) };
    let t1 = STREAM_T1_OFF.load(Ordering::Relaxed);
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        spoof_user_caps(caps, SpoofFlags::current(), t1);
    }));

    sret
}

unsafe extern "C" fn detour_can_stream_core(
    user_caps: *const u8,
    has_guild: u8,
    guild_tier: u8,
    preset: u8,
    res: u32,
    fps: u32,
) -> u8 {
    let tramp = ORIG_CAN_STREAM_CORE.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `can_stream_core` ABI.
    let orig: unsafe extern "C" fn(*const u8, u8, u8, u8, u32, u32) -> u8 =
        unsafe { std::mem::transmute(tramp) };

    if MASTER_ENABLED.load(Ordering::Relaxed)
        && STREAM_BYPASS.load(Ordering::Relaxed)
        && !user_caps.is_null()
    {
        #[repr(C, align(16))]
        struct AlignedCaps([u8; 0x58]);

        let mut caps_copy = AlignedCaps([0u8; 0x58]);
        // SAFETY: Non-null `user_caps` points to Discord's 0x58-byte `UserCapabilities`; `caps_copy` is stack-local and non-overlapping.
        unsafe {
            std::ptr::copy_nonoverlapping(user_caps, caps_copy.0.as_mut_ptr(), caps_copy.0.len());
        }
        let t1 = STREAM_T1_OFF.load(Ordering::Relaxed);
        if t1 + 1 < caps_copy.0.len() {
            caps_copy.0[t1] = 1;
            caps_copy.0[t1 + 1] = 1;
        }
        // SAFETY: `caps_copy` is 16-byte aligned and valid for the duration of this synchronous trampoline call.
        return unsafe { orig(caps_copy.0.as_ptr(), 1, 3, preset, res, fps) };
    }

    // SAFETY: Forwarding original arguments unmodified to the relocated trampoline.
    unsafe { orig(user_caps, has_guild, guild_tier, preset, res, fps) }
}

unsafe extern "C" fn detour_custom_themes_nitro(a0: usize, a1: usize) -> u8 {
    let tramp = ORIG_CUSTOM_THEMES_NITRO.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `custom_themes_nitro` ABI.
    let orig: unsafe extern "C" fn(usize, usize) -> u8 = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original arguments unmodified to the relocated trampoline.
    let real = unsafe { orig(a0, a1) };
    if MASTER_ENABLED.load(Ordering::Relaxed) && CLIENT_THEMES.load(Ordering::Relaxed) {
        1
    } else {
        real
    }
}

unsafe extern "C" fn detour_emoji_ctx_builder(
    sret: *mut c_void,
    store: *const u8,
    channel_id: u64,
    intention: u8,
) -> *mut c_void {
    let tramp = ORIG_EMOJI_CTX_BUILDER.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_sret_into` with matching `emoji_ctx_builder` ABI.
    let orig: unsafe extern "C" fn(*mut c_void, *const u8, u64, u8) -> *mut c_void =
        unsafe { std::mem::transmute(tramp) };
    let _guard = if intention == INTENTION_CHAT {
        Some(ThreadFlagGuard::enter(&IN_CHAT_EMOJI_CTX))
    } else {
        None
    };
    // SAFETY: Forwarding original sret buffer and arguments to the relocated trampoline.
    unsafe { orig(sret, store, channel_id, intention) };
    sret
}

unsafe extern "C" fn detour_channel_perms(store: *const u8, channel_id: u64) -> u64 {
    let tramp = ORIG_CHANNEL_PERMS.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `channel_perms` ABI.
    let orig: unsafe extern "C" fn(*const u8, u64) -> u64 = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original `store` and `channel_id` arguments to the relocated trampoline.
    let perms = unsafe { orig(store, channel_id) };
    if IN_CHAT_EMOJI_CTX.with(Cell::get) {
        CURRENT_CHAT_HAS_EMBED_PERM.store((perms & PERM_EMBED_LINKS) != 0, Ordering::Relaxed);
    }
    perms
}

unsafe extern "C" fn detour_emoji_disabled_reason(
    ctx: *const u8,
    emoji_guild_id: u64,
    arg2: usize,
    arg3: usize,
    emoji: *const u8,
) -> u8 {
    let tramp = ORIG_EMOJI_DISABLED_REASON.load(Ordering::Acquire);
    if tramp == 0 {
        return 0xff;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `emoji_disabled_reason` ABI.
    let orig: unsafe extern "C" fn(*const u8, u64, usize, usize, *const u8) -> u8 =
        unsafe { std::mem::transmute(tramp) };

    if ctx.is_null() || emoji.is_null() {
        // SAFETY: Forwarding original arguments unmodified to the relocated trampoline.
        return unsafe { orig(ctx, emoji_guild_id, arg2, arg3, emoji) };
    }

    // The context's feature bytes (`+0x1A` emojis everywhere, `+0x1B` animated emojis) were filled
    // through the spoofing `has_premium_feature` detour. Ask Discord with the real bits instead, so
    // the answer is exactly what this account may send.
    #[repr(C, align(8))]
    struct AlignedCtx([u8; EMOJI_CTX_SIZE]);
    let mut real_ctx = AlignedCtx([0u8; EMOJI_CTX_SIZE]);
    // SAFETY: Non-null `ctx` points to Discord's 8-byte aligned 0x20-byte emoji check context;
    // `real_ctx` is a stack-local, non-overlapping copy.
    unsafe {
        std::ptr::copy_nonoverlapping(ctx, real_ctx.0.as_mut_ptr(), EMOJI_CTX_SIZE);
    }
    use_real_emoji_features(&mut real_ctx.0, real_emoji_features());
    // SAFETY: Original arguments with the stack copy of the context, valid for this synchronous call.
    let real_ret = unsafe { orig(real_ctx.0.as_ptr(), emoji_guild_id, arg2, arg3, emoji) };

    // SAFETY: Non-null `emoji` points to a live Discord emoji struct for the duration of this hook.
    let (emoji_id, available) = unsafe {
        (
            emoji.add(0x08).cast::<u64>().read_unaligned(),
            *emoji.add(0x4a) != 0,
        )
    };
    let (needs_link, answer) = emoji_check_answer(
        real_ctx.0[0x1c],
        available && emoji_id != 0,
        real_ret,
        emoji_bypass_on(),
    );
    let Some(needs_link) = needs_link else {
        return answer;
    };

    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let is_guild_channel = real_ctx.0[0x18] != 0;
        // DMs / group DMs always permit embedding links.
        if !is_guild_channel {
            CURRENT_CHAT_HAS_EMBED_PERM.store(true, Ordering::Relaxed);
        }
        if let Ok(mut tr) = EMOJI_TRACKER.lock() {
            tr.last_ctx = ChatEmojiCtx { is_guild_channel };
            if tr.bypassed.len() >= MAX_TRACKED_EMOJIS && !tr.bypassed.contains(&emoji_id) {
                tr.bypassed.clear();
            }
            if needs_link {
                tr.bypassed.insert(emoji_id);
            } else {
                tr.bypassed.remove(&emoji_id);
            }
        }
    }));
    answer
}

unsafe extern "C" fn detour_sticker_pack_disabled(store: *const u8, a1: u8, a2: u8) -> u8 {
    let tramp = ORIG_STICKER_PACK_DISABLED.load(Ordering::Acquire);
    if tramp == 0 {
        return 0xff;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `sticker_pack_disabled` ABI.
    let orig: unsafe extern "C" fn(*const u8, u8, u8) -> u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original arguments unmodified to the relocated trampoline.
    let orig_ret = unsafe { orig(store, a1, a2) };
    if MASTER_ENABLED.load(Ordering::Relaxed)
        && STICKER_BYPASS.load(Ordering::Relaxed)
        && orig_ret == 2
    {
        0xff
    } else {
        orig_ret
    }
}

unsafe extern "C" fn detour_golive_promo_guard(
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
) -> u8 {
    let tramp = ORIG_GOLIVE_PROMO_GUARD.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    if MASTER_ENABLED.load(Ordering::Relaxed) && STREAM_BYPASS.load(Ordering::Relaxed) {
        return 0;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `golive_promo_guard` ABI.
    let orig: unsafe extern "C" fn(usize, usize, usize, usize) -> u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original arguments unmodified to the relocated trampoline.
    unsafe { orig(a0, a1, a2, a3) }
}

unsafe extern "C" fn detour_sticker_send_reason(ctx: *const u8, sticker: *const u8) -> u8 {
    let tramp = ORIG_STICKER_SEND_REASON.load(Ordering::Acquire);
    if tramp == 0 {
        return STICKER_PREMIUM_LOCKED;
    }
    // SAFETY: `tramp` was published by `InlineHook::attach_into` with matching `sticker_send_reason` ABI.
    let orig: unsafe extern "C" fn(*const u8, *const u8) -> u8 =
        unsafe { std::mem::transmute(tramp) };
    if ctx.is_null() || sticker.is_null() {
        // SAFETY: Forwarding original arguments unmodified to the relocated trampoline.
        return unsafe { orig(ctx, sticker) };
    }

    // `+0x30` ("custom stickers everywhere") was copied from the spoofed `UserCapabilities`.
    #[repr(C, align(8))]
    struct AlignedCtx([u8; STICKER_CTX_SIZE]);
    let mut real_ctx = AlignedCtx([0u8; STICKER_CTX_SIZE]);
    // SAFETY: Non-null `ctx` points to Discord's 8-byte aligned 0x38-byte sticker check context;
    // `real_ctx` is a stack-local, non-overlapping copy.
    unsafe {
        std::ptr::copy_nonoverlapping(ctx, real_ctx.0.as_mut_ptr(), STICKER_CTX_SIZE);
    }
    use_real_sticker_feature(&mut real_ctx.0, real_sticker_feature());
    // SAFETY: Original arguments with the stack copy of the context, valid for this synchronous call.
    let real_ret = unsafe { orig(real_ctx.0.as_ptr(), sticker) };

    // SAFETY: Non-null `sticker` points to a live Discord sticker struct (id at `+0x110`,
    // `format_type` at `+0x11A`, read by Discord's own send validation) for this hook.
    let (sticker_id, format) = unsafe {
        (
            sticker.add(STICKER_ID_OFFSET).cast::<u64>().read_unaligned(),
            *sticker.add(0x11a),
        )
    };
    let (needs_link, answer) = sticker_check_answer(real_ret, format, sticker_bypass_on());
    if sticker_id != 0 {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            let mut tr = STICKER_TRACKER.lock().unwrap_or_else(PoisonError::into_inner);
            if tr.len() >= MAX_TRACKED_STICKERS && !tr.contains_key(&sticker_id) {
                tr.clear();
            }
            tr.insert(sticker_id, StickerVerdict { needs_link, format });
        }));
    }
    answer
}
