//! Discord Dark / Ash visual design tokens shared across macOS AppKit and Windows Win32 toasts.

/// RGBA color in 0..=255 channels with alpha in 0.0..=1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Color {
    pub(super) r: u8,
    pub(super) g: u8,
    pub(super) b: u8,
    pub(super) a: f64,
}

impl Color {
    pub(super) const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub(super) const fn rgba(r: u8, g: u8, b: u8, a: f64) -> Self {
        Self { r, g, b, a }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn rf(self) -> f64 {
        f64::from(self.r) / 255.0
    }

    #[cfg(target_os = "macos")]
    pub(super) fn gf(self) -> f64 {
        f64::from(self.g) / 255.0
    }

    #[cfg(target_os = "macos")]
    pub(super) fn bf(self) -> f64 {
        f64::from(self.b) / 255.0
    }

    /// Packs RGB into Win32 `COLORREF` (`0x00BBGGRR`), pre-blending alpha over `CARD_BG`.
    #[cfg(any(target_os = "windows", test))]
    pub(super) fn colorref_over_card(self) -> u32 {
        let a = self.a.clamp(0.0, 1.0);
        let blend = |fg: u8, bg: u8| -> u32 {
            ((f64::from(fg) * a + f64::from(bg) * (1.0 - a)).round() as u32).min(255)
        };
        let r = blend(self.r, CARD_BG.r);
        let g = blend(self.g, CARD_BG.g);
        let b = blend(self.b, CARD_BG.b);
        (b << 16) | (g << 8) | r
    }
}

// Card surfaces & borders (Discord Dark / Ash)
pub(super) const CARD_BG: Color = Color::rgba(0x24, 0x24, 0x29, 0.985);
pub(super) const CARD_BORDER: Color = Color::rgb(0x39, 0x3a, 0x41);
pub(super) const PILL_OLD_BG: Color = Color::rgb(0x1a, 0x1a, 0x1e);
pub(super) const PILL_OLD_BORDER: Color = Color::rgb(0x39, 0x3a, 0x41);
pub(super) const PILL_NEW_BG: Color = Color::rgba(0x58, 0x65, 0xf2, 0.20);
pub(super) const PILL_NEW_BORDER: Color = Color::rgb(0x58, 0x65, 0xf2);
pub(super) const PILL_WARN_BG: Color = Color::rgba(0xf0, 0xb2, 0x32, 0.16);
pub(super) const PILL_WARN_BORDER: Color = Color::rgba(0xf0, 0xb2, 0x32, 0.55);
pub(super) const PILL_WARN_FG: Color = Color::rgb(0xfd, 0xe6, 0xa8);
pub(super) const PILL_SUCCESS_BG: Color = Color::rgba(0x23, 0xa5, 0x5a, 0.18);
pub(super) const PILL_SUCCESS_BORDER: Color = Color::rgba(0x23, 0xa5, 0x5a, 0.55);
pub(super) const PILL_SUCCESS_FG: Color = Color::rgb(0xb8, 0xf3, 0xcf);

// Circular icon medallions
pub(super) const MEDALLION_BLURPLE_BG: Color = Color::rgba(0x58, 0x65, 0xf2, 0.18);
pub(super) const MEDALLION_BLURPLE_RING: Color = Color::rgba(0x58, 0x65, 0xf2, 0.36);
pub(super) const MEDALLION_BLURPLE_FG: Color = Color::rgb(0x79, 0x83, 0xf5);

pub(super) const MEDALLION_WARN_BG: Color = Color::rgba(0xf0, 0xb2, 0x32, 0.16);
pub(super) const MEDALLION_WARN_RING: Color = Color::rgba(0xf0, 0xb2, 0x32, 0.40);
pub(super) const MEDALLION_WARN_FG: Color = Color::rgb(0xf0, 0xb2, 0x32);

pub(super) const MEDALLION_GREEN_BG: Color = Color::rgba(0x23, 0xa5, 0x5a, 0.18);
pub(super) const MEDALLION_GREEN_RING: Color = Color::rgba(0x23, 0xa5, 0x5a, 0.38);
pub(super) const MEDALLION_GREEN_FG: Color = Color::rgb(0x2d, 0xc7, 0x70);

pub(super) const MEDALLION_RED_BG: Color = Color::rgba(0xf2, 0x3f, 0x42, 0.18);
pub(super) const MEDALLION_RED_RING: Color = Color::rgba(0xf2, 0x3f, 0x42, 0.38);
pub(super) const MEDALLION_RED_FG: Color = Color::rgb(0xff, 0x73, 0x76);

// Typography (all pairings verified WCAG AA >= 4.5:1 on CARD_BG)
pub(super) const TEXT_PRIMARY: Color = Color::rgb(0xf2, 0xf3, 0xf5);
pub(super) const TEXT_SECONDARY: Color = Color::rgb(0xdb, 0xde, 0xe1);
pub(super) const TEXT_BODY: Color = Color::rgb(0xb5, 0xba, 0xc1);
pub(super) const TEXT_MUTED: Color = Color::rgb(0x94, 0x9b, 0xa4);
pub(super) const TEXT_WHITE: Color = Color::rgb(0xff, 0xff, 0xff);
pub(super) const TEXT_BUSY: Color = Color::rgb(0xd4, 0xd8, 0xfc);
pub(super) const TEXT_ERROR: Color = Color::rgb(0xff, 0x73, 0x76);
pub(super) const TEXT_SUCCESS: Color = Color::rgb(0x2d, 0xc7, 0x70);

// Progress bar
pub(super) const TRACK_BG: Color = Color::rgb(0x1a, 0x1a, 0x1e);
pub(super) const TRACK_FILL_BLURPLE: Color = Color::rgb(0x58, 0x65, 0xf2);
pub(super) const TRACK_FILL_SHIMMER: Color = Color::rgb(0x88, 0x92, 0xff);
pub(super) const TRACK_FILL_GREEN: Color = Color::rgb(0x23, 0xa5, 0x5a);

// Buttons & close icon
pub(super) const BTN_PRIMARY_BG: Color = Color::rgb(0x58, 0x65, 0xf2);
pub(super) const BTN_PRIMARY_HOVER: Color = Color::rgb(0x47, 0x52, 0xc4);
pub(super) const BTN_PRIMARY_BUSY: Color = Color::rgb(0x3c, 0x45, 0xa5);
pub(super) const BTN_PRIMARY_DONE: Color = Color::rgb(0x1e, 0x7e, 0x45);
pub(super) const BTN_SUCCESS_HOVER: Color = Color::rgb(0x19, 0x69, 0x39);

pub(super) const BTN_SECONDARY_BG: Color = Color::rgb(0x38, 0x3a, 0x40);
pub(super) const BTN_SECONDARY_HOVER: Color = Color::rgb(0x4e, 0x50, 0x58);

pub(super) const CLOSE_FG: Color = Color::rgb(0x94, 0x9b, 0xa4);
pub(super) const CLOSE_HOVER_FG: Color = Color::rgb(0xf2, 0xf3, 0xf5);
pub(super) const CLOSE_HOVER_BG: Color = Color::rgb(0x32, 0x33, 0x3a);

pub(super) const CARD_RADIUS: f64 = 12.0;
pub(super) const BUTTON_RADIUS: f64 = 8.0;
pub(super) const PILL_RADIUS: f64 = 5.0;
pub(super) const CLOSE_RADIUS: f64 = 6.0;
pub(super) const PROGRESS_HEIGHT: f64 = 5.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_packing_matches_discord_dark_ash_tokens() {
        assert_eq!(CARD_BG.colorref_over_card(), 0x0029_2424);
        assert_eq!(CARD_BORDER.colorref_over_card(), 0x0041_3a39);
        assert_eq!(BTN_PRIMARY_BG.colorref_over_card(), 0x00f2_6558);
        assert_eq!(BTN_PRIMARY_DONE.colorref_over_card(), 0x0045_7e1e);
        assert_eq!(BTN_SECONDARY_BG.colorref_over_card(), 0x0040_3a38);
        assert_eq!(TEXT_PRIMARY.colorref_over_card(), 0x00f5_f3f2);
        assert_eq!(TEXT_ERROR.colorref_over_card(), 0x0076_73ff);
        assert_eq!(TRACK_FILL_GREEN.colorref_over_card(), 0x005a_a523);
    }
}
