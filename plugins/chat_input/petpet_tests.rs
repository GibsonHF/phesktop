use image::{Rgba, RgbaImage};

use super::super::petpet_render::{generate_petpet, FRAME_COUNT, TRANSPARENT_INDEX};
use super::*;

fn solid(size: u32, color: Rgba<u8>) -> RgbaImage {
    RgbaImage::from_pixel(size, size, color)
}

#[test]
fn parses_user_url_and_options() {
    let request = parse_command("/petpet user:<@123456789012345678> delay:40 resolution:64")
        .unwrap()
        .unwrap();
    assert_eq!(request.source, ImageSource::User(123456789012345678));
    assert_eq!((request.delay_ms, request.resolution), (40, 64));
    assert!(request.server_pfp);

    let request = parse_command("/petpet https://example.com/a.png no-server-pfp:true")
        .unwrap()
        .unwrap();
    assert_eq!(
        request.source,
        ImageSource::Url("https://example.com/a.png".to_owned())
    );
    assert!(!request.server_pfp);
}

#[test]
fn rejects_bad_commands() {
    assert!(parse_command("/petpets").is_none());
    assert!(parse_command("hello").is_none());
    assert_eq!(parse_command("/petpet").unwrap(), Err("No Image specified!"));
    assert_eq!(
        parse_command("/petpet 123456789012345678 delay:10").unwrap(),
        Err("Delay must be at least 20.")
    );
}

#[test]
fn generates_ten_frame_looping_gif() {
    let avatar = solid(64, Rgba([200, 40, 40, 255]));
    let frames: Vec<RgbaImage> = (0..FRAME_COUNT)
        .map(|_| {
            let mut hand = RgbaImage::new(32, 32);
            hand.put_pixel(5, 5, Rgba([255, 220, 0, 255]));
            hand
        })
        .collect();
    let bytes = generate_petpet(&avatar, &frames, 20, 48).unwrap();
    let mut decoder = gif::DecodeOptions::new().read_info(bytes.as_slice()).unwrap();
    assert_eq!((decoder.width(), decoder.height()), (48, 48));
    let mut count = 0;
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        assert_eq!(frame.delay, 2);
        assert_eq!(frame.transparent, Some(TRANSPARENT_INDEX));
        count += 1;
    }
    assert_eq!(count, FRAME_COUNT);
}

#[test]
fn refuses_oversized_gif_canvases() {
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00]);
    assert!(decode_image(&bytes).is_err());
}
