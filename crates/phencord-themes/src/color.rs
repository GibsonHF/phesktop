use serde::{Deserialize, Serialize};

/// Linear sRGB 8-bit RGBA color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Packs color into Discord Phoenix's `u32` RGBA format (`0xRRGGBBAA`).
    pub const fn to_rgba_u32(self) -> u32 {
        ((self.r as u32) << 24)
            | ((self.g as u32) << 16)
            | ((self.b as u32) << 8)
            | (self.a as u32)
    }

    /// Packs color into little-endian ABGR (`0xAABBGGRR`, commonly used by GPU shaders).
    pub const fn to_abgr_u32(self) -> u32 {
        ((self.a as u32) << 24)
            | ((self.b as u32) << 16)
            | ((self.g as u32) << 8)
            | (self.r as u32)
    }

    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + (b - b'a')),
        b'A'..=b'F' => Some(10 + (b - b'A')),
        _ => None,
    }
}

fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

fn clamp_u8(v: f32) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

fn parse_alpha(tok: &str) -> Option<u8> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(clamp_u8((v / 100.0) * 255.0))
    } else {
        let v: f32 = t.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(clamp_u8(v * 255.0))
    }
}

fn parse_channel(tok: &str) -> Option<u8> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(clamp_u8((v / 100.0) * 255.0))
    } else {
        let v: f32 = t.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(clamp_u8(v))
    }
}

fn hsl_to_rgb(h_deg: f32, s_pct: f32, l_pct: f32) -> (u8, u8, u8) {
    let h = ((h_deg % 360.0) + 360.0) % 360.0;
    let s = (s_pct / 100.0).clamp(0.0, 1.0);
    let l = (l_pct / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        clamp_u8((r1 + m) * 255.0),
        clamp_u8((g1 + m) * 255.0),
        clamp_u8((b1 + m) * 255.0),
    )
}

/// Parses CSS colors (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, `hsl()`, `hsla()`,
/// `transparent`, `black`, `white`).
pub fn parse_css_color(input: &str) -> Option<Color> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(Color::rgba(0, 0, 0, 0));
    }
    if s.eq_ignore_ascii_case("black") {
        return Some(Color::rgba(0, 0, 0, 255));
    }
    if s.eq_ignore_ascii_case("white") {
        return Some(Color::rgba(255, 255, 255, 255));
    }

    if let Some(hex) = s.strip_prefix('#') {
        let b = hex.as_bytes();
        return match b.len() {
            3 => {
                let r = hex_nibble(b[0])? * 17;
                let g = hex_nibble(b[1])? * 17;
                let bl = hex_nibble(b[2])? * 17;
                Some(Color::rgba(r, g, bl, 255))
            }
            4 => {
                let r = hex_nibble(b[0])? * 17;
                let g = hex_nibble(b[1])? * 17;
                let bl = hex_nibble(b[2])? * 17;
                let a = hex_nibble(b[3])? * 17;
                Some(Color::rgba(r, g, bl, a))
            }
            6 => Some(Color::rgba(
                hex_byte(b[0], b[1])?,
                hex_byte(b[2], b[3])?,
                hex_byte(b[4], b[5])?,
                255,
            )),
            8 => Some(Color::rgba(
                hex_byte(b[0], b[1])?,
                hex_byte(b[2], b[3])?,
                hex_byte(b[4], b[5])?,
                hex_byte(b[6], b[7])?,
            )),
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let normalized = inner.replace('/', " ");
        let parts: Vec<&str> = if normalized.contains(',') {
            normalized.split(',').map(str::trim).filter(|x| !x.is_empty()).collect()
        } else {
            normalized.split_whitespace().collect()
        };
        if parts.len() == 3 || parts.len() == 4 {
            let r = parse_channel(parts[0])?;
            let g = parse_channel(parts[1])?;
            let b = parse_channel(parts[2])?;
            let a = if parts.len() == 4 {
                parse_alpha(parts[3])?
            } else {
                255
            };
            return Some(Color::rgba(r, g, b, a));
        }
    }

    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let normalized = inner.replace('/', " ");
        let parts: Vec<&str> = if normalized.contains(',') {
            normalized.split(',').map(str::trim).filter(|x| !x.is_empty()).collect()
        } else {
            normalized.split_whitespace().collect()
        };
        if parts.len() == 3 || parts.len() == 4 {
            let h: f32 = parts[0].trim_end_matches("deg").trim().parse().ok()?;
            let sat: f32 = parts[1].trim_end_matches('%').trim().parse().ok()?;
            let lum: f32 = parts[2].trim_end_matches('%').trim().parse().ok()?;
            if !h.is_finite() || !sat.is_finite() || !lum.is_finite() {
                return None;
            }
            let a = if parts.len() == 4 {
                parse_alpha(parts[3])?
            } else {
                255
            };
            let (r, g, b) = hsl_to_rgb(h, sat, lum);
            return Some(Color::rgba(r, g, b, a));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgba_hsl() {
        assert_eq!(parse_css_color("#7c5cff"), Some(Color::rgba(0x7c, 0x5c, 0xff, 255)));
        assert_eq!(parse_css_color("#fff8"), Some(Color::rgba(255, 255, 255, 0x88)));
        assert_eq!(
            parse_css_color("rgba(18, 20, 28, 0.5)"),
            Some(Color::rgba(18, 20, 28, 128))
        );
        assert_eq!(
            parse_css_color("hsl(240, 100%, 50%)"),
            Some(Color::rgba(0, 0, 255, 255))
        );
    }
}
