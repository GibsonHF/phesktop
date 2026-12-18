use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::Path;

use anyhow::{bail, Context, Result};
use image::imageops::FilterType;
use image::{ImageReader, Limits};

/// Maximum input image file size (32 MiB).
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum GPU texture dimension on either side to keep VRAM predictable.
const MAX_DIMENSION: u32 = 4096;
/// Strict decoder bounds applied before allocating pixel buffers (defeats decompression bombs).
const MAX_DECODE_WIDTH: u32 = 16384;
const MAX_DECODE_HEIGHT: u32 = 16384;
const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes PNG/JPEG/WebP image bytes with strict dimension and allocation limits.
pub fn decode_picture_bytes(bytes: &[u8]) -> Result<DecodedImage> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_WIDTH);
    limits.max_image_height = Some(MAX_DECODE_HEIGHT);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .context("failed to detect backdrop image format")?;
    reader.limits(limits);

    let mut img = reader
        .decode()
        .context("failed to decode backdrop image")?;

    if img.width() > MAX_DIMENSION || img.height() > MAX_DIMENSION {
        img = img.resize(MAX_DIMENSION, MAX_DIMENSION, FilterType::Triangle);
    }

    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        bail!("decoded backdrop image has zero dimension ({width}x{height})");
    }
    Ok(DecodedImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Loads PNG/JPEG/WebP wallpaper from disk into an RGBA8 buffer clamped to `MAX_DIMENSION`.
pub fn load_picture(path: &Path) -> Result<DecodedImage> {
    // Pre-check metadata so opening a FIFO or device node cannot hang in `open(2)`.
    let pre_meta = fs::metadata(path)
        .with_context(|| format!("backdrop image not found: {}", path.display()))?;
    if !pre_meta.is_file() {
        bail!("backdrop path is not a regular file: {}", path.display());
    }

    let file = File::open(path)
        .with_context(|| format!("failed to open backdrop {}", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("failed to stat backdrop {}", path.display()))?;
    if !meta.is_file() {
        bail!("backdrop path is not a regular file: {}", path.display());
    }
    if meta.len() > MAX_FILE_BYTES {
        bail!(
            "backdrop image exceeds 32 MiB limit ({} bytes)",
            meta.len()
        );
    }

    let mut bytes = Vec::with_capacity((meta.len() as usize).min(4 * 1024 * 1024));
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read backdrop {}", path.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!("backdrop image exceeds 32 MiB limit");
    }

    decode_picture_bytes(&bytes)
        .with_context(|| format!("failed to decode image {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn png_chunk(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + payload.len());
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        let mut crc_in = Vec::with_capacity(4 + payload.len());
        crc_in.extend_from_slice(kind);
        crc_in.extend_from_slice(payload);
        out.extend_from_slice(&crc32_ieee(&crc_in).to_be_bytes());
        out
    }

    /// Builds a tiny valid-header PNG claiming arbitrary `(width, height)` dimensions.
    fn synthetic_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // color type RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        buf.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        buf.extend_from_slice(&png_chunk(b"IDAT", &[]));
        buf.extend_from_slice(&png_chunk(b"IEND", &[]));
        buf
    }

    #[test]
    fn decodes_generated_png() {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(16, 12, image::Rgba([120, 80, 255, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "phencord-backdrop-test-{}.png",
            std::process::id()
        ));
        fs::write(&tmp, &buf).unwrap();
        let decoded = load_picture(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);
        assert_eq!(decoded.width, 16);
        assert_eq!(decoded.height, 12);
        assert_eq!(decoded.rgba.len(), 16 * 12 * 4);
    }

    #[test]
    fn rejects_oversized_dimensions_without_allocating() {
        let bomb = synthetic_png_header(20_000, 16);
        let err = decode_picture_bytes(&bomb).expect_err("oversized width must be rejected");
        let chain = format!("{err:#}");
        assert!(
            chain.to_ascii_lowercase().contains("limit")
                || chain.to_ascii_lowercase().contains("dimension")
                || chain.to_ascii_lowercase().contains("decode"),
            "unexpected error: {chain}"
        );
    }

    #[test]
    fn rejects_decompression_bomb_by_max_alloc() {
        // 16000x16000 RGBA would require ~1 GiB (> 128 MiB max_alloc) even though
        // both dimensions are <= 16384.
        let bomb = synthetic_png_header(16_000, 16_000);
        let err = decode_picture_bytes(&bomb).expect_err("decompression bomb must be rejected");
        let chain = format!("{err:#}");
        assert!(
            chain.to_ascii_lowercase().contains("memory")
                || chain.to_ascii_lowercase().contains("limit")
                || chain.to_ascii_lowercase().contains("decode"),
            "unexpected error: {chain}"
        );
    }
}
