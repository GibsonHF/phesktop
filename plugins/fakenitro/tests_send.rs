//! What reaches Discord's checks and the server: real verdicts, spoofed capabilities, sticker links.

use std::sync::atomic::Ordering;

use super::outgoing::{
    rewrite_emojis_in_text, rewrite_emojis_within_limit, rewrite_message_json_with_ctx,
};
use super::state::{
    EMOJI_CTX_SIZE, REAL_CAN_ANIMATED_EMOJIS, REAL_CAN_CUSTOM_STICKERS, REAL_CAN_EXTERNAL_EMOJIS,
    REAL_MAX_MESSAGE_LEN, STICKER_CTX_SIZE, StickerVerdict,
};
use super::tests::base_ctx;
use super::verdict::{
    SpoofFlags, USER_CAPS_SIZE, emoji_check_answer, spoof_user_caps, sticker_check_answer,
    sticker_link_url, use_real_emoji_features, use_real_sticker_feature,
};

// Discord's `EmojiIntention` values and `emoji_disabled_reason` answers.
const REACTION: u8 = 0;
const STATUS: u8 = 1;
const CHAT: u8 = 3;
const DISALLOW_EXTERNAL: u8 = 0;
const PREMIUM_LOCKED: u8 = 2;
const OTHER_REASON: u8 = 4;
const NONE: u8 = 0xff;

#[test]
fn chat_emojis_that_need_nitro_are_unlocked_and_tracked_as_links() {
    assert_eq!(
        emoji_check_answer(CHAT, true, PREMIUM_LOCKED, true),
        (Some(true), NONE)
    );
    assert_eq!(
        emoji_check_answer(CHAT, true, DISALLOW_EXTERNAL, true),
        (Some(true), NONE)
    );
    // Usable for real: sent as the emoji itself.
    assert_eq!(
        emoji_check_answer(CHAT, true, NONE, true),
        (Some(false), NONE)
    );
    // Refused for another reason: stays refused and is never turned into a link.
    assert_eq!(
        emoji_check_answer(CHAT, true, OTHER_REASON, true),
        (Some(false), OTHER_REASON)
    );
    // Bypass off: Discord's real answer, but the message rewrite still knows it is locked.
    assert_eq!(
        emoji_check_answer(CHAT, true, PREMIUM_LOCKED, false),
        (Some(true), PREMIUM_LOCKED)
    );
}

#[test]
fn reactions_statuses_and_unavailable_emojis_keep_discords_answer() {
    assert_eq!(
        emoji_check_answer(REACTION, true, PREMIUM_LOCKED, true),
        (None, PREMIUM_LOCKED)
    );
    assert_eq!(
        emoji_check_answer(REACTION, true, DISALLOW_EXTERNAL, true),
        (None, DISALLOW_EXTERNAL)
    );
    assert_eq!(
        emoji_check_answer(STATUS, true, PREMIUM_LOCKED, true),
        (None, PREMIUM_LOCKED)
    );
    assert_eq!(
        emoji_check_answer(CHAT, false, PREMIUM_LOCKED, true),
        (None, PREMIUM_LOCKED)
    );
}

#[test]
fn check_contexts_get_the_real_feature_bits_only() {
    let mut ctx = [1u8; EMOJI_CTX_SIZE];
    use_real_emoji_features(&mut ctx, (false, false));
    assert_eq!((ctx[0x1a], ctx[0x1b]), (0, 0));
    assert!(
        ctx.iter()
            .enumerate()
            .all(|(i, &b)| b == 1 || i == 0x1a || i == 0x1b)
    );
    use_real_emoji_features(&mut ctx, (true, false));
    assert_eq!((ctx[0x1a], ctx[0x1b]), (1, 0));

    let mut ctx = [1u8; STICKER_CTX_SIZE];
    use_real_sticker_feature(&mut ctx, false);
    assert_eq!(ctx[0x30], 0);
    assert!(ctx.iter().enumerate().all(|(i, &b)| b == 1 || i == 0x30));
}

const ALL_ON: SpoofFlags = SpoofFlags {
    master: true,
    client_themes: true,
    emoji: true,
    sticker: true,
    stream: true,
};

/// The only test that touches the `REAL_*` globals, so parallel tests cannot race on them.
#[test]
fn spoofed_capabilities_never_become_the_real_account() {
    REAL_CAN_ANIMATED_EMOJIS.store(false, Ordering::Relaxed);
    REAL_CAN_EXTERNAL_EMOJIS.store(false, Ordering::Relaxed);
    REAL_CAN_CUSTOM_STICKERS.store(false, Ordering::Relaxed);

    // Discord fills `+0x42..` through the spoofed `has_premium_feature`, so they read as Nitro.
    let mut caps = [0u8; USER_CAPS_SIZE];
    caps[0x38..0x3c].copy_from_slice(&4000u32.to_le_bytes());
    caps[0x42..0x46].fill(1);
    spoof_user_caps(&mut caps, ALL_ON, 0x4f);
    assert!(!REAL_CAN_ANIMATED_EMOJIS.load(Ordering::Relaxed));
    assert!(!REAL_CAN_EXTERNAL_EMOJIS.load(Ordering::Relaxed));
    assert!(!REAL_CAN_CUSTOM_STICKERS.load(Ordering::Relaxed));
    assert_eq!(REAL_MAX_MESSAGE_LEN.load(Ordering::Relaxed), 4000);

    let mut caps = [0u8; USER_CAPS_SIZE];
    caps[0x38..0x3c].copy_from_slice(&2000u32.to_le_bytes());
    spoof_user_caps(&mut caps, ALL_ON, 0x4f);
    assert_eq!(REAL_MAX_MESSAGE_LEN.load(Ordering::Relaxed), 2000);
    for off in [0x40, 0x42, 0x43, 0x44, 0x45, 0x4a, 0x4b, 0x4c, 0x4f, 0x50] {
        assert_eq!(caps[off], 1, "+{off:#x} not spoofed");
    }
    // Super Reactions: the server refuses them without Nitro.
    assert_eq!(caps[0x4e], 0);
    // The length limit is never raised.
    assert_eq!(&caps[0x38..0x3c], &2000u32.to_le_bytes());
}

#[test]
fn each_switch_spoofs_only_its_own_capabilities() {
    let spoofed = |flags: SpoofFlags| {
        let mut caps = [0u8; USER_CAPS_SIZE];
        spoof_user_caps(&mut caps, flags, 0x4f);
        (0..USER_CAPS_SIZE)
            .filter(|&i| caps[i] != 0)
            .collect::<Vec<_>>()
    };
    let none = SpoofFlags {
        master: true,
        client_themes: false,
        emoji: false,
        sticker: false,
        stream: false,
    };
    assert!(spoofed(none).is_empty());
    assert!(
        spoofed(SpoofFlags {
            master: false,
            ..ALL_ON
        })
        .is_empty()
    );
    assert_eq!(
        spoofed(SpoofFlags {
            emoji: true,
            ..none
        }),
        [0x42, 0x43]
    );
    assert_eq!(
        spoofed(SpoofFlags {
            sticker: true,
            ..none
        }),
        [0x44, 0x45]
    );
    assert_eq!(
        spoofed(SpoofFlags {
            stream: true,
            ..none
        }),
        [0x4f, 0x50]
    );

    let mut caps_new = [0u8; USER_CAPS_SIZE];
    spoof_user_caps(&mut caps_new, ALL_ON, 0x50);
    assert_eq!((caps_new[0x4f], caps_new[0x50], caps_new[0x51]), (0, 1, 1));
    assert_eq!(
        spoofed(SpoofFlags {
            client_themes: true,
            ..none
        }),
        [0x40, 0x4a, 0x4b, 0x4c]
    );
}

// Discord's sticker check answers and `format_type` values.
const SENDABLE: u8 = 0;
const NEEDS_NITRO: u8 = 1;
const NO_PERMISSION: u8 = 2;
const UNAVAILABLE: u8 = 3;
const PNG: u8 = 1;
const APNG: u8 = 2;
const LOTTIE: u8 = 3;
const GIF: u8 = 4;

#[test]
fn only_stickers_that_merely_need_nitro_become_links() {
    for format in [PNG, APNG, GIF] {
        assert_eq!(
            sticker_check_answer(NEEDS_NITRO, format, true),
            (true, SENDABLE)
        );
    }
    // Lottie stickers have no image link.
    assert_eq!(
        sticker_check_answer(NEEDS_NITRO, LOTTIE, true),
        (false, NEEDS_NITRO)
    );
    assert_eq!(sticker_check_answer(SENDABLE, PNG, true), (false, SENDABLE));
    assert_eq!(
        sticker_check_answer(NO_PERMISSION, PNG, true),
        (false, NO_PERMISSION)
    );
    assert_eq!(
        sticker_check_answer(UNAVAILABLE, GIF, true),
        (false, UNAVAILABLE)
    );
    assert_eq!(
        sticker_check_answer(NEEDS_NITRO, PNG, false),
        (true, NEEDS_NITRO)
    );
}

#[test]
fn sticker_links_keep_gif_animation() {
    let url = |format| sticker_link_url("749054660769218631", format, 160);
    assert_eq!(
        url(GIF),
        "https://media.discordapp.net/stickers/749054660769218631.gif?size=160&lossless=true"
    );
    assert!(url(PNG).contains("/749054660769218631.png?"));
    assert!(url(APNG).contains("/749054660769218631.png?"));
}

const OWN: u64 = 111_111_111_111_111_111;
const FOREIGN_GIF: u64 = 222_222_222_222_222_222;
const FOREIGN_PNG: u64 = 333_333_333_333_333_333;

fn hooked_ctx() -> super::outgoing::RewriteContext {
    let mut ctx = base_ctx();
    ctx.use_hyperlinks = false;
    ctx.sticker_check_hooked = true;
    let verdict = |needs_link, format| StickerVerdict { needs_link, format };
    ctx.sticker_verdicts.insert(OWN, verdict(false, PNG));
    ctx.sticker_verdicts.insert(FOREIGN_GIF, verdict(true, GIF));
    ctx.sticker_verdicts.insert(FOREIGN_PNG, verdict(true, PNG));
    ctx
}

fn rewrite(payload: &str, ctx: &super::outgoing::RewriteContext) -> Option<serde_json::Value> {
    let out = rewrite_message_json_with_ctx(payload.as_bytes(), ctx)?;
    Some(serde_json::from_slice(&out).unwrap())
}

#[test]
fn stickers_follow_discords_verdict_for_the_real_account() {
    let ctx = hooked_ctx();
    let v = rewrite(
        &format!(r#"{{"content":"","sticker_ids":["{OWN}","{FOREIGN_GIF}"]}}"#),
        &ctx,
    )
    .unwrap();
    assert_eq!(v["sticker_ids"], serde_json::json!([OWN.to_string()]));
    assert_eq!(
        v["content"],
        format!("https://media.discordapp.net/stickers/{FOREIGN_GIF}.gif?size=160&lossless=true")
    );

    // Own sticker, or one Discord was never asked about: sent as it is.
    assert!(
        rewrite(
            &format!(r#"{{"content":"","sticker_ids":["{OWN}"]}}"#),
            &ctx
        )
        .is_none()
    );
    assert!(
        rewrite(
            r#"{"content":"","sticker_ids":["444444444444444444"]}"#,
            &ctx
        )
        .is_none()
    );

    // Without the hook a Nitro account keeps its stickers.
    let mut ctx = base_ctx();
    ctx.real_can_stickers = true;
    assert!(
        rewrite(
            &format!(r#"{{"content":"","sticker_ids":["{FOREIGN_PNG}"]}}"#),
            &ctx
        )
        .is_none()
    );
}

#[test]
fn a_sticker_link_that_does_not_fit_drops_the_sticker() {
    let mut ctx = hooked_ctx();
    ctx.use_hyperlinks = true;
    let link = sticker_link_url(&FOREIGN_PNG.to_string(), PNG, 160);
    let text = "x".repeat(1990);
    let payload = format!(r#"{{"content":"{text}","sticker_ids":["{FOREIGN_PNG}","{OWN}"]}}"#);

    let v = rewrite(&payload, &ctx).unwrap();
    assert_eq!(v["content"], text);
    assert_eq!(v["sticker_ids"], serde_json::json!([OWN.to_string()]));

    // A masked link falls back to the plain one when only that fits.
    ctx.max_len = u32::try_from(1990 + 1 + link.len()).unwrap();
    let v = rewrite(&payload, &ctx).unwrap();
    assert_eq!(v["content"], format!("{text} {link}"));
}

#[test]
fn emoji_links_never_exceed_the_real_length_limit() {
    let mut ctx = base_ctx();
    let input = "<a:party:123456789012345678>";
    let masked = rewrite_emojis_in_text(input, &ctx).unwrap();
    ctx.use_hyperlinks = false;
    let plain = rewrite_emojis_in_text(input, &ctx).unwrap();
    ctx.use_hyperlinks = true;
    assert!(plain.len() < masked.len());

    ctx.max_len = u32::try_from(masked.len()).unwrap();
    assert_eq!(
        rewrite_emojis_within_limit(input, &ctx).as_deref(),
        Some(masked.as_str())
    );
    ctx.max_len -= 1;
    assert_eq!(
        rewrite_emojis_within_limit(input, &ctx).as_deref(),
        Some(plain.as_str())
    );
    ctx.max_len = u32::try_from(plain.len() - 1).unwrap();
    assert_eq!(rewrite_emojis_within_limit(input, &ctx), None);
    // The send path keeps such a message as Discord wrote it.
    let payload = format!(r#"{{"content":"{input}"}}"#);
    assert!(rewrite_message_json_with_ctx(payload.as_bytes(), &ctx).is_none());
}
