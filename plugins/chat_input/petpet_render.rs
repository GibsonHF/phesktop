use std::borrow::Cow;

use anyhow::{anyhow, bail, Context, Result};
use color_quant::NeuQuant;
use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};

pub(super) const FRAME_COUNT: usize = 10;
const PALETTE_IMAGE_MAX: u32 = 120;
const MAX_SOURCE_SIDE: u32 = 4096;
pub(super) const TRANSPARENT_INDEX: u8 = 255;

fn blend(dst: &mut Rgba<u8>, src: &Rgba<u8>) {
    let src_alpha = f32::from(src[3]) / 255.0;
    let dst_alpha = f32::from(dst[3]) / 255.0;
    let out_alpha = src_alpha + dst_alpha * (1.0 - src_alpha);
    if out_alpha <= 0.0 {
        *dst = Rgba([0, 0, 0, 0]);
        return;
    }
    for channel in 0..3 {
        let mixed = f32::from(src[channel]) * src_alpha
            + f32::from(dst[channel]) * dst_alpha * (1.0 - src_alpha);
        dst[channel] = (mixed / out_alpha).round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_alpha * 255.0).round() as u8;
}

fn draw_image(canvas: &mut RgbaImage, source: &RgbaImage, x: f32, y: f32, width: f32, height: f32) {
    let target_width = width.round().max(1.0) as u32;
    let target_height = height.round().max(1.0) as u32;
    let scaled: Cow<'_, RgbaImage> = if source.dimensions() == (target_width, target_height) {
        Cow::Borrowed(source)
    } else {
        Cow::Owned(imageops::resize(
            source,
            target_width,
            target_height,
            FilterType::Triangle,
        ))
    };
    let origin_x = x.round() as i64;
    let origin_y = y.round() as i64;
    for (px, py, pixel) in scaled.enumerate_pixels() {
        let cx = origin_x + i64::from(px);
        let cy = origin_y + i64::from(py);
        if cx < 0 || cy < 0 || cx >= i64::from(canvas.width()) || cy >= i64::from(canvas.height())
        {
            continue;
        }
        blend(canvas.get_pixel_mut(cx as u32, cy as u32), pixel);
    }
}

fn clear(canvas: &mut RgbaImage) {
    canvas.pixels_mut().for_each(|p| *p = Rgba([0, 0, 0, 0]));
}

fn build_palette(avatar: &RgbaImage, first_frame: &RgbaImage, resolution: u32) -> NeuQuant {
    let palette_size = resolution.min(PALETTE_IMAGE_MAX);
    let mut canvas = RgbaImage::new(palette_size, palette_size * 2);
    let avatar_size = palette_size as f32 * 0.8;
    draw_image(
        &mut canvas,
        avatar,
        0.0,
        palette_size as f32,
        avatar_size,
        avatar_size,
    );
    draw_image(
        &mut canvas,
        first_frame,
        0.0,
        0.0,
        palette_size as f32,
        palette_size as f32,
    );
    let mut samples = Vec::with_capacity(canvas.as_raw().len());
    for pixel in canvas.pixels() {
        let visible = pixel[3] > 0;
        samples.extend_from_slice(&[
            if visible { pixel[0] } else { 0 },
            if visible { pixel[1] } else { 0 },
            if visible { pixel[2] } else { 0 },
            255,
        ]);
    }
    NeuQuant::new(1, usize::from(TRANSPARENT_INDEX), &samples)
}

fn frame_indices(canvas: &RgbaImage, palette: &NeuQuant) -> Vec<u8> {
    canvas
        .pixels()
        .map(|pixel| {
            if pixel[3] < 1 {
                TRANSPARENT_INDEX
            } else {
                palette.index_of(&[pixel[0], pixel[1], pixel[2], 255]) as u8
            }
        })
        .collect()
}

pub(super) fn generate_petpet(
    avatar: &RgbaImage,
    frames: &[RgbaImage],
    delay_ms: u32,
    resolution: u32,
) -> Result<Vec<u8>> {
    if frames.len() < FRAME_COUNT {
        bail!("petpet frames are incomplete");
    }
    let palette_size = resolution.min(PALETTE_IMAGE_MAX);
    let canvas_height = resolution.max(palette_size * 2);
    let palette = build_palette(avatar, &frames[0], resolution);

    let mut color_table = palette.color_map_rgb();
    color_table.resize(256 * 3, 0);
    let side = u16::try_from(resolution).context("resolution is too large")?;

    let mut bytes = Vec::new();
    let mut encoder = gif::Encoder::new(&mut bytes, side, side, &color_table)?;
    encoder.set_repeat(gif::Repeat::Infinite)?;

    let mut canvas = RgbaImage::new(resolution, canvas_height);
    for (i, frame) in frames.iter().take(FRAME_COUNT).enumerate() {
        let step = if i < FRAME_COUNT / 2 { i } else { FRAME_COUNT - i } as f32;
        let width = 0.8 + step * 0.02;
        let height = 0.8 - step * 0.05;
        let offset_x = (1.0 - width) * 0.5 + 0.1;
        let offset_y = 1.0 - height - 0.08;
        let res = resolution as f32;

        clear(&mut canvas);
        draw_image(
            &mut canvas,
            avatar,
            offset_x * res,
            offset_y * res,
            width * res,
            height * res,
        );
        draw_image(&mut canvas, frame, 0.0, 0.0, res, res);

        let visible = imageops::crop_imm(&canvas, 0, 0, resolution, resolution).to_image();
        let gif_frame = gif::Frame {
            width: side,
            height: side,
            buffer: Cow::Owned(frame_indices(&visible, &palette)),
            transparent: Some(TRANSPARENT_INDEX),
            delay: (delay_ms as f32 / 10.0).round() as u16,
            dispose: gif::DisposalMethod::Background,
            ..gif::Frame::default()
        };
        encoder.write_frame(&gif_frame)?;
    }
    drop(encoder);
    Ok(bytes)
}

pub(super) fn decode_image(bytes: &[u8]) -> Result<RgbaImage> {
    if bytes.starts_with(b"GIF8") {
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(bytes)?;
        let (width, height) = (u32::from(decoder.width()), u32::from(decoder.height()));
        if width > MAX_SOURCE_SIDE || height > MAX_SOURCE_SIDE {
            bail!("gif is larger than {MAX_SOURCE_SIDE}px");
        }
        let frame = decoder
            .read_next_frame()?
            .ok_or_else(|| anyhow!("gif has no frames"))?;
        let patch = RgbaImage::from_raw(
            u32::from(frame.width),
            u32::from(frame.height),
            frame.buffer.to_vec(),
        )
        .ok_or_else(|| anyhow!("gif frame is malformed"))?;
        let mut canvas = RgbaImage::new(width, height);
        imageops::overlay(&mut canvas, &patch, i64::from(frame.left), i64::from(frame.top));
        return Ok(canvas);
    }
    Ok(image::load_from_memory(bytes)?.to_rgba8())
}
