use phencord_themes::Color;

use super::{theme_bytes, themed_colors, BIO_OFFSET, BODY_BYTES, THEME_OFFSET};
use crate::plugins::css_theming::encode_profile_theme;

const BIO_ADDR: usize = 0x5000_0000;

fn body(bio_len: usize, cap: u64, nitro: Option<[u32; 2]>) -> Vec<u8> {
    let mut body = vec![0u8; BODY_BYTES];
    body[BIO_OFFSET..BIO_OFFSET + 8].copy_from_slice(&cap.to_le_bytes());
    body[BIO_OFFSET + 8..BIO_OFFSET + 16].copy_from_slice(&(BIO_ADDR as u64).to_le_bytes());
    body[BIO_OFFSET + 16..BIO_OFFSET + 24].copy_from_slice(&(bio_len as u64).to_le_bytes());
    let theme = match nitro {
        Some(colors) => theme_bytes(colors),
        None => {
            let mut absent = [0u8; 16];
            absent[0] = 2;
            absent
        }
    };
    body[THEME_OFFSET..THEME_OFFSET + 16].copy_from_slice(&theme);
    body
}

fn bio_with_theme() -> String {
    let theme = encode_profile_theme(Color::rgba(0x1a, 0x2b, 0x3c, 255), Color::rgba(0xff, 0x55, 0, 255));
    format!("hello{theme}")
}

fn reader(bio: String) -> impl Fn(usize, usize) -> Option<Vec<u8>> {
    move |addr, len| (addr == BIO_ADDR && len == bio.len()).then(|| bio.clone().into_bytes())
}

#[test]
fn fake_colours_fill_an_absent_theme() {
    let bio = bio_with_theme();
    let body = body(bio.len(), bio.len() as u64, None);
    assert_eq!(themed_colors(&body, reader(bio), true), Some([0x1a2b3c, 0xff5500]));
}

#[test]
fn nitro_colours_win_when_nitro_first() {
    let bio = bio_with_theme();
    let body = body(bio.len(), bio.len() as u64, Some([0x102030, 0x405060]));
    assert_eq!(themed_colors(&body, reader(bio.clone()), true), None);
    assert_eq!(themed_colors(&body, reader(bio), false), Some([0x1a2b3c, 0xff5500]));
}

#[test]
fn bios_without_codes_or_with_bad_layout_change_nothing() {
    let plain = "just a bio".to_owned();
    let none = body(plain.len(), plain.len() as u64, None);
    assert_eq!(themed_colors(&none, reader(plain.clone()), true), None);

    let bio = bio_with_theme();
    let niche = body(bio.len(), u64::MAX, None);
    assert_eq!(themed_colors(&niche, reader(bio.clone()), true), None);
    let short_cap = body(bio.len(), 1, None);
    assert_eq!(themed_colors(&short_cap, reader(bio.clone()), true), None);
    let empty = body(0, 0, None);
    assert_eq!(themed_colors(&empty, reader(bio.clone()), true), None);

    let mut failed = body(bio.len(), bio.len() as u64, None);
    failed[0] = 2;
    assert_eq!(themed_colors(&failed, reader(bio.clone()), true), None);
    assert_eq!(themed_colors(&failed[..0x40], reader(bio), true), None);
}

#[test]
fn unreadable_bio_memory_changes_nothing() {
    let body = body(40, 40, None);
    assert_eq!(themed_colors(&body, |_, _| None, true), None);
}

#[test]
fn theme_bytes_hold_two_present_options() {
    let bytes = theme_bytes([0x112233, 0x445566]);
    assert_eq!(&bytes[0..4], &1u32.to_le_bytes());
    assert_eq!(&bytes[4..8], &0x112233u32.to_le_bytes());
    assert_eq!(&bytes[8..12], &1u32.to_le_bytes());
    assert_eq!(&bytes[12..16], &0x445566u32.to_le_bytes());
}
