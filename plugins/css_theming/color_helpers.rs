use phencord_themes::Color;

use crate::plugins::api::{hsl_to_color, parse_hex_color};

pub(super) const DEFAULT_CLIENT_THEME_HEX: &str = "313338";
pub(super) const UNICODE_TAG_START: u32 = 0xE0000;
pub(super) const UNICODE_TAG_END: u32 = 0xE007F;

/// Safe wrapper around [`parse_hex_color`] that rejects non-ASCII input before slicing.
pub fn safe_parse_hex_color(input: &str) -> Option<Color> {
    let trimmed = input.trim().trim_start_matches('#');
    if !trimmed.is_ascii() {
        return None;
    }
    parse_hex_color(input)
}

/// Converts an opaque sRGB [`Color`] into `(hue_deg 0..360, sat_pct 0..=100, light_pct 0..=100)`.
pub fn rgb_to_hsl(color: Color) -> (f64, f64, f64) {
    let r = f64::from(color.r) / 255.0;
    let g = f64::from(color.g) / 255.0;
    let b = f64::from(color.b) / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;

    if d <= 1e-9 {
        return (0.0, 0.0, l * 100.0);
    }

    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let h_raw = if (max - r).abs() <= 1e-9 {
        ((g - b) / d) + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() <= 1e-9 {
        ((b - r) / d) + 2.0
    } else {
        ((r - g) / d) + 4.0
    };

    ((h_raw * 60.0).rem_euclid(360.0), s * 100.0, l * 100.0)
}

/// Linearly interpolates two RGBA colors by `t` in `0.0..=1.0`.
pub fn blend_colors(a: Color, b: Color, t: f64) -> Color {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let mix = |ca: u8, cb: u8| -> u8 {
        (f64::from(ca) * inv + f64::from(cb) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a))
}

pub(super) fn shift_surface(h: f64, s: f64, base_l: f64, delta_l: f64, sat_scale: f64) -> Color {
    hsl_to_color(
        h,
        (s * sat_scale).clamp(0.0, 100.0),
        (base_l + delta_l).clamp(2.0, 96.0),
    )
}

pub fn color_to_rgb_u32(c: Color) -> u32 {
    (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)
}

pub fn rgb_u32_to_color(rgb: u32) -> Color {
    Color::rgba(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
        255,
    )
}

/// WCAG relative luminance of an opaque sRGB colour, `0.0..=1.0`.
fn relative_luminance(c: Color) -> f64 {
    let lin = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.040_45 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio of two opaque colours, `1.0..=21.0`.
pub(super) fn contrast_ratio(a: Color, b: Color) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `true` when dark text reads better on `bg` than light text.
pub(super) fn wants_dark_text(bg: Color) -> bool {
    let black = Color::rgba(0, 0, 0, 255);
    let white = Color::rgba(255, 255, 255, 255);
    contrast_ratio(black, bg) > contrast_ratio(white, bg)
}

/// Colour of hue `h` and saturation `s` starting at lightness `l`, moved towards black (dark
/// text) or white until it reaches `min_ratio` contrast against every colour of `bgs`.
pub(super) fn readable_on(
    bgs: &[Color],
    dark: bool,
    h: f64,
    s: f64,
    l: f64,
    min_ratio: f64,
) -> Color {
    let step = if dark { -2.0 } else { 2.0 };
    let mut l = l.clamp(0.0, 100.0);
    loop {
        let c = hsl_to_color(h, s, l);
        let readable = bgs.iter().all(|&bg| contrast_ratio(c, bg) >= min_ratio);
        if readable || l <= 0.0 || l >= 100.0 {
            return c;
        }
        l = (l + step).clamp(0.0, 100.0);
    }
}
