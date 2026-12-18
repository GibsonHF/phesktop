//! Live Discord `ManaTheme` palette snapshot for native GPUI widgets & modals.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use phencord_themes::ThemeEngine;

use super::{MAX_SEM_BYTES, SEM_BYTES};

pub type Hsla = [f32; 4];

/// Resolved GPUI HSLA colors matching Discord's currently active theme
/// (Onyx, Dark, Ash, Light, Nitro Client Themes, or custom `.theme.css`).
#[derive(Clone, Copy, Debug)]
pub struct LivePalette {
    pub text_primary: Hsla,
    pub text_strong: Hsla,
    pub text_muted: Hsla,
    pub text_link: Hsla,
    pub text_error: Hsla,
    pub card_bg: Hsla,
    pub card_bg_subtle: Hsla,
    pub input_bg: Hsla,
    pub modal_bg: Hsla,
    pub modal_footer_bg: Hsla,
    pub scrim_bg: Hsla,
    pub card_border: Hsla,
    pub modal_border: Hsla,
    pub divider: Hsla,
    pub warn_bg: Hsla,
    pub warn_border: Hsla,
}

impl Default for LivePalette {
    fn default() -> Self {
        // Neutral dark Onyx fallback used only before the first `active_theme` observation.
        Self {
            text_primary: [0.0, 0.0, 0.94, 1.0],
            text_strong: [0.0, 0.0, 0.98, 1.0],
            text_muted: [0.0, 0.0, 0.65, 1.0],
            text_link: [0.585, 0.88, 0.64, 1.0],
            text_error: [0.0, 0.82, 0.66, 1.0],
            card_bg: [0.0, 0.0, 0.07, 1.0],
            card_bg_subtle: [0.0, 0.0, 0.04, 1.0],
            input_bg: [0.0, 0.0, 0.03, 1.0],
            modal_bg: [0.0, 0.0, 0.08, 1.0],
            modal_footer_bg: [0.0, 0.0, 0.05, 1.0],
            scrim_bg: [0.0, 0.0, 0.0, 0.72],
            card_border: [0.0, 0.0, 1.0, 0.10],
            modal_border: [0.0, 0.0, 1.0, 0.14],
            divider: [0.0, 0.0, 1.0, 0.09],
            warn_bg: [0.105, 0.85, 0.50, 0.08],
            warn_border: [0.105, 0.82, 0.48, 0.52],
        }
    }
}

const PAL_SLOTS: usize = 16;
const PAL_TEXT_PRIMARY: usize = 0;
const PAL_TEXT_STRONG: usize = 1;
const PAL_TEXT_MUTED: usize = 2;
const PAL_TEXT_LINK: usize = 3;
const PAL_TEXT_ERROR: usize = 4;
const PAL_CARD_BG: usize = 5;
const PAL_CARD_SUBTLE: usize = 6;
const PAL_INPUT_BG: usize = 7;
const PAL_MODAL_BG: usize = 8;
const PAL_MODAL_FOOTER_BG: usize = 9;
const PAL_SCRIM_BG: usize = 10;
const PAL_CARD_BORDER: usize = 11;
const PAL_MODAL_BORDER: usize = 12;
const PAL_DIVIDER: usize = 13;
const PAL_WARN_BG: usize = 14;
const PAL_WARN_BORDER: usize = 15;

const PAL_CANDIDATES: [&[&str]; PAL_SLOTS] = [
    &["text-default", "text-strong"],
    &["text-strong", "text-default"],
    &["text-muted", "text-subtle"],
    &["text-link"],
    &["text-feedback-critical"],
    &[
        "card-background-default",
        "background-surface-high",
        "background-base-lower",
        "background-secondary",
    ],
    &[
        "background-mod-subtle",
        "background-base-lowest",
        "background-tertiary",
    ],
    &[
        "input-background",
        "background-base-lowest",
        "background-base-lower",
        "background-tertiary",
    ],
    &[
        "modal-background",
        "background-surface-high",
        "background-base-low",
        "background-primary",
    ],
    &[
        "modal-footer-background",
        "background-surface-higher",
        "background-base-lower",
        "background-secondary",
    ],
    &["background-scrim", "backdrop-lightbox"],
    &["border-subtle", "border-muted", "border-normal"],
    &["border-normal", "border-strong", "border-subtle"],
    &["border-subtle", "border-muted", "border-normal"],
    &["background-feedback-mod-warning", "background-feedback-warning"],
    &["inlinenotice-border-warning", "border-feedback-warning"],
];

static PALETTE_OFFSETS: OnceLock<[Option<usize>; PAL_SLOTS]> = OnceLock::new();
static PALETTE_RGBA: [AtomicU32; PAL_SLOTS] = [const { AtomicU32::new(0) }; PAL_SLOTS];
static LAST_PALETTE_SEM: AtomicUsize = AtomicUsize::new(0);
static LAST_PALETTE_GEN: AtomicU64 = AtomicU64::new(u64::MAX);

/// Tokens Discord draws plain text in. A name without a role colour is drawn in one of them:
/// white `text-strong` in chat, a grey one in the member list.
const PLAIN_TEXT_TOKENS: [&str; 11] = [
    "text-default",
    "text-strong",
    "text-muted",
    "text-subtle",
    "text-primary",
    "text-secondary",
    "interactive-text-default",
    "interactive-text-hover",
    "interactive-text-active",
    "interactive-muted",
    "channels-default",
];
static PLAIN_TEXT_OFFSETS: OnceLock<[Option<usize>; PLAIN_TEXT_TOKENS.len()]> = OnceLock::new();
static PLAIN_TEXT_RGBA: [AtomicU32; PLAIN_TEXT_TOKENS.len()] =
    [const { AtomicU32::new(0) }; PLAIN_TEXT_TOKENS.len()];

pub(super) fn init_palette_offsets(sem_bytes: usize) {
    let eng = ThemeEngine::global();
    let mut offsets = [None; PAL_SLOTS];
    let mut resolved = 0usize;
    for (slot, names) in PAL_CANDIDATES.iter().enumerate() {
        for &name in *names {
            if let Some(off) = eng.token_offset(name) {
                if off + 4 <= sem_bytes {
                    offsets[slot] = Some(off);
                    resolved += 1;
                    break;
                }
            }
        }
    }
    let _ = PALETTE_OFFSETS.set(offsets);
    log::info!("mana_theme: resolved {resolved}/{PAL_SLOTS} live UI palette token offsets");
    let mut plain = [None; PLAIN_TEXT_TOKENS.len()];
    for (slot, name) in plain.iter_mut().zip(PLAIN_TEXT_TOKENS) {
        *slot = eng.token_offset(name).filter(|off| off + 4 <= sem_bytes);
    }
    let _ = PLAIN_TEXT_OFFSETS.set(plain);
}

#[inline]
pub(super) unsafe fn maybe_capture_live_palette(sem_ptr: *const u8, want_gen: u64) {
    let addr = sem_ptr as usize;
    if addr < 0x10000 {
        return;
    }
    if LAST_PALETTE_SEM.load(Ordering::Relaxed) == addr
        && LAST_PALETTE_GEN.load(Ordering::Relaxed) == want_gen
    {
        return;
    }
    let Some(offsets) = PALETTE_OFFSETS.get() else {
        return;
    };
    let sem_bytes = SEM_BYTES.load(Ordering::Acquire).min(MAX_SEM_BYTES);
    for (slot, &opt_off) in offsets.iter().enumerate() {
        if let Some(off) = opt_off {
            if off + 4 <= sem_bytes {
                let val = unsafe { sem_ptr.add(off).cast::<u32>().read_unaligned() };
                PALETTE_RGBA[slot].store(val, Ordering::Relaxed);
            }
        }
    }
    for (value, &off) in PLAIN_TEXT_RGBA
        .iter()
        .zip(PLAIN_TEXT_OFFSETS.get().into_iter().flatten())
    {
        if let Some(off) = off.filter(|off| off + 4 <= sem_bytes) {
            // SAFETY: `off + 4` lies inside the live semantic table `sem_ptr` points at, as for
            // the palette slots above.
            let val = unsafe { sem_ptr.add(off).cast::<u32>().read_unaligned() };
            value.store(val, Ordering::Relaxed);
        }
    }
    LAST_PALETTE_SEM.store(addr, Ordering::Relaxed);
    LAST_PALETTE_GEN.store(want_gen, Ordering::Release);
    log::debug!(
        "mana_theme: captured live UI palette (modal={:#010x}, card={:#010x}, text={:#010x}, border={:#010x})",
        PALETTE_RGBA[PAL_MODAL_BG].load(Ordering::Relaxed),
        PALETTE_RGBA[PAL_CARD_BG].load(Ordering::Relaxed),
        PALETTE_RGBA[PAL_TEXT_PRIMARY].load(Ordering::Relaxed),
        PALETTE_RGBA[PAL_MODAL_BORDER].load(Ordering::Relaxed),
    );
}

/// Converts Discord Phoenix's packed `0xRRGGBBAA` color into GPUI `Hsla` (`[h, s, l, a]` in `0.0..=1.0`).
pub fn rgba_u32_to_hsla(rgba: u32) -> Hsla {
    let r = ((rgba >> 24) & 0xff) as f32 / 255.0;
    let g = ((rgba >> 16) & 0xff) as f32 / 255.0;
    let b = ((rgba >> 8) & 0xff) as f32 / 255.0;
    let a = (rgba & 0xff) as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;

    if d <= 1e-6 {
        return [0.0, 0.0, l, a];
    }

    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let h_raw = if (max - r).abs() <= 1e-6 {
        ((g - b) / d) + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() <= 1e-6 {
        ((b - r) / d) + 2.0
    } else {
        ((r - g) / d) + 4.0
    };
    let h = (h_raw / 6.0).rem_euclid(1.0);
    [h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0), a]
}

/// Converts GPUI `Hsla` (`[h, s, l, a]` in `0.0..=1.0`) to packed `0xRRGGBBAA`.
/// Returns `None` if any component is non-finite.
pub fn hsla_to_rgba_u32(hsla: Hsla) -> Option<u32> {
    if !hsla.iter().all(|v| v.is_finite()) {
        return None;
    }
    let h = hsla[0].rem_euclid(1.0);
    let s = hsla[1].clamp(0.0, 1.0);
    let l = hsla[2].clamp(0.0, 1.0);
    let a = hsla[3].clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h6 = h * 6.0;
    let x = c * (1.0 - (h6 % 2.0 - 1.0).abs());
    let (r1, g1, b1) = match (h6 as u32) % 6 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c * 0.5;
    let to_u8 = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    let r = to_u8(r1);
    let g = to_u8(g1);
    let b = to_u8(b1);
    let alpha = (a * 255.0).round() as u32;
    Some((r << 24) | (g << 16) | (b << 8) | alpha)
}

/// Converts a visible GPUI `Hsla` (`alpha > 0.0`) to `0x00RRGGBB`.
pub fn hsla_to_rgb_u32(hsla: Hsla) -> Option<u32> {
    if !hsla[3].is_finite() || hsla[3] <= 0.0 {
        return None;
    }
    Some(hsla_to_rgba_u32(hsla)? >> 8)
}

/// The theme's plain text colours (`PLAIN_TEXT_TOKENS`) as Discord last read them; empty until it
/// first did.
pub fn plain_text_colors() -> Vec<Hsla> {
    PLAIN_TEXT_RGBA
        .iter()
        .map(|c| c.load(Ordering::Relaxed))
        .filter(|&raw| raw & 0xff != 0)
        .map(rgba_u32_to_hsla)
        .collect()
}

fn slot_hsla(slot: usize, fallback: Hsla) -> Hsla {
    let raw = PALETTE_RGBA[slot].load(Ordering::Relaxed);
    if raw == 0 || (raw & 0xff) == 0 {
        fallback
    } else {
        rgba_u32_to_hsla(raw)
    }
}

/// Returns the live GPUI palette matching Discord's currently active theme.
pub fn live_palette() -> LivePalette {
    let def = LivePalette::default();
    let mut modal_bg = slot_hsla(PAL_MODAL_BG, def.modal_bg);
    // Keep floating modal legible over dimmed Settings even if a surface token is semi-transparent.
    if modal_bg[3] < 0.94 {
        modal_bg[3] = 0.98;
    }
    let mut modal_footer_bg = slot_hsla(PAL_MODAL_FOOTER_BG, modal_bg);
    if modal_footer_bg[3] < 0.94 {
        modal_footer_bg[3] = 0.98;
    }
    let scrim_raw = PALETTE_RGBA[PAL_SCRIM_BG].load(Ordering::Relaxed);
    let scrim_bg = if scrim_raw != 0 {
        let mut s = rgba_u32_to_hsla(scrim_raw);
        if s[3] < 0.45 || s[3] > 0.90 {
            s[3] = 0.72;
        }
        s
    } else {
        def.scrim_bg
    };

    let mut card_bg = slot_hsla(PAL_CARD_BG, def.card_bg);
    // On pitch-black Onyx (`#0a0a0c`), match Vencord's charcoal card elevation (`#111214`)
    // without touching Light or Ash themes.
    if card_bg[2] < 0.068 {
        card_bg[2] = 0.068;
    }

    let mut card_border = slot_hsla(PAL_CARD_BORDER, def.card_border);
    if card_bg[2] < 0.25 && card_border[3] > 0.11 {
        card_border[3] = 0.095;
    }

    let mut text_muted = slot_hsla(PAL_TEXT_MUTED, def.text_muted);
    if card_bg[2] < 0.25 && text_muted[2] < 0.68 {
        text_muted[2] = 0.69;
    }

    // Match Vencord's warm copper-amber Warning card hue & translucent wash across themes.
    let mut warn_bg = slot_hsla(PAL_WARN_BG, def.warn_bg);
    warn_bg[0] = 0.082;
    warn_bg[1] = warn_bg[1].clamp(0.65, 0.80);
    warn_bg[2] = 0.48;
    warn_bg[3] = 0.085;

    let mut warn_border = slot_hsla(PAL_WARN_BORDER, def.warn_border);
    warn_border[0] = 0.082;
    warn_border[1] = warn_border[1].clamp(0.62, 0.78);
    warn_border[2] = 0.48;
    warn_border[3] = 0.54;

    LivePalette {
        text_primary: slot_hsla(PAL_TEXT_PRIMARY, def.text_primary),
        text_strong: slot_hsla(PAL_TEXT_STRONG, def.text_strong),
        text_muted,
        text_link: slot_hsla(PAL_TEXT_LINK, def.text_link),
        text_error: slot_hsla(PAL_TEXT_ERROR, def.text_error),
        card_bg,
        card_bg_subtle: slot_hsla(PAL_CARD_SUBTLE, def.card_bg_subtle),
        input_bg: slot_hsla(PAL_INPUT_BG, def.input_bg),
        modal_bg,
        modal_footer_bg,
        scrim_bg,
        card_border,
        modal_border: slot_hsla(PAL_MODAL_BORDER, def.modal_border),
        divider: slot_hsla(PAL_DIVIDER, def.divider),
        warn_bg,
        warn_border,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn converts_rgba_u32_to_gpui_hsla() {
        // Pure black opaque (#000000ff)
        let blk = rgba_u32_to_hsla(0x0000_00ff);
        assert!(
            approx(blk[0], 0.0, 1e-4)
                && approx(blk[1], 0.0, 1e-4)
                && approx(blk[2], 0.0, 1e-4)
                && approx(blk[3], 1.0, 1e-4)
        );

        // Pure white half-alpha (#ffffff80)
        let wht = rgba_u32_to_hsla(0xffff_ff80);
        assert!(
            approx(wht[1], 0.0, 1e-4)
                && approx(wht[2], 1.0, 1e-4)
                && approx(wht[3], 128.0 / 255.0, 1e-3)
        );

        // Discord Blurple (#5865f2ff) -> H ≈ 235°/360° (0.653), S ≈ 0.856, L ≈ 0.647
        let blurple = rgba_u32_to_hsla(0x5865_f2ff);
        assert!(approx(blurple[0], 0.653, 0.01), "h={}", blurple[0]);
        assert!(approx(blurple[1], 0.856, 0.01), "s={}", blurple[1]);
        assert!(approx(blurple[2], 0.647, 0.01), "l={}", blurple[2]);
        assert!(approx(blurple[3], 1.0, 1e-4));

        // Onyx dark surface (#070709ff) -> ultra-low lightness (~0.031)
        let onyx = rgba_u32_to_hsla(0x0707_09ff);
        assert!(onyx[2] < 0.05, "onyx l={}", onyx[2]);
        assert!(approx(onyx[3], 1.0, 1e-4));
    }

    #[test]
    fn converts_gpui_hsla_back_to_rgb_and_rejects_transparent_or_nan() {
        for rgb in [0x000000u32, 0xffffff, 0x2ecc71, 0x3498db, 0xe74c3c, 0x5865f2] {
            let hsla = rgba_u32_to_hsla((rgb << 8) | 0xff);
            assert_eq!(hsla_to_rgb_u32(hsla), Some(rgb), "rgb={rgb:#06x}");
            assert_eq!(hsla_to_rgba_u32(hsla), Some((rgb << 8) | 0xff));
        }
        assert_eq!(hsla_to_rgb_u32([0.5, 0.5, 0.5, 0.0]), None);
        assert_eq!(hsla_to_rgb_u32([f32::NAN, 0.5, 0.5, 1.0]), None);
        assert_eq!(hsla_to_rgba_u32([0.5, f32::INFINITY, 0.5, 1.0]), None);
    }
}
